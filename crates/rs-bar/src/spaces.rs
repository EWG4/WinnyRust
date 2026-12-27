//! Win+Y: spaces. A name for what is open now and where, to get all of it back with one click.
//!
//! Programs that are open already are only moved. The others are started, and put in their place
//! as soon as their window is there.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use rs_ui::{
    field::{Field, Reaction},
    geometry::{Rect, rect},
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Input, View, request_repaint},
};
use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
    UI::{
        Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_DOWN, VK_RETURN, VK_UP},
        WindowsAndMessaging::{
            GetWindowPlacement, GetWindowRect, IsIconic, IsZoomed, SW_SHOWMAXIMIZED,
            SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SetWindowPlacement, WINDOWPLACEMENT, WM_CHAR,
            WM_KEYDOWN, WPF_ASYNCWINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
        },
    },
};

use crate::{
    actions,
    flyouts::{Act, Owner, dismissal},
    monitors::Monitor,
};

const VERSION: u32 = 1;
/// Large programs take their time. After that, a window stays where it opens.
const PATIENCE: Duration = Duration::from_secs(40);
/// How often a window is put in its place. Many programs move their window right after they have
/// shown it, to where it was the last time.
const TURNS: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Normal,
    Maximized,
    Minimized,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// As in `AppInfo`.
    pub key: String,
    pub launch: String,
    pub name: String,
    pub title: String,
    /// Left, top, right and bottom, counted from the work area of the main screen.
    pub place: [i32; 4],
    pub state: State,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Space {
    pub id: u32,
    pub name: String,
    pub windows: Vec<Saved>,
}

impl Space {
    /// "Discord, Steam and 3 more"
    fn about(&self) -> String {
        let mut names: Vec<&str> = Vec::new();
        for window in &self.windows {
            if !names.contains(&window.name.as_str()) {
                names.push(&window.name);
            }
        }
        let more = names.len().saturating_sub(2);
        let shown = names.iter().take(2).copied().collect::<Vec<_>>().join(", ");
        if more == 0 { shown } else { format!("{shown} and {more} more") }
    }
}

/// An open window, as the bar knows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Running {
    pub hwnd: isize,
    pub key: String,
    pub launch: String,
    pub name: String,
    pub title: String,
}

#[derive(Default)]
pub struct Spaces {
    list: RefCell<Vec<Space>>,
}

fn file() -> std::io::Result<PathBuf> {
    Ok(rs_ipc::paths::data_dir()?.join("spaces.bin"))
}

impl Spaces {
    pub fn load() -> Self {
        let read = || {
            let bytes = std::fs::read(file().ok()?).ok()?;
            let (version, rest) = postcard::take_from_bytes::<u32>(&bytes).ok()?;
            (version == VERSION).then(|| postcard::from_bytes(rest).ok()).flatten()
        };
        Self { list: RefCell::new(read().unwrap_or_default()) }
    }

    fn save(&self) {
        // Tests must not change what the user has.
        if cfg!(test) {
            return;
        }
        let write = || -> std::io::Result<()> {
            let file = file()?;
            let mut bytes = postcard::to_stdvec(&VERSION).map_err(std::io::Error::other)?;
            let list = postcard::to_stdvec(&*self.list.borrow()).map_err(std::io::Error::other)?;
            bytes.extend(list);
            let temporary = file.with_extension("tmp");
            std::fs::write(&temporary, bytes)?;
            std::fs::rename(&temporary, &file)
        };
        if let Err(error) = write() {
            tracing::warn!(%error, "could not save the spaces");
        }
    }

    pub fn get(&self, id: u32) -> Option<Space> {
        self.list.borrow().iter().find(|space| space.id == id).cloned()
    }

    /// Ids and names, for a menu.
    pub fn names(&self) -> Vec<(u32, String)> {
        self.list.borrow().iter().map(|space| (space.id, space.name.clone())).collect()
    }

