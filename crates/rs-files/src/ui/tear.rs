//! Tabs that leave their window: into the space beside it, or into another window.

use windows::Win32::{
    Foundation::{POINT, RECT},
    System::DataExchange::COPYDATASTRUCT,
    UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetClassNameW, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOSIZE,
        SWP_NOZORDER, SendMessageTimeoutW, SetForegroundWindow, SetWindowPos, WM_COPYDATA,
        WindowFromPoint,
    },
};

use rs_ui::{ghost::Ghost, view::margin_of};

use super::*;

/// Tells our message from others of its kind: "rsTB".
const TAB_MESSAGE: usize = 0x7273_5442;
/// How far a tab has to leave the title bar, in points.
const AWAY: f32 = 26.0;
const TIME: u32 = 1500;
/// Where the pointer holds the tab of a new window, in points.
const GRIP: (f32, f32) = (60.0, 22.0);

/// Where a new window opens, on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Place {
    /// `x,y,width,height`
    pub fn parse(text: &str) -> Option<Self> {
        let numbers: Vec<i32> =
            text.split(',').map(str::parse).collect::<std::result::Result<_, _>>().ok()?;
        let [left, top, width, height] = numbers[..] else { return None };
        ((200..=20_000).contains(&width) && (150..=20_000).contains(&height)).then_some(Self {
            left,
            top,
            width,
            height,
        })
    }

    pub fn rect(self) -> RECT {
        let Self { left, top, width, height } = self;
        RECT { left, top, right: left + width, bottom: top + height }
    }
}

impl Files {
    /// While a tab is held. Beside its own title bar it hangs on the pointer.
    pub fn drag_tab_to(&self, at: Position) {
        let (width, _) = content_size(self.hwnd.get());
        let width = width as f32 / self.scale().max(0.5);
        let inside =
            (-AWAY..TITLE_BAR + AWAY).contains(&at.1) && (-AWAY..width + AWAY).contains(&at.0);
        if inside {
            if self.torn.take().is_some() {
                self.repaint();
            }
            return self.drag_tab(at.0);
        }
        if let Some(ghost) = &*self.torn.borrow() {
            return ghost.follow();
        }
        let (icon, glyph, title) = self.with_tab(|tab| {
            let downloads = tab.location.folder().is_some_and(|path| self.is_downloads(path));
            let glyph = if downloads { places::DOWNLOAD } else { '\u{E8B7}' };
            let icon = self.icons.borrow().get(&format!("place|{}", tab.location.pack())).cloned();
            (icon.and_then(|(icon, _)| icon), glyph, tab.location.title())
        });
        match Ghost::new(icon, glyph, &title) {
            Ok(ghost) => _ = self.torn.replace(Some(ghost)),
            Err(error) => tracing::warn!(%error, "the tab cannot leave"),
        }
        self.repaint();
    }

    /// Lets go of a tab. Does nothing if it is still in its own title bar.
    pub fn drop_tab(&self) {
        let Some(ghost) = self.torn.take() else { return };
        // It would be the window under the pointer otherwise.
        drop(ghost);
        let at = cursor();
        let only = self.tabs.borrow().len() == 1;
        if let Some(other) = window_under(at).filter(|other| *other != self.hwnd.get()) {
            let text = self.with_tab(Tab::pack);
            if send_tab(other, &text) {
                // SAFETY: a window of our other process; we are in front, so we may do this.
                let _ = unsafe { SetForegroundWindow(other) };
                return self.give_up_tab();
            }
        }
        let scale = self.scale();
        let grip = ((GRIP.0 * scale) as i32, (GRIP.1 * scale) as i32);
        let (left, top) = (at.x - grip.0, (at.y - grip.1).max(Screen::at(at).work.top));
        if only {
            return self.move_window(left, top);
        }
        let (width, height) = self.normal_size.get();
        let (width, height) = ((width * scale) as i32, (height * scale) as i32);
        // Not under the taskbar or beyond the screen, as long as enough of it is left.
        let work = Screen::at(at).work;
        let fit = |size: i32, room: i32, least: f32| size.min(room.max((least * scale) as i32));
        let width = fit(width, work.right - left, 640.0);
        let height = fit(height, work.bottom - top, 420.0);
        let text = self.with_tab(Tab::pack);
        let arguments = format!("--at {left},{top},{width},{height} --tab \"{text}\"");
        let program = std::env::current_exe().map(|path| path.display().to_string());
        let started = program
            .map_err(windows::core::Error::from)
            .and_then(|program| shell::launch_with(&program, &arguments));
        match started {
            Ok(()) => self.give_up_tab(),
            Err(error) => {
                tracing::warn!(%error, "no new window for the tab");
                self.repaint();
            }
        }
    }

