//! The window for commands (Win+R): what was run before, programs and folders that fit what is
//! being typed. Programs started here get administrator rights.
//!
//! The list of former commands is that of Windows, so both know the same ones.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    path::Path,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    time::Instant,
};

use anyhow::Context;
use rs_ipc::{
    client::{Client, ClientEvent},
    config::{Config, Edge},
    protocol::{Component, Event, Request},
};
use rs_system::registry;
use rs_ui::{
    field::{Field, Reaction},
    geometry::{Rect, rect},
    image::{self, Icon},
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter},
    shell, theme,
    view::{Button, Input, View, ViewOptions, ViewWindow, fade, request_repaint},
    window::run_message_loop,
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HWND, LPARAM, LRESULT,
            WPARAM,
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW},
        },
        UI::{
            Input::KeyboardAndMouse::{
                SetFocus, VIRTUAL_KEY, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB, VK_UP,
            },
            WindowsAndMessaging::{
                PostQuitMessage, SW_HIDE, SW_SHOW, SetForegroundWindow, ShowWindow, WA_INACTIVE,
                WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN,
            },
        },
    },
    core::{HSTRING, PCWSTR},
};

use crate::{
    index::{self, Entry, Kind},
    ui::{place, post, scale_of, take_foreground},
};

const SIZE: (f32, f32) = (520.0, 412.0);
const ROW: f32 = 40.0;
const ROWS: usize = 5;
const FIELD: Rect = Rect { x: 20.0, y: 58.0, w: SIZE.0 - 40.0, h: 42.0 };
const LIST: f32 = 112.0;

const WM_APP_QUIT: u32 = WM_APP + 1;
const WM_APP_ANSWER: u32 = WM_APP + 2;
const WM_APP_PING: u32 = WM_APP + 3;

// The commands of before.

const HISTORY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\RunMRU";
/// Windows gives each command a letter.
const MOST: usize = 26;

/// The newest first.
fn history() -> Vec<String> {
    let order = registry::user_text(HISTORY, "MRUList").unwrap_or_default();
    let known = order.chars().filter_map(|letter| {
        let text = registry::user_text(HISTORY, letter.encode_utf8(&mut [0; 4]))?;
        // Windows adds how the window was to be shown.
        Some(text.strip_suffix(r"\1").unwrap_or(&text).to_owned())
    });
    known.collect()
}

fn write(name: &str, text: &str) -> windows::core::Result<()> {
    let data: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let (key, name) = (HSTRING::from(HISTORY), HSTRING::from(name));
    // SAFETY: the strings and the data outlive the call, and the size is that of the data.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            size_of_val(data.as_slice()) as u32,
        )
    }
    .ok()
}

/// Which letter a command gets, and the letters from the newest to the oldest after that.
fn remembered(order: &str, texts: &HashMap<char, String>, new: &str) -> (char, String) {
    let known = order
        .chars()
        .find(|letter| texts.get(letter).is_some_and(|text| text.eq_ignore_ascii_case(new)));
    let free = || ('a'..='z').take(MOST).find(|letter| !order.contains(*letter));
    let letter = known.or_else(free).or_else(|| order.chars().last()).unwrap_or('a');
    let rest = order.chars().filter(|other| *other != letter);
    (letter, std::iter::once(letter).chain(rest).collect())
}

fn remember(command: &str) {
    if !shell::keeps_recent_files() {
        return;
    }
    let order = registry::user_text(HISTORY, "MRUList").unwrap_or_default();
    let texts = order.chars().filter_map(|letter| {
        let text = registry::user_text(HISTORY, letter.encode_utf8(&mut [0; 4]))?;
        Some((letter, text.strip_suffix(r"\1").unwrap_or(&text).to_owned()))
    });
    let (letter, order) = remembered(&order, &texts.collect(), command);
    let result = write(letter.encode_utf8(&mut [0; 4]), &format!(r"{command}\1"))
        .and_then(|()| write("MRUList", &order));
    if let Err(error) = result {
        tracing::warn!(%error, "the command is not remembered");
    }
}

