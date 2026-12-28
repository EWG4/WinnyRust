//! The window: its state, the title bar, the pages at the side, and the input.

mod charts;
mod commands;
mod letters;
mod lists;
mod settings;
mod sign;

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::mpsc::Receiver,
    time::Instant,
};

use anyhow::Context;
use rs_ipc::config::Config;
use rs_ui::{
    field::{Field as TextField, Reaction, ctrl_down, key_down},
    frame::{self, Control},
    geometry::{Rect, rect},
    glass::Edge,
    image::Icon,
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter, scroll_offset},
    programs, theme,
    view::{Button, Input, View, ViewOptions, ViewWindow, fade, request_repaint},
    window::run_message_loop,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        UI::{
            Input::KeyboardAndMouse::{
                VIRTUAL_KEY, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F, VK_F5, VK_HOME, VK_LEFT,
                VK_N, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
            },
            WindowsAndMessaging::{
                FindWindowW, GetForegroundWindow, IsIconic, IsWindowVisible, KillTimer,
                PostMessageW, PostQuitMessage, SIZE_MINIMIZED, SW_SHOW, SetTimer, ShowWindow,
                WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN,
                WM_LBUTTONUP, WM_NCCALCSIZE, WM_NCHITTEST, WM_RBUTTONUP, WM_SIZE, WM_TIMER,
                WS_EX_APPWINDOW,
            },
        },
    },
    core::w,
};

use self::{
    charts::{Device, Series},
    commands::{Act, Dialog},
    lists::{Line, Signed},
    settings::{Choice, Saved, Toggle},
};
use crate::{
    actions,
    fields::{Field, Page},
    groups::{Group, Known},
    hardware::Hardware,
    history::History,
    services::Service,
    startup::Startup,
    system::{Process, Totals},
    worker::{Answer, Lookup, Windows, Worker},
};

const WM_APP_ANSWER: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
/// From another instance, which then ends.
const WM_APP_SHOW: u32 = WM_APP + 3;
const MEASURE_TIMER: usize = 1;
const ARRANGE_TIMER: usize = 7;
const ARRANGE_DELAY: u32 = 40;

const TITLE: f32 = 50.0;
const SIDEBAR: f32 = 190.0;
/// The name of the page and what can be done there.
const TOOLBAR: f32 = 52.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Control(Control),
    Page(Page),
    Search,
    More,
    Act(Act),
    Column(Field),
    /// The right edge of a column title, for a new width.
    Edge(Field),
    Header,
    /// Position in the list of lines.
    Row(usize),
    Expand(usize),
    Blank,
    ScrollBar,
    Sideways,
    Device(Device),
    Stage,
    /// The title of a chart of a graphics card, which can show any engine.
    Engine(usize),
    Memory(usize),
    Toggle(Toggle),
    Choice(Choice),
    /// Everything behind a dialog.
    Scrim,
    Dialog,
    DialogField,
    DialogSwitch(usize),
    DialogBrowse,
    DialogOk,
    DialogCancel,
}

pub struct Tasks {
    hwnd: Cell<HWND>,
    page: Cell<Page>,
    saved: RefCell<Saved>,
    // Measured and looked up.
    processes: RefCell<Vec<Process>>,
    totals: RefCell<Totals>,
    curves: RefCell<HashMap<Series, VecDeque<f32>>>,
    /// Counts measurements, so that charts can slide with each one.
    serial: Cell<u32>,
    measured: Cell<Instant>,
    windows: RefCell<Windows>,
    known: RefCell<Known>,
    asked: RefCell<HashSet<(u32, i64)>>,
    /// The use of power, smoothed over the last minutes.
    trends: RefCell<HashMap<(u32, i64), f32>>,
    hardware: RefCell<Hardware>,
    services: RefCell<Vec<Service>>,
    startup: RefCell<Vec<Startup>>,
    users: RefCell<Vec<Signed>>,
    history: RefCell<History>,
    /// Keys of the programs in `history` that the search finds.
    programs: RefCell<Vec<String>>,
    icons: RefCell<HashMap<String, Option<Icon>>>,
    // The current list.
    groups: RefCell<Vec<Group>>,
    lines: RefCell<Vec<Line>>,
    expanded: RefCell<HashSet<String>>,
    chosen: RefCell<Option<String>>,
    scroll: Cell<f32>,
    sideways: Cell<f32>,
    /// Where a column title was gripped, and the width it had.
    grip: Cell<Option<(f32, f32)>>,
    moved_column: Cell<bool>,
    // The performance page.
    device: Cell<Device>,
    engines: RefCell<Vec<Option<String>>>,
    // Input.
    search: TextField,
    searching: Cell<bool>,
    notice: RefCell<Option<String>>,
    dialog: RefCell<Option<Dialog>>,
    dialog_text: TextField,
    title_zones: RefCell<Vec<Rect>>,
    worker: OnceCell<Worker>,
    answers: OnceCell<Receiver<Answer>>,
    /// The lists are put together again in a moment.
    arranges: Cell<bool>,
}

