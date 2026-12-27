//! Notifications: small cards that pop up, and the list of those that came before.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use rs_system::registry;
use rs_ui::{
    geometry::{Rect, rect},
    image::Icon,
    motion::Feel,
    painter::{Align, Painter},
    text::Text,
    theme,
    view::{Button, Input, View, request_repaint},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::Registry::HKEY_CURRENT_USER,
};

use crate::{
    flyouts::{Act, Owner, dismissal},
    sounds,
    tray::IconId,
};

/// What happens when it is clicked.
#[derive(Debug, Clone, PartialEq)]
pub enum Open {
    Nothing,
    /// The program is told, and does what it likes.
    Tray(IconId),
    Launch(String),
}

/// What it sounds like: names of events in the sound scheme.
#[derive(Debug, Clone, PartialEq)]
pub enum Ring {
    Silent,
    Once(String),
    /// Alarms and calls, until the card is gone.
    Loop(String),
}

impl Default for Ring {
    fn default() -> Self {
        Self::Once("Notification.Default".into())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    /// Given by [`Notices::add`].
    pub id: u64,
    /// What Windows calls the sender, for its own switch in the settings.
    pub sender: String,
    pub app: String,
    pub icon: Option<Icon>,
    pub title: String,
    pub text: String,
    pub time: String,
    pub open: Open,
    pub ring: Ring,
}

/// The newest first.
#[derive(Default)]
pub struct Notices {
    list: RefCell<Vec<Notice>>,
    last: Cell<u64>,
    /// Since the list was opened.
    unseen: Cell<usize>,
}

const MOST: usize = 40;

impl Notices {
    pub fn add(&self, mut notice: Notice) -> Notice {
        self.last.set(self.last.get() + 1);
        notice.id = self.last.get();
        let mut list = self.list.borrow_mut();
        list.insert(0, notice.clone());
        list.truncate(MOST);
        self.unseen.set((self.unseen.get() + 1).min(list.len()));
        notice
    }

    pub fn get(&self, id: u64) -> Option<Notice> {
        self.list.borrow().iter().find(|notice| notice.id == id).cloned()
    }

    pub fn remove(&self, id: u64) {
        self.list.borrow_mut().retain(|notice| notice.id != id);
        self.unseen.set(self.unseen.get().min(self.list.borrow().len()));
    }

    pub fn clear(&self) {
        self.list.borrow_mut().clear();
        self.unseen.set(0);
    }

    pub fn see(&self) {
        self.unseen.set(0);
    }

    /// The last notice of each sender with its icon, the newest first.
    pub fn senders(&self, most: usize) -> Vec<(u64, Option<Icon>)> {
        let list = self.list.borrow();
        let mut known: Vec<&str> = Vec::new();
        let mut senders = Vec::new();
        for notice in list.iter() {
            if !known.contains(&notice.sender.as_str()) && senders.len() < most {
                known.push(&notice.sender);
                // Our own may have a picture of what was on the screen.
                let icon = notice.icon.clone().filter(|_| notice.sender != OWN);
                senders.push((notice.id, icon));
            }
        }
        senders
    }

    pub fn unseen(&self) -> usize {
        self.unseen.get()
    }
}

/// The sender of what rs-shell itself has to say.
pub const OWN: &str = "rs-shell";

const SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";

fn number(key: &str, name: &str) -> Option<u32> {
    registry::number(HKEY_CURRENT_USER, key, name)
}

/// Whether the user wants to hear from this sender at all.
pub fn is_wanted(sender: &str) -> bool {
    const ALL: &str = r"Software\Microsoft\Windows\CurrentVersion\PushNotifications";
    number(ALL, "ToastEnabled") != Some(0)
        && number(&format!(r"{SETTINGS}\{sender}"), "Enabled") != Some(0)
}

/// Whether it may pop up, and not only stay in the list.
pub fn may_pop_up(sender: &str) -> bool {
    number(&format!(r"{SETTINGS}\{sender}"), "ShowBanner") != Some(0)
}

/// Returns whether it goes on until [`sounds::stop`].
pub fn play_sound(sender: &str, ring: &Ring) -> bool {
    let on = number(SETTINGS, "NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND") != Some(0)
        && number(&format!(r"{SETTINGS}\{sender}"), "SoundFile") != Some(0);
    match ring {
        Ring::Once(event) if on => sounds::play(event),
        Ring::Loop(event) if on => {
            sounds::repeat(event);
            return true;
        }
        _ => {}
    }
    false
}

// The card that pops up.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToastId {
    Body,
    Close,
}

pub struct Toast {
    owner: Rc<dyn Owner>,
    pub notice: Notice,
    lines: usize,
}

const LINE: f32 = 17.0;

impl Toast {
    pub const WIDTH: f32 = 364.0;