    /// The same name replaces the old one.
    pub fn put(&self, name: &str, windows: Vec<Saved>) {
        let name: String = name.trim().chars().take(40).collect();
        if name.is_empty() || windows.is_empty() {
            return;
        }
        {
            let mut list = self.list.borrow_mut();
            let same = |space: &&mut Space| space.name.to_lowercase() == name.to_lowercase();
            match list.iter_mut().find(same) {
                Some(space) => space.windows = windows,
                None => {
                    let id = list.iter().map(|space| space.id).max().map_or(1, |last| last + 1);
                    list.push(Space { id, name, windows });
                }
            }
        }
        self.save();
    }

    fn remove(&self, id: u32) {
        self.list.borrow_mut().retain(|space| space.id != id);
        self.save();
    }
}

/// Where the work area of the main screen begins. Windows counts the places of windows from there.
fn origin() -> (i32, i32) {
    // SAFETY: passed by value.
    let main = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
    Monitor::query(main)
        .map_or((0, 0), |main| (main.work.left - main.rect.left, main.work.top - main.rect.top))
}

/// What has to be known about a window to put it there again.
pub fn remember(open: &Running) -> Option<Saved> {
    if open.launch.is_empty() {
        return None;
    }
    let hwnd = HWND(open.hwnd as *mut _);
    let mut placement =
        WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    let mut now = RECT::default();
    // SAFETY: the structure knows its size, and both outlive the calls. Handles may be stale.
    let (state, place) = unsafe {
        GetWindowPlacement(hwnd, &mut placement).ok()?;
        let normal = placement.rcNormalPosition;
        if IsIconic(hwnd).as_bool() {
            (State::Minimized, normal)
        } else if IsZoomed(hwnd).as_bool() {
            (State::Maximized, normal)
        } else {
            // A window at the side of the screen still has its old place in there.
            GetWindowRect(hwnd, &mut now).ok()?;
            let (x, y) = origin();
            let RECT { left, top, right, bottom } = now;
            (
                State::Normal,
                RECT { left: left - x, top: top - y, right: right - x, bottom: bottom - y },
            )
        }
    };
    Some(Saved {
        key: open.key.clone(),
        launch: open.launch.clone(),
        name: open.name.clone(),
        title: open.title.clone(),
        place: [place.left, place.top, place.right, place.bottom],
        state,
    })
}

fn put(hwnd: isize, saved: &Saved) {
    let [left, top, right, bottom] = saved.place;
    let (show, restore) = match saved.state {
        State::Normal => (SW_SHOWNOACTIVATE, false),
        State::Maximized => (SW_SHOWMAXIMIZED, true),
        State::Minimized => (SW_SHOWMINNOACTIVE, false),
    };
    let mut flags = WPF_ASYNCWINDOWPLACEMENT;
    if restore {
        flags |= WPF_RESTORETOMAXIMIZED;
    }
    let placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        flags,
        showCmd: show.0 as u32,
        rcNormalPosition: RECT { left, top, right, bottom },
        ..Default::default()
    };
    let hwnd = HWND(hwnd as *mut _);
    // SAFETY: the structure outlives the call, which does not wait for the window.
    if let Err(error) = unsafe { SetWindowPlacement(hwnd, &placement) } {
        // A program with administrator rights, for example.
        tracing::info!(%error, name = saved.name, "a window stays where it is");
    }
    if saved.state != State::Minimized {
        actions::raise(hwnd);
    }
}

/// A space on its way to the screen.
pub struct Opening {
    wanted: Vec<Wanted>,
    /// Windows that were there before. They are not mistaken for new ones.
    before: Vec<isize>,
    until: Instant,
}

struct Wanted {
    saved: Saved,
    window: Option<isize>,
    turns: u8,
}

impl Opening {
    /// Finds the windows that are open already. Also returns what has to be started.
    pub fn new(space: Space, open: &[Running]) -> (Self, Vec<String>) {
        let mut wanted: Vec<Wanted> = space
            .windows
            .into_iter()
            .map(|saved| Wanted { saved, window: None, turns: 0 })
            .collect();
        let mut taken: Vec<isize> = Vec::new();
        // The same title first: with two windows of a browser, each goes to its own place.
        for exact in [true, false] {
            for want in wanted.iter_mut().filter(|want| want.window.is_none()) {
                let found = open.iter().find(|window| {
                    window.key == want.saved.key
                        && !taken.contains(&window.hwnd)
                        && (!exact || window.title == want.saved.title)
                });
                if let Some(window) = found {
                    want.window = Some(window.hwnd);
                    taken.push(window.hwnd);
                }
            }
        }
        let missing = wanted.iter().filter(|want| want.window.is_none());
        let start = missing.map(|want| want.saved.launch.clone()).collect();
        let before = open.iter().map(|window| window.hwnd).collect();
        (Self { wanted, before, until: Instant::now() + PATIENCE }, start)
    }

