//! The Start menu: pinned apps, all apps, search, and the power buttons.

use std::{
    cell::{Cell, OnceCell, Ref, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    time::SystemTime,
};

use anyhow::Context;
use rs_ipc::{
    client::{Client, ClientEvent},
    config::{BarStyle, Config, Edge},
    protocol::{Component, Event, Request, RunMode},
};
use rs_ui::{
    field::{Field, Reaction},
    geometry::{Rect, rect},
    image::Icon,
    kept,
    menu::{self, Item},
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter, scroll_offset},
    text::Type,
    theme,
    view::{Button, Input, View, ViewOptions, ViewWindow, content_rect, fade, request_repaint},
    window::run_message_loop,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Security::Authentication::Identity::{GetUserNameExW, NameDisplay},
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_MOUSE, SendInput, SetFocus, VIRTUAL_KEY, VK_CONTROL, VK_DOWN,
                VK_ESCAPE, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB,
                VK_UP,
            },
            WindowsAndMessaging::{
                GetForegroundWindow, KillTimer, PostMessageW, PostQuitMessage, SW_HIDE,
                SetForegroundWindow, SetTimer, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP,
                WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_TIMER,
            },
        },
    },
    core::PWSTR,
};

use crate::{
    files::Found,
    hits::{Hit, Row, Scope},
    index::{self, Entry, Kind},
    pins,
    power::Power,
    search::Search,
    usage::Usage,
    worker::{self, Answer, Job, Recent, Searcher, Start},
};

mod results;

pub use results::Deed;
use results::QUICK;

const WIDTH: f32 = 640.0;
const HEIGHT: f32 = 660.0;
const MARGIN: f32 = 28.0;
const FOOTER: f32 = 60.0;
const GAP: f32 = 12.0;
/// Of the search window.
const FINDER: (f32, f32) = (800.0, 620.0);
/// One line of the recent files.
const RECENT: f32 = 50.0;

/// What can be next to the power buttons: the name in the configuration, the title, the symbol
/// and what it opens.
const FOLDERS: [(&str, &str, char, &str); 8] = [
    ("settings", "Settings", '\u{E713}', "ms-settings:"),
    ("files", "Files", '\u{E8B7}', "explorer.exe"),
    ("documents", "Documents", '\u{E8A5}', "shell:Personal"),
    ("downloads", "Downloads", '\u{E896}', "shell:Downloads"),
    ("music", "Music", '\u{E8D6}', "shell:My Music"),
    ("pictures", "Pictures", '\u{E8B9}', "shell:My Pictures"),
    ("videos", "Videos", '\u{E714}', "shell:My Video"),
    ("home", "Personal folder", '\u{E77B}', "shell:Profile"),
];

const COLUMNS: usize = 6;
/// Apps on the first page of the search.
const FREQUENT: usize = 7;
const CELL_HEIGHT: f32 = 88.0;
const PIN_ICON: f32 = 36.0;
const APP_HEIGHT: f32 = 42.0;
const LETTER_HEIGHT: f32 = 32.0;

/// Some programs keep Windows busy for seconds before they are considered started.
const HIDE_TIMER: usize = 1;
const HIDE_DELAY: u32 = 700;
/// How long the pointer stays on a result before it is chosen.
const REST_TIMER: usize = 2;
const REST_DELAY: u32 = 110;

const WM_APP_QUIT: u32 = WM_APP + 1;
const WM_APP_ANSWER: u32 = WM_APP + 2;
const WM_APP_PING: u32 = WM_APP + 3;

pub fn run(config: Config, mode: RunMode, pipe: &str, finder: bool) -> anyhow::Result<()> {
    theme::apply_all(&config);
    let screen = Screen::at(cursor());
    let (menu, inbox, answers) = StartMenu::load(config, mode, screen.px(PIN_ICON), finder);
    let had_cache = !menu.indexing.get();

    let place = place(&screen, &menu.config.borrow(), menu.size());
    let options = ViewOptions::popup("rs-launcher", place, screen.scale).round(34.0).focused();
    let window =
        ViewWindow::create(&options, Rc::clone(&menu)).context("could not create the window")?;
    let hwnd = window.hwnd();
    menu.hwnd.set(hwnd);
    let from_top = menu.config.borrow().bar.edge == Edge::Top;
    // Paints now instead of after the work below.
    window.animate_in(from_top);
    window.show();
    // SAFETY: our own live window.
    unsafe {
        if !take_foreground(hwnd) {
            tracing::warn!("opened without the keyboard focus");
        }
        let _ = SetFocus(Some(hwnd));
    }
    tracing::info!(
        milliseconds = rs_ui::view::process_age().as_secs_f64() * 1000.0,
        cached = had_cache,
        entries = menu.entries.borrow().len(),
        "visible"
    );

    let searcher = Searcher::start(hwnd, WM_APP_ANSWER, answers.clone())?;
    let _ = menu.searcher.set(searcher);
    worker::start(hwnd, WM_APP_ANSWER, inbox, answers)?;
    menu.request(Job::Scan);
    let target = hwnd.0 as isize;
    let ipc = Client::start(pipe, Component::Launcher, move |event| {
        let message = match event {
            ClientEvent::Event(Event::Ping) => WM_APP_PING,
            ClientEvent::Event(Event::Quit | Event::Rejected(_)) => WM_APP_QUIT,
            ClientEvent::Event(_) => return,
            // Finish what the user is doing; there is nothing to clean up here.
            ClientEvent::Disconnected => return,
        };
        post(HWND(target as *mut _), message);
    });
    match ipc {
        Ok(ipc) => _ = menu.ipc.set(ipc),
        Err(error) => tracing::warn!(%error, "no connection to rs-shell-boot"),
    }
    run_message_loop().context("the message loop failed")?;
    Ok(())
}

/// Only the program that got the last input may come to the front. After the Windows key that is
/// the program in front, which sees the key come up. An empty mouse input, which moves and
/// presses nothing, makes it us.
pub fn take_foreground(hwnd: HWND) -> bool {
    // SAFETY: our own live window; the size passed is that of the structure.
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return true;
        }
        let nothing = INPUT { r#type: INPUT_MOUSE, ..Default::default() };
        SendInput(&[nothing], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(hwnd);
        GetForegroundWindow() == hwnd
    }
}

pub fn post(hwnd: HWND, message: u32) {
    // SAFETY: posting takes no pointers and is allowed from any thread.
    let _ = unsafe { PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(0)) };
}

