//! Screens.

use rs_ipc::config::Edge;
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{
        GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{GetCursorPos, USER_DEFAULT_SCREEN_DPI},
    },
};

/// Where a popup may go, in pixels.
#[derive(Debug, Clone, Copy)]
pub struct Screen {
    pub rect: RECT,
    /// Without taskbars.
    pub work: RECT,
    pub scale: f32,
}

impl Screen {
    pub fn at(point: POINT) -> Self {
        // SAFETY: passed by value.
        Self::of(unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) })
    }

    pub fn of(monitor: HMONITOR) -> Self {
        let mut info =
            MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dpi, mut unused) = (USER_DEFAULT_SCREEN_DPI, 0);
        // SAFETY: all out-pointers are valid. On failure the defaults stay in place.
        unsafe {
            let _ = GetMonitorInfoW(monitor, &mut info);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused);
        }
        let scale = dpi as f32 / USER_DEFAULT_SCREEN_DPI as f32;
        Self { rect: info.rcMonitor, work: info.rcWork, scale }
    }

    pub fn px(&self, points: f32) -> i32 {
        (points * self.scale).round() as i32
    }

    /// `width` x `height` points next to a bar at `bar`, whose inner edge is at `anchor`: centered
    /// on that point as far as the screen allows.
    pub fn beside(&self, anchor: POINT, width: f32, height: f32, bar: Edge, gap: f32) -> RECT {
        let (width, height, gap) = (self.px(width), self.px(height), self.px(gap));
        self.next_to(anchor, (width, height), bar, gap)
    }

    /// The same with everything in pixels.
    pub fn next_to(&self, anchor: POINT, (width, height): (i32, i32), bar: Edge, gap: i32) -> RECT {
        let across =
            (anchor.x - width / 2).min(self.rect.right - gap - width).max(self.rect.left + gap);
        let along =
            (anchor.y - height / 2).min(self.rect.bottom - gap - height).max(self.rect.top + gap);
        let (left, top) = match bar {
            Edge::Bottom => (across, anchor.y - gap - height),
            Edge::Top => (across, anchor.y + gap),
            Edge::Left => (anchor.x + gap, along),
            Edge::Right => (anchor.x - gap - width, along),
        };
        RECT { left, top, right: left + width, bottom: top + height }
    }
}

pub fn cursor() -> POINT {
    let mut cursor = POINT::default();
    // SAFETY: a valid out-pointer.
    let _ = unsafe { GetCursorPos(&mut cursor) };
    cursor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_open_away_from_the_bar_and_stay_on_the_screen() {
        let rect = RECT { left: 0, top: 0, right: 1000, bottom: 800 };
        let screen = Screen { rect, work: rect, scale: 1.0 };
        let place = |x, y, bar| {
            let RECT { left, top, right, bottom } =
                screen.beside(POINT { x, y }, 200.0, 100.0, bar, 10.0);
            assert_eq!((right - left, bottom - top), (200, 100));
            (left, top)
        };
        assert_eq!(place(500, 750, Edge::Bottom), (400, 640));
        assert_eq!(place(990, 50, Edge::Top), (790, 60));
        assert_eq!(place(50, 790, Edge::Left), (60, 690));
        assert_eq!(place(950, 5, Edge::Right), (740, 10));
    }
}