fn forget(command: &str) {
    let order = registry::user_text(HISTORY, "MRUList").unwrap_or_default();
    let found = order.chars().find(|letter| {
        registry::user_text(HISTORY, letter.encode_utf8(&mut [0; 4]))
            .is_some_and(|text| text.strip_suffix(r"\1").unwrap_or(&text) == command)
    });
    let Some(letter) = found else { return };
    let rest: String = order.chars().filter(|other| *other != letter).collect();
    let name = HSTRING::from(letter.to_string());
    // SAFETY: the strings outlive the call.
    let result = write("MRUList", &rest).and_then(|()| unsafe {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(HISTORY), PCWSTR(name.as_ptr())).ok()
    });
    if let Err(error) = result {
        tracing::warn!(%error, "the command stays on the list");
    }
}

// Suggestions.

#[derive(Debug, Clone, PartialEq, Eq)]
struct Suggestion {
    /// What will be in the box.
    text: String,
    about: String,
    /// It was run before.
    old: bool,
}

/// A program or a tool that can be started by name.
struct Known {
    command: String,
    about: String,
}

fn known(entries: Vec<Entry>) -> Vec<Known> {
    let mut known: Vec<Known> = Vec::new();
    for entry in entries {
        let command = match entry.kind {
            Kind::Command => entry.name.clone(),
            Kind::Tool if !index::is_tool(&entry) => continue,
            Kind::Tool => entry.launch.trim_end_matches(".exe").to_owned(),
            Kind::App | Kind::Store => continue,
        };
        let about = match entry.kind {
            Kind::Command => entry.launch.clone(),
            _ => entry.display_name().to_owned(),
        };
        // Tools come first and say more.
        if !known.iter().any(|known| known.command.eq_ignore_ascii_case(&command)) {
            known.push(Known { command, about });
        }
    }
    known
}

/// Folders and files that begin like what was typed. May wait for a disk.
fn paths(typed: &str) -> Vec<Suggestion> {
    let typed = typed.trim_start_matches('"');
    let Some(cut) = typed.rfind('\\') else { return Vec::new() };
    let (folder, start) = typed.split_at(cut + 1);
    let whole = shell::expand(folder);
    if !Path::new(&whole).is_absolute() {
        return Vec::new();
    }
    let start = start.to_lowercase();
    let mut found: Vec<(bool, String)> = std::fs::read_dir(&whole)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|item| {
            let name = item.file_name().to_string_lossy().into_owned();
            let fits = name.to_lowercase().starts_with(&start) && !name.starts_with('$');
            fits.then(|| (!item.path().is_dir(), name))
        })
        .collect();
    found.sort_by_cached_key(|(file, name)| (*file, name.to_lowercase()));
    let suggestion = |(file, name): (bool, String)| Suggestion {
        text: format!("{folder}{name}"),
        about: if file { "File".into() } else { "Folder".into() },
        old: false,
    };
    found.into_iter().take(ROWS).map(suggestion).collect()
}

fn suggest(typed: &str, history: &[String], known: &[Known]) -> Vec<Suggestion> {
    let typed = typed.trim().to_lowercase();
    let old = history.iter().filter(|command| command.to_lowercase().starts_with(&typed));
    let old = old.map(|command| Suggestion {
        text: command.clone(),
        about: "Run before".into(),
        old: true,
    });
    let mut list: Vec<Suggestion> = old.take(ROWS).collect();
    if typed.is_empty() {
        return list;
    }
    let mut fits: Vec<&Known> =
        known.iter().filter(|known| known.command.to_lowercase().starts_with(&typed)).collect();
    fits.sort_by_key(|known| known.command.len());
    let named = known.iter().filter(|known| {
        typed.len() > 1
            && !known.command.to_lowercase().starts_with(&typed)
            && !known.about.contains('\\')
            && known.about.to_lowercase().contains(&typed)
    });
    for known in fits.into_iter().chain(named) {
        if list.len() >= ROWS {
            break;
        }
        if !list.iter().any(|one| one.text.eq_ignore_ascii_case(&known.command)) {
            let (text, about) = (known.command.clone(), known.about.clone());
            list.push(Suggestion { text, about, old: false });
        }
    }
    list
}

