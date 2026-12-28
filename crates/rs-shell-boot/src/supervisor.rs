//! Starts the components, watches them, and answers the pipe.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use rs_ipc::{
    config::Config,
    handle::Handle,
    pipe::pipe_name,
    protocol::{
        Component, ComponentState, ComponentStatus, Event, LauncherPage, PROTOCOL_VERSION,
        PanicReason, RejectReason, Request, RunMode,
    },
    server::{ClientId, Server, ServerEvent},
};
use rs_ui::window::{Window, WindowHandler, WindowOptions, run_message_loop};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    System::Threading::PROCESS_CREATION_FLAGS,
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
            RegisterHotKey, SendInput, VIRTUAL_KEY, VK_BACK, VK_LWIN, VK_RWIN, VK_SPACE,
        },
        WindowsAndMessaging::{
            AllowSetForegroundWindow, GetMessageW, KillTimer, MSG, PostMessageW, SetTimer,
            WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_ENDSESSION, WM_HOTKEY, WM_TIMER, WS_POPUP,
        },
    },
};

use crate::{
    autorun,
    child::Child,
    job::Job,
    policy::{Decision, RestartPolicy},
    recovery::{self, Running, Shared},
    setup, update,
};

const WM_APP_IPC: u32 = WM_APP + 1;
const WM_APP_CHILD_EXITED: u32 = WM_APP + 2;
const WM_APP_EXPLORER_EXITED: u32 = WM_APP + 3;

const PING_TIMER: usize = 1;
const UPDATE_TIMER: usize = 4;
/// Soon after the start, but not in the middle of it, in milliseconds.
const FIRST_LOOK: u32 = 30 * 1000;
/// Then every two hours. It is one small question to GitHub.
const LOOK_INTERVAL: u32 = 2 * 60 * 60 * 1000;
const READY_TIMER: usize = 5;
/// The screen of the sign-in does not wait longer than this for the desktop, in milliseconds.
const READY_LIMIT: u32 = 4000;
/// Before each program that is started ahead.
const REHEARSAL_DELAY: Duration = Duration::from_millis(1200);
const EXPLORER_TIMER: usize = 3;
/// Windows starts explorer.exe again when it crashes. It gets this long, in milliseconds.
const EXPLORER_GRACE: u32 = 3000;
const WINDOWS_KEY_TIMER: usize = 2;
/// Only while the Windows key is held.
const WINDOWS_KEY_INTERVAL: u32 = 15;
/// Where the keys cannot be seen, a shortcut has this long to say that it was one.
const BLIND_WAIT: Duration = Duration::from_millis(350);
/// Slot `i` uses timer `RESTART_TIMER + i`.
const RESTART_TIMER: usize = 100;

const PING_INTERVAL: Duration = Duration::from_secs(10);
/// Unanswered pings before a component counts as hung.
const MAX_MISSED_PINGS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lifetime {
    /// Runs all the time in both modes.
    Always,
    /// explorer.exe does this job in a dry run.
    ShellOnly,
    /// Starts when asked for and ends by itself.
    OnDemand,
}

struct Spec {
    component: Component,
    exe: &'static str,
    lifetime: Lifetime,
}

const COMPONENTS: [Spec; 3] = [
    // Lowest first, so that the first thing on the screen is the desktop.
    Spec { component: Component::Desktop, exe: "rs-desktop.exe", lifetime: Lifetime::ShellOnly },
    Spec { component: Component::Bar, exe: "rs-bar.exe", lifetime: Lifetime::Always },
    Spec { component: Component::Launcher, exe: "rs-launcher.exe", lifetime: Lifetime::OnDemand },
];

const LAUNCHER_HOTKEY: i32 = 1;
/// Reserved, and never assigned to anything.
const UNASSIGNED: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
const WINDOWS_KEY_HOTKEYS: [(i32, VIRTUAL_KEY); 2] = [(2, VK_LWIN), (3, VK_RWIN)];

