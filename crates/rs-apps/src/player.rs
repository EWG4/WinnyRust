//! Plays music and films from the user's folders, or whatever is opened with it.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    time::Instant,
};

use rs_ui::{
    field::{Field, Reaction, ctrl_down},
    frame,
    geometry::{Color, Rect, rect},
    image::{self, Icon, Image},
    menu::{self, Item},
    monitor::{Screen, cursor},
    motion::Feel,
    painter::Align,
    shell, theme,
    view::{Button, Input, content_rect, margin_of},
};
use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, RECT, WPARAM},
    System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    },
    UI::{
        Input::KeyboardAndMouse::{
            VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_F, VK_F11, VK_LEFT, VK_M, VK_O, VK_RETURN,
            VK_RIGHT, VK_SPACE, VK_UP,
        },
        Shell::{FOLDERID_Music, FOLDERID_Videos},
        WindowsAndMessaging::{SWP_NOZORDER, SetWindowPos, WM_APP},
    },
};

use crate::{
    app::{
        self, App, Id, Mailbox, P, Post, Scroll, Ui, button, empty, main_button, side_row,
        time_text,
    },
    files::{self, FILMS, SONGS, Tags},
    media::{Engine, Event, fit},
    taskbar::{self, Buttons, Press},
};

const WM_APP_MEDIA: u32 = WM_APP + 4;
const FRAME_TIMER: usize = 1;
const PROGRESS_TIMER: usize = 2;
const BAR: f32 = 88.0;
/// The controls over a film go away when the pointer rests.
const REST: f32 = 2.6;
const MOST: usize = 5000;

const PAGES: [(&str, char); 3] =
    [("Music", '\u{E8D6}'), ("Videos", '\u{E714}'), ("Queue", '\u{E90B}')];
const MUSIC: usize = 0;
const VIDEOS: usize = 1;
const QUEUE: usize = 2;

const SPEEDS: [f64; 8] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

#[derive(Debug, Clone, PartialEq)]
struct Track {
    path: PathBuf,
    tags: Tags,
}

impl Track {
    fn is_film(&self) -> bool {
        files::has_kind(&self.path, &FILMS)
    }

    fn below(&self) -> String {
        let Tags { artist, album, .. } = &self.tags;
        match (artist.is_empty(), album.is_empty()) {
            (false, false) => format!("{artist} · {album}"),
            (false, true) => artist.clone(),
            (true, false) => album.clone(),
            _ => self
                .path
                .parent()
                .and_then(Path::file_name)
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        }
    }
}

