//! What was copied before: the list behind Win+V. In memory only.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use rs_system::registry::number;
use rs_ui::{
    clipboard::{self, Clipboard},
    geometry::{Rect, rect},
    image::{self, Icon, Image},
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Input, View, request_repaint},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::Registry::{HKEY_CURRENT_USER, REG_DWORD, RegSetKeyValueW},
        UI::{
            Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_DELETE, VK_DOWN, VK_RETURN, VK_UP},
            WindowsAndMessaging::WM_KEYDOWN,
        },
    },
    core::w,
};

use crate::flyouts::{Act, Owner, dismissal};

#[derive(Debug, Clone)]
pub enum Content {
    Text(Arc<str>),
    /// The file, and a small copy to look at.
    Picture(Arc<[u8]>, Icon),
}

impl Content {
    fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Picture(a, _), Self::Picture(b, _)) => a == b,
            _ => false,
        }
    }

    fn size(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Picture(png, small) => png.len() + small.image.pixels.len() * 4,
        }
    }
}

#[derive(Debug, Clone)]
struct Clip {
    id: u64,
    pinned: bool,
    content: Content,
}

#[derive(Default)]
pub struct Clips {
    list: RefCell<Vec<Clip>>,
    last: Cell<u64>,
}

/// As in Windows.
const MOST: usize = 25;
/// Of all together. The oldest go first.
const MOST_BYTES: usize = 6 << 20;
const LONGEST_TEXT: usize = 1 << 20;

pub fn is_enabled() -> bool {
    let key = r"Software\Microsoft\Clipboard";
    number(HKEY_CURRENT_USER, key, "EnableClipboardHistory") == Some(1)
}

/// The same switch as in the settings of Windows.
pub fn enable() -> windows::core::Result<()> {
    let value = 1u32;
    // SAFETY: static strings; pointer and size describe `value`.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Clipboard"),
            w!("EnableClipboardHistory"),
            REG_DWORD.0,
            Some((&raw const value).cast()),
            size_of::<u32>() as u32,
        )
        .ok()
    }
}

/// Password managers mark what nobody should remember.
fn is_secret() -> bool {
    let marked = ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore"];
    if marked.iter().any(|name| clipboard::has(clipboard::format(name))) {
        return true;
    }
    let allowed = clipboard::format("CanIncludeInClipboardHistory");
    clipboard::has(allowed)
        && Clipboard::open()
            .ok()
            .and_then(|open| open.take(allowed))
            .is_none_or(|bytes| bytes.iter().take(4).all(|&byte| byte == 0))
}

/// Reads what was just copied. May wait for the program it comes from, so not on the thread of
/// the bar. Needs COM.
pub fn read() -> Option<Content> {
    if is_secret() {
        return None;
    }
    if clipboard::has_text() {
        let text = clipboard::text()?;
        let useful = !text.trim().is_empty() && text.len() <= LONGEST_TEXT;
        return useful.then(|| Content::Text(text.into()));
    }
    if clipboard::has_picture() {
        return remember(&clipboard::picture()?);
    }
    None
}

pub fn remember(picture: &Image) -> Option<Content> {
    let png = picture.to_png().ok()?;
    if png.len() > MOST_BYTES / 2 {
        return None;
    }
    let (width, height) = picture.fitted(220);
    let small = if width < picture.width { picture.resize(width, height) } else { picture.clone() };
    Some(Content::Picture(png.into(), small.into()))
}

/// Puts it on the clipboard again. Needs COM.
pub fn restore(content: &Content) -> windows::core::Result<()> {
    match content {
        Content::Text(text) => clipboard::set_text(text),
        Content::Picture(png, _) => clipboard::set_picture(&image::decode(png)?, png),
    }
}

impl Clips {
    /// The newest goes first, also if it was there before.
    pub fn add(&self, content: Content) {
        let mut list = self.list.borrow_mut();
        let known = list.iter().position(|clip| clip.content.is(&content));
        let clip = match known {
            Some(index) => list.remove(index),
            None => {
                self.last.set(self.last.get() + 1);
                Clip { id: self.last.get(), pinned: false, content }
            }
        };
        list.insert(0, clip);
        let mut bytes = 0;
        let mut count = 0;
        list.retain(|clip| {
            bytes += clip.content.size();
            count += 1;
            clip.pinned || (count <= MOST && bytes <= MOST_BYTES)
        });
    }

    pub fn get(&self, id: u64) -> Option<Content> {
        self.list.borrow().iter().find(|clip| clip.id == id).map(|clip| clip.content.clone())
    }

    /// Keeps those that are pinned.
    pub fn clear(&self) {
        self.list.borrow_mut().retain(|clip| clip.pinned);
    }

