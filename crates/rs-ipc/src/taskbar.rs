//! Hiding explorer.exe's own taskbar while ours is on screen, and bringing it back.
//!
//! explorer keeps its strip reserved even when the window is hidden, so the taskbar is also
//! switched to auto-hide. explorer saves that setting, so the user's original one is kept in a
//! file until it is restored. Whoever cleans up after a crash finds it there.

use std::{fs, io, path::PathBuf};

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM},
        UI::{
            Shell::{ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage},
            WindowsAndMessaging::{
                FindWindowExW, GWL_EXSTYLE, GetShellWindow, GetWindowLongPtrW,
                GetWindowThreadProcessId, IsWindowVisible, LWA_ALPHA, SW_HIDE, SW_SHOWNA,
                SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindowAsync, WS_EX_LAYERED,
                WS_EX_TRANSPARENT,
            },
        },
    },
    core::{PCWSTR, w},
};

fn state_file() -> io::Result<PathBuf> {
    Ok(crate::paths::data_dir()?.join("windows-taskbar-state"))
}

fn process_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: `pid` is a valid out-pointer; a stale handle leaves it at 0.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// explorer's main taskbar, never the look-alike that rs-bar creates for tray icons.
pub fn explorer_tray() -> Option<HWND> {
    explorer_windows(w!("Shell_TrayWnd")).into_iter().next()
}

fn explorer_windows(class: PCWSTR) -> Vec<HWND> {
    // SAFETY: no arguments.
    let explorer = process_of(unsafe { GetShellWindow() });
    let mut found = Vec::new();
    let mut previous = None;
    // SAFETY: the class name is a static string and the handles are passed by value.
    while let Ok(hwnd) = unsafe { FindWindowExW(None, previous, class, PCWSTR::null()) } {
        if explorer != 0 && process_of(hwnd) == explorer {
            found.push(hwnd);
        }
        previous = Some(hwnd);
    }
    found
}

fn all_taskbars() -> Vec<HWND> {
    let mut all = explorer_windows(w!("Shell_TrayWnd"));
    all.extend(explorer_windows(w!("Shell_SecondaryTrayWnd")));
    all
}

fn appbar_state(message: u32, state: u32) -> usize {
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: explorer_tray().unwrap_or_default(),
        lParam: LPARAM(state as isize),
        ..Default::default()
    };
    // SAFETY: `data` is initialized and outlives the call.
    unsafe { SHAppBarMessage(message, &mut data) }
}

/// Hides every explorer taskbar. Does nothing if explorer is not running.
pub fn hide() -> io::Result<()> {
    if explorer_tray().is_none() {
        return Ok(());
    }
    let file = state_file()?;
    // An existing file is from a run that did not clean up. It holds the real setting; the
    // current one is only our own auto-hide.
    if !file.exists() {
        fs::write(&file, appbar_state(ABM_GETSTATE, 0).to_string())?;
    }
    appbar_state(ABM_SETSTATE, ABS_AUTOHIDE);
    keep_hidden();
    Ok(())
}

/// explorer shows its taskbar again now and then, for example with Start or Search. Returns
/// whether it just had.
pub fn keep_hidden() -> bool {
    let mut reappeared = false;
    for hwnd in all_taskbars() {
        set_transparent(hwnd, true);
        // SAFETY: handles are passed by value. The asynchronous call cannot block on explorer.
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                reappeared = true;
                let _ = ShowWindowAsync(hwnd, SW_HIDE);
            }
        }
    }
    reappeared
}

/// While Search is open explorer keeps showing its taskbar however often it is hidden. Fully
/// transparent and click-through, it does no harm in the moments when it is there.
fn set_transparent(hwnd: HWND, transparent: bool) {
    let bits = (WS_EX_LAYERED | WS_EX_TRANSPARENT).0 as isize;
    // SAFETY: changes style bits of another process' window, which Windows allows for these
    // indexes. The handle is passed by value and may be stale.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let wanted = if transparent { style | bits } else { style & !bits };
        if style == wanted {
            return;
        }
        if !transparent {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted);
        if transparent
            && let Err(error) = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA)
        {
            tracing::warn!(%error, "could not make the Windows taskbar transparent");
        }
    }
}

/// Undoes [`hide`], also for an earlier process. Returns whether there was something to undo.
pub fn restore() -> io::Result<bool> {
    let file = state_file()?;
    let state = match fs::read_to_string(&file) {
        Ok(text) => text.trim().parse().unwrap_or(0),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if explorer_tray().is_none() {
        // Kept for the next chance: explorer remembers auto-hide across restarts.
        return Ok(false);
    }
    appbar_state(ABM_SETSTATE, state);
    for hwnd in all_taskbars() {
        set_transparent(hwnd, false);
        // SAFETY: as in `keep_hidden`.
        let _ = unsafe { ShowWindowAsync(hwnd, SW_SHOWNA) };
    }
    fs::remove_file(&file)?;
    Ok(true)
}
