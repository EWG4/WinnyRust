//! The component and CLI end of the pipe.

use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    thread::JoinHandle,
    time::Duration,
};

use windows::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::Threading::{INFINITE, WaitForMultipleObjects},
};

use crate::{
    IpcError, Result,
    handle::Event as WakeEvent,
    pipe::PipeStream,
    protocol::{Component, Event, PROTOCOL_VERSION, Request},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum ClientEvent {
    Event(Event),
    Disconnected,
}

enum Command {
    Send(Request),
    Stop,
}

/// A long-lived connection served by its own thread. Dropping it flushes queued requests.
pub struct Client {
    commands: Sender<Command>,
    wake: Arc<WakeEvent>,
    thread: Option<JoinHandle<()>>,
}

impl Client {
    /// Connects and introduces this process. `on_event` runs on the client thread and must
    /// only hand the event over (for example with `PostMessageW`).
    pub fn start(
        name: &str,
        component: Component,
        on_event: impl Fn(ClientEvent) + Send + 'static,
    ) -> Result<Self> {
        let mut stream = PipeStream::connect(name, CONNECT_TIMEOUT)?;
        stream.write(&hello(component))?;
        stream.begin_read()?;

        let (commands, receiver) = mpsc::channel();
        let wake = Arc::new(WakeEvent::auto_reset()?);
        let thread_wake = Arc::clone(&wake);
        let thread = std::thread::Builder::new().name("ipc-client".into()).spawn(move || {
            if let Err(error) = run(&mut stream, &receiver, &thread_wake, &on_event) {
                if !matches!(error, IpcError::Disconnected) {
                    tracing::warn!(%error, "IPC client stopped");
                }
                on_event(ClientEvent::Disconnected);
            }
        })?;
        Ok(Self { commands, wake, thread: Some(thread) })
    }

    /// Queues a request. Never blocks.
    pub fn send(&self, request: Request) -> Result<()> {
        self.queue(Command::Send(request))
    }

    fn queue(&self, command: Command) -> Result<()> {
        self.commands.send(command).map_err(|_| IpcError::Stopped)?;
        Ok(self.wake.set()?)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // A failure means the thread is already gone, which is what we want.
        let _ = self.queue(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn hello(component: Component) -> Request {
    Request::Hello { protocol: PROTOCOL_VERSION, component, pid: std::process::id() }
}

fn run(
    stream: &mut PipeStream,
    receiver: &Receiver<Command>,
    wake: &WakeEvent,
    on_event: &dyn Fn(ClientEvent),
) -> Result<()> {
    loop {
        while let Ok(command) = receiver.try_recv() {
            match command {
                Command::Send(request) => stream.write(&request)?,
                Command::Stop => return Ok(()),
            }
        }
        // SAFETY: both handles are borrowed from live objects for the whole wait.
        let signaled =
            unsafe { WaitForMultipleObjects(&[wake.raw(), stream.completion()], false, INFINITE) };
        match signaled.0.wrapping_sub(WAIT_OBJECT_0.0) {
            0 => {}
            1 => {
                let event = stream.finish_read::<Event>()?;
                stream.begin_read()?;
                on_event(ClientEvent::Event(event));
            }
            _ => return Err(windows::core::Error::from_thread().into()),
        }
    }
}

pub struct Reply {
    pub event: Event,
    pub server_pid: u32,
}

/// One-shot request for the CLI. Fails with `Disconnected` if no server is running.
pub fn request(name: &str, request: &Request, timeout: Duration) -> Result<Reply> {
    let mut stream = PipeStream::connect(name, timeout)?;
    let server_pid = stream.server_pid()?;
    stream.write(&hello(Component::Cli))?;
    match read(&mut stream, timeout)? {
        Event::Welcome { .. } => {}
        event => return Ok(Reply { event, server_pid }),
    }
    stream.write(request)?;
    Ok(Reply { event: read(&mut stream, timeout)?, server_pid })
}

fn read(stream: &mut PipeStream, timeout: Duration) -> Result<Event> {
    stream.begin_read()?;
    if stream.wait(timeout)? { stream.finish_read() } else { Err(IpcError::Timeout) }
}