/// The file whose icon stands for a command.
fn icon_of(command: &str) -> Option<Icon> {
    let line = shell::expand(command);
    let line = line.trim().trim_matches('"');
    let program = if Path::new(line).exists() { line } else { line.split(' ').next()? };
    if program.starts_with("ms-settings:") {
        return image::from_shell_item("rs-apps:settings", 48).ok().map(Icon::from);
    }
    let file = if program.contains(['\\', '/']) {
        program.to_owned()
    } else {
        let folders = std::env::var_os("PATH")?;
        let names = [program.to_owned(), format!("{program}.exe")];
        let mut all = std::env::split_paths(&folders)
            .flat_map(|folder| names.iter().map(move |name| folder.join(name)));
        all.find(|file| file.is_file())?.display().to_string()
    };
    let own = shell::borrowed_icon(&file);
    image::from_shell_item(own.as_deref().unwrap_or(&file), 48).ok().map(Icon::from)
}

enum Job {
    Programs,
    Paths(String),
    Icon(String),
}

enum Answer {
    Programs(Vec<Entry>),
    Paths(String, Vec<Suggestion>),
    Icon(String, Option<Icon>),
    Ran(String, windows::core::Result<()>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Id {
    Field,
    Row(usize),
    Forget(usize),
    Cancel,
    Run,
}

struct RunBox {
    field: Field,
    history: RefCell<Vec<String>>,
    known: RefCell<Vec<Known>>,
    list: RefCell<Vec<Suggestion>>,
    /// Chosen with the arrow keys.
    chosen: Cell<Option<usize>>,
    /// What was typed before the arrow keys put something else into the box.
    typed: RefCell<String>,
    problem: RefCell<Option<String>>,
    /// Since when Windows is starting it.
    running: Cell<Option<Instant>>,
    icons: RefCell<HashMap<String, Option<Icon>>>,
    jobs: Sender<Job>,
    sender: Sender<Answer>,
    answers: Receiver<Answer>,
    ipc: OnceCell<Client>,
    hwnd: Cell<HWND>,
}

impl RunBox {
    fn new() -> (Rc<Self>, Receiver<Job>) {
        let (jobs, inbox) = mpsc::channel();
        let (sender, answers) = mpsc::channel();
        // From the cache of Start. Without one they are looked for, which takes a moment.
        let cached = index::load();
        if cached.is_none() {
            let _ = jobs.send(Job::Programs);
        }
        let run = Self {
            field: Field::default(),
            history: RefCell::new(history()),
            known: RefCell::new(known(cached.unwrap_or_default())),
            list: RefCell::default(),
            chosen: Cell::new(None),
            typed: RefCell::default(),
            problem: RefCell::default(),
            running: Cell::new(None),
            icons: RefCell::default(),
            jobs,
            sender,
            answers,
            ipc: OnceCell::new(),
            hwnd: Cell::default(),
        };
        // The last one is there and selected, as in Windows: Enter runs it again, and typing
        // replaces it.
        if let Some(last) = run.history.borrow().first() {
            run.field.set(last);
            run.field.select_all();
        }
        run.list.replace(suggest("", &run.history.borrow(), &run.known.borrow()));
        (Rc::new(run), inbox)
    }

    fn changed(&self) {
        let text = self.field.text();
        self.typed.replace(text.clone());
        self.chosen.set(None);
        self.problem.replace(None);
        self.list.replace(suggest(&text, &self.history.borrow(), &self.known.borrow()));
        // Asking another computer for every letter would take long.
        if text.contains('\\') && !text.starts_with(r"\\") {
            let _ = self.jobs.send(Job::Paths(text));
        }
    }

    fn icon(&self, command: &str) -> Option<Icon> {
        if let Some(known) = self.icons.borrow().get(command) {
            return known.clone();
        }
        self.icons.borrow_mut().insert(command.to_owned(), None);
        let _ = self.jobs.send(Job::Icon(command.to_owned()));
        None
    }

    fn step(&self, down: bool) {
        let count = self.list.borrow().len();
        if count == 0 {
            return;
        }
        let next = match (self.chosen.get(), down) {
            (None, true) => Some(0),
            (None, false) => Some(count - 1),
            (Some(0), false) => None,
            (Some(at), false) => Some(at - 1),
            (Some(at), true) => (at + 1 < count).then_some(at + 1),
        };
        self.chosen.set(next);
        // Past the end is what was typed.
        let text = match next {
            Some(at) => self.list.borrow()[at].text.clone(),
            None => self.typed.borrow().clone(),
        };
        self.field.set(&text);
    }

    /// The first that fits, or the next one.
    fn complete(&self) {
        let first = self.list.borrow().first().map(|first| first.text.clone());
        let Some(text) = first else { return };
        // Into a folder, whose contents come next.
        let folder = text.contains('\\') && Path::new(&shell::expand(&text)).is_dir();
        self.field.set(&if folder && !text.ends_with('\\') { text + "\\" } else { text });
        self.changed();
    }

    fn run(&self) {
        let command = self.field.text().trim().to_owned();
        if command.is_empty() || self.running.get().is_some() {
            return;
        }
        self.problem.replace(None);
        self.running.set(Some(Instant::now()));
        let (sender, target) = (self.sender.clone(), self.hwnd.get().0 as isize);
        let spawned = std::thread::Builder::new().name("run".into()).spawn(move || {
            // SAFETY: COM for this thread, which ends right after the program was started.
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let result = shell::try_line(&command);
            if result.is_ok() {
                remember(&command);
            }
            let _ = sender.send(Answer::Ran(command, result));
            post(HWND(target as *mut _), WM_APP_ANSWER);
        });
        if let Err(error) = spawned {
            self.running.set(None);
            self.problem.replace(Some(error.to_string()));
        }
    }

    fn take_answers(&self) {
        while let Ok(answer) = self.answers.try_recv() {
            match answer {
                Answer::Icon(command, icon) => _ = self.icons.borrow_mut().insert(command, icon),
                Answer::Paths(typed, found) => {
                    if typed == *self.typed.borrow() && self.chosen.get().is_none() {
                        let mut list = self.list.borrow_mut();
                        list.retain(|one| !found.iter().any(|path| path.text == one.text));
                        list.extend(found);
                        list.truncate(ROWS);
                    }
                }
                Answer::Programs(entries) => {
                    self.known.replace(known(entries));
                    if self.chosen.get().is_none() && !self.typed.borrow().is_empty() {
                        self.changed();
                    }
                }
                Answer::Ran(command, result) => {
                    self.running.set(None);
                    match result {
                        Ok(()) => fade(self.hwnd.get()),
                        Err(error) => {
                            self.problem.replace(problem(&command, &error));
                            // It hides when the question of Windows takes the focus.
                            // SAFETY: our own live window.
                            unsafe {
                                let _ = ShowWindow(self.hwnd.get(), SW_SHOW);
                                let _ = SetForegroundWindow(self.hwnd.get());
                                let _ = SetFocus(Some(self.hwnd.get()));
                            }
                        }
                    }
                }
            }
        }
    }

    fn close(&self) {
        if self.running.get().is_some() {
            // The program comes to the front, or Windows asks something. The answer decides.
            // SAFETY: our own live window.
            let _ = unsafe { ShowWindow(self.hwnd.get(), SW_HIDE) };
            return;
        }
        fade(self.hwnd.get());
    }

    fn key(&self, key: VIRTUAL_KEY) {
        match key {
            VK_ESCAPE => self.close(),
            VK_RETURN => self.run(),
            VK_DOWN => self.step(true),
            VK_UP => self.step(false),
            VK_TAB => self.complete(),
            VK_DELETE if self.chosen.get().is_some() => {
                if let Some(index) = self.chosen.get() {
                    self.forget(index);
                }
            }
            _ => {
                if self.field.key(key) == Reaction::Changed {
                    self.changed();
                }
            }
        }
    }

    fn forget(&self, index: usize) {
        let command = self.list.borrow().get(index).filter(|one| one.old).cloned();
        if let Some(command) = command {
            forget(&command.text);
            self.history.replace(history());
            self.field.set(&self.typed.borrow().clone());
            self.changed();
        }
    }

    fn draw_list(&self, p: &mut Painter<'_, Id>) {
        let list = self.list.borrow();
        for (index, one) in list.iter().enumerate() {
            let row = rect(12.0, LIST + index as f32 * ROW, SIZE.0 - 24.0, ROW - 2.0);
            let touch = p.button(row, 12.0, Id::Row(index));
            let on = f32::from(self.chosen.get() == Some(index));
            let on = p.spring(("chosen", index), on, Feel::SNAPPY);
            p.glass(row, 12.0, on.clamp(0.0, 1.0));
            let icon = rect(row.x + 12.0, row.y, 22.0, row.h).middle(20.0, 20.0);
            let sign = if one.old { '\u{E81C}' } else { '\u{E756}' };
            match self.icon(&one.text) {
                Some(image) => p.icon(icon, &image, 1.0),
                None => p.glyph(icon, sign, 15.0, theme::muted()),
            }
            let mut right = 14.0;
            if one.old {
                let cross = rect(row.right() - 36.0, row.y, 30.0, row.h).middle(28.0, 28.0);
                let hot = p.zone(cross, Id::Forget(index));
                if touch.hovered || hot.hovered || on > 0.5 {
                    let color = if hot.hovered { theme::text() } else { theme::muted() };
                    p.glyph(cross, '\u{E711}', 10.0, color);
                }
                right = 42.0;
            }
            let text = row.skip_left(48.0).skip_right(right);
            let used = p.text_width(&one.text, theme::BODY).min(text.w * 0.62) + 2.0;
            p.label(Rect { w: used, ..text }, &one.text, theme::BODY, theme::text(), Align::Left);
            let about = text.skip_left(used + 14.0);
            p.label(about, &one.about, theme::CAPTION, theme::faint(), Align::Right);
        }
        if list.is_empty() && self.field.is_empty() {
            let area = rect(20.0, LIST, SIZE.0 - 40.0, 60.0);
            let text = "Type a program, folder, file or web address";
            p.label(area, text, theme::CAPTION, theme::faint(), Align::Center);
        }
    }
}

fn problem(command: &str, error: &windows::core::Error) -> Option<String> {
    let is = |code: windows::Win32::Foundation::WIN32_ERROR| error.code() == code.to_hresult();
    if is(ERROR_CANCELLED) {
        return None;
    }
    Some(if is(ERROR_FILE_NOT_FOUND) || is(ERROR_PATH_NOT_FOUND) {
        format!("Cannot find \"{command}\"")
    } else {
        error.message().trim().to_owned()
    })
}

/// Both share the width. The main one has the color, and light that comes from above.
fn button(p: &mut Painter<'_, Id>, area: Rect, glyph: char, text: &str, id: Id, main: bool) {
    const ROUND: f32 = 13.0;
    let touch = p.zone(area, id);
    let light = p.spring(("light", id), f32::from(touch.hovered), Feel::SMOOTH).clamp(0.0, 1.0);
    let press = p.spring(("press", id), f32::from(touch.pressed), Feel::BOUNCY);
    let area = area.inset(2.5 * press, 1.2 * press);
    let color = if main {
        let base = theme::accent().lighten(0.10 * light);
        p.shade(area, ROUND, base.lighten(0.14), base.darken(0.10));
        p.stroke(area, ROUND, base.lighten(0.30).alpha(0.55));
        theme::on_accent()
    } else {
        p.raised(area, ROUND, 0.6 + 0.6 * light);
        theme::blend(theme::muted(), theme::text(), 0.4 + 0.6 * light)
    };
    // Sign and word stand in the middle together.
    let width = p.text_width(text, theme::STRONG);
    let left = area.center().0 - (width + 26.0) / 2.0;
    p.glyph(rect(left, area.y, 18.0, area.h), glyph, 15.0, color);
    let word = rect(left + 26.0, area.y, width + 2.0, area.h);
    p.label(word, text, theme::STRONG, color, Align::Left);
}

impl View for RunBox {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let area = p.area();
        let title = rect(FIELD.x + 2.0, 14.0, 200.0, 34.0);
        p.label(title, "Run", theme::SUBTITLE, theme::text(), Align::Left);
        p.zone(FIELD, Id::Field);
        p.well(FIELD, 14.0, 0.24);
        let problem = self.problem.borrow();
        let edge = if problem.is_some() { theme::danger_text() } else { theme::accent() };
        p.stroke(FIELD, 14.0, edge);
        let sign = rect(FIELD.x + 8.0, FIELD.y, 30.0, FIELD.h);
        p.glyph(sign, '\u{E756}', 16.0, theme::muted());
        let text = FIELD.skip_left(44.0).skip_right(14.0);
        self.field.draw(p, text, theme::BODY, "Program, folder, file or web address", true);
        self.draw_list(p);

        let foot = rect(0.0, area.h - 92.0, area.w, 92.0);
        let note = rect(FIELD.x, foot.y - 4.0, FIELD.w, 22.0);
        if let Some(problem) = &*problem {
            p.label(note, problem, theme::CAPTION, theme::danger_text(), Align::Left);
        }
        p.divider(0.0, foot.y + 24.0, area.w);
        let line = rect(FIELD.x, foot.y + 36.0, FIELD.w, 44.0);
        let half = (line.w - 12.0) / 2.0;
        button(p, Rect { w: half, ..line }, '\u{E711}', "Cancel", Id::Cancel, false);
        let text = if self.running.get().is_some() { "Starting" } else { "Run" };
        // The shield says that Windows is going to ask.
        let place = Rect { x: line.x + half + 12.0, w: half, ..line };
        button(p, place, '\u{EA18}', text, Id::Run, true);
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        match input {
            Input::Click { id, button: Button::Left, .. } => match id {
                Id::Row(index) => {
                    let text = self.list.borrow().get(index).map(|one| one.text.clone());
                    if let Some(text) = text {
                        self.field.set(&text);
                        self.run();
                    }
                }
                Id::Forget(index) => self.forget(index),
                Id::Cancel => self.close(),
                Id::Run => self.run(),
                Id::Field => {}
            },
            Input::Press { id: Some(Id::Field), at, count, .. } => {
                if count == 2 {
                    self.field.select_all();
                } else {
                    let x = at.0 - FIELD.x - 44.0;
                    self.field.point(x, theme::BODY, scale_of(hwnd), false);
                }
            }
            Input::Move { at, held: Some(Id::Field) } => {
                self.field.point(at.0 - FIELD.x - 44.0, theme::BODY, scale_of(hwnd), true);
            }
            _ => return,
        }
        request_repaint(hwnd);
    }

    fn outside(&self, _: HWND) {
        self.close();
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_KEYDOWN => self.key(VIRTUAL_KEY(w.0 as u16)),
            WM_CHAR => {
                if self.field.character(w.0 as u16) {
                    self.changed();
                }
            }
            WM_ACTIVATE => {
                if (w.0 & 0xffff) as u32 == WA_INACTIVE {
                    self.close();
                }
                return None;
            }
            WM_CLOSE | WM_APP_QUIT => self.close(),
            // SAFETY: no pointers are passed.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            WM_APP_PING => {
                if let Some(Err(error)) = self.ipc.get().map(|ipc| ipc.send(Request::Pong)) {
                    tracing::warn!(%error, "could not reach rs-shell-boot");
                }
                return Some(LRESULT(0));
            }
            WM_APP_ANSWER => self.take_answers(),
            _ => return None,
        }
        request_repaint(hwnd);
        Some(LRESULT(0))
    }
}

