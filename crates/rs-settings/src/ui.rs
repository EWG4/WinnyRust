//! The window: pages on the left, the rows of one page on the right, and questions above both.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::{Arc, mpsc::Receiver},
    time::{Duration, Instant},
};

use anyhow::Context;
use rs_ipc::config::{Config, Design};
use rs_ui::{
    field::{Field, Reaction, ctrl_down},
    frame::{self, Control as Button3},
    geometry::{Color, Rect, rect},
    glass::Edge,
    image::{Icon, Image},
    menu::{self, Item},
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter, scroll_offset},
    programs, theme,
    view::{Button, Input, View, ViewOptions, ViewWindow, content_size, fade, request_repaint},
    window::run_message_loop,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        UI::{
            Input::KeyboardAndMouse::{
                VIRTUAL_KEY, VK_BACK, VK_DOWN, VK_ESCAPE, VK_F, VK_F5, VK_NEXT, VK_PRIOR,
                VK_RETURN, VK_TAB, VK_UP,
            },
            WindowsAndMessaging::{
                FindWindowW, KillTimer, PostMessageW, PostQuitMessage, SW_RESTORE, SW_SHOW,
                SetForegroundWindow, SetTimer, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP,
                WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_NCCALCSIZE, WM_NCHITTEST, WM_SIZE,
                WM_TIMER, WS_EX_APPWINDOW,
            },
        },
    },
    core::{PCWSTR, w},
};

use crate::{
    index::{self, Hit},
    model::{
        Act, After, Answer as Reply, Change, Control, Look, PAGES, Page, Place, Question, Row,
    },
    worker::{Answer, Picture, Worker},
};

const WM_APP_ANSWER: u32 = WM_APP + 1;
/// From another copy of this program, with the number of the page and 1 added.
const WM_APP_PAGE: u32 = WM_APP + 2;
const COUNTDOWN: usize = 1;
const NOTICE: usize = 2;
const MARK: usize = 3;
/// Turns what shows that something is being done.
const SPIN: usize = 4;
/// Says that a page takes longer.
const SLOW: usize = 5;
const MARK_TIME: u32 = 1800;
const NOTICE_TIME: u32 = 5000;

const SIZE: (f32, f32) = (1040.0, 740.0);
const TITLE_BAR: f32 = 52.0;
const SIDEBAR: f32 = 252.0;
const PLACE: f32 = 40.0;
const ROW: f32 = 64.0;
const GAP: f32 = 6.0;
const GROUP: f32 = 38.0;
const TILE: (f32, f32) = (150.0, 90.0);
/// The name below a small picture.
const CAPTION: f32 = 20.0;
/// Longer lists open in a window with a search box.
const MENU: usize = 14;
/// Pages with more rows than this can be filtered.
const MANY: usize = 16;
const OPTION: f32 = 38.0;
const HIT: f32 = 56.0;
const SLIDER: f32 = 210.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Window(Button3),
    Find,
    Filter,
    Page(Page),
    Back,
    /// A step of the way above the title.
    Crumb(usize),
    /// Something the search has found.
    Hit(usize),
    Row(usize),
    Slider(usize),
    Swatch(usize, usize),
    Tile(usize, usize),
    ScrollBar,
    /// Everything behind a question.
    Shade,
    Panel,
    Yes,
    No,
    Text,
    Choice(usize),
    PanelBar,
    /// The parts of the color picker.
    Square,
    Hue,
    Paint(usize),
    Default,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    None,
    Find,
    Filter,
}

/// What covers the page until it is answered.
enum Panel {
    Question(Question, Option<Instant>),
    Text {
        title: String,
        hint: String,
        reply: Reply,
    },
    List {
        title: String,
        options: Vec<String>,
        current: usize,
        act: Act,
    },
    /// `before` is what to go back to: a color of the user, or the default.
    Color {
        title: String,
        act: Act,
        before: Option<u32>,
        start: u32,
    },
}

pub struct Settings {
    place: RefCell<Place>,
    /// Where one came from, with the scroll position.
    back: RefCell<Vec<(Place, f32)>>,
    /// Everything that can be found, once somebody looks for something.
    index: RefCell<Vec<Hit>>,
    indexing: Cell<bool>,
    hits: RefCell<Vec<Hit>>,
    chosen_hit: Cell<usize>,
    rows: RefCell<Vec<Row>>,
    /// Instead of the usual title of the page.
    title: RefCell<Option<String>>,
    loading: Cell<bool>,
    scroll: Cell<f32>,
    find: Field,
    filter: Field,
    focus: Cell<Focus>,
    panel: RefCell<Option<Panel>>,
    /// The text in a question, or the search in a long list.
    panel_field: Field,
    panel_scroll: Cell<f32>,
    panel_chosen: Cell<usize>,
    notice: RefCell<Option<String>>,
    /// The title of a row to scroll to, and the row that lights up for a moment.
    wanted: RefCell<Option<String>>,
    marked: Cell<Option<usize>>,
    /// The row whose action is running.
    busy: Cell<Option<usize>>,
    busy_since: Cell<Instant>,
    /// Counts pages that have arrived, so that the rows of each one come in.
    arrival: Cell<u32>,
    /// When the page was asked for.
    asked: Cell<Instant>,
    /// A slider in the hand.
    sliding: Cell<Option<(usize, f32)>>,
    /// Windows has not finished with the last position yet, and the next one.
    slider_busy: Cell<bool>,
    slider_next: RefCell<Option<(Act, Change)>>,
    /// Hue, saturation and brightness of the color in the picker, 0 to 1.
    picked: Cell<Hsv>,
    /// The square and the strip of the picker, for the hue they were painted with.
    spectrum: RefCell<Option<(u32, Image, Image)>>,
    pictures: RefCell<HashMap<String, Option<Icon>>>,
    title_zones: RefCell<Vec<Rect>>,
    worker: OnceCell<Worker>,
    answers: OnceCell<Receiver<Answer>>,
    hwnd: Cell<HWND>,
}

/// Brings a running copy to the front.
pub fn show_running(page: Option<Page>) -> bool {
    // SAFETY: static strings; handles are passed by value.
    unsafe {
        let Ok(other) = FindWindowW(w!("rs-settings"), PCWSTR::null()) else { return false };
        let number = page.and_then(|page| PAGES.iter().position(|about| about.page == page));
        let number = number.map_or(0, |index| index + 1);
        let _ = SetForegroundWindow(other);
        PostMessageW(Some(other), WM_APP_PAGE, WPARAM(number), LPARAM(0)).is_ok()
    }
}

pub fn run(config: &Config, page: Page) -> anyhow::Result<()> {
    theme::apply(&config.ui);
    let screen = Screen::at(cursor());
    let work = screen.work;
    let width = screen.px(SIZE.0).min(work.right - work.left);
    let height = screen.px(SIZE.1).min(work.bottom - work.top);
    let left = work.left + (work.right - work.left - width) / 2;
    let top = work.top + (work.bottom - work.top - height) / 2;
    let options = ViewOptions {
        class: "rs-settings",
        title: "Settings",
        rect: RECT { left, top, right: left + width, bottom: top + height },
        scale: screen.scale,
        style: frame::STYLE,
        ex_style: WS_EX_APPWINDOW,
        edge: Edge::Window,
    };
    let settings = Rc::new(Settings::new(page));
    let window = ViewWindow::create(&options, Rc::clone(&settings))
        .context("could not create the window")?;
    let hwnd = window.hwnd();
    settings.attach(hwnd)?;
    programs::dress(hwnd, "settings");
    window.animate_in(false);
    // SAFETY: our own live window.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    run_message_loop().context("the message loop failed")?;
    Ok(())
}

/// An arc that turns, growing and shrinking on its way.
fn draw_spinner(p: &mut Painter<'_, Id>, area: Rect, seconds: f32) {
    const PARTS: usize = 26;
    let (x, y) = area.center();
    let turn = seconds * 5.2;
    let length = 1.2 + 1.7 * (0.5 - 0.5 * (seconds * 3.1).cos());
    let point = |part: usize| {
        let angle = turn + length * part as f32 / PARTS as f32;
        (x + 9.0 * angle.cos(), y + 9.0 * angle.sin())
    };
    for part in 0..PARTS {
        p.line(point(part), point(part + 1), 2.4, theme::accent());
    }
}

fn row_height(row: &Row, width: f32) -> f32 {
    match &row.control {
        Control::Gallery(list, _) => {
            let columns = tile_columns(width);
            list.len().div_ceil(columns) as f32 * (TILE.1 + 12.0) + 20.0
        }
        Control::Looks(list, _) => {
            let columns = tile_columns(width);
            list.len().div_ceil(columns) as f32 * (TILE.1 + CAPTION + 10.0) + 18.0
        }
        _ => ROW,
    }
}

fn tile_columns(width: f32) -> usize {
    (((width - 24.0) / (TILE.0 + 12.0)) as usize).max(1)
}

impl Settings {
    fn new(page: Page) -> Self {
        Self {
            place: RefCell::new(page.into()),
            back: RefCell::default(),
            index: RefCell::default(),
            indexing: Cell::new(false),
            hits: RefCell::default(),
            chosen_hit: Cell::new(0),
            rows: RefCell::default(),
            title: RefCell::default(),
            loading: Cell::new(true),
            scroll: Cell::new(0.0),
            find: Field::default(),
            filter: Field::default(),
            focus: Cell::new(Focus::None),
            panel: RefCell::default(),
            panel_field: Field::default(),
            panel_scroll: Cell::new(0.0),
            panel_chosen: Cell::new(0),
            notice: RefCell::default(),
            wanted: RefCell::default(),
            marked: Cell::new(None),
            busy: Cell::new(None),
            busy_since: Cell::new(Instant::now()),
            arrival: Cell::new(0),
            asked: Cell::new(Instant::now()),
            sliding: Cell::new(None),
            slider_busy: Cell::new(false),
            slider_next: RefCell::default(),
            picked: Cell::default(),
            spectrum: RefCell::default(),
            pictures: RefCell::default(),
            title_zones: RefCell::default(),
            worker: OnceCell::new(),
            answers: OnceCell::new(),
            hwnd: Cell::default(),
        }
    }

