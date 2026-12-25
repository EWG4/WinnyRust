//! Recognizing fullscreen windows, so the bar can get out of their way.

use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
    UI::{
        Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState},
        WindowsAndMessaging::{
            GWL_STYLE, GetClassNameW, GetForegroundWindow, GetShellWindow, GetWindowLongW,
            GetWindowRect, IsIconic, IsWindowVisible, IsZoomed, WINDOW_STYLE, WS_CAPTION,
        },
    },
};

use crate::{
    monitors::Monitor,
    windows_list::{is_cloaked, process_id},
};

fn covers(window: RECT, screen: RECT) -> bool {
    window.left <= screen.left
        && window.top <= screen.top
        && window.right >= screen.right
        && window.bottom >= screen.bottom
}

/// A maximized window with a title bar also covers a monitor that has no reserved space, but it
/// is an ordinary window. Exclusive Direct3D overrides that, whatever the window style says.
fn is_fullscreen_shape(
    window: RECT,
    screen: RECT,
    maximized: bool,
    style: WINDOW_STYLE,
    direct3d_exclusive: bool,
) -> bool {
    covers(window, screen) && (direct3d_exclusive || !(maximized && style.contains(WS_CAPTION)))
}

/// Parts of Windows that cover the screen but are not fullscreen apps.
fn is_desktop(hwnd: HWND) -> bool {
    let mut buffer = [0u16; 32];
    // SAFETY: handles are passed by value; the buffer length is passed with it.
    let (shell, length) = unsafe { (GetShellWindow(), GetClassNameW(hwnd, &mut buffer)) };
    hwnd == shell
        || matches!(
            String::from_utf16_lossy(&buffer[..length as usize]).as_str(),
            "rs-desktop" | "rs-desktop-icons" | "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            // Start, Search, Alt+Tab, Task View and Snap: transparent windows as large as the
            // screen. Fullscreen UWP apps are not affected, theirs is ApplicationFrameWindow.
            | "Windows.UI.Core.CoreWindow" | "XamlExplorerHostIslandWindow"
            | "MultitaskingViewFrame" | "ForegroundStaging"
        )
}

fn is_fullscreen(hwnd: HWND, monitor: &Monitor, direct3d_exclusive: bool) -> bool {
    let mut rect = RECT::default();
    // SAFETY: handles are passed by value and may be stale; `rect` is a valid out-pointer.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
            || GetWindowRect(hwnd, &mut rect).is_err()
        {
            return false;
        }
        let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
        let maximized = IsZoomed(hwnd).as_bool();
        is_fullscreen_shape(rect, monitor.rect, maximized, style, direct3d_exclusive)
            && !is_cloaked(hwnd)
            && !is_desktop(hwnd)
    }
}

/// The foreground window, unless it is one of ours (a menu or message box of the bar).
pub struct Foreground {
    pub hwnd: HWND,
    monitor: HMONITOR,
    desktop: bool,
    direct3d_exclusive: bool,
}

impl Foreground {
    pub fn monitor(&self) -> Option<Monitor> {
        Monitor::query(self.monitor)
    }

    pub fn query() -> Option<Self> {
        // SAFETY: no pointers are passed.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_invalid() || process_id(hwnd) == std::process::id() {
            return None;
        }
        // SAFETY: no pointers are passed.
        let (monitor, state) = unsafe {
            (MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), SHQueryUserNotificationState())
        };
        Some(Self {
            hwnd,
            monitor,
            desktop: is_desktop(hwnd),
            direct3d_exclusive: state.is_ok_and(|state| state == QUNS_RUNNING_D3D_FULL_SCREEN),
        })
    }
}

/// The fullscreen window on `monitor`, if any. `known` is the previous answer: a game keeps its
/// screen while the user works on another monitor, until something else comes up in front of it.
pub fn find(
    monitor: &Monitor,
    foreground: Option<&Foreground>,
    known: Option<HWND>,
) -> Option<HWND> {
    match foreground {
        Some(front) if front.monitor == monitor.handle && !front.desktop => {
            is_fullscreen(front.hwnd, monitor, front.direct3d_exclusive).then_some(front.hwnd)
        }
        _ => known.filter(|&hwnd| is_fullscreen(hwnd, monitor, false)),
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::WS_POPUP;

    use super::*;

    const SCREEN: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

    #[test]
    fn shapes() {
        let check = |rect, maximized, style, exclusive| {
            is_fullscreen_shape(rect, SCREEN, maximized, style, exclusive)
        };
        let overscan = RECT { left: -8, top: -8, right: 1928, bottom: 1088 };
        let below_bar = RECT { left: -8, top: 28, right: 1928, bottom: 1088 };
        assert!(check(SCREEN, false, WS_POPUP, false), "borderless game");
        assert!(check(SCREEN, true, WS_POPUP, false), "maximized borderless game");
        assert!(!check(overscan, true, WS_CAPTION, false), "maximized app without a bar");
        assert!(check(overscan, true, WS_CAPTION, true), "exclusive Direct3D");
        assert!(!check(below_bar, true, WS_CAPTION, true), "maximized app below the bar");
    }
}