enum News {
    /// Songs or films of the library, bit by bit.
    Found(bool, Vec<Track>),
    Searched,
    Cover(PathBuf, Option<Image>),
    /// Opened files, once they are known.
    Opened(Vec<Track>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
enum Repeat {
    #[default]
    Off,
    All,
    One,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    volume: f64,
    shuffle: bool,
    repeat: Repeat,
    folders: Vec<PathBuf>,
}

impl Default for Saved {
    fn default() -> Self {
        Self { volume: 0.7, shuffle: false, repeat: Repeat::Off, folders: Vec::new() }
    }
}

pub struct Player {
    engine: OnceCell<Engine>,
    page: Cell<usize>,
    songs: RefCell<Vec<Track>>,
    films: RefCell<Vec<Track>>,
    searching: Cell<bool>,
    queue: RefCell<Vec<Track>>,
    /// Position in the queue.
    now: Cell<Option<usize>>,
    /// The order in which the queue is played when it is mixed.
    order: RefCell<Vec<usize>>,
    volume: Cell<f64>,
    muted: Cell<bool>,
    shuffle: Cell<bool>,
    repeat: Cell<Repeat>,
    speed: Cell<f64>,
    folders: RefCell<Vec<PathBuf>>,
    covers: RefCell<HashMap<PathBuf, Option<Icon>>>,
    picture: RefCell<Option<Image>>,
    /// The film fills the window.
    watching: Cell<bool>,
    /// The window before it filled the screen.
    before: Cell<Option<RECT>>,
    moved: Cell<Instant>,
    /// Where the pointer drags the time to.
    dragged: Cell<Option<f64>>,
    failed: Cell<bool>,
    search: Field,
    list: Scroll,
    seek_bar: Cell<Rect>,
    volume_bar: Cell<Rect>,
    buttons: Buttons,
    created: u32,
    mail: Mailbox<News>,
}

impl Player {
    pub fn new() -> Self {
        let saved: Saved = app::load("player");
        Self {
            engine: OnceCell::new(),
            page: Cell::default(),
            songs: RefCell::default(),
            films: RefCell::default(),
            searching: Cell::default(),
            queue: RefCell::default(),
            now: Cell::default(),
            order: RefCell::default(),
            volume: Cell::new(saved.volume.clamp(0.0, 1.0)),
            muted: Cell::default(),
            shuffle: Cell::new(saved.shuffle),
            repeat: Cell::new(saved.repeat),
            speed: Cell::new(1.0),
            folders: RefCell::new(saved.folders),
            covers: RefCell::default(),
            picture: RefCell::default(),
            watching: Cell::default(),
            before: Cell::default(),
            moved: Cell::new(Instant::now()),
            dragged: Cell::default(),
            failed: Cell::default(),
            search: Field::default(),
            list: Scroll::default(),
            seek_bar: Cell::default(),
            volume_bar: Cell::default(),
            buttons: Buttons::default(),
            created: taskbar::created(),
            mail: Mailbox::default(),
        }
    }

    fn track(&self) -> Option<Track> {
        self.queue.borrow().get(self.now.get()?).cloned()
    }

    fn is_playing(&self) -> bool {
        self.engine.get().is_some_and(Engine::is_playing)
    }

    fn find_library(&self, ui: Ui) {
        self.searching.set(true);
        self.songs.borrow_mut().clear();
        self.films.borrow_mut().clear();
        let more = self.folders.borrow().clone();
        self.mail.work(ui, move |post| {
            for (is_film, id, kinds) in
                [(false, FOLDERID_Music, &SONGS[..]), (true, FOLDERID_Videos, &FILMS[..])]
            {
                let folders = files::known_folder(&id).into_iter().chain(more.iter().cloned());
                for folder in folders {
                    let files = files::walk(&folder, kinds, MOST);
                    for part in files.chunks(40) {
                        let tracks = part.iter().map(|path| look(path)).collect();
                        if !post.send(News::Found(is_film, tracks)) {
                            return;
                        }
                    }
                }
            }
            post.send(News::Searched);
        });
    }

    /// Plays these files, starting with one of them.
    fn play_all(&self, ui: Ui, tracks: Vec<Track>, first: usize) {
        self.queue.replace(tracks);
        self.now.set(Some(first));
        self.mix();
        self.start(ui);
    }

    fn mix(&self) {
        let count = self.queue.borrow().len();
        let mut order: Vec<usize> = (0..count).collect();
        if self.shuffle.get() {
            // Any order will do; the clock is random enough for that.
            let mut seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(7, |time| time.as_nanos() as u64 | 1);
            for index in (1..count).rev() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                order.swap(index, (seed % (index as u64 + 1)) as usize);
            }
            // What plays now comes first.
            if let Some(at) = self.now.get().and_then(|now| order.iter().position(|n| *n == now)) {
                order.swap(0, at);
            }
        }
        self.order.replace(order);
    }

    fn start(&self, ui: Ui) {
        let Some(track) = self.track() else { return };
        let Some(engine) = self.engine.get() else { return };
        self.failed.set(false);
        self.picture.replace(None);
        self.dragged.set(None);
        if let Err(error) = engine.open(&track.path.display().to_string()) {
            tracing::warn!(%error, "cannot open the file");
            self.failed.set(true);
        }
        engine.set_volume(if self.muted.get() { 0.0 } else { self.volume.get() });
        engine.set_speed(self.speed.get());
        engine.play();
        self.watching.set(track.is_film());
        self.want_cover(ui, &track.path);
        ui.set_title(&format!("{} - Media Player", track.tags.title));
        self.tell(ui);
    }

    /// The place in the queue after or before this one. `asked` is false at the end of a track.
    fn step(&self, forward: bool, asked: bool) -> Option<usize> {
        let order = self.order.borrow();
        let now = self.now.get()?;
        if !asked && self.repeat.get() == Repeat::One {
            return Some(now);
        }
        let at = order.iter().position(|index| *index == now)?;
        let next = if forward { at + 1 } else { at.checked_sub(1).unwrap_or(order.len()) };
        let around = self.repeat.get() == Repeat::All || asked;
        match order.get(next) {
            Some(index) => Some(*index),
            None if around && forward => order.first().copied(),
            None if around => order.last().copied(),
            None => None,
        }
    }

    fn go(&self, ui: Ui, forward: bool, asked: bool) {
        // Going back within the first seconds means the track before, later the beginning.
        if !forward && let Some(engine) = self.engine.get().filter(|engine| engine.time() > 4.0) {
            return engine.seek(0.0);
        }
        if let Some(next) = self.step(forward, asked) {
            self.now.set(Some(next));
            self.start(ui);
        } else {
            self.plan(ui);
        }
    }

    fn toggle(&self, ui: Ui) {
        let Some(engine) = self.engine.get() else { return };
        if self.now.get().is_none() {
            let songs = self.songs.borrow().clone();
            if !songs.is_empty() {
                self.play_all(ui, songs, 0);
            }
        } else if engine.is_playing() {
            engine.pause();
        } else {
            engine.play();
        }
        self.plan(ui);
    }

    /// Frames for films, a slow clock for songs, nothing when it rests.
    fn plan(&self, ui: Ui) {
        let playing = self.is_playing();
        let film = self.engine.get().is_some_and(|engine| engine.film().is_some());
        if playing && !ui.is_minimized() {
            ui.timer(FRAME_TIMER, if film { 10 } else { 250 });
        } else {
            ui.stop_timer(FRAME_TIMER);
        }
        if playing {
            ui.timer(PROGRESS_TIMER, 1000);
        } else {
            ui.stop_timer(PROGRESS_TIMER);
        }
        // Nobody wants the screen to go dark during a film.
        let state = match (playing, film) {
            (true, true) => ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED,
            (true, false) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
            _ => ES_CONTINUOUS,
        };
        // SAFETY: only passes flags.
        unsafe { SetThreadExecutionState(state) };
    }

    fn tell(&self, ui: Ui) {
        let track = self.track();
        let tags = track.map(|track| track.tags).unwrap_or_default();
        self.buttons.show(ui.hwnd, self.is_playing(), &tags.title, &tags.artist);
        self.show_progress(ui);
    }

    fn show_progress(&self, ui: Ui) {
        let share = self.engine.get().and_then(|engine| {
            let length = engine.length();
            (self.now.get().is_some() && length > 0.0).then(|| engine.time() / length)
        });
        self.buttons.progress(ui.hwnd, share, self.is_playing());
    }

    fn want_cover(&self, ui: Ui, path: &Path) {
        if self.covers.borrow().contains_key(path) {
            return;
        }
        self.covers.borrow_mut().insert(path.to_owned(), None);
        let path = path.to_owned();
        self.mail.work(ui, move |post| send_cover(post, path));
    }

    fn set_volume(&self, volume: f64) {
        self.volume.set(volume.clamp(0.0, 1.0));
        self.muted.set(false);
        if let Some(engine) = self.engine.get() {
            engine.set_volume(self.volume.get());
        }
    }

    fn toggle_mute(&self) {
        self.muted.set(!self.muted.get());
        if let Some(engine) = self.engine.get() {
            engine.set_volume(if self.muted.get() { 0.0 } else { self.volume.get() });
        }
    }

    fn drag_time(&self, x: f32) {
        let bar = self.seek_bar.get();
        let length = self.engine.get().map_or(0.0, Engine::length);
        let share = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
        self.dragged.set(Some(f64::from(share) * length));
    }

    /// The whole screen, and back.
    fn toggle_fullscreen(&self, ui: Ui) {
        let margin = margin_of(ui.hwnd);
        let content = match self.before.take() {
            Some(before) => before,
            None => {
                if frame::is_maximized(ui.hwnd) {
                    frame::press(ui.hwnd, frame::Control::Maximize);
                }
                let content = content_rect(ui.hwnd);
                self.before.set(Some(content));
                Screen::at(windows::Win32::Foundation::POINT {
                    x: (content.left + content.right) / 2,
                    y: (content.top + content.bottom) / 2,
                })
                .rect
            }
        };
        let RECT { left, top, right, bottom } = content;
        // SAFETY: our own live window.
        let _ = unsafe {
            SetWindowPos(
                ui.hwnd,
                None,
                left - margin,
                top - margin,
                right - left + 2 * margin,
                bottom - top + 2 * margin,
                SWP_NOZORDER,
            )
        };
        self.moved.set(Instant::now());
    }

    fn shown(&self) -> Vec<Track> {
        let wanted = self.search.text().trim().to_lowercase();
        let all = match self.page.get() {
            MUSIC => self.songs.borrow(),
            VIDEOS => self.films.borrow(),
            _ => self.queue.borrow(),
        };
        let has = |text: &str| text.to_lowercase().contains(&wanted);
        all.iter()
            .filter(|track| {
                let Tags { title, artist, album, .. } = &track.tags;
                wanted.is_empty() || has(title) || has(artist) || has(album)
            })
            .cloned()
            .collect()
    }

    fn draw_list(&self, p: &mut P<'_>, area: Rect) {
        let page = self.page.get();
        let head = rect(area.x, area.y, area.w, 36.0);
        p.label(head, PAGES[page].0, theme::SUBTITLE, theme::text(), Align::Left);
        let open = rect(area.right() - 118.0, area.y, 118.0, 34.0);
        button(p, open, Some('\u{E8E5}'), "Open files", Id::Act("open"));
        let folder = rect(open.x - 126.0, area.y, 118.0, 34.0);
        button(p, folder, Some('\u{E8F4}'), "Add folder", Id::Act("add folder"));
        let place = rect(area.x, area.y + 44.0, area.w, 34.0);
        app::field(p, place, &self.search, "Search", !self.search.is_empty(), Id::Act("search"));
        let list = rect(area.x, area.y + 88.0, area.w, area.h - 88.0);
        let tracks = self.shown();
        if tracks.is_empty() {
            let (title, text) = match () {
                () if self.searching.get() => ("Searching…", "Looking through your folders."),
                () if page == QUEUE => ("Nothing is playing", "Choose a song or a film."),
                () if page == VIDEOS => ("No videos", "Films in your Videos folder appear here."),
                () => ("No music", "Songs in your Music folder appear here."),
            };
            return empty(p, list, PAGES[page].1, title, text);
        }
        let playing = self.track().map(|track| track.path);
        if page == VIDEOS {
            return self.draw_grid(p, list, &tracks);
        }
        let row = 54.0;
        self.list.draw(p, list, tracks.len() as f32 * row, "list", |p, top| {
            for (index, track) in tracks.iter().enumerate() {
                let line = rect(list.x, top + index as f32 * row, list.w - 12.0, row - 4.0);
                if line.bottom() < list.y || line.y > list.bottom() {
                    continue;
                }
                let current = playing.as_ref() == Some(&track.path);
                if current {
                    p.glass(line, 12.0, 0.8);
                }
                p.button(line, 12.0, Id::Item("track", index));
                let sign = rect(line.x + 10.0, line.y, 30.0, line.h);
                let glyph = match (current, track.is_film()) {
                    (true, _) => '\u{E995}',
                    (_, true) => '\u{E714}',
                    _ => '\u{EC4F}',
                };
                p.glyph(sign, glyph, 16.0, if current { theme::accent() } else { theme::muted() });
                let text = line.skip_left(52.0).skip_right(66.0);
                let first = Rect { h: 24.0, y: line.y + 4.0, ..text };
                let color = if current { theme::accent() } else { theme::text() };
                p.label(first, &track.tags.title, theme::BODY, color, Align::Left);
                let second = Rect { h: 18.0, y: line.y + 27.0, ..text };
                p.label(second, &track.below(), theme::CAPTION, theme::muted(), Align::Left);
                if track.tags.length > 0.0 {
                    let time = time_text(track.tags.length.round() as u64);
                    p.label(
                        line.skip_right(14.0),
                        &time,
                        theme::CAPTION,
                        theme::muted(),
                        Align::Right,
                    );
                }
            }
        });
    }

    fn draw_grid(&self, p: &mut P<'_>, list: Rect, tracks: &[Track]) {
        let columns = (list.w / 210.0).floor().max(1.0);
        let (w, h) = ((list.w - 12.0) / columns, (list.w - 12.0) / columns * 0.5625 + 46.0);
        let rows = tracks.len().div_ceil(columns as usize);
        self.list.draw(p, list, rows as f32 * h, "list", |p, top| {
            for (index, track) in tracks.iter().enumerate() {
                let (column, line) = (index % columns as usize, index / columns as usize);
                let card =
                    rect(list.x + column as f32 * w, top + line as f32 * h, w, h).inset(5.0, 5.0);
                if card.bottom() < list.y || card.y > list.bottom() {
                    continue;
                }
                p.button(card, 14.0, Id::Item("track", index));
                let picture = rect(card.x + 6.0, card.y + 6.0, card.w - 12.0, card.h - 42.0);
                p.well(picture, 10.0, 0.35);
                match self.covers.borrow().get(&track.path) {
                    Some(Some(cover)) => draw_cover(p, picture, cover),
                    _ => p.glyph(picture, '\u{E714}', 26.0, theme::faint()),
                }
                let text = rect(card.x + 8.0, card.bottom() - 32.0, card.w - 16.0, 28.0);
                p.label(text, &track.tags.title, theme::CAPTION_STRONG, theme::text(), Align::Left);
            }
        });
    }

    /// Asks for the covers of the films that can be seen.
    fn want_covers(&self, ui: Ui) {
        if self.page.get() != VIDEOS {
            return;
        }
        let missing: Vec<PathBuf> = {
            let covers = self.covers.borrow();
            let films = self.films.borrow();
            films
                .iter()
                .map(|film| &film.path)
                .filter(|path| !covers.contains_key(*path))
                .take(300)
                .cloned()
                .collect()
        };
        if missing.is_empty() {
            return;
        }
        let mut covers = self.covers.borrow_mut();
        missing.iter().for_each(|path| _ = covers.insert(path.clone(), None));
        self.mail.work(ui, move |post| missing.into_iter().for_each(|path| send_cover(post, path)));
    }

    fn draw_controls(&self, p: &mut P<'_>, bar: Rect) {
        let track = self.track();
        let engine = self.engine.get();
        let length = engine.map_or(0.0, Engine::length);
        let time = self.dragged.get().unwrap_or_else(|| engine.map_or(0.0, Engine::time));
        let line = rect(bar.x + 60.0, bar.y + 8.0, bar.w - 120.0, 16.0);
        self.seek_bar.set(line);
        let share = if length > 0.0 { (time / length).clamp(0.0, 1.0) as f32 } else { 0.0 };
        slider(p, line, share, Id::Act("seek"));
        let caption = theme::CAPTION;
        let left = rect(bar.x, line.y, 50.0, line.h);
        p.label(left, &time_text(time as u64), caption, theme::muted(), Align::Right);
        let right = rect(line.right() + 10.0, line.y, 50.0, line.h);
        p.label(right, &time_text(length.round() as u64), caption, theme::muted(), Align::Left);

        let y = bar.y + 30.0;
        let middle = bar.center().0;
        let playing = self.is_playing();
        let glyph = if playing { '\u{E769}' } else { '\u{E768}' };
        main_button(p, rect(middle - 24.0, y, 48.0, 44.0), Some(glyph), "", Id::Act("play"));
        for (x, glyph, id, on) in [
            (-122.0, '\u{E8B1}', "shuffle", self.shuffle.get()),
            (-74.0, '\u{E892}', "previous", false),
            (34.0, '\u{E893}', "next", false),
            (
                82.0,
                if self.repeat.get() == Repeat::One { '\u{E8ED}' } else { '\u{E8EE}' },
                "repeat",
                self.repeat.get() != Repeat::Off,
            ),
        ] {
            let place = rect(middle + x, y + 4.0, 40.0, 36.0);
            p.button(place, 14.0, Id::Act(id));
            let color = if on { theme::accent() } else { theme::text() };
            p.glyph(place, glyph, 16.0, color);
        }
        let info = rect(bar.x + 8.0, y, (middle - 136.0 - bar.x).max(0.0), 44.0);
        if let Some(track) = &track {
            let cover = rect(info.x, info.y, 44.0, 44.0);
            p.well(cover, 10.0, 0.3);
            match self.covers.borrow().get(&track.path) {
                Some(Some(icon)) => draw_cover(p, cover, icon),
                _ => p.glyph(cover, '\u{EC4F}', 18.0, theme::faint()),
            }
            let text = info.skip_left(54.0);
            let title = Rect { h: 22.0, ..text };
            p.label(title, &track.tags.title, theme::STRONG, theme::text(), Align::Left);
            let second =
                if self.failed.get() { "This file cannot be played".into() } else { track.below() };
            let color = if self.failed.get() { theme::attention() } else { theme::muted() };
            p.label(title.offset(0.0, 21.0), &second, caption, color, Align::Left);
        }
        let right = bar.right() - 8.0;
        let full = rect(right - 36.0, y + 4.0, 36.0, 36.0);
        p.button(full, 14.0, Id::Act("full"));
        let glyph = if self.before.get().is_some() { '\u{E73F}' } else { '\u{E740}' };
        p.glyph(full, glyph, 15.0, theme::text());
        if bar.w < 560.0 {
            return;
        }
        let volume = rect(full.x - 98.0, y + 14.0, 88.0, 16.0);
        self.volume_bar.set(volume);
        let level = if self.muted.get() { 0.0 } else { self.volume.get() };
        slider(p, volume, level as f32, Id::Act("volume"));
        let speaker = rect(volume.x - 42.0, y + 4.0, 36.0, 36.0);
        p.button(speaker, 14.0, Id::Act("mute"));
        let glyph = match level {
            0.0 => '\u{E74F}',
            level if level < 0.34 => '\u{E993}',
            level if level < 0.67 => '\u{E994}',
            _ => '\u{E995}',
        };
        p.glyph(speaker, glyph, 16.0, theme::text());
        if bar.w > 700.0 {
            let speed = rect(speaker.x - 50.0, y + 4.0, 46.0, 36.0);
            p.button(speed, 14.0, Id::Act("speed"));
            let text = format!("{}×", self.speed.get());
            p.label(speed, &text, theme::CAPTION_STRONG, theme::muted(), Align::Center);
        }
    }

    fn draw_film(&self, p: &mut P<'_>, area: Rect) {
        p.fill(area, if self.before.get().is_some() { 0.0 } else { 18.0 }, Color::rgb(0));
        p.zone(area, Id::Act("film"));
        let Some(engine) = self.engine.get() else { return };
        if let Some(size) = engine.film() {
            let (width, height) = fit(size, area.w * p.scale(), area.h * p.scale());
            let known = self
                .picture
                .borrow()
                .as_ref()
                .map(|image| (image.width as u32, image.height as u32));
            // After resizing, the same frame is needed once more.
            let again = known != Some((width, height));
            if let Some(image) = engine.frame(width, height, again) {
                self.picture.replace(Some(image));
            }
        }
        match &*self.picture.borrow() {
            Some(image) => p.picture(area, image, 1.0),
            None if self.failed.get() => {
                let text = "The format is unknown, or Windows has no decoder for it.";
                empty(p, area, '\u{E783}', "This file cannot be played", text);
            }
            None => {}
        }
        let away = self.is_playing()
            && self.moved.get().elapsed().as_secs_f32() > REST
            && self.dragged.get().is_none();
        let shown =
            p.spring("controls", if away { 0.0 } else { 1.0 }, Feel::SMOOTH).clamp(0.0, 1.0);
        if shown < 0.03 {
            return;
        }
        p.faded(shown, |p| {
            let bar = rect(area.x + 16.0, area.bottom() - BAR - 14.0, area.w - 32.0, BAR);
            p.fill(bar, 20.0, theme::sheet().alpha(0.82));
            p.glass(bar, 20.0, 0.5);
            p.zone(bar, Id::Blank);
            self.draw_controls(p, bar.inset(8.0, 0.0));
            let back = rect(area.x + 16.0, area.y + 14.0, 40.0, 38.0);
            p.fill(back, 19.0, theme::sheet().alpha(0.82));
            p.button(back, 19.0, Id::Act("back"));
            p.glyph(back, '\u{E72B}', 15.0, theme::text());
        });
    }

    fn click(&self, ui: Ui, id: Id) {
        match id {
            Id::Item("page", index) => {
                self.page.set(index);
                self.list.to(0.0);
                self.want_covers(ui);
            }
            Id::Item("track", index) => {
                let tracks = self.shown();
                if index < tracks.len() {
                    self.play_all(ui, tracks, index);
                }
            }
            Id::Act("open") => {
                let patterns = |kinds: &[&str]| {
                    kinds.iter().map(|kind| format!("*.{kind}")).collect::<Vec<_>>().join(";")
                };
                let all = format!("{};{}", patterns(&SONGS), patterns(&FILMS));
                let files = files::ask_open(ui.hwnd, "Music and films", &all, false);
                if !files.is_empty() {
                    self.arguments(ui, files);
                }
            }
            Id::Act("add folder") => {
                let folders = files::ask_open(ui.hwnd, "", "", true);
                if !folders.is_empty() {
                    self.folders.borrow_mut().extend(folders.into_iter().map(PathBuf::from));
                    self.find_library(ui);
                }
            }
            Id::Act("play") => self.toggle(ui),
            Id::Act("next") => self.go(ui, true, true),
            Id::Act("previous") => self.go(ui, false, true),
            Id::Act("shuffle") => {
                self.shuffle.set(!self.shuffle.get());
                self.mix();
            }
            Id::Act("repeat") => self.repeat.set(match self.repeat.get() {
                Repeat::Off => Repeat::All,
                Repeat::All => Repeat::One,
                Repeat::One => Repeat::Off,
            }),
            Id::Act("mute") => self.toggle_mute(),
            Id::Act("full") => {
                if self.track().is_some_and(|track| track.is_film()) {
                    self.watching.set(true);
                }
                self.toggle_fullscreen(ui);
            }
            Id::Act("back") => {
                if self.before.get().is_some() {
                    self.toggle_fullscreen(ui);
                }
                self.watching.set(false);
            }
            Id::Act("speed") => {
                let items = SPEEDS
                    .iter()
                    .enumerate()
                    .map(|(index, speed)| {
                        Item::new(index as u32 + 1, format!("{speed}×"))
                            .checked(*speed == self.speed.get())
                    })
                    .collect();
                if let Some(index) = menu::show(items, cursor(), true) {
                    self.speed.set(SPEEDS[index as usize - 1]);
                    if let Some(engine) = self.engine.get() {
                        engine.set_speed(self.speed.get());
                    }
                }
            }
            _ => {}
        }
        self.plan(ui);
    }

    fn track_menu(&self, ui: Ui, index: usize) {
        let Some(track) = self.shown().get(index).cloned() else { return };
        let in_queue = self.page.get() == QUEUE;
        let mut items = vec![Item::new(1, "Play").glyph('\u{E768}')];
        if in_queue {
            items.push(Item::new(4, "Remove from queue").glyph('\u{E711}'));
        } else {
            items.push(Item::new(2, "Add to queue").glyph('\u{E710}'));
        }
        items.push(Item::new(3, "Show in folder").glyph('\u{E8B7}'));
        match menu::show(items, cursor(), false) {
            Some(1) => self.click(ui, Id::Item("track", index)),
            Some(2) => {
                self.queue.borrow_mut().push(track);
                self.mix();
            }
            Some(3) => {
                if let Err(error) = shell::show_in_folder(&track.path.display().to_string()) {
                    tracing::warn!(%error, "could not show the folder");
                }
            }
            Some(4) => {
                let at = self.queue.borrow().iter().position(|known| known.path == track.path);
                if let Some(at) = at.filter(|at| self.now.get() != Some(*at)) {
                    self.queue.borrow_mut().remove(at);
                    self.now.set(self.now.get().map(|now| if now > at { now - 1 } else { now }));
                    self.mix();
                }
            }
            _ => {}
        }
    }
}

fn look(path: &Path) -> Track {
    Track { path: path.to_owned(), tags: files::tags(path) }
}

fn send_cover(post: &Post<News>, path: PathBuf) {
    let cover = image::thumbnail(&path.display().to_string(), 256).ok();
    post.send(News::Cover(path, cover));
}

/// Fills the place, and cuts what stands over.
fn draw_cover(p: &mut P<'_>, area: Rect, cover: &Icon) {
    let (w, h) = (cover.image.width as f32, cover.image.height as f32);
    let scale = (area.w / w).max(area.h / h);
    let side = w.max(h) * scale;
    p.clipped(area, |p| p.icon(area.middle(side, side), cover, 1.0));
}

/// A line with a knob that can be dragged.
pub fn slider(p: &mut P<'_>, area: Rect, share: f32, id: Id) {
    let touch = p.zone(area.inset(-6.0, -4.0), id);
    let held = p.is_held(&id);
    let grow = p.spring(("slider", id), f32::from(touch.hovered || held), Feel::SNAPPY);
    let thick = 4.0 + 2.0 * grow;
    let line = area.middle(area.w, thick);
    p.fill(line, thick / 2.0, theme::highlight().alpha(0.22));
    let share = share.clamp(0.0, 1.0);
    p.fill(Rect { w: (line.w * share).max(thick), ..line }, thick / 2.0, theme::accent());
    let knob = 8.0 + 6.0 * grow;
    let (x, y) = (line.x + line.w * share, line.center().1);
    p.fill(rect(x - knob / 2.0, y - knob / 2.0, knob, knob), knob / 2.0, theme::text());
}

impl App for Player {
    fn size(&self) -> (f32, f32) {
        (940.0, 640.0)
    }

