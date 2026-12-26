//! Getting back to explorer.exe. Written to work when other parts of the supervisor do not.

use std::{
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Context;
use rs_ipc::{
    IpcError, client,
    handle::Handle,
    pipe::pipe_name,
    protocol::{Event, PanicReason, Rect, Request, Reservation, RunMode},
    server::{ClientId, Server},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT, WAIT_OBJECT_0, WPARAM},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            RemoteDesktop::{ProcessIdToSessionId, WTSSendMessageW},
            SystemInformation::GetSystemWindowsDirectoryW,
            Threading::{
                CREATE_BREAKAWAY_FROM_JOB, OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
                TerminateProcess, WaitForMultipleObjects, WaitForSingleObject,
            },
        },
        UI::{
            Shell::{ABM_REMOVE, APPBARDATA, SHAppBarMessage},
            WindowsAndMessaging::{
                FindWindowExW, GetShellWindow, GetWindowThreadProcessId, HWND_BROADCAST,
                MB_ICONWARNING, MB_OK, MESSAGEBOX_RESULT, PostMessageW, SPI_SETWORKAREA,
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendNotifyMessageW, SystemParametersInfoW,
                WM_CLOSE, WM_SETTINGCHANGE,
            },
        },
    },
    core::{PCWSTR, w},
};

use crate::{job::Job, registry};

/// How long components get to clean up after themselves before the job is terminated.
const QUIT_GRACE: Duration = Duration::from_millis(500);
/// Every process name rs-shell uses, supervisor first so it cannot restart the others.
const PROCESS_NAMES: [&str; 4] =
    ["rs-shell-boot.exe", "rs-bar.exe", "rs-launcher.exe", "rs-desktop.exe"];

/// State that both the main thread and the panic-hotkey thread need.
pub struct Shared {
    pub mode: RunMode,
    pub job: Job,
    pub server: OnceLock<Server>,
    pub components: Mutex<Vec<Running>>,
    /// Screen space taken by a component, with the owner's process id.
    pub reservations: Mutex<Vec<(u32, Reservation)>>,
    leaving: AtomicBool,
}

/// What recovery needs to know about a live component.
pub struct Running {
    pub pid: u32,
    pub process: Arc<Handle>,
    pub client: Option<ClientId>,
}

impl Shared {
    pub fn new(mode: RunMode) -> windows::core::Result<Self> {
        Ok(Self {
            mode,
            job: Job::new()?,
            server: OnceLock::new(),
            components: Mutex::default(),
            reservations: Mutex::default(),
            leaving: AtomicBool::new(false),
        })
    }

    /// Restores explorer.exe and ends this process. Safe to call from any thread, even while the
    /// main thread is stuck: it never waits for another thread without a time limit.
    pub fn leave(&self, reason: PanicReason) -> ! {
        if self.leaving.swap(true, Ordering::SeqCst) {
            // Another thread is already doing this and will exit the process.
            loop {
                std::thread::park();
            }
        }
        tracing::warn!(?reason, mode = self.mode.as_arg(), "returning to explorer.exe");

        // First, so that the next sign-in is safe whatever happens below.
        if self.mode == RunMode::Shell {
            match registry::restore_explorer(registry::WINLOGON) {
                Ok(removed) => tracing::info!(removed, "shell registry value checked"),
                Err(error) => tracing::error!(%error, "could not restore the shell registry value"),
            }
        }
        self.stop_components();
        self.release_all();
        restore_taskbar();
        ensure_explorer();
        if let PanicReason::CrashLoop(component) = reason {
            alert(&format!(
                "The {component:?} component kept crashing, so rs-shell returned to Windows \
                 Explorer. Details are in %LOCALAPPDATA%\\rs-shell\\logs."
            ));
        }
        // Lets the IPC thread deliver a queued reply to `rs-shell-boot --panic`.
        std::thread::sleep(Duration::from_millis(50));
        tracing::info!("finished");
        std::process::exit(0)
    }

    /// explorer.exe is gone, so rs-shell becomes the whole shell instead of a guest beside it.
    pub fn take_over(&self) -> ! {
        if self.leaving.swap(true, Ordering::SeqCst) {
            loop {
                std::thread::park();
            }
        }
        tracing::warn!("explorer.exe has ended; taking over");
        self.stop_components();
        self.release_all();
        restore_taskbar();
        // Windows may have started one already, if rs-shell is the shell of this user.
        let is_there = pipe_name(RunMode::Shell).is_ok_and(|pipe| {
            client::request(&pipe, &Request::GetStatus, Duration::from_secs(1)).is_ok()
        });
        if is_there {
            tracing::info!("another supervisor is the shell already");
        } else if let Err(error) = crate::borrow::start("--skip-autorun", false) {
            tracing::error!("{error:#}");
            ensure_explorer();
        }
        std::process::exit(0)
    }