/// Centered above the bar on the monitor with the pointer.
pub fn place(screen: &Screen, config: &Config, size: (f32, f32)) -> RECT {
    let (mut work, gap) = (screen.work, screen.px(GAP));
    if config.bar.autohide {
        // The bar comes out when Start opens, but has no space of its own.
        let bar = screen.px(config.bar.height as f32 + GAP);
        match config.bar.edge {
            Edge::Bottom => work.bottom -= bar,
            Edge::Top => work.top += bar,
            Edge::Left => work.left += bar,
            Edge::Right => work.right -= bar,
        }
    }
    let width = screen.px(size.0).min(work.right - work.left);
    let height = screen.px(size.1).min(work.bottom - work.top - 2 * gap);
    // A floating bar already has space around it.
    let gap = if config.bar.style == BarStyle::Floating { gap / 2 } else { gap };
    let (left, top) = (
        work.left + (work.right - work.left - width) / 2,
        work.top + (work.bottom - work.top - height) / 2,
    );
    let (left, top) = match config.bar.edge {
        Edge::Bottom => (left, work.bottom - gap - height),
        Edge::Top => (left, work.top + gap),
        Edge::Left => (work.left + gap, top),
        Edge::Right => (work.right - gap - width, top),
    };
    RECT { left, top, right: left + width, bottom: top + height }
}

fn visible_entries(mut entries: Vec<Entry>, mode: RunMode) -> Vec<Entry> {
    // Windows 11 has another program that can show these.
    if mode == RunMode::Shell && !rs_ui::host::is_there() {
        entries.retain(|entry| !entry.needs_explorer);
    }
    entries
}

/// Indexes of the apps for the "All apps" page.
fn alphabetical(entries: &[Entry]) -> Vec<usize> {
    let mut apps: Vec<usize> = (0..entries.len()).filter(|&index| !entries[index].hidden).collect();
    apps.sort_by_cached_key(|&index| {
        let name = entries[index].name.to_lowercase();
        (heading(&name) != '#', name)
    });
    apps
}

fn heading(name: &str) -> char {
    name.chars()
        .next()
        .filter(|c| c.is_alphabetic())
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or('#')
}

/// The full name if the account has one, otherwise the sign-in name.
fn user_name() -> String {
    let mut buffer = [0u16; 128];
    let mut length = buffer.len() as u32;
    // SAFETY: the buffer length is passed with the buffer.
    let found =
        unsafe { GetUserNameExW(NameDisplay, Some(PWSTR(buffer.as_mut_ptr())), &mut length) };
    let full = String::from_utf16_lossy(&buffer[..(length as usize).min(buffer.len())]);
    if found != 0 && !full.trim().is_empty() {
        full
    } else {
        std::env::var("USERNAME").unwrap_or_else(|_| "User".into())
    }
}

fn ago(when: SystemTime) -> String {
    let minutes = when.elapsed().map_or(0, |age| age.as_secs() / 60);
    match minutes {
        0..=1 => "Just now".into(),
        2..60 => format!("{minutes}m ago"),
        60..1440 => format!("{}h ago", minutes / 60),
        1440..2880 => "Yesterday".into(),
        _ => format!("{} days ago", minutes / 1440),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    Home,
    AllApps,
    Results,
}

#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Id {
    Field,
    AllApps,
    Back,
    Pin(usize),
    Recent(usize),
    /// Position on the "All apps" page.
    App(usize),
    Result(usize),
    Scope(Scope),
    Deed(Deed),
    Quick(usize),
    /// Empties the search box.
    Clear,
    /// One of `launcher.folders`.
    Folder(usize),
    Power(Power),
    Confirm,
    Cancel,
    ScrollBar,
}

struct StartMenu {
    mode: RunMode,
    /// This is the search window and not the Start menu.
    finder: bool,
    config: RefCell<Config>,
    entries: RefCell<Vec<Entry>>,
    /// Indexes into `entries`, for the "All apps" page.
    order: RefCell<Vec<usize>>,
    /// What each pin opens.
    pins: RefCell<Vec<String>>,
    recent: RefCell<Vec<Recent>>,
    /// The first scan is running and there was no cache.
    indexing: Cell<bool>,
    search: RefCell<Search>,
    /// Indexes into `entries`, best first.
    found: RefCell<Vec<usize>>,
    files: RefCell<Vec<Found>>,
    /// The results as they are shown.
    rows: RefCell<Vec<Row>>,
    scope: Cell<Scope>,
    searcher: OnceCell<Searcher>,
    usage: RefCell<Usage>,
    /// For the first page of the search window.
    frequent: RefCell<Vec<String>>,
    field: Field,
    all_apps: Cell<bool>,
    /// The position chosen with the keyboard, or by the pointer in results.
    selected: Cell<Option<usize>>,
    /// The result under the pointer.
    resting: Cell<Option<usize>>,
    /// Where the pointer was at the last key. As long as it stays there, rows that come and go
    /// below it are not pointed at.
    still: Cell<Option<POINT>>,
    /// The row that appeared below it meanwhile.
    below: Cell<Option<usize>>,
    scroll: Cell<f32>,
    /// `None` inside: requested, or there is no icon.
    icons: RefCell<HashMap<String, Option<Icon>>>,
    icon_size: u32,
    /// How many icons are in the file on disk.
    saved_icons: Cell<usize>,
    jobs: Sender<Job>,
    answers: Receiver<Answer>,
    confirming: Cell<Option<Power>>,
    starting: Cell<bool>,
    /// The window itself fades in, so its first page does not.
    first_page: Cell<Option<Page>>,
    hwnd: Cell<HWND>,
    menu_open: Cell<bool>,
    user: String,
    ipc: OnceCell<Client>,
}

impl StartMenu {
    /// Nothing here may touch the Start menu itself: the cache has to do for the first frame.
    fn load(
        config: Config,
        mode: RunMode,
        icon_size: i32,
        finder: bool,
    ) -> (Rc<Self>, Receiver<Job>, Sender<Answer>) {
        let (jobs, inbox) = mpsc::channel();
        let (answers, results) = mpsc::channel();
        let cached = index::load();
        let indexing = cached.is_none();
        let entries = visible_entries(cached.unwrap_or_default(), mode);
        let known: HashMap<String, Option<Icon>> = kept::load(crate::worker::PICTURES)
            .into_iter()
            .map(|(item, image)| (item, Some(image.into())))
            .collect();
        let menu = Self {
            mode,
            finder,
            pins: RefCell::new(pins::current(&config, &entries)),
            config: RefCell::new(config),
            order: RefCell::new(alphabetical(&entries)),
            entries: RefCell::new(entries),
            indexing: Cell::new(indexing),
            recent: RefCell::default(),
            search: RefCell::new(Search::new()),
            found: RefCell::default(),
            files: RefCell::default(),
            rows: RefCell::default(),
            scope: Cell::default(),
            searcher: OnceCell::new(),
            usage: RefCell::new(Usage::load()),
            frequent: RefCell::default(),
            field: Field::default(),
            all_apps: Cell::new(false),
            selected: Cell::new(None),
            resting: Cell::new(None),
            still: Cell::new(None),
            below: Cell::new(None),
            scroll: Cell::new(0.0),
            saved_icons: Cell::new(known.len()),
            icons: RefCell::new(known),
            icon_size: icon_size.max(32) as u32,
            jobs,
            answers: results,
            confirming: Cell::new(None),
            starting: Cell::new(false),
            first_page: Cell::new(Some(Page::Home)),
            hwnd: Cell::default(),
            menu_open: Cell::new(false),
            user: user_name(),
            ipc: OnceCell::new(),
        };
        menu.find_frequent();
        (Rc::new(menu), inbox, answers)
    }

