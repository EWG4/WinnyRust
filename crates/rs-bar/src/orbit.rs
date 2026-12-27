//! The page with the solar system, a program of its own: `rs-orbit.exe`.
//!
//! The taskbar opens it, by shortcut or when nobody has used the computer for a while, and tells it
//! who has written. Only the icons cross over, no names and no texts.

use std::{cell::Cell, cell::RefCell, time::Duration};

use rs_ui::{image::Image, programs};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{
            DataExchange::COPYDATASTRUCT,
            Power::{CallNtPowerInformation, ES_DISPLAY_REQUIRED, SystemExecutionState},
            StationsAndDesktops::{CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop},
            SystemInformation::GetTickCount,
        },
        UI::{
            Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
            WindowsAndMessaging::{
                IsWindow, PostMessageW, RegisterWindowMessageW, SMTO_ABORTIFHUNG,
                SendMessageTimeoutW, WM_CLOSE, WM_COPYDATA,
            },
        },
    },
    core::w,
};

use crate::notices::Notices;

/// Both programs know this number.
const ICONS: usize = 0x5253_4F31;
/// More do not fit.
const MOST: usize = 9;

pub struct Orbit {
    window: Cell<HWND>,
    /// What it says when it opens, and when its icons were clicked.
    pub message: u32,
    /// The notices whose icons it has.
    known: RefCell<Vec<u64>>,
}

impl Orbit {
    pub fn new() -> Self {
        // SAFETY: a static string.
        let message = unsafe { RegisterWindowMessageW(w!("rs-shell solar system")) };
        Self { window: Cell::default(), message, known: RefCell::default() }
    }

    pub fn is_open(&self) -> bool {
        let window = self.window.get();
        // SAFETY: passed by value and may be stale.
        !window.is_invalid() && unsafe { IsWindow(Some(window)) }.as_bool()
    }

    pub fn opened(&self, window: HWND) {
        self.window.set(window);
        // Something no list has, so that the first one is always sent.
        self.known.replace(vec![u64::MAX]);
    }

    pub fn close(&self) {
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(self.window.get()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    /// Sends the icons of those who have written, if something has changed.
    pub fn show(&self, notices: &Notices, own: HWND) {
        if !self.is_open() {
            return;
        }
        let list = notices.senders(MOST);
        let ids: Vec<u64> = list.iter().map(|(id, _)| *id).collect();
        if self.known.replace(ids.clone()) == ids {
            return;
        }
        let mut words: Vec<u32> = Vec::new();
        for (_, icon) in list {
            let Some(icon) = icon.or_else(|| programs::drawn("shell")) else { continue };
            let (width, height) = icon.image.fitted(64);
            let Image { width, height, pixels } = icon.image.resize(width, height);
            words.extend([width as u32, height as u32]);
            words.extend(pixels);
        }
        let data = COPYDATASTRUCT {
            dwData: ICONS,
            cbData: size_of_val(words.as_slice()) as u32,
            lpData: words.as_ptr().cast_mut().cast(),
        };
        // SAFETY: the structure and what it names outlive the call, which waits only for a moment.
        unsafe {
            SendMessageTimeoutW(
                self.window.get(),
                WM_COPYDATA,
                WPARAM(own.0 as usize),
                LPARAM((&raw const data) as isize),
                SMTO_ABORTIFHUNG,
                300,
                None,
            )
        };
    }
}

/// How long nobody has touched mouse or keyboard.
pub fn idle() -> Duration {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: the structure knows its size.
    let passed = unsafe {
        let _ = GetLastInputInfo(&mut info);
        GetTickCount().wrapping_sub(info.dwTime)
    };
    Duration::from_millis(passed.into())
}

/// Whether a program needs the screen, such as one that plays a film, or the screen is locked.
pub fn is_screen_needed() -> bool {
    let mut state = 0u32;
    // SAFETY: the out-pointer comes with its size. The desktop is ours and closed at once.
    unsafe {
        let size = size_of::<u32>() as u32;
        let out = Some((&raw mut state).cast());
        let asked = CallNtPowerInformation(SystemExecutionState, None, 0, out, size).is_ok();
        let needed = asked && state & ES_DISPLAY_REQUIRED.0 != 0;
        // While the computer is locked, only Windows itself can open this one.
        let locked = match OpenInputDesktop(Default::default(), false, DESKTOP_READOBJECTS) {
            Ok(desktop) => {
                let _ = CloseDesktop(desktop);
                false
            }
            Err(_) => true,
        };
        needed || locked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_that_is_not_there_is_not_open() {
        let orbit = Orbit::new();
        assert!(!orbit.is_open());
        orbit.opened(HWND(0x7fff_1234 as *mut _));
        assert!(!orbit.is_open());
        orbit.show(&Notices::default(), HWND::default());
        assert!(idle() < Duration::from_secs(60 * 86_400));
        let _ = is_screen_needed();
    }
}
