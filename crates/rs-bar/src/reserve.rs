//! Keeping maximized windows off the bar.
//!
//! One owner per mode, never both: with explorer.exe present the bar is a registered AppBar and
//! explorer computes the work area. Without it `SHAppBarMessage` has no server, so the bar sets
//! the work area itself.

use std::cell::Cell;

use rs_ipc::{
    config::Edge,
    protocol::{Rect, Reservation, RunMode},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    UI::{
        Shell::{
            ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE,
            ABM_SETPOS, APPBARDATA, SHAppBarMessage,
        },
        WindowsAndMessaging::{
            HWND_BROADCAST, SPI_SETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
            SendNotifyMessageW, SystemParametersInfoW, WM_SETTINGCHANGE,
        },
    },
};

use crate::{
    monitors::{self, Monitor},
    tray::with_explorer_tray,
};

/// The strip along `edge` of `area`.
fn strip(area: RECT, edge: Edge, height: i32) -> RECT {
    match edge {
        Edge::Top => RECT { bottom: area.top + height, ..area },
        Edge::Bottom => RECT { top: area.bottom - height, ..area },
        Edge::Left => RECT { right: area.left + height, ..area },
        Edge::Right => RECT { left: area.right - height, ..area },
    }
}

/// What is left of `area` without the strip.
fn remainder(area: RECT, edge: Edge, height: i32) -> RECT {
    match edge {
        Edge::Top => RECT { top: area.top + height, ..area },
        Edge::Bottom => RECT { bottom: area.bottom - height, ..area },
        Edge::Left => RECT { left: area.left + height, ..area },
        Edge::Right => RECT { right: area.right - height, ..area },
    }
}

/// Reserved space, given back on drop.
pub struct Reserve {
    hwnd: HWND,
    edge: Edge,
    height: i32,
    screen: RECT,
    /// It hides, so windows may have the whole screen.
    autohide: bool,
    reservation: Reservation,
    released: Cell<bool>,
}

impl Reserve {
    #[expect(clippy::too_many_arguments)]
    /// `announce` tells the supervisor, before anything changes, what to undo if we crash.
    pub fn new(
        mode: RunMode,
        hwnd: HWND,
        callback_message: u32,
        monitor: &Monitor,
        edge: Edge,
        height: i32,
        autohide: bool,
        announce: impl FnOnce(Reservation),
    ) -> Self {
        let screen = monitor.rect;
        let reservation = match mode {
            RunMode::DryRun => Reservation::AppBar { hwnd: hwnd.0 as u64 },
            RunMode::Shell => Reservation::WorkArea {
                // Without explorer nobody else reserves space, so "nothing reserved" is the
                // whole screen. The current work area could be left over from a crash.
                original: Rect {
                    left: screen.left,
                    top: screen.top,
                    right: screen.right,
                    bottom: screen.bottom,
                },
            },
        };
        announce(reservation);
        let reserve =
            Self { hwnd, edge, height, screen, autohide, reservation, released: Cell::new(false) };
        match mode {
            RunMode::DryRun => {
                let mut data = reserve.appbar_data();
                data.uCallbackMessage = callback_message;
                if appbar_message(ABM_NEW, &mut data) == 0 {
                    tracing::warn!("explorer.exe refused the AppBar; windows may cover the bar");
                }
            }
            RunMode::Shell => {
                set_work_area(remainder(screen, edge, if autohide { 0 } else { height }));
                // Read back, because only this shows that it took effect.
                let work = Monitor::query(monitor.handle).map(|monitor| monitor.work);
                tracing::info!(?screen, ?work, "work area set");
            }
        }
        reserve
    }

    pub fn reservation(&self) -> Reservation {
        self.reservation
    }

    /// Windows may forget the work area when a program changes the resolution. `true` if it had
    /// to be set again.
    pub fn renew(&self) -> bool {
        if matches!(self.reservation, Reservation::AppBar { .. }) || self.released.get() {
            return false;
        }
        let wanted = remainder(self.screen, self.edge, if self.autohide { 0 } else { self.height });
        let screens = monitors::all();
        let lost = screens.iter().any(|now| now.rect == self.screen && now.work != wanted);
        if lost {
            set_work_area(wanted);
        }
        lost
    }