    fn size(&self) -> (f32, f32) {
        if self.finder { FINDER } else { (WIDTH, HEIGHT) }
    }

    fn find_frequent(&self) {
        let known: Vec<String> =
            // Commands have no icon worth showing.
            self.entries
                .borrow()
                .iter()
                .filter(|entry| entry.kind != Kind::Command)
                .map(|entry| entry.launch.clone())
                .collect();
        let usage = self.usage.borrow();
        self.frequent.replace(usage.favorites(&known, &self.pins.borrow(), FREQUENT));
    }

    /// The large icons on the first page.
    fn tiles(&self) -> Ref<'_, Vec<String>> {
        if self.finder { self.frequent.borrow() } else { self.pins.borrow() }
    }

    fn columns(&self) -> usize {
        if self.finder { FREQUENT } else { COLUMNS }
    }

    fn page(&self) -> Page {
        if !self.field.text().trim().is_empty() || self.scope.get() != Scope::All {
            Page::Results
        } else if self.all_apps.get() {
            Page::AllApps
        } else {
            Page::Home
        }
    }

    fn request(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            tracing::error!("the index thread has stopped");
        }
    }

    /// Requests the icon the first time something is on screen.
    fn icon(&self, item: &str) -> Option<Icon> {
        if let Some(known) = self.icons.borrow().get(item) {
            return known.clone();
        }
        self.icons.borrow_mut().insert(item.to_owned(), None);
        // Twice as large next to the results.
        let size = if item.starts_with("big|") { 2 * self.icon_size } else { self.icon_size };
        self.request(Job::Icon(item.to_owned(), size));
        None
    }

    fn start(&self, what: Start) {
        // While we are in front, so the program we start may come to the front. The window
        // closes when Windows has taken over.
        if !self.starting.replace(true) {
            // SAFETY: our own live window; no callback is passed.
            unsafe { SetTimer(Some(self.hwnd.get()), HIDE_TIMER, HIDE_DELAY, None) };
            self.request(Job::Start(what));
        }
    }

    fn close(&self) {
        // Losing the focus to the program being started is no reason to stop starting it.
        if !self.starting.get() && !self.menu_open.get() {
            fade(self.hwnd.get());
        }
    }

    fn take_answers(&self) {
        while let Ok(answer) = self.answers.try_recv() {
            match answer {
                Answer::Entries(entries) => {
                    self.indexing.set(false);
                    let entries = visible_entries(entries, self.mode);
                    if *self.entries.borrow() != entries {
                        self.order.replace(alphabetical(&entries));
                        self.pins.replace(pins::current(&self.config.borrow(), &entries));
                        self.entries.replace(entries);
                        self.find_frequent();
                        self.filter();
                    }
                }
                Answer::Recent(recent) => {
                    self.recent.replace(recent);
                    self.arrange();
                }
                Answer::Icon(item, icon) => {
                    self.icons.borrow_mut().insert(item, icon);
                    self.save_icons();
                }
                Answer::Files(serial, files) => {
                    if self.searcher.get().is_some_and(|searcher| searcher.is_current(serial)) {
                        self.files.replace(files);
                        self.arrange();
                    }
                }
                Answer::Started => {
                    self.starting.set(false);
                    self.close();
                }
            }
        }
    }

    /// Once all pinned apps have their icons, and only if some are new.
    fn save_icons(&self) {
        let icons = self.icons.borrow();
        let pinned: Vec<(String, Icon)> = self
            .pins
            .borrow()
            .iter()
            .filter_map(|pin| Some((pin.clone(), icons.get(pin)?.clone()?)))
            .collect();
        if pinned.len() == self.pins.borrow().len() && pinned.len() != self.saved_icons.get() {
            self.saved_icons.set(pinned.len());
            self.request(Job::SaveIcons(pinned));
        }
    }

    fn pin_name(&self, pin: &str) -> String {
        let entries = self.entries.borrow();
        entries.iter().find(|entry| entry.launch.eq_ignore_ascii_case(pin)).map_or_else(
            || {
                let file = pin.rsplit(['\\', '!']).next().unwrap_or(pin);
                file.rsplit_once('.').map_or(file, |(name, _)| name).to_owned()
            },
            |entry| entry.display_name().to_owned(),
        )
    }

    // Layout.

    /// Between the search box and the footer.
    fn body(&self, area: Rect) -> Rect {
        let mut top = self.field_place(area).0.bottom() + 12.0;
        if self.finder || self.page() == Page::Results {
            top += 42.0;
        }
        let footer = if self.finder { 12.0 } else { FOOTER };
        rect(0.0, top, area.w, area.h - top - footer)
    }

    /// The part of the body that scrolls.
    fn list(&self, area: Rect) -> Rect {
        let body = self.body(area);
        match self.page() {
            Page::Results => rect(16.0, body.y, (body.w * 0.54).round() - 16.0, body.h - 6.0),
            Page::Home if self.finder => {
                rect(18.0, body.y + 32.0, body.w - 36.0, CELL_HEIGHT + 4.0)
            }
            _ => rect(16.0, body.y + 40.0, body.w - 32.0, body.h - 46.0),
        }
    }

    fn rows(&self) -> usize {
        match self.page() {
            Page::Home => self.tiles().len(),
            Page::AllApps => self.order.borrow().len(),
            Page::Results => self.rows.borrow().len(),
        }
    }

    /// Where the row or cell `index` is, before scrolling, and the total height.
    fn positions(&self) -> (Vec<f32>, f32) {
        let count = self.rows();
        match self.page() {
            Page::Home => {
                let columns = self.columns();
                let top = |index: usize| (index / columns) as f32 * CELL_HEIGHT;
                let height = count.div_ceil(columns) as f32 * CELL_HEIGHT;
                ((0..count).map(top).collect(), height)
            }
            Page::Results => self.result_positions(),
            Page::AllApps => {
                let (entries, order) = (self.entries.borrow(), self.order.borrow());
                let (mut y, mut letter) = (0.0, None);
                let tops = order
                    .iter()
                    .map(|&index| {
                        let heading = Some(heading(&entries[index].name));
                        if heading != letter {
                            letter = heading;
                            y += LETTER_HEIGHT;
                        }
                        y += APP_HEIGHT;
                        y - APP_HEIGHT
                    })
                    .collect();
                (tops, y)
            }
        }
    }

    fn view_height(&self, area: Rect) -> f32 {
        let list = self.list(area);
        // A few rows of pins; the rest of the page shows recent files.
        if self.page() == Page::Home && !self.finder {
            self.pin_rows() * CELL_HEIGHT
        } else {
            list.h
        }
    }

    fn scroll_to(&self, offset: f32, area: Rect) {
        let limit = (self.positions().1 - self.view_height(area)).max(0.0);
        self.scroll.set(offset.clamp(0.0, limit));
    }

    /// The pointer is on this row, and chooses it if it stays.
    fn rest(&self, hwnd: HWND, position: Option<usize>) {
        self.resting.set(position);
        if position.is_some() {
            // SAFETY: our own live window; no callback is passed.
            unsafe { SetTimer(Some(hwnd), REST_TIMER, REST_DELAY, None) };
        }
    }

    /// Scrolls just far enough to show the selected row.
    fn reveal(&self, area: Rect) {
        let Some(selected) = self.selected.get() else { return };
        let (tops, _) = self.positions();
        let Some(&top) = tops.get(selected) else { return };
        let height = match self.page() {
            Page::Home => CELL_HEIGHT,
            Page::Results => self.result_height(selected),
            Page::AllApps => APP_HEIGHT,
        };
        // The heading above the first app of a letter comes along.
        let above = if self.page() == Page::Home { top } else { top - LETTER_HEIGHT };
        let offset = self.scroll.get().min(above).max(top + height - self.view_height(area));
        self.scroll_to(offset, area);
    }

    // Drawing.

    /// The search box, and the size of its text.
    fn field_place(&self, area: Rect) -> (Rect, Type) {
        if self.finder {
            (rect(22.0, 22.0, area.w - 44.0, 54.0), Type::text(18.0, 520))
        } else {
            (rect(MARGIN, 24.0, area.w - 2.0 * MARGIN, 40.0), theme::BODY)
        }
    }

    /// Where the text in the box starts.
    fn text_start(&self) -> f32 {
        if self.finder { 22.0 + 56.0 } else { MARGIN + 44.0 }
    }

    fn draw_field(&self, p: &mut Painter<'_, Id>) {
        let (field, kind) = self.field_place(p.area());
        let radius = field.h / 2.0;
        p.zone(field, Id::Field);
        p.well(field, radius, 0.20);
        p.glass(field, radius, 0.6);
        if self.finder {
            // Lights up while there is something in it.
            let on = f32::from(!self.field.is_empty());
            let on = p.spring("field", on, Feel::SMOOTH).clamp(0.0, 1.0);
            p.stroke(field, radius, theme::accent().alpha(0.35 + 0.5 * on));
        }
        let start = self.text_start() - field.x;
        let glyph = rect(field.x + start / 2.0 - 13.0, field.y, 32.0, field.h);
        let size = if self.finder { 19.0 } else { 15.0 };
        p.glyph(
            glyph,
            '\u{E721}',
            size,
            if self.finder { theme::accent() } else { theme::muted() },
        );
        let mut text = field.skip_left(start).skip_right(18.0);
        if self.finder && !self.field.is_empty() {
            let clear = rect(field.right() - 46.0, field.y, 32.0, field.h).middle(32.0, 32.0);
            p.button(clear, 16.0, Id::Clear);
            p.glyph(clear, '\u{E8BB}', 10.0, theme::muted());
            text = text.skip_right(34.0);
        }
        let hint = "Search apps, files and settings";
        self.field.draw(p, text, kind, hint, true);
    }

    fn draw_header(&self, p: &mut Painter<'_, Id>, title: &str, button: Option<(Id, &str)>) {
        let body = self.body(p.area());
        let row = rect(MARGIN + 6.0, body.y + 6.0, body.w - 2.0 * MARGIN - 12.0, 28.0);
        p.label(row, title, theme::STRONG, theme::text(), Align::Left);
        if let Some((id, label)) = button {
            let width = p.text_width(label, theme::CAPTION) + 38.0;
            let chip = rect(row.right() - width, row.y + 1.0, width, 26.0);
            let color = p.plain(chip, id, theme::muted());
            let back = id == Id::Back;
            let text = if back { chip.skip_left(26.0) } else { chip.skip_left(12.0) };
            p.label(text, label, theme::CAPTION, color, Align::Left);
            let arrow = if back { chip.x + 4.0 } else { chip.right() - 24.0 };
            let glyph = if back { '\u{E76B}' } else { '\u{E76C}' };
            p.glyph(rect(arrow, chip.y, 20.0, chip.h), glyph, 9.0, color);
        }
    }

    fn draw_home(&self, p: &mut Painter<'_, Id>) {
        self.draw_header(p, "Pinned", Some((Id::AllApps, "All apps")));
        let list = self.list(p.area());
        let grid = Rect { h: self.pin_rows() * CELL_HEIGHT, ..list };
        let scroll = p.spring("home scroll", self.scroll.get(), Feel::SNAPPY);
        self.draw_tiles(p, grid, scroll);
        if self.pins.borrow().is_empty() {
            let text = if self.indexing.get() { "Getting your apps..." } else { "Nothing pinned" };
            p.label(grid, text, theme::BODY, theme::faint(), Align::Center);
        }
        let content = self.positions().1;
        p.scroll_bar(grid.offset(8.0, 0.0), scroll, content, Id::ScrollBar);
        if !self.config.borrow().launcher.show_recent {
            return;
        }
        let top = grid.bottom() + 10.0;
        let area = p.area();
        self.draw_recent(p, rect(16.0, top, area.w - 32.0, area.h - FOOTER - top), 2);
    }

    /// Without recent files there is room for more.
    fn pin_rows(&self) -> f32 {
        if self.finder || self.config.borrow().launcher.show_recent { 3.0 } else { 5.0 }
    }

    /// Apps with large icons.
    fn draw_tiles(&self, p: &mut Painter<'_, Id>, grid: Rect, scroll: f32) {
        let columns = self.columns();
        let width = grid.w / columns as f32;
        let pins = self.tiles();
        p.clipped(grid, |p| {
            if let Some(selected) = self.selected.get() {
                let (column, row) = ((selected % columns) as f32, (selected / columns) as f32);
                let y = grid.y + row * CELL_HEIGHT;
                let cell = rect(grid.x + column * width, y, width, CELL_HEIGHT).inset(3.0, 2.0);
                let mark = p.glide("pin", cell).offset(0.0, -scroll);
                p.glass(mark, 20.0, 1.0);
            }
            for (index, pin) in pins.iter().enumerate() {
                let (column, row) = ((index % columns) as f32, (index / columns) as f32);
                let y = grid.y + row * CELL_HEIGHT - scroll;
                let cell = rect(grid.x + column * width, y, width, CELL_HEIGHT).inset(3.0, 2.0);
                if cell.bottom() < grid.y || cell.y > grid.bottom() {
                    continue;
                }
                let touch = p.button(cell, 20.0, Id::Pin(index));
                // One after the other, from the top left.
                let late = 0.55 + 0.10 * (column + row * 1.6);
                let pop = p.spring_from(("pop", pin), -late, 1.0, Feel::BOUNCY).max(0.0);
                let lift = f32::from(touch.hovered) - 1.6 * f32::from(touch.pressed);
                let lift = p.spring(("lift", pin), lift, Feel::BOUNCY);
                let size = PIN_ICON * (1.0 + 0.10 * lift) * pop;
                let icon =
                    rect(cell.x, cell.y + 10.0 - 1.5 * lift, cell.w, PIN_ICON).middle(size, size);
                match self.icon(pin) {
                    Some(image) => p.icon(icon, &image, pop.min(1.0)),
                    None => p.glyph(icon, '\u{ECAA}', 24.0 * pop, theme::disabled()),
                }
                let name = rect(cell.x + 4.0, cell.y + 52.0, cell.w - 8.0, 24.0);
                let text = self.pin_name(pin);
                p.label(name, &text, theme::CAPTION, theme::text(), Align::Center);
            }
        });
    }

    /// Files that were opened lately, in one or two columns.
    fn draw_recent(&self, p: &mut Painter<'_, Id>, area: Rect, columns: usize) {
        let recent = self.recent.borrow();
        let title = rect(area.x + 18.0, area.y, area.w, 28.0);
        p.label(title, "Recent", theme::STRONG, theme::text(), Align::Left);
        let width = area.w / columns as f32;
        if recent.is_empty() {
            let empty = rect(area.x, area.y + 34.0, area.w, 60.0);
            let text = "Files you open show up here";
            p.label(empty, text, theme::CAPTION, theme::faint(), Align::Center);
        }
        for (index, item) in recent.iter().take(6).enumerate() {
            let x = area.x + (index % columns) as f32 * width;
            let y = area.y + 32.0 + (index / columns) as f32 * RECENT;
            if y + RECENT > area.bottom() {
                break;
            }
            let cell = rect(x, y, width, RECENT).inset(3.0, 1.0);
            p.button(cell, 15.0, Id::Recent(index));
            let icon = rect(cell.x + 12.0, cell.y, 28.0, cell.h).middle(28.0, 28.0);
            if let Some(image) = self.icon(&item.link) {
                p.icon(icon, &image, 1.0);
            }
            let text = cell.skip_left(54.0).skip_right(10.0);
            two_lines(p, text, &item.name, &ago(item.when), theme::BODY);
        }
    }

    fn draw_all_apps(&self, p: &mut Painter<'_, Id>) {
        self.draw_header(p, "All apps", Some((Id::Back, "Back")));
        let list = self.list(p.area());
        let (tops, height) = self.positions();
        let scroll = p.spring("apps scroll", self.scroll.get(), Feel::SNAPPY);
        let (entries, order) = (self.entries.borrow(), self.order.borrow());
        p.clipped(list, |p| {
            let mut letter = None;
            for (position, (&index, &top)) in order.iter().zip(&tops).enumerate() {
                let entry = &entries[index];
                let first = letter.replace(heading(&entry.name)) != Some(heading(&entry.name));
                let row = rect(list.x, list.y + top - scroll, list.w - 10.0, APP_HEIGHT);
                if row.bottom() < list.y || row.y - LETTER_HEIGHT > list.bottom() {
                    continue;
                }
                if first {
                    let text = heading(&entry.name).to_string();
                    let head = rect(row.x + 18.0, row.y - LETTER_HEIGHT, 60.0, LETTER_HEIGHT);
                    p.label(head, &text, theme::STRONG, theme::accent(), Align::Left);
                }
                let row = row.inset(3.0, 1.0);
                p.button(row, 14.0, Id::App(position));
                let chosen = f32::from(self.selected.get() == Some(position));
                let chosen = p.spring(("app", position), chosen, Feel::SNAPPY);
                p.glass(row, 14.0, chosen);
                if let Some(image) = self.icon(&entry.launch) {
                    let icon = rect(row.x + 14.0, row.y, 24.0, row.h).middle(24.0, 24.0);
                    p.icon(icon, &image, 1.0);
                }
                let name = row.skip_left(52.0).skip_right(12.0);
                p.label(name, entry.display_name(), theme::BODY, theme::text(), Align::Left);
            }
        });
        p.scroll_bar(list.offset(8.0, 0.0), scroll, height, Id::ScrollBar);
    }

    fn draw_footer(&self, p: &mut Painter<'_, Id>) {
        let area = p.area();
        let footer = rect(0.0, area.h - FOOTER, area.w, FOOTER);
        p.well(footer, 0.0, 0.20);
        p.divider(0.0, footer.y, footer.w);
        let avatar = rect(MARGIN, footer.y, 32.0, footer.h).middle(32.0, 32.0);
        let own =
            self.config.borrow().launcher.picture.as_ref().map(|path| path.display().to_string());
        match own.and_then(|path| self.icon(&format!("{}{path}", worker::AVATAR))) {
            Some(picture) => p.icon(avatar, &picture, 1.0),
            None => {
                p.fill(avatar, 16.0, theme::accent());
                let initial = self.user.chars().next().map(|c| c.to_uppercase().to_string());
                let initial = initial.unwrap_or_default();
                p.label(avatar, &initial, theme::STRONG, theme::on_accent(), Align::Center);
            }
        }
        let name = rect(avatar.right() + 12.0, footer.y, 200.0, footer.h);
        p.label(name, &self.user, theme::BODY, theme::text(), Align::Left);

        let mut right = area.w - MARGIN + 6.0;
        if let Some(power) = self.confirming.get() {
            for (id, label) in [(Id::Cancel, "Cancel"), (Id::Confirm, power.name())] {
                let width = p.text_width(label, theme::BODY) + 32.0;
                let button = rect(right - width, footer.y, width, footer.h).middle(width, 34.0);
                right -= width + 8.0;
                let color = if id == Id::Confirm { theme::danger_text() } else { theme::text() };
                let color = p.plain(button, id, color);
                p.label(button, label, theme::BODY, color, Align::Center);
            }
            let question = rect(right - 210.0, footer.y, 200.0, footer.h);
            let text = "Close everything?";
            p.label(question, text, theme::BODY, theme::muted(), Align::Right);
            return;
        }
        // The name stands above the one under the pointer.
        let mut hint = None;
        for power in Power::ALL.into_iter().rev() {
            let button = rect(right - 38.0, footer.y, 38.0, footer.h).middle(38.0, 38.0);
            right -= 42.0;
            let touch = p.button(button, 19.0, Id::Power(power));
            p.glyph(button, power.glyph(), 16.0, theme::text());
            if touch.hovered {
                hint = Some((button, power.name()));
            }
        }
        let folders = &self.config.borrow().launcher.folders;
        if !folders.is_empty() {
            p.fill(rect(right - 1.0, footer.center().1 - 9.0, 1.0, 18.0), 0.0, theme::line());
            right -= 6.0;
        }
        for (index, key) in folders.iter().enumerate().rev() {
            let Some((_, title, glyph, _)) = FOLDERS.iter().find(|(known, ..)| known == key) else {
                continue;
            };
            let button = rect(right - 36.0, footer.y, 36.0, footer.h).middle(36.0, 36.0);
            right -= 38.0;
            let touch = p.button(button, 18.0, Id::Folder(index));
            p.glyph(button, *glyph, 15.0, theme::text());
            if touch.hovered {
                hint = Some((button, *title));
            }
        }
        if let Some((button, name)) = hint {
            let width = p.text_width(name, theme::CAPTION) + 22.0;
            let new = p.spring_from(("name", name), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
            let x = (button.center().0 - width / 2.0).min(area.w - width - 8.0);
            let place = rect(x, footer.y - 24.0 + 6.0 * (1.0 - new), width, 26.0);
            p.faded(new, |p| {
                p.fill(place, 8.0, theme::sheet());
                p.stroke(place, 8.0, theme::line());
                p.label(place, name, theme::CAPTION, theme::text(), Align::Center);
            });
        }
    }

    // Doing things.

    fn entry_at(&self, id: Id) -> Option<Entry> {
        let entries = self.entries.borrow();
        let index = match id {
            Id::App(position) => *self.order.borrow().get(position)?,
            Id::Result(position) => match self.rows.borrow().get(position)?.1 {
                Hit::Entry(index) => index,
                _ => return None,
            },
            Id::Pin(position) => {
                let pins = self.tiles();
                let pin = pins.get(position)?;
                let known = entries.iter().find(|entry| entry.launch.eq_ignore_ascii_case(pin));
                return Some(known.cloned().unwrap_or_else(|| Entry {
                    name: pin.clone(),
                    launch: pin.clone(),
                    kind: Kind::App,
                    hidden: false,
                    needs_explorer: false,
                    program: None,
                }));
            }
            _ => return None,
        };
        entries.get(index).cloned()
    }

    fn what_to_start(&self, entry: Entry) -> String {
        match entry.program {
            Some(program) if self.mode == RunMode::Shell => program,
            _ => entry.launch,
        }
    }

    fn open(&self, id: Id) {
        if let Id::Result(index) = id {
            let hit = self.rows.borrow().get(index).map(|(_, hit)| hit.clone());
            return hit.into_iter().for_each(|hit| self.open_hit(hit));
        }
        if let Some(entry) = self.entry_at(id) {
            return self.open_entry(entry);
        }
        match id {
            Id::Recent(index) => {
                let link = self.recent.borrow().get(index).map(|item| item.link.clone());
                if let Some(link) = link {
                    self.start(Start::Open(link));
                }
            }
            Id::Quick(index) => self.start(Start::Open(QUICK[index].3.into())),
            Id::Folder(index) => {
                let key = self.config.borrow().launcher.folders.get(index).cloned();
                let known = FOLDERS.iter().find(|(known, ..)| Some(*known) == key.as_deref());
                if let Some((key, _, _, what)) = known {
                    let files = rs_ui::shell::file_manager().filter(|_| *key == "files");
                    self.start(Start::Open(files.unwrap_or_else(|| (*what).into())));
                }
            }
            _ => {}
        }
    }

    fn click(&self, hwnd: HWND, id: Id) {
        match id {
            Id::AllApps | Id::Back => {
                self.all_apps.set(id == Id::AllApps);
                self.selected.set(None);
                self.scroll.set(0.0);
            }
            Id::Pin(_)
            | Id::Recent(_)
            | Id::App(_)
            | Id::Result(_)
            | Id::Quick(_)
            | Id::Folder(_) => {
                self.open(id);
            }
            Id::Scope(scope) => self.set_scope(scope),
            Id::Deed(deed) => self.act(deed),
            Id::Clear => {
                self.field.set("");
                self.filter();
            }
            Id::Power(power) if power.needs_confirmation() => self.confirming.set(Some(power)),
            Id::Power(power) => self.power(power),
            Id::Confirm => {
                if let Some(power) = self.confirming.take() {
                    self.power(power);
                }
            }
            Id::Cancel => self.confirming.set(None),
            Id::Field | Id::ScrollBar => {}
        }
        request_repaint(hwnd);
    }

    fn power(&self, power: Power) {
        if let Err(error) = power.run() {
            tracing::error!(%error, ?power, "Windows refused");
        }
        self.close();
    }

    fn context_menu(&self, hwnd: HWND, id: Id) {
        const OPEN: u32 = 1;
        const ELEVATED: u32 = 2;
        const FOLDER: u32 = 3;
        const PIN: u32 = 4;
        const TASKBAR: u32 = 5;
        const FIRST: u32 = 6;
        let Some(entry) = self.entry_at(id) else { return };
        let pinned = self.is_pinned(&entry.launch);
        let on_bar = self
            .config
            .borrow()
            .bar
            .pinned
            .as_ref()
            .is_some_and(|pins| pins.iter().any(|pin| pin.eq_ignore_ascii_case(&entry.launch)));
        let is_file = entry.file().is_some();
        let mut items = vec![
            Item::new(OPEN, "Open").glyph('\u{E8A7}'),
            Item::new(ELEVATED, "Run as administrator").glyph('\u{E7EF}').enabled(is_file),
            Item::new(FOLDER, "Open file location").glyph('\u{E838}').enabled(is_file),
            Item::separator(),
        ];
        if let Id::Pin(position) = id
            && !self.finder
        {
            items.push(Item::new(FIRST, "Move to front").glyph('\u{E74A}').enabled(position > 0));
        }
        let (glyph, label) =
            if pinned { ('\u{E77A}', "Unpin from Start") } else { ('\u{E718}', "Pin to Start") };
        items.push(Item::new(PIN, label).glyph(glyph));
        items.push(Item::new(TASKBAR, "Pin to taskbar").glyph('\u{E718}').enabled(!on_bar));
        self.menu_open.set(true);
        let choice = menu::show(items, cursor(), false);
        self.menu_open.set(false);
        match choice {
            Some(OPEN) => self.open_entry(entry),
            Some(ELEVATED) => self.start(Start::Elevated(entry.launch)),
            Some(FOLDER) => self.start(Start::Folder(entry.launch)),
            Some(FIRST) => self.edit_pins(|pins| {
                pins.retain(|pin| *pin != entry.launch);
                pins.insert(0, entry.launch.clone());
            }),
            Some(PIN) => self.toggle_pin(&entry.launch),
            Some(TASKBAR) => {
                self.send(Request::PinToBar(entry.launch));
            }
            // SAFETY: no arguments. Closed by a click elsewhere: that click is also meant for us.
            _ if unsafe { GetForegroundWindow() } != hwnd => return self.close(),
            _ => {}
        }
        request_repaint(hwnd);
    }

    fn is_pinned(&self, launch: &str) -> bool {
        self.pins.borrow().iter().any(|pin| pin.eq_ignore_ascii_case(launch))
    }

    fn toggle_pin(&self, launch: &str) {
        let pinned = self.is_pinned(launch);
        self.edit_pins(|pins| {
            if pinned {
                pins.retain(|pin| !pin.eq_ignore_ascii_case(launch));
            } else {
                pins.push(launch.to_owned());
            }
        });
    }

    fn edit_pins(&self, change: impl FnOnce(&mut Vec<String>)) {
        change(&mut self.pins.borrow_mut());
        self.config.borrow_mut().launcher.pinned = Some(self.pins.borrow().clone());
        pins::save("launcher", &self.pins.borrow());
        self.selected.set(None);
    }

    fn send(&self, request: Request) {
        if let Some(ipc) = self.ipc.get()
            && let Err(error) = ipc.send(request)
        {
            tracing::warn!(%error, "could not reach rs-shell-boot");
        }
    }

    fn key(&self, key: VIRTUAL_KEY, area: Rect) {
        let page = self.page();
        let in_grid = page == Page::Home;
        let columns = if in_grid { self.columns() as i64 } else { 1 };
        let step = match key {
            VK_DOWN => columns,
            VK_UP => -columns,
            VK_RIGHT if in_grid && self.selected.get().is_some() => 1,
            VK_LEFT if in_grid && self.selected.get().is_some() => -1,
            VK_TAB if page == Page::Results || self.finder => {
                return self.set_scope(self.scope.get().next());
            }
            VK_TAB => 1,
            VK_NEXT => 8,
            VK_PRIOR => -8,
            VK_RETURN => {
                if self.confirming.get().is_some() {
                    return;
                }
                let selected = self.selected.get();
                return match (page, selected) {
                    (Page::Results, _) => self.open(Id::Result(selected.unwrap_or(0))),
                    (Page::Home, Some(index)) => self.open(Id::Pin(index)),
                    (Page::AllApps, Some(index)) => self.open(Id::App(index)),
                    _ => {}
                };
            }
            VK_ESCAPE => {
                if self.confirming.take().is_some() {
                } else if page == Page::Results {
                    if self.field.is_empty() {
                        self.scope.set(Scope::All);
                    }
                    self.field.set("");
                    self.filter();
                } else if page == Page::AllApps {
                    self.all_apps.set(false);
                    self.selected.set(None);
                    self.scroll.set(0.0);
                } else {
                    self.close();
                }
                return;
            }
            VK_SHIFT | VK_CONTROL => return,
            _ => {
                if self.field.key(key) == Reaction::Changed {
                    self.filter();
                }
                return;
            }
        };
        let last = self.rows() as i64 - 1;
        if last < 0 {
            return;
        }
        let next = match self.selected.get() {
            // The first result counts as selected from the start.
            None if page == Page::Results => step,
            None => 0,
            Some(selected) => selected as i64 + step,
        };
        self.selected.set(Some(next.clamp(0, last) as usize));
        self.reveal(area);
    }
}

