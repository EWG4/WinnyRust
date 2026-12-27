//! A window at its real place and size, on top of the others, while the pointer rests on its
//! preview. The window itself stays where it is, minimized or behind others.
//!
//! DWM draws the picture into an empty window of ours, which has no surface and needs no memory.

use std::rc::Rc;

use rs_ui::window::{Window, WindowHandler, WindowOptions};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM},
    Graphics::{
        Dwm::{
            DWM_THUMBNAIL_PROPERTIES, DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE,
            DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute, DwmUpdateThumbnailProperties,
        },
        Gdi::{
            MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MonitorFromRect, MonitorFromWindow,
        },
    },
    UI::WindowsAndMessaging::{
        GetWindowPlacement, IsIconic, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos,
        WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    },
};

use crate::{
    monitors::Monitor,
    preview::{Thumbnail, register},
};

pub struct Peek {
    // Released before the window it draws into.
    _thumbnail: Thumbnail,
    _window: Window,
    pub source: HWND,
}

struct Nothing;

impl WindowHandler for Nothing {
    fn message(&self, _: HWND, _: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        None
    }
}

impl Peek {
    /// Shows `source` right below the window `preview`. `None` if there is no picture of it.
    pub fn show(source: HWND, preview: HWND) -> Option<Self> {
        let options = WindowOptions {
            class: "rs-bar-peek",
            title: "",
            style: WS_POPUP,
            ex_style: WS_EX_TOOLWINDOW
                | WS_EX_TOPMOST
                | WS_EX_NOACTIVATE
                | WS_EX_NOREDIRECTIONBITMAP,
            rect: RECT::default(),
        };
        let window = Window::create(&options, Rc::new(Nothing))
            .inspect_err(|error| tracing::warn!(%error, "no window to peek with"))
            .ok()?;
        let (thumbnail, size) = register(window.hwnd(), source)?;
        let RECT { left, top, right, bottom } = place(source, size)?;
        let (width, height) = (right - left, bottom - top);
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE,
            rcDestination: RECT { left: 0, top: 0, right: width, bottom: height },
            fVisible: true.into(),
            ..Default::default()
        };
        // SAFETY: the thumbnail and the window are ours, and `properties` outlives the call.
        unsafe {
            DwmUpdateThumbnailProperties(thumbnail.id(), &properties).ok()?;
            let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            SetWindowPos(window.hwnd(), Some(preview), left, top, width, height, flags).ok()?;
        }
        Some(Self { _thumbnail: thumbnail, _window: window, source })
    }
}

/// Where the window is, or where it will be once it is no longer minimized.
pub fn place(source: HWND, picture: SIZE) -> Option<RECT> {
    // SAFETY: the calls tolerate stale windows. Sizes and out-pointers are right.
    unsafe {
        if !IsIconic(source).as_bool() {
            let mut frame = RECT::default();
            DwmGetWindowAttribute(
                source,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut frame).cast(),
                size_of::<RECT>() as u32,
            )
            .ok()?;
            return Some(frame);
        }
        let mut placement =
            WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        GetWindowPlacement(source, &mut placement).ok()?;
        if placement.flags.contains(WPF_RESTORETOMAXIMIZED) {
            let monitor = MonitorFromWindow(source, MONITOR_DEFAULTTONEAREST);
            return Some(Monitor::query(monitor)?.work);
        }
        // Counted from the work area of the primary monitor, not from the screen.
        let primary = Monitor::query(MonitorFromRect(&RECT::default(), MONITOR_DEFAULTTOPRIMARY))?;
        let (x, y) = (primary.work.left - primary.rect.left, primary.work.top - primary.rect.top);
        let RECT { left, top, right, bottom } = placement.rcNormalPosition;
        let normal = RECT { left: left + x, top: top + y, right: right + x, bottom: bottom + y };
        Some(without_border(normal, picture))
    }
}

/// Whether a window is as large as its screen, or will be.
pub fn covers_screen(source: HWND) -> bool {
    let Some(at) = place(source, SIZE::default()) else { return false };
    // SAFETY: passed by value.
    let monitor = unsafe { MonitorFromWindow(source, MONITOR_DEFAULTTONEAREST) };
    Monitor::query(monitor).is_some_and(|monitor| {
        let screen = monitor.rect;
        at.left <= screen.left
            && at.top <= screen.top
            && at.right >= screen.right
            && at.bottom >= screen.bottom
    })
}

/// Windows have invisible borders on the left, on the right and below, which are not in the
/// picture.
fn without_border(window: RECT, picture: SIZE) -> RECT {
    let border = ((window.right - window.left - picture.cx) / 2).clamp(0, 32);
    RECT {
        left: window.left + border,
        top: window.top,
        right: window.right - border,
        bottom: window.bottom - border,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_border_is_left_out() {
        let window = RECT { left: 100, top: 50, right: 914, bottom: 657 };
        let inner = RECT { left: 107, top: 50, right: 907, bottom: 650 };
        assert_eq!(without_border(window, SIZE { cx: 800, cy: 600 }), inner);
        // No border, or a picture that is not the size of the window.
        assert_eq!(without_border(window, SIZE { cx: 814, cy: 607 }), window);
        assert_eq!(without_border(window, SIZE { cx: 900, cy: 700 }), window);
    }
}