struct Slot {
    spec: &'static Spec,
    child: Option<Child>,
    policy: RestartPolicy,
    restart_delay: Duration,
    missed_pings: u32,
    disabled: bool,
}

struct Supervisor {
    shared: Arc<Shared>,
    pipe: String,
    inbox: Receiver<ServerEvent>,
    slots: RefCell<Vec<Slot>>,
    clients: RefCell<HashMap<ClientId, Component>>,
    /// What the launcher shows, or showed last.
    page: Cell<LauncherPage>,
    /// Opens as soon as the other page has closed.
    next_page: Cell<Option<LauncherPage>>,
    /// The Windows key went down at this time, but its state cannot be seen.
    blind: Cell<Option<Instant>>,
    /// The explorer.exe that is the shell, in a dry run.
    explorer: RefCell<Option<Child>>,
    /// Shows Store apps, see `rs_ui::host`.
    app_host: RefCell<Option<Child>>,
    /// When Start was opened without knowing whether the key was part of a shortcut.
    guessed: Cell<Option<Instant>>,
    /// Who has not drawn anything yet, while the sign-in waits for them.
    unready: RefCell<Vec<Component>>,
    /// Startup programs come after that.
    autorun: Cell<bool>,
}

pub fn run(mode: RunMode, autorun: bool) -> anyhow::Result<()> {
    if mode == RunMode::Shell && recovery::explorer_is_shell() {
        bail!("explorer.exe is the running shell; use --dry-run to run beside it");
    }
    let shared = Arc::new(Shared::new(mode).context("could not create the job object")?);

    // Before anything that could go wrong, so there is always a way out.
    start_panic_hotkey(Arc::clone(&shared))?;

    let pipe = pipe_name(mode)?;
    let (sender, inbox) = mpsc::channel();
    let supervisor = Rc::new(Supervisor {
        shared: Arc::clone(&shared),
        pipe: pipe.clone(),
        inbox,
        page: Cell::new(LauncherPage::Start),
        blind: Cell::new(None),
        guessed: Cell::new(None),
        unready: RefCell::default(),
        autorun: Cell::new(autorun),
        app_host: RefCell::default(),
        explorer: RefCell::default(),
        next_page: Cell::new(None),
        slots: RefCell::new(
            COMPONENTS
                .iter()
                .map(|spec| Slot {
                    spec,
                    child: None,
                    policy: RestartPolicy::default(),
                    restart_delay: Duration::ZERO,
                    missed_pings: 0,
                    disabled: false,
                })
                .collect(),
        ),
        clients: RefCell::default(),
    });
    // A hidden top-level window, not a message-only one: those never get WM_ENDSESSION.
    let window = Window::create(
        &WindowOptions {
            class: "rs-shell-boot",
            title: "rs-shell-boot",
            style: WS_POPUP,
            ex_style: WINDOW_EX_STYLE(0),
            rect: RECT::default(),
        },
        supervisor.clone(),
    )
    .context("could not create the supervisor window")?;
    let hwnd = window.hwnd();

    let target = hwnd.0 as isize;
    let server = Server::start(&pipe, move |event| {
        if sender.send(event).is_ok() {
            // SAFETY: posting to a window from another thread is allowed; no pointers involved.
            let _ = unsafe {
                PostMessageW(Some(HWND(target as *mut _)), WM_APP_IPC, WPARAM(0), LPARAM(0))
            };
        }
    })?;
    let _ = shared.server.set(server);
    tracing::info!(mode = mode.as_arg(), pipe, "supervisor ready");

    if mode == RunMode::Shell {
        supervisor.unready.replace(vec![Component::Desktop, Component::Bar]);
        // SAFETY: `hwnd` is our live window and no callback is passed.
        if unsafe { SetTimer(Some(hwnd), READY_TIMER, READY_LIMIT, None) } == 0 {
            supervisor.show_desktop(hwnd);
        }
    }
    let wanted = COMPONENTS.iter().enumerate().filter(|(_, spec)| match spec.lifetime {
        Lifetime::Always => true,
        Lifetime::ShellOnly => mode == RunMode::Shell,
        Lifetime::OnDemand => false,
    });
    // At the same time: a virus scanner may keep each of them for a while.
    std::thread::scope(|scope| {
        let (shared, args) = (&*shared, ["--mode", mode.as_arg(), "--pipe", &pipe]);
        let started: Vec<_> = wanted
            .map(|(index, spec)| (index, scope.spawn(move || create(spec.exe, &args, &shared.job))))
            .collect();
        for (index, thread) in started {
            let created = thread.join().unwrap_or_else(|_| Err(anyhow::anyhow!("it panicked")));
            supervisor.adopt(hwnd, index, created);
        }
    });
    register_launcher_hotkeys(hwnd, mode);
    if mode == RunMode::DryRun && !supervisor.watch_explorer(hwnd) {
        // SAFETY: `hwnd` is our live window and no callback is passed.
        unsafe { SetTimer(Some(hwnd), EXPLORER_TIMER, EXPLORER_GRACE, None) };
    }
    // SAFETY: `hwnd` is our live window and no callback is passed.
    unsafe { SetTimer(Some(hwnd), PING_TIMER, PING_INTERVAL.as_millis() as u32, None) };
    if setup::is_installed() {
        // SAFETY: as above.
        unsafe { SetTimer(Some(hwnd), UPDATE_TIMER, FIRST_LOOK, None) };
    }

    run_message_loop().context("the message loop failed")?;
    Ok(())
}

