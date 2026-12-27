//! Lets explorer.exe be the shell for a while, and takes over again.
//!
//! Windows shows the windows of some apps, such as Xbox, only while explorer.exe is the shell. So
//! rs-shell steps aside, explorer.exe starts, and our bar runs beside it as in a dry run, with a
//! button to come back. The shell of the next sign-in stays rs-shell: the setting is only gone
//! while explorer.exe reads it. If anything fails in between, explorer.exe stays.

use std::{
    os::windows::process::CommandExt,
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use rs_ipc::{
    client,
    handle::Handle,
    pipe::pipe_name,
    protocol::{PanicReason, Request, RunMode},
};
use rs_ui::{host, shell};
use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, FILETIME, HWND, LPARAM, WIN32_ERROR, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            Registry::HKEY_CURRENT_USER,
            RestartManager::{
                CCH_RM_SESSION_KEY, RM_UNIQUE_PROCESS, RmEndSession, RmRegisterResources,
                RmShutdown, RmStartSession,
            },
            Threading::{
                CREATE_BREAKAWAY_FROM_JOB, GetProcessTimes, OpenProcess,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
            },
        },
        UI::WindowsAndMessaging::{
            FindWindowExW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
            WM_USER,
        },
    },
    core::{PCWSTR, PWSTR, w},
};

use crate::{
    recovery::{self, alert, explorer_is_shell, session_of},
    registry::{self, WINLOGON},
};

const START: Duration = Duration::from_secs(20);
const STOP: Duration = Duration::from_secs(15);

fn wait(most: Duration, until: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + most;
    while !until() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// Another process of this program, which outlives this one.
pub fn start(argument: &str, borrowed: bool) -> anyhow::Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(argument);
    if borrowed {
        command.env(shell::BORROWED, "1");
    } else {
        command.env_remove(shell::BORROWED);
    }
    let started = command.creation_flags(CREATE_BREAKAWAY_FROM_JOB.0).spawn();
    // The job of whoever started us may keep everything inside. That is better than no desktop.
    started
        .or_else(|_| command.creation_flags(0).spawn())
        .with_context(|| format!("could not start rs-shell-boot {argument}"))?;
    Ok(())
}

/// explorer.exe becomes the shell, and opens `what`.
pub fn borrow(what: Option<&str>) -> anyhow::Result<()> {
    if !explorer_is_shell() {
        let ours = registry::read_string(HKEY_CURRENT_USER, WINLOGON, "Shell")?
            .filter(|shell| shell.to_ascii_lowercase().contains("rs-shell-boot"));
        host::skip_startup_programs();
        close_hosted_windows();
        // Stops rs-shell and starts explorer.exe, which only becomes the shell if Windows has no
        // other one.
        let folders = recovery::folder_windows();
        let summary = recovery::panic_command()?;
        tracing::info!("{summary}");
        let ready = wait(START, explorer_is_shell);
        if let Some(ours) = ours {
            registry::write_string(WINLOGON, "Shell", &ours)
                .context("rs-shell is not the shell at the next sign-in any more")?;
        }
        if !ready {
            alert("Windows Explorer did not start, so rs-shell is back.");
            return start("--skip-autorun", false);
        }
        // Its taskbar has to be there before ours can stand in for it.
        std::thread::sleep(Duration::from_secs(2));
        start("--dry-run", true)?;
        // Windows starts explorer.exe as well, and the second one opens a folder.
        recovery::close_stray_window(&folders);
    }
    let Some(what) = what.filter(|what| !what.is_empty()) else { return Ok(()) };
    // SAFETY: COM for the main thread, until the process ends.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    // The part of explorer.exe that shows such apps is ready a little later than its desktop.
    let mut result = shell::launch(what);
    for _ in 0..10 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
        result = shell::launch(what);
    }
    result.with_context(|| format!("could not open {what}"))
}

/// rs-shell takes the place of explorer.exe in the middle of a session.
pub fn take_place() -> anyhow::Result<()> {
    let is_there =
        client::request(&pipe_name(RunMode::Shell)?, &Request::GetStatus, Duration::from_secs(2));
    if is_there.is_ok() {
        return Ok(()); // it has it already
    }
    come_back()
}

/// rs-shell becomes the shell again.
pub fn come_back() -> anyhow::Result<()> {
    let stop = Request::Panic(PanicReason::UserRequest);
    // Only the one beside explorer.exe. If it is not there, that is fine as well.
    if let Ok(reply) = client::request(&pipe_name(RunMode::DryRun)?, &stop, Duration::from_secs(2))
    {
        recovery::wait_for_exit(reply.server_pid, Duration::from_secs(5));
    }
    if explorer_is_shell() {
        close_hosted_windows();
        // The way that its own menu has, which takes a moment. The one of installers takes seconds.
        ask_to_exit();
        let result = if wait(Duration::from_secs(3), || !explorer_is_shell()) {
            Ok(())
        } else {
            end_explorer()
        };
        if !wait(STOP, || !explorer_is_shell()) {
            alert("Windows Explorer did not close, so it stays. Try again, or sign out.");
            start("--dry-run", true)?;
            result?;
            bail!("explorer.exe is still the shell");
        }
        end_empty_frames();
    }
    start("--skip-autorun", false)
}