    pub fn new(owner: Rc<dyn Owner>, notice: Notice) -> Self {
        let lines = count_lines(&notice.text, Self::WIDTH - 84.0, 4);
        Self { owner, notice, lines }
    }

    pub fn height(&self) -> f32 {
        60.0 + self.lines as f32 * LINE + if self.lines > 0 { 6.0 } else { 0.0 }
    }
}

fn count_lines(text: &str, width: f32, most: usize) -> usize {
    let Ok(typesetter) = Text::get() else { return 1 };
    let lines = text.trim().lines().map(|line| {
        // Words do not fill a line to its end.
        let length = typesetter.width(line, theme::CAPTION, 1.0) * 1.06;
        (length / width).ceil().max(1.0) as usize
    });
    lines.sum::<usize>().min(most)
}

/// The picture of the sender, or a bell.
fn draw_icon<Id: Clone + PartialEq + std::hash::Hash>(
    p: &mut Painter<'_, Id>,
    area: Rect,
    icon: Option<&Icon>,
) {
    match icon {
        Some(icon) => p.icon(area, icon, 1.0),
        None => p.glyph(area, '\u{EA8F}', area.w * 0.7, theme::accent()),
    }
}

impl View for Toast {
    type Id = ToastId;

    fn draw(&self, p: &mut Painter<'_, ToastId>) {
        p.background();
        let area = p.area();
        p.zone(area, ToastId::Body);
        let notice = &self.notice;
        draw_icon(p, rect(18.0, 18.0, 32.0, 32.0), notice.icon.as_ref());
        let text = area.skip_left(64.0).skip_right(20.0);
        let app = Rect { y: 12.0, h: 18.0, ..text.skip_right(24.0) };
        p.label(app, &notice.app, theme::SMALL, theme::faint(), Align::Left);
        let title = Rect { y: 29.0, h: 22.0, ..text };
        p.label(title, &notice.title, theme::STRONG, theme::text(), Align::Left);
        let body = Rect { y: 51.0, h: self.lines as f32 * LINE, ..text };
        let lines = self.lines.max(2);
        p.paragraph(body, notice.text.trim(), theme::CAPTION, theme::muted(), Align::Left, lines);
        let close = rect(area.right() - 38.0, 8.0, 28.0, 28.0);
        p.button(close, 14.0, ToastId::Close);
        p.glyph(close, '\u{E8BB}', 9.0, theme::muted());
    }

    fn input(&self, _: HWND, input: Input<ToastId>) {
        match input {
            Input::Click { id: ToastId::Body, button: Button::Left, .. } => {
                self.owner.act(Act::OpenNotice(self.notice.id));
            }
            Input::Click { .. } => self.owner.act(Act::HideNotice(self.notice.id)),
            _ => {}
        }
    }
}

// The list.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListId {
    Quiet,
    Clear,
    Open(u64),
    Remove(u64),
    Bar,
    Settings,
}

pub struct List {
    owner: Rc<dyn Owner>,
    notices: Rc<Notices>,
    quiet: Cell<bool>,
    offset: Cell<f32>,
}

const ROW: f32 = 82.0;
const TOP: f32 = 58.0;
const BOTTOM: f32 = 50.0;

impl List {
    pub const WIDTH: f32 = 380.0;

    pub fn new(owner: Rc<dyn Owner>, notices: Rc<Notices>, quiet: bool) -> Self {
        Self { owner, notices, quiet: Cell::new(quiet), offset: Cell::new(0.0) }
    }

    pub fn height(&self) -> f32 {
        let count = self.notices.list.borrow().len() as f32;
        TOP + (count * ROW).clamp(110.0, 6.0 * ROW) + BOTTOM
    }

    fn content(&self) -> f32 {
        self.notices.list.borrow().len() as f32 * ROW
    }
}

impl View for List {
    type Id = ListId;