    fn opened(&self, ui: Ui) {
        match Engine::new(ui.hwnd, WM_APP_MEDIA) {
            Ok(engine) => _ = self.engine.set(engine),
            Err(error) => tracing::error!(%error, "no Media Foundation"),
        }
        self.buttons.listen(ui.hwnd);
        self.find_library(ui);
    }

    fn takes_files(&self) -> bool {
        true
    }

    fn arguments(&self, ui: Ui, words: Vec<String>) {
        let files: Vec<PathBuf> = words.into_iter().map(PathBuf::from).collect();
        self.mail.work(ui, move |post| {
            let all: Vec<&str> = SONGS.iter().chain(&FILMS).copied().collect();
            let found = files.iter().flat_map(|file| {
                if file.is_dir() { files::walk(file, &all, MOST) } else { vec![file.clone()] }
            });
            let tracks: Vec<Track> = found.map(|path| look(&path)).collect();
            if !tracks.is_empty() {
                post.send(News::Opened(tracks));
            }
        });
    }

    fn is_bare(&self) -> bool {
        self.before.get().is_some()
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        if self.watching.get() {
            return self.draw_film(p, area);
        }
        let inner = area.inset(12.0, 12.0);
        let wide = inner.w > 560.0;
        let side = if wide { 150.0 } else { 46.0 };
        for (index, (name, glyph)) in PAGES.into_iter().enumerate() {
            let row = rect(inner.x, inner.y + index as f32 * 42.0, side, 38.0);
            let chosen = index == self.page.get();
            side_row(p, row, glyph, if wide { name } else { "" }, chosen, Id::Item("page", index));
        }
        let film = self.track().is_some_and(|track| track.is_film());
        if film {
            let row = rect(inner.x, inner.y + 3.0 * 42.0 + 8.0, side, 38.0);
            side_row(p, row, '\u{E7F4}', if wide { "Watch" } else { "" }, false, Id::Act("watch"));
        }
        let page = rect(inner.x + side + 14.0, inner.y, inner.w - side - 14.0, inner.h - BAR - 6.0);
        self.draw_list(p, page);
        let bar = rect(inner.x, inner.bottom() - BAR + 6.0, inner.w, BAR - 6.0);
        p.card(bar, 18.0);
        self.draw_controls(p, bar.inset(8.0, 0.0));
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        match input {
            Input::Click { id: Id::Act("watch"), .. } => self.watching.set(true),
            Input::Click { id: Id::Item("track", index), button: Button::Right, .. } => {
                self.track_menu(ui, index);
            }
            Input::Click { id: Id::Act("film"), button: Button::Left, .. } => self.toggle(ui),
            Input::Click { id, button: Button::Left, .. } => self.click(ui, id),
            Input::Press { id: Some(Id::Act("film")), count: 2, button: Button::Left, .. } => {
                self.toggle_fullscreen(ui);
            }
            Input::Press { id: Some(Id::Act("seek")), at, .. }
            | Input::Move { held: Some(Id::Act("seek")), at } => self.drag_time(at.0),
            Input::Release { held: Some(Id::Act("seek")), .. } => {
                if let (Some(engine), Some(to)) = (self.engine.get(), self.dragged.take()) {
                    engine.seek(to);
                }
            }
            Input::Press { id: Some(Id::Act("volume")), at, .. }
            | Input::Move { held: Some(Id::Act("volume")), at } => {
                let bar = self.volume_bar.get();
                self.set_volume(f64::from((at.0 - bar.x) / bar.w.max(1.0)));
            }
            Input::Move { held: Some(Id::Act("list")), at } => self.list.drag(at.1),
            Input::Move { .. } if self.watching.get() => {
                self.moved.set(Instant::now());
            }
            Input::Wheel { over, notches, .. } => {
                if self.watching.get() || matches!(over, Some(Id::Act("volume" | "mute"))) {
                    self.set_volume(self.volume.get() + f64::from(notches) * 0.05);
                    self.moved.set(Instant::now());
                } else {
                    self.list.wheel(notches);
                }
            }
            _ => return,
        }
        ui.repaint();
    }

    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        let writing = !self.search.is_empty() && !self.watching.get();
        let engine = self.engine.get();
        self.moved.set(Instant::now());
        match key {
            VK_O if ctrl_down() => self.click(ui, Id::Act("open")),
            VK_ESCAPE if self.before.get().is_some() => self.toggle_fullscreen(ui),
            VK_ESCAPE if self.watching.get() => self.watching.set(false),
            VK_ESCAPE => self.search.set(""),
            VK_F11 => self.toggle_fullscreen(ui),
            VK_F if self.watching.get() => self.toggle_fullscreen(ui),
            VK_M if self.watching.get() || ctrl_down() => self.toggle_mute(),
            VK_SPACE if !writing => self.toggle(ui),
            VK_LEFT | VK_RIGHT if ctrl_down() => self.go(ui, key == VK_RIGHT, true),
            VK_LEFT | VK_RIGHT if !writing => {
                if let Some(engine) = engine {
                    engine.seek(engine.time() + if key == VK_RIGHT { 5.0 } else { -5.0 });
                }
            }
            VK_UP | VK_DOWN => {
                self.set_volume(self.volume.get() + if key == VK_UP { 0.05 } else { -0.05 });
            }
            VK_RETURN if writing => self.click(ui, Id::Item("track", 0)),
            _ if !self.watching.get() => {
                let used = self.search.key(key) != Reaction::Ignored;
                if used {
                    self.list.to(0.0);
                }
                return used;
            }
            _ => return false,
        }
        true
    }

