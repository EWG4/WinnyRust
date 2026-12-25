//! The `rs-shell-boot` end: one thread serving every client.

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

use windows::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::Threading::{INFINITE, WaitForMultipleObjects},
};

use crate::{
    IpcError, Result,
    handle::Event as WakeEvent,
    pipe::PipeStream,
    protocol::{Event, Request},
};

/// Two slots of `WaitForMultipleObjects`' 64 are used by the wake event and the listener.
const MAX_CLIENTS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientId(u64);

#[derive(Debug)]
pub enum ServerEvent {
    Message { client: ClientId, pid: u32, request: Request },
    Disconnected { client: ClientId },
}

enum Command {
    Send(ClientId, Event),
    Close(ClientId),
}

/// Queues work for the server thread. Never blocks, so any thread may use it.
#[derive(Clone)]
pub struct Server {
    commands: Sender<Command>,
    wake: Arc<WakeEvent>,
}

impl Server {
    /// Starts listening. `on_event` runs on the server thread and must not block.
    pub fn start(name: &str, on_event: impl Fn(ServerEvent) + Send + 'static) -> Result<Self> {
        let mut listener = PipeStream::listen(name, true)?;
        listener.begin_connect()?;
        let (commands, receiver) = mpsc::channel();
        let wake = Arc::new(WakeEvent::auto_reset()?);
        let mut worker = Worker {
            name: name.to_owned(),
            listener,
            clients: BTreeMap::new(),
            next_id: 0,
            receiver,
            wake: Arc::clone(&wake),
            on_event: Box::new(on_event),
        };
        std::thread::Builder::new().name("ipc-server".into()).spawn(move || {
            if let Err(error) = worker.run() {
                tracing::error!(%error, "IPC server stopped");
            }
        })?;
        Ok(Self { commands, wake })
    }

    pub fn send(&self, client: ClientId, event: Event) -> Result<()> {
        self.queue(Command::Send(client, event))
    }

    pub fn close(&self, client: ClientId) -> Result<()> {
        self.queue(Command::Close(client))
    }

    fn queue(&self, command: Command) -> Result<()> {
        self.commands.send(command).map_err(|_| IpcError::Stopped)?;
        Ok(self.wake.set()?)
    }
}

struct Client {
    stream: PipeStream,
    pid: u32,
}

struct Worker {
    name: String,
    listener: PipeStream,
    clients: BTreeMap<ClientId, Client>,
    next_id: u64,
    receiver: Receiver<Command>,
    wake: Arc<WakeEvent>,
    on_event: Box<dyn Fn(ServerEvent) + Send>,
}

impl Worker {
    fn run(&mut self) -> Result<()> {
        loop {
            self.run_commands();

            let ids: Vec<ClientId> = self.clients.keys().copied().collect();
            let mut handles = vec![self.wake.raw(), self.listener.completion()];
            handles.extend(self.clients.values().map(|client| client.stream.completion()));
            // SAFETY: every handle belongs to `self` and stays open during the wait.
            let signaled = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };

            match signaled.0.wrapping_sub(WAIT_OBJECT_0.0) as usize {
                0 => {}
                1 => self.accept()?,
                index if index - 2 < ids.len() => self.read(ids[index - 2]),
                _ => return Err(windows::core::Error::from_thread().into()),
            }
        }
    }

    fn run_commands(&mut self) {
        while let Ok(command) = self.receiver.try_recv() {
            match command {
                Command::Send(id, event) => {
                    if let Some(client) = self.clients.get(&id)
                        && let Err(error) = client.stream.write(&event)
                    {
                        tracing::warn!(%error, pid = client.pid, "dropping IPC client");
                        self.disconnect(id);
                    }
                }
                Command::Close(id) => self.disconnect(id),
            }
        }
    }

    fn accept(&mut self) -> Result<()> {
        let connected = self.listener.finish_connect();
        let mut next = PipeStream::listen(&self.name, false)?;
        next.begin_connect()?;
        let mut stream = std::mem::replace(&mut self.listener, next);

        let pid = connected.and_then(|()| stream.client_pid());
        match pid.and_then(|pid| stream.begin_read().map(|()| pid)) {
            Ok(pid) if self.clients.len() < MAX_CLIENTS => {
                self.next_id += 1;
                self.clients.insert(ClientId(self.next_id), Client { stream, pid });
            }
            Ok(pid) => tracing::warn!(pid, "too many IPC clients"),
            Err(error) => tracing::debug!(%error, "client left before it was served"),
        }
        Ok(())
    }

    fn read(&mut self, id: ClientId) {
        let Some(client) = self.clients.get_mut(&id) else { return };
        let pid = client.pid;
        let request = client.stream.finish_read::<Request>();
        match request.and_then(|request| client.stream.begin_read().map(|()| request)) {
            Ok(request) => (self.on_event)(ServerEvent::Message { client: id, pid, request }),
            Err(error) => {
                if !matches!(error, IpcError::Disconnected) {
                    tracing::warn!(%error, pid, "dropping IPC client");
                }
                self.disconnect(id);
            }
        }
    }

    fn disconnect(&mut self, id: ClientId) {
        if self.clients.remove(&id).is_some() {
            (self.on_event)(ServerEvent::Disconnected { client: id });
        }
    }
}