/// Brings the window of an instance that already runs to the front.
fn show_existing(by_network: bool) -> bool {
    // SAFETY: only passes a constant string and the handle Windows returned by value.
    unsafe {
        let Ok(hwnd) = FindWindowW(w!("rs-tasks"), None) else { return false };
        // It may have hidden itself.
        let _ = PostMessageW(Some(hwnd), WM_APP_SHOW, WPARAM(by_network.into()), LPARAM(0));
        actions::switch_to(hwnd);
    }
    true
}

/// With `by_network`, those that use the network the most are at the top.
pub fn run(config: &Config, by_network: bool) -> anyhow::Result<()> {
    if show_existing(by_network) {
        return Ok(());
    }
    theme::apply_all(config);
    let screen = Screen::at(cursor());
    let work = screen.work;
    let saved = Saved::load();
    let width = screen.px(saved.width).min(work.right - work.left);
    let height = screen.px(saved.height).min(work.bottom - work.top);
    let left = work.left + (work.right - work.left - width) / 2;
    let top = work.top + (work.bottom - work.top - height) / 2;
    let options = ViewOptions {
        class: "rs-tasks",
        title: "Task Manager",
        rect: RECT { left, top, right: left + width, bottom: top + height },
        scale: screen.scale,
        style: frame::STYLE,
        ex_style: WS_EX_APPWINDOW,
        edge: Edge::Window,
    };
    let tasks = Rc::new(Tasks::new(saved, History::load()));
    let window =
        ViewWindow::create(&options, Rc::clone(&tasks)).context("could not create the window")?;
    let hwnd = window.hwnd();
    tasks.attach(hwnd)?;
    if by_network {
        tasks.sort_by_network();
    }
    programs::dress(hwnd, "tasks");
    tasks.apply_on_top();
    window.animate_in(false);
    // SAFETY: our own live window.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
    run_message_loop().context("the message loop failed")?;
    tasks.show_tray_icon(false);
    tasks.save();
    Ok(())
}

/// Milliseconds until the next measurement. Nobody waits for one while another program is in front,
/// but it goes on, so that the charts show what happened in the meantime.
fn pace(hwnd: HWND, interval: u32) -> u32 {
    const BEHIND: u32 = 2000;
    const UNSEEN: u32 = 5000;
    // SAFETY: only looks at windows.
    let (seen, front) = unsafe {
        (
            IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool(),
            GetForegroundWindow() == hwnd,
        )
    };
    match interval {
        0 => 0,
        _ if !seen => interval.max(UNSEEN),
        _ if !front => interval.max(BEHIND),
        _ => interval,
    }
}

/// How many places in a chart the time since the last measurement takes.
fn steps_between(last: Instant, interval: u32) -> u32 {
    if interval == 0 {
        return 1;
    }
    let steps = last.elapsed().as_secs_f32() * 1000.0 / interval as f32;
    (steps.round() as u32).clamp(1, 60)
}

