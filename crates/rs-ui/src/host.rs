//! The part of Windows 11 that shows the windows of Store apps while explorer.exe does not run.
//!
//! `ShellAppRuntime.exe` belongs to Windows, but Microsoft does not document it. It gives up at
//! once if any window is registered as the shell window already. rs-desktop therefore registers a
//! small window for that, and lets it go when asked. The program starts with the first app that
//! needs it, because it brings about 100 MB of other parts of Windows with it, and then stays
//! until the user signs out.

use std::{
    path::PathBuf,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS, HWND, LPARAM, WPARAM},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        System::{
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_VOLATILE, RegCloseKey,
                RegCreateKeyExW,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
        UI::WindowsAndMessaging::{
            FindWindowExW, GetClassNameW, GetForegroundWindow, GetShellWindow,
            GetWindowThreadProcessId, IsWindowVisible, PostMessageW, RegisterWindowMessageW,
            SwitchToThisWindow,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

pub const PROGRAM: &str = "ShellAppRuntime.exe";
/// The class of the window that rs-desktop registers as the shell window.
pub const PLACEHOLDER: &str = "rs-desktop-shell";

const RELEASE: Duration = Duration::from_secs(2);
const START: Duration = Duration::from_secs(10);
/// The first start of an app may take long.
const SHOW: Duration = Duration::from_secs(8);
/// From owning the shell window until apps can start.
const SETTLE: Duration = Duration::from_millis(1500);

/// Asks the placeholder to go.
pub fn release_message() -> u32 {
    // SAFETY: a static string.
    unsafe { RegisterWindowMessageW(w!("rs-shell-release-shell-window")) }
}

pub fn program() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("SystemRoot")?).join("System32").join(PROGRAM);
    path.is_file().then_some(path)
}

/// Whether this Windows has it. Windows 10 may not.
pub fn is_there() -> bool {
    program().is_some()
}

fn wait(most: Duration, until: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + most;
    while !until() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    true
}

fn shell_window() -> Option<HWND> {
    // SAFETY: no arguments.
    let hwnd = unsafe { GetShellWindow() };
    (!hwnd.is_invalid()).then_some(hwnd)
}

/// Whether the shell window belongs to this program, such as `explorer.exe`.
pub fn is_owner(name: &str) -> bool {
    let Some(hwnd) = shell_window() else { return false };
    let mut buffer = [0u16; 512];
    let mut length = buffer.len() as u32;
    // SAFETY: the out-pointers are valid, the length describes the buffer, and the opened handle
    // is closed once.
    let result = unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).and_then(|process| {
            let buffer = PWSTR(buffer.as_mut_ptr());
            let result =
                QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buffer, &mut length);
            let _ = CloseHandle(process);
            result
        })
    };
    let path = String::from_utf16_lossy(&buffer[..length as usize]);
    result.is_ok()
        && path.rsplit('\\').next().is_some_and(|program| program.eq_ignore_ascii_case(name))
}

fn is_placeholder(hwnd: HWND) -> bool {
    let mut buffer = [0u16; 64];
    // SAFETY: the buffer length is passed with it.
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) } as usize;
    String::from_utf16_lossy(&buffer[..length]) == PLACEHOLDER
}

/// The windows that show Store apps now.
pub fn frames() -> Vec<isize> {
    let (mut found, mut previous) = (Vec::new(), None);
    // SAFETY: static strings, handles passed by value, and a valid out-pointer with its size.
    unsafe {
        let class = w!("ApplicationFrameWindow");
        while let Ok(hwnd) = FindWindowExW(None, previous, class, PCWSTR::null()) {
            let mut cloaked = 0u32;
            let size = size_of::<u32>() as u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size);
            if IsWindowVisible(hwnd).as_bool() && cloaked == 0 {
                found.push(hwnd.0 as isize);
            }
            previous = Some(hwnd);
        }
    }
    found
}

/// Such a window comes from another program, so Windows leaves it behind the others. Waits for a
/// new one, and brings it to the front.
pub fn bring_forward(known: &[isize]) {
    let deadline = Instant::now() + SHOW;
    while Instant::now() < deadline {
        if let Some(new) = frames().into_iter().find(|frame| !known.contains(frame)) {
            let hwnd = HWND(new as *mut _);
            // SAFETY: handles are passed by value and may be stale.
            unsafe {
                if GetForegroundWindow() != hwnd {
                    SwitchToThisWindow(hwnd, true);
                }
            }
            return;
        }
        // One that was open already has come forward by itself.
        // SAFETY: no arguments.
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        if known.contains(&front) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Makes sure that Store apps can show their windows. May take a few seconds the first time, so
/// not for a UI thread. Returns whether they can.
pub fn ensure() -> bool {
    static ONCE: Mutex<()> = Mutex::new(());
    let _one = ONCE.lock().unwrap_or_else(PoisonError::into_inner);
    if is_owner("explorer.exe") || is_owner(PROGRAM) {
        return true;
    }
    if !is_there() {
        return false;
    }
    if let Some(hwnd) = shell_window().filter(|hwnd| is_placeholder(*hwnd)) {
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(hwnd), release_message(), WPARAM(0), LPARAM(0)) };
        wait(RELEASE, || shell_window().is_none());
    }
    if shell_window().is_some() {
        tracing::warn!("another program is the shell, so Store apps show no window");
        return false;
    }
    skip_startup_programs();
    if let Err(error) = start() {
        tracing::warn!("could not start {PROGRAM}: {error}");
        return false;
    }
    let ready = wait(START, || is_owner(PROGRAM));
    if ready {
        std::thread::sleep(SETTLE);
        tracing::info!("Store apps can show their windows now");
    } else {
        tracing::warn!("{PROGRAM} did not become ready");
    }
    ready
}

/// The supervisor starts it, so that it ends together with rs-shell. Windows starts a shell again
/// that crashed, but only when the owner of the shell window is gone.
#[cfg(feature = "kit")]
fn start() -> rs_ipc::Result<()> {
    use rs_ipc::{
        client,
        pipe::pipe_name,
        protocol::{Request, RunMode},
    };
    let pipe = pipe_name(RunMode::Shell)?;
    client::request(&pipe, &Request::HostStoreApps, Duration::from_secs(3)).map(|_| ())
}

#[cfg(not(feature = "kit"))]
fn start() -> std::result::Result<(), &'static str> {
    Err("no connection to the supervisor")
}

/// explorer.exe and [`PROGRAM`] start the startup programs once in every session and leave these
/// keys behind. rs-shell has started them already. Windows forgets the keys at the next sign-in.
pub fn skip_startup_programs() {
    let mut session = 0;
    // SAFETY: `session` is a valid out-pointer.
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }.is_err() {
        return;
    }
    for name in ["StartupHasBeenRun", "RunStuffHasBeenRun"] {
        let path = format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{session}\{name}"
        );
        let mut key = HKEY::default();
        // SAFETY: the path is a valid string, and the opened key is ours to close.
        let result = unsafe {
            let result = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(path),
                None,
                PCWSTR::null(),
                REG_OPTION_VOLATILE,
                KEY_WRITE,
                None,
                &mut key,
                None,
            );
            if result == ERROR_SUCCESS {
                let _ = RegCloseKey(key);
            }
            result
        };
        if result != ERROR_SUCCESS {
            tracing::warn!(?result, name, "startup programs may start a second time");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owners() {
        assert!(!is_owner("nobody.exe"));
        assert!(!is_placeholder(HWND::default()));
        assert_ne!(release_message(), 0);
        assert!(!wait(Duration::from_millis(50), || false));
    }
}
