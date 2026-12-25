//! Which windows belong on a taskbar.

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow, GetWindowLongW,
            GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, WINDOW_EX_STYLE,
            WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        },
    },
    core::BOOL,
};

#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    pub hwnd: HWND,
    pub title: String,
    pub minimized: bool,
    pub monitor: HMONITOR,
}

#[derive(Clone, Copy)]
struct Facts {
    visible: bool,
    /// Hidden by DWM although "visible": suspended UWP apps and other virtual desktops.
    cloaked: bool,
    owned: bool,
    ex_style: WINDOW_EX_STYLE,
}

fn eligible(facts: Facts) -> bool {
    let has = |style: WINDOW_EX_STYLE| facts.ex_style.contains(style);
    facts.visible
        && !facts.cloaked
        && !has(WS_EX_TOOLWINDOW)
        // APPWINDOW is an explicit request for a taskbar button.
        && (has(WS_EX_APPWINDOW) || (!facts.owned && !has(WS_EX_NOACTIVATE)))
}

pub fn process_id(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: `pid` is a valid out-pointer; a stale handle leaves it at 0.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

pub fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 128];
    // SAFETY: the buffer length is passed with it; a stale handle gives an empty name.
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) } as usize;
    String::from_utf16_lossy(&buffer[..length])
}

pub fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the attribute is a DWORD, and pointer and size describe one.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    }
    .is_ok()
        && cloaked != 0
}

/// Reads one window. `None` if it does not belong on the taskbar.
fn inspect(hwnd: HWND) -> Option<WindowInfo> {
    // SAFETY: all calls take a window handle by value and tolerate stale ones. GetWindowTextW
    // reads other processes' titles without sending them a message, so a hung app cannot block
    // us, and its buffer length is passed with it. Our own windows never get that far.
    unsafe {
        // Cheapest test first: most top-level windows are invisible.
        if !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let facts = Facts {
            visible: true,
            cloaked: is_cloaked(hwnd),
            owned: GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid()),
            ex_style: WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32),
        };
        if !eligible(facts) || process_id(hwnd) == std::process::id() {
            return None;
        }
        let mut buffer = [0u16; 256];
        let length = GetWindowTextW(hwnd, &mut buffer) as usize;
        let title = String::from_utf16_lossy(&buffer[..length]).trim().to_owned();
        if title.is_empty() {
            return None;
        }
        Some(WindowInfo {
            hwnd,
            title,
            minimized: IsIconic(hwnd).as_bool(),
            monitor: MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
        })
    }
}

/// All taskbar windows. Those in `previous` keep their order, so buttons do not jump around.
pub fn snapshot(previous: &[WindowInfo]) -> Vec<WindowInfo> {
    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the Vec passed below, which nothing else uses during enumeration.
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
        true.into()
    }
    let mut handles: Vec<HWND> = Vec::new();
    // SAFETY: `handles` outlives the call, which invokes the callback synchronously.
    if let Err(error) = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut handles as isize)) } {
        tracing::warn!(%error, "EnumWindows failed");
    }
    let mut windows: Vec<WindowInfo> = handles.into_iter().filter_map(inspect).collect();
    keep_order(previous, &mut windows);
    windows
}

fn keep_order(previous: &[WindowInfo], windows: &mut [WindowInfo]) {
    // Stable sort: new windows go last, in the order they were found.
    windows.sort_by_key(|window| {
        previous.iter().position(|known| known.hwnd == window.hwnd).unwrap_or(usize::MAX)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Facts =
        Facts { visible: true, cloaked: false, owned: false, ex_style: WINDOW_EX_STYLE(0) };

    #[test]
    fn eligibility_rules() {
        let style = |ex_style| Facts { ex_style, ..PLAIN };
        assert!(eligible(PLAIN));
        assert!(!eligible(Facts { visible: false, ..PLAIN }));
        assert!(!eligible(Facts { cloaked: true, ..PLAIN }));
        assert!(!eligible(Facts { owned: true, ..PLAIN }));
        assert!(!eligible(style(WS_EX_TOOLWINDOW)));
        assert!(!eligible(style(WS_EX_NOACTIVATE)));
        assert!(eligible(Facts { owned: true, ..style(WS_EX_APPWINDOW) }));
        assert!(!eligible(style(WS_EX_APPWINDOW | WS_EX_TOOLWINDOW)));
        assert!(!eligible(Facts { cloaked: true, ..style(WS_EX_APPWINDOW) }));
    }

    #[test]
    fn known_windows_keep_their_place() {
        let window = |id: usize| WindowInfo {
            hwnd: HWND(id as *mut _),
            title: id.to_string(),
            minimized: false,
            monitor: HMONITOR::default(),
        };
        let previous = [window(3), window(1), window(2)];
        let mut now = [window(9), window(2), window(3), window(8)];
        keep_order(&previous, &mut now);
        assert_eq!(now.map(|window| window.hwnd.0 as usize), [3, 2, 9, 8]);
    }
}