    fn attach(&self, hwnd: HWND) -> std::io::Result<()> {
        self.hwnd.set(hwnd);
        let (worker, answers) = Worker::start(hwnd, WM_APP_ANSWER)?;
        worker.load(self.place.borrow().clone());
        let _ = self.worker.set(worker);
        let _ = self.answers.set(answers);
        Ok(())
    }

    fn repaint(&self) {
        request_repaint(self.hwnd.get());
    }

    fn area(&self) -> Rect {
        let (width, height) = content_size(self.hwnd.get());
        let scale = frame::scale(self.hwnd.get());
        rect(0.0, 0.0, width as f32 / scale, height as f32 / scale)
    }

    fn page(&self) -> Page {
        self.place.borrow().page
    }

    fn go(&self, place: Place) {
        if !self.find.is_empty() {
            self.find.set("");
            self.look();
        }
        if *self.place.borrow() != place {
            let from = self.place.replace(place);
            self.back.borrow_mut().push((from, self.scroll.get()));
            self.turn_page(0.0);
        }
        self.reload();
    }

    fn go_back(&self) {
        let Some((place, scroll)) = self.back.borrow_mut().pop() else { return };
        self.place.replace(place);
        self.turn_page(scroll);
        self.reload();
    }

    fn turn_page(&self, scroll: f32) {
        self.rows.borrow_mut().clear();
        self.loading.set(true);
        self.asked.set(Instant::now());
        // SAFETY: our own live window; no callback is passed.
        unsafe { SetTimer(Some(self.hwnd.get()), SLOW, 420, None) };
        self.scroll.set(scroll);
        self.filter.set("");
        self.busy.set(None);
    }

    /// Finds what was typed on every page.
    fn look(&self) {
        if !self.find.is_empty()
            && !self.indexing.replace(true)
            && let Some(worker) = self.worker.get()
        {
            self.index.replace(index::load());
            worker.index();
        }
        let hits = index::search(&self.index.borrow(), &self.find.text());
        self.hits.replace(hits);
        self.chosen_hit.set(0);
        self.scroll.set(0.0);
        self.repaint();
    }

    fn is_searching(&self) -> bool {
        !self.find.text().trim().is_empty()
    }

    fn open_hit(&self, index: usize) {
        let hit = self.hits.borrow().get(index).cloned();
        if let Some(hit) = hit {
            self.go(hit.page.into());
            self.wanted.replace(hit.row);
        }
    }

    /// Shows the row that was searched for, once the page is there.
    fn reveal_wanted(&self) {
        let Some(title) = self.wanted.take() else { return };
        let index = self.rows.borrow().iter().position(|row| row.title == title);
        let Some(index) = index else { return };
        let list = self.list(self.area());
        if let Some(Some((top, _))) = self.places(list.w).0.get(index) {
            self.scroll_to(top - list.h / 3.0);
        }
        self.marked.set(Some(index));
        // SAFETY: our own live window; no callback is passed.
        unsafe { SetTimer(Some(self.hwnd.get()), MARK, MARK_TIME, None) };
    }

    fn reload(&self) {
        if let Some(worker) = self.worker.get() {
            worker.load(self.place.borrow().clone());
        }
    }

    fn tell(&self, text: String) {
        self.notice.replace(Some(text));
        // SAFETY: our own live window; no callback is passed.
        unsafe { SetTimer(Some(self.hwnd.get()), NOTICE, NOTICE_TIME, None) };
    }

    // Layout.

    /// The rows, between the title of the page and the bottom.
    fn list(&self, area: Rect) -> Rect {
        let top = TITLE_BAR + 62.0;
        rect(SIDEBAR + 16.0, top, area.w - SIDEBAR - 32.0, area.h - top - 12.0)
    }

    fn can_filter(&self) -> bool {
        self.rows.borrow().len() > MANY
    }

    fn is_shown(&self, row: &Row) -> bool {
        let words = self.filter.text().to_lowercase();
        let text = format!("{} {}", row.title, row.about).to_lowercase();
        words.split_whitespace().all(|word| text.contains(word))
    }

    /// Where each row is before scrolling, as top and height, and the total height. Rows that
    /// do not fit the filter have none.
    fn places(&self, width: f32) -> (Vec<Option<(f32, f32)>>, f32) {
        let mut y = 0.0;
        // A title waits until the first row of its group that is shown.
        let mut title = false;
        let places = self
            .rows
            .borrow()
            .iter()
            .map(|row| {
                title |= row.group.is_some();
                if !self.is_shown(row) {
                    return None;
                }
                if std::mem::take(&mut title) {
                    y += GROUP;
                }
                let place = (y, row_height(row, width));
                y += place.1 + GAP;
                Some(place)
            })
            .collect();
        (places, y)
    }

    fn content_height(&self, list: Rect) -> f32 {
        if self.is_searching() {
            self.hits.borrow().len() as f32 * HIT
        } else {
            self.places(list.w).1
        }
    }

    fn scroll_to(&self, offset: f32) {
        let list = self.list(self.area());
        let limit = (self.content_height(list) - list.h).max(0.0);
        self.scroll.set(offset.clamp(0.0, limit));
        self.repaint();
    }

    fn picture(&self, file: &str, preview: Option<u32>) -> Option<Icon> {
        if let Some(known) = self.pictures.borrow().get(file) {
            return known.clone();
        }
        self.pictures.borrow_mut().insert(file.to_owned(), None);
        if let Some(worker) = self.worker.get() {
            worker.picture(match preview {
                Some(size) => Picture::Preview(file.to_owned(), size),
                None => Picture::Icon(file.to_owned()),
            });
        }
        None
    }

    // Drawing.

    fn draw_box(
        &self,
        p: &mut Painter<'_, Id>,
        area: Rect,
        field: &Field,
        hint: &str,
        id: Id,
        focused: bool,
    ) {
        p.zone(area, id);
        p.well(area, area.h / 2.0, 0.20);
        p.glass(area, area.h / 2.0, 0.6);
        if focused {
            p.stroke(area, area.h / 2.0, theme::accent().alpha(0.7));
        }
        p.glyph(rect(area.x + 6.0, area.y, 30.0, area.h), '\u{E721}', 13.0, theme::muted());
        let text = area.skip_left(38.0).skip_right(14.0);
        field.draw(p, text, theme::BODY, hint, focused);
    }

    fn draw_sidebar(&self, p: &mut Painter<'_, Id>, area: Rect) {
        let find = rect(16.0, TITLE_BAR + 4.0, SIDEBAR - 24.0, 36.0);
        let focused = self.focus.get() == Focus::Find;
        self.draw_box(p, find, &self.find, "Find a setting", Id::Find, focused);
        let pages: Vec<Page> = Page::top().collect();
        let top = self.page().path()[0];
        let place = |index: usize| {
            rect(12.0, find.bottom() + 12.0 + index as f32 * (PLACE + 2.0), SIDEBAR - 16.0, PLACE)
        };
        if let Some(index) = pages.iter().position(|page| *page == top) {
            let mark = p.glide("page", place(index));
            p.glass(mark, 14.0, 1.0);
            p.fill(rect(mark.x + 4.0, mark.center().1 - 9.0, 3.0, 18.0), 1.5, theme::accent());
        }
        for (index, page) in pages.iter().enumerate() {
            let row = place(index);
            if row.bottom() > area.h - 6.0 {
                break;
            }
            let about = page.about();
            let touch = p.button(row, 14.0, Id::Page(*page));
            let lift = f32::from(touch.hovered) - f32::from(touch.pressed);
            let lift = p.spring(("lift", page), lift, Feel::BOUNCY);
            let picture = rect(row.x + 14.0, row.y, 26.0, row.h);
            p.glyph(picture, about.glyph, 18.0 * (1.0 + 0.08 * lift), theme::accent());
            let color = if *page == top { theme::text() } else { theme::muted() };
            p.label(row.skip_left(52.0), about.title, theme::BODY, color, Align::Left);
        }
    }