impl Tasks {
    fn new(saved: Saved, history: History) -> Self {
        Self {
            hwnd: Cell::default(),
            page: Cell::new(saved.start_page),
            saved: RefCell::new(saved),
            processes: RefCell::default(),
            totals: RefCell::default(),
            curves: RefCell::default(),
            serial: Cell::new(0),
            measured: Cell::new(Instant::now()),
            windows: RefCell::default(),
            known: RefCell::default(),
            asked: RefCell::default(),
            trends: RefCell::default(),
            hardware: RefCell::default(),
            services: RefCell::default(),
            startup: RefCell::default(),
            users: RefCell::default(),
            history: RefCell::new(history),
            programs: RefCell::default(),
            icons: RefCell::default(),
            groups: RefCell::default(),
            lines: RefCell::default(),
            expanded: RefCell::default(),
            chosen: RefCell::default(),
            scroll: Cell::new(0.0),
            sideways: Cell::new(0.0),
            grip: Cell::new(None),
            moved_column: Cell::new(false),
            device: Cell::new(Device::Cpu),
            engines: RefCell::new(vec![None; 4]),
            search: TextField::default(),
            searching: Cell::new(false),
            notice: RefCell::default(),
            dialog: RefCell::default(),
            dialog_text: TextField::default(),
            title_zones: RefCell::default(),
            worker: OnceCell::new(),
            answers: OnceCell::new(),
            arranges: Cell::new(false),
        }
    }

    fn attach(&self, hwnd: HWND) -> std::io::Result<()> {
        self.hwnd.set(hwnd);
        let (worker, answers) = Worker::start(hwnd, WM_APP_ANSWER)?;
        worker.measure();
        for what in [Lookup::Hardware, Lookup::Services, Lookup::Startup, Lookup::Users] {
            worker.look_up(what);
        }
        let _ = self.worker.set(worker);
        let _ = self.answers.set(answers);
        // The first rates need a second measurement.
        self.set_timer(250);
        Ok(())
    }

    fn set_timer(&self, interval: u32) {
        // SAFETY: our own live window; no callback is passed.
        unsafe { SetTimer(Some(self.hwnd.get()), MEASURE_TIMER, interval, None) };
    }

    fn repaint(&self) {
        request_repaint(self.hwnd.get());
    }

    fn look_up(&self, what: Lookup) {
        if let Some(worker) = self.worker.get() {
            worker.look_up(what);
        }
    }

    fn measure(&self) {
        if let Some(worker) = self.worker.get() {
            worker.measure();
        }
    }

    fn save(&self) {
        self.saved.borrow().save();
        self.history.borrow().save();
    }

    fn take_answers(&self) {
        let (Some(answers), Some(worker)) = (self.answers.get(), self.worker.get()) else { return };
        worker.looks();
        let (mut some, mut waits) = (false, true);
        while let Ok(answer) = answers.try_recv() {
            some = true;
            waits &= matches!(answer, Answer::Details(..) | Answer::Icon(..));
            match answer {
                Answer::Sample(sample, windows) => {
                    // The first measurement has nothing to compare with, so it knows no rates.
                    if self.serial.get() > 0 {
                        // Behind a game it measures less often, but the charts keep their time.
                        for _ in 0..steps_between(self.measured.get(), self.saved.borrow().interval)
                        {
                            self.remember(&sample.totals);
                        }
                        self.follow_power(&sample.processes);
                    }
                    self.measured.set(Instant::now());
                    self.serial.set(self.serial.get().wrapping_add(1));
                    self.ask_about(&sample.processes);
                    self.history.borrow_mut().count(&sample.processes, &self.known.borrow());
                    self.processes.replace(sample.processes);
                    self.totals.replace(sample.totals);
                    self.windows.replace(windows);
                    self.refresh_lookups();
                }
                Answer::Details(process, details) => {
                    self.known.borrow_mut().insert(process, details);
                }
                Answer::Icon(path, icon) => _ = self.icons.borrow_mut().insert(path, icon),
                Answer::Startup(list) => _ = self.startup.replace(list),
                Answer::Services(list) => _ = self.services.replace(list),
                Answer::Users(list) => {
                    self.users.replace(list.into_iter().map(Signed::new).collect());
                }
                Answer::Hardware(all) => _ = self.hardware.replace(*all),
                Answer::Networks(list) => self.hardware.borrow_mut().networks = list,
                Answer::Notice(text) => {
                    self.notice.replace(Some(text));
                    self.look_up(Lookup::Services);
                    self.measure();
                }
            }
        }
        if !some {
            return;
        }
        if waits {
            if self.arranges.replace(true) {
                return;
            }
            // At the start there is one after the other for every process.
            // SAFETY: our own live window, and no callback.
            unsafe { SetTimer(Some(self.hwnd.get()), ARRANGE_TIMER, ARRANGE_DELAY, None) };
        } else {
            self.arrange();
        }
    }