fn two_lines(p: &mut Painter<'_, Id>, area: Rect, title: &str, caption: &str, kind: Type) {
    let half = area.h / 2.0;
    // Pulled together in the middle of a high row.
    let pull = ((area.h - 46.0) / 5.0).max(0.0) + 3.0;
    let upper = Rect { h: half + 2.0, ..area }.offset(0.0, pull);
    p.label(upper, title, kind, theme::text(), Align::Left);
    let lower = Rect { h: half, ..area }.offset(0.0, half - pull);
    p.label(lower, caption, theme::SMALL, theme::faint(), Align::Left);
}

impl View for StartMenu {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        // A new page slides in while it appears.
        let page = self.page();
        let new = p.spring_from(("page", page), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
        let shown = if self.first_page.get() == Some(page) { 1.0 } else { 0.25 + 0.75 * new };
        if new == 1.0 {
            self.first_page.set(None);
        }
        p.faded(shown, |p| match page {
            Page::Home if self.finder => self.draw_search_home(p),
            Page::Home => self.draw_home(p),
            Page::AllApps => self.draw_all_apps(p),
            Page::Results => self.draw_results(p),
        });
        self.draw_field(p);
        if self.finder || page == Page::Results {
            self.draw_scopes(p);
        }
        if !self.finder {
            self.draw_footer(p);
        }
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        let area = window_area(hwnd);
        match input {
            Input::Click { id, button: Button::Left, .. } => self.click(hwnd, id),
            Input::Click { id, button: Button::Right, .. } => self.context_menu(hwnd, id),
            Input::Wheel { notches, .. } => {
                self.scroll_to(self.scroll.get() - notches * 88.0, area);
                request_repaint(hwnd);
            }
            Input::Move { at, held: Some(Id::ScrollBar) }
            | Input::Press { id: Some(Id::ScrollBar), at, .. } => {
                let list = self.list(area);
                let track = Rect { h: self.view_height(area), ..list };
                self.scroll.set(scroll_offset(track, at.1, self.positions().1));
                request_repaint(hwnd);
            }
            Input::Move { at, held: Some(Id::Field) } => {
                let kind = self.field_place(area).1;
                self.field.point(at.0 - self.text_start(), kind, scale_of(hwnd), true);
                request_repaint(hwnd);
            }
            Input::Press { id: Some(Id::Field), at, count, .. } => {
                if count == 2 {
                    self.field.select_all();
                } else {
                    let kind = self.field_place(area).1;
                    self.field.point(at.0 - self.text_start(), kind, scale_of(hwnd), false);
                }
                request_repaint(hwnd);
            }
            // Only where the pointer rests: on its way to the buttons it crosses other rows.
            Input::Hover(id) => {
                let position =
                    if let Some(Id::Result(position)) = id { Some(position) } else { None };
                if self.still.get().is_some_and(|still| still == rs_ui::monitor::cursor()) {
                    self.below.set(position);
                } else {
                    self.rest(hwnd, position);
                }
            }
            Input::Move { held: None, .. }
                if self.still.get().is_some_and(|still| still != rs_ui::monitor::cursor()) =>
            {
                self.still.set(None);
                self.rest(hwnd, self.below.take());
            }
            _ => {}
        }
    }