    pub fn forget(&self) {
        self.list.borrow_mut().clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Clip(u64),
    Pin(u64),
    Remove(u64),
    Clear,
    Enable,
    Bar,
}

pub struct ClipsCard {
    owner: Rc<dyn Owner>,
    clips: Rc<Clips>,
    enabled: bool,
    offset: Cell<f32>,
    chosen: Cell<usize>,
}

const TOP: f32 = 56.0;
const TEXT_ROW: f32 = 74.0;
const PICTURE_ROW: f32 = 112.0;
const VIEW: f32 = 388.0;

impl ClipsCard {
    pub const WIDTH: f32 = 360.0;
    pub const HEIGHT: f32 = TOP + VIEW + 12.0;

    pub fn new(owner: Rc<dyn Owner>, clips: Rc<Clips>, enabled: bool) -> Self {
        Self { owner, clips, enabled, offset: Cell::new(0.0), chosen: Cell::new(0) }
    }

    /// Where each row begins, and where the last one ends.
    fn rows(&self) -> Vec<f32> {
        let mut y = 0.0;
        let mut rows = vec![0.0];
        for clip in self.clips.list.borrow().iter() {
            y += match clip.content {
                Content::Text(_) => TEXT_ROW,
                Content::Picture(..) => PICTURE_ROW,
            };
            rows.push(y);
        }
        rows
    }

    fn scroll(&self, to: f32) {
        let end = self.rows().last().copied().unwrap_or(0.0);
        self.offset.set(to.clamp(0.0, (end - VIEW).max(0.0)));
    }

    fn choose(&self, index: usize) {
        let rows = self.rows();
        let index = index.min(rows.len().saturating_sub(2));
        self.chosen.set(index);
        if let (Some(&top), Some(&bottom)) = (rows.get(index), rows.get(index + 1)) {
            let offset = self.offset.get();
            self.scroll(offset.clamp(bottom - VIEW, top));
        }
    }

    fn id_at(&self, index: usize) -> Option<u64> {
        self.clips.list.borrow().get(index).map(|clip| clip.id)
    }

    fn draw_clip(&self, p: &mut Painter<'_, Id>, clip: &Clip, card: Rect, chosen: bool) {
        p.card(card, 16.0);
        let touch = p.button(card, 16.0, Id::Clip(clip.id));
        if chosen {
            p.stroke(card.inset(0.5, 0.5), 16.0, theme::accent());
        }
        let inside = card.inset(14.0, 8.0).skip_right(28.0);
        match &clip.content {
            Content::Text(text) => {
                // Only what can be seen.
                let start: String = text.trim().chars().take(240).collect();
                let line = start.split_whitespace().collect::<Vec<_>>().join(" ");
                p.paragraph(inside, &line, theme::CAPTION, theme::text(), Align::Left, 3);
            }
            Content::Picture(_, small) => {
                let (w, h) = (small.image.width as f32, small.image.height as f32);
                let scale = (inside.w / w).min(inside.h / h).min(1.0);
                let side = w.max(h) * scale;
                let place = rect(
                    inside.x + (w * scale - side) / 2.0,
                    inside.center().1 - side / 2.0,
                    side,
                    side,
                );
                p.icon(place, small, 1.0);
            }
        }
        let pin = rect(card.right() - 34.0, card.y + 5.0, 28.0, 28.0);
        let remove = pin.offset(0.0, 30.0);
        let on_pin = p.button(pin, 14.0, Id::Pin(clip.id));
        let on_remove = p.button(remove, 14.0, Id::Remove(clip.id));
        let hot = touch.hovered || on_pin.hovered || on_remove.hovered;
        if clip.pinned || hot {
            let color = if clip.pinned { theme::accent() } else { theme::muted() };
            p.glyph(pin, if clip.pinned { '\u{E840}' } else { '\u{E718}' }, 12.0, color);
        }
        if hot {
            p.glyph(remove, '\u{E74D}', 12.0, theme::muted());
        }
    }
}

impl View for ClipsCard {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let area = p.area();
        let title = rect(20.0, 14.0, 200.0, 30.0);
        p.label(title, "Clipboard", theme::SUBTITLE, theme::text(), Align::Left);
        let list = self.clips.list.borrow();
        let view = rect(0.0, TOP, area.w, VIEW);
        if !self.enabled {
            let text = rect(40.0, view.y + 90.0, area.w - 80.0, 60.0);
            let about = "See here what you copied before, and use it again. It stays in memory \
                         and is gone when you sign out.";
            p.paragraph(text, about, theme::BODY, theme::muted(), Align::Center, 4);
            let button = rect(area.w / 2.0 - 60.0, view.y + 190.0, 120.0, 34.0);
            let color = p.plain(button, Id::Enable, theme::accent());
            p.label(button, "Turn on", theme::BODY, color, Align::Center);
            return;
        }
        if list.is_empty() {
            let text = rect(view.x, view.y + 140.0, view.w, 24.0);
            p.glyph(text.offset(0.0, -40.0), '\u{E8C8}', 26.0, theme::faint());
            p.label(text, "Copy something", theme::BODY, theme::muted(), Align::Center);
            return;
        }
        let clear = rect(area.right() - 96.0, 14.0, 80.0, 30.0);
        let color = p.plain(clear, Id::Clear, theme::muted());
        p.label(clear, "Clear all", theme::CAPTION, color, Align::Center);
        let rows = self.rows();
        let offset = p.spring("offset", self.offset.get(), Feel::SMOOTH);
        p.clipped(view, |p| {
            for (index, clip) in list.iter().enumerate() {
                let (top, bottom) = (rows[index] - offset, rows[index + 1] - offset);
                if bottom < 0.0 || top > view.h {
                    continue;
                }
                let card = rect(12.0, view.y + top, area.w - 24.0, bottom - top - 6.0);
                self.draw_clip(p, clip, card, index == self.chosen.get());
            }
            p.scroll_bar(view, offset, rows.last().copied().unwrap_or(0.0), Id::Bar);
        });
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        match input {
            Input::Click { id, .. } => match id {
                Id::Clip(id) => self.owner.act(Act::Paste(id)),
                Id::Pin(id) => {
                    let mut list = self.clips.list.borrow_mut();
                    if let Some(clip) = list.iter_mut().find(|clip| clip.id == id) {
                        clip.pinned = !clip.pinned;
                    }
                }
                Id::Remove(id) => {
                    self.clips.list.borrow_mut().retain(|clip| clip.id != id);
                    self.choose(self.chosen.get());
                    self.scroll(self.offset.get());
                }
                Id::Clear => {
                    self.clips.clear();
                    self.scroll(0.0);
                }
                Id::Enable => self.owner.act(Act::RememberClips),
                Id::Bar => {}
            },
            Input::Wheel { notches, sideways: false, .. } => {
                self.scroll(self.offset.get() - notches * TEXT_ROW);
            }
            _ => return,
        }
        request_repaint(hwnd);
    }