    pub fn is_leaving(&self) -> bool {
        self.leaving.load(Ordering::SeqCst)
    }

    fn stop_components(&self) {
        let mut handles = Vec::new();
        if let Some(components) = lock_briefly(&self.components) {
            for running in components.iter() {
                if let (Some(server), Some(client)) = (self.server.get(), running.client) {
                    let _ = server.send(client, Event::Quit);
                }
                handles.push(Arc::clone(&running.process));
            }
        }
        if !handles.is_empty() {
            let raw: Vec<_> = handles.iter().map(|handle| handle.raw()).collect();
            // SAFETY: `handles` keeps every process handle open during the wait.
            let wait = unsafe { WaitForMultipleObjects(&raw, true, QUIT_GRACE.as_millis() as u32) };
            tracing::info!(clean = wait == WAIT_OBJECT_0, "components stopped");
        }
        self.job.terminate();
    }

    fn release_all(&self) {
        if let Some(mut reservations) = lock_briefly(&self.reservations) {
            for (_, reservation) in reservations.drain(..) {
                release(reservation);
            }
        }
    }

    /// Gives back the space of a component that died without cleaning up.
    pub fn release_owned_by(&self, pid: u32) {
        let Ok(mut reservations) = self.reservations.lock() else { return };
        reservations.retain(|&(owner, reservation)| {
            if owner == pid {
                release(reservation);
            }
            owner != pid
        });
    }
}

/// Locks without risking a hang on a stuck thread.
fn lock_briefly<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    let deadline = Instant::now() + Duration::from_millis(200);
    loop {
        match mutex.try_lock() {
            Ok(guard) => return Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                tracing::error!("a lock is stuck; continuing without it");
                return None;
            }
        }
    }
}

fn release(reservation: Reservation) {
    tracing::info!(?reservation, "releasing screen space left behind");
    match reservation {
        Reservation::AppBar { hwnd } => {
            let mut data = APPBARDATA {
                cbSize: size_of::<APPBARDATA>() as u32,
                hWnd: HWND(hwnd as usize as *mut _),
                ..Default::default()
            };
            // SAFETY: `data` is initialized. explorer only uses the handle as a lookup key.
            unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
        }
        Reservation::WorkArea { original } => {
            let Rect { left, top, right, bottom } = original;
            let mut rect = RECT { left, top, right, bottom };
            // SAFETY: SPI_SETWORKAREA reads a RECT, which outlives the call. The notification is
            // sent without waiting, so a hung window cannot block recovery.
            unsafe {
                if let Err(error) = SystemParametersInfoW(
                    SPI_SETWORKAREA,
                    0,
                    Some((&raw mut rect).cast()),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                ) {
                    tracing::error!(%error, "could not restore the work area");
                }
                let _ = SendNotifyMessageW(
                    HWND_BROADCAST,
                    WM_SETTINGCHANGE,
                    WPARAM(SPI_SETWORKAREA.0 as usize),
                    LPARAM(0),
                );
            }
        }
    }
}

/// The explorer.exe that provides the desktop, to wait for its end.
pub fn shell_process() -> Option<(u32, Handle)> {
    let mut pid = 0;
    // SAFETY: `pid` is a valid out-pointer; a null window makes the call return 0.
    unsafe { GetWindowThreadProcessId(GetShellWindow(), Some(&mut pid)) };
    if !explorer_is_shell() {
        return None;
    }
    // SAFETY: the opened handle is ours.
    let process = unsafe { Handle::from_raw(OpenProcess(PROCESS_SYNCHRONIZE, false, pid).ok()?) };
    Some((pid, process))
}

/// Whether explorer.exe currently provides the desktop.
pub fn explorer_is_shell() -> bool {
    let mut pid = 0;
    // SAFETY: `pid` is a valid out-pointer; a null window makes the call return 0.
    unsafe { GetWindowThreadProcessId(GetShellWindow(), Some(&mut pid)) };
    pid != 0
        && processes().is_ok_and(|list| {
            list.iter().any(|(id, name)| *id == pid && name.eq_ignore_ascii_case("explorer.exe"))
        })
}

/// The bar does this itself when it exits normally. This covers one that was killed.
fn restore_taskbar() -> bool {
    match rs_ipc::desktops::restore() {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "showed the windows of other desktops"),
        Err(error) => tracing::warn!(%error, "could not show the windows of other desktops"),
    }
    rs_ipc::taskbar::restore().unwrap_or_else(|error| {
        tracing::error!(%error, "could not restore the Windows taskbar");
        false
    })
}