    fn outside(&self, _: HWND) {
        self.close();
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_KEYDOWN => self.key(VIRTUAL_KEY(w.0 as u16), window_area(hwnd)),
            WM_CHAR => {
                if self.field.character(w.0 as u16) {
                    self.filter();
                }
            }
            // A click anywhere else, or Alt+Tab.
            WM_ACTIVATE => {
                if (w.0 & 0xffff) as u32 == WA_INACTIVE {
                    self.close();
                }
                return None;
            }
            WM_CLOSE => self.close(),
            // SAFETY: no pointers are passed.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            WM_APP_QUIT => {
                self.menu_open.set(false);
                self.close();
            }
            WM_APP_PING => {
                self.send(Request::Pong);
                return Some(LRESULT(0));
            }
            WM_APP_ANSWER => self.take_answers(),
            WM_TIMER if w.0 == REST_TIMER => {
                // SAFETY: our own live window.
                let _ = unsafe { KillTimer(Some(hwnd), REST_TIMER) };
                if let Some(position) = self.resting.take() {
                    self.selected.set(Some(position));
                }
            }
            WM_TIMER if w.0 == HIDE_TIMER => {
                // SAFETY: our own live window.
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            _ => return None,
        }
        request_repaint(hwnd);
        Some(LRESULT(0))
    }
}