    /// Asks again for what changes rarely, more often while it is on the screen.
    fn refresh_lookups(&self) {
        let serial = self.serial.get();
        let page = self.page.get();
        let every = |often: bool| serial.is_multiple_of(if often { 3 } else { 15 });
        if every(page == Page::Services) {
            self.look_up(Lookup::Services);
        }
        if page == Page::Users && every(true) {
            self.look_up(Lookup::Users);
        }
        if page == Page::Performance && every(false) {
            self.look_up(Lookup::Networks);
        }
        // Not only at the end, which may never come.
        if serial.is_multiple_of(120) {
            self.history.borrow().save();
        }
    }

    /// Finds out what new processes are, and forgets those that have ended.
    fn ask_about(&self, processes: &[Process]) {
        let alive: HashSet<(u32, i64)> = processes.iter().map(|p| (p.pid, p.created)).collect();
        let mut asked = self.asked.borrow_mut();
        asked.retain(|process| alive.contains(process));
        self.known.borrow_mut().retain(|process, _| alive.contains(process));
        for &(pid, created) in alive.difference(&asked) {
            self.look_up(Lookup::Process(pid, created));
        }
        *asked = alive;
    }

    /// Windows shows two minutes as the trend; so half of it is forgotten after one.
    fn follow_power(&self, processes: &[Process]) {
        let mut trends = self.trends.borrow_mut();
        let seconds = self.saved.borrow().interval.max(250) as f32 / 1000.0;
        let new = 1.0 - 0.5f32.powf(seconds / 60.0);
        let next = processes.iter().map(|process| {
            let id = (process.pid, process.created);
            let now = lists::power(process);
            let old = trends.get(&id).copied().unwrap_or(now);
            (id, old + (now - old) * new)
        });
        *trends = next.collect();
    }

    fn icon(&self, path: &str) -> Option<Icon> {
        if let Some(known) = self.icons.borrow().get(path) {
            return known.clone();
        }
        self.icons.borrow_mut().insert(path.to_owned(), None);
        self.look_up(Lookup::Icon(path.to_owned(), 48));
        None
    }

    fn tell(&self, text: impl Into<String>) {
        self.notice.replace(Some(text.into()));
        self.repaint();
    }

    fn go(&self, page: Page) {
        if self.page.replace(page) != page {
            self.scroll.set(0.0);
            self.sideways.set(0.0);
            self.chosen.replace(None);
            self.notice.replace(None);
            self.search.set("");
            self.searching.set(false);
            match page {
                Page::Startup => self.look_up(Lookup::Startup),
                Page::Services => self.look_up(Lookup::Services),
                Page::Users => self.look_up(Lookup::Users),
                Page::Performance => self.look_up(Lookup::Networks),
                _ => {}
            }
            self.arrange();
        }
        self.repaint();
    }

    // Layout.

    fn area(&self) -> Rect {
        let place = rs_ui::view::content_size(self.hwnd.get());
        let scale = frame::scale(self.hwnd.get());
        rect(0.0, 0.0, place.0 as f32 / scale, place.1 as f32 / scale)
    }

    fn sidebar(area: Rect) -> Rect {
        rect(8.0, TITLE + 4.0, SIDEBAR - 16.0, area.h - TITLE - 12.0)
    }

    fn sheet(area: Rect) -> Rect {
        rect(SIDEBAR, TITLE + 4.0, area.w - SIDEBAR - 8.0, area.h - TITLE - 12.0)
    }