/// Those that somebody wants soon.
fn rehearse(shared: Arc<Shared>) {
    let work = move || {
        for exe in ["rs-launcher.exe", "rs-files.exe"] {
            // The desktop still fetches its icons.
            std::thread::sleep(REHEARSAL_DELAY);
            let done = component_path(exe)
                .map_err(anyhow::Error::from)
                .and_then(|path| Ok(Child::rehearse(&path, &shared.job)?));
            if let Err(error) = done {
                tracing::debug!(%error, exe, "could not start it ahead");
            }
        }
    };
    if let Err(error) = std::thread::Builder::new().name("rehearse".into()).spawn(work) {
        tracing::warn!(%error, "could not start a thread");
    }
}

fn register_launcher_hotkeys(hwnd: HWND, mode: RunMode) {
    let register = |id, modifiers, key: VIRTUAL_KEY, name: &str| {
        // SAFETY: `hwnd` is our live window; it gets WM_HOTKEY.
        match unsafe { RegisterHotKey(Some(hwnd), id, modifiers | MOD_NOREPEAT, key.0.into()) } {
            Ok(()) => tracing::info!(name, "launcher hotkey registered"),
            Err(error) => tracing::warn!(%error, name, "launcher hotkey is taken"),
        }
    };
    register(LAUNCHER_HOTKEY, MOD_ALT, VK_SPACE, "Alt+Space");
    // explorer.exe owns the Windows key while it runs.
    if mode == RunMode::Shell {
        for (id, key) in WINDOWS_KEY_HOTKEYS {
            register(id, MOD_WIN, key, "Windows key");
        }
    }
}

/// Ctrl+Alt+Shift+Backspace, on its own thread so that it works while the main thread is stuck.
fn start_panic_hotkey(shared: Arc<Shared>) -> anyhow::Result<()> {
    std::thread::Builder::new().name("panic-hotkey".into()).spawn(move || {
        let modifiers = MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
        // SAFETY: no window: WM_HOTKEY arrives in this thread's own queue.
        if let Err(error) = unsafe { RegisterHotKey(None, 1, modifiers, VK_BACK.0.into()) } {
            tracing::error!(%error, "Ctrl+Alt+Shift+Backspace is taken; use --panic instead");
            return;
        }
        tracing::info!("panic hotkey registered");
        let mut msg = MSG::default();
        // SAFETY: `msg` is a valid out-pointer.
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            if msg.message == WM_HOTKEY {
                shared.leave(PanicReason::UserRequest);
            }
        }
    })?;
    Ok(())
}