pub fn scale_of(hwnd: HWND) -> f32 {
    // SAFETY: the handle is ours and passed by value.
    unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as f32 / 96.0 }
}

fn window_area(hwnd: HWND) -> Rect {
    let RECT { left, top, right, bottom } = content_rect(hwnd);
    let scale = scale_of(hwnd);
    rect(0.0, 0.0, (right - left) as f32 / scale, (bottom - top) as f32 / scale)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Pictures of every page with this computer's own apps, without showing a window:
    /// `RS_PICTURES=folder cargo test -p rs-launcher -- --ignored pictures`
    #[test]
    #[ignore = "needs a folder for the pictures"]
    fn pictures() {
        let folder = std::path::PathBuf::from(std::env::var("RS_PICTURES").unwrap());
        for (scale, finder) in [(1.0, false), (1.0, true), (1.5, true)] {
            let icon = (PIN_ICON * scale) as i32;
            let (menu, inbox, answers) =
                StartMenu::load(Config::default(), RunMode::DryRun, icon, finder);
            let (width, height) = menu.size();
            let place = RECT {
                left: 300,
                top: 100,
                right: 300 + (width * scale) as i32,
                bottom: 100 + (height * scale) as i32,
            };
            let options = ViewOptions::popup("rs-launcher-test", place, scale).round(34.0);
            let window = ViewWindow::create(&options, Rc::clone(&menu)).unwrap();
            let hwnd = window.hwnd();
            menu.hwnd.set(hwnd);
            let searcher = Searcher::start(hwnd, WM_APP_ANSWER, answers.clone()).unwrap();
            assert!(menu.searcher.set(searcher).is_ok());
            worker::start(hwnd, WM_APP_ANSWER, inbox, answers).unwrap();
            menu.request(Job::Scan);
            let settle = |rounds: u32| {
                for _ in 0..rounds {
                    window.snapshot().unwrap();
                    std::thread::sleep(Duration::from_millis(60));
                    menu.take_answers();
                }
            };
            settle(40);
            let save = |name: &str| {
                let file = folder.join(format!("{name}-{finder}-{scale}.bmp"));
                window.save_picture(&file).unwrap();
            };
            save("home");
            for (_, scope) in Scope::ALL.into_iter().map(|(scope, name)| (name, scope)).skip(1) {
                menu.set_scope(scope);
                settle(25);
                assert_eq!(menu.page(), Page::Results);
                save(&format!("scope-{scope:?}"));
            }
            menu.set_scope(Scope::All);
            assert_eq!(menu.page(), Page::Home);
            for query in ["sound", "de", "12*(3+4)", "how to cook rice"] {
                menu.field.set(query);
                menu.filter();
                settle(25);
                save(&query.replace('*', "x").replace(' ', "-"));
            }
        }
    }

    #[test]
    fn rows_that_come_below_a_resting_pointer_are_not_chosen() {
        let (menu, _inbox, _answers) =
            StartMenu::load(Config::default(), RunMode::DryRun, 32, false);
        let place = RECT { left: 0, top: 0, right: 600, bottom: 500 };
        let options = ViewOptions::popup("rs-launcher-still", place, 1.0);
        let window = ViewWindow::create(&options, Rc::clone(&menu)).unwrap();
        let hwnd = window.hwnd();
        menu.field.set("zebra");
        menu.filter();
        menu.input(hwnd, Input::Hover(Some(Id::Result(1))));
        assert_eq!((menu.resting.get(), menu.below.get()), (None, Some(1)));
        // As if somebody had moved it since.
        menu.still.set(Some(POINT { x: -9, y: -9 }));
        menu.input(hwnd, Input::Move { at: (5.0, 5.0), held: None });
        assert_eq!((menu.resting.get(), menu.below.get()), (Some(1), None));
        menu.input(hwnd, Input::Hover(Some(Id::Result(2))));
        assert_eq!(menu.resting.get(), Some(2));
    }

    #[test]
    fn apps_are_sorted_with_symbols_first() {
        let entry = |name: &str, hidden| Entry {
            name: name.into(),
            launch: name.into(),
            kind: Kind::App,
            hidden,
            needs_explorer: false,
            program: None,
        };
        let entries =
            [entry("steam", false), entry("7-Zip", false), entry("Brave", false), entry("X", true)];
        assert_eq!(alphabetical(&entries), [1, 2, 0]);
        assert_eq!([heading("steam"), heading("7-Zip"), heading("متجر")], ['S', '#', 'م']);
    }
}