    pub fn cancel_tearing(&self) -> bool {
        self.torn.take().is_some()
    }

    /// The tab lives on somewhere else.
    fn give_up_tab(&self) {
        if self.tabs.borrow().len() == 1 {
            return self.close();
        }
        self.close_tab(self.active.get());
        // It was not closed, so there is nothing to bring back.
        self.closed.borrow_mut().pop();
    }

    fn move_window(&self, left: i32, top: i32) {
        let hwnd = self.hwnd.get();
        let margin = margin_of(hwnd);
        if frame::is_maximized(hwnd) {
            return self.repaint();
        }
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        // SAFETY: our own live window.
        let moved = unsafe { SetWindowPos(hwnd, None, left - margin, top - margin, 0, 0, flags) };
        if let Err(error) = moved {
            tracing::warn!(%error, "could not move the window");
        }
        self.repaint();
    }

    /// A tab from another window. Returns whether it is ours now.
    pub fn take_tab(&self, l: LPARAM) -> bool {
        const LONGEST: usize = 64 * 1024;
        if l.0 == 0 {
            return false;
        }
        // SAFETY: for WM_COPYDATA Windows has copied the structure and its data into this
        // process, and both stay valid until the message returns.
        let bytes = unsafe {
            let copy = &*(l.0 as *const COPYDATASTRUCT);
            let length = copy.cbData as usize;
            if copy.dwData != TAB_MESSAGE || copy.lpData.is_null() || length > LONGEST {
                return false;
            }
            std::slice::from_raw_parts(copy.lpData.cast::<u8>(), length)
        };
        let Some(tab) = std::str::from_utf8(bytes).ok().and_then(Tab::unpack) else {
            return false;
        };
        self.end_editing();
        let (x, _) = rs_ui::view::from_screen(self.hwnd.get(), cursor());
        let count = self.tabs.borrow().len();
        let index =
            (((x - 8.0) / self.tab_width.get().max(1.0)).round().max(0.0) as usize).min(count);
        self.tabs.borrow_mut().insert(index, tab);
        self.active.set(index);
        self.load();
        true
    }
}

/// A window of ours whose title bar is at this place.
fn window_under(at: POINT) -> Option<HWND> {
    let mut name = [0u16; 32];
    // SAFETY: handles by value; the buffer comes with its length.
    let (hwnd, length) = unsafe {
        let hwnd = GetAncestor(WindowFromPoint(at), GA_ROOT);
        (hwnd, GetClassNameW(hwnd, &mut name) as usize)
    };
    if String::from_utf16_lossy(&name[..length]) != "rs-files" {
        return None;
    }
    let mut place = RECT::default();
    // SAFETY: a valid out-pointer.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut place) }.ok()?;
    // The shadow, if there is one, and the title bar.
    let depth = (20.0 + TITLE_BAR + 8.0) * frame::scale(hwnd);
    (at.y < place.top + depth as i32).then_some(hwnd)
}

fn send_tab(to: HWND, text: &str) -> bool {
    let copy = COPYDATASTRUCT {
        dwData: TAB_MESSAGE,
        cbData: text.len() as u32,
        lpData: text.as_ptr().cast_mut().cast(),
    };
    let mut taken = 0;
    // SAFETY: the structure and the text outlive the call, which has a time limit.
    unsafe {
        let data = LPARAM(&raw const copy as isize);
        let answer = Some(&raw mut taken);
        SendMessageTimeoutW(to, WM_COPYDATA, WPARAM(0), data, SMTO_ABORTIFHUNG, TIME, answer);
    }
    taken != 0
}