    fn character(&self, _: Ui, unit: u16) -> bool {
        let space = unit == 32 && self.search.is_empty();
        !self.watching.get() && !space && self.search.character(unit)
    }

    fn timer(&self, ui: Ui, id: usize) {
        if id == PROGRESS_TIMER {
            return self.show_progress(ui);
        }
        ui.repaint();
    }

    fn news(&self, ui: Ui) {
        while let Some(news) = self.mail.take() {
            match news {
                News::Found(true, tracks) => self.films.borrow_mut().extend(tracks),
                News::Found(false, tracks) => self.songs.borrow_mut().extend(tracks),
                News::Searched => {
                    self.searching.set(false);
                    self.want_covers(ui);
                }
                News::Cover(path, cover) => {
                    self.covers.borrow_mut().insert(path, cover.map(Icon::from));
                }
                News::Opened(tracks) => self.play_all(ui, tracks, 0),
            }
        }
    }

    fn minimized(&self, ui: Ui, _: bool) {
        self.plan(ui);
    }

    fn message(&self, ui: Ui, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg == self.created {
            self.buttons.add(ui.hwnd, self.is_playing());
            return Some(LRESULT(0));
        }
        if let Some(press) = taskbar::pressed(msg, w) {
            match press {
                Press::Previous => self.go(ui, false, true),
                Press::PlayPause => self.toggle(ui),
                Press::Next => self.go(ui, true, true),
                Press::Stop => {
                    if let Some(engine) = self.engine.get() {
                        engine.pause();
                        engine.seek(0.0);
                    }
                }
            }
            ui.repaint();
            return Some(LRESULT(0));
        }
        if msg != WM_APP_MEDIA {
            return None;
        }
        while let Some(event) = self.engine.get().and_then(Engine::event) {
            match event {
                Event::Ended => self.go(ui, true, false),
                Event::Failed => self.failed.set(true),
                _ => {}
            }
        }
        self.tell(ui);
        self.plan(ui);
        ui.repaint();
        Some(LRESULT(0))
    }