fn ensure_explorer() {
    if explorer_is_shell() {
        tracing::info!("explorer.exe is already the shell");
        return;
    }
    end_app_host();
    // An explorer.exe that only shows folder windows takes the new one for a request to open
    // another window, and does so besides becoming the shell.
    let others = processes()
        .is_ok_and(|list| list.iter().any(|(_, name)| name.eq_ignore_ascii_case("explorer.exe")));
    let known = if others { folder_windows() } else { Vec::new() };
    // A full path: recovery must not run some other explorer.exe found through the search path.
    // Without arguments, explorer becomes the shell because HKLM still names it.
    let result = windows_dir().and_then(|dir| {
        let path = dir.join("explorer.exe");
        // If we run inside someone else's job, try to keep explorer out of it.
        Command::new(&path)
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB.0)
            .spawn()
            .or_else(|_| Command::new(&path).spawn())
    });
    match result {
        Ok(child) => {
            tracing::info!(pid = child.id(), "started explorer.exe");
            if others {
                close_stray_window(&known);
            }
        }
        Err(error) => tracing::error!(%error, "could not start explorer.exe"),
    }
}

/// explorer.exe does not become the shell while this owns the shell window.
fn end_app_host() {
    let Ok(session) = session_of(std::process::id()) else { return };
    for (pid, name) in processes().unwrap_or_default() {
        if !name.eq_ignore_ascii_case(rs_ui::host::PROGRAM) || session_of(pid).ok() != Some(session)
        {
            continue;
        }
        // SAFETY: the opened handle is ours.
        let result = unsafe {
            OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid).and_then(|raw| {
                let process = Handle::from_raw(raw);
                TerminateProcess(process.raw(), 0)?;
                WaitForSingleObject(process.raw(), 2000);
                Ok(())
            })
        };
        match result {
            Ok(()) => tracing::info!(pid, "ended {name}"),
            Err(error) => tracing::error!(%error, pid, "could not end {name}"),
        }
    }
}

pub fn folder_windows() -> Vec<HWND> {
    let mut found = Vec::new();
    let mut previous = None;
    loop {
        // SAFETY: static strings, and handles passed by value.
        let next = unsafe { FindWindowExW(None, previous, w!("CabinetWClass"), PCWSTR::null()) };
        let Ok(hwnd) = next else { return found };
        found.push(hwnd);
        previous = Some(hwnd);
    }
}