    fn draw_page(&self, p: &mut Painter<'_, Id>, area: Rect) {
        if self.is_searching() {
            return self.draw_hits(p, area);
        }
        let place = self.place.borrow().clone();
        let list = self.list(area);
        self.draw_head(p, list);
        if self.can_filter() {
            let place = rect(list.right() - 236.0, TITLE_BAR + 8.0, 230.0, 36.0);
            let focused = self.focus.get() == Focus::Filter;
            self.draw_box(p, place, &self.filter, "Filter this page", Id::Filter, focused);
        }
        let rows = self.rows.borrow();
        if rows.is_empty() {
            // Most pages are there before anybody could read this.
            let quick = self.asked.get().elapsed().as_millis() < 400;
            let text = match (self.loading.get(), quick) {
                (true, true) => "",
                (true, false) => "Reading...",
                _ => "Nothing here",
            };
            p.label(list, text, theme::BODY, theme::faint(), Align::Center);
            return;
        }
        let (places, total) = self.places(list.w);
        let scroll = p.spring(("scroll", &place), self.scroll.get(), Feel::SNAPPY);
        let arrival = self.arrival.get();
        p.clipped(list, |p| {
            let mut shown = 0;
            let mut title = None;
            for (index, row) in rows.iter().enumerate() {
                title = row.group.or(title);
                let Some((top, height)) = places[index] else { continue };
                let place = rect(list.x, list.y + top - scroll, list.w - 12.0, height);
                if place.bottom() < list.y || place.y - GROUP > list.bottom() {
                    title = None;
                    continue;
                }
                // One after the other from the right. What is new on a page that is there
                // already comes in the same way.
                let late = 0.16 * (shown as f32).min(9.0);
                shown += 1;
                let key = ("row", arrival, &row.title);
                let new = p.spring_from(key, -late, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
                let place = place.offset(46.0 * (1.0 - new) * (1.0 - new), 0.0);
                p.faded(new, |p| {
                    if let Some(title) = title.take() {
                        let y = place.y - GROUP + 6.0;
                        let head = rect(place.x + 6.0, y, place.w, GROUP - 8.0);
                        p.label(head, title, theme::STRONG, theme::muted(), Align::Left);
                    }
                    self.draw_row(p, index, row, place);
                });
            }
        });
        p.scroll_bar(list.offset(8.0, 0.0), scroll, total, Id::ScrollBar);
        if total == 0.0 {
            p.label(list, "Nothing found", theme::BODY, theme::faint(), Align::Center);
        }
    }

    /// The way to this page, and its name.
    fn draw_head(&self, p: &mut Painter<'_, Id>, list: Rect) {
        let page = self.page();
        let mut x = list.x + 4.0;
        if !self.back.borrow().is_empty() {
            let back = rect(x - 4.0, TITLE_BAR + 8.0, 36.0, 36.0);
            p.button(back, 18.0, Id::Back);
            p.glyph(back, '\u{E72B}', 14.0, theme::text());
            x += 42.0;
        }
        let line = rect(x, TITLE_BAR + 2.0, list.right() - 250.0 - x, 46.0);
        let path = page.path();
        let small = path.len() > 1;
        let kind = if small { theme::SUBTITLE } else { theme::TITLE };
        // The last name matters most, so what comes before it gives way.
        let end = self.title.borrow().clone();
        let end = end.as_deref().unwrap_or(page.about().title);
        let mut most = line.w - p.text_width(end, kind).ceil() - 4.0;
        let count = (path.len() - 1).max(1) as f32;
        most = ((most - count * 28.0) / count).max(28.0);
        for (index, step) in path.iter().enumerate() {
            let last = index + 1 == path.len();
            // A page about one of many shows which one.
            let own = self.title.borrow();
            let title = match &*own {
                Some(title) if last => title.as_str(),
                _ => step.about().title,
            };
            let width = p.text_width(title, kind).ceil();
            let width = if last { width } else { width.min(most) };
            let place = Rect { x, w: (width + 2.0).min((line.right() - x).max(40.0)), ..line };
            if last {
                p.label(place, title, kind, theme::text(), Align::Left);
            } else {
                let touch = p.button(place.middle(place.w + 12.0, 32.0), 12.0, Id::Crumb(index));
                let color = if touch.hovered { theme::text() } else { theme::faint() };
                p.label(place, title, kind, color, Align::Left);
                let arrow = rect(place.right() + 6.0, line.y, 16.0, line.h);
                p.glyph(arrow, '\u{E76C}', 10.0, theme::faint());
            }
            x = place.right() + 28.0;
        }
    }

    /// What the search has found, on all pages.
    fn draw_hits(&self, p: &mut Painter<'_, Id>, area: Rect) {
        let list = self.list(area);
        let head = rect(list.x + 4.0, TITLE_BAR + 2.0, list.w, 46.0);
        p.label(head, "Search results", theme::TITLE, theme::text(), Align::Left);
        let hits = self.hits.borrow();
        if hits.is_empty() {
            let text = if self.index.borrow().is_empty() { "Looking..." } else { "Nothing found" };
            p.label(list, text, theme::BODY, theme::faint(), Align::Center);
            return;
        }
        let scroll = p.spring("hits", self.scroll.get(), Feel::SNAPPY);
        p.clipped(list, |p| {
            for (index, hit) in hits.iter().enumerate() {
                let y = list.y + index as f32 * HIT - scroll;
                let row = rect(list.x, y, list.w - 12.0, HIT - 4.0);
                if row.bottom() < list.y || row.y > list.bottom() {
                    continue;
                }
                p.card(row, 16.0);
                p.button(row, 16.0, Id::Hit(index));
                if index == self.chosen_hit.get() {
                    p.glass(row, 16.0, 1.0);
                }
                let about = hit.page.about();
                let tile = rect(row.x + 14.0, row.y, 28.0, row.h).middle(28.0, 28.0);
                p.glyph(tile, about.glyph, 18.0, theme::accent());
                let text = row.skip_left(56.0).skip_right(12.0);
                let title = hit.row.as_deref().unwrap_or(about.title);
                let upper = Rect { h: 24.0, ..text }.offset(0.0, 5.0);
                p.label(upper, title, theme::BODY, theme::text(), Align::Left);
                let lower = Rect { h: 18.0, ..text }.offset(0.0, 28.0);
                let path: Vec<&str> =
                    hit.page.path().iter().map(|page| page.about().title).collect();
                p.label(lower, &path.join("  >  "), theme::CAPTION, theme::faint(), Align::Left);
            }
        });
        p.scroll_bar(list.offset(8.0, 0.0), scroll, hits.len() as f32 * HIT, Id::ScrollBar);
    }

    fn draw_row(&self, p: &mut Painter<'_, Id>, index: usize, row: &Row, place: Rect) {
        p.card(place, 17.0);
        let mark = f32::from(self.marked.get() == Some(index));
        let mark = p.spring(("mark", index), mark, Feel::SMOOTH).clamp(0.0, 1.0);
        if mark > 0.01 {
            p.stroke(place, 17.0, theme::accent().alpha(mark));
        }
        if let Control::Gallery(list, current) = &row.control {
            return self.draw_gallery(p, index, place, list, *current);
        }
        if let Control::Looks(list, current) = &row.control {
            return self.draw_looks(p, index, place, list, *current);
        }
        let whole = matches!(
            row.control,
            Control::Arrow
                | Control::Go(_)
                | Control::Choice(..)
                | Control::Switch(_)
                | Control::Color(..)
        );
        if whole {
            p.button(place, 17.0, Id::Row(index));
        }
        let picture = rect(place.x + 18.0, place.y, 28.0, place.h);
        match row.icon.as_deref().map(|file| self.picture(file, None)) {
            Some(Some(icon)) => p.icon(picture.middle(28.0, 28.0), &icon, 1.0),
            _ => p.glyph(picture, row.glyph, 18.0, theme::accent()),
        }
        let used = self.draw_control(p, index, row, place);
        let text = rect(place.x + 62.0, place.y, place.w - 62.0 - used - 14.0, place.h);
        if row.about.is_empty() {
            p.label(text, &row.title, theme::BODY, theme::text(), Align::Left);
        } else {
            let upper = Rect { h: 24.0, ..text }.offset(0.0, 10.0);
            p.label(upper, &row.title, theme::BODY, theme::text(), Align::Left);
            let lower = Rect { h: 18.0, ..text }.offset(0.0, 33.0);
            p.label(lower, &row.about, theme::CAPTION, theme::faint(), Align::Left);
        }
    }

    /// Returns how much room it took on the right.
    fn draw_control(&self, p: &mut Painter<'_, Id>, index: usize, row: &Row, place: Rect) -> f32 {
        let right = place.right() - 18.0;
        let half = place.w * 0.5;
        if self.busy.get() == Some(index) {
            let area = rect(right - 44.0, place.y, 44.0, place.h);
            draw_spinner(p, area, self.busy_since.get().elapsed().as_secs_f32());
            return 62.0;
        }
        if row.admin {
            // The shield Windows puts on what needs permission.
            let shield = rect(place.x + 34.0, place.center().1 + 2.0, 14.0, 14.0);
            p.glyph(shield, '\u{EA18}', 9.0, theme::attention());
        }
        match &row.control {
            Control::None | Control::Gallery(..) | Control::Looks(..) => 18.0,
            Control::Color(color, own) => {
                let chip = rect(right - 44.0, place.y, 44.0, place.h).middle(44.0, 26.0);
                p.fill(chip, 8.0, Color::rgb(*color));
                p.stroke(chip, 8.0, theme::faint());
                let text = rect(chip.x - 92.0, place.y, 80.0, place.h);
                let shade = if *own { theme::text() } else { theme::faint() };
                p.label(text, &hex(*color), theme::CAPTION, shade, Align::Right);
                160.0
            }
            Control::Text(text) => {
                let width = (p.text_width(text, theme::BODY) + 2.0).min(half);
                let area = rect(right - width, place.y, width, place.h);
                p.label(area, text, theme::BODY, theme::muted(), Align::Right);
                width + 18.0
            }
            Control::Switch(on) => {
                let area = rect(right - 42.0, place.y, 42.0, place.h);
                p.switch(area, *on, Id::Row(index));
                66.0
            }
            Control::Choice(options, current) => {
                let text = options.get(*current).map_or("Choose", String::as_str);
                let width = (p.text_width(text, theme::BODY) + 48.0).min(half);
                let chip = rect(right - width, place.y, width, place.h).middle(width, 34.0);
                p.card(chip, 12.0);
                let label = chip.skip_left(14.0).skip_right(30.0);
                p.label(label, text, theme::BODY, theme::text(), Align::Left);
                let arrow = rect(chip.right() - 28.0, chip.y, 20.0, chip.h);
                p.glyph(arrow, '\u{E70D}', 9.0, theme::muted());
                width + 18.0
            }
            Control::Slider(level, say) => {
                let level = self
                    .sliding
                    .get()
                    .filter(|(sliding, _)| *sliding == index)
                    .map_or(*level, |(_, level)| level);
                let track = slider_track(place);
                let touch = p.zone(track.inset(-8.0, -14.0), Id::Slider(index));
                let line = rect(track.x, track.center().1 - 2.0, track.w, 4.0);
                p.fill(line, 2.0, theme::piece());
                p.fill(Rect { w: line.w * level, ..line }, 2.0, theme::accent());
                let big = touch.hovered || p.is_held(&Id::Slider(index));
                let size = p.spring(("knob", index), if big { 20.0 } else { 16.0 }, Feel::BOUNCY);
                let knob = rect(line.x + line.w * level - 10.0, place.y, 20.0, place.h);
                p.knob(knob.middle(size, size), f32::from(big));
                let text = rect(track.x - 76.0, place.y, 62.0, place.h);
                p.label(text, &say(level), theme::BODY, theme::muted(), Align::Right);
                SLIDER + 96.0
            }
            Control::Arrow => {
                let area = rect(right - 16.0, place.y, 16.0, place.h);
                p.glyph(area, '\u{E8A7}', 13.0, theme::muted());
                40.0
            }
            Control::Go(_) => {
                let area = rect(right - 16.0, place.y, 16.0, place.h);
                p.glyph(area, '\u{E76C}', 11.0, theme::muted());
                40.0
            }
            Control::Button(label) => {
                let width = p.text_width(label, theme::BODY) + 32.0;
                let area = rect(right - width, place.y, width, place.h).middle(width, 34.0);
                p.raised(area, 12.0, 0.8);
                p.button(area, 12.0, Id::Row(index));
                p.label(area, label, theme::BODY, theme::text(), Align::Center);
                width + 18.0
            }
            Control::Meter(level) => {
                let area = rect(right - SLIDER, place.center().1 - 4.0, SLIDER, 8.0);
                p.fill(area, 4.0, theme::piece());
                let shown = p.spring_from(("meter", index), 0.0, *level, Feel::SMOOTH);
                let full = *level > 0.9 && row.glyph == '\u{EDA2}';
                let color = if full { theme::attention() } else { theme::accent() };
                p.fill(Rect { w: (area.w * shown).max(8.0), ..area }, 4.0, color);
                SLIDER + 24.0
            }
            Control::Swatches(colors, current) => {
                let step = 30.0;
                let left = right - colors.len() as f32 * step + 4.0;
                for (at, color) in colors.iter().enumerate() {
                    let spot = rect(left + at as f32 * step, place.y, 26.0, place.h);
                    let touch = p.zone(spot, Id::Swatch(index, at));
                    let size = if touch.hovered { 25.0 } else { 22.0 };
                    let size = p.spring(("swatch", at), size, Feel::BOUNCY);
                    let dot = spot.middle(size, size);
                    p.fill(dot, size / 2.0, Color::rgb(*color));
                    if at == *current {
                        p.glyph(dot, '\u{E73E}', 11.0, Color::rgb(0x101014));
                        p.stroke(dot.inset(-3.0, -3.0), size / 2.0 + 3.0, theme::text());
                    }
                }
                colors.len() as f32 * step + 18.0
            }
        }
    }

    /// Small windows that show a design and its colors.
    fn draw_looks(
        &self,
        p: &mut Painter<'_, Id>,
        index: usize,
        place: Rect,
        list: &[Look],
        current: usize,
    ) {
        let columns = tile_columns(place.w + 12.0);
        let width = (place.w - 24.0 + 12.0) / columns as f32;
        for (at, look) in list.iter().enumerate() {
            let x = place.x + 12.0 + (at % columns) as f32 * width;
            let y = place.y + 14.0 + (at / columns) as f32 * (TILE.1 + CAPTION + 10.0);
            let tile = rect(x, y, width - 12.0, TILE.1);
            let touch = p.zone(Rect { h: TILE.1 + CAPTION, ..tile }, Id::Tile(index, at));
            draw_look(p, tile, look);
            let chosen = at == current;
            if chosen || touch.hovered {
                let color = if chosen { theme::accent() } else { theme::muted() };
                p.stroke(tile.inset(-2.0, -2.0), 8.0, color);
            }
            let name = rect(tile.x, tile.bottom() + 3.0, tile.w, CAPTION);
            let color = if chosen { theme::text() } else { theme::muted() };
            p.label(name, look.title, theme::CAPTION, color, Align::Center);
        }
    }

    fn draw_gallery(
        &self,
        p: &mut Painter<'_, Id>,
        index: usize,
        place: Rect,
        list: &[String],
        current: Option<usize>,
    ) {
        let columns = tile_columns(place.w + 12.0);
        let width = (place.w - 24.0 + 12.0) / columns as f32;
        for (at, file) in list.iter().enumerate() {
            let x = place.x + 12.0 + (at % columns) as f32 * width;
            let y = place.y + 14.0 + (at / columns) as f32 * (TILE.1 + 12.0);
            let tile = rect(x, y, width - 12.0, TILE.1);
            let touch = p.zone(tile, Id::Tile(index, at));
            p.well(tile, 8.0, 0.25);
            let size = (TILE.0 * 2.0) as u32;
            if let Some(icon) = self.picture(file, Some(size)) {
                // As wide as it fits, whatever its shape is.
                let (w, h) = (icon.image.width as f32, icon.image.height as f32);
                let zoom = (tile.w / w).min(tile.h / h);
                let longest = w.max(h) * zoom;
                p.icon(tile.middle(longest, longest), &icon, 1.0);
            }
            if current == Some(at) || touch.hovered {
                let color = if current == Some(at) { theme::accent() } else { theme::muted() };
                p.stroke(tile.inset(-2.0, -2.0), 8.0, color);
            }
        }
    }

    // Questions.

    fn panel_place(&self, area: Rect) -> Rect {
        let size = match &*self.panel.borrow() {
            Some(Panel::List { .. }) => (440.0, (area.h - 80.0).min(520.0)),
            Some(Panel::Text { .. }) => (420.0, 190.0),
            Some(Panel::Color { .. }) => (440.0, 470.0),
            _ => (440.0, 190.0),
        };
        area.middle(size.0, size.1)
    }

    /// The options that fit what was typed.
    fn fitting(&self) -> Vec<usize> {
        let panel = self.panel.borrow();
        let Some(Panel::List { options, .. }) = &*panel else { return Vec::new() };
        let text = self.panel_field.text().to_lowercase();
        let fits = |index: &usize| {
            let option = options[*index].to_lowercase();
            text.split_whitespace().all(|word| option.contains(word))
        };
        (0..options.len()).filter(fits).collect()
    }

    fn panel_list(&self, area: Rect) -> Rect {
        let place = self.panel_place(area);
        rect(place.x + 14.0, place.y + 106.0, place.w - 28.0, place.h - 122.0)
    }

    fn draw_panel(&self, p: &mut Painter<'_, Id>, area: Rect) {
        let panel = self.panel.borrow();
        let Some(panel) = &*panel else { return };
        p.zone(area, Id::Shade);
        let new = p.spring_from("panel", 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
        // While one looks for a color, the page shows what it does.
        let shade = if matches!(panel, Panel::Color { .. }) { 0.12 } else { 0.45 };
        p.fill(area, 26.0, Color::rgb(0).alpha(shade * new));
        let place = self.panel_place(area).offset(0.0, 16.0 * (1.0 - new));
        p.faded(new, |p| {
            p.zone(place, Id::Panel);
            p.fill(place, 24.0, theme::sheet());
            p.card(place, 24.0);
            let title = |p: &mut Painter<'_, Id>, text: &str| {
                let head = rect(place.x + 24.0, place.y + 16.0, place.w - 48.0, 32.0);
                p.label(head, text, theme::SUBTITLE, theme::text(), Align::Left);
            };
            match panel {
                Panel::Question(question, until) => {
                    title(p, &question.title);
                    let text = rect(place.x + 24.0, place.y + 52.0, place.w - 48.0, 44.0);
                    let left = until.map(|until| {
                        let left = until.saturating_duration_since(Instant::now());
                        left.as_secs_f32().ceil() as u32
                    });
                    let body = match left {
                        Some(left) => format!("{} {left} seconds left.", question.text),
                        None => question.text.clone(),
                    };
                    p.paragraph(text, &body, theme::BODY, theme::muted(), Align::Left, 2);
                    let color =
                        if question.danger { theme::danger_text() } else { theme::accent() };
                    self.draw_answers(p, place, &question.yes, &question.no, color);
                }
                Panel::Text { title: text, hint, .. } => {
                    title(p, text);
                    let field = rect(place.x + 24.0, place.y + 62.0, place.w - 48.0, 40.0);
                    p.zone(field, Id::Text);
                    p.well(field, 14.0, 0.3);
                    p.stroke(field, 14.0, theme::accent().alpha(0.7));
                    self.panel_field.draw(p, field.inset(14.0, 0.0), theme::BODY, hint, true);
                    self.draw_answers(p, place, "OK", "Cancel", theme::accent());
                }
                Panel::Color { title: text, start, .. } => {
                    title(p, text);
                    self.draw_picker(p, place, *start);
                    self.draw_answers(p, place, "Done", "Cancel", theme::accent());
                }
                Panel::List { title: text, options, current, .. } => {
                    title(p, text);
                    let field = rect(place.x + 20.0, place.y + 56.0, place.w - 40.0, 38.0);
                    self.draw_box(p, field, &self.panel_field, "Search", Id::Text, true);
                    self.draw_options(p, area, options, *current);
                }
            }
        });
    }

    fn draw_picker(&self, p: &mut Painter<'_, Id>, place: Rect, start: u32) {
        let (square, strip) = picker_places(place);
        let Hsv(hue, saturation, value) = self.picked.get();
        let color = Color::rgb(self.picked.get().to_rgb());
        let mut spectrum = self.spectrum.borrow_mut();
        let key = ((hue * 1000.0) as u32) ^ ((p.scale() * 1000.0) as u32 * 2048);
        if spectrum.as_ref().is_none_or(|(known, ..)| *known != key) {
            let size = |area: Rect| {
                let area = area.to_pixels(p.scale());
                ((area.right - area.left) as usize, (area.bottom - area.top) as usize)
            };
            let plane = paint(size(square), |x, y| Hsv(hue, x, 1.0 - y).to_rgb());
            let line = paint(size(strip), |x, _| Hsv(x, 1.0, 1.0).to_rgb());
            *spectrum = Some((key, plane, line));
        }
        let Some((_, plane, line)) = &*spectrum else { return };
        p.zone(square, Id::Square);
        p.picture(square, plane, 1.0);
        p.stroke(square, 0.0, theme::line());
        p.zone(strip.inset(0.0, -5.0), Id::Hue);
        p.picture(strip, line, 1.0);
        p.stroke(strip, 0.0, theme::line());
        let mut ring = |x: f32, y: f32, inside: Color| {
            let round = |size: f32| rect(x - size / 2.0, y - size / 2.0, size, size);
            p.fill(round(20.0), 10.0, Color::rgb(0).alpha(0.5));
            p.fill(round(18.0), 9.0, Color::WHITE);
            p.fill(round(13.0), 6.5, inside);
        };
        ring(square.x + square.w * saturation, square.y + square.h * (1.0 - value), color);
        ring(strip.x + strip.w * hue, strip.center().1, Color::rgb(Hsv(hue, 1.0, 1.0).to_rgb()));
        for (index, paint) in PAINTS.into_iter().enumerate() {
            let spot = paint_place(place, index);
            let touch = p.zone(spot, Id::Paint(index));
            let size =
                p.spring(("paint", index), if touch.hovered { 25.0 } else { 22.0 }, Feel::BOUNCY);
            let dot = spot.middle(size, size);
            p.fill(dot, size / 2.0, Color::rgb(paint));
            p.stroke(dot, size / 2.0, theme::line());
        }
        let row = rect(place.x + 24.0, place.y + 356.0, place.w - 48.0, 36.0);
        // What it was, and what it is now.
        let half = rect(row.x, row.y, 44.0, row.h);
        p.fill(half, 8.0, Color::rgb(start));
        p.fill(half.offset(48.0, 0.0), 8.0, color);
        p.stroke(half, 8.0, theme::line());
        p.stroke(half.offset(48.0, 0.0), 8.0, theme::line());
        let field = rect(row.x + 108.0, row.y, 130.0, row.h);
        p.zone(field, Id::Text);
        p.well(field, 12.0, 0.3);
        p.stroke(field, 12.0, theme::accent().alpha(0.7));
        self.panel_field.draw(p, field.inset(14.0, 0.0), theme::BODY, "#4CC2FF", true);
        let default = rect(place.x + 22.0, place.bottom() - 58.0, 96.0, 38.0);
        let color = p.plain(default, Id::Default, theme::text());
        p.label(default, "Default", theme::BODY, color, Align::Center);
    }

    /// Puts a color into the picker and at once into our windows.
    fn pick(&self, color: Hsv, write: bool) {
        self.picked.set(color);
        let rgb = color.to_rgb();
        if write {
            self.panel_field.set(&hex(rgb));
        }
        let act = match &*self.panel.borrow() {
            Some(Panel::Color { act, .. }) => Arc::clone(act),
            _ => return,
        };
        self.follow_hand(act, Change::Color(rgb));
    }

    fn pick_at(&self, id: Id, (x, y): (f32, f32)) {
        let (square, strip) = picker_places(self.panel_place(self.area()));
        let Hsv(hue, saturation, value) = self.picked.get();
        let share = |at: f32, from: f32, length: f32| ((at - from) / length).clamp(0.0, 1.0);
        self.pick(
            if id == Id::Hue {
                Hsv(share(x, strip.x, strip.w), saturation, value)
            } else {
                Hsv(hue, share(x, square.x, square.w), 1.0 - share(y, square.y, square.h))
            },
            true,
        );
    }

    fn draw_answers(
        &self,
        p: &mut Painter<'_, Id>,
        place: Rect,
        yes: &str,
        no: &str,
        color: Color,
    ) {
        let mut right = place.right() - 22.0;
        for (id, label) in [(Id::Yes, yes), (Id::No, no)] {
            let width = p.text_width(label, theme::BODY) + 40.0;
            let button = rect(right - width, place.bottom() - 58.0, width, 38.0);
            right -= width + 10.0;
            let color = if id == Id::Yes { color } else { theme::text() };
            let color = p.plain(button, id, color);
            p.label(button, label, theme::BODY, color, Align::Center);
        }
    }

    fn draw_options(
        &self,
        p: &mut Painter<'_, Id>,
        area: Rect,
        options: &[String],
        current: usize,
    ) {
        let list = self.panel_list(area);
        let fitting = self.fitting();
        let scroll = p.spring("options", self.panel_scroll.get(), Feel::SNAPPY);
        let chosen = self.panel_chosen.get();
        p.clipped(list, |p| {
            for (at, index) in fitting.iter().enumerate() {
                let y = list.y + at as f32 * OPTION - scroll;
                let row = rect(list.x, y, list.w - 12.0, OPTION).inset(0.0, 1.0);
                if row.bottom() < list.y || row.y > list.bottom() {
                    continue;
                }
                p.button(row, 12.0, Id::Choice(*index));
                if at == chosen {
                    p.glass(row, 12.0, 1.0);
                }
                if *index == current {
                    let mark = rect(row.x + 8.0, row.y, 20.0, row.h);
                    p.glyph(mark, '\u{E73E}', 12.0, theme::accent());
                }
                let text = row.skip_left(36.0).skip_right(8.0);
                p.label(text, &options[*index], theme::BODY, theme::text(), Align::Left);
            }
        });
        p.scroll_bar(list, scroll, fitting.len() as f32 * OPTION, Id::PanelBar);
    }

    fn open_panel(&self, panel: Panel) {
        if !matches!(panel, Panel::Text { .. }) {
            self.panel_field.hide(false);
        }
        self.panel_field.set("");
        self.panel_scroll.set(0.0);
        if let Panel::Question(Question { seconds: Some(_), .. }, _) = &panel {
            // SAFETY: our own live window; no callback is passed.
            unsafe { SetTimer(Some(self.hwnd.get()), COUNTDOWN, 250, None) };
        }
        let current = if let Panel::List { current, .. } = &panel { *current } else { 0 };
        self.panel.replace(Some(panel));
        self.choose_option(current);
    }

    fn choose_option(&self, at: usize) {
        let count = self.fitting().len();
        let at = at.min(count.saturating_sub(1));
        self.panel_chosen.set(at);
        let list = self.panel_list(self.area());
        let top = at as f32 * OPTION;
        let limit = (count as f32 * OPTION - list.h).max(0.0);
        let offset = self.panel_scroll.get().min(top).max(top + OPTION - list.h);
        self.panel_scroll.set(offset.clamp(0.0, limit));
    }

    fn answer(&self, yes: bool) {
        let Some(panel) = self.panel.take() else { return };
        // SAFETY: our own live window. It fails if there was no countdown.
        let _ = unsafe { KillTimer(Some(self.hwnd.get()), COUNTDOWN) };
        let Some(worker) = self.worker.get() else { return };
        match panel {
            Panel::Question(question, _) => {
                let act = if yes { Some(question.on_yes) } else { question.on_no };
                if let Some(act) = act {
                    worker.act(act, Change::Press);
                }
            }
            Panel::Text { reply, .. } if yes => {
                worker.reply(reply, self.panel_field.text());
                self.panel_field.set("");
            }
            Panel::List { act, .. } if yes => {
                // The panel is gone, so the options are counted with what is left of it.
                worker.act(act, Change::Pick(self.panel_chosen.get()));
            }
            Panel::Color { act, before, .. } => {
                if !yes {
                    self.follow_hand(act, before.map_or(Change::Clear, Change::Color));
                }
                self.reload();
            }
            _ => self.panel_field.set(""),
        }
        self.repaint();
    }

    fn take_option(&self, index: usize) {
        self.panel_chosen.set(index);
        self.answer(true);
    }

    // Doing things.

    fn act(&self, index: usize, change: Change) {
        let act = self.rows.borrow().get(index).and_then(|row| row.act.clone());
        if let (Some(act), Some(worker)) = (act, self.worker.get()) {
            worker.act(act, change);
        }
    }

    fn press_row(&self, index: usize) {
        if self.busy.get().is_some() {
            return;
        }
        let control = self.rows.borrow().get(index).map(|row| row.control.clone());
        match control {
            Some(Control::Switch(on)) => {
                // At once. The page is read again afterwards and shows what has come of it.
                if let Some(row) = self.rows.borrow_mut().get_mut(index) {
                    row.control = Control::Switch(!on);
                }
                self.act(index, Change::On(!on));
            }
            Some(Control::Choice(options, current)) => self.choose(index, options, current),
            Some(Control::Button(_)) => {
                self.busy.set(Some(index));
                self.busy_since.set(Instant::now());
                // SAFETY: our own live window; no callback is passed.
                unsafe { SetTimer(Some(self.hwnd.get()), SPIN, 15, None) };
                self.act(index, Change::Press);
            }
            Some(Control::Arrow) => self.act(index, Change::Press),
            Some(Control::Go(place)) => self.go(place),
            Some(Control::Color(color, own)) => {
                let rows = self.rows.borrow();
                let Some(row) = rows.get(index) else { return };
                let Some(act) = row.act.clone() else { return };
                let title = row.title.clone();
                drop(rows);
                let before = own.then_some(color);
                self.open_panel(Panel::Color { title, act, before, start: color });
                self.panel_field.set(&hex(color));
                self.picked.set(Hsv::from_rgb(color));
            }
            _ => {}
        }
        self.repaint();
    }

    fn choose(&self, index: usize, options: Vec<String>, current: usize) {
        if options.len() > MENU {
            let rows = self.rows.borrow();
            let Some(row) = rows.get(index) else { return };
            let Some(act) = row.act.clone() else { return };
            let title = row.title.clone();
            drop(rows);
            return self.open_panel(Panel::List { title, options, current, act });
        }
        let items = options
            .iter()
            .enumerate()
            .map(|(at, option)| Item::new(at as u32 + 1, option.as_str()).checked(at == current))
            .collect();
        if let Some(choice) = menu::show(items, cursor(), false) {
            self.act(index, Change::Pick(choice as usize - 1));
        }
    }

    /// Windows gets a new position only when it is done with the last one.
    fn slide(&self, index: usize, x: f32) {
        let list = self.list(self.area());
        let track = slider_track(rect(list.x, 0.0, list.w - 12.0, ROW));
        let level = ((x - track.x) / track.w).clamp(0.0, 1.0);
        self.sliding.set(Some((index, level)));
        let act = self.rows.borrow().get(index).and_then(|row| row.act.clone());
        if let Some(act) = act {
            self.follow_hand(act, Change::Level(level));
        }
    }

    /// Does it now, or as soon as the last one is done.
    fn follow_hand(&self, act: Act, change: Change) {
        let Some(worker) = self.worker.get() else { return };
        if self.slider_busy.replace(true) {
            self.slider_next.replace(Some((act, change)));
        } else {
            worker.act(act, change);
        }
        self.repaint();
    }

    fn end_sliding(&self) {
        let Some((index, new)) = self.sliding.take() else { return };
        if let Some(Row { control: Control::Slider(level, _), .. }) =
            self.rows.borrow_mut().get_mut(index)
        {
            *level = new;
        }
    }

    fn take_answers(&self) {
        let Some(answers) = self.answers.get() else { return };
        while let Ok(answer) = answers.try_recv() {
            match answer {
                Answer::Rows(place, sheet) => {
                    // Not while a slider is held: the rows would change under the hand.
                    if place == *self.place.borrow() && self.sliding.get().is_none() {
                        self.rows.replace(sheet.rows);
                        self.title.replace(sheet.title);
                        if self.loading.replace(false) {
                            self.arrival.set(self.arrival.get() + 1);
                        }
                        self.scroll_to(self.scroll.get());
                        self.reveal_wanted();
                    }
                }
                Answer::Index(index) => {
                    self.index.replace(index);
                    if self.is_searching() {
                        let hits = index::search(&self.index.borrow(), &self.find.text());
                        self.hits.replace(hits);
                    }
                }
                Answer::Picture(file, icon) => _ = self.pictures.borrow_mut().insert(file, icon),
                Answer::Moved(result) => {
                    self.slider_busy.set(false);
                    if let Err(error) = result {
                        self.tell(error.to_string());
                    }
                    if let (Some((act, change)), Some(worker)) =
                        (self.slider_next.take(), self.worker.get())
                    {
                        self.slider_busy.set(true);
                        worker.act(act, change);
                    } else if self.panel.borrow().is_none() && self.sliding.get().is_none() {
                        self.reload();
                    }
                }
                Answer::Done(result) => {
                    self.busy.set(None);
                    match result {
                        Ok(after) => self.follow(after),
                        Err(error) => {
                            tracing::warn!("{error:#}");
                            self.tell(error.to_string());
                            self.reload();
                        }
                    }
                }
            }
        }
        self.repaint();
    }

    fn follow(&self, after: After) {
        match after {
            After::Stay => {}
            After::Reload => {
                // The accent color may be another one now.
                theme::reload();
                self.reload();
            }
            After::Go(place) => self.go(place),
            After::Tell(text) => {
                self.tell(text);
                self.reload();
            }
            After::Confirm(question) => {
                let time = question.seconds.map(|seconds| Duration::from_secs(seconds.into()));
                self.open_panel(Panel::Question(question, time.map(|time| Instant::now() + time)));
            }
            After::Ask { title, hint, secret, answer } => {
                self.panel_field.hide(secret);
                self.open_panel(Panel::Text { title, hint, reply: answer });
            }
        }
    }

    fn click(&self, id: Id) {
        match id {
            Id::Window(Button3::Close) => {
                let hwnd = self.hwnd.get();
                // SAFETY: our own window; posting takes no pointers.
                let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            Id::Window(control) => frame::press(self.hwnd.get(), control),
            Id::Page(page) => self.go(page.into()),
            Id::Back => self.go_back(),
            Id::Crumb(index) => {
                let page = self.page().path().get(index).copied();
                page.into_iter().for_each(|page| self.go(page.into()));
            }
            Id::Hit(index) => self.open_hit(index),
            Id::Row(index) => self.press_row(index),
            Id::Swatch(index, at) | Id::Tile(index, at) => self.act(index, Change::Pick(at)),
            Id::Yes => self.answer(true),
            Id::No => self.answer(false),
            // A question that counts down wants a real answer.
            Id::Shade => {
                let waits = matches!(&*self.panel.borrow(), Some(Panel::Question(_, Some(_))));
                if !waits {
                    self.answer(false);
                }
            }
            Id::Choice(index) => self.take_option(index),
            Id::Paint(index) => {
                self.pick(PAINTS.get(index).map_or_else(Hsv::default, |c| Hsv::from_rgb(*c)), true);
            }
            Id::Default => {
                if let Some(Panel::Color { act, .. }) = self.panel.take() {
                    self.follow_hand(act, Change::Clear);
                }
            }
            _ => {}
        }
        self.repaint();
    }

    fn press(&self, id: Option<Id>, at: (f32, f32), count: u32) {
        self.focus.set(match id {
            Some(Id::Find) => Focus::Find,
            Some(Id::Filter) => Focus::Filter,
            _ => Focus::None,
        });
        match id {
            Some(Id::Slider(index)) => self.slide(index, at.0),
            Some(id @ (Id::Square | Id::Hue)) => self.pick_at(id, at),
            Some(id @ (Id::Find | Id::Filter | Id::Text)) => {
                if count == 2 {
                    self.field(id).select_all();
                } else {
                    self.point(id, at.0, false);
                }
            }
            Some(id @ (Id::ScrollBar | Id::PanelBar)) => self.drag_bar(id, at.1),
            _ => {}
        }
        self.repaint();
    }

    fn field(&self, id: Id) -> &Field {
        match id {
            Id::Find => &self.find,
            Id::Filter => &self.filter,
            _ => &self.panel_field,
        }
    }

    fn point(&self, id: Id, x: f32, extend: bool) {
        let area = self.area();
        let left = match id {
            Id::Find => 16.0 + 38.0,
            Id::Filter => self.list(area).right() - 236.0 + 38.0,
            _ => {
                let inside = match &*self.panel.borrow() {
                    Some(Panel::List { .. }) => 58.0,
                    Some(Panel::Color { .. }) => 146.0,
                    _ => 38.0,
                };
                self.panel_place(area).x + inside
            }
        };
        let scale = frame::scale(self.hwnd.get());
        self.field(id).point(x - left, theme::BODY, scale, extend);
        self.repaint();
    }

    fn drag_bar(&self, id: Id, y: f32) {
        let area = self.area();
        if id == Id::PanelBar {
            let content = self.fitting().len() as f32 * OPTION;
            self.panel_scroll.set(scroll_offset(self.panel_list(area), y, content));
        } else {
            let list = self.list(area);
            self.scroll.set(scroll_offset(list, y, self.content_height(list)));
        }
        self.repaint();
    }

    fn wheel(&self, notches: f32) {
        if self.panel.borrow().is_some() {
            let list = self.panel_list(self.area());
            let limit = (self.fitting().len() as f32 * OPTION - list.h).max(0.0);
            let offset = self.panel_scroll.get() - notches * 3.0 * OPTION;
            self.panel_scroll.set(offset.clamp(0.0, limit));
            return self.repaint();
        }
        self.scroll_to(self.scroll.get() - notches * 110.0);
    }

    fn panel_key(&self, key: VIRTUAL_KEY) {
        let is_list = matches!(&*self.panel.borrow(), Some(Panel::List { .. }));
        let is_question = matches!(&*self.panel.borrow(), Some(Panel::Question(..)));
        let chosen = self.panel_chosen.get();
        match key {
            VK_ESCAPE => self.answer(false),
            // Not for a question: someone may still be typing.
            VK_RETURN if is_question => {}
            VK_RETURN if is_list => {
                if let Some(index) = self.fitting().get(chosen) {
                    self.take_option(*index);
                }
            }
            VK_RETURN => self.answer(true),
            VK_DOWN if is_list => self.choose_option(chosen + 1),
            VK_UP if is_list => self.choose_option(chosen.saturating_sub(1)),
            VK_NEXT if is_list => self.choose_option(chosen + 8),
            VK_PRIOR if is_list => self.choose_option(chosen.saturating_sub(8)),
            _ => {
                if self.panel_field.key(key) == Reaction::Changed {
                    if is_list {
                        self.choose_option(0);
                    }
                    self.read_color();
                }
            }
        }
        self.repaint();
    }

    fn key(&self, key: VIRTUAL_KEY) {
        if self.panel.borrow().is_some() {
            return self.panel_key(key);
        }
        let focus = self.focus.get();
        let step = |by: isize| {
            if self.is_searching() {
                let last = self.hits.borrow().len().saturating_sub(1);
                let next = self.chosen_hit.get().saturating_add_signed(by).min(last);
                self.chosen_hit.set(next);
                let (top, list) = (next as f32 * HIT, self.list(self.area()));
                return self.scroll_to(self.scroll.get().min(top).max(top + HIT - list.h));
            }
            let pages: Vec<Page> = Page::top().collect();
            let top = self.page().path()[0];
            let now = pages.iter().position(|page| *page == top);
            let next = now.map_or(0, |now| now.saturating_add_signed(by).min(pages.len() - 1));
            if let Some(page) = pages.get(next) {
                self.go((*page).into());
            }
        };
        match key {
            VK_F5 => self.reload(),
            VK_F if ctrl_down() => self.focus.set(Focus::Find),
            VK_DOWN => step(1),
            VK_UP => step(-1),
            VK_BACK if focus == Focus::None => self.go_back(),
            VK_NEXT => self.scroll_to(self.scroll.get() + 400.0),
            VK_PRIOR => self.scroll_to(self.scroll.get() - 400.0),
            VK_RETURN if self.is_searching() => self.open_hit(self.chosen_hit.get()),
            VK_TAB if self.can_filter() && focus == Focus::Find => self.focus.set(Focus::Filter),
            VK_TAB => self.focus.set(Focus::Find),
            VK_ESCAPE => {
                self.find.set("");
                self.look();
                self.filter.set("");
                self.focus.set(Focus::None);
            }
            _ => {
                let changed = match focus {
                    Focus::Find => self.find.key(key),
                    Focus::Filter => self.filter.key(key),
                    Focus::None => Reaction::Ignored,
                };
                match focus {
                    Focus::Filter if changed == Reaction::Changed => self.scroll.set(0.0),
                    Focus::Find if changed == Reaction::Changed => self.look(),
                    _ => {}
                }
            }
        }
        self.repaint();
    }

    fn character(&self, unit: u16) {
        if self.panel.borrow().is_some() {
            if self.panel_field.character(unit) {
                self.read_color();
                self.choose_option(0);
            }
        } else if self.focus.get() == Focus::Filter {
            if self.filter.character(unit) {
                self.scroll.set(0.0);
            }
        } else if self.find.character(unit) {
            // Whoever starts to type is looking for something.
            self.focus.set(Focus::Find);
            self.look();
        }
        self.repaint();
    }

    /// What was typed into the picker, once it is a whole color.
    fn read_color(&self) {
        if !matches!(&*self.panel.borrow(), Some(Panel::Color { .. })) {
            return;
        }
        let text = self.panel_field.text();
        let digits = text.trim().trim_start_matches('#');
        if digits.len() == 6
            && let Ok(color) = u32::from_str_radix(digits, 16)
        {
            self.pick(Hsv::from_rgb(color), false);
        }
    }

    fn count_down(&self) {
        let over = matches!(
            &*self.panel.borrow(),
            Some(Panel::Question(_, Some(until))) if *until <= Instant::now()
        );
        if over {
            self.answer(false);
        }
        self.repaint();
    }
}

/// Colors to start from in the picker.
const PAINTS: [u32; 14] = [
    0xffffff, 0xb9bcc4, 0x6b6e76, 0x1d1d20, 0x000000, 0xf43f5e, 0xf97316, 0xfacc15, 0x22c55e,
    0x14b8a6, 0x4cc2ff, 0x3b82f6, 0x8b5cf6, 0xd946ef,
];

fn hex(color: u32) -> String {
    format!("#{:06X}", color & 0x00ff_ffff)
}

/// The square for saturation and brightness, and the strip for the hue.
fn picker_places(panel: Rect) -> (Rect, Rect) {
    let square = rect(panel.x + 24.0, panel.y + 60.0, panel.w - 48.0, 204.0);
    (square, rect(square.x, square.bottom() + 14.0, square.w, 16.0))
}

fn paint_place(panel: Rect, index: usize) -> Rect {
    let step = (panel.w - 48.0 + 2.0) / PAINTS.len() as f32;
    rect(panel.x + 24.0 + index as f32 * step, panel.y + 308.0, step - 2.0, 34.0)
}

/// A picture of colors, each from its place between 0 and 1.
fn paint((width, height): (usize, usize), color: impl Fn(f32, f32) -> u32) -> Image {
    let share = |at: usize, of: usize| at as f32 / (of.max(2) - 1) as f32;
    let pixels = (0..width * height)
        .map(|at| 0xff00_0000 | color(share(at % width, width), share(at / width, height)))
        .collect();
    Image::new(width, height, pixels)
}

/// Hue, saturation and brightness, 0 to 1.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Hsv(f32, f32, f32);

impl Hsv {
    fn from_rgb(color: u32) -> Self {
        let [_, r, g, b] = color.to_be_bytes().map(|channel| f32::from(channel) / 255.0);
        let (most, least) = (r.max(g).max(b), r.min(g).min(b));
        let range = most - least;
        if range <= 0.0 {
            return Self(0.0, 0.0, most);
        }
        let sixth = if most == r {
            ((g - b) / range).rem_euclid(6.0)
        } else if most == g {
            (b - r) / range + 2.0
        } else {
            (r - g) / range + 4.0
        };
        Self(sixth / 6.0, range / most, most)
    }

    fn to_rgb(self) -> u32 {
        let Self(hue, saturation, value) = self;
        let channel = |shift: f32| {
            let k = (shift + hue * 6.0).rem_euclid(6.0);
            let part = value - value * saturation * k.min(4.0 - k).clamp(0.0, 1.0);
            (part * 255.0).round() as u32
        };
        channel(5.0) << 16 | channel(3.0) << 8 | channel(1.0)
    }
}

/// A small window in the colors of `look`, over a small desktop.
fn draw_look(p: &mut Painter<'_, Id>, tile: Rect, look: &Look) {
    let colors = &look.colors;
    let glass = look.design == Design::Glass;
    let clear = |color: Color, opacity: f32| if glass { color.alpha(opacity) } else { color };
    p.clipped(tile, |p| {
        // Something like a wallpaper, so that glass has something to show.
        p.fill(tile, 6.0, Color::rgb(0x2c4a6e));
        let blob = |x: f32, y: f32, size: f32| {
            rect(tile.x + tile.w * x - size / 2.0, tile.y + tile.h * y - size / 2.0, size, size)
        };
        p.fill(blob(0.22, 0.95, 84.0), 42.0, Color::rgb(0xd9777f));
        p.fill(blob(0.80, 0.18, 74.0), 37.0, Color::rgb(0x57b6b0));
        p.fill(blob(0.98, 0.95, 60.0), 30.0, Color::rgb(0xe2b25f));
        let window = rect(tile.x + 12.0, tile.y + 9.0, tile.w - 24.0, tile.h - 30.0);
        let round = if glass { 14.0 } else { 7.0 };
        p.fill(window, round, clear(colors.background, 0.55));
        let line = if glass { Color::WHITE.alpha(0.45) } else { colors.border };
        p.stroke(window, round, line);
        let side = rect(window.x + 5.0, window.y + 6.0, 26.0, window.h - 12.0);
        for index in 0..4 {
            let row = rect(side.x, side.y + index as f32 * 11.0, side.w, 7.0);
            p.fill(row, 2.5, colors.highlight.alpha(if index == 0 { 0.22 } else { 0.07 }));
        }
        let right = rect(side.right() + 6.0, side.y, window.right() - side.right() - 12.0, side.h);
        for index in 0..2 {
            let card = rect(right.x, right.y + index as f32 * 23.0, right.w, 19.0);
            p.fill(card, 4.0, clear(colors.surface, 0.5));
            p.stroke(card, 4.0, if glass { Color::WHITE.alpha(0.2) } else { colors.border });
            p.fill(rect(card.x + 5.0, card.y + 5.0, card.w * 0.42, 3.0), 1.5, colors.text);
            let small = rect(card.x + 5.0, card.y + 11.0, card.w * 0.28, 2.5);
            p.fill(small, 1.2, colors.text.alpha(0.5));
            let switch = rect(card.right() - 17.0, card.y + 6.0, 12.0, 7.0);
            p.fill(switch, 3.5, if index == 0 { colors.accent } else { colors.text.alpha(0.3) });
        }
        let bar = rect(tile.center().0 - 38.0, tile.bottom() - 16.0, 76.0, 11.0);
        p.fill(bar, if glass { 5.5 } else { 3.5 }, clear(colors.bar, 0.6));
        for index in 0..5 {
            let dot = rect(bar.x + 10.0 + index as f32 * 12.0, bar.y + 3.0, 5.0, 5.0);
            p.fill(dot, 1.5, if index == 0 { colors.accent } else { colors.text.alpha(0.7) });
        }
    });
    p.stroke(tile, 6.0, theme::line());
}

fn slider_track(place: Rect) -> Rect {
    rect(place.right() - 24.0 - SLIDER, place.center().1 - 2.0, SLIDER, 4.0)
}

impl View for Settings {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        let area = p.area();
        p.background_with("glass", |p| {
            let pane = rect(8.0, TITLE_BAR - 4.0, SIDEBAR - 8.0, area.h - TITLE_BAR - 4.0);
            p.well(pane, 20.0, 0.12);
            p.card(pane, 20.0);
        });
        let maximized = frame::is_maximized(self.hwnd.get());
        let mut zones = frame::draw_controls(p, maximized, Id::Window).to_vec();
        let mark = rect(20.0, 0.0, 24.0, TITLE_BAR - 4.0);
        if let Some(icon) = programs::drawn("settings") {
            p.icon(mark.middle(22.0, 22.0), &icon, 1.0);
        }
        let title = rect(52.0, 0.0, 300.0, TITLE_BAR - 4.0);
        p.label(title, "Settings", theme::STRONG, theme::text(), Align::Left);
        self.draw_sidebar(p, area);
        self.draw_page(p, area);
        if let Some(text) = &*self.notice.borrow() {
            let width = (p.text_width(text, theme::BODY) + 48.0).min(area.w - SIDEBAR - 60.0);
            let left = SIDEBAR + (area.w - SIDEBAR - width) / 2.0;
            let place = rect(left, area.h - 62.0, width, 42.0);
            p.fill(place, 21.0, theme::sheet());
            p.stroke(place, 21.0, theme::accent().alpha(0.6));
            p.label(place.inset(20.0, 0.0), text, theme::BODY, theme::text(), Align::Center);
        }
        if self.panel.borrow().is_some() {
            zones.push(area);
            self.draw_panel(p, area);
        }
        self.title_zones.replace(zones);
    }

    fn input(&self, _: HWND, input: Input<Id>) {
        match input {
            Input::Press { id, button: Button::Left, at, count } => self.press(id, at, count),
            Input::Click { id, button: Button::Left, .. } => self.click(id),
            Input::Move { at, held: Some(Id::Slider(index)) } => self.slide(index, at.0),
            Input::Move { at, held: Some(id @ (Id::Square | Id::Hue)) } => self.pick_at(id, at),
            Input::Move { at, held: Some(id @ (Id::ScrollBar | Id::PanelBar)) } => {
                self.drag_bar(id, at.1);
            }
            Input::Move { at, held: Some(id @ (Id::Find | Id::Filter | Id::Text)) } => {
                self.point(id, at.0, true);
            }
            Input::Release { button: Button::Back, .. } => self.go_back(),
            Input::Release { .. } => self.end_sliding(),
            Input::Wheel { notches, .. } => self.wheel(notches),
            _ => {}
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_NCCALCSIZE => return frame::calculate(),
            WM_NCHITTEST => {
                return Some(frame::hit_test(hwnd, l, TITLE_BAR - 4.0, &self.title_zones.borrow()));
            }
            WM_SIZE => {
                self.scroll_to(self.scroll.get());
                return None;
            }
            WM_KEYDOWN => self.key(VIRTUAL_KEY(w.0 as u16)),
            WM_CHAR => self.character(w.0 as u16),
            WM_APP_ANSWER => self.take_answers(),
            WM_APP_PAGE => {
                if frame::is_minimized(hwnd) {
                    // SAFETY: our own live window.
                    let _ = unsafe { ShowWindow(hwnd, SW_RESTORE) };
                }
                if let Some(about) = w.0.checked_sub(1).and_then(|index| PAGES.get(index)) {
                    self.go(about.page.into());
                }
            }
            WM_TIMER if w.0 == COUNTDOWN => self.count_down(),
            WM_TIMER if w.0 == SLOW => {
                // SAFETY: our own live window.
                let _ = unsafe { KillTimer(Some(hwnd), SLOW) };
                self.repaint();
            }
            WM_TIMER if w.0 == SPIN => {
                if self.busy.get().is_none() {
                    // SAFETY: our own live window.
                    let _ = unsafe { KillTimer(Some(hwnd), SPIN) };
                }
                self.repaint();
            }
            WM_TIMER if w.0 == MARK => {
                // SAFETY: our own live window.
                let _ = unsafe { KillTimer(Some(hwnd), MARK) };
                self.marked.set(None);
                self.repaint();
            }
            WM_TIMER if w.0 == NOTICE => {
                // SAFETY: our own live window.
                let _ = unsafe { KillTimer(Some(hwnd), NOTICE) };
                self.notice.replace(None);
                self.repaint();
            }
            // A control panel or the taskbar may have changed something.
            WM_ACTIVATE => {
                if (w.0 & 0xffff) as u32 != WA_INACTIVE {
                    self.reload();
                }
                return None;
            }
            WM_CLOSE => {
                // Without an answer the old picture comes back.
                self.answer(false);
                fade(hwnd);
            }
            // SAFETY: no pointers are passed.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(settings: &Rc<Settings>, size: (i32, i32), scale: f32) -> ViewWindow<Settings> {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let options = ViewOptions {
            class: "rs-settings-test",
            title: "",
            rect: RECT { left: 0, top: 0, right: size.0, bottom: size.1 },
            scale,
            style: frame::STYLE,
            ex_style: Default::default(),
            edge: Edge::Window,
        };
        ViewWindow::create(&options, Rc::clone(settings)).unwrap()
    }

    fn settle(settings: &Settings, window: &ViewWindow<Settings>, rounds: u32) {
        for _ in 0..rounds {
            window.snapshot().unwrap();
            std::thread::sleep(Duration::from_millis(30));
            settings.take_answers();
        }
    }

    fn rows(settings: &Settings, count: usize) {
        let row = |index: usize| {
            let row = Row::new('x', format!("Row {index}"));
            if index.is_multiple_of(10) { row.group("Group") } else { row }
        };
        settings.rows.replace((0..count).map(row).collect());
    }

    #[test]
    fn titles_stay_with_what_the_filter_leaves() {
        let settings = Rc::new(Settings::new(Page::System));
        rows(&settings, 20);
        let (places, total) = settings.places(500.0);
        assert_eq!(places[0], Some((GROUP, ROW)));
        assert_eq!(total, 20.0 * (ROW + GAP) + 2.0 * GROUP);
        settings.filter.set("row 13");
        let (places, total) = settings.places(500.0);
        assert_eq!(places.iter().flatten().count(), 1);
        assert_eq!(total, ROW + GAP + GROUP, "the title of its group comes along");
    }

    #[test]
    fn colors_survive_the_picker() {
        for color in
            [0x000000, 0xffffff, 0x4cc2ff, 0xc42b1c, 0x0d0d0e, 0x22c55e, 0xd946ef, 0x808000]
        {
            assert_eq!(Hsv::from_rgb(color).to_rgb(), color, "{color:06x}");
        }
    }

    #[test]
    fn long_lists_are_searched() {
        let settings = Rc::new(Settings::new(Page::Time));
        let _window = window(&settings, (900, 700), 1.0);
        let picked = std::sync::Arc::new(std::sync::Mutex::new(None));
        let own = std::sync::Arc::clone(&picked);
        let act: Act = std::sync::Arc::new(move |change| {
            *own.lock().unwrap() = Some(change);
            Ok(After::Stay)
        });
        settings.attach(_window.hwnd()).unwrap();
        let options = ["Baghdad", "Berlin", "Cairo"].map(str::to_owned).to_vec();
        settings.open_panel(Panel::List { title: "Zone".into(), options, current: 0, act });
        settings.panel_field.set("cai");
        settings.choose_option(0);
        settings.key(VK_RETURN);
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(10));
            if picked.lock().unwrap().is_some() {
                break;
            }
        }
        assert_eq!(*picked.lock().unwrap(), Some(Change::Pick(2)));
        assert!(settings.panel.borrow().is_none());
    }

    /// `RS_PICTURES=folder cargo test -p rs-settings -- --ignored pictures`
    #[test]
    #[ignore = "needs a folder for the pictures"]
    fn pictures() {
        let folder = std::path::PathBuf::from(std::env::var("RS_PICTURES").unwrap());
        let settings = Rc::new(Settings::new(Page::System));
        let window = window(&settings, (1040, 740), 1.0);
        settings.attach(window.hwnd()).unwrap();
        let only = std::env::var("RS_PAGES").unwrap_or_default().to_lowercase();
        for about in PAGES.iter().filter(|about| !about.needs_item()) {
            let name = format!("{:?}", about.page);
            if !only.is_empty() && !only.split(',').any(|page| page == name.to_lowercase()) {
                continue;
            }
            settings.go(about.page.into());
            settle(&settings, &window, 25);
            window.save_picture(&folder.join(format!("{name}.bmp"))).unwrap();
        }
        if !only.is_empty() && !only.contains("look") {
            return;
        }
        settings.follow(After::Confirm(Question {
            title: "Keep these display settings?".into(),
            text: "The screen goes back by itself if you do nothing.".into(),
            yes: "Keep changes".into(),
            no: "Go back".into(),
            on_yes: std::sync::Arc::new(|_| Ok(After::Stay)),
            on_no: None,
            seconds: Some(15),
            danger: false,
        }));
        settle(&settings, &window, 20);
        window.save_picture(&folder.join("question.bmp")).unwrap();
        settings.panel.take();
        settings.go(Page::Look.into());
        settle(&settings, &window, 25);
        let accent = settings.rows.borrow().iter().position(|row| row.title == "Accent");
        settings.press_row(accent.unwrap());
        settle(&settings, &window, 20);
        window.save_picture(&folder.join("picker.bmp")).unwrap();
        settings.panel.take();
        settings.go(Page::DateTime.into());
        settle(&settings, &window, 30);
        let zone = settings.rows.borrow().iter().position(|row| row.title == "Time zone");
        settings.press_row(zone.unwrap());
        settle(&settings, &window, 20);
        window.save_picture(&folder.join("list.bmp")).unwrap();
    }
}