    /// The part that scrolls.
    fn pane(&self, area: Rect) -> Rect {
        match self.page.get() {
            Page::Performance => Self::devices_area(area),
            Page::Settings => {
                let sheet = Self::sheet(area);
                rect(sheet.x, sheet.y + TOOLBAR, sheet.w, sheet.h - TOOLBAR - 6.0)
            }
            _ => self.list_area(area),
        }
    }

    fn content_height(&self) -> f32 {
        match self.page.get() {
            Page::Performance => self.devices().len() as f32 * charts::CARD + 12.0,
            Page::Settings => settings::HEIGHT,
            _ => self.lines_height(),
        }
    }

    fn scroll_to(&self, offset: f32) {
        let limit = (self.content_height() - self.pane(self.area()).h).max(0.0);
        self.scroll.set(offset.clamp(0.0, limit));
        self.repaint();
    }

    fn scroll_sideways(&self, offset: f32) {
        let list = self.list_area(self.area());
        let limit = (self.columns_width() - list.w).max(0.0);
        self.sideways.set(offset.clamp(0.0, limit));
        self.repaint();
    }

    // Drawing.

    fn draw_title(&self, p: &mut Painter<'_, Id>) {
        let area = p.area();
        let mut zones =
            frame::draw_controls(p, frame::is_maximized(self.hwnd.get()), Id::Control).to_vec();
        if let Some(icon) = programs::drawn("tasks") {
            p.icon(rect(18.0, 0.0, 22.0, TITLE).middle(22.0, 22.0), &icon, 1.0);
        }
        let title = rect(48.0, 0.0, 200.0, TITLE);
        p.label(title, "Task Manager", theme::STRONG, theme::text(), Align::Left);
        let width = 320.0f32.min(area.w * 0.3);
        let field = rect((area.w - width) / 2.0, 9.0, width, 32.0);
        p.zone(field, Id::Search);
        p.well(field, 16.0, 0.16);
        p.glass(field, 16.0, 0.6);
        let focus = p.spring("search", f32::from(self.searching.get()), Feel::SMOOTH);
        p.stroke(field, 16.0, theme::accent().alpha(focus.clamp(0.0, 1.0)));
        p.glyph(rect(field.x + 6.0, field.y, 26.0, field.h), '\u{E721}', 13.0, theme::muted());
        let text = field.skip_left(34.0).skip_right(12.0);
        let hint = "Type a name, publisher, or PID to search";
        self.search.draw(p, text, theme::BODY, hint, self.searching.get());
        zones.push(field);
        let more = rect(area.w - frame::BUTTONS - 42.0, 5.0, 40.0, 30.0);
        p.button(more, 15.0, Id::More);
        p.glyph(more, '\u{E712}', 14.0, theme::text());
        zones.push(more);
        self.title_zones.replace(zones);
    }

    fn draw_sidebar(&self, p: &mut Painter<'_, Id>) {
        let card = Self::sidebar(p.area());
        let page = self.page.get();
        let last = Page::ALL.len() - 1;
        // Settings have their place at the bottom, as in Windows.
        let place = |index: usize| {
            let y = if index == last {
                card.bottom() - 46.0
            } else {
                card.y + 7.0 + 42.0 * index as f32
            };
            rect(card.x + 7.0, y, card.w - 14.0, 40.0)
        };
        let current = Page::ALL.iter().position(|(known, ..)| *known == page).unwrap_or(0);
        let mark = p.glide("page", place(current));
        p.glass(mark, 17.0, 1.0);
        for (index, (id, name, glyph)) in Page::ALL.into_iter().enumerate() {
            let row = place(index);
            p.button(row, 17.0, Id::Page(id));
            let color = if id == page { theme::accent() } else { theme::text() };
            sign::draw(p, rect(row.x + 10.0, row.y, 24.0, row.h), glyph, 16.0, color);
            p.label(row.skip_left(44.0), name, theme::BODY, theme::text(), Align::Left);
        }
    }