    fn closing(&self, ui: Ui) -> bool {
        if self.before.get().is_some() {
            self.toggle_fullscreen(ui);
        }
        if let Some(engine) = self.engine.get() {
            engine.pause();
        }
        self.plan(ui);
        app::save(
            "player",
            &Saved {
                volume: self.volume.get(),
                shuffle: self.shuffle.get(),
                repeat: self.repeat.get(),
                folders: self.folders.borrow().clone(),
            },
        );
        app::remember_place("player", ui);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled() -> Player {
        let player = Player::new();
        let track = |name: &str, artist: &str| Track {
            path: PathBuf::from(format!(r"C:\Music\{name}.mp3")),
            tags: Tags {
                title: name.into(),
                artist: artist.into(),
                album: "Album".into(),
                length: 215.0,
            },
        };
        let songs = vec![track("One", "Somebody"), track("أغنية", "كاظم"), track("Three", "")];
        player.songs.replace(songs.clone());
        player.queue.replace(songs);
        player.now.set(Some(0));
        player.mix();
        player
    }

    #[test]
    fn the_queue_goes_round_only_if_wanted() {
        let player = filled();
        assert_eq!(player.step(true, false), Some(1));
        assert_eq!(player.step(false, true), Some(2), "back from the first is the last");
        player.now.set(Some(2));
        assert_eq!(player.step(true, false), None, "the end");
        assert_eq!(player.step(true, true), Some(0), "but the button goes on");
        player.repeat.set(Repeat::All);
        assert_eq!(player.step(true, false), Some(0));
        player.repeat.set(Repeat::One);
        assert_eq!(player.step(true, false), Some(2));
        player.shuffle.set(true);
        player.mix();
        let mut order = player.order.borrow().clone();
        assert_eq!(order[0], 2, "what plays stays first");
        order.sort();
        assert_eq!(order, [0, 1, 2]);
    }

    #[test]
    fn searching() {
        let player = filled();
        player.search.set("كاظم");
        assert_eq!(player.shown().len(), 1);
        player.search.set("");
        app::picture(player, "player", (940.0, 640.0), 1.0);
    }
}
