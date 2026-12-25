//! One line of editable text on glass. The system's edit box cannot be used there: GDI text
//! erases the alpha channel.

use std::{
    cell::{Cell, RefCell},
    hash::Hash,
};

use windows::Win32::{
    Graphics::DirectWrite::{DWRITE_HIT_TEST_METRICS, IDWriteTextLayout},
    UI::Input::KeyboardAndMouse::{
        GetKeyState, VIRTUAL_KEY, VK_A, VK_BACK, VK_C, VK_CONTROL, VK_DELETE, VK_END, VK_HOME,
        VK_LEFT, VK_MENU, VK_RIGHT, VK_SHIFT, VK_V, VK_X,
    },
};

use crate::{
    clipboard,
    geometry::{Rect, rect},
    painter::{Align, Painter},
    text::{Text, Type, caret_x, is_right_to_left, position_at},
    theme,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    /// Not a key for a text field.
    Ignored,
    /// Only the caret or the selection moved.
    Moved,
    Changed,
}

#[derive(Default)]
pub struct Field {
    /// UTF-16, because that is what positions in DirectWrite and Windows messages count.
    units: RefCell<Vec<u16>>,
    caret: Cell<usize>,
    /// The other end of the selection.
    anchor: Cell<usize>,
    scroll: Cell<f32>,
    high_surrogate: Cell<Option<u16>>,
    /// Shows dots, for passwords.
    hidden: Cell<bool>,
}

pub fn key_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: no pointers; reads the key state of this thread's current message.
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

/// Ctrl without Alt: AltGr arrives as Ctrl+Alt and types characters.
pub fn ctrl_down() -> bool {
    key_down(VK_CONTROL) && !key_down(VK_MENU)
}

impl Field {
    pub fn text(&self) -> String {
        String::from_utf16_lossy(&self.units.borrow())
    }

    pub fn is_empty(&self) -> bool {
        self.units.borrow().is_empty()
    }

    /// Replaces everything and puts the caret at the end.
    pub fn set(&self, text: &str) {
        let units: Vec<u16> = text.encode_utf16().collect();
        self.move_to(units.len(), false);
        self.units.replace(units);
        self.scroll.set(0.0);
    }

    pub fn select_all(&self) {
        self.select(0, self.units.borrow().len());
    }

    /// `from` and `to` count UTF-16 units.
    pub fn select(&self, from: usize, to: usize) {
        self.anchor.set(from);
        self.caret.set(to);
    }

    fn move_to(&self, position: usize, extend: bool) {
        self.caret.set(position);
        if !extend {
            self.anchor.set(position);
        }
    }

    fn selection(&self) -> std::ops::Range<usize> {
        let (a, b) = (self.anchor.get(), self.caret.get());
        a.min(b)..a.max(b)
    }

    fn replace_selection(&self, with: &[u16]) {
        let range = self.selection();
        let start = range.start;
        self.units.borrow_mut().splice(range, with.iter().copied());
        self.move_to(start + with.len(), false);
    }

    fn selected_text(&self) -> String {
        String::from_utf16_lossy(&self.units.borrow()[self.selection()])
    }

    /// The next boundary: a character, or a word.
    fn step(&self, forward: bool, word: bool) -> usize {
        let units = self.units.borrow();
        let is_space = |index: usize| units[index] == u16::from(b' ');
        let mut at = self.caret.get();
        if forward {
            if word {
                while at < units.len() && !is_space(at) {
                    at += 1;
                }
                while at < units.len() && is_space(at) {
                    at += 1;
                }
            } else if at < units.len() {
                at += if (0xd800..0xdc00).contains(&units[at]) { 2 } else { 1 };
            }
        } else if word {
            while at > 0 && is_space(at - 1) {
                at -= 1;
            }
            while at > 0 && !is_space(at - 1) {
                at -= 1;
            }
        } else if at > 0 {
            at -= if (0xdc00..0xe000).contains(&units[at - 1]) { 2 } else { 1 };
        }
        at.min(units.len())
    }

    pub fn key(&self, key: VIRTUAL_KEY) -> Reaction {
        let (ctrl, shift) = (ctrl_down(), key_down(VK_SHIFT));
        self.key_with(key, ctrl, shift)
    }