    /// The name of the page, and buttons for what is chosen.
    fn draw_toolbar(&self, p: &mut Painter<'_, Id>) {
        let sheet = Self::sheet(p.area());
        let title = rect(sheet.x + 18.0, sheet.y + 4.0, 200.0, TOOLBAR - 4.0);
        p.label(title, self.page.get().title(), letters::SUBTITLE, theme::text(), Align::Left);
        let mut right = sheet.right() - 12.0;
        for (act, enabled) in self.toolbar_acts().into_iter().rev() {
            let (text, glyph) = (act.title(), act.glyph());
            let width = p.text_width(text, letters::BODY) + 46.0;
            let place = rect(right - width, sheet.y + 10.0, width, 34.0);
            right -= width + 6.0;
            let color = if enabled {
                p.plain(place, Id::Act(act), theme::text())
            } else {
                theme::disabled()
            };

            sign::draw(p, rect(place.x + 10.0, place.y, 22.0, place.h), glyph, 13.0, color);
            p.label(place.skip_left(36.0), text, letters::BODY, color, Align::Left);
        }
        // What the page has to say, where there is still room.
        let note = self.page_note();
        let left = title.x + p.text_width(self.page.get().title(), letters::SUBTITLE) + 18.0;
        let place = rect(left, title.y + 2.0, right - left - 8.0, title.h);
        if place.w > 80.0 {
            p.label(place, &note, letters::CAPTION, theme::faint(), Align::Left);
        }
    }

    fn page_note(&self) -> String {
        match self.page.get() {
            Page::History => {
                let since = self.history.borrow().since;
                format!("Since {}", settings::date_text(since))
            }
            Page::Startup => crate::startup::firmware_time().map_or_else(String::new, |time| {
                format!("Last BIOS time: {:.1} seconds", time as f32 / 1000.0)
            }),
            _ => String::new(),
        }
    }

    fn draw_notice(&self, p: &mut Painter<'_, Id>) {
        let notice = self.notice.borrow();
        let Some(text) = &*notice else { return };
        let sheet = Self::sheet(p.area());
        let shown = p.spring_from(("notice", text), 0.0, 1.0, Feel::BOUNCY);
        let width = (p.text_width(text, theme::BODY) + 44.0).min(sheet.w - 20.0);
        let place =
            rect(sheet.center().0 - width / 2.0, sheet.bottom() - 20.0 - 38.0 * shown, width, 38.0);
        p.fill(place, 19.0, theme::sheet().alpha(0.94));
        p.tinted_glass(place, 19.0, theme::attention().alpha(0.35), 1.0);
        p.label(place.inset(18.0, 0.0), text, theme::BODY, theme::text(), Align::Center);
    }

    // Input.

    fn click(&self, id: Id, button: Button) {
        self.notice.replace(None);
        match (id, button) {
            (Id::Row(index), Button::Right) => {
                self.choose_line(index);
                self.line_menu();
            }
            (Id::Column(_) | Id::Header | Id::Edge(_), Button::Right) => self.column_menu(),
            (Id::Stage | Id::Device(_), Button::Right) => self.chart_menu(),
            (_, Button::Right | Button::Middle | Button::Back | Button::Forward) => {}
            (Id::Control(Control::Close), _) => fade(self.hwnd.get()),
            (Id::Control(control), _) => frame::press(self.hwnd.get(), control),
            (Id::Page(page), _) => self.go(page),
            (Id::More, _) => self.more_menu(),
            (Id::Act(act), _) => self.act(act),
            (Id::Column(field), _) => {
                if !self.moved_column.replace(false) {
                    self.sort_by(field);
                }
            }
            (Id::Expand(index), _) => self.toggle(index),
            (Id::Device(device), _) => self.device.set(device),
            (Id::Engine(slot), _) => self.engine_menu(slot),
            (Id::Toggle(toggle), _) => self.flip(toggle),
            (Id::Choice(choice), _) => self.choice_menu(choice),
            (Id::DialogSwitch(index), _) => self.dialog_switch(index),
            (Id::DialogBrowse, _) => self.dialog_browse(),
            (Id::DialogOk, _) => self.dialog_ok(),
            (Id::DialogCancel, _) => _ = self.dialog.replace(None),
            _ => {}
        }
        self.repaint();
    }