    /// Where the bar belongs now. `current` is where it is.
    pub fn position(&self, current: Option<RECT>) -> RECT {
        if self.autohide || matches!(self.reservation, Reservation::WorkArea { .. }) {
            return strip(self.screen, self.edge, self.height);
        }
        let mut data = self.appbar_data();
        data.rc = strip(self.screen, self.edge, self.height);
        // explorer moves the rectangle away from other AppBars and may squeeze it, so its height
        // is set again afterwards.
        appbar_message(ABM_QUERYPOS, &mut data);
        data.rc = strip(data.rc, self.edge, self.height);
        // SETPOS notifies every other AppBar. Two bars answering each other's notifications
        // would never stop, so it is sent only for a real change.
        if current != Some(data.rc) {
            appbar_message(ABM_SETPOS, &mut data);
        }
        data.rc
    }

    fn appbar_data(&self) -> APPBARDATA {
        APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            uEdge: match self.edge {
                Edge::Top => ABE_TOP,
                Edge::Bottom => ABE_BOTTOM,
                Edge::Left => ABE_LEFT,
                Edge::Right => ABE_RIGHT,
            },
            ..Default::default()
        }
    }
}

impl Reserve {
    /// Gives the space back now. A bar can outlive its removal for a moment, and must not take
    /// away then what the next one has reserved.
    pub fn release(&self) {
        if self.released.replace(true) {
            return;
        }
        match self.reservation {
            Reservation::AppBar { .. } => {
                let mut data = self.appbar_data();
                appbar_message(ABM_REMOVE, &mut data);
            }
            // After a change of the resolution the old screen is gone, and with it its work area.
            Reservation::WorkArea { .. } => {
                if monitors::all().iter().any(|monitor| monitor.rect == self.screen) {
                    set_work_area(self.screen);
                }
            }
        }
    }
}

impl Drop for Reserve {
    fn drop(&mut self) {
        self.release();
    }
}

fn appbar_message(message: u32, data: &mut APPBARDATA) -> usize {
    // SAFETY: `data` is initialized and outlives the call.
    with_explorer_tray(|| unsafe { SHAppBarMessage(message, data) })
}

/// Applies to the monitor that contains `area`.
fn set_work_area(mut area: RECT) {
    // SAFETY: SPI_SETWORKAREA reads a RECT, which outlives the call. The notification does not
    // wait for the receivers, so a hung window cannot freeze the bar.
    unsafe {
        if let Err(error) = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some((&raw mut area).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        ) {
            tracing::error!(%error, "could not set the work area");
        }
        let _ = SendNotifyMessageW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(SPI_SETWORKAREA.0 as usize),
            LPARAM(0),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_and_remainder_fill_the_screen() {
        // A monitor left of and above the primary one.
        let screen = RECT { left: -2560, top: -200, right: 0, bottom: 1240 };
        assert_eq!(strip(screen, Edge::Top, 36), RECT { bottom: -164, ..screen });
        assert_eq!(remainder(screen, Edge::Top, 36), RECT { top: -164, ..screen });
        assert_eq!(strip(screen, Edge::Bottom, 36), RECT { top: 1204, ..screen });
        assert_eq!(remainder(screen, Edge::Bottom, 36), RECT { bottom: 1204, ..screen });
        for edge in [Edge::Left, Edge::Right] {
            let (bar, rest) = (strip(screen, edge, 60), remainder(screen, edge, 60));
            assert_eq!(bar.right - bar.left, 60);
            assert_eq!((bar.top, bar.bottom), (screen.top, screen.bottom));
            let (first, second) = if edge == Edge::Left { (bar, rest) } else { (rest, bar) };
            assert_eq!(
                (first.left, first.right, second.right),
                (screen.left, second.left, screen.right)
            );
        }
    }
}
