//! Display enumeration.

use rs_ui::monitor::Screen;
use windows::{
    Win32::{
        Foundation::{LPARAM, RECT},
        Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{MONITORINFOF_PRIMARY, USER_DEFAULT_SCREEN_DPI},
        },
    },
    core::BOOL,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub handle: HMONITOR,
    /// The whole screen, in physical pixels.
    pub rect: RECT,
    /// The part not reserved by taskbars.
    pub work: RECT,
    pub dpi: u32,
    pub primary: bool,
}

impl Monitor {
    /// Whether a bar made for `self` still fits, whatever part of the screen is reserved.
    pub fn is_same_screen(&self, now: &Self) -> bool {
        let facts = |of: &Self| (of.handle, of.rect, of.dpi, of.primary);
        facts(self) == facts(now)
    }

    pub fn scale(&self) -> f32 {
        self.dpi as f32 / USER_DEFAULT_SCREEN_DPI as f32
    }

    pub fn screen(&self) -> Screen {
        Screen { rect: self.rect, work: self.work, scale: self.scale() }
    }

    pub fn query(handle: HMONITOR) -> Option<Self> {
        let mut info =
            MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: `info` has its size set and is valid for the call.
        if !unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
            return None;
        }
        let (mut dpi, mut dpi_y) = (USER_DEFAULT_SCREEN_DPI, 0);
        // SAFETY: both out-pointers are valid. On failure the default DPI stays in place.
        let result = unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) };
        if let Err(error) = result {
            tracing::warn!(%error, "GetDpiForMonitor failed");
        }
        Some(Self {
            handle,
            rect: info.rcMonitor,
            work: info.rcWork,
            dpi,
            primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
        })
    }
}

/// All monitors, the primary one first, then left to right.
pub fn all() -> Vec<Monitor> {
    unsafe extern "system" fn collect(
        handle: HMONITOR,
        _: HDC,
        _: *mut RECT,
        list: LPARAM,
    ) -> BOOL {
        // SAFETY: `list` is the Vec passed below, which nothing else uses during enumeration.
        unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(handle) };
        true.into()
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: `handles` outlives the call, which invokes the callback synchronously.
    let complete = unsafe {
        EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut handles as isize))
    };
    if !complete.as_bool() {
        tracing::warn!("EnumDisplayMonitors failed");
    }
    let mut monitors: Vec<Monitor> = handles.into_iter().filter_map(Monitor::query).collect();
    monitors.sort_by_key(|monitor| (!monitor.primary, monitor.rect.left, monitor.rect.top));
    monitors
}