    /// Looks at the open windows again and puts them in their places. `false` when all is done.
    pub fn step(&mut self, open: &[Running]) -> bool {
        self.step_with(open, put)
    }

    fn step_with(&mut self, open: &[Running], mut put: impl FnMut(isize, &Saved)) -> bool {
        for index in 0..self.wanted.len() {
            let there = |hwnd: isize| open.iter().any(|window| window.hwnd == hwnd);
            let want = &self.wanted[index];
            if want.window.is_some_and(|hwnd| !there(hwnd)) {
                // That was only a splash screen or an updater. The real one is still to come.
                self.wanted[index].window = None;
                self.wanted[index].turns = 0;
            }
            if self.wanted[index].window.is_none() {
                let key = &self.wanted[index].saved.key;
                let is_new = |window: &&Running| {
                    window.key == *key
                        && !self.before.contains(&window.hwnd)
                        && self.wanted.iter().all(|other| other.window != Some(window.hwnd))
                };
                let found = open.iter().find(is_new).map(|window| window.hwnd);
                self.wanted[index].window = found;
            }
            let want = &mut self.wanted[index];
            if let Some(hwnd) = want.window
                && want.turns < TURNS
            {
                want.turns += 1;
                put(hwnd, &want.saved);
            }
        }
        let is_done = |want: &Wanted| want.window.is_some() && want.turns >= TURNS;
        !self.wanted.iter().all(is_done) && Instant::now() < self.until
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Space(u32),
    Again(u32),
    Remove(u32),
    Name,
    Save,
    Bar,
}

pub struct SpacesCard {
    owner: Rc<dyn Owner>,
    spaces: Rc<Spaces>,
    name: Field,
    /// How many windows would be saved.
    count: usize,
    offset: Cell<f32>,
    chosen: Cell<Option<usize>>,
}

const TOP: f32 = 54.0;
const ROW: f32 = 62.0;
const FOOT: f32 = 62.0;

impl SpacesCard {
    pub const WIDTH: f32 = 360.0;

    pub fn new(owner: Rc<dyn Owner>, spaces: Rc<Spaces>, count: usize) -> Self {
        Self {
            owner,
            spaces,
            name: Field::default(),
            count,
            offset: Cell::new(0.0),
            chosen: Cell::new(None),
        }
    }

    fn rows(&self) -> f32 {
        self.spaces.list.borrow().len() as f32 * ROW
    }

    /// Room for three to six.
    pub fn height(&self) -> f32 {
        TOP + self.rows().clamp(2.4 * ROW, 6.0 * ROW) + FOOT
    }

    fn scroll(&self, to: f32, view: f32) {
        self.offset.set(to.clamp(0.0, (self.rows() - view).max(0.0)));
    }

    fn save(&self, name: &str) {
        if !name.trim().is_empty() && self.count > 0 {
            self.owner.act(Act::SaveSpace(name.trim().to_owned()));
        }
    }