/// The visible windows of apps that need explorer.exe.
fn hosted_windows() -> Vec<HWND> {
    let (mut found, mut previous) = (Vec::new(), None);
    // SAFETY: static strings, and handles passed by value.
    unsafe {
        let class = w!("ApplicationFrameWindow");
        while let Ok(hwnd) = FindWindowExW(None, previous, class, PCWSTR::null()) {
            // Windows keeps hidden ones ready.
            if IsWindowVisible(hwnd).as_bool() {
                found.push(hwnd);
            }
            previous = Some(hwnd);
        }
    }
    found
}

/// Without explorer.exe such a window is black and has no way to close, so the process that only
/// draws its frame is ended.
fn end_empty_frames() {
    let list = recovery::processes().unwrap_or_default();
    for hwnd in hosted_windows() {
        let mut pid = 0;
        // SAFETY: `pid` is a valid out-pointer.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let is_host = list
            .iter()
            .any(|(id, name)| *id == pid && name.eq_ignore_ascii_case("ApplicationFrameHost.exe"));
        if !is_host {
            continue;
        }
        // SAFETY: the opened handle is ours.
        let result = unsafe {
            OpenProcess(PROCESS_TERMINATE, false, pid).and_then(|raw| {
                let process = Handle::from_raw(raw);
                TerminateProcess(process.raw(), 0)
            })
        };
        tracing::info!(pid, closed = result.is_ok(), "an empty window was left");
    }
}

/// The apps that need explorer.exe would stay behind as black windows. They are closed like with
/// their own button, so they can save what they have to.
fn close_hosted_windows() {
    for hwnd in hosted_windows() {
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
    if !wait(Duration::from_millis(1500), || hosted_windows().is_empty()) {
        tracing::warn!("an app that needs explorer.exe did not close");
    }
}

fn check(code: WIN32_ERROR) -> windows::core::Result<()> {
    if code == ERROR_SUCCESS { Ok(()) } else { Err(code.to_hresult().into()) }
}

/// What "Exit Explorer" does, in the menu that opens with Ctrl+Shift and a right click on the
/// taskbar. Windows does not start it again then.
fn ask_to_exit() {
    const EXIT: u32 = WM_USER + 436;
    // SAFETY: static strings, and posting takes no pointers.
    let asked = unsafe {
        FindWindowExW(None, None, w!("Shell_TrayWnd"), PCWSTR::null())
            .and_then(|bar| PostMessageW(Some(bar), EXIT, WPARAM(0), LPARAM(0)))
    };
    if let Err(error) = asked {
        tracing::info!(%error, "the taskbar of Windows cannot be asked");
    }
}

/// Asks every explorer.exe of this session to close, the way installers do.
fn end_explorer() -> anyhow::Result<()> {
    let session = session_of(std::process::id())?;
    let mut list = Vec::new();
    for (pid, name) in recovery::processes()? {
        if name.eq_ignore_ascii_case("explorer.exe") && session_of(pid).ok() == Some(session) {
            list.push(RM_UNIQUE_PROCESS { dwProcessId: pid, ProcessStartTime: started(pid)? });
        }
    }
    let mut handle = 0;
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    // SAFETY: the buffer is as long as the function wants it, the list outlives the calls, and
    // the session is ended once.
    unsafe {
        check(RmStartSession(&mut handle, None, PWSTR(key.as_mut_ptr())))
            .context("no session of the restart manager")?;
        let result = check(RmRegisterResources(handle, None, Some(&list), None))
            .and_then(|()| check(RmShutdown(handle, 0, None)));
        let _ = RmEndSession(handle);
        result.context("explorer.exe does not want to close")
    }
}

fn started(pid: u32) -> windows::core::Result<FILETIME> {
    let mut times = [FILETIME::default(); 4];
    let [start, end, kernel, user] = &mut times;
    // SAFETY: the opened handle is ours, and all four places are writable.
    unsafe {
        let process = Handle::from_raw(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?);
        GetProcessTimes(process.raw(), start, end, kernel, user)?;
    }
    Ok(times[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_ends() {
        assert!(wait(Duration::from_secs(5), || true));
        let begin = Instant::now();
        assert!(!wait(Duration::from_millis(150), || false));
        assert!(begin.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn processes_have_a_start() {
        let time = started(std::process::id()).unwrap();
        assert_ne!((time.dwHighDateTime, time.dwLowDateTime), (0, 0));
    }
}