    fn press(&self, id: Option<Id>, at: (f32, f32), count: u32, button: Button) {
        self.searching.set(id == Some(Id::Search));
        self.moved_column.set(false);
        match id {
            Some(Id::Row(index)) => {
                self.choose_line(index);
                if count == 2 && button == Button::Left {
                    self.toggle(index);
                }
            }
            Some(Id::Blank) => _ = self.chosen.replace(None),
            Some(Id::Edge(field)) if count == 2 => self.set_width(field, field.width()),
            Some(Id::Edge(field)) => self.grip.set(Some((at.0, self.width_of(field)))),
            Some(Id::ScrollBar) => self.drag_scroll_bar(at.1),
            Some(Id::Sideways) => self.drag_sideways(at.0),
            Some(Id::Search) if count == 2 => self.search.select_all(),
            Some(Id::Search) if self.search.is_empty() => {}
            _ => {}
        }
        self.repaint();
    }

    fn drag_scroll_bar(&self, y: f32) {
        self.scroll_to(scroll_offset(self.pane(self.area()), y, self.content_height()));
    }

    fn drag_sideways(&self, x: f32) {
        let list = self.list_area(self.area());
        let content = self.columns_width();
        let thumb = list.w * list.w / content.max(1.0);
        let share = (x - list.x - thumb / 2.0) / (list.w - thumb).max(1.0);
        self.scroll_sideways(share * (content - list.w));
    }

    fn key(&self, key: VIRTUAL_KEY) -> bool {
        if self.dialog.borrow().is_some() {
            match key {
                VK_ESCAPE => _ = self.dialog.replace(None),
                VK_RETURN => self.dialog_ok(),
                _ => return self.dialog_text.key(key) != Reaction::Ignored,
            }
            return true;
        }
        if ctrl_down() && key == VK_F {
            self.searching.set(true);
            self.search.select_all();
            if !self.page.get().is_list() {
                self.go(Page::Processes);
                self.searching.set(true);
            }
            return true;
        }
        if ctrl_down() && key == VK_N {
            self.act(Act::Run);
            return true;
        }
        if ctrl_down() && key == VK_TAB {
            let count = Page::ALL.len();
            let page = self.page.get();
            let at = Page::ALL.iter().position(|(known, ..)| *known == page).unwrap_or(0);
            let step = if key_down(VK_SHIFT) { count - 1 } else { 1 };
            self.go(Page::ALL[(at + step) % count].0);
            return true;
        }
        let height = self.pane(self.area()).h;
        match key {
            VK_ESCAPE => {
                self.search.set("");
                self.searching.set(false);
                self.chosen.replace(None);
                self.notice.replace(None);
                self.arrange();
            }
            VK_F5 => {
                self.measure();
                self.look_up(Lookup::Services);
                self.look_up(Lookup::Startup);
                self.look_up(Lookup::Hardware);
            }
            VK_UP | VK_DOWN if self.page.get() == Page::Performance => {
                self.step_device(key == VK_DOWN);
            }
            VK_UP | VK_DOWN => {
                // From the search field to its results, so that Delete ends a task.
                self.searching.set(false);
                self.step(key == VK_DOWN);
            }
            VK_PRIOR => self.scroll_to(self.scroll.get() - height),
            VK_NEXT => self.scroll_to(self.scroll.get() + height),
            _ if self.searching.get() => match self.search.key(key) {
                Reaction::Ignored => return false,
                Reaction::Moved => {}
                Reaction::Changed => self.arrange(),
            },
            VK_HOME => self.scroll_to(0.0),
            VK_END => self.scroll_to(f32::MAX),
            VK_DELETE => self.act(Act::End),
            VK_RETURN | VK_LEFT | VK_RIGHT | VK_SPACE => match self.chosen_line() {
                Some(index) => self.open(index, key),
                None => return false,
            },
            _ => return false,
        }
        true
    }

    fn character(&self, unit: u16) {
        if self.dialog.borrow().is_some() {
            self.dialog_text.character(unit);
            self.repaint();
        } else if self.page.get().is_list()
            // A space on a chosen line opens it.
            && (self.searching.get() || unit != u16::from(b' '))
            && self.search.character(unit)
        {
            // Typing searches, wherever the focus is.
            self.searching.set(true);
            self.scroll.set(0.0);
            self.arrange();
        }
    }
}

