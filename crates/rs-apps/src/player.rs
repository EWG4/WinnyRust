//! Rusty Player: music and films from the user's folders, or whatever is opened with it. What
//! plays is on the left, everything else on the right, and a film may fill the window.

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
    programs, shell, theme,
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
    app::{self, App, Id, Mailbox, P, Scroll, Ui, empty, time_text},
    files::{self, FILMS, SONGS, Tags},
    media::{Engine, Event, fit},
    taskbar::{self, Buttons, Press},
};

const WM_APP_MEDIA: u32 = WM_APP + 4;
const FRAME_TIMER: usize = 1;
const PROGRESS_TIMER: usize = 2;
/// Height of the controls below the list in a narrow window.
const BAR: f32 = 92.0;
/// Width of the part that shows what plays, and of the window that has room for it.
const SIDE: f32 = 320.0;
const WIDE: f32 = 760.0;
/// So many small pictures are kept.
const COVERS: usize = 48;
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
    /// With the frame in which they were last drawn.
    covers: RefCell<HashMap<PathBuf, (Option<Icon>, u64)>>,
    /// Those that were missing in this frame.
    wanted: RefCell<Vec<PathBuf>>,
    frame: Cell<u64>,
    ui: Cell<Option<Ui>>,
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
            wanted: RefCell::default(),
            frame: Cell::default(),
            ui: Cell::default(),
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
        self.dragged.set(None);
        if let Err(error) = engine.open(&track.path, track.is_film()) {
            tracing::warn!(%error, "cannot open the file");
            self.failed.set(true);
        }
        engine.set_volume(if self.muted.get() { 0.0 } else { self.volume.get() });
        engine.set_speed(self.speed.get());
        engine.play();
        self.watching.set(track.is_film());
        ui.set_title(&format!("{} - Rusty Player", track.tags.title));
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

    /// A slow clock while something plays, nothing when it rests.
    fn plan(&self, ui: Ui) {
        let playing = self.is_playing();
        let film = self.engine.get().is_some_and(|engine| engine.film().is_some());
        if playing && !ui.is_minimized() {
            // Films tell when there is another picture.
            ui.timer(FRAME_TIMER, 250);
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

    /// The picture of a song or film, which may come later.
    fn cover(&self, path: &Path) -> Option<Icon> {
        let mut covers = self.covers.borrow_mut();
        if let Some((cover, used)) = covers.get_mut(path) {
            *used = self.frame.get();
            return cover.clone();
        }
        covers.insert(path.to_owned(), (None, self.frame.get()));
        self.wanted.borrow_mut().push(path.to_owned());
        None
    }

    /// Asks for the covers this frame was missing, and forgets those nobody sees any more.
    fn load_covers(&self) {
        let missing = self.wanted.take();
        let Some(ui) = self.ui.get().filter(|_| !missing.is_empty()) else { return };
        let mut covers = self.covers.borrow_mut();
        if covers.len() > COVERS {
            let now = self.frame.get();
            covers.retain(|_, (_, used)| *used == now);
        }
        self.mail.work(ui, move |post| {
            for path in missing {
                let cover = image::cover(&path.display().to_string(), 320).ok();
                // Films give the picture of a whole screen now and then.
                let cover = cover.map(|cover| {
                    let (width, height) = cover.fitted(320);
                    if cover.width > width { cover.resize(width, height) } else { cover }
                });
                if !post.send(News::Cover(path, cover)) {
                    return;
                }
            }
        });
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

    /// Pages, search, and a way to more files.
    fn draw_head(&self, p: &mut P<'_>, area: Rect) {
        let mut x = area.x;
        for (index, (name, _)) in PAGES.into_iter().enumerate() {
            let width = p.text_width(name, theme::SUBTITLE) + 2.0;
            let id = Id::Item("page", index);
            let touch = p.zone(rect(x - 6.0, area.y, width + 12.0, 34.0), id);
            let chosen = f32::from(index == self.page.get());
            let light = p.spring(("page", index), chosen, Feel::SMOOTH).clamp(0.0, 1.0);
            let quiet = if touch.hovered { theme::muted() } else { theme::faint() };
            let color = theme::blend(quiet, theme::text(), light);
            p.label(rect(x, area.y, width, 34.0), name, theme::SUBTITLE, color, Align::Left);
            let line = rect(x, area.y + 34.0, 18.0 * light, 3.0);
            if light > 0.05 {
                p.fill(line, 1.5, theme::accent());
            }
            x += width + 22.0;
        }
        let more = rect(area.right() - 34.0, area.y, 34.0, 34.0);
        p.button(more, 14.0, Id::Act("more"));
        p.glyph(more, '\u{E710}', 15.0, theme::text());
        let room = more.x - 8.0 - x;
        let field = rect(more.x - 8.0 - room.min(240.0), area.y, room.min(240.0), 34.0);
        if room > 90.0 {
            let writing = !self.search.is_empty();
            app::field(p, field, &self.search, "Search", writing, Id::Act("search"));
        }
    }

    fn draw_list(&self, p: &mut P<'_>, area: Rect) {
        let page = self.page.get();
        self.draw_head(p, area);
        let list = rect(area.x, area.y + 50.0, area.w, area.h - 50.0);
        let tracks = self.shown();
        if tracks.is_empty() {
            let (title, text) = match () {
                () if self.searching.get() => ("Searching…", "Looking through your folders."),
                () if !self.search.is_empty() => ("Nothing found", "Try another word."),
                () if page == QUEUE => ("Nothing is playing", "Choose a song or a film."),
                () if page == VIDEOS => ("No videos", "Drop films here, or add a folder with +."),
                () => ("No music", "Drop songs here, or add a folder with +."),
            };
            return empty(p, list, PAGES[page].1, title, text);
        }
        let playing = self.track().map(|track| track.path);
        if page == VIDEOS {
            return self.draw_grid(p, list, &tracks, playing.as_deref());
        }
        let row = 42.0;
        // Names of artists get a column of their own if there is room.
        let columns = list.w > 430.0;
        self.list.draw(p, list, tracks.len() as f32 * row, "list", |p, top| {
            for (index, track) in tracks.iter().enumerate() {
                let line = rect(list.x, top + index as f32 * row, list.w - 12.0, row - 2.0);
                if line.bottom() < list.y || line.y > list.bottom() {
                    continue;
                }
                let current = playing.as_ref() == Some(&track.path);
                if current {
                    p.glass(line, 11.0, 0.8);
                }
                p.button(line, 11.0, Id::Item("track", index));
                let sign = rect(line.x + 6.0, line.y, 34.0, line.h);
                if current {
                    beat(p, sign, theme::accent());
                } else {
                    let number = (index + 1).to_string();
                    p.label(sign, &number, theme::CAPTION, theme::faint(), Align::Center);
                }
                let text = line.skip_left(48.0).skip_right(62.0);
                let share = if columns { 0.58 } else { 1.0 };
                let first = Rect { w: text.w * share - 12.0, ..text };
                let color = if current { theme::accent() } else { theme::text() };
                p.label(first, &track.tags.title, theme::BODY, color, Align::Left);
                if columns {
                    let second = text.skip_left(text.w * share);
                    p.label(second, &track.below(), theme::CAPTION, theme::muted(), Align::Left);
                }
                if track.tags.length > 0.0 {
                    let time = time_text(track.tags.length.round() as u64);
                    let place = line.skip_right(14.0);
                    p.label(place, &time, theme::CAPTION, theme::muted(), Align::Right);
                }
            }
        });
    }

    fn draw_grid(&self, p: &mut P<'_>, list: Rect, tracks: &[Track], playing: Option<&Path>) {
        let columns = (list.w / 200.0).floor().max(1.0);
        let (w, h) = ((list.w - 12.0) / columns, (list.w - 12.0) / columns * 0.5625 + 40.0);
        let rows = tracks.len().div_ceil(columns as usize);
        self.list.draw(p, list, rows as f32 * h, "list", |p, top| {
            for (index, track) in tracks.iter().enumerate() {
                let (column, line) = (index % columns as usize, index / columns as usize);
                let card =
                    rect(list.x + column as f32 * w, top + line as f32 * h, w, h).inset(3.0, 3.0);
                if card.bottom() < list.y || card.y > list.bottom() {
                    continue;
                }
                p.button(card, 14.0, Id::Item("track", index));
                let picture = rect(card.x + 5.0, card.y + 5.0, card.w - 10.0, card.h - 36.0);
                p.fill(picture, 0.0, Color::rgb(0).alpha(0.35));
                match self.cover(&track.path) {
                    Some(cover) => draw_cover(p, picture, &cover),
                    None => p.glyph(picture, '\u{E714}', 24.0, theme::faint()),
                }
                if track.tags.length > 0.0 {
                    let time = time_text(track.tags.length.round() as u64);
                    let width = p.text_width(&time, theme::SMALL) + 12.0;
                    let (x, y) = (picture.right() - width - 5.0, picture.bottom() - 23.0);
                    let place = rect(x, y, width, 18.0);
                    p.fill(place, 6.0, Color::rgb(0).alpha(0.7));
                    p.label(place, &time, theme::SMALL, Color::WHITE, Align::Center);
                }
                let current = playing == Some(&*track.path);
                if current {
                    p.stroke(picture, 0.0, theme::accent());
                }
                let color = if current { theme::accent() } else { theme::text() };
                let text = rect(card.x + 7.0, card.bottom() - 28.0, card.w - 14.0, 24.0);
                p.label(text, &track.tags.title, theme::CAPTION_STRONG, color, Align::Left);
            }
        });
    }

    /// The time, and where to go. `ink` is the color of words on this ground.
    fn draw_time(&self, p: &mut P<'_>, line: Rect, ink: Color, beside: bool) {
        let engine = self.engine.get();
        let length = engine.map_or(0.0, Engine::length);
        let time = self.dragged.get().unwrap_or_else(|| engine.map_or(0.0, Engine::time));
        let place = if beside { line.inset(54.0, 0.0) } else { line };
        self.seek_bar.set(place);
        let share = if length > 0.0 { (time / length).clamp(0.0, 1.0) as f32 } else { 0.0 };
        slider(p, place, share, ink, Id::Act("seek"));
        let (time, length) = (time_text(time as u64), time_text(length.round() as u64));
        let below = if beside { line } else { line.offset(0.0, 17.0) };
        p.label(below, &time, theme::CAPTION, ink.alpha(0.7), Align::Left);
        p.label(below, &length, theme::CAPTION, ink.alpha(0.7), Align::Right);
    }

    /// Play, and what is around it. As wide as 236 points.
    fn draw_buttons(&self, p: &mut P<'_>, (x, y): (f32, f32), ink: Color) {
        let playing = self.is_playing();
        let around = rect(x - 25.0, y - 25.0, 50.0, 50.0);
        let touch = p.zone(around, Id::Act("play"));
        let size = if touch.pressed { 0.94 } else { 1.0 + 0.05 * f32::from(touch.hovered) };
        let size = p.spring("play", size, Feel::SNAPPY) * 50.0;
        p.fill(around.middle(size, size), size / 2.0, theme::accent());
        let glyph = if playing { '\u{E769}' } else { '\u{E768}' };
        // The triangle looks as if it stood too far left.
        let shift = if playing { 0.0 } else { 1.5 };
        p.glyph(around.offset(shift, 0.0), glyph, 19.0, theme::on_accent());
        let one = self.repeat.get() == Repeat::One;
        for (at, glyph, size, id, on) in [
            (-100.0, '\u{E8B1}', 14.0, "shuffle", self.shuffle.get()),
            (-54.0, '\u{E892}', 17.0, "previous", false),
            (54.0, '\u{E893}', 17.0, "next", false),
            (
                100.0,
                if one { '\u{E8ED}' } else { '\u{E8EE}' },
                14.0,
                "repeat",
                self.repeat.get() != Repeat::Off,
            ),
        ] {
            let place = rect(x + at - 18.0, y - 18.0, 36.0, 36.0);
            let color = if on { theme::accent() } else { ink };
            let color = p.plain(place, Id::Act(id), color);
            p.glyph(place, glyph, size, color);
        }
    }

    /// The speaker and how loud it is.
    fn draw_volume(&self, p: &mut P<'_>, area: Rect, ink: Color) {
        let level = if self.muted.get() { 0.0 } else { self.volume.get() };
        let speaker = rect(area.x, area.y, 32.0, area.h);
        let glyph = match level {
            0.0 => '\u{E74F}',
            level if level < 0.34 => '\u{E993}',
            level if level < 0.67 => '\u{E994}',
            _ => '\u{E995}',
        };
        let color = p.plain(speaker, Id::Act("mute"), ink);
        p.glyph(speaker, glyph, 15.0, color);
        let line = area.skip_left(40.0).skip_right(8.0);
        let line = line.middle(line.w, 16.0);
        self.volume_bar.set(line);
        slider(p, line, level as f32, ink, Id::Act("volume"));
    }

    fn draw_speed(&self, p: &mut P<'_>, place: Rect, ink: Color) {
        let color = p.plain(place, Id::Act("speed"), ink);
        let text = format!("{}×", self.speed.get());
        p.label(place, &text, theme::CAPTION_STRONG, color, Align::Center);
    }

    fn draw_full(&self, p: &mut P<'_>, place: Rect, ink: Color) {
        let color = p.plain(place, Id::Act("full"), ink);
        let glyph = if self.before.get().is_some() { '\u{E73F}' } else { '\u{E740}' };
        p.glyph(place, glyph, 15.0, color);
    }

    /// The film goes on in small, songs show their cover.
    fn draw_now(&self, p: &mut P<'_>, place: Rect, track: Option<&Track>) {
        let radius = 14.0;
        let Some(track) = track else {
            p.well(place, radius, 0.3);
            if let Some(logo) = programs::drawn("player") {
                let size = (place.w * 0.3).min(64.0);
                p.icon(place.middle(size, size), &logo, 0.55);
            }
            return;
        };
        let film = self.engine.get().and_then(Engine::film).filter(|_| track.is_film());
        if let Some(size) = film {
            let (width, height) = fit(size, place.w, place.h);
            let place = place.middle(width as f32, height as f32);
            p.zone(place, Id::Act("watch"));
            return self.draw_picture(p, place);
        }
        match self.cover(&track.path) {
            Some(cover) => draw_cover(p, place, &cover),
            None => {
                p.well(place, radius, 0.3);
                let glyph = if track.is_film() { '\u{E714}' } else { '\u{EC4F}' };
                p.glyph(place, glyph, place.w * 0.24, theme::accent().alpha(0.75));
            }
        }
    }

    fn draw_words(&self, p: &mut P<'_>, area: Rect, track: Option<&Track>, large: bool) {
        let (title, second) = match track {
            Some(track) => (track.tags.title.clone(), track.below()),
            None => ("Nothing is playing".into(), "Choose something, or drop it here".into()),
        };
        let (second, color) = if self.failed.get() {
            ("This file cannot be played".into(), theme::attention())
        } else {
            (second, theme::muted())
        };
        let (kind, height) = if large { (theme::SUBTITLE, 26.0) } else { (theme::STRONG, 21.0) };
        let first = Rect { h: height, ..area };
        p.label(first, &title, kind, theme::text(), Align::Left);
        let below = Rect { h: 20.0, ..first.offset(0.0, height) };
        p.label(below, &second, theme::CAPTION, color, Align::Left);
    }

    /// What plays, with everything to steer it.
    fn draw_side(&self, p: &mut P<'_>, area: Rect) {
        let track = self.track();
        p.card(area, 18.0);
        let inner = area.inset(18.0, 18.0);
        // Below the picture everything has its place.
        let rest = 218.0;
        let side = inner.w.min(inner.h - rest).max(0.0);
        if side > 60.0 {
            let place = rect(inner.x, inner.y, inner.w, side);
            self.draw_now(p, place.middle(side, side), track.as_ref());
        }
        let ink = theme::text();
        let y = inner.bottom() - rest;
        self.draw_words(p, rect(inner.x, y + 14.0, inner.w, 46.0), track.as_ref(), true);
        self.draw_time(p, rect(inner.x, y + 72.0, inner.w, 16.0), ink, false);
        self.draw_buttons(p, (inner.center().0, y + 142.0), ink);
        let foot = rect(inner.x, inner.bottom() - 30.0, inner.w, 30.0);
        self.draw_volume(p, foot.skip_right(if inner.w > 200.0 { 84.0 } else { 0.0 }), ink);
        self.draw_speed(p, rect(foot.right() - 80.0, foot.y, 44.0, foot.h), ink);
        self.draw_full(p, rect(foot.right() - 32.0, foot.y, 32.0, foot.h), ink);
    }

    /// The same below the list, for narrow windows.
    fn draw_bar(&self, p: &mut P<'_>, area: Rect) {
        let track = self.track();
        p.card(area, 18.0);
        let ink = theme::text();
        self.draw_time(p, rect(area.x + 14.0, area.y + 8.0, area.w - 28.0, 16.0), ink, true);
        let row = rect(area.x + 14.0, area.y + 28.0, area.w - 28.0, 56.0);
        let roomy = row.w > 470.0;
        let middle = if roomy { row.center().0 } else { row.right() - 118.0 };
        self.draw_buttons(p, (middle, row.center().1), ink);
        let left = Rect { w: (middle - 126.0 - row.x).max(0.0), ..row };
        if left.w > 60.0 {
            let cover = rect(left.x, left.y + 7.0, 42.0, 42.0);
            self.draw_now(p, cover, track.as_ref());
            let words = left.skip_left(52.0);
            self.draw_words(p, Rect { y: words.y + 7.0, ..words }, track.as_ref(), false);
        }
        if roomy {
            let right = rect(middle + 126.0, row.y + 13.0, row.right() - middle - 126.0, 30.0);
            let full = rect(right.right() - 32.0, right.y, 32.0, right.h);
            self.draw_full(p, full, ink);
            if right.w > 150.0 {
                self.draw_volume(p, Rect { w: right.w - 40.0, ..right }, ink);
            }
        }
    }

    /// The film as large as there is room, in the middle.
    fn draw_picture(&self, p: &mut P<'_>, area: Rect) {
        let Some(engine) = self.engine.get() else { return };
        let Some(size) = engine.film() else { return };
        let size = fit(size, (area.w * p.scale()).floor(), (area.h * p.scale()).floor());
        engine.picture(size, |picture| {
            if let Some(picture) = picture {
                p.clipped(area, |p| p.picture(area, picture, 1.0));
            }
        });
    }

    fn draw_film(&self, p: &mut P<'_>, area: Rect) {
        p.fill(area, if self.before.get().is_some() { 0.0 } else { 18.0 }, Color::rgb(0));
        p.zone(area, Id::Act("film"));
        self.draw_picture(p, area);
        if self.failed.get() {
            let text = "The format is unknown, or Windows has no decoder for it.";
            empty(p, area, '\u{E783}', "This file cannot be played", text);
        }
        let away = self.is_playing()
            && self.moved.get().elapsed().as_secs_f32() > REST
            && self.dragged.get().is_none();
        let shown =
            p.spring("controls", if away { 0.0 } else { 1.0 }, Feel::SMOOTH).clamp(0.0, 1.0);
        if shown < 0.03 {
            return;
        }
        // Always over dark ground, whatever the colors of the window are.
        let ink = Color::WHITE;
        let (none, dark) = (Color::rgb(0).alpha(0.0), Color::rgb(0).alpha(0.86));
        let track = self.track();
        p.faded(shown, |p| {
            let foot = rect(area.x, area.bottom() - 150.0, area.w, 150.0);
            p.shade(foot, 0.0, none, dark);
            p.shade(rect(area.x, area.y, area.w, 84.0), 0.0, dark, none);
            let back = rect(area.x + 14.0, area.y + 12.0, 36.0, 36.0);
            let color = p.plain(back, Id::Act("back"), ink);
            p.glyph(back, '\u{E72B}', 16.0, color);
            if let Some(track) = &track {
                let title = rect(back.right() + 10.0, back.y, area.w - 100.0, back.h);
                p.label(title, &track.tags.title, theme::STRONG, ink, Align::Left);
            }
            let inner = area.inset(20.0, 0.0);
            let bar = rect(inner.x, area.bottom() - 100.0, inner.w, 92.0);
            p.zone(bar, Id::Blank);
            self.draw_time(p, rect(bar.x, bar.y, bar.w, 16.0), ink, true);
            let y = bar.y + 52.0;
            self.draw_buttons(p, (bar.center().0, y), ink);
            let row = rect(bar.x, y - 15.0, bar.w, 30.0);
            self.draw_full(p, rect(row.right() - 32.0, row.y, 32.0, row.h), ink);
            if bar.w > 420.0 {
                self.draw_speed(p, rect(row.right() - 82.0, row.y, 44.0, row.h), ink);
            }
            let room = bar.w / 2.0 - 136.0;
            if room > 100.0 {
                self.draw_volume(p, Rect { w: room.min(150.0), ..row }, ink);
            }
        });
    }

    fn open_files(&self, ui: Ui) {
        let patterns =
            |kinds: &[&str]| kinds.iter().map(|kind| format!("*.{kind}")).collect::<Vec<_>>();
        let all = [patterns(&SONGS), patterns(&FILMS)].concat().join(";");
        let files = files::ask_open(ui.hwnd, "Music and films", &all, false);
        if !files.is_empty() {
            self.arguments(ui, files);
        }
    }

    fn add_folder(&self, ui: Ui) {
        let folders = files::ask_open(ui.hwnd, "", "", true);
        if !folders.is_empty() {
            self.folders.borrow_mut().extend(folders.into_iter().map(PathBuf::from));
            self.find_library(ui);
        }
    }

    fn watch(&self, watching: bool) {
        self.watching.set(watching);
        self.moved.set(Instant::now());
    }

    fn click(&self, ui: Ui, id: Id) {
        match id {
            Id::Item("page", index) => {
                self.page.set(index);
                self.list.to(0.0);
            }
            Id::Item("track", index) => {
                let tracks = self.shown();
                if index < tracks.len() {
                    self.play_all(ui, tracks, index);
                }
            }
            Id::Act("more") => {
                let items = vec![
                    Item::new(1, "Open files…").glyph('\u{E8E5}'),
                    Item::new(2, "Add a folder…").glyph('\u{E8F4}'),
                ];
                match menu::show(items, cursor(), false) {
                    Some(1) => self.open_files(ui),
                    Some(2) => self.add_folder(ui),
                    _ => {}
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
                    self.watch(true);
                }
                self.toggle_fullscreen(ui);
            }
            Id::Act("back") => {
                if self.before.get().is_some() {
                    self.toggle_fullscreen(ui);
                }
                self.watch(false);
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

/// Fills the place, and cuts what stands over.
fn draw_cover(p: &mut P<'_>, area: Rect, cover: &Icon) {
    let (w, h) = (cover.image.width as f32, cover.image.height as f32);
    let scale = (area.w / w).max(area.h / h);
    let side = w.max(h) * scale;
    p.clipped(area, |p| p.icon(area.middle(side, side), cover, 1.0));
}

/// Three bars, for what is playing.
fn beat(p: &mut P<'_>, area: Rect, color: Color) {
    let area = area.middle(15.0, 14.0);
    for (index, height) in [8.0, 14.0, 5.0].into_iter().enumerate() {
        let x = area.x + index as f32 * 6.0;
        p.fill(rect(x, area.bottom() - height, 3.0, height), 1.5, color);
    }
}

/// A line with a knob that can be dragged. The knob is there for whoever comes near.
fn slider(p: &mut P<'_>, area: Rect, share: f32, ink: Color, id: Id) {
    let touch = p.zone(area.inset(-6.0, -4.0), id);
    let held = p.is_held(&id);
    let grow = p.spring(("slider", id), f32::from(touch.hovered || held), Feel::SNAPPY);
    let thick = 4.0 + 1.5 * grow;
    let line = area.middle(area.w, thick);
    p.fill(line, thick / 2.0, ink.alpha(0.18));
    let share = share.clamp(0.0, 1.0);
    if share > 0.0 {
        p.fill(Rect { w: (line.w * share).max(thick), ..line }, thick / 2.0, theme::accent());
    }
    let knob = 13.0 * grow;
    if knob > 2.0 {
        let (x, y) = (line.x + line.w * share, line.center().1);
        p.fill(rect(x - knob / 2.0, y - knob / 2.0, knob, knob), knob / 2.0, ink);
    }
}

impl App for Player {
    fn size(&self) -> (f32, f32) {
        (980.0, 620.0)
    }

    fn opened(&self, ui: Ui) {
        self.ui.set(Some(ui));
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
        self.frame.set(self.frame.get() + 1);
        if self.watching.get() {
            return self.draw_film(p, area);
        }
        let inner = area.inset(12.0, 12.0);
        if inner.w > WIDE && inner.h > 330.0 {
            self.draw_side(p, Rect { w: SIDE, ..inner });
            self.draw_list(p, inner.skip_left(SIDE + 22.0).skip_right(4.0));
        } else {
            let bar = rect(inner.x, inner.bottom() - BAR, inner.w, BAR);
            self.draw_list(p, Rect { h: inner.h - BAR - 10.0, ..inner });
            self.draw_bar(p, bar);
        }
        self.load_covers();
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        match input {
            Input::Click { id: Id::Act("watch"), .. } => self.watch(true),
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
            VK_O if ctrl_down() => self.open_files(ui),
            VK_ESCAPE if self.before.get().is_some() => self.toggle_fullscreen(ui),
            VK_ESCAPE if self.watching.get() => self.watch(false),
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
                News::Searched => self.searching.set(false),
                News::Cover(path, cover) => {
                    if let Some(known) = self.covers.borrow_mut().get_mut(&path) {
                        known.0 = cover.map(Icon::from);
                    }
                }
                News::Opened(tracks) => self.play_all(ui, tracks, 0),
            }
        }
    }

    fn minimized(&self, ui: Ui, minimized: bool) {
        if let Some(engine) = self.engine.get() {
            engine.hide(minimized);
        }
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
        if msg == WM_APP_MEDIA + 1 {
            // Another picture of the film.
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
        app::picture(player, "player", (980.0, 620.0), 1.0);
    }
    /// `RS_PICTURES=folder RS_FILM=file cargo test -p rs-apps -- --ignored pictures`
    #[test]
    #[ignore = "needs a film and a folder for the pictures"]
    fn pictures() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let film = PathBuf::from(std::env::var("RS_FILM").unwrap());
        let films: Vec<PathBuf> = files::walk(film.parent().unwrap(), &FILMS, 20);
        let films: Vec<Track> = films.iter().map(|path| look(path)).collect();
        for (name, size, page, watching) in [
            ("wide", (980.0, 620.0), VIDEOS, false),
            ("queue", (980.0, 620.0), QUEUE, false),
            ("narrow", (560.0, 520.0), MUSIC, false),
            ("film", (980.0, 620.0), VIDEOS, true),
        ] {
            let player = filled();
            player.page.set(page);
            player.films.replace(films.clone());
            for film in &films {
                let cover = image::cover(&film.path.display().to_string(), 320).ok();
                let cover = (cover.map(Icon::from), 0);
                player.covers.borrow_mut().insert(film.path.clone(), cover);
            }
            if watching || page == VIDEOS {
                let engine = Engine::new(Default::default(), 0).unwrap();
                engine.set_volume(0.0);
                engine.open(&film, true).unwrap();
                engine.play();
                std::thread::sleep(std::time::Duration::from_millis(1500));
                while engine.event().is_some() {}
                engine.seek(8.0);
                let _ = player.engine.set(engine);
                let at = films.iter().position(|track| track.path == film);
                player.queue.replace(films.clone());
                player.now.set(at);
                player.watching.set(watching);
            }
            let player = app::picture(player, name, size, 1.0);
            assert_eq!(player.watching.get(), watching);
        }
    }
}