impl WindowHandler for Supervisor {
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _l: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_APP_IPC => self.drain_inbox(hwnd),
            WM_APP_CHILD_EXITED => self.child_exited(hwnd, w.0 as u32),
            WM_TIMER if w.0 == PING_TIMER => self.ping(),
            WM_TIMER if w.0 == READY_TIMER => {
                tracing::warn!(missing = ?self.unready.borrow(), "not waiting any longer");
                self.show_desktop(hwnd);
            }
            WM_TIMER if w.0 == UPDATE_TIMER => {
                // SAFETY: `hwnd` is our live window and no callback is passed.
                unsafe { SetTimer(Some(hwnd), UPDATE_TIMER, LOOK_INTERVAL, None) };
                if Config::load().is_ok_and(|config| config.updates.automatic) {
                    update::look();
                }
            }
            WM_APP_EXPLORER_EXITED => {
                tracing::warn!("explorer.exe has ended");
                // SAFETY: `hwnd` is our live window and no callback is passed.
                unsafe { SetTimer(Some(hwnd), EXPLORER_TIMER, EXPLORER_GRACE, None) };
            }
            WM_TIMER if w.0 == EXPLORER_TIMER => {
                // SAFETY: `hwnd` is our live window.
                let _ = unsafe { KillTimer(Some(hwnd), EXPLORER_TIMER) };
                if !self.watch_explorer(hwnd) {
                    self.shared.take_over();
                }
            }
            WM_HOTKEY if w.0 as i32 == LAUNCHER_HOTKEY => {
                self.toggle_launcher(hwnd, LauncherPage::Search)
            }
            WM_HOTKEY => {
                if self.app_host.borrow().is_some() {
                    keep_windows_start_closed();
                }
                forget_pressed_keys();
                self.blind.set((!windows_key_held()).then(Instant::now));
                // SAFETY: `hwnd` is our live window and no callback is passed.
                unsafe { SetTimer(Some(hwnd), WINDOWS_KEY_TIMER, WINDOWS_KEY_INTERVAL, None) };
            }
            WM_TIMER if w.0 == WINDOWS_KEY_TIMER => self.follow_windows_key(hwnd),
            WM_TIMER if w.0 >= RESTART_TIMER => {
                // SAFETY: `hwnd` is our live window.
                let _ = unsafe { KillTimer(Some(hwnd), w.0) };
                self.start(hwnd, w.0 - RESTART_TIMER);
            }
            // `taskkill` without /F, for example: leave in an orderly way.
            WM_CLOSE => self.shared.leave(PanicReason::UserRequest),
            // Signing out. Exiting closes the job, which ends the components.
            WM_ENDSESSION if w.0 != 0 => {
                tracing::info!("the session is ending");
                std::process::exit(0);
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

impl Supervisor {
    fn send(&self, client: ClientId, event: Event) {
        if let Some(server) = self.shared.server.get()
            && let Err(error) = server.send(client, event)
        {
            tracing::error!(%error, "could not queue an IPC message");
        }
    }

    fn is_ready(&self, hwnd: HWND, component: Component) {
        let mut unready = self.unready.borrow_mut();
        let before = unready.len();
        unready.retain(|waiting| *waiting != component);
        if unready.is_empty() && before > 0 {
            drop(unready);
            self.show_desktop(hwnd);
        }
    }

    /// Windows takes its own screen away. Until then nobody sees how things appear one by one.
    fn show_desktop(&self, hwnd: HWND) {
        // SAFETY: `hwnd` is our live window. There may be no timer, which is fine.
        let _ = unsafe { KillTimer(Some(hwnd), READY_TIMER) };
        self.unready.take();
        recovery::signal_shell_ready();
        tracing::info!(age = ?rs_ui::view::process_age(), "the desktop is there");
        if self.autorun.take() {
            autorun::start();
        }
        rehearse(Arc::clone(&self.shared));
    }

    fn tell_bar(&self, event: Event) {
        for (&client, &component) in self.clients.borrow().iter() {
            if component == Component::Bar {
                self.send(client, event.clone());
            }
        }
    }

    fn start(&self, hwnd: HWND, index: usize) {
        if self.shared.is_leaving() {
            return;
        }
        let Some(spec) = COMPONENTS.get(index) else { return };
        let mut args = vec!["--mode", self.shared.mode.as_arg(), "--pipe", &self.pipe];
        if spec.component == Component::Launcher {
            match self.page.get() {
                LauncherPage::Start => {}
                LauncherPage::Search => args.push("--search"),
                LauncherPage::Run => args.push("--run"),
            }
        }
        self.adopt(hwnd, index, create(spec.exe, &args, &self.shared.job));
    }

    /// Watches over a component from now on, or deals with its failure.
    fn adopt(&self, hwnd: HWND, index: usize, created: anyhow::Result<(u32, Handle)>) {
        let spawned = {
            let mut slots = self.slots.borrow_mut();
            let Some(slot) = slots.get_mut(index) else { return };
            let result = created.and_then(|(pid, process)| {
                Child::watch(pid, process, hwnd, WM_APP_CHILD_EXITED)
                    .context("could not watch a component")
            });
            slot.missed_pings = 0;
            slot.restart_delay = Duration::ZERO;
            match result {
                Ok(child) => {
                    tracing::info!(exe = slot.spec.exe, pid = child.pid(), "component started");
                    if let Ok(mut components) = self.shared.components.lock() {
                        components.push(Running {
                            pid: child.pid(),
                            process: Arc::clone(child.process()),
                            client: None,
                        });
                    }
                    slot.child = Some(child);
                    true
                }
                Err(error) => {
                    tracing::error!("{error:#}");
                    false
                }
            }
        };
        if !spawned && COMPONENTS[index].lifetime != Lifetime::OnDemand {
            // Same limits as a crash, so a missing file ends in explorer.exe, not in a loop.
            self.failed(hwnd, index);
        }
    }

    /// Windows reports the key when it goes down, but it means Start only if it comes up again
    /// without any other key in between: Win+E is not Start.
    fn follow_windows_key(&self, hwnd: HWND) {
        let blind = self.blind.get();
        let used = other_key_pressed();
        let wait = match blind {
            Some(since) => since.elapsed() < BLIND_WAIT,
            None => windows_key_held(),
        };
        if wait && !used {
            return;
        }
        // SAFETY: `hwnd` is our live window.
        let _ = unsafe { KillTimer(Some(hwnd), WINDOWS_KEY_TIMER) };
        if !used {
            self.guessed.set(blind.map(|_| Instant::now()));
            self.toggle_launcher(hwnd, LauncherPage::Start);
        }
    }

    /// The key was part of a shortcut. If Start is open already because that could not be seen, it
    /// closes again.
    fn shortcut_used(&self, hwnd: HWND) {
        // SAFETY: `hwnd` is our live window.
        let _ = unsafe { KillTimer(Some(hwnd), WINDOWS_KEY_TIMER) };
        self.blind.set(None);
        let guessed = self.guessed.take().is_some_and(|at| at.elapsed() < Duration::from_secs(3));
        if guessed && self.page.get() == LauncherPage::Start {
            for (&client, &component) in self.clients.borrow().iter() {
                if component == Component::Launcher {
                    self.send(client, Event::Quit);
                }
            }
        }
    }

    fn toggle_launcher(&self, hwnd: HWND, page: LauncherPage) {
        let index = COMPONENTS.iter().position(|spec| spec.component == Component::Launcher);
        let Some(index) = index else { return };
        let running = self.slots.borrow()[index].child.as_ref().map(Child::pid);
        if running.is_some() {
            self.next_page.set((page != self.page.get()).then_some(page));
            // Nobody to tell yet if it is still starting: then it just stays open.
            for (&client, &component) in self.clients.borrow().iter() {
                if component == Component::Launcher {
                    self.send(client, Event::Quit);
                }
            }
            return;
        }
        self.page.set(page);
        self.start(hwnd, index);
        if let Some(child) = &self.slots.borrow()[index].child {
            // We hold this right after a hotkey, or have it from the bar after a click.
            // SAFETY: no pointers are passed.
            if let Err(error) = unsafe { AllowSetForegroundWindow(child.pid()) } {
                tracing::debug!(%error, "the launcher may open without the keyboard focus");
            }
        }
    }

    /// Beside explorer.exe there is no desktop of ours, and minimized windows are its business. So
    /// when it ends for good, we have to be more than a guest. `false` if it is not the shell now.
    fn watch_explorer(&self, hwnd: HWND) -> bool {
        let Some((pid, process)) = recovery::shell_process() else { return false };
        match Child::watch(pid, process, hwnd, WM_APP_EXPLORER_EXITED) {
            Ok(child) => {
                // The old one is dropped outside of the borrow: that waits for its callback.
                let old = self.explorer.replace(Some(child));
                drop(old);
            }
            Err(error) => tracing::warn!(%error, "cannot tell when explorer.exe ends"),
        }
        true
    }

    /// In our job, so that it ends with us.
    fn host_store_apps(&self, hwnd: HWND) {
        let mut host = self.app_host.borrow_mut();
        if host.is_some() || self.shared.mode != RunMode::Shell {
            return;
        }
        let Some(program) = rs_ui::host::program() else { return };
        match Child::spawn(&program, &[], &self.shared.job, hwnd, WM_APP_CHILD_EXITED) {
            Ok(child) => {
                tracing::info!(pid = child.pid(), "Store apps can show their windows");
                *host = Some(child);
            }
            Err(error) => tracing::error!(%error, "could not start {}", rs_ui::host::PROGRAM),
        }
    }

    fn child_exited(&self, hwnd: HWND, pid: u32) {
        // The component's last messages may still be queued behind this one.
        self.drain_inbox(hwnd);
        let found = {
            let mut slots = self.slots.borrow_mut();
            slots
                .iter_mut()
                .enumerate()
                .find(|(_, slot)| slot.child.as_ref().is_some_and(|child| child.pid() == pid))
                .and_then(|(index, slot)| slot.child.take().map(|child| (index, child)))
        };
        let Some((index, child)) = found else {
            // The next app that needs it starts it again.
            let gone = self.app_host.borrow_mut().take_if(|host| host.pid() == pid);
            if gone.is_some() {
                tracing::warn!(pid, "the host of Store apps has ended");
            }
            return;
        };
        if let Ok(mut components) = self.shared.components.lock() {
            components.retain(|running| running.pid != pid);
        }
        if self.shared.is_leaving() {
            return;
        }
        let code = child.exit_code().unwrap_or_default();
        self.shared.release_owned_by(pid);
        if COMPONENTS[index].lifetime == Lifetime::OnDemand {
            self.tell_bar(Event::LauncherOpen(None));
            if code != 0 {
                tracing::error!(pid, code = format_args!("{code:#x}"), "launcher crashed");
            }
            if let Some(page) = self.next_page.take() {
                self.toggle_launcher(hwnd, page);
            }
            return;
        }
        tracing::error!(pid, code = format_args!("{code:#x}"), "component exited unexpectedly");
        self.failed(hwnd, index);
    }

    fn failed(&self, hwnd: HWND, index: usize) {
        let mut slots = self.slots.borrow_mut();
        let slot = &mut slots[index];
        let component = slot.spec.component;
        match slot.policy.on_crash(Instant::now()) {
            Decision::RestartAfter(delay) => {
                tracing::warn!(?component, ?delay, "restarting");
                slot.restart_delay = delay;
                // SAFETY: `hwnd` is our live window and no callback is passed.
                unsafe {
                    SetTimer(Some(hwnd), RESTART_TIMER + index, delay.as_millis() as u32, None)
                };
            }
            Decision::GiveUp if component == Component::Bar => {
                drop(slots);
                self.shared.leave(PanicReason::CrashLoop(component));
            }
            // The session is usable without a wallpaper.
            Decision::GiveUp => {
                tracing::error!(?component, "given up after too many crashes");
                slot.disabled = true;
            }
        }
    }

    fn ping(&self) {
        let mut targets = Vec::new();
        for slot in self.slots.borrow_mut().iter_mut() {
            let Some(child) = &slot.child else { continue };
            if slot.missed_pings >= MAX_MISSED_PINGS {
                tracing::error!(pid = child.pid(), "component is not responding");
                // Its exit is reported like any other crash.
                child.kill();
                continue;
            }
            // Counted even before the component connects, so one that never does is replaced.
            slot.missed_pings += 1;
            targets.push(slot.spec.component);
        }
        for (&client, component) in self.clients.borrow().iter() {
            if targets.contains(component) {
                self.send(client, Event::Ping);
            }
        }
    }

    fn drain_inbox(&self, hwnd: HWND) {
        while let Ok(event) = self.inbox.try_recv() {
            match event {
                ServerEvent::Message { client, pid, request } => {
                    self.request(hwnd, client, pid, request);
                }
                ServerEvent::Disconnected { client } => {
                    self.clients.borrow_mut().remove(&client);
                }
            }
        }
    }

    fn request(&self, hwnd: HWND, client: ClientId, pid: u32, request: Request) {
        if let Request::Hello { protocol, component, pid: claimed } = request {
            return self.hello(client, pid, protocol, component, claimed);
        }
        let Some(component) = self.clients.borrow().get(&client).copied() else {
            return self.send(client, Event::Rejected(RejectReason::HelloRequired));
        };
        tracing::debug!(?component, pid, ?request, "request");
        match request {
            Request::Hello { .. } => {}
            Request::Pong => {
                let mut slots = self.slots.borrow_mut();
                if let Some(slot) = slots.iter_mut().find(|slot| slot.spec.component == component) {
                    slot.missed_pings = 0;
                }
            }
            Request::Ready => self.is_ready(hwnd, component),
            Request::Reserve(reservation) => {
                if let Ok(mut reservations) = self.shared.reservations.lock() {
                    reservations.push((pid, reservation));
                }
            }
            Request::Release(reservation) => {
                if let Ok(mut reservations) = self.shared.reservations.lock() {
                    reservations.retain(|entry| *entry != (pid, reservation));
                }
            }
            Request::ToggleLauncher(page) => self.toggle_launcher(hwnd, page),
            Request::ShortcutUsed => self.shortcut_used(hwnd),
            Request::HostStoreApps => {
                self.host_store_apps(hwnd);
                self.send(client, Event::Ack);
            }
            Request::PinToBar(program) => self.tell_bar(Event::Pin(program)),
            Request::ReloadConfig => {
                for (&target, &kind) in self.clients.borrow().iter() {
                    if kind != Component::Cli {
                        self.send(target, Event::ConfigChanged);
                    }
                }
                self.send(client, Event::Ack);
            }
            Request::GetStatus => {
                let event = Event::Status { mode: self.shared.mode, components: self.status() };
                self.send(client, event);
            }
            Request::Panic(reason) => {
                self.send(client, Event::Ack);
                self.shared.leave(reason);
            }
        }
    }

    fn hello(&self, client: ClientId, pid: u32, protocol: u16, component: Component, claimed: u32) {
        // Any program of this user can open the pipe, but only our own child may be the bar.
        let known = match component {
            Component::Cli => true,
            _ => self.slots.borrow().iter().any(|slot| {
                slot.spec.component == component
                    && slot.child.as_ref().is_some_and(|child| child.pid() == pid)
            }),
        };
        let problem = if protocol != PROTOCOL_VERSION {
            Some(RejectReason::ProtocolMismatch { expected: PROTOCOL_VERSION })
        } else if claimed != pid || !known {
            Some(RejectReason::UnknownProcess)
        } else {
            None
        };
        if let Some(reason) = problem {
            tracing::warn!(pid, ?component, ?reason, "rejected an IPC client");
            return self.send(client, Event::Rejected(reason));
        }
        self.clients.borrow_mut().insert(client, component);
        if component == Component::Launcher {
            self.tell_bar(Event::LauncherOpen(Some(self.page.get())));
        }
        if let Ok(mut components) = self.shared.components.lock()
            && let Some(running) = components.iter_mut().find(|running| running.pid == pid)
        {
            running.client = Some(client);
        }
        self.send(client, Event::Welcome { mode: self.shared.mode });
    }

    fn status(&self) -> Vec<ComponentStatus> {
        let now = Instant::now();
        self.slots
            .borrow_mut()
            .iter_mut()
            .map(|slot| ComponentStatus {
                component: slot.spec.component,
                pid: slot.child.as_ref().map(Child::pid),
                state: if slot.child.is_some() {
                    ComponentState::Running
                } else if slot.disabled {
                    ComponentState::Disabled
                } else if slot.restart_delay.is_zero() {
                    ComponentState::Idle
                } else {
                    let delay_ms = slot.restart_delay.as_millis() as u32;
                    ComponentState::WaitingToRestart { delay_ms }
                },
                recent_crashes: slot.policy.recent(now) as u32,
            })
            .collect()
    }
}

fn key_state(key: u16) -> u16 {
    // SAFETY: no pointers are passed.
    unsafe { GetAsyncKeyState(key.into()) as u16 }
}

/// The lowest bit says that a key was pressed since the last question, so quick presses between
/// two timer ticks are not missed.
fn other_key_pressed() -> bool {
    let mut pressed = false;
    // Mouse buttons count as well. Every key is asked, because asking resets the bit.
    let ours = [VK_LWIN.0, VK_RWIN.0, UNASSIGNED.0];
    for key in (1..=0xfe).filter(|key| !ours.contains(key)) {
        pressed |= key_state(key) & 0x8001 != 0;
    }
    pressed
}

/// Always `false` while a program with administrator rights is in front: Windows hides the keys
/// from us then.
fn windows_key_held() -> bool {
    [VK_LWIN, VK_RWIN].into_iter().any(|key| key_state(key.0) & 0x8000 != 0)
}

/// The host of Store apps opens the Start menu of Windows with this key, besides ours. A key that
/// no keyboard has makes it a shortcut, which means nothing to either.
fn keep_windows_start_closed() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: UNASSIGNED, dwFlags: flags, ..Default::default() },
        },
    };
    let events = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    // SAFETY: the size is that of the structure.
    if unsafe { SendInput(&events, size_of::<INPUT>() as i32) } != 2 {
        tracing::debug!("Windows did not take the key");
    }
}

fn forget_pressed_keys() {
    let _ = other_key_pressed();
}

/// Starts a component, on any thread.
fn create(exe: &str, args: &[&str], job: &Job) -> anyhow::Result<(u32, Handle)> {
    let path = component_path(exe)?;
    Child::create(&path, args, job, PROCESS_CREATION_FLAGS(0))
        .with_context(|| format!("could not start {}", path.display()))
}

/// Components live next to this executable.
fn component_path(exe: &str) -> std::io::Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name(exe))
}