    fn draw(&self, p: &mut Painter<'_, ListId>) {
        p.background();
        let area = p.area();
        let title = rect(20.0, 14.0, 200.0, 30.0);
        p.label(title, "Notifications", theme::SUBTITLE, theme::text(), Align::Left);
        let list = self.notices.list.borrow();
        if !list.is_empty() {
            let clear = rect(area.right() - 96.0, 14.0, 80.0, 30.0);
            let color = p.plain(clear, ListId::Clear, theme::muted());
            p.label(clear, "Clear all", theme::CAPTION, color, Align::Center);
        }
        let view = rect(0.0, TOP, area.w, area.h - TOP - BOTTOM);
        if list.is_empty() {
            p.glyph(rect(view.x, view.y + 14.0, view.w, 40.0), '\u{EA8F}', 26.0, theme::faint());
            let text = rect(view.x, view.y + 58.0, view.w, 24.0);
            p.label(text, "Nothing new", theme::BODY, theme::muted(), Align::Center);
        }
        let most = (list.len() as f32 * ROW - view.h).max(0.0);
        let offset = p.spring("offset", self.offset.get().clamp(0.0, most), Feel::SMOOTH);
        p.clipped(view, |p| {
            for (index, notice) in list.iter().enumerate() {
                let y = view.y + index as f32 * ROW - offset;
                if y > view.bottom() || y + ROW < view.y {
                    continue;
                }
                let card = rect(12.0, y, area.w - 24.0, ROW - 6.0);
                p.card(card, 16.0);
                let touch = p.button(card, 16.0, ListId::Open(notice.id));
                draw_icon(p, rect(card.x + 14.0, card.y + 14.0, 24.0, 24.0), notice.icon.as_ref());
                let text = card.skip_left(50.0).skip_right(14.0);
                let line = |y: f32, h: f32| Rect { y: card.y + y, h, ..text };
                let app = format!("{}  ·  {}", notice.app, notice.time);
                p.label(line(6.0, 17.0), &app, theme::SMALL, theme::faint(), Align::Left);
                let title = line(22.0, 19.0);
                p.label(title, &notice.title, theme::STRONG, theme::text(), Align::Left);
                let text = notice.text.trim();
                let place = line(40.0, 34.0);
                p.paragraph(place, text, theme::CAPTION, theme::muted(), Align::Left, 2);
                let close = rect(card.right() - 32.0, card.y + 4.0, 26.0, 26.0);
                let on_close = p.button(close, 13.0, ListId::Remove(notice.id));
                if touch.hovered || on_close.hovered {
                    p.glyph(close, '\u{E8BB}', 8.0, theme::muted());
                }
            }
            p.scroll_bar(view, offset, list.len() as f32 * ROW, ListId::Bar);
        });
        p.divider(0.0, area.h - BOTTOM + 2.0, area.w);
        let row = rect(8.0, area.h - 42.0, area.w - 16.0, 36.0);
        let quiet = rect(row.x, row.y, 190.0, row.h);
        p.button(quiet, 14.0, ListId::Quiet);
        let on = self.quiet.get();
        let color = if on { theme::accent() } else { theme::muted() };
        p.glyph(rect(quiet.x + 10.0, quiet.y, 20.0, quiet.h), '\u{E708}', 14.0, color);
        let text = if on { "Do not disturb is on" } else { "Do not disturb" };
        p.label(quiet.skip_left(38.0), text, theme::CAPTION, color, Align::Left);
        let settings = rect(row.right() - 40.0, row.y, 40.0, row.h);
        p.button(settings, 14.0, ListId::Settings);
        p.glyph(settings, '\u{E713}', 14.0, theme::muted());
    }

    fn input(&self, hwnd: HWND, input: Input<ListId>) {
        match input {
            Input::Click { id, .. } => match id {
                ListId::Quiet => {
                    self.quiet.set(!self.quiet.get());
                    self.owner.act(Act::Quiet(self.quiet.get()));
                }
                ListId::Clear => {
                    self.notices.clear();
                    self.owner.dismiss();
                }
                ListId::Open(id) => self.owner.act(Act::OpenNotice(id)),
                ListId::Remove(id) => self.notices.remove(id),
                ListId::Settings => {
                    self.owner.launch("ms-settings:notifications");
                    self.owner.dismiss();
                }
                ListId::Bar => {}
            },
            Input::Wheel { notches, sideways: false, .. } => {
                let most = (self.content() - (self.height() - TOP - BOTTOM)).max(0.0);
                self.offset.set((self.offset.get() - notches * ROW).clamp(0.0, most));
            }
            _ => return,
        }
        request_repaint(hwnd);
    }

    fn outside(&self, _: HWND) {
        self.owner.dismiss();
    }

    fn message(&self, _: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        dismissal(&*self.owner, msg, w)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn sample(title: &str, text: &str) -> Notice {
        Notice {
            id: 0,
            sender: "test".into(),
            app: "Messages".into(),
            icon: None,
            title: title.into(),
            text: text.into(),
            time: "9:41 PM".into(),
            open: Open::Nothing,
            ring: Ring::default(),
        }
    }

    #[test]
    fn the_list_is_limited_and_newest_first() {
        let notices = Notices::default();
        for index in 0..60 {
            notices.add(sample(&index.to_string(), ""));
        }
        assert_eq!(notices.list.borrow().len(), MOST);
        assert_eq!(notices.unseen(), MOST);
        let first = notices.list.borrow()[0].clone();
        assert_eq!((first.title.as_str(), first.id), ("59", 60));
        notices.remove(60);
        assert!(notices.get(60).is_none() && notices.get(59).is_some());
        notices.see();
        assert_eq!(notices.unseen(), 0);
    }

    #[test]
    fn long_texts_get_more_lines() {
        assert_eq!(count_lines("short", 280.0, 4), 1);
        assert_eq!(count_lines("", 280.0, 4), 0);
        assert_eq!(count_lines(&"many words ".repeat(60), 280.0, 4), 4);
    }
}
