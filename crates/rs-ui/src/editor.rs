//! Editable text of many lines on glass: notes, descriptions and lists.

use std::{
    cell::{Cell, RefCell},
    hash::Hash,
    ops::Range,
};

use windows::{
    Win32::{
        Graphics::DirectWrite::{DWRITE_HIT_TEST_METRICS, DWRITE_LINE_METRICS, IDWriteTextLayout},
        UI::Input::KeyboardAndMouse::{
            VIRTUAL_KEY, VK_A, VK_BACK, VK_C, VK_DELETE, VK_DOWN, VK_END, VK_HOME, VK_LEFT,
            VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP, VK_V, VK_X, VK_Y,
            VK_Z,
        },
    },
    core::BOOL,
};

use crate::{
    clipboard,
    field::{Reaction, ctrl_down, key_down},
    geometry::{Color, Rect, rect},
    painter::{Align, Painter},
    text::{Text, Type, metrics},
    theme,
};

const NEWLINE: u16 = 10;
/// Steps that can be taken back.
const MOST_STEPS: usize = 200;

#[derive(Clone)]
struct State {
    units: Vec<u16>,
    caret: usize,
}

pub struct Editor {
    /// UTF-16 with `\n` between lines.
    units: RefCell<Vec<u16>>,
    caret: Cell<usize>,
    anchor: Cell<usize>,
    scroll: Cell<f32>,
    /// Where the caret wants to be while it moves up and down, in pixels.
    column: Cell<Option<f32>>,
    high_surrogate: Cell<Option<u16>>,
    past: RefCell<Vec<State>>,
    future: RefCell<Vec<State>>,
    /// Typing letter after letter is one step.
    typing: Cell<bool>,
    /// The width and scale of the last frame, and the height of all lines, in points.
    shape: Cell<(f32, f32, f32)>,
    height: Cell<f32>,
    /// Bring the caret into view with the next frame.
    follow: Cell<bool>,
    kind: Type,
}

impl Editor {
    pub fn new(kind: Type) -> Self {
        Self {
            units: RefCell::default(),
            caret: Cell::default(),
            anchor: Cell::default(),
            scroll: Cell::default(),
            column: Cell::default(),
            high_surrogate: Cell::default(),
            past: RefCell::default(),
            future: RefCell::default(),
            typing: Cell::default(),
            shape: Cell::new((400.0, 1.0, 0.0)),
            height: Cell::default(),
            follow: Cell::default(),
            kind,
        }
    }

    pub fn text(&self) -> String {
        String::from_utf16_lossy(&self.units.borrow())
    }

    pub fn is_empty(&self) -> bool {
        self.units.borrow().is_empty()
    }

    /// Replaces everything, and forgets what could be taken back.
    pub fn set(&self, text: &str) {
        let units: Vec<u16> =
            text.replace("\r\n", "\n").replace('\r', "\n").encode_utf16().collect();
        self.place(units.len(), false);
        self.units.replace(units);
        self.past.borrow_mut().clear();
        self.future.borrow_mut().clear();
        self.typing.set(false);
        self.scroll.set(0.0);
        self.follow.set(false);
    }

    /// Adds text at the caret as if it had been typed.
    pub fn insert(&self, text: &str) {
        self.remember(false);
        self.replace(&text.replace("\r\n", "\n").encode_utf16().collect::<Vec<_>>());
    }

    fn place(&self, position: usize, extend: bool) {
        self.caret.set(position);
        if !extend {
            self.anchor.set(position);
        }
        self.follow.set(true);
    }

    fn selection(&self) -> Range<usize> {
        let (a, b) = (self.anchor.get(), self.caret.get());
        a.min(b)..a.max(b)
    }

    fn remember(&self, typing: bool) {
        if !(typing && self.typing.replace(typing)) {
            self.typing.set(typing);
            let state = State { units: self.units.borrow().clone(), caret: self.caret.get() };
            let mut past = self.past.borrow_mut();
            past.push(state);
            if past.len() > MOST_STEPS {
                past.remove(0);
            }
        }
        self.future.borrow_mut().clear();
    }

    fn travel(&self, from: &RefCell<Vec<State>>, to: &RefCell<Vec<State>>) -> Reaction {
        self.typing.set(false);
        let Some(state) = from.borrow_mut().pop() else { return Reaction::Moved };
        let units = self.units.replace(state.units);
        to.borrow_mut().push(State { units, caret: self.caret.get() });
        self.place(state.caret, false);
        Reaction::Changed
    }