/// Closes the one folder window that nobody asked for, if it appears.
pub fn close_stray_window(known: &[HWND]) {
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut asked = false;
    while Instant::now() < deadline {
        let stray = folder_windows().into_iter().find(|hwnd| !known.contains(hwnd));
        match stray {
            Some(stray) => {
                // Too early, and explorer ignores it. So it is asked until the window is gone.
                std::thread::sleep(Duration::from_millis(300));
                // SAFETY: posting takes no pointers.
                let _ = unsafe { PostMessageW(Some(stray), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                asked = true;
            }
            None if asked => {
                tracing::info!("closed an extra folder window");
                return;
            }
            None => {}
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn windows_dir() -> std::io::Result<PathBuf> {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is writable and its length is passed with it.
    let length = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || length > buffer.len() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(PathBuf::from(String::from_utf16_lossy(&buffer[..length])))
}

/// A program in `System32`, never another one of that name.
pub fn system_file(name: &str) -> std::io::Result<PathBuf> {
    Ok(windows_dir()?.join("System32").join(name))
}

/// Shows a message box owned by Windows, so it neither blocks nor outlives us.
pub fn alert(text: &str) {
    const SECONDS: u32 = 60;
    let title: Vec<u16> = "rs-shell\0".encode_utf16().collect();
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut response = MESSAGEBOX_RESULT::default();
    // SAFETY: both strings are NUL-terminated and their byte lengths are correct.
    let result = unsafe {
        WTSSendMessageW(
            None,
            session_of(std::process::id()).unwrap_or_default(),
            windows::core::PCWSTR(title.as_ptr()),
            (title.len() * 2) as u32,
            windows::core::PCWSTR(text.as_ptr()),
            (text.len() * 2) as u32,
            MB_OK | MB_ICONWARNING,
            SECONDS,
            &mut response,
            false,
        )
    };
    if let Err(error) = result {
        tracing::warn!(%error, "could not show the alert");
    }
}

pub fn session_of(pid: u32) -> windows::core::Result<u32> {
    let mut session = 0;
    // SAFETY: `session` is a valid out-pointer.
    unsafe { ProcessIdToSessionId(pid, &mut session)? };
    Ok(session)
}

pub fn processes() -> windows::core::Result<Vec<(u32, String)>> {
    let mut entry =
        PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut list = Vec::new();
    // SAFETY: the snapshot handle is ours, and `entry` has its size set as required.
    unsafe {
        let snapshot = Handle::from_raw(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?);
        let mut next = Process32FirstW(snapshot.raw(), &mut entry);
        while next.is_ok() {
            let name = &entry.szExeFile;
            let end = name.iter().position(|&unit| unit == 0).unwrap_or(name.len());
            list.push((entry.th32ProcessID, String::from_utf16_lossy(&name[..end])));
            next = Process32NextW(snapshot.raw(), &mut entry);
        }
    }
    Ok(list)
}

/// `--panic` from another process: asks nicely, then uses force.
pub fn panic_command() -> anyhow::Result<String> {
    let removed = registry::restore_explorer(registry::WINLOGON)
        .context("could not restore the shell registry value")?;
    let mut summary = vec![
        if removed {
            "registry: removed the rs-shell override; explorer.exe is the shell at next sign-in"
        } else {
            "registry: no rs-shell override was set"
        }
        .to_owned(),
    ];

    for mode in [RunMode::Shell, RunMode::DryRun] {
        let request = Request::Panic(PanicReason::UserRequest);
        match client::request(&pipe_name(mode)?, &request, Duration::from_secs(2)) {
            Ok(reply) => {
                let gone = wait_for_exit(reply.server_pid, Duration::from_secs(5));
                summary.push(format!(
                    "supervisor ({}): {}",
                    mode.as_arg(),
                    if gone { "stopped" } else { "did not stop in time" }
                ));
            }
            Err(IpcError::Disconnected) => {}
            Err(error) => summary.push(format!("supervisor ({}): {error}", mode.as_arg())),
        }
    }
    for (name, pid) in kill_leftovers()? {
        summary.push(format!("killed {name} (pid {pid})"));
    }
    if restore_taskbar() {
        summary.push("the Windows taskbar is back".to_owned());
    }
    // The supervisor has just started one. A second one would only open a folder window.
    let is_starting = || {
        let list = processes().unwrap_or_default();
        list.iter().any(|(_, name)| name.eq_ignore_ascii_case("explorer.exe"))
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while is_starting() && !explorer_is_shell() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    ensure_explorer();
    summary.push("explorer.exe is running as the shell or has been started".to_owned());
    Ok(summary.join("\n"))
}

pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    // SAFETY: the opened handle is ours.
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(raw) => {
                let process = Handle::from_raw(raw);
                WaitForSingleObject(process.raw(), timeout.as_millis() as u32) == WAIT_OBJECT_0
            }
            Err(_) => true, // already gone
        }
    }
}

/// Terminates rs-shell processes in this session, except this one.
fn kill_leftovers() -> anyhow::Result<Vec<(String, u32)>> {
    let own = std::process::id();
    let session = session_of(own)?;
    let mut killed = Vec::new();
    for wanted in PROCESS_NAMES {
        for (pid, name) in processes()? {
            if pid == own
                || !name.eq_ignore_ascii_case(wanted)
                || session_of(pid).ok() != Some(session)
            {
                continue;
            }
            // SAFETY: the opened handle is ours.
            let result = unsafe {
                OpenProcess(PROCESS_TERMINATE, false, pid).and_then(|raw| {
                    let process = Handle::from_raw(raw);
                    TerminateProcess(process.raw(), 1)
                })
            };
            match result {
                Ok(()) => killed.push((name, pid)),
                Err(error) => tracing::warn!(%error, pid, name, "could not kill the process"),
            }
        }
    }
    Ok(killed)
}

/// Tells Winlogon that the desktop is ready to be shown. explorer.exe does the same.
pub fn signal_shell_ready() {
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW};
    // SAFETY: the name is a valid string and the opened handle is ours.
    let result = unsafe {
        OpenEventW(EVENT_MODIFY_STATE, false, w!("ShellDesktopSwitchEvent")).and_then(|raw| {
            let event = Handle::from_raw(raw);
            windows::Win32::System::Threading::SetEvent(event.raw())
        })
    };
    match result {
        Ok(()) => tracing::info!("signaled ShellDesktopSwitchEvent"),
        // userinit.exe normally signals it for shells it does not know.
        Err(error) => tracing::info!(%error, "ShellDesktopSwitchEvent is not available"),
    }
}