    fn draw_space(&self, p: &mut Painter<'_, Id>, space: &Space, card: Rect, chosen: bool) {
        p.card(card, 16.0);
        let touch = p.button(card, 16.0, Id::Space(space.id));
        if chosen {
            p.stroke(card.inset(0.5, 0.5), 16.0, theme::accent());
        }
        let icon = rect(card.x + 8.0, card.y, 38.0, card.h);
        p.glyph(icon, '\u{F246}', 17.0, theme::accent());
        let text = card.skip_left(52.0).skip_right(70.0);
        let name = Rect { y: text.y + 8.0, h: 20.0, ..text };
        p.label(name, &space.name, theme::STRONG, theme::text(), Align::Left);
        let about = Rect { y: text.y + 28.0, h: 18.0, ..text };
        p.label(about, &space.about(), theme::CAPTION, theme::muted(), Align::Left);
        let remove = rect(card.right() - 36.0, card.center().1 - 14.0, 28.0, 28.0);
        let again = remove.offset(-30.0, 0.0);
        let on_again = p.button(again, 14.0, Id::Again(space.id));
        let on_remove = p.button(remove, 14.0, Id::Remove(space.id));
        let hot = touch.hovered || on_again.hovered || on_remove.hovered;
        let light = p.spring(("hot", space.id), f32::from(hot), Feel::SNAPPY).clamp(0.0, 1.0);
        p.glyph(again, '\u{E74E}', 12.0, theme::muted().alpha(light));
        p.glyph(remove, '\u{E74D}', 12.0, theme::muted().alpha(light));
    }
}

impl View for SpacesCard {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let area = p.area();
        let title = rect(20.0, 14.0, 200.0, 28.0);
        p.label(title, "Spaces", theme::SUBTITLE, theme::text(), Align::Left);
        p.label(
            title.offset(area.w - 240.0, 0.0),
            "Win+Y",
            theme::CAPTION,
            theme::faint(),
            Align::Right,
        );

        let list = self.spaces.list.borrow();
        let view = rect(0.0, TOP, area.w, area.h - TOP - FOOT);
        if list.is_empty() {
            let text = view.inset(34.0, 10.0);
            let about = "Open your programs and put them where you like. Give that a name below, \
                         and get all of it back with one click.";
            p.paragraph(text, about, theme::BODY, theme::muted(), Align::Center, 5);
        }
        let offset = p.spring("offset", self.offset.get(), Feel::SMOOTH);
        p.clipped(view, |p| {
            for (index, space) in list.iter().enumerate() {
                let y = view.y + index as f32 * ROW - offset;
                if y + ROW < view.y || y > view.bottom() {
                    continue;
                }
                let card = rect(12.0, y, area.w - 24.0, ROW - 6.0);
                self.draw_space(p, space, card, self.chosen.get() == Some(index));
            }
            p.scroll_bar(view, offset, self.rows(), Id::Bar);
        });

        let field = rect(12.0, area.h - FOOT + 12.0, area.w - 24.0 - 84.0, 36.0);
        p.card(field, 18.0);
        p.zone(field, Id::Name);
        let hint = match self.count {
            0 => "Nothing is open".to_owned(),
            1 => "Name for the open window".to_owned(),
            count => format!("Name for the {count} open windows"),
        };
        self.name.draw(p, field.skip_left(14.0).skip_right(12.0), theme::BODY, &hint, true);
        let save = rect(field.right() + 8.0, field.y, 76.0, 36.0);
        let ready = !self.name.is_empty() && self.count > 0;
        let shown = p.spring("ready", f32::from(ready), Feel::SNAPPY).clamp(0.0, 1.0);
        p.button(save, 18.0, Id::Save);
        p.tinted_glass(save, 18.0, theme::accent().alpha(0.9), shown);
        let color = theme::blend(theme::disabled(), theme::on_accent(), shown);
        p.label(save, "Save", theme::STRONG, color, Align::Center);
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        let view = self.height() - TOP - FOOT;
        match input {
            Input::Click { id, .. } => match id {
                Id::Space(id) => self.owner.act(Act::OpenSpace(id)),
                Id::Again(id) => {
                    if let Some(space) = self.spaces.get(id) {
                        self.save(&space.name);
                    }
                }
                Id::Remove(id) => {
                    self.spaces.remove(id);
                    self.scroll(self.offset.get(), view);
                }
                Id::Save => self.save(&self.name.text()),
                Id::Name | Id::Bar => {}
            },
            Input::Wheel { notches, sideways: false, .. } => {
                self.scroll(self.offset.get() - notches * ROW, view);
            }
            _ => return,
        }
        request_repaint(hwnd);
    }