fn work(hwnd: HWND, jobs: Receiver<Job>, answers: Sender<Answer>) -> std::io::Result<()> {
    let target = hwnd.0 as isize;
    std::thread::Builder::new().name("suggestions".into()).spawn(move || {
        // SAFETY: COM for this thread, which lasts as long as the program.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let mut waiting: Vec<Job> = Vec::new();
        loop {
            if waiting.is_empty() {
                let Ok(job) = jobs.recv() else { break };
                waiting.push(job);
            }
            waiting.extend(jobs.try_iter());
            // Only the last text is still in the box.
            let last = waiting.iter().rposition(|job| matches!(job, Job::Paths(_)));
            let answer = match last {
                Some(at) => {
                    let Job::Paths(typed) = waiting.remove(at) else { continue };
                    waiting.retain(|job| !matches!(job, Job::Paths(_)));
                    let found = paths(&typed);
                    Answer::Paths(typed, found)
                }
                None => match waiting.pop() {
                    Some(Job::Icon(command)) => {
                        let icon = icon_of(&command);
                        Answer::Icon(command, icon)
                    }
                    Some(Job::Programs) => {
                        let entries = index::scan();
                        if let Err(error) = index::save(entries.clone()) {
                            tracing::warn!(%error, "could not write the cache");
                        }
                        Answer::Programs(entries)
                    }
                    _ => continue,
                },
            };
            if answers.send(answer).is_err() {
                break;
            }
            post(HWND(target as *mut _), WM_APP_ANSWER);
        }
    })?;
    Ok(())
}