    fn key_with(&self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> Reaction {
        match key {
            VK_LEFT | VK_RIGHT => {
                // The arrows follow the eye, not the memory.
                let forward = (key == VK_RIGHT) != is_right_to_left(&self.text());
                let range = self.selection();
                if !shift && !range.is_empty() {
                    self.move_to(if forward { range.end } else { range.start }, false);
                } else {
                    self.move_to(self.step(forward, ctrl), shift);
                }
            }
            VK_HOME => self.move_to(0, shift),
            VK_END => self.move_to(self.units.borrow().len(), shift),
            VK_BACK | VK_DELETE => {
                if self.selection().is_empty() {
                    self.anchor.set(self.step(key == VK_DELETE, ctrl));
                }
                if self.selection().is_empty() {
                    return Reaction::Moved;
                }
                self.replace_selection(&[]);
                return Reaction::Changed;
            }
            VK_A if ctrl => self.select_all(),
            VK_C | VK_X if ctrl => {
                if self.selection().is_empty() || self.hidden.get() {
                    return Reaction::Moved;
                }
                if let Err(error) = clipboard::set_text(&self.selected_text()) {
                    tracing::warn!(%error, "could not copy");
                } else if key == VK_X {
                    self.replace_selection(&[]);
                    return Reaction::Changed;
                }
            }
            VK_V if ctrl => {
                let Some(text) = clipboard::text() else { return Reaction::Moved };
                let line: Vec<u16> = text
                    .trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>()
                    .encode_utf16()
                    .collect();
                self.replace_selection(&line);
                return Reaction::Changed;
            }
            _ => return Reaction::Ignored,
        }
        Reaction::Moved
    }

    /// `WM_CHAR`. Returns whether the text changed.
    pub fn character(&self, unit: u16) -> bool {
        match (self.high_surrogate.take(), unit) {
            (_, 0xd800..0xdc00) => {
                self.high_surrogate.set(Some(unit));
                return false;
            }
            (Some(high), 0xdc00..0xe000) => self.replace_selection(&[high, unit]),
            // Backspace and other control characters are handled as keys.
            (_, 0..32 | 127) => return false,
            _ => self.replace_selection(&[unit]),
        }
        true
    }

    /// Shows dots instead of the text, which then cannot be copied either.
    pub fn hide(&self, hidden: bool) {
        self.hidden.set(hidden);
    }

    fn layout(&self, text: &Text, kind: Type, scale: f32) -> Option<IDWriteTextLayout> {
        let units = self.units.borrow();
        if self.hidden.get() {
            // One for each unit, so that positions stay the same.
            return text.layout(&vec![0x2022; units.len()], kind, scale, 1e6, 1).ok();
        }
        text.layout(&units, kind, scale, 1e6, 1).ok()
    }

    /// The pointer went down or moved `x` points right of the text's left edge.
    pub fn point(&self, x: f32, kind: Type, scale: f32, extend: bool) {
        let layout = Text::get().ok().and_then(|text| self.layout(&text, kind, scale));
        if let Some(layout) = layout {
            let position = position_at(&layout, (x + self.scroll.get()) * scale);
            self.move_to(position.min(self.units.borrow().len()), extend);
        }
    }

    pub fn draw<Id: Clone + PartialEq + Hash>(
        &self,
        painter: &mut Painter<'_, Id>,
        area: Rect,
        kind: Type,
        placeholder: &str,
        focused: bool,
    ) {
        if self.is_empty() {
            painter.label(area.skip_left(3.0), placeholder, kind, theme::faint(), Align::Left);
        }
        let scale = painter.scale();
        let Some(layout) = self.layout(painter.typesetter(), kind, scale) else { return };
        let caret = caret_x(&layout, self.caret.get()) / scale;
        // Keep the caret in sight.
        let scroll = self.scroll.get().min(caret).max(caret - area.w + 2.0).max(0.0);
        self.scroll.set(scroll);
        let line = kind.size * 1.4;
        let (_, middle) = area.center();
        painter.clipped(area, |painter| {
            let range = self.selection();
            if focused && !range.is_empty() {
                for (left, width) in selected_boxes(&layout, range) {
                    let mark = rect(
                        area.x - scroll + left / scale,
                        middle - line / 2.0,
                        width / scale,
                        line,
                    );
                    painter.fill(mark, 2.0, theme::accent().alpha(0.45));
                }
            }
            painter.layout(area.x - scroll, area, &layout, theme::text());
            if focused {
                let bar = rect(area.x - scroll + caret, middle - line / 2.0, 1.5, line);
                painter.fill(bar, 0.0, theme::accent());
            }
        });
    }
}

/// Left edges and widths of the marked parts. Mixed directions give more than one.
fn selected_boxes(layout: &IDWriteTextLayout, range: std::ops::Range<usize>) -> Vec<(f32, f32)> {
    let mut boxes = [DWRITE_HIT_TEST_METRICS::default(); 16];
    let mut count = 0;
    // SAFETY: the array and the counter are valid out-pointers.
    let result = unsafe {
        layout.HitTestTextRange(
            range.start as u32,
            range.len() as u32,
            0.0,
            0.0,
            Some(&mut boxes),
            &mut count,
        )
    };
    let count = if result.is_ok() { count as usize } else { 0 };
    boxes.iter().take(count).map(|part| (part.left, part.width)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(text: &str) -> Field {
        let field = Field::default();
        for unit in text.encode_utf16() {
            field.character(unit);
        }
        field
    }

    #[test]
    fn typing_and_deleting() {
        let field = field("ab😀c");
        assert_eq!(field.text(), "ab😀c");
        field.key_with(VK_BACK, false, false);
        field.key_with(VK_BACK, false, false);
        assert_eq!(field.text(), "ab", "an emoji is one character");
        field.key_with(VK_HOME, false, false);
        assert_eq!(field.key_with(VK_DELETE, false, false), Reaction::Changed);
        assert_eq!(field.text(), "b");
        assert_eq!(field.key_with(VK_HOME, false, false), Reaction::Moved);
        assert_eq!(field.key_with(VK_BACK, false, false), Reaction::Moved);
    }

    #[test]
    fn typing_replaces_the_selection() {
        let field = field("one two");
        field.key_with(VK_LEFT, true, true);
        assert_eq!(field.selected_text(), "two");
        field.character(u16::from(b'x'));
        assert_eq!(field.text(), "one x");
        field.key_with(VK_A, true, false);
        field.key_with(VK_DELETE, false, false);
        assert!(field.is_empty());
    }

    #[test]
    fn arrows_follow_the_eye_in_arabic() {
        let field = field("سلام");
        field.key_with(VK_HOME, false, false);
        field.key_with(VK_LEFT, false, false);
        assert_eq!(field.caret.get(), 1);
        field.key_with(VK_RIGHT, false, false);
        assert_eq!(field.caret.get(), 0);
    }
}