impl View for Tasks {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        let area = p.area();
        let page = self.page.get();
        let panels = if page == Page::Performance { self.panels(area) } else { Vec::new() };
        let key: Vec<u32> = panels
            .iter()
            .flat_map(|(place, _)| [place.x, place.y, place.w, place.h].map(f32::to_bits))
            .collect();
        p.background_with(key, |p| {
            let sheet = Self::sheet(area);
            p.well(sheet, 20.0, 0.20);
            p.glass(sheet, 20.0, 0.32);
            for &(panel, round) in &panels {
                p.well(panel, round, 0.18);
                p.glass(panel, round, 0.35);
            }
        });
        self.draw_sidebar(p);
        let new = p.spring_from(("enter", page), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
        p.faded(0.15 + 0.85 * new, |p| {
            match page {
                Page::Performance => self.draw_performance(p),
                Page::Settings => self.draw_settings(p),
                _ => self.draw_list(p),
            }
            self.draw_toolbar(p);
        });
        self.draw_title(p);
        self.draw_notice(p);
        self.draw_dialog(p);
    }

    fn input(&self, _: HWND, input: Input<Id>) {
        match input {
            Input::Press { id, at, count, button } => self.press(id, at, count, button),
            Input::Move { at, held: Some(Id::ScrollBar) } => self.drag_scroll_bar(at.1),
            Input::Move { at, held: Some(Id::Sideways) } => self.drag_sideways(at.0),
            Input::Move { at, held: Some(Id::Edge(field)) } => {
                if let Some((start, width)) = self.grip.get() {
                    self.set_width(field, width + at.0 - start);
                }
            }
            Input::Move { at, held: Some(Id::Column(field)) } => self.drag_column(field, at),
            Input::Move { .. } => {}
            Input::Click { id, button, .. } => self.click(id, button),
            Input::Wheel { notches, sideways, .. } => {
                if self.dialog.borrow().is_some() {
                } else if sideways {
                    self.scroll_sideways(self.sideways.get() + notches * 90.0);
                } else if key_down(VK_SHIFT) {
                    self.scroll_sideways(self.sideways.get() - notches * 90.0);
                } else {
                    self.scroll_to(self.scroll.get() - notches * 110.0);
                }
            }
            _ => {}
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_NCCALCSIZE => return frame::calculate(),
            WM_NCHITTEST => {
                let zones = self.title_zones.borrow();
                return Some(frame::hit_test(hwnd, l, TITLE, &zones));
            }
            WM_SIZE => {
                self.resized(w.0 as u32 == SIZE_MINIMIZED);
                return None;
            }
            WM_TIMER if w.0 == MEASURE_TIMER => {
                let interval = pace(hwnd, self.saved.borrow().interval);
                if interval != 0 {
                    self.set_timer(interval);
                }
                self.measure();
            }
            WM_TIMER if w.0 == ARRANGE_TIMER => {
                // SAFETY: our own live window.
                let _ = unsafe { KillTimer(Some(hwnd), ARRANGE_TIMER) };
                self.arranges.set(false);
                self.arrange();
            }
            WM_ACTIVATE => {
                let back = w.0 as u32 & 0xffff == WA_INACTIVE;
                if let Err(error) = actions::step_back(back) {
                    tracing::debug!(%error, "the priority stays as it is");
                }
                // Up to date at once when somebody looks again.
                if !back && self.serial.get() > 0 && self.saved.borrow().interval != 0 {
                    self.set_timer(10);
                }
                return None;
            }
            WM_APP_ANSWER => self.take_answers(),
            WM_APP_TRAY if matches!(l.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP) => self.show_again(),
            WM_APP_SHOW => {
                self.show_again();
                if w.0 == 1 {
                    self.sort_by_network();
                }
            }
            WM_KEYDOWN => {
                if !self.key(VIRTUAL_KEY(w.0 as u16)) {
                    return None;
                }
                self.repaint();
            }
            WM_CHAR => self.character(w.0 as u16),
            WM_CLOSE => fade(hwnd),
            // SAFETY: no pointers are passed.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

#[cfg(test)]
mod tests;