pub fn run(config: Config, pipe: &str) -> anyhow::Result<()> {
    theme::apply_all(&config);
    // Commands start in the folder of the user, as in Windows.
    if let Some(home) = std::env::var_os("USERPROFILE")
        && let Err(error) = std::env::set_current_dir(home)
    {
        tracing::debug!(%error, "commands start elsewhere");
    }
    let screen = Screen::at(cursor());
    let (run, jobs) = RunBox::new();
    let options = ViewOptions::popup("rs-launcher", place(&screen, &config, SIZE), screen.scale);
    let window = ViewWindow::create(&options.round(28.0).focused(), Rc::clone(&run))
        .context("could not create the window")?;
    let hwnd = window.hwnd();
    run.hwnd.set(hwnd);
    window.animate_in(config.bar.edge == Edge::Top);
    window.show();
    if !take_foreground(hwnd) {
        tracing::warn!("opened without the keyboard focus");
    }
    // SAFETY: our own live window.
    let _ = unsafe { SetFocus(Some(hwnd)) };
    work(hwnd, jobs, run.sender.clone())?;
    let target = hwnd.0 as isize;
    let ipc = Client::start(pipe, Component::Launcher, move |event| {
        let message = match event {
            ClientEvent::Event(Event::Ping) => WM_APP_PING,
            ClientEvent::Event(Event::Quit | Event::Rejected(_)) => WM_APP_QUIT,
            ClientEvent::Event(_) | ClientEvent::Disconnected => return,
        };
        post(HWND(target as *mut _), message);
    });
    match ipc {
        Ok(ipc) => _ = run.ipc.set(ipc),
        Err(error) => tracing::warn!(%error, "no connection to rs-shell-boot"),
    }
    run_message_loop().context("the message loop failed")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(list: &[Suggestion]) -> Vec<&str> {
        list.iter().map(|one| one.text.as_str()).collect()
    }

    #[test]
    fn suggestions() {
        let history = ["regedit".to_owned(), "notepad C:\\a.txt".into()];
        let known = [
            ("regedit", "Registry Editor"),
            ("notepad", r"C:\Windows\notepad.exe"),
            ("notepad2", r"C:\Tools\notepad2.exe"),
            ("services.msc", "Services"),
        ]
        .map(|(command, about)| Known { command: command.into(), about: about.into() });
        let suggest = |typed: &str| suggest(typed, &history, &known);
        assert_eq!(commands(&suggest("")), ["regedit", "notepad C:\\a.txt"]);
        assert_eq!(commands(&suggest("NOTE")), ["notepad C:\\a.txt", "notepad", "notepad2"]);
        assert_eq!(commands(&suggest("reg")), ["regedit"], "none twice");
        assert_eq!(commands(&suggest("editor")), ["regedit"], "by what it is called");
        assert!(suggest("windows").is_empty(), "but not by the folder it is in");
    }

    #[test]
    fn the_list_of_windows_is_kept_in_order() {
        let texts: HashMap<char, String> =
            [('a', "cmd".to_owned()), ('b', "regedit".into())].into();
        assert_eq!(remembered("ba", &texts, "CMD"), ('a', "ab".into()));
        assert_eq!(remembered("ba", &texts, "calc"), ('c', "cba".into()));
        assert_eq!(remembered("", &HashMap::new(), "calc"), ('a', "a".into()));
        let full: String = ('a'..='z').collect();
        let (letter, order) = remembered(&full, &HashMap::new(), "new");
        assert_eq!((letter, order.len()), ('z', 26), "the oldest makes room");
        assert!(order.starts_with("zab"));
    }

    #[test]
    fn paths_are_completed() {
        let folder = std::env::temp_dir().join(format!("rs-run-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("Beta")).unwrap();
        std::fs::write(folder.join("beta.txt"), "").unwrap();
        std::fs::write(folder.join("other.txt"), "").unwrap();
        let typed = format!(r"{}\be", folder.display());
        let found = paths(&typed);
        let names: Vec<_> = found.iter().map(|one| one.text.rsplit('\\').next().unwrap()).collect();
        assert_eq!(names, ["Beta", "beta.txt"], "folders first");
        assert!(paths("be").is_empty() && paths(r"no\such").is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_goes_wrong_is_said() {
        let error = |code: windows::Win32::Foundation::WIN32_ERROR| code.to_hresult().into();
        let text = problem("nothere", &error(ERROR_FILE_NOT_FOUND)).unwrap();
        assert_eq!(text, "Cannot find \"nothere\"");
        assert_eq!(problem("x", &error(ERROR_CANCELLED)), None);
    }

    /// `RS_PICTURES=folder cargo test -p rs-launcher -- --ignored pictures`
    #[test]
    #[ignore = "needs a folder for the pictures"]
    fn run_pictures() {
        let folder = std::path::PathBuf::from(std::env::var("RS_PICTURES").unwrap());
        // SAFETY: COM for this test thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let (run, jobs) = RunBox::new();
        let area = windows::Win32::Foundation::RECT {
            left: 300,
            top: 300,
            right: 300 + SIZE.0 as i32,
            bottom: 300 + SIZE.1 as i32,
        };
        let options = ViewOptions::popup("rs-run-test", area, 1.0).round(28.0);
        let window = ViewWindow::create(&options, Rc::clone(&run)).unwrap();
        run.hwnd.set(window.hwnd());
        work(window.hwnd(), jobs, run.sender.clone()).unwrap();
        for (name, text) in [("no", "no"), ("path", r"C:\Windows\s"), ("wrong", "nothere")] {
            run.field.set(text);
            run.changed();
            if name == "wrong" {
                let error = ERROR_FILE_NOT_FOUND.to_hresult().into();
                run.problem.replace(problem(text, &error));
            }
            for _ in 0..25 {
                window.snapshot().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(30));
                run.take_answers();
            }
            window.save_picture(&folder.join(format!("run-{name}.bmp"))).unwrap();
        }
    }
}