    fn replace(&self, with: &[u16]) {
        let range = self.selection();
        let start = range.start;
        self.units.borrow_mut().splice(range, with.iter().copied());
        self.place(start + with.len(), false);
    }

    fn step(&self, forward: bool, word: bool) -> usize {
        let units = self.units.borrow();
        let mut at = self.caret.get();
        let space = |unit: u16| unit == 32 || unit == NEWLINE || unit == 9;
        let low = |unit: u16| (0xdc00..0xe000).contains(&unit);
        let one = |at: usize| {
            if forward {
                at + if units.get(at + 1).copied().is_some_and(low) { 2 } else { 1 }
            } else {
                at - if at > 1 && low(units[at - 1]) { 2 } else { 1 }
            }
        };
        let end = |at: usize| if forward { at >= units.len() } else { at == 0 };
        if end(at) {
            return at;
        }
        if !word {
            return one(at);
        }
        let next = |at: usize| if forward { units[at] } else { units[at - 1] };
        // Backwards over spaces first, forwards over the word first.
        for skip in if forward { [false, true] } else { [true, false] } {
            while !end(at) && space(next(at)) == skip {
                at = one(at);
            }
        }
        at
    }

    fn layout(&self) -> Option<IDWriteTextLayout> {
        let (width, scale, _) = self.shape.get();
        let units = self.units.borrow();
        Text::get().ok()?.layout(&units, self.kind, scale, width * scale, 1_000_000).ok()
    }

    fn caret_at(layout: &IDWriteTextLayout, position: usize) -> (f32, f32, f32) {
        let (mut x, mut y, mut hit) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
        // SAFETY: all out-pointers are valid; positions past the end are clamped.
        let _ =
            unsafe { layout.HitTestTextPosition(position as u32, false, &mut x, &mut y, &mut hit) };
        (x, y, hit.height)
    }

    fn position_at(&self, layout: &IDWriteTextLayout, x: f32, y: f32) -> usize {
        let (mut trailing, mut inside) = (BOOL::default(), BOOL::default());
        let mut hit = DWRITE_HIT_TEST_METRICS::default();
        // SAFETY: all out-pointers are valid.
        let _ = unsafe { layout.HitTestPoint(x, y, &mut trailing, &mut inside, &mut hit) };
        let units = self.units.borrow();
        let at = hit.textPosition as usize;
        // Behind the end of a line means before its line break.
        let on_break = units.get(at) == Some(&NEWLINE);
        let after = trailing.as_bool() && !on_break;
        (at + if after { hit.length as usize } else { 0 }).min(units.len())
    }

    /// Starts and ends of the lines on the screen.
    fn lines(&self, layout: &IDWriteTextLayout) -> Vec<Range<usize>> {
        let mut count = 0;
        // SAFETY: the first call only counts; the second gets as many as it reports.
        let lines = unsafe {
            let _ = layout.GetLineMetrics(None, &mut count);
            let mut lines = vec![DWRITE_LINE_METRICS::default(); count as usize];
            let _ = layout.GetLineMetrics(Some(&mut lines), &mut count);
            lines
        };
        let mut start = 0;
        lines
            .iter()
            .map(|line| {
                let from = start;
                start += line.length as usize;
                from..start - line.newlineLength as usize
            })
            .collect()
    }

    fn vertical(&self, points: f32, extend: bool) {
        let Some(layout) = self.layout() else { return };
        let (x, y, height) = Self::caret_at(&layout, self.caret.get());
        let x = self.column.get().unwrap_or(x);
        let way = if points == 0.0 { height } else { points * self.shape.get().1 };
        let way = if points.is_sign_negative() { -way.abs() } else { way };
        let target = y + height / 2.0 + way;
        let total = metrics(&layout).map_or(0.0, |metrics| metrics.height);
        let position = if target < 0.0 {
            0
        } else if target > total && self.units.borrow().last() != Some(&NEWLINE) {
            self.units.borrow().len()
        } else {
            self.position_at(&layout, x, target)
        };
        self.place(position, extend);
        self.column.set(Some(x));
    }

    pub fn key(&self, key: VIRTUAL_KEY) -> Reaction {
        self.key_with(key, ctrl_down(), key_down(VK_SHIFT))
    }

