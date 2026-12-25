//! What programs put on their taskbar button: progress, a small picture, and buttons for the
//! preview.
//!
//! `ITaskbarList3` lives in the program itself. It asks the window of class `Shell_TrayWnd` for
//! the property `TaskbandHWND`, and sends its wishes there as messages. Larger things travel in
//! shared memory that belongs to the process of that window: ours.

use std::{collections::HashMap, ffi::c_void};

use rs_ui::image::{self, Icon};
use windows::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, WPARAM},
    System::{
        Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery},
        Threading::GetCurrentProcessId,
    },
    UI::{
        Shell::{SHFreeShared, SHLockShared, SHUnlockShared},
        WindowsAndMessaging::{HICON, PostMessageW, WM_COMMAND, WM_USER},
    },
};

const PROGRESS_VALUE: u32 = WM_USER + 64;
const PROGRESS_STATE: u32 = WM_USER + 65;
const ADD_BUTTONS: u32 = WM_USER + 76;
const UPDATE_BUTTONS: u32 = WM_USER + 77;
const OVERLAY: u32 = WM_USER + 79;
const OVERLAY_TEXT: u32 = WM_USER + 85;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Progress {
    /// Something happens, but nobody knows how long it takes.
    Unknown,
    Running(f32),
    Paused(f32),
    Failed(f32),
}

impl Progress {
    pub fn share(self) -> f32 {
        match self {
            Self::Unknown => 1.0,
            Self::Running(share) | Self::Paused(share) | Self::Failed(share) => share,
        }
    }
}

/// A button below the preview of a window.
#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub id: u32,
    pub icon: Option<Icon>,
    pub tip: String,
    pub enabled: bool,
    pub visible: bool,
    /// Closes the preview when pressed.
    pub dismisses: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mark {
    value: f32,
    state: u32,
    pub badge: Option<Icon>,
    pub text: String,
    pub buttons: Vec<Button>,
}

impl Mark {
    pub fn progress(&self) -> Option<Progress> {
        // TBPF_INDETERMINATE, TBPF_NORMAL, TBPF_ERROR, TBPF_PAUSED
        match self.state {
            state if state & 4 != 0 => Some(Progress::Failed(self.value)),
            state if state & 8 != 0 => Some(Progress::Paused(self.value)),
            state if state & 2 != 0 => Some(Progress::Running(self.value)),
            state if state & 1 != 0 => Some(Progress::Unknown),
            _ => None,
        }
    }
}

/// By window.
pub type Marks = HashMap<isize, Mark>;

/// Whether the message is one of these.
pub fn is_ours(msg: u32) -> bool {
    (WM_USER + 50..=WM_USER + 90).contains(&msg)
}

/// Takes a message. Returns whether something that can be seen has changed.
pub fn hear(marks: &mut Marks, msg: u32, w: WPARAM, l: LPARAM) -> bool {
    let window = w.0 as i32 as isize;
    tracing::debug!(message = msg - WM_USER, window, l = l.0, "a program marks its button");
    match msg {
        PROGRESS_VALUE => {
            let mark = marks.entry(window).or_default();
            mark.value = share(l.0);
            // A value alone starts the progress, unless it is paused or has failed.
            if mark.state & 0xe == 0 {
                mark.state = 2;
            }
        }
        PROGRESS_STATE => marks.entry(window).or_default().state = l.0 as u32,
        OVERLAY => {
            let icon = HICON(l.0 as i32 as isize as *mut c_void);
            let badge = (l.0 != 0).then(|| image::from_hicon(icon).map(Icon::from)).flatten();
            marks.entry(window).or_default().badge = badge;
        }
        OVERLAY_TEXT => {
            let text = shared(l).map(|bytes| text(&bytes)).unwrap_or_default();
            marks.entry(window).or_default().text = text;
        }
        ADD_BUTTONS | UPDATE_BUTTONS => {
            let Some(bytes) = shared(l) else { return false };
            let new = parse_buttons(&bytes);
            let known = &mut marks.entry(window).or_default().buttons;
            for (mask, button) in new {
                merge(known, mask, button);
            }
        }
        _ => return false,
    }
    true
}

fn share(value: isize) -> f32 {
    (value.max(0) as f32 / 65535.0).min(1.0)
}