    fn outside(&self, _: HWND) {
        self.owner.dismiss();
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        let count = self.spaces.list.borrow().len();
        match msg {
            WM_KEYDOWN => match VIRTUAL_KEY(w.0 as u16) {
                VK_DOWN if count > 0 => {
                    let next = self.chosen.get().map_or(0, |at| (at + 1).min(count - 1));
                    self.chosen.set(Some(next));
                }
                VK_UP => self.chosen.set(self.chosen.get().and_then(|at| at.checked_sub(1))),
                VK_RETURN => {
                    let chosen = self.chosen.get().filter(|_| self.name.is_empty());
                    let id = chosen.and_then(|at| Some(self.spaces.list.borrow().get(at)?.id));
                    match id {
                        Some(id) => self.owner.act(Act::OpenSpace(id)),
                        None => self.save(&self.name.text()),
                    }
                }
                key if self.name.key(key) != Reaction::Ignored => {}
                _ => return dismissal(&*self.owner, msg, w),
            },
            WM_CHAR => {
                self.name.character(w.0 as u16);
            }
            _ => return dismissal(&*self.owner, msg, w),
        }
        request_repaint(hwnd);
        Some(LRESULT(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(key: &str, title: &str, left: i32) -> Saved {
        Saved {
            key: key.into(),
            launch: format!("{key}.exe"),
            name: key.to_uppercase(),
            title: title.into(),
            place: [left, 0, left + 100, 100],
            state: State::Normal,
        }
    }

    fn open(hwnd: isize, key: &str, title: &str) -> Running {
        let (key, title) = (key.to_owned(), title.to_owned());
        Running { hwnd, launch: format!("{key}.exe"), name: key.clone(), key, title }
    }

    fn step(opening: &mut Opening, windows: &[Running]) -> (Vec<(isize, i32)>, bool) {
        let mut moved = Vec::new();
        let on = opening.step_with(windows, |hwnd, saved| moved.push((hwnd, saved.place[0])));
        (moved, on)
    }

    #[test]
    fn open_windows_go_to_their_own_places() {
        let windows = vec![saved("web", "News", 10), saved("web", "Mail", 20)];
        let space = Space { id: 1, name: "Work".into(), windows };
        let now = [open(1, "web", "Mail"), open(2, "web", "Something else")];
        let (mut opening, start) = Opening::new(space, &now);
        assert!(start.is_empty());
        assert_eq!(step(&mut opening, &now), (vec![(2, 10), (1, 20)], true));
        step(&mut opening, &now);
        assert!(!step(&mut opening, &now).1, "and then they are left alone");
    }

    #[test]
    fn started_programs_are_waited_for() {
        let space = Space { id: 1, name: "Play".into(), windows: vec![saved("chat", "Chat", 30)] };
        // Another window of the same program that somebody else needs stays there.
        let (mut opening, start) = Opening::new(space, &[open(9, "other", "")]);
        assert_eq!(start, ["chat.exe"]);
        assert_eq!(step(&mut opening, &[]), (vec![], true));
        let splash = [open(5, "chat", "Updating")];
        assert_eq!(step(&mut opening, &splash).0, [(5, 30)]);
        // The splash screen is gone, and here is the real one.
        assert_eq!(step(&mut opening, &[]).0, []);
        let real = [open(6, "chat", "Chat")];
        assert_eq!(step(&mut opening, &real), (vec![(6, 30)], true));
        opening.until = Instant::now();
        assert!(!step(&mut opening, &real).1, "not forever");
    }

    #[test]
    fn names() {
        let spaces = Spaces::default();
        spaces.put(" Play ", vec![saved("a", "", 1)]);
        spaces.put("Work", vec![saved("b", "", 1)]);
        spaces.put(
            "play",
            vec!["a", "a", "b", "c", "d", "e"].into_iter().map(|key| saved(key, "", 1)).collect(),
        );
        spaces.put("  ", vec![saved("a", "", 1)]);
        spaces.put("Empty", Vec::new());
        assert_eq!(spaces.names(), [(1, "Play".to_owned()), (2, "Work".to_owned())]);
        assert_eq!(spaces.get(1).unwrap().about(), "A, B and 3 more");
        spaces.remove(1);
        assert_eq!(spaces.names().len(), 1);
    }
}