    fn key_with(&self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> Reaction {
        if !matches!(key, VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT) {
            self.column.set(None);
        }
        let page = (self.shape.get().2 - 20.0).max(20.0);
        match key {
            VK_LEFT | VK_RIGHT => {
                let before = self.units.borrow()[..self.caret.get()]
                    .rsplit(|unit| *unit == NEWLINE)
                    .next()
                    .map(String::from_utf16_lossy);
                let forward = (key == VK_RIGHT)
                    != before.is_some_and(|line| crate::text::is_right_to_left(&line));
                let range = self.selection();
                if !shift && !range.is_empty() {
                    self.place(if forward { range.end } else { range.start }, false);
                } else {
                    self.place(self.step(forward, ctrl), shift);
                }
            }
            VK_UP => self.vertical(-0.0, shift),
            VK_DOWN => self.vertical(0.0, shift),
            VK_PRIOR => self.vertical(-page, shift),
            VK_NEXT => self.vertical(page, shift),
            VK_HOME if ctrl => self.place(0, shift),
            VK_END if ctrl => self.place(self.units.borrow().len(), shift),
            VK_HOME | VK_END => {
                let Some(layout) = self.layout() else { return Reaction::Moved };
                let at = self.caret.get();
                let line = self.lines(&layout).into_iter().rfind(|line| line.start <= at);
                if let Some(line) = line {
                    self.place(if key == VK_HOME { line.start } else { line.end }, shift);
                }
            }
            VK_BACK | VK_DELETE => {
                if self.selection().is_empty() {
                    let to = self.step(key == VK_DELETE, ctrl);
                    if to == self.caret.get() {
                        return Reaction::Moved;
                    }
                    self.remember(false);
                    self.anchor.set(to);
                } else {
                    self.remember(false);
                }
                self.replace(&[]);
                return Reaction::Changed;
            }
            VK_RETURN if !ctrl => {
                self.remember(false);
                self.replace(&[NEWLINE]);
                return Reaction::Changed;
            }
            VK_TAB if !ctrl && !shift => {
                self.remember(false);
                self.replace(&[32, 32]);
                return Reaction::Changed;
            }
            VK_Z if ctrl && !shift => return self.travel(&self.past, &self.future),
            VK_Y | VK_Z if ctrl => return self.travel(&self.future, &self.past),
            VK_A if ctrl => {
                self.anchor.set(0);
                self.caret.set(self.units.borrow().len());
            }
            VK_C | VK_X if ctrl => {
                if self.selection().is_empty() {
                    return Reaction::Moved;
                }
                let text = String::from_utf16_lossy(&self.units.borrow()[self.selection()]);
                if let Err(error) = clipboard::set_text(&text.replace('\n', "\r\n")) {
                    tracing::warn!(%error, "could not copy");
                } else if key == VK_X {
                    self.remember(false);
                    self.replace(&[]);
                    return Reaction::Changed;
                }
            }
            VK_V if ctrl => {
                let Some(text) = clipboard::text() else { return Reaction::Moved };
                self.insert(&text);
                return Reaction::Changed;
            }
            _ => return Reaction::Ignored,
        }
        self.typing.set(false);
        Reaction::Moved
    }

    /// `WM_CHAR`. Returns whether the text changed.
    pub fn character(&self, unit: u16) -> bool {
        let units: &[u16] = match (self.high_surrogate.take(), unit) {
            (_, 0xd800..0xdc00) => {
                self.high_surrogate.set(Some(unit));
                return false;
            }
            (Some(high), 0xdc00..0xe000) => &[high, unit],
            (_, 0..32 | 127) => return false,
            _ => &[unit],
        };
        self.remember(true);
        self.replace(units);
        true
    }

    /// The pointer went down or moved there, in points from the top left of the area.
    pub fn point(&self, x: f32, y: f32, extend: bool) {
        self.typing.set(false);
        self.column.set(None);
        let Some(layout) = self.layout() else { return };
        let scale = self.shape.get().1;
        let position = self.position_at(&layout, x * scale, (y + self.scroll.get()) * scale);
        self.place(position, extend);
    }

    /// Marks the word at the caret, after a double click.
    pub fn select_word(&self) {
        let at = self.caret.get();
        let units = self.units.borrow();
        let inside = |unit: &u16| *unit != 32 && *unit != NEWLINE;
        let start = units[..at].iter().rposition(|unit| !inside(unit)).map_or(0, |space| space + 1);
        let end = units[at..].iter().position(|unit| !inside(unit)).map_or(units.len(), |n| at + n);
        self.anchor.set(start);
        self.caret.set(end);
    }

    pub fn wheel(&self, notches: f32) {
        self.scroll.set(self.scroll.get() - notches * 60.0);
        self.follow.set(false);
    }

    /// The height of all lines, in points, as of the last frame.
    pub fn content_height(&self) -> f32 {
        self.height.get()
    }

    pub fn draw<Id: Clone + PartialEq + Hash>(
        &self,
        p: &mut Painter<'_, Id>,
        area: Rect,
        placeholder: &str,
        color: Color,
        focused: bool,
    ) {
        let scale = p.scale();
        self.shape.set((area.w, scale, area.h));
        let line = self.kind.size * 1.35;
        if self.is_empty() {
            let first = rect(area.x + 3.0, area.y, area.w, line);
            p.label(first, placeholder, self.kind, color.alpha(0.5), Align::Left);
        }
        let Some(layout) = self.layout() else { return };
        let content = metrics(&layout).map_or(0.0, |metrics| metrics.height / scale);
        self.height.set(content);
        let (x, y, tall) = Self::caret_at(&layout, self.caret.get());
        let (x, y, tall) = (x / scale, y / scale, tall / scale);
        let mut scroll = self.scroll.get();
        if self.follow.take() {
            scroll = scroll.min(y).max(y + tall - area.h);
        }
        let scroll = scroll.min(content - area.h).max(0.0);
        self.scroll.set(scroll);
        p.clipped(area.inset(-3.0, 0.0), |p| {
            let range = self.selection();
            if !range.is_empty() {
                for mark in marked(&layout, range) {
                    let mark = rect(
                        area.x + mark.left / scale,
                        area.y - scroll + mark.top / scale,
                        (mark.width / scale).max(3.0),
                        mark.height / scale,
                    );
                    p.fill(mark, 2.0, theme::accent().alpha(if focused { 0.45 } else { 0.25 }));
                }
            }
            // `layout` centers in the area it gets.
            let whole = rect(area.x, area.y - scroll, area.w, content);
            p.layout(area.x, whole, &layout, color);
            if focused {
                p.fill(rect(area.x + x, area.y - scroll + y, 1.5, tall), 0.0, color);
            }
        });
    }
}

fn marked(layout: &IDWriteTextLayout, range: Range<usize>) -> Vec<DWRITE_HIT_TEST_METRICS> {
    let (start, length) = (range.start as u32, range.len() as u32);
    let mut count = 0;
    // SAFETY: the first call only counts; the second gets as many as it reports.
    unsafe {
        let _ = layout.HitTestTextRange(start, length, 0.0, 0.0, None, &mut count);
        let mut parts = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
        let result = layout.HitTestTextRange(start, length, 0.0, 0.0, Some(&mut parts), &mut count);
        if result.is_err() {
            parts.clear();
        }
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> Editor {
        let editor = Editor::new(theme::BODY);
        for unit in text.encode_utf16() {
            if unit == NEWLINE {
                editor.key_with(VK_RETURN, false, false);
            } else {
                editor.character(unit);
            }
        }
        editor
    }

    #[test]
    fn typing_and_taking_back() {
        let editor = editor("one\ntwo😀");
        editor.key_with(VK_BACK, false, false);
        assert_eq!(editor.text(), "one\ntwo");
        editor.key_with(VK_Z, true, false);
        assert_eq!(editor.text(), "one\ntwo😀");
        editor.key_with(VK_Z, true, false);
        assert_eq!(editor.text(), "one\n", "letters go together");
        editor.key_with(VK_Y, true, false);
        assert_eq!(editor.text(), "one\ntwo😀");
    }

    #[test]
    fn up_and_down_keep_the_column() {
        let editor = editor("abcdef\nab\nabcdef");
        editor.key_with(VK_UP, false, false);
        assert_eq!(editor.caret.get(), 9, "the end of the short line");
        editor.key_with(VK_UP, false, false);
        assert_eq!(editor.caret.get(), 6, "back to the old column");
        editor.key_with(VK_HOME, false, false);
        assert_eq!(editor.caret.get(), 0);
        editor.key_with(VK_DOWN, false, false);
        editor.key_with(VK_END, false, true);
        assert_eq!(editor.selection(), 7..9);
        editor.key_with(VK_END, true, false);
        assert_eq!(editor.caret.get(), 16);
    }

    #[test]
    fn long_lines_wrap() {
        let editor = editor(&"word ".repeat(100));
        editor.shape.set((200.0, 1.0, 100.0));
        let layout = editor.layout().unwrap();
        assert!(editor.lines(&layout).len() > 5);
        editor.key_with(VK_HOME, false, false);
        assert!(editor.caret.get() > 0, "only the line on the screen");
        editor.select_word();
        assert_eq!(editor.selection().len(), 4);
    }
}