/// Copies and frees memory that a program has filled for us.
fn shared(l: LPARAM) -> Option<Vec<u8>> {
    let handle = HANDLE(l.0 as *mut c_void);
    if handle.is_invalid() || l.0 == 0 {
        return None;
    }
    // SAFETY: a handle that is none fails to lock. What is locked is readable at least to the end
    // of the region that VirtualQuery reports, and is copied before it is released.
    unsafe {
        let own = GetCurrentProcessId();
        let start = SHLockShared(handle, own);
        if start.is_null() {
            return None;
        }
        let mut region = MEMORY_BASIC_INFORMATION::default();
        let known =
            VirtualQuery(Some(start), &mut region, size_of::<MEMORY_BASIC_INFORMATION>()) != 0;
        let end = region.BaseAddress as usize + region.RegionSize;
        let length = if known { end.saturating_sub(start as usize).min(1 << 16) } else { 0 };
        let bytes = std::slice::from_raw_parts(start.cast::<u8>(), length).to_vec();
        let _ = SHUnlockShared(start);
        let _ = SHFreeShared(handle, own);
        Some(bytes)
    }
}

fn text(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|unit| *unit != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// Which parts of a button are new: `THB_BITMAP`, `THB_ICON`, `THB_TOOLTIP`, `THB_FLAGS`.
type Mask = u32;

/// A count, then as many buttons: `THUMBBUTTON` with 32-bit handles and without gaps.
fn parse_buttons(bytes: &[u8]) -> Vec<(Mask, Button)> {
    const MOST: usize = 7;
    const START: usize = 4;
    const TIP: usize = 16;
    const FLAGS: usize = TIP + 260 * 2;
    const SIZE: usize = FLAGS + 4;
    let word = |at: usize| -> u32 {
        bytes
            .get(at..at + 4)
            .map_or(0, |four| u32::from_le_bytes([four[0], four[1], four[2], four[3]]))
    };
    let count = (word(0) as usize).min(MOST);
    (0..count)
        .map(|index| START + index * SIZE)
        .take_while(|start| start + SIZE <= bytes.len())
        .map(|start| {
            let (mask, flags) = (word(start), word(start + FLAGS));
            let icon = HICON(word(start + 12) as i32 as isize as *mut c_void);
            let icon = (mask & 2 != 0 && !icon.is_invalid())
                .then(|| image::from_hicon(icon).map(Icon::from))
                .flatten();
            let button = Button {
                id: word(start + 4),
                icon,
                tip: if mask & 4 != 0 {
                    text(&bytes[start + TIP..start + FLAGS])
                } else {
                    String::new()
                },
                enabled: flags & 1 == 0,
                visible: flags & 8 == 0,
                dismisses: flags & 2 != 0,
            };
            (mask, button)
        })
        .collect()
}

fn merge(known: &mut Vec<Button>, mask: Mask, new: Button) {
    let Some(old) = known.iter_mut().find(|button| button.id == new.id) else {
        return known.push(new);
    };
    if mask & 2 != 0 {
        old.icon = new.icon;
    }
    if mask & 4 != 0 {
        old.tip = new.tip;
    }
    if mask & 8 != 0 {
        (old.enabled, old.visible, old.dismisses) = (new.enabled, new.visible, new.dismisses);
    }
}

/// Tells the program that one of its buttons was pressed.
pub fn press(window: HWND, id: u32) {
    const THBN_CLICKED: usize = 0x1800;
    let w = WPARAM(THBN_CLICKED << 16 | (id as usize & 0xffff));
    // SAFETY: posting takes no pointers.
    if let Err(error) = unsafe { PostMessageW(Some(window), WM_COMMAND, w, LPARAM(0)) } {
        tracing::debug!(%error, "nobody took the button");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_starts_and_ends() {
        let mut marks = Marks::new();
        let mut say = |msg, l| {
            hear(&mut marks, msg, WPARAM(7), LPARAM(l));
            marks[&7].progress()
        };
        assert_eq!(say(PROGRESS_VALUE, 32767), Some(Progress::Running(share(32767))));
        assert_eq!(say(PROGRESS_STATE, 8), Some(Progress::Paused(share(32767))));
        assert_eq!(say(PROGRESS_VALUE, 65535), Some(Progress::Paused(1.0)));
        assert_eq!(say(PROGRESS_STATE, 1), Some(Progress::Unknown));
        assert_eq!(say(PROGRESS_STATE, 0), None);
    }

    #[test]
    fn buttons_change_only_where_told() {
        let mut bytes = vec![0u8; 4 + 540];
        bytes[0] = 1;
        bytes[4] = 4 | 8;
        bytes[8] = 9;
        bytes[4 + 16] = b'P';
        let mut known = Vec::new();
        for (mask, button) in parse_buttons(&bytes) {
            merge(&mut known, mask, button);
        }
        assert_eq!((known[0].id, known[0].tip.as_str(), known[0].enabled), (9, "P", true));
        (bytes[4], bytes[4 + 536]) = (8, 1);
        for (mask, button) in parse_buttons(&bytes) {
            merge(&mut known, mask, button);
        }
        assert_eq!((known.len(), known[0].tip.as_str(), known[0].enabled), (1, "P", false));
        bytes[0] = 200;
        assert_eq!(parse_buttons(&bytes).len(), 1, "never beyond the memory");
    }
}