    fn outside(&self, _: HWND) {
        self.owner.dismiss();
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg == WM_KEYDOWN {
            let at = self.chosen.get();
            match VIRTUAL_KEY(w.0 as u16) {
                VK_DOWN => self.choose(at + 1),
                VK_UP => self.choose(at.saturating_sub(1)),
                VK_RETURN => {
                    if let Some(id) = self.id_at(at) {
                        self.owner.act(Act::Paste(id));
                    }
                }
                VK_DELETE => {
                    if let Some(id) = self.id_at(at) {
                        self.clips.list.borrow_mut().retain(|clip| clip.id != id);
                        self.choose(at);
                    }
                }
                _ => return dismissal(&*self.owner, msg, w),
            }
            request_repaint(hwnd);
            return Some(LRESULT(0));
        }
        dismissal(&*self.owner, msg, w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Content {
        Content::Text(text.into())
    }

    fn texts(clips: &Clips) -> Vec<String> {
        clips
            .list
            .borrow()
            .iter()
            .map(|clip| match &clip.content {
                Content::Text(text) => text.to_string(),
                Content::Picture(..) => "picture".into(),
            })
            .collect()
    }

    #[test]
    fn copied_again_goes_first_without_a_double() {
        let clips = Clips::default();
        ["a", "b", "c", "a"].into_iter().for_each(|value| clips.add(text(value)));
        assert_eq!(texts(&clips), ["a", "c", "b"]);
    }

    #[test]
    fn old_ones_go_but_not_pinned_ones() {
        let clips = Clips::default();
        clips.add(text("keep"));
        clips.list.borrow_mut()[0].pinned = true;
        for index in 0..40 {
            clips.add(text(&index.to_string()));
        }
        let list = texts(&clips);
        assert_eq!((list.len(), list[0].as_str()), (MOST + 1, "39"));
        assert!(list.contains(&"keep".to_owned()));
        clips.clear();
        assert_eq!(texts(&clips), ["keep"]);
        clips.add(text(&"x".repeat(MOST_BYTES)));
        clips.add(text("small"));
        assert_eq!(texts(&clips), ["small", "keep"]);
    }

    #[test]
    fn pictures_are_kept_as_small_files() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let picture = Image::new(1000, 500, vec![0xff20_4060; 500_000]);
        let Some(Content::Picture(png, small)) = remember(&picture) else { panic!() };
        assert!(png.len() < 100_000);
        assert_eq!((small.image.width, small.image.height), (220, 110));
        assert_eq!(image::decode(&png).unwrap(), picture);
    }
}
