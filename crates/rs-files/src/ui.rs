//! The window: tabs, navigation, selection, keyboard, menus.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use anyhow::Context;
use rs_ipc::config::Config;
use rs_ui::{
    clipboard,
    field::{Field, Reaction, ctrl_down, key_down},
    frame::{self, Control},
    geometry::{Rect, rect},
    glass::Edge,
    image::Icon,
    menu::{self, Item},
    monitor::{Screen, cursor},
    painter::{Painter, scroll_offset},
    programs, redirect, shell, theme,
    view::{
        Button, Input, Position, View, ViewOptions, ViewWindow, content_rect, content_size, fade,
        from_screen, request_repaint,
    },
    window::run_message_loop,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::DataExchange::IsClipboardFormatAvailable,
        UI::{
            Input::KeyboardAndMouse::{
                GetDoubleClickTime, ReleaseCapture, VIRTUAL_KEY, VK_A, VK_BACK, VK_C, VK_D,
                VK_DELETE, VK_DOWN, VK_E, VK_END, VK_ESCAPE, VK_F, VK_F2, VK_F3, VK_F4, VK_F5,
                VK_HOME, VK_L, VK_LEFT, VK_N, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
                VK_T, VK_TAB, VK_UP, VK_V, VK_W, VK_X, VK_Z,
            },
            WindowsAndMessaging::{
                GetForegroundWindow, KillTimer, MA_NOACTIVATE, PostMessageW, PostQuitMessage,
                SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SW_HIDE, SW_MAXIMIZE,
                SW_SHOW, SetForegroundWindow, SetTimer, SetWindowTextW, ShowWindow,
                SystemParametersInfoW, WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_COPYDATA,
                WM_DESTROY, WM_DEVICECHANGE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEACTIVATE,
                WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCHITTEST, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER,
                WS_EX_APPWINDOW,
            },
        },
    },
    core::HSTRING,
};

use crate::{
    cards,
    dragdrop::{self, DropZone, Registration},
    draw::{Layout, TITLE_BAR, marquee_rect},
    entry::{self, Column, Entry, Group, Order},
    facts::{Facts, Total},
    grid::{Grid, ROW},
    history::Known,
    holders::{self, Held, Kind},
    newfiles::Template,
    ops::{self, Clip, Operation, Undo},
    others::{self, Others},
    places::{self, Drive, Location, Place},
    shellmenu,
    shellspace::Device,
    state::{self, Mode, Saved},
    tab::Tab,
    transfer::Progress,
    watch::Watch,
    worker::{Answer, Worker},
};

const WM_APP_ANSWER: u32 = WM_APP + 1;
const WM_APP_CHANGED: u32 = WM_APP + 2;
const WM_APP_DONE: u32 = WM_APP + 3;
const WM_APP_CHECKED: u32 = WM_APP + 4;
const TRANSFER_TIMER: usize = 21;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    List,
    Address,
    Search,
    Rename,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Tab(usize),
    CloseTab(usize),
    NewTab,
    Control(Control),
    Back,
    Forward,
    Up,
    Refresh,
    Address,
    Crumb(usize),
    Search,
    ClearSearch,
    New,
    Cut,
    Copy,
    Paste,
    Rename,
    Delete,
    Sort,
    View,
    More,
    Details,
    EmptyBin,
    Restore,
    Place(usize),
    Usual(usize),
    Drive(usize),
    /// A phone or a camera.
    Device(usize),
    Column(Column),
    /// The left edge of a column title, for a new width.
    Edge(Column),
    /// The arrow behind a crumb.
    Chevron(usize),
    Filter,
    HomeList(HomeList),
    /// A row of the list on the home page.
    Known(usize),
    Star(usize),
    Item(usize),
    Blank,
    RenameField,
    ScrollBar,
    /// Something is being copied or moved.
    Transfer(usize),
    Pause(usize),
    Stop(usize),
    /// The page before or after in the details.
    Page(bool),
}

/// The lists on the home page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HomeList {
    Recent,
    Favorites,
    Shared,
}

/// A row of the sidebar.
pub enum Side {
    Line,
    Place(Location, String),
    /// One that was opened often.
    File(Entry),
}

impl Side {
    pub fn height(&self) -> f32 {
        if matches!(self, Self::Line) { 11.0 } else { 35.0 }
    }

    pub fn location(&self) -> Option<&Location> {
        match self {
            Self::Place(location, _) => Some(location),
            _ => None,
        }
    }
}

mod extra;
mod sizes;
mod tear;
mod tip;

pub use tear::Place as WindowPlace;

type Checked = (Option<Operation>, Option<Held>);
type Finished = Result<Option<Undo>, String>;

pub struct Files {
    pub tabs: RefCell<Vec<Tab>>,
    pub active: Cell<usize>,
    pub mode: Cell<Mode>,
    pub order: Cell<Order>,
    pub group: Cell<Group>,
    pub saved: RefCell<Saved>,
    /// Where the edge of a column was gripped, and the width it had.
    grip: Cell<Option<(f32, f32)>>,
    /// Tabs that were closed, the last one last.
    closed: RefCell<Vec<Location>>,
    pub tab_width: Cell<f32>,
    /// What was typed before Tab was pressed, what it became, and how often.
    completion: RefCell<Option<(String, String, usize)>>,
    pub known: RefCell<Known>,
    pub home_list: Cell<HomeList>,
    /// The folder on screen, and since when.
    stay: RefCell<Option<(PathBuf, Instant)>>,
    templates: RefCell<Vec<Template>>,
    asked: RefCell<Option<PathBuf>>,
    facts: RefCell<Option<Facts>>,
    total: RefCell<Option<Total>>,
    pub details: Cell<bool>,
    pub previews: bool,
    pub show_extensions: Cell<bool>,
    /// Whether a card appears when the pointer rests on a file.
    hover_info: Cell<bool>,
    folder_sizes: Cell<bool>,
    other_programs: bool,
    sizes: RefCell<sizes::Sizes>,
    /// Those that are being counted.
    counting: RefCell<HashSet<PathBuf>>,
    tip: RefCell<Option<tip::Tip>>,
    show_hidden: Cell<bool>,
    pub focus: Cell<Focus>,
    pub address: Field,
    pub search: Field,
    pub rename: Field,
    /// The file whose name is being changed.
    pub renaming: RefCell<Option<PathBuf>>,
    pub rename_place: Cell<Rect>,
    pub usual: Vec<Place>,
    pinned: RefCell<Vec<PathBuf>>,
    pub drives: RefCell<Vec<Drive>>,
    /// Phones and cameras.
    pub devices: RefCell<Vec<Device>>,
    /// With the frame in which they were last drawn.
    icons: RefCell<HashMap<String, (Option<Icon>, u64)>>,
    frame: Cell<u64>,
    /// File type names by extension.
    kinds: RefCell<HashMap<String, String>>,
    worker: OnceCell<Worker>,
    answers: OnceCell<Receiver<Answer>>,
    finished: (Sender<Finished>, Receiver<Finished>),
    /// What was looked at before it is moved or deleted, and who has it open.
    checked: (Sender<Checked>, Receiver<Checked>),
    watch: RefCell<Option<(PathBuf, Watch)>>,
    /// Shown pale until they are pasted.
    pub cut: RefCell<HashSet<PathBuf>>,
    undo: RefCell<Vec<Undo>>,
    redo: RefCell<Vec<Undo>>,
    /// What the running operation takes back.
    undoing: Cell<bool>,
    redoing: Cell<bool>,
    pub notice: RefCell<Option<String>>,
    pub transfers: RefCell<Vec<Arc<Progress>>>,
    /// Operations that are not finished.
    running: Cell<usize>,
    /// The window is closed, but something is still being copied.
    leaving: Cell<bool>,
    typed: RefCell<(String, Option<Instant>)>,
    /// A rectangle drawn with the mouse, in the coordinates of the content.
    pub marquee: Cell<Option<(Position, Position)>>,
    before_marquee: RefCell<std::collections::BTreeSet<usize>>,
    /// Where an item was pressed, until it is dragged or released.
    pressed: Cell<Option<(usize, (f32, f32))>>,
    /// A file was pressed while another window was in front, which stays there until the button is
    /// released: the file may be on its way into it.
    waits: Cell<bool>,
    /// The drive, place or recent file that was clicked once. A second click opens it.
    pub marked: Cell<Option<Id>>,
    /// How often another location was opened, and the count at the first press of a double click.
    steps: Cell<usize>,
    pressed_at: Cell<usize>,
    /// When and where a click opened something. Those who press more often than twice do not want to
    /// open whatever comes below the pointer.
    entered: Cell<Option<(Instant, Position)>>,
    /// A tab that has left the window and hangs on the pointer.
    pub torn: RefCell<Option<rs_ui::ghost::Ghost>>,
    pub drop_target: RefCell<Option<PathBuf>>,
    pub title_zones: RefCell<Vec<Rect>>,
    pub content_height: Cell<f32>,
    pub sidebar_scroll: Cell<f32>,
    pub sidebar_height: Cell<f32>,
    /// Where the mark in the sidebar is, or was.
    pub sidebar_mark: Cell<f32>,
    pub maximized: Cell<bool>,
    /// The last size that was not maximized, in points.
    normal_size: Cell<(f32, f32)>,
    hwnd: Cell<HWND>,
}

/// What the command line asks for.
#[derive(Default)]
pub struct Start {
    pub tab: Option<Tab>,
    pub reveal: Vec<PathBuf>,
    /// Where the last window was, if it does not matter.
    pub place: Option<WindowPlace>,
}

pub fn run(config: Config, start: Start) -> anyhow::Result<()> {
    let age = || rs_ui::view::process_age().as_secs_f64() * 1000.0;
    let began = age();
    theme::apply_all(&config);
    let saved = state::load();
    let at = start.place.map(|place| POINT { x: place.left.max(0) + 60, y: place.top.max(0) });
    let screen = Screen::at(at.unwrap_or_else(cursor));
    let files = Rc::new(Files::new(&config, &saved));
    let (width, height) = (screen.px(saved.width), screen.px(saved.height));
    let work = screen.work;
    let (width, height) = (width.min(work.right - work.left), height.min(work.bottom - work.top));
    let left = work.left + (work.right - work.left - width) / 2;
    let top = work.top + (work.bottom - work.top - height) / 2;
    let centered = RECT { left, top, right: left + width, bottom: top + height };
    let options = ViewOptions {
        class: "rs-files",
        title: "Files",
        rect: start.place.map_or(centered, WindowPlace::rect),
        scale: screen.scale,
        style: frame::STYLE,
        ex_style: WS_EX_APPWINDOW,
        edge: Edge::Window,
    };
    let window =
        ViewWindow::create(&options, Rc::clone(&files)).context("could not create the window")?;
    let hwnd = window.hwnd();
    let made = age();
    files.attach(hwnd)?;
    window.animate_in(false);
    files.tabs.replace(vec![start.tab.unwrap_or_else(|| Tab::new(Location::Home))]);
    files.tabs.borrow_mut()[0].reveal = start.reveal;
    files.load();
    let ready = age();
    // SAFETY: our own live window.
    let _ = unsafe {
        ShowWindow(
            hwnd,
            if saved.maximized && start.place.is_none() { SW_MAXIMIZE } else { SW_SHOW },
        )
    };
    tracing::info!(began, made, ready, visible = age(), "milliseconds since the start");
    // What nobody sees can wait until the window is there.
    programs::dress(hwnd, "files");
    let zone: Weak<dyn DropZone> = Rc::downgrade(&(Rc::clone(&files) as Rc<dyn DropZone>));
    let drops = Registration::new(hwnd, zone)
        .inspect_err(|error| tracing::warn!(%error, "files cannot be dropped here"));
    run_message_loop().context("the message loop failed")?;
    drop(drops);
    files.watch.replace(None);
    Ok(())
}

impl Files {
    fn new(config: &Config, saved: &Saved) -> Self {
        Self {
            tabs: RefCell::new(vec![Tab::new(Location::Home)]),
            active: Cell::new(0),
            mode: Cell::new(saved.look.mode),
            order: Cell::new(saved.look.order),
            group: Cell::new(saved.look.group),
            saved: RefCell::new(saved.clone()),
            grip: Cell::new(None),
            closed: RefCell::default(),
            tab_width: Cell::new(0.0),
            completion: RefCell::default(),
            known: RefCell::default(),
            home_list: Cell::new(HomeList::Recent),
            stay: RefCell::default(),
            templates: RefCell::default(),
            asked: RefCell::default(),
            facts: RefCell::default(),
            total: RefCell::default(),
            details: Cell::new(saved.details),
            previews: config.files.thumbnails,
            show_extensions: Cell::new(config.files.show_extensions),
            hover_info: Cell::new(config.files.hover_info),
            folder_sizes: Cell::new(config.files.folder_sizes),
            other_programs: config.files.other_programs,
            sizes: RefCell::default(),
            counting: RefCell::default(),
            tip: RefCell::default(),
            show_hidden: Cell::new(config.files.show_hidden),
            focus: Cell::new(Focus::List),
            address: Field::default(),
            search: Field::default(),
            rename: Field::default(),
            renaming: RefCell::default(),
            rename_place: Cell::default(),
            usual: places::usual_folders(),
            pinned: RefCell::new(saved.pinned.clone()),
            drives: RefCell::default(),
            devices: RefCell::default(),
            icons: RefCell::default(),
            frame: Cell::default(),
            kinds: RefCell::default(),
            worker: OnceCell::new(),
            answers: OnceCell::new(),
            finished: mpsc::channel(),
            checked: mpsc::channel(),
            watch: RefCell::default(),
            cut: RefCell::default(),
            undo: RefCell::default(),
            redo: RefCell::default(),
            undoing: Cell::new(false),
            redoing: Cell::new(false),
            notice: RefCell::default(),
            transfers: RefCell::default(),
            running: Cell::new(0),
            leaving: Cell::new(false),
            typed: RefCell::default(),
            marquee: Cell::new(None),
            before_marquee: RefCell::default(),
            pressed: Cell::new(None),
            waits: Cell::new(false),
            marked: Cell::new(None),
            steps: Cell::new(0),
            pressed_at: Cell::new(0),
            entered: Cell::new(None),
            torn: RefCell::default(),
            drop_target: RefCell::default(),
            title_zones: RefCell::default(),
            content_height: Cell::new(0.0),
            sidebar_scroll: Cell::new(0.0),
            sidebar_height: Cell::new(0.0),
            sidebar_mark: Cell::new(0.0),
            maximized: Cell::new(saved.maximized),
            normal_size: Cell::new((saved.width, saved.height)),
            hwnd: Cell::default(),
        }
    }

    fn attach(&self, hwnd: HWND) -> std::io::Result<()> {
        self.hwnd.set(hwnd);
        let (worker, answers) = Worker::start(hwnd, WM_APP_ANSWER)?;
        worker.drives();
        worker.known();
        worker.templates();
        let _ = self.worker.set(worker);
        let _ = self.answers.set(answers);
        Ok(())
    }

    pub fn with_tab<R>(&self, body: impl FnOnce(&Tab) -> R) -> R {
        body(&self.tabs.borrow()[self.active.get()])
    }

    fn change_tab<R>(&self, body: impl FnOnce(&mut Tab) -> R) -> R {
        body(&mut self.tabs.borrow_mut()[self.active.get()])
    }

    fn repaint(&self) {
        request_repaint(self.hwnd.get());
    }

    fn scale(&self) -> f32 {
        frame::scale(self.hwnd.get())
    }

    fn window_layout(&self) -> Layout {
        let (width, height) = content_size(self.hwnd.get());
        let scale = self.scale().max(0.5);
        self.layout(rect(0.0, 0.0, width as f32 / scale, height as f32 / scale))
    }

    // Facts for drawing.

    pub fn is_empty(&self) -> bool {
        self.with_tab(|tab| tab.entries.is_empty())
    }

    pub fn can_paste(&self) -> bool {
        const CF_HDROP: u32 = 15;
        // SAFETY: no pointers are passed.
        unsafe { IsClipboardFormatAvailable(CF_HDROP) }.is_ok() || ops::shell_on_clipboard()
    }

    pub fn drive(&self, path: &Path) -> Option<Drive> {
        let root = path.ancestors().last()?;
        self.drives.borrow().iter().find(|drive| drive.path == root).cloned()
    }

    /// The sidebar from top to bottom.
    pub fn sidebar(&self) -> Vec<Side> {
        let folder = |path: &Path, name: String| Side::Place(Location::Folder(path.into()), name);
        let mut rows = vec![Side::Place(Location::Home, "Home".to_owned())];
        rows.extend(self.usual.iter().map(|place| folder(&place.path, place.name.clone())));
        let pinned = self.pinned.borrow();
        rows.extend(pinned.iter().map(|path| folder(path, places::folder_name(path))));
        drop(pinned);
        rows.extend(self.often().into_iter().map(|entry| {
            if entry.is_dir { folder(&entry.path, entry.name) } else { Side::File(entry) }
        }));
        rows.push(Side::Line);
        rows.push(Side::Place(Location::Computer, "This PC".into()));
        let drives = self.drives.borrow();
        rows.extend(drives.iter().map(|drive| folder(&drive.path, drive.name.clone())));
        let devices = self.devices.borrow();
        rows.extend(devices.iter().map(|it| Side::Place(it.location(), it.title.clone())));
        rows.push(Side::Line);
        for (name, title) in [
            (redirect::NETWORK, "Network"),
            (redirect::TOOLS, "Windows Tools"),
            (redirect::CONTROL_PANEL, "Control Panel"),
        ] {
            let location = Location::Shell { name: name.into(), title: title.into() };
            rows.push(Side::Place(location, title.into()));
        }
        rows.push(Side::Place(Location::RecycleBin, "Recycle Bin".into()));
        rows
    }

    /// Its sign is drawn, all others have pictures.
    pub fn is_downloads(&self, path: &Path) -> bool {
        self.usual.iter().any(|place| place.name == "Downloads" && place.path == path)
    }

    /// Requests the picture the first time it is on screen.
    pub fn icon(&self, key: &str, source: &Path, size: u32, preview: bool) -> Option<Icon> {
        let now = self.frame.get();
        if let Some((known, used)) = self.icons.borrow_mut().get_mut(key) {
            *used = now;
            return known.clone();
        }
        self.icons.borrow_mut().insert(key.to_owned(), (None, now));
        if let Some(worker) = self.worker.get() {
            worker.picture(key.to_owned(), source, size, preview, None);
        }
        None
    }

    /// Large pictures add up, so those nobody looks at any more make room.
    fn take_icon(&self, key: String, icon: Option<Icon>) {
        const MOST: usize = 4 << 20; // pixels
        let now = self.frame.get();
        let mut icons = self.icons.borrow_mut();
        icons.insert(key, (icon, now));
        let pixels = |icon: &Option<Icon>| icon.as_ref().map_or(0, |icon| icon.image.pixels.len());
        if icons.values().map(|(icon, _)| pixels(icon)).sum::<usize>() > MOST {
            icons.retain(|_, (icon, used)| icon.is_none() || *used + 1 >= now);
        }
    }

    pub fn kind(&self, entry: &Entry) -> String {
        if entry.is_shell && !entry.is_dir && entry.extension().is_empty() {
            return String::new();
        }
        let extension = if entry.is_dir { "\\".into() } else { entry.extension() };
        if let Some(known) = self.kinds.borrow().get(&extension) {
            return known.clone();
        }
        self.kinds.borrow_mut().insert(extension.clone(), String::new());
        if let Some(worker) = self.worker.get() {
            let key = format!("kind|{extension}");
            let kind = Some((extension, entry.is_dir));
            worker.picture(key, &entry.path, 16, false, kind);
        }
        String::new()
    }

    // Where items are.

    pub fn grid(&self, tab: &Tab, list: Rect) -> Grid {
        Grid::new(list, self.mode.get(), tab.entries.len(), &tab.headings)
    }

    fn content(&self, tab: &Tab, list: Rect) -> f32 {
        if tab.location.is_overview() {
            self.content_height.get()
        } else {
            self.grid(tab, list).height()
        }
    }

    fn scroll_to(&self, offset: f32) {
        let list = self.window_layout().list;
        self.change_tab(|tab| {
            let limit = (self.content(tab, list) - list.h).max(0.0);
            tab.scroll = offset.clamp(0.0, limit);
        });
        self.repaint();
    }

    fn reveal_focus(&self) {
        let list = self.window_layout().list;
        let (scroll, place) = self.with_tab(|tab| {
            (tab.scroll, tab.focus.map(|index| self.grid(tab, list).item(index, 0.0)))
        });
        if let Some(place) = place {
            let (top, bottom) = (place.y - list.y - 4.0, place.bottom() - list.y + 4.0);
            self.scroll_to(scroll.min(top).max(bottom - list.h));
        }
    }

    // Going places.

    fn open(&self, location: Location) {
        self.end_editing();
        self.change_tab(|tab| {
            // The very first location is not a step from "Home".
            let fresh = tab.serial == 0 && tab.back.is_empty();
            if fresh {
                tab.location = location;
            } else if tab.location != location {
                tab.go(location);
            }
        });
        self.notice.replace(None);
        self.load();
    }

    /// Asks for the contents of the current location.
    fn load(&self) {
        const SLOW: Duration = Duration::from_millis(200);
        let Some(worker) = self.worker.get() else { return };
        let started = Instant::now();
        self.marked.set(None);
        self.steps.set(self.steps.get() + 1);
        // Previews of other folders are not needed any more.
        self.icons.borrow_mut().retain(|key, _| !key.starts_with("pre|"));
        let location = self.with_tab(|tab| tab.location.clone());
        if !matches!(location, Location::Search { .. }) {
            self.search.set("");
        }
        self.leave_folder(location.folder().map(Path::to_owned));
        self.apply_look();
        // SAFETY: our own live window; the string outlives the call.
        let _ = unsafe { SetWindowTextW(self.hwnd.get(), &HSTRING::from(location.title())) };
        self.reload(worker, location);
        self.start_watching();
        if started.elapsed() > SLOW {
            tracing::warn!(time = ?started.elapsed(), "the window had to wait");
        }
    }

    fn reload(&self, worker: &Worker, location: Location) {
        if location.is_overview() {
            worker.drives();
            worker.known();
        }
        let is_search = matches!(location, Location::Search { .. });
        let serial = worker.list(location, self.show_hidden.get());
        self.change_tab(|tab| {
            tab.serial = serial;
            tab.loading = true;
            if is_search {
                tab.stale = true;
            }
        });
        self.repaint();
    }

    fn refresh(&self) {
        if let Some(worker) = self.worker.get() {
            let location = self.with_tab(|tab| tab.location.clone());
            self.reload(worker, location);
        }
    }

    fn start_watching(&self) {
        let folder = self.with_tab(|tab| tab.location.folder().map(Path::to_owned));
        let same = self.watch.borrow().as_ref().map(|(path, _)| path.clone()) == folder;
        if same {
            return;
        }
        let old = self.watch.take();
        drop(old);
        self.watch.replace(folder.and_then(|folder| {
            let watch = Watch::start(&folder, self.hwnd.get(), WM_APP_CHANGED, 0)?;
            Some((folder, watch))
        }));
    }

    fn step(&self, forward: bool) {
        self.end_editing();
        if self.change_tab(|tab| tab.step(forward)) {
            self.load();
        }
    }

    fn up(&self) {
        if let Some(parent) = self.with_tab(|tab| tab.location.parent()) {
            self.open(parent);
        }
    }

    fn new_tab(&self, location: Location) {
        self.end_editing();
        self.tabs.borrow_mut().push(Tab::new(location));
        self.active.set(self.tabs.borrow().len() - 1);
        self.load();
    }

    fn switch_tab(&self, index: usize) {
        self.end_editing();
        if index < self.tabs.borrow().len() && self.active.replace(index) != index {
            self.load();
        }
    }

    fn close_tab(&self, index: usize) {
        if self.tabs.borrow().len() == 1 {
            return self.close();
        }
        self.end_editing();
        let closed = self.tabs.borrow_mut().remove(index);
        self.closed.borrow_mut().push(closed.location);
        let active = self.active.get();
        let last = self.tabs.borrow().len() - 1;
        self.active.set(if index < active { active - 1 } else { active }.min(last));
        self.load();
    }

    fn close(&self) {
        // SAFETY: our own window; posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(self.hwnd.get()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    fn take_answers(&self) {
        let Some(answers) = self.answers.get() else { return };
        while let Ok(answer) = answers.try_recv() {
            match answer {
                Answer::Listing { serial, entries } => {
                    let (order, group) = (self.order.get(), self.group.get());
                    let mut tabs = self.tabs.borrow_mut();
                    let Some(tab) = tabs.iter_mut().find(|tab| tab.serial == serial) else {
                        continue;
                    };
                    tab.loading = false;
                    match entries {
                        Ok(entries) => {
                            tab.problem = None;
                            tab.fill(entries, order, group);
                        }
                        Err(error) => {
                            tab.entries.clear();
                            tab.selected.clear();
                            tab.problem = Some(problem_text(&error));
                        }
                    }
                    drop(tabs);
                    self.end_editing_if_gone();
                    self.sort_by_size();
                    self.count_folders();
                    if self.with_tab(|tab| tab.focus.is_some() && !tab.selected.is_empty()) {
                        self.reveal_focus();
                    } else {
                        self.scroll_to(self.with_tab(|tab| tab.scroll));
                    }
                }
                Answer::Found { serial, entries, finished } => {
                    let (order, group) = (self.order.get(), self.group.get());
                    let mut tabs = self.tabs.borrow_mut();
                    if let Some(tab) = tabs.iter_mut().find(|tab| tab.serial == serial) {
                        tab.loading = !finished;
                        tab.add(entries, order, group);
                    }
                }
                Answer::Drives(drives) => _ = self.drives.replace(drives),
                Answer::Devices(devices) => _ = self.devices.replace(devices),
                Answer::Facts(facts) => _ = self.facts.replace(Some(facts)),
                Answer::FolderSize(path, bytes) => self.take_size(path, bytes),
                Answer::FolderSizes => {
                    self.counting.borrow_mut().clear();
                    self.sort_by_size();
                }
                Answer::Brief(path, rows) => self.tip_rows(&path, rows),
                Answer::Total(total) => {
                    self.tip_total(&total);
                    if self.asked.borrow().as_ref() == Some(&total.path) {
                        self.total.replace(Some(total));
                    }
                }
                Answer::Known(known) => _ = self.known.replace(known),
                Answer::Templates(templates) => _ = self.templates.replace(templates),
                Answer::Icon(key, icon) => self.take_icon(key, icon),
                Answer::Kind(extension, text) => {
                    self.kinds.borrow_mut().insert(extension, text);
                }
            }
        }
        self.repaint();
    }

    // Doing things with files.

    /// First looks whether another program has one of the files open. Only then can it be said who.
    fn run_operation(&self, operation: Operation) {
        if operation.needs().is_empty() {
            self.start_operation(operation);
            return;
        }
        self.look_for_holders(operation, None);
    }

    /// On a thread of its own. With `held`, its programs are closed before.
    fn look_for_holders(&self, operation: Operation, held: Option<Held>) {
        let (sender, target) = (self.checked.0.clone(), self.hwnd.get().0 as isize);
        self.running.set(self.running.get() + 1);
        let work = move || {
            let items = operation.needs();
            if let Some(held) = held {
                holders::release(&held, items);
            }
            let held = holders::find(items);
            let _ = sender.send((Some(operation), held));
            // SAFETY: posting from another thread is allowed; no pointers are passed.
            let _ = unsafe {
                PostMessageW(Some(HWND(target as *mut _)), WM_APP_CHECKED, WPARAM(0), LPARAM(0))
            };
        };
        if let Err(error) = std::thread::Builder::new().name("holders".into()).spawn(work) {
            tracing::error!(%error, "could not start a thread");
            self.running.set(self.running.get().saturating_sub(1));
        }
    }

    fn take_checked(&self) {
        while let Ok((operation, held)) = self.checked.1.try_recv() {
            self.running.set(self.running.get().saturating_sub(1));
            match (operation, held) {
                (Some(operation), None) => _ = self.start_operation(operation),
                (Some(operation), Some(held)) => self.ask_about(operation, held),
                (None, held) => self.tell_holders(held),
            }
        }
    }

    /// Who has it open, and whether to close that.
    fn ask_about(&self, operation: Operation, held: Held) {
        let name = held.file.file_name().unwrap_or_default().display().to_string();
        let can_close = held.holders.iter().any(|holder| holder.kind != Kind::System);
        let is_hidden = held.holders.iter().any(|holder| holder.kind == Kind::Hidden);
        let mut names: Vec<&str> = held
            .holders
            .iter()
            .filter(|holder| !can_close || holder.kind != Kind::System)
            .map(|holder| holder.name.as_str())
            .collect();
        names.dedup();
        let who = match names.as_slice() {
            [one] => (*one).to_owned(),
            [one, two] => format!("{one} and {two}"),
            [one, more @ ..] => format!("{one} and {} others", more.len()),
            [] => "Another program".to_owned(),
        };
        let mut items =
            vec![Item::new(0, format!("{who} has \u{201c}{name}\u{201d} open")).enabled(false)];
        if can_close {
            items.push(if is_hidden {
                Item::new(1, "End it and go on (unsaved work is lost)").glyph('\u{E711}').danger()
            } else {
                Item::new(1, "Close it and go on").glyph('\u{E711}')
            });
        }
        items.push(Item::new(2, "Look again").glyph('\u{E72C}'));
        items.push(Item::new(3, "Try anyway").glyph('\u{E768}'));
        items.push(Item::new(4, "Cancel").glyph('\u{E8BB}'));
        match menu::show(items, cursor(), false) {
            Some(1) => {
                self.notice.replace(Some(format!("Waiting for {who} to close")));
                self.look_for_holders(operation, Some(held));
            }
            Some(2) => self.look_for_holders(operation, None),
            Some(3) => _ = self.start_operation(operation),
            _ => {}
        }
        self.repaint();
    }

    /// The same as a question from the menu.
    fn who_has_it(&self) {
        let items = self.with_tab(Tab::paths);
        let (sender, target) = (self.checked.0.clone(), self.hwnd.get().0 as isize);
        self.running.set(self.running.get() + 1);
        let work = move || {
            let _ = sender.send((None, holders::find(&items)));
            // SAFETY: as above.
            let _ = unsafe {
                PostMessageW(Some(HWND(target as *mut _)), WM_APP_CHECKED, WPARAM(0), LPARAM(0))
            };
        };
        if let Err(error) = std::thread::Builder::new().name("holders".into()).spawn(work) {
            tracing::error!(%error, "could not start a thread");
            self.running.set(self.running.get().saturating_sub(1));
        }
    }

    fn tell_holders(&self, held: Option<Held>) {
        let text = match held {
            None => "No program keeps it from being moved or deleted".to_owned(),
            Some(held) => {
                let name = held.file.file_name().unwrap_or_default().display();
                let mut names: Vec<&str> =
                    held.holders.iter().map(|holder| holder.name.as_str()).collect();
                names.dedup();
                format!("{name} is open in {}", names.join(", "))
            }
        };
        self.notice.replace(Some(text));
        self.repaint();
    }

    fn start_operation(&self, operation: Operation) -> Option<Arc<Progress>> {
        let (sender, target) = (self.finished.0.clone(), self.hwnd.get().0 as isize);
        self.notice.replace(None);
        self.running.set(self.running.get() + 1);
        let progress = operation.progress();
        if let Some(progress) = &progress {
            self.transfers.borrow_mut().push(Arc::clone(progress));
            // SAFETY: our own live window; no callback is passed.
            unsafe { SetTimer(Some(self.hwnd.get()), TRANSFER_TIMER, 80, None) };
        }
        ops::start_watched(operation, progress.clone(), move |result| {
            let result = result.map_err(|error| error.message().trim().to_owned());
            let _ = sender.send(result);
            // SAFETY: posting from another thread is allowed; no pointers are passed.
            let _ = unsafe {
                let window = HWND(target as *mut _);
                PostMessageW(Some(window), WM_APP_DONE, WPARAM(0), LPARAM(0))
            };
        });
        progress
    }

    fn take_finished(&self) {
        while let Ok(result) = self.finished.1.try_recv() {
            self.running.set(self.running.get().saturating_sub(1));
            match result {
                // What takes back an undo is a redo, and the other way round.
                Ok(Some(undo)) if self.undoing.replace(false) => self.redo.borrow_mut().push(undo),
                Ok(Some(undo)) => {
                    if !self.redoing.replace(false) {
                        self.redo.borrow_mut().clear();
                    }
                    self.undo.borrow_mut().push(undo);
                }
                Ok(None) => {}
                Err(problem) => {
                    self.undoing.set(false);
                    self.redoing.set(false);
                    self.notice.replace(Some(problem));
                }
            }
        }
        self.transfers.borrow_mut().retain(|progress| {
            let finished = progress.finished.load(Ordering::Relaxed);
            if finished
                && let Ok(mut problem) = progress.problem.lock()
                && let Some(problem) = problem.take()
            {
                self.notice.replace(Some(problem));
            }
            !finished
        });
        if self.transfers.borrow().is_empty() {
            // SAFETY: our own live window.
            let _ = unsafe { KillTimer(Some(self.hwnd.get()), TRANSFER_TIMER) };
        }
        if self.leaving.get() && self.running.get() == 0 {
            return fade(self.hwnd.get());
        }
        self.refresh();
        if let Some(worker) = self.worker.get() {
            worker.drives(); // free space has changed
        }
    }

    fn undo(&self) {
        let last = self.undo.borrow_mut().pop();
        if let Some(undo) = last {
            self.undoing.set(true);
            self.run_operation(Operation::Undo(undo));
        }
    }

    fn put_on_clipboard(&self, cut: bool) {
        let items = self.with_tab(Tab::paths);
        if items.is_empty() {
            return;
        }
        if self.with_tab(|tab| tab.selection().any(|entry| entry.is_shell)) {
            // They stay where they are, so this can only be a copy.
            if let Err(error) = ops::copy_shell(&items) {
                self.notice.replace(Some(error.message()));
            }
            return self.repaint();
        }
        let clip = Clip { items, cut };
        match ops::set_clipboard(&clip) {
            Ok(()) => {
                let pale = if cut { clip.items.into_iter().collect() } else { HashSet::new() };
                self.cut.replace(pale);
            }
            Err(error) => _ = self.notice.replace(Some(error.message())),
        }
        self.repaint();
    }

    fn paste(&self, to: Option<PathBuf>) {
        let folder = to.or_else(|| self.with_tab(|tab| tab.location.folder().map(Path::to_owned)));
        let Some(to) = folder else { return };
        let Some(clip) = ops::clipboard() else {
            if ops::shell_on_clipboard() {
                self.run_operation(Operation::PasteShell { to });
            }
            return;
        };
        self.change_tab(|tab| {
            let names = clip.items.iter().filter_map(|item| item.file_name());
            tab.reveal = names.map(|name| to.join(name)).collect();
        });
        if clip.cut {
            self.cut.take();
            ops::clear_clipboard();
            // Cut and pasted into the same folder: nothing to do.
            if clip.items.iter().all(|item| item.parent() == Some(&to)) {
                return self.repaint();
            }
            self.run_operation(Operation::Move { items: clip.items, to });
        } else {
            self.run_operation(Operation::Copy { items: clip.items, to });
        }
    }

    fn delete(&self, forever: bool) {
        let items = self.with_tab(Tab::paths);
        if items.is_empty() || self.is_shell() {
            return;
        }
        if self.with_tab(|tab| tab.location == Location::RecycleBin) {
            let question = format!("Delete {} permanently", count_text(items.len()));
            if self.confirm(&question) {
                self.run_operation(Operation::Purge(items));
            }
        } else if forever {
            self.run_operation(Operation::Delete(items));
        } else {
            self.run_operation(Operation::Recycle(items));
        }
    }

    /// A small menu instead of a dialog: one more click, right where the pointer is.
    fn confirm(&self, question: &str) -> bool {
        let items = vec![
            Item::new(1, question).glyph('\u{E74D}').danger(),
            Item::new(2, "Cancel").glyph('\u{E711}'),
        ];
        menu::show(items, cursor(), false) == Some(1)
    }

    fn create(&self, folder: bool) {
        let Some(parent) = self.with_tab(|tab| tab.location.folder().map(Path::to_owned)) else {
            return;
        };
        let path = if folder {
            entry::free_name(&parent, "New folder", "")
        } else {
            entry::free_name(&parent, "New file", ".txt")
        };
        // Quick enough to do here, so that the name can be typed at once.
        let operation = if folder {
            Operation::NewFolder(path.clone())
        } else {
            Operation::NewFile(path.clone())
        };
        self.create_with(operation, path, folder);
    }

    /// Makes something new, and lets its name be typed.
    fn create_with(&self, operation: Operation, path: PathBuf, folder: bool) {
        match ops::run(operation) {
            Ok(undo) => {
                self.undo.borrow_mut().extend(undo);
                self.renaming.replace(Some(path.clone()));
                self.set_rename_text(&path, folder);
                self.focus.set(Focus::Rename);
                self.change_tab(|tab| tab.reveal = vec![path]);
                self.refresh();
            }
            Err(error) => _ = self.notice.replace(Some(error.message())),
        }
        self.repaint();
    }

    fn start_rename(&self) {
        let entry = self.with_tab(|tab| {
            let can = tab.location != Location::RecycleBin;
            // Of several, the one that was chosen last shows the box.
            let focus = tab.focus.filter(|index| tab.selected.contains(index));
            let focus = focus.or(tab.selected.first().copied());
            focus.and_then(|index| tab.entries.get(index)).filter(|e| can && !e.is_shell).cloned()
        });
        let Some(entry) = entry else { return };
        self.set_rename_text(&entry.path, entry.is_dir);
        self.renaming.replace(Some(entry.path));
        self.focus.set(Focus::Rename);
        self.repaint();
    }

    /// Selects the name without the extension, which should rarely change.
    fn set_rename_text(&self, path: &Path, is_dir: bool) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.rename.set(&name);
        let stem = if is_dir {
            name.as_str()
        } else {
            name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem)
        };
        let stem = if stem.is_empty() { &name } else { stem };
        self.rename.select(0, stem.encode_utf16().count());
    }

    fn commit_rename(&self) {
        let Some(path) = self.renaming.take() else { return };
        self.focus.set(Focus::List);
        let name = self.rename.text().trim().to_owned();
        let unchanged = path.file_name().is_some_and(|old| old.to_string_lossy() == name);
        if !unchanged {
            match entry::name_problem(&name) {
                Some(problem) => _ = self.notice.replace(Some(problem.into())),
                None if self.with_tab(|tab| tab.selected.len() > 1) => {
                    let mut items = self.with_tab(Tab::paths);
                    // The one with the box gets the first number.
                    items.sort_by_key(|item| *item != path);
                    let stem = if path.is_dir() {
                        name
                    } else {
                        name.rsplit_once('.').map_or(name.clone(), |(stem, _)| stem.to_owned())
                    };
                    self.run_operation(Operation::RenameAll { items, stem });
                }
                None => {
                    self.change_tab(|tab| tab.reveal = vec![path.with_file_name(&name)]);
                    self.run_operation(Operation::Rename { item: path, name });
                }
            }
        }
        self.repaint();
    }

    fn end_editing(&self) {
        if self.focus.get() == Focus::Rename {
            self.commit_rename();
        }
        self.focus.set(Focus::List);
    }

    /// The file being renamed may have been deleted by someone else.
    fn end_editing_if_gone(&self) {
        let gone = self.renaming.borrow().as_ref().is_some_and(|path| {
            self.with_tab(|tab| tab.entries.iter().all(|entry| entry.path != *path))
        });
        if gone {
            self.renaming.replace(None);
            self.focus.set(Focus::List);
        }
    }

    fn open_selection(&self) {
        let entries: Vec<Entry> = self.with_tab(|tab| tab.selection().cloned().collect());
        let in_bin = self.with_tab(|tab| tab.location == Location::RecycleBin);
        if in_bin {
            return;
        }
        if let [entry] = entries.as_slice()
            && let Some(location) = self.inside(entry)
        {
            return self.open(location);
        }
        let (folders, files): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| e.is_dir);
        for folder in folders.into_iter().take(10) {
            if let Some(location) = self.inside(&folder) {
                self.new_tab(location);
            }
        }
        for file in files.into_iter().take(20) {
            if file.is_shell { self.start_shell(file.path) } else { self.open_file(file.path) }
        }
    }

    pub fn is_shell(&self) -> bool {
        self.with_tab(|tab| matches!(tab.location, Location::Shell { .. }))
    }

    /// Starts something from a thread that may wait.
    fn start(&self, path: PathBuf, verb: &'static str) {
        let path = path.display().to_string();
        let spawned = std::thread::Builder::new().name("start".into()).spawn(move || {
            // SAFETY: COM for this short-lived thread.
            let _ = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                )
            };
            let result = match verb {
                "" => shell::launch(&path),
                "runas" => shell::launch_elevated(&path),
                _ => shell::invoke(&path, verb),
            };
            if let Err(error) = result {
                tracing::warn!(%error, path, verb, "could not start it");
            }
            // The properties window belongs to this thread and would close with it.
            if verb == "properties" {
                let _ = run_message_loop_while_windows_exist();
            }
        });
        if let Err(error) = spawned {
            tracing::error!(%error, "could not start a thread");
        }
    }

    fn terminal(&self, folder: &Path) {
        use std::os::windows::process::CommandExt;
        const NEW_CONSOLE: u32 = 0x10;
        let result = std::process::Command::new("powershell.exe")
            .arg("-NoLogo")
            .current_dir(folder)
            .creation_flags(NEW_CONSOLE)
            .spawn();
        if let Err(error) = result {
            self.notice.replace(Some(error.to_string()));
        }
    }

    fn new_window(&self) {
        self.window_at(self.with_tab(|tab| tab.location.folder().map(Path::to_owned)).as_deref());
    }

    fn window_at(&self, folder: Option<&Path>) {
        let result = std::env::current_exe()
            .and_then(|program| std::process::Command::new(program).args(folder).spawn());
        if let Err(error) = result {
            self.notice.replace(Some(error.to_string()));
        }
    }

    fn compress(&self) {
        let items = self.with_tab(Tab::paths);
        let Some(first) = items.first() else { return };
        let Some(folder) = first.parent() else { return };
        let stem = if items.len() == 1 {
            first.file_stem().unwrap_or_default().to_string_lossy().into_owned()
        } else {
            places::folder_name(folder)
        };
        let archive = entry::free_name(folder, &stem, ".zip");
        self.change_tab(|tab| tab.reveal = vec![archive.clone()]);
        self.run_operation(Operation::Compress { items, archive });
        self.notice.replace(Some("Compressing...".into()));
    }

    fn extract(&self) {
        let archives = self.with_tab(|tab| {
            tab.selection().filter(|entry| entry.is_archive()).cloned().collect::<Vec<_>>()
        });
        for entry in archives {
            let Some(folder) = entry.path.parent() else { continue };
            let stem = entry.path.file_stem().unwrap_or_default().to_string_lossy();
            let to = entry::free_name(folder, stem.trim_end_matches(".tar"), "");
            self.change_tab(|tab| tab.reveal = vec![to.clone()]);
            self.run_operation(Operation::Extract { archive: entry.path.clone(), to });
            self.notice.replace(Some("Extracting...".into()));
        }
    }

    fn set_wallpaper(&self, path: &Path) {
        let mut name: Vec<u16> = HSTRING::from(path).iter().copied().chain([0]).collect();
        // SAFETY: the string is NUL-terminated and outlives the call.
        let result = unsafe {
            SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                Some(name.as_mut_ptr().cast()),
                SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
            )
        };
        if let Err(error) = result {
            self.notice.replace(Some(error.message()));
        }
    }

    // Menus.

    /// The point below a zone, on the screen.
    fn below(&self, x: f32, y: f32) -> POINT {
        rs_ui::view::to_screen(self.hwnd.get(), (x, y))
    }

    fn sort_items(&self) -> Vec<Item> {
        let order = self.order.get();
        let columns = [
            (Column::Name, "Name"),
            (Column::Modified, "Date modified"),
            (Column::Kind, "Type"),
            (Column::Size, "Size"),
            (Column::Created, "Date created"),
        ];
        let mut items: Vec<Item> = columns
            .iter()
            .zip(SORT_BY..)
            .map(|((column, name), id)| Item::new(id, *name).checked(order.by == *column))
            .collect();
        items.push(Item::separator());
        items.push(Item::new(ASCENDING, "Ascending").checked(!order.descending));
        items.push(Item::new(DESCENDING, "Descending").checked(order.descending));
        items.push(Item::separator());
        items.push(Item::submenu("Group by", self.group_items()).glyph('\u{F168}'));
        items
    }

    fn view_items(&self) -> Vec<Item> {
        let mode = self.mode.get();
        let mut items: Vec<Item> = Mode::ALL
            .iter()
            .zip(VIEW_AS..)
            .map(|((known, title), id)| Item::new(id, *title).checked(*known == mode))
            .collect();
        items.extend([
            Item::separator(),
            Item::new(SHOW_HIDDEN, "Hidden files").checked(self.show_hidden.get()).hint("Ctrl+H"),
            Item::new(SHOW_EXTENSIONS, "File extensions").checked(self.show_extensions.get()),
            Item::new(HOVER_INFO, "Info when pointing at a file").checked(self.hover_info.get()),
            Item::new(FOLDER_SIZES, "Sizes of folders").checked(self.folder_sizes.get()),
            Item::new(SHOW_DETAILS, "Details pane").checked(self.details.get()).hint("Alt+P"),
            Item::separator(),
            Item::new(SAME_VIEW, "Use this view for all folders").glyph('\u{E8A9}'),
        ]);
        items
    }

    fn new_items(&self) -> Vec<Item> {
        let mut items = vec![
            Item::new(NEW_FOLDER, "Folder").glyph('\u{E8F4}').hint("Ctrl+Shift+N"),
            Item::new(NEW_LINK, "Shortcut...").glyph('\u{E71B}'),
            Item::separator(),
            Item::new(NEW_FILE, "Text file").glyph('\u{E8A5}'),
        ];
        let templates = self.templates.borrow();
        items.extend(
            templates
                .iter()
                .take(20)
                .zip(NEW_FROM..)
                .map(|(template, id)| Item::new(id, template.title.clone()).glyph('\u{E8A5}')),
        );
        items
    }

    fn item_menu(&self) {
        let (entries, in_bin, is_search) = self.with_tab(|tab| {
            let entries: Vec<Entry> = tab.selection().cloned().collect();
            let is_search = matches!(tab.location, Location::Search { .. });
            (entries, tab.location == Location::RecycleBin, is_search)
        });
        let Some(first) = entries.first().cloned() else { return };
        let single = entries.len() == 1;
        let mut others = None;
        let items = if in_bin {
            vec![
                Item::new(RESTORE, "Restore").glyph('\u{E7A7}'),
                Item::separator(),
                Item::new(DELETE, "Delete permanently").glyph('\u{E74D}').hint("Del"),
            ]
        } else if first.is_shell {
            vec![
                Item::new(OPEN, "Open").glyph('\u{E8E5}').hint("Enter"),
                Item::separator(),
                Item::new(COPY, "Copy").glyph('\u{E8C8}').hint("Ctrl+C"),
                Item::new(PROPERTIES, "Properties").glyph('\u{E90F}').hint("Alt+Enter"),
                Item::new(MORE, "More options").glyph('\u{E712}'),
            ]
        } else {
            let mut items = vec![Item::new(OPEN, "Open").glyph('\u{E8E5}').hint("Enter")];
            if first.is_dir {
                items.push(Item::new(OPEN_TAB, "Open in new tab").glyph('\u{E8A7}'));
                items.push(Item::new(OPEN_WINDOW, "Open in new window").glyph('\u{E8A7}'));
            } else if single {
                items.push(Item::new(OPEN_WITH, "Open with...").glyph('\u{E7AC}'));
            }
            let extension = first.extension();
            const PRINTED: [&str; 9] =
                ["pdf", "doc", "docx", "txt", "jpg", "jpeg", "png", "xls", "xlsx"];
            if single && PRINTED.contains(&extension.as_str()) {
                items.push(Item::new(PRINT, "Print").glyph('\u{E749}'));
            }
            if single && ["exe", "bat", "cmd", "msi", "lnk"].contains(&extension.as_str()) {
                items.push(Item::new(ELEVATED, "Run as administrator").glyph('\u{E7EF}'));
            }
            if is_search {
                items.push(Item::new(SHOW_FOLDER, "Open file location").glyph('\u{E838}'));
            }
            items.push(Item::separator());
            items.push(Item::new(CUT, "Cut").glyph('\u{E8C6}').hint("Ctrl+X"));
            items.push(Item::new(COPY, "Copy").glyph('\u{E8C8}').hint("Ctrl+C"));
            if single && first.is_dir && self.can_paste() {
                items.push(Item::new(PASTE_INTO, "Paste into folder").glyph('\u{E77F}'));
            }
            items.push(Item::new(COPY_PATH, "Copy path").glyph('\u{E71B}').hint("Ctrl+Shift+C"));
            items.push(Item::separator());
            items.push(Item::new(RENAME, "Rename").glyph('\u{E8AC}').hint("F2"));
            items.push(Item::new(DELETE, "Delete").glyph('\u{E74D}').hint("Del"));
            items.push(Item::separator());
            if entries.iter().any(Entry::is_archive) {
                items.push(Item::new(EXTRACT, "Extract to folder").glyph('\u{E8B7}'));
            }
            items.push(Item::new(COMPRESS, "Compress to ZIP").glyph('\u{E7B8}'));
            items.push(
                Item::submenu(
                    "Send to",
                    vec![
                        Item::new(TO_DESKTOP, "Desktop (shortcut)").glyph('\u{E8FC}'),
                        Item::new(LINK, "Shortcut in this folder").glyph('\u{E71B}'),
                        Item::separator(),
                        Item::new(COPY_TO, "Copy to folder...").glyph('\u{F413}'),
                        Item::new(MOVE_TO, "Move to folder...").glyph('\u{E8DE}'),
                    ],
                )
                .glyph('\u{E72D}'),
            );
            if single && first.is_dir {
                let pinned = self.pinned.borrow().contains(&first.path);
                let text = if pinned { "Remove from sidebar" } else { "Add to sidebar" };
                items.push(Item::new(PIN, text).glyph('\u{E718}'));
                items.push(Item::new(TERMINAL, "Open in terminal").glyph('\u{E756}'));
            }
            if !entries.iter().any(|entry| entry.is_dir) {
                let (star, text) =
                    favorite_text(entries.iter().all(|entry| self.is_favorite(&entry.path)));
                items.push(Item::new(FAVORITE, text).glyph(star));
            }
            let picture = ["jpg", "jpeg", "png", "bmp", "webp"].contains(&extension.as_str());
            if single && picture {
                items.push(Item::new(WALLPAPER, "Set as wallpaper").glyph('\u{E771}'));
            }
            others = self.add_others(&mut items);
            items.push(Item::separator());
            items.push(Item::new(HOLDERS, "Who has it open?").glyph('\u{E716}'));
            items.push(Item::new(PROPERTIES, "Properties").glyph('\u{E90F}').hint("Alt+Enter"));
            items.push(Item::new(MORE, "More options").glyph('\u{E712}'));
            items
        };
        self.repaint();
        self.choose_from(items, others);
    }

    /// Puts the entries of WinRAR and others below ours.
    fn add_others(&self, items: &mut Vec<Item>) -> Option<Others> {
        if !self.other_programs {
            return None;
        }
        let (folder, paths) = self.with_tab(|tab| {
            let paths = tab.paths();
            let folder = paths.first().and_then(|path| path.parent()).map(Path::to_owned);
            (folder.or_else(|| tab.location.folder().map(Path::to_owned)), paths)
        });
        let (others, more) = others::find(&folder?, &paths, OTHERS);
        if !more.is_empty() {
            items.push(Item::separator());
            items.extend(more);
        }
        Some(others)
    }

    fn choose_from(&self, items: Vec<Item>, others: Option<Others>) {
        let Some(choice) = menu::show(items, cursor(), false) else { return };
        match others.filter(|others| others.knows(choice)) {
            Some(others) => {
                if let Err(error) = others.run(self.hwnd.get(), choice) {
                    tracing::warn!(%error, "another program did not do what it offered");
                    self.notice.replace(Some(error.message()));
                    self.repaint();
                }
            }
            None => self.menu_command(choice),
        }
    }

    fn folder_menu(&self) {
        let location = self.with_tab(|tab| tab.location.clone());
        let mut items = vec![
            Item::submenu("View", self.view_items()).glyph('\u{E8A9}'),
            Item::submenu("Sort by", self.sort_items()).glyph('\u{E8CB}'),
            Item::new(REFRESH, "Refresh").glyph('\u{E72C}').hint("F5"),
            Item::separator(),
        ];
        let mut others = None;
        if location.folder().is_some() {
            items.extend([
                Item::submenu("New", self.new_items()).glyph('\u{E710}'),
                Item::new(PASTE, "Paste")
                    .glyph('\u{E77F}')
                    .hint("Ctrl+V")
                    .enabled(self.can_paste()),
                Item::new(UNDO, "Undo")
                    .glyph('\u{E7A7}')
                    .hint("Ctrl+Z")
                    .enabled(!self.undo.borrow().is_empty()),
                Item::separator(),
                Item::new(TERMINAL, "Open in terminal").glyph('\u{E756}'),
                Item::new(COPY_PATH, "Copy path").glyph('\u{E71B}'),
            ]);
            others = self.add_others(&mut items);
            items.extend([
                Item::separator(),
                Item::new(PROPERTIES, "Properties").glyph('\u{E90F}'),
                Item::new(MORE, "More options").glyph('\u{E712}'),
            ]);
        } else if location == Location::RecycleBin {
            let empty = Item::new(EMPTY_BIN, "Empty Recycle Bin").glyph('\u{E74D}').danger();
            items.push(empty.enabled(!self.is_empty()));
        }
        self.choose_from(items, others);
    }

    fn place_menu(&self, location: Location) {
        let Some(path) = location.folder().map(Path::to_owned) else { return };
        let pinned = self.pinned.borrow().contains(&path);
        let mut items = vec![
            Item::new(OPEN, "Open").glyph('\u{E8E5}'),
            Item::new(OPEN_TAB, "Open in new tab").glyph('\u{E8A7}'),
            Item::new(OPEN_WINDOW, "Open in new window").glyph('\u{E8A7}'),
            Item::new(TERMINAL, "Open in terminal").glyph('\u{E756}'),
        ];
        if pinned {
            items.push(Item::new(PIN, "Remove from sidebar").glyph('\u{E77A}'));
        } else if path.parent().is_some() && !self.usual.iter().any(|place| place.path == path) {
            items.push(Item::new(PIN, "Add to sidebar").glyph('\u{E718}'));
        }
        let often = self.known.borrow().often.iter().any(|entry| entry.path == path);
        if often {
            items.push(Item::new(FORGET, "Remove from the lists").glyph('\u{E711}'));
        }
        items.extend(self.drive_items(&path));
        items.push(Item::separator());
        items.push(Item::new(PROPERTIES, "Properties").glyph('\u{E90F}'));
        items.push(Item::new(MORE, "More options").glyph('\u{E712}'));
        match menu::show(items, cursor(), false) {
            Some(OPEN_WINDOW) => self.window_at(Some(&path)),
            Some(EJECT) => self.start(path, "eject"),
            Some(FORMAT) => self.format_drive(&path),
            Some(MORE) => self.windows_menu_of(&path),
            Some(OPEN) => self.open(location),
            Some(OPEN_TAB) => self.new_tab(location),
            Some(TERMINAL) => self.terminal(&path),
            Some(PIN) => self.toggle_pin(path),
            Some(FORGET) => {
                if let Some(worker) = self.worker.get() {
                    worker.forget(path);
                }
            }
            Some(PROPERTIES) => self.start(path, "properties"),
            _ => {}
        }
    }

    fn toggle_pin(&self, path: PathBuf) {
        let mut pinned = self.pinned.borrow_mut();
        match pinned.iter().position(|known| *known == path) {
            Some(index) => _ = pinned.remove(index),
            None => pinned.push(path),
        }
        drop(pinned);
        self.save_state();
        self.repaint();
    }

    fn menu_command(&self, command: u32) {
        let folder = self.with_tab(|tab| tab.location.folder().map(Path::to_owned));
        let paths = self.with_tab(Tab::paths);
        let first = paths.first().cloned();
        let target = first.clone().or_else(|| folder.clone());
        match command {
            OPEN => self.open_selection(),
            OPEN_TAB => {
                for path in paths.into_iter().filter(|path| path.is_dir()).take(10) {
                    self.new_tab(Location::Folder(path));
                }
            }
            OPEN_WITH => first.into_iter().for_each(|path| self.start(path, "openas")),
            ELEVATED => first.into_iter().for_each(|path| self.start(path, "runas")),
            SHOW_FOLDER => {
                first.into_iter().for_each(|path| self.show_in_folder(path));
            }
            CUT => self.put_on_clipboard(true),
            COPY => self.put_on_clipboard(false),
            PASTE => self.paste(None),
            PASTE_INTO => self.paste(first),
            COPY_PATH => self.copy_paths(),
            RENAME => self.start_rename(),
            DELETE => self.delete(false),
            HOLDERS => self.who_has_it(),
            COMPRESS => self.compress(),
            EXTRACT => self.extract(),
            FAVORITE => {
                let on = !paths.iter().all(|path| self.is_favorite(path));
                self.set_favorite(paths, on);
            }
            PIN => first.into_iter().for_each(|path| self.toggle_pin(path)),
            TERMINAL => {
                let folder = first.filter(|path| path.is_dir()).or(folder);
                if let Some(folder) = folder {
                    self.terminal(&folder);
                }
            }
            WALLPAPER => first.iter().for_each(|path| self.set_wallpaper(path)),
            PROPERTIES => target.into_iter().for_each(|path| self.start(path, "properties")),
            MORE => self.windows_menu(),
            NEW_FOLDER => self.create(true),
            NEW_FILE => self.create(false),
            NEW_LINK => self.new_shortcut(),
            NEW_FROM.. if command < NEW_FROM + 20 => {
                self.new_from_template((command - NEW_FROM) as usize);
            }
            OPEN_WINDOW => first.iter().for_each(|path| self.window_at(Some(path))),
            PRINT => first.into_iter().for_each(|path| self.start(path, "print")),
            TO_DESKTOP => self.send_to_desktop(),
            LINK => self.create_links(),
            COPY_TO => self.send_to_folder(false),
            MOVE_TO => self.send_to_folder(true),
            SAME_VIEW => self.use_look_everywhere(),
            GROUP_BY.. if command < GROUP_BY + 5 => {
                self.set_group(GROUPS[(command - GROUP_BY) as usize].0);
            }
            VIEW_AS.. if command < VIEW_AS + 6 => {
                self.set_mode(Mode::ALL[(command - VIEW_AS) as usize].0);
            }
            REFRESH => self.refresh(),
            UNDO => self.undo(),
            RESTORE => {
                if !paths.is_empty() {
                    self.run_operation(Operation::Restore(paths));
                }
            }
            EMPTY_BIN => {
                if self.confirm("Empty the Recycle Bin permanently") {
                    self.run_operation(Operation::EmptyRecycleBin);
                }
            }
            ASCENDING | DESCENDING => {
                self.set_order(Order { descending: command == DESCENDING, ..self.order.get() });
            }
            SORT_BY.. if command < SORT_BY + 5 => {
                let by =
                    [Column::Name, Column::Modified, Column::Kind, Column::Size, Column::Created]
                        [(command - SORT_BY) as usize];
                self.set_order(Order { by, ..self.order.get() });
            }
            SHOW_HIDDEN => {
                self.show_hidden.set(!self.show_hidden.get());
                save_setting("show_hidden", self.show_hidden.get());
                self.refresh();
            }
            HOVER_INFO => {
                self.hover_info.set(!self.hover_info.get());
                save_setting("hover_info", self.hover_info.get());
            }
            FOLDER_SIZES => {
                self.folder_sizes.set(!self.folder_sizes.get());
                save_setting("folder_sizes", self.folder_sizes.get());
                self.count_folders();
            }
            SHOW_EXTENSIONS => {
                self.show_extensions.set(!self.show_extensions.get());
                save_setting("show_extensions", self.show_extensions.get());
            }
            SHOW_DETAILS => self.details.set(!self.details.get()),
            _ => {}
        }
        self.repaint();
    }

    fn copy_paths(&self) {
        let mut paths = self.with_tab(Tab::paths);
        if paths.is_empty() {
            paths.extend(self.with_tab(|tab| tab.location.folder().map(Path::to_owned)));
        }
        let text: Vec<String> =
            paths.iter().map(|path| format!("\"{}\"", path.display())).collect();
        if let Err(error) = clipboard::set_text(&text.join("\r\n")) {
            self.notice.replace(Some(error.message()));
        }
    }

    /// The menu with the entries of all installed programs.
    fn windows_menu(&self) {
        let items = self.with_tab(Tab::paths);
        let folder = self.with_tab(|tab| match &tab.location {
            Location::Folder(path) | Location::Search { root: path, .. } => Some(path.clone()),
            Location::Shell { name, .. } => Some(PathBuf::from(name)),
            _ => None,
        });
        let Some(folder) = folder else { return };
        if let Err(error) = shellmenu::show(self.hwnd.get(), &folder, &items, cursor()) {
            tracing::warn!(%error, "the menu failed");
        }
        self.refresh();
    }

    fn set_order(&self, order: Order) {
        self.order.set(order);
        self.change_tab(|tab| tab.sort(order, self.group.get()));
        self.sort_by_size();
        self.keep_look();
        self.repaint();
    }

    fn set_mode(&self, mode: Mode) {
        self.mode.set(mode);
        self.count_folders();
        self.keep_look();
        self.scroll_to(self.with_tab(|tab| tab.scroll));
        self.reveal_focus();
    }

    // Mouse.

    /// Fixed places open with one click. Drives, phones, and files and folders that were opened
    /// lately need two, as in a list of files.
    fn is_button(&self, id: Id) -> bool {
        let is_fixed = |location: &Location| match location {
            Location::Folder(path) => {
                self.usual.iter().any(|place| place.path == *path)
                    || self.pinned.borrow().contains(path)
            }
            place => !self.devices.borrow().iter().any(|device| device.location() == *place),
        };
        match id {
            Id::Place(index) => {
                self.sidebar().get(index).and_then(Side::location).is_some_and(is_fixed)
            }
            Id::Usual(index) => self.quick().get(index).is_some_and(|(_, stays)| *stays),
            _ => false,
        }
    }

    /// Goes to a place in the sidebar or on the home page, or opens a file there.
    fn enter(&self, id: Id, button: Button) {
        let go = |location: Location| {
            if button == Button::Middle { self.new_tab(location) } else { self.open(location) }
        };
        match id {
            Id::Place(index) => match self.sidebar().into_iter().nth(index) {
                Some(Side::Place(location, _)) => go(location),
                Some(Side::File(entry)) if button == Button::Left => self.open_file(entry.path),
                _ => {}
            },
            Id::Usual(index) => {
                if let Some((place, _)) = self.quick().into_iter().nth(index) {
                    go(Location::Folder(place.path));
                }
            }
            Id::Known(index) => match self.home_rows().into_iter().nth(index) {
                Some(entry) if entry.is_dir => go(Location::Folder(entry.path)),
                Some(entry) if button == Button::Left => self.open_file(entry.path),
                _ => {}
            },
            Id::Drive(index) => {
                let path = self.drives.borrow().get(index).map(|drive| drive.path.clone());
                path.into_iter().for_each(|path| go(Location::Folder(path)));
            }
            Id::Device(index) => {
                let place = self.devices.borrow().get(index).map(Device::location);
                place.into_iter().for_each(go);
            }
            _ => {}
        }
    }

    fn click(&self, id: Id, button: Button, at: (f32, f32)) {
        if button == Button::Right {
            return match id {
                Id::Item(_) => self.item_menu(),
                Id::Blank => {
                    self.change_tab(|tab| tab.selected.clear());
                    self.folder_menu();
                }
                Id::Place(index) => match self.sidebar().into_iter().nth(index) {
                    Some(Side::Place(location, _)) => self.place_menu(location),
                    Some(Side::File(entry)) => self.known_menu(&entry),
                    _ => {}
                },
                Id::Usual(index) => {
                    if let Some((place, _)) = self.quick().into_iter().nth(index) {
                        self.place_menu(Location::Folder(place.path));
                    }
                }
                Id::Known(index) | Id::Star(index) => {
                    if let Some(entry) = self.home_rows().get(index) {
                        self.known_menu(entry);
                    }
                }
                Id::Drive(index) => {
                    let path = self.drives.borrow().get(index).map(|drive| drive.path.clone());
                    path.into_iter().for_each(|path| self.place_menu(Location::Folder(path)));
                }
                Id::Tab(index) | Id::CloseTab(index) => self.tab_menu(index),
                Id::Column(_) | Id::Edge(_) => self.column_menu(),
                _ => {}
            };
        }
        let go = |location: Location| {
            if button == Button::Middle { self.new_tab(location) } else { self.open(location) }
        };
        match id {
            Id::Tab(index) | Id::CloseTab(index) if button == Button::Middle => {
                self.close_tab(index);
            }
            Id::Item(index) if button == Button::Middle => {
                let folder = self.with_tab(|tab| {
                    tab.entries.get(index).filter(|entry| entry.is_dir).map(|e| e.path.clone())
                });
                folder.into_iter().for_each(|path| self.new_tab(Location::Folder(path)));
            }
            // The left button opens some of these with a double click, see `press`.
            Id::Place(_) | Id::Usual(_) | Id::Known(_) | Id::Drive(_) | Id::Device(_) => {
                if button == Button::Middle {
                    self.enter(id, button);
                } else if button == Button::Left && self.is_button(id) {
                    self.enter(id, button);
                    self.entered.set(Some((Instant::now(), at)));
                }
            }
            Id::Crumb(index) => {
                let crumb = self.with_tab(|tab| tab.location.crumbs().into_iter().nth(index));
                crumb.into_iter().for_each(|(_, location)| go(location));
            }
            _ if button != Button::Left => {}
            Id::Tab(index) => self.switch_tab(index),
            Id::CloseTab(index) => self.close_tab(index),
            Id::NewTab => self.new_tab(Location::Home),
            Id::Chevron(index) => self.crumb_menu(index),
            Id::Filter => self.filter_menu(at),
            Id::HomeList(list) => {
                self.home_list.set(list);
                self.repaint();
            }
            Id::Star(index) => {
                if let Some(entry) = self.home_rows().into_iter().nth(index) {
                    let on = !self.is_favorite(&entry.path);
                    self.set_favorite(vec![entry.path], on);
                }
            }
            Id::Control(Control::Close) => self.close(),
            Id::Control(control) => frame::press(self.hwnd.get(), control),
            Id::Back => self.step(false),
            Id::Forward => self.step(true),
            Id::Up => self.up(),
            Id::Refresh => self.refresh(),
            Id::Address => {}
            Id::ClearSearch => {
                self.search.set("");
                self.leave_search();
            }
            Id::New => self.drop_down(self.new_items(), at),
            Id::Sort => self.drop_down(self.sort_items(), at),
            Id::View => self.drop_down(self.view_items(), at),
            Id::Cut => self.menu_command(CUT),
            Id::Copy => self.menu_command(COPY),
            Id::Paste => self.menu_command(PASTE),
            Id::Rename => self.menu_command(RENAME),
            Id::Delete => self.menu_command(DELETE),
            Id::Details => self.menu_command(SHOW_DETAILS),
            Id::Page(forward) => self.turn_page(forward),
            Id::EmptyBin => self.menu_command(EMPTY_BIN),
            Id::Restore => self.menu_command(RESTORE),
            Id::More => self.more_menu(at),
            Id::Column(by) => {
                let order = self.order.get();
                let descending = order.by == by && !order.descending;
                self.set_order(Order { by, descending });
            }
            Id::Pause(index) => {
                if let Some(progress) = self.transfers.borrow().get(index) {
                    progress.paused.fetch_xor(true, Ordering::Relaxed);
                }
            }
            Id::Stop(index) => {
                if let Some(progress) = self.transfers.borrow().get(index) {
                    progress.cancelled.store(true, Ordering::Relaxed);
                }
            }
            Id::Item(_)
            | Id::Transfer(_)
            | Id::Blank
            | Id::Search
            | Id::RenameField
            | Id::ScrollBar
            | Id::Edge(_) => {}
        }
    }

    fn drop_down(&self, items: Vec<Item>, at: (f32, f32)) {
        let place = self.below(at.0 - 20.0, crate::draw::TITLE_BAR + crate::draw::TOOLBAR + 40.0);
        if let Some(choice) = menu::show(items, place, false) {
            self.menu_command(choice);
        }
    }

    fn more_menu(&self, at: (f32, f32)) {
        let in_folder = self.with_tab(|tab| tab.location.folder().is_some());
        let selected = self.with_tab(|tab| !tab.selected.is_empty());
        const ALL: u32 = 200;
        const WINDOW: u32 = 201;
        const INVERT: u32 = 202;
        const DEFAULT: u32 = 203;
        const REDO: u32 = 204;
        const REOPEN: u32 = 205;
        let items = vec![
            Item::new(UNDO, "Undo")
                .glyph('\u{E7A7}')
                .hint("Ctrl+Z")
                .enabled(!self.undo.borrow().is_empty()),
            Item::new(REDO, "Redo")
                .glyph('\u{E7A6}')
                .hint("Ctrl+Y")
                .enabled(!self.redo.borrow().is_empty()),
            Item::separator(),
            Item::new(ALL, "Select all").glyph('\u{E8B3}').hint("Ctrl+A"),
            Item::new(INVERT, "Invert selection").glyph('\u{E762}'),
            Item::separator(),
            Item::new(COPY_PATH, "Copy path").glyph('\u{E71B}').enabled(in_folder),
            Item::new(TERMINAL, "Open in terminal").glyph('\u{E756}').enabled(in_folder),
            Item::new(WINDOW, "New window").glyph('\u{E8A7}').hint("Ctrl+N"),
            Item::separator(),
            Item::new(PROPERTIES, "Properties").glyph('\u{E90F}').enabled(in_folder),
            Item::new(MORE, "Windows menu").glyph('\u{E712}').enabled(in_folder || selected),
            Item::separator(),
            Item::new(REOPEN, "Reopen closed tab")
                .glyph('\u{E7A7}')
                .hint("Ctrl+Shift+T")
                .enabled(!self.closed.borrow().is_empty()),
            Item::new(DEFAULT, "Open folders of other programs here")
                .checked(crate::defaults::is_ours()),
        ];
        let place = self.below(at.0 - 20.0, crate::draw::TITLE_BAR + crate::draw::TOOLBAR + 40.0);
        match menu::show(items, place, false) {
            Some(ALL) => self.change_tab(Tab::select_all),
            Some(WINDOW) => self.new_window(),
            Some(INVERT) => self.change_tab(Tab::invert),
            Some(REDO) => self.redo(),
            Some(REOPEN) => self.reopen_tab(),
            Some(DEFAULT) => self.toggle_default(),
            Some(choice) => self.menu_command(choice),
            None => {}
        }
        self.repaint();
    }

    fn press(&self, id: Option<Id>, button: Button, at: (f32, f32), count: u32) {
        let id_is = |wanted: Id| id == Some(wanted);
        if !id_is(Id::RenameField) && self.focus.get() == Focus::Rename {
            self.commit_rename();
        }
        let layout = self.window_layout();
        // SAFETY: no arguments.
        let limit = Duration::from_millis(unsafe { GetDoubleClickTime() }.into());
        let hasty = self.entered.get().is_some_and(|(when, place)| {
            let near = (at.0 - place.0).abs() < 6.0 && (at.1 - place.1).abs() < 6.0;
            near && when.elapsed() < limit
        });
        // Both presses have to be in the same place, and not be left over from the one before.
        let twice = count == 2 && self.pressed_at.get() == self.steps.get();
        if count == 1 {
            self.pressed_at.set(if hasty { usize::MAX } else { self.steps.get() });
        }
        if button == Button::Left {
            self.marked.set(None);
        }
        match id {
            Some(
                id @ (Id::Place(_) | Id::Usual(_) | Id::Known(_) | Id::Drive(_) | Id::Device(_)),
            ) if button == Button::Left => {
                self.focus.set(Focus::List);
                if self.is_button(id) {
                    // One click is enough, see `click`.
                } else if twice {
                    self.enter(id, button);
                    self.entered.set(Some((Instant::now(), at)));
                } else {
                    self.marked.set(Some(id));
                }
            }
            Some(Id::Address) if button == Button::Left => {
                if self.focus.replace(Focus::Address) == Focus::Address {
                    let x = at.0 - layout.address.x - 12.0;
                    self.address.point(x, theme::BODY, self.scale(), false);
                } else {
                    self.address.set(&self.with_tab(|tab| tab.location.address()));
                    self.address.select_all();
                }
            }
            Some(Id::Search) if button == Button::Left => {
                self.focus.set(Focus::Search);
                self.search.point(at.0 - layout.search.x - 12.0, theme::BODY, self.scale(), false);
            }
            Some(Id::RenameField) => {
                let x = at.0 - self.rename_place.get().x - 5.0;
                self.rename.point(x, theme::BODY, self.scale(), false);
            }
            Some(Id::Item(index)) => {
                self.focus.set(Focus::List);
                let selected = self.with_tab(|tab| tab.selected.contains(&index));
                let (ctrl, shift) = (ctrl_down(), key_down(VK_SHIFT));
                // Pressing on a selection may start to drag all of it, so it stays for now.
                if !selected || ctrl || shift {
                    self.change_tab(|tab| tab.choose(index, ctrl, shift));
                }
                if button == Button::Left {
                    if twice && !ctrl && !shift {
                        self.pressed.set(None);
                        self.open_selection();
                        self.entered.set(Some((Instant::now(), at)));
                    } else {
                        self.pressed.set(Some((index, at)));
                    }
                }
            }
            Some(Id::Blank) => {
                self.focus.set(Focus::List);
                if !ctrl_down() {
                    self.change_tab(|tab| tab.selected.clear());
                }
                if button == Button::Left {
                    let scroll = self.with_tab(|tab| tab.scroll);
                    let start = (at.0, at.1 + scroll);
                    self.before_marquee.replace(self.with_tab(|tab| tab.selected.clone()));
                    self.marquee.set(Some((start, start)));
                }
            }
            Some(Id::ScrollBar) => self.drag_scroll_bar(at),
            Some(Id::Edge(column)) if button == Button::Left => {
                let saved = self.saved.borrow();
                let known = saved.columns.iter().find(|(known, _)| *known == column);
                self.grip.set(known.map(|(_, width)| (at.0, *width)));
            }
            // At once, so that it can be dragged from here.
            Some(Id::Tab(index)) if button == Button::Left => self.switch_tab(index),
            Some(Id::Address | Id::Search) => {}
            _ => self.focus.set(Focus::List),
        }
        self.repaint();
    }

    fn drag_scroll_bar(&self, at: (f32, f32)) {
        let list = self.window_layout().list;
        let content = self.with_tab(|tab| self.content(tab, list));
        self.scroll_to(scroll_offset(list, at.1, content));
    }

    fn drag(&self, held: Id, at: (f32, f32)) {
        match held {
            Id::ScrollBar => self.drag_scroll_bar(at),
            Id::Edge(column) => self.resize_column(column, at.0),
            Id::Tab(_) => self.drag_tab_to(at),
            Id::Address if self.focus.get() == Focus::Address => {
                let x = at.0 - self.window_layout().address.x - 12.0;
                self.address.point(x, theme::BODY, self.scale(), true);
                self.repaint();
            }
            Id::RenameField => {
                let x = at.0 - self.rename_place.get().x - 5.0;
                self.rename.point(x, theme::BODY, self.scale(), true);
                self.repaint();
            }
            Id::Item(_) => {
                let Some((_, from)) = self.pressed.get() else { return };
                let far = (at.0 - from.0).abs() > 5.0 || (at.1 - from.1).abs() > 5.0;
                if !far || self.with_tab(|tab| tab.location == Location::RecycleBin) {
                    return;
                }
                self.pressed.set(None);
                self.waits.set(false);
                let items = self.with_tab(Tab::paths);
                // SAFETY: no arguments. OLE takes the mouse over from here.
                let _ = unsafe { ReleaseCapture() };
                // Runs until the files are dropped; nothing is borrowed meanwhile.
                if let Err(error) = dragdrop::drag(self.hwnd.get(), &items) {
                    tracing::warn!(%error, "could not drag");
                }
                self.refresh();
            }
            Id::Blank => {
                let Some((from, _)) = self.marquee.get() else { return };
                let list = self.window_layout().list;
                // Beyond the edge the list moves along.
                let edge =
                    if at.1 < list.y { at.1 - list.y } else { (at.1 - list.bottom()).max(0.0) };
                if edge != 0.0 {
                    self.scroll_to(self.with_tab(|tab| tab.scroll) + edge * 0.4);
                }
                let scroll = self.with_tab(|tab| tab.scroll);
                let to = (at.0.clamp(list.x, list.right()), at.1.clamp(list.y, list.bottom()));
                let to = (to.0, to.1 + scroll);
                self.marquee.set(Some((from, to)));
                let area = marquee_rect(from, to);
                let before = self.before_marquee.borrow().clone();
                let inside: Vec<usize> = self.with_tab(|tab| {
                    let grid = self.grid(tab, list);
                    let hit = |index: &usize| !grid.item(*index, 0.0).intersect(&area).is_empty();
                    (0..tab.entries.len()).filter(hit).collect()
                });
                self.change_tab(|tab| tab.selected = before.into_iter().chain(inside).collect());
                self.repaint();
            }
            _ => {}
        }
    }

    fn release(&self, button: Button) {
        match button {
            Button::Back => self.step(false),
            Button::Forward => self.step(true),
            Button::Left => {
                if self.waits.take() {
                    // SAFETY: our own live window.
                    let _ = unsafe { SetForegroundWindow(self.hwnd.get()) };
                }
                if self.grip.take().is_some() {
                    self.save_state();
                }
                // A click on one of several selected items selects only that one.
                if let Some((index, _)) = self.pressed.take()
                    && !ctrl_down()
                    && !key_down(VK_SHIFT)
                {
                    self.change_tab(|tab| tab.choose(index, false, false));
                }
                self.marquee.set(None);
                self.drop_tab();
            }
            _ => {}
        }
        self.repaint();
    }

    // Keyboard.

    fn leave_search(&self) {
        self.focus.set(Focus::List);
        if let Some(root) = self.with_tab(|tab| match &tab.location {
            Location::Search { root, .. } => Some(root.clone()),
            _ => None,
        }) {
            self.open(Location::Folder(root));
        }
        self.repaint();
    }

    fn search_changed(&self) {
        let query = self.search.text().trim().to_owned();
        let root = self.with_tab(|tab| match &tab.location {
            Location::Folder(path) | Location::Search { root: path, .. } => Some(path.clone()),
            _ => None,
        });
        // From "Home", where there is no folder to search in, the user's own files.
        let root = root.or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from));
        let Some(root) = root else { return };
        if query.is_empty() {
            let is_search = self.with_tab(|tab| matches!(tab.location, Location::Search { .. }));
            if is_search {
                self.open(Location::Folder(root));
                self.focus.set(Focus::Search);
            }
            return;
        }
        let location = Location::Search { root, query };
        self.change_tab(|tab| tab.go(location.clone()));
        if let Some(worker) = self.worker.get() {
            self.reload(worker, location);
        }
        self.start_watching();
    }

    /// Returns whether the key was used.
    fn key(&self, key: VIRTUAL_KEY, alt: bool) -> bool {
        let (ctrl, shift) = (ctrl_down(), key_down(VK_SHIFT));
        if alt {
            match key {
                VK_LEFT => self.step(false),
                VK_RIGHT => self.step(true),
                VK_UP => self.up(),
                VK_D => self.edit_address(),
                VK_RETURN => self.menu_command(PROPERTIES),
                VIRTUAL_KEY(0x50) => self.menu_command(SHOW_DETAILS), // P
                _ => return false,
            }
            return true;
        }
        match self.focus.get() {
            Focus::Address => return self.address_key(key),
            Focus::Rename => return self.rename_key(key),
            Focus::Search if !(ctrl && matches!(key, VK_W | VK_T | VK_TAB | VK_L)) => {
                return self.search_key(key);
            }
            _ => {}
        }
        match key {
            VK_A if ctrl => self.change_tab(Tab::select_all),
            VK_C if ctrl && shift => self.copy_paths(),
            VK_C if ctrl => self.put_on_clipboard(false),
            VK_X if ctrl => self.put_on_clipboard(true),
            VK_V if ctrl => self.paste(None),
            VK_Z if ctrl => self.undo(),
            VIRTUAL_KEY(0x59) if ctrl => self.redo(), // Y
            // As in File Explorer: 1 is the largest, 6 is the list with columns.
            VIRTUAL_KEY(number @ 0x31..=0x37) if ctrl && shift => self.set_mode(
                [
                    Mode::Huge,
                    Mode::Large,
                    Mode::Icons,
                    Mode::Icons,
                    Mode::List,
                    Mode::Details,
                    Mode::Tiles,
                ][(number - 0x31) as usize],
            ),
            VK_N if ctrl && shift => self.create(true),
            VK_N if ctrl => self.new_window(),
            VK_T if ctrl && shift => self.reopen_tab(),
            VK_T if ctrl => self.new_tab(Location::Home),
            VK_W | VK_F4 if ctrl => self.close_tab(self.active.get()),
            VIRTUAL_KEY(0x48) if ctrl => self.menu_command(SHOW_HIDDEN), // H
            VK_TAB if ctrl => {
                let count = self.tabs.borrow().len();
                let step = if shift { count - 1 } else { 1 };
                self.switch_tab((self.active.get() + step) % count);
            }
            VK_L if ctrl => self.edit_address(),
            VK_F4 => self.edit_address(),
            VK_E | VK_F if ctrl => self.focus_search(),
            VK_F3 => self.focus_search(),
            VK_F5 => self.refresh(),
            VK_F2 => self.start_rename(),
            VK_DELETE => self.delete(shift),
            VK_BACK => self.step(false),
            VK_RETURN => self.open_selection(),
            VK_ESCAPE if self.cancel_tearing() => {}
            VK_ESCAPE => {
                self.change_tab(|tab| tab.selected.clear());
                self.cut.take();
                self.notice.replace(None);
                if self.with_tab(|tab| matches!(tab.location, Location::Search { .. })) {
                    self.leave_search();
                }
            }
            VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_PRIOR | VK_NEXT => {
                self.arrow(key, ctrl, shift);
            }
            _ => return false,
        }
        self.repaint();
        true
    }

    fn arrow(&self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) {
        let list = self.window_layout().list;
        let next = self.with_tab(|tab| {
            let count = tab.entries.len();
            let grid = self.grid(tab, list);
            let row = grid.item(0, 0.0).h;
            let last = count.checked_sub(1)?;
            let Some(focus) = tab.focus.map(|focus| focus.min(last)) else {
                return Some(if key == VK_END { last } else { 0 });
            };
            let sideways = grid.columns() > 1;
            Some(match key {
                VK_UP => grid.next(focus, false, row),
                VK_DOWN => grid.next(focus, true, row),
                VK_LEFT if sideways => focus.saturating_sub(1),
                VK_RIGHT if sideways => (focus + 1).min(last),
                VK_PRIOR => grid.next(focus, false, (list.h - row).max(row)),
                VK_NEXT => grid.next(focus, true, (list.h - row).max(row)),
                VK_HOME => 0,
                VK_END => last,
                _ => return None,
            })
        });
        let Some(next) = next else { return };
        self.change_tab(|tab| {
            if ctrl && !shift {
                tab.focus = Some(next);
            } else {
                tab.choose(next, false, shift);
            }
        });
        self.reveal_focus();
    }

    fn edit_address(&self) {
        self.end_editing();
        self.address.set(&self.with_tab(|tab| tab.location.address()));
        self.address.select_all();
        self.focus.set(Focus::Address);
        self.repaint();
    }

    fn focus_search(&self) {
        self.end_editing();
        self.focus.set(Focus::Search);
        self.search.select_all();
        self.repaint();
    }

    fn address_key(&self, key: VIRTUAL_KEY) -> bool {
        match key {
            VK_RETURN => {
                let text = self.address.text();
                self.focus.set(Focus::List);
                if let Some(location) = Location::parse(&text) {
                    self.open(location);
                } else {
                    let path = PathBuf::from(text.trim().trim_matches('"'));
                    // A file is opened, and anything else is run like in File Explorer: `cmd`.
                    if path.is_file() {
                        self.start(path, "");
                    } else if text.trim().eq_ignore_ascii_case("cmd")
                        || text.trim().eq_ignore_ascii_case("powershell")
                    {
                        self.menu_command(TERMINAL);
                    } else {
                        self.notice.replace(Some(format!("Not found: {}", text.trim())));
                    }
                }
            }
            VK_ESCAPE => self.focus.set(Focus::List),
            VK_TAB => self.complete_address(),
            _ => return self.field_key(&self.address, key),
        }
        self.repaint();
        true
    }

    fn field_key(&self, field: &Field, key: VIRTUAL_KEY) -> bool {
        let used = field.key(key) != Reaction::Ignored;
        if used {
            self.repaint();
        }
        used
    }

    fn rename_key(&self, key: VIRTUAL_KEY) -> bool {
        match key {
            VK_RETURN => self.commit_rename(),
            VK_ESCAPE => {
                self.renaming.replace(None);
                self.focus.set(Focus::List);
            }
            _ => return self.field_key(&self.rename, key),
        }
        self.repaint();
        true
    }

    fn search_key(&self, key: VIRTUAL_KEY) -> bool {
        match key {
            VK_ESCAPE => {
                self.search.set("");
                self.leave_search();
            }
            VK_DOWN | VK_RETURN | VK_TAB => {
                self.focus.set(Focus::List);
                self.arrow(VK_HOME, false, false);
            }
            _ => match self.search.key(key) {
                Reaction::Ignored => return false,
                Reaction::Moved => {}
                Reaction::Changed => self.search_changed(),
            },
        }
        self.repaint();
        true
    }

    fn character(&self, unit: u16) {
        match self.focus.get() {
            // Tab is a character as well, but completes instead.
            Focus::Address if unit == 9 => {}
            Focus::Address => _ = self.address.character(unit),
            Focus::Rename => _ = self.rename.character(unit),
            Focus::Search => {
                if self.search.character(unit) {
                    self.search_changed();
                }
            }
            Focus::List => self.type_ahead(unit),
        }
        self.repaint();
    }

    /// Typing a name jumps to it.
    fn type_ahead(&self, unit: u16) {
        const PAUSE: Duration = Duration::from_millis(900);
        let Some(letter) = char::from_u32(unit.into()).filter(|c| !c.is_control()) else { return };
        let mut typed = self.typed.borrow_mut();
        if typed.1.is_none_or(|last| last.elapsed() > PAUSE) {
            typed.0.clear();
        }
        // The same letter again means "the next one", not a longer name.
        if typed.0 != letter.to_string() {
            typed.0.push(letter);
        }
        typed.1 = Some(Instant::now());
        let found = self.with_tab(|tab| tab.find(&typed.0));
        drop(typed);
        if let Some(index) = found {
            self.change_tab(|tab| tab.choose(index, false, false));
            self.reveal_focus();
        }
    }

    // The window itself.

    fn save_state(&self) {
        let mut saved = self.saved.borrow_mut();
        (saved.width, saved.height) = self.normal_size.get();
        saved.maximized = self.maximized.get();
        saved.details = self.details.get();
        saved.pinned.clone_from(&self.pinned.borrow());
        // Tests must not change what the user has set.
        if cfg!(test) {
            return;
        }
        if let Err(error) = state::save(&saved) {
            tracing::warn!(%error, "could not save the window state");
        }
    }

    fn resized(&self, hwnd: HWND) {
        let maximized = frame::is_maximized(hwnd);
        self.maximized.set(maximized);
        let window = content_rect(hwnd);
        let scale = self.scale().max(0.5);
        let width = (window.right - window.left) as f32 / scale;
        let height = (window.bottom - window.top) as f32 / scale;
        // Minimized windows are tiny.
        if !maximized && width > 200.0 && height > 150.0 {
            self.normal_size.set((width, height));
        }
    }
}

fn save_setting(key: &str, value: bool) {
    if let Err(error) = rs_ipc::config::set("files", key, value) {
        tracing::warn!(%error, "could not save the setting");
    }
}

/// The sign and the text of the menu entry.
fn favorite_text(is_one: bool) -> (char, &'static str) {
    if is_one { ('\u{E8D9}', "Remove from Favorites") } else { ('\u{E734}', "Add to Favorites") }
}

fn count_text(count: usize) -> String {
    if count == 1 { "this item".into() } else { format!("{count} items") }
}

fn problem_text(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "You have no access to this folder".into(),
        std::io::ErrorKind::NotFound => "This folder does not exist any more".into(),
        _ => error.to_string(),
    }
}

/// Until the last window of this thread has closed.
pub fn run_message_loop_while_windows_exist() -> windows::core::Result<()> {
    use windows::Win32::{
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{
            DispatchMessageW, EnumThreadWindows, GetMessageW, IsWindowVisible, MSG,
            TranslateMessage,
        },
    };
    unsafe extern "system" fn visible(hwnd: HWND, found: LPARAM) -> windows::core::BOOL {
        // SAFETY: `found` is the counter passed below.
        unsafe {
            *(found.0 as *mut u32) += u32::from(IsWindowVisible(hwnd).as_bool());
        }
        true.into()
    }
    const PATIENCE: Duration = Duration::from_secs(30);
    let mut msg = MSG::default();
    let started = Instant::now();
    loop {
        let mut count = 0u32;
        // SAFETY: all pointers are valid; the callback runs synchronously.
        unsafe {
            let _ = EnumThreadWindows(
                GetCurrentThreadId(),
                Some(visible),
                LPARAM(&raw mut count as isize),
            );
            // The window needs a moment to appear, and more if its drive sleeps.
            if count == 0 && started.elapsed() > PATIENCE {
                return Ok(());
            }
            let timer = windows::Win32::UI::WindowsAndMessaging::SetTimer(None, 0, 500, None);
            let more = GetMessageW(&mut msg, None, 0, 0);
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(None, timer);
            if more.0 <= 0 {
                return Ok(());
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

const OPEN: u32 = 1;
const OPEN_TAB: u32 = 2;
const OPEN_WITH: u32 = 3;
const ELEVATED: u32 = 4;
const SHOW_FOLDER: u32 = 5;
const CUT: u32 = 6;
const COPY: u32 = 7;
const PASTE: u32 = 8;
const PASTE_INTO: u32 = 9;
const COPY_PATH: u32 = 10;
const RENAME: u32 = 11;
const DELETE: u32 = 12;
const COMPRESS: u32 = 13;
const EXTRACT: u32 = 14;
const PIN: u32 = 15;
const TERMINAL: u32 = 16;
const WALLPAPER: u32 = 17;
const PROPERTIES: u32 = 18;
const MORE: u32 = 19;
const NEW_FOLDER: u32 = 20;
const NEW_FILE: u32 = 21;
const REFRESH: u32 = 22;
const UNDO: u32 = 23;
const RESTORE: u32 = 24;
const EMPTY_BIN: u32 = 25;
const ASCENDING: u32 = 26;
const DESCENDING: u32 = 27;
const SHOW_HIDDEN: u32 = 31;
const SHOW_EXTENSIONS: u32 = 32;
const SHOW_DETAILS: u32 = 33;
const NEW_LINK: u32 = 34;
const OPEN_WINDOW: u32 = 35;
const PRINT: u32 = 36;
const TO_DESKTOP: u32 = 37;
const LINK: u32 = 38;
const COPY_TO: u32 = 39;
/// Five in a row, one per column.
const SORT_BY: u32 = 40;
const MOVE_TO: u32 = 46;
const SAME_VIEW: u32 = 47;
const EJECT: u32 = 48;
const FORMAT: u32 = 49;
const FAVORITE: u32 = 90;
const FORGET: u32 = 91;
const HOLDERS: u32 = 92;
const HOVER_INFO: u32 = 93;
const FOLDER_SIZES: u32 = 94;
/// From here on everything belongs to other programs.
const OTHERS: u32 = 10_000;
/// One for each of `GROUPS`, `Mode::ALL` and the first templates.
const GROUP_BY: u32 = 50;
const VIEW_AS: u32 = 60;
const NEW_FROM: u32 = 100;

const GROUPS: [(Group, &str); 5] = [
    (Group::None, "(None)"),
    (Group::Letter, "Name"),
    (Group::Modified, "Date modified"),
    (Group::Kind, "Type"),
    (Group::Size, "Size"),
];

impl View for Files {
    type Id = Id;

    fn draw(&self, painter: &mut Painter<'_, Id>) {
        self.frame.set(self.frame.get() + 1);
        self.draw_window(painter);
    }

    fn input(&self, _: HWND, input: Input<Id>) {
        // Whoever does something does not want to read.
        if matches!(input, Input::Press { .. } | Input::Wheel { .. }) {
            self.hide_tip();
        }
        match input {
            Input::Hover(id) => self.tip_for(id),
            Input::Move { at, held: None } => self.tip_moved(at),
            Input::Press { id, button, at, count } => self.press(id, button, at, count),
            Input::Click { id, button, at } => self.click(id, button, at),
            Input::Release { button, .. } => self.release(button),
            Input::Move { at, held: Some(held) } => self.drag(held, at),
            Input::Wheel { over, notches, .. } => {
                if ctrl_down() {
                    let modes = [
                        Mode::Details,
                        Mode::List,
                        Mode::Tiles,
                        Mode::Icons,
                        Mode::Large,
                        Mode::Huge,
                    ];
                    let now = modes.iter().position(|mode| *mode == self.mode.get()).unwrap_or(0);
                    let next = if notches > 0.0 { now + 1 } else { now.saturating_sub(1) };
                    return self.set_mode(modes[next.min(5)]);
                }
                if let Some(Id::Place(_)) = over {
                    let limit = self.sidebar_height.get() - self.window_layout().sidebar.h;
                    let offset = self.sidebar_scroll.get() - notches * 60.0;
                    self.sidebar_scroll.set(offset.clamp(0.0, limit.max(0.0)));
                    return self.repaint();
                }
                self.scroll_to(self.with_tab(|tab| tab.scroll) - notches * 3.0 * ROW);
            }
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        if let Some(result) = shellmenu::message(msg, w, l) {
            return Some(result);
        }
        match msg {
            WM_NCCALCSIZE => return frame::calculate(),
            WM_NCHITTEST => {
                let zones = self.title_zones.borrow();
                return Some(frame::hit_test(hwnd, l, TITLE_BAR, &zones));
            }
            WM_MOUSEACTIVATE => {
                // SAFETY: no arguments.
                let behind = unsafe { GetForegroundWindow() } != hwnd;
                let left = (l.0 >> 16) as u32 & 0xffff == WM_LBUTTONDOWN;
                self.waits.set(behind && left && self.is_file(from_screen(hwnd, cursor())));
                return self.waits.get().then_some(LRESULT(MA_NOACTIVATE as isize));
            }
            WM_SIZE => {
                self.resized(hwnd);
                return None;
            }
            WM_KEYDOWN => {
                self.hide_tip();
                self.key(VIRTUAL_KEY(w.0 as u16), false);
            }
            WM_SYSKEYDOWN => {
                if !self.key(VIRTUAL_KEY(w.0 as u16), true) {
                    return None; // Alt+F4 and friends
                }
            }
            // Ctrl+letter also arrives here, as a control character.
            WM_CHAR => self.character(w.0 as u16),
            WM_APP_ANSWER => self.take_answers(),
            WM_APP_CHANGED => self.refresh(),
            WM_APP_DONE => self.take_finished(),
            WM_APP_CHECKED => self.take_checked(),
            WM_COPYDATA => return Some(LRESULT(self.take_tab(l).into())),
            WM_TIMER if w.0 == TRANSFER_TIMER => self.repaint(),
            WM_TIMER if w.0 == tip::TIP_TIMER => self.show_tip(),
            WM_DEVICECHANGE => {
                if let Some(worker) = self.worker.get() {
                    worker.drives();
                }
                return None;
            }
            // Something may have been copied elsewhere.
            WM_ACTIVATE => {
                self.hide_tip();
                self.repaint();
                return None;
            }
            WM_CLOSE => {
                self.end_editing();
                self.save_state();
                self.leave_folder(None);
                if self.running.get() == 0 {
                    fade(hwnd);
                } else {
                    // What is being copied goes on, and can still be seen.
                    self.leaving.set(true);
                    self.transfers.borrow().iter().for_each(cards::watch);
                    // SAFETY: our own live window.
                    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                }
            }
            // SAFETY: no pointers are passed.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            WM_MOUSEWHEEL => return None,
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

impl DropZone for Files {
    fn drop_at(&self, _: HWND, at: Option<(i32, i32)>) -> Option<PathBuf> {
        let folder = at.and_then(|(x, y)| {
            let scale = self.scale();
            self.folder_at((x as f32 / scale, y as f32 / scale))
        });
        if *self.drop_target.borrow() != folder {
            self.drop_target.replace(folder.clone());
            self.repaint();
        }
        folder
    }

    fn receive(&self, items: Vec<PathBuf>, to: PathBuf, moving: bool) -> Option<Arc<Progress>> {
        self.start_operation(if moving {
            Operation::Move { items, to }
        } else {
            Operation::Copy { items, to }
        })
    }
}

impl Files {
    /// Whether a file or folder is there that could be dragged away.
    fn is_file(&self, at: Position) -> bool {
        let list = self.window_layout().list;
        list.contains(at)
            && self.with_tab(|tab| {
                let grid = self.grid(tab, list);
                grid.visible(tab.scroll).any(|index| grid.item(index, tab.scroll).contains(at))
            })
    }

    fn folder_at(&self, at: (f32, f32)) -> Option<PathBuf> {
        let layout = self.window_layout();
        if layout.sidebar.contains(at) {
            let mut y = layout.sidebar.y + 8.0 - self.sidebar_scroll.get();
            for row in self.sidebar() {
                let height = row.height();
                if at.1 >= y && at.1 < y + height {
                    return row.location().and_then(Location::folder).map(Path::to_owned);
                }
                y += height;
            }
            return None;
        }
        if !layout.list.contains(at) {
            return None;
        }
        self.with_tab(|tab| {
            let grid = self.grid(tab, layout.list);
            let under = grid
                .visible(tab.scroll)
                .find(|&index| grid.item(index, tab.scroll).contains(at))
                .filter(|index| !tab.selected.contains(index) || self.pressed.get().is_none());
            let folder =
                under.and_then(|index| tab.entries.get(index)).filter(|entry| entry.is_dir);
            folder
                .map(|entry| entry.path.clone())
                .or_else(|| tab.location.folder().map(Path::to_owned))
        })
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{SWP_NOACTIVATE, WS_POPUP};

    use super::*;

    fn window(files: &Rc<Files>, size: (i32, i32), scale: f32) -> ViewWindow<Files> {
        let options = ViewOptions {
            class: "rs-files-test",
            title: "",
            rect: RECT { left: 0, top: 0, right: size.0, bottom: size.1 },
            scale,
            style: WS_POPUP,
            ex_style: Default::default(),
            edge: Edge::Window,
        };
        // SAFETY: OLE for this test thread.
        let _ = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
        let window = ViewWindow::create(&options, Rc::clone(files)).unwrap();
        files.attach(window.hwnd()).unwrap();
        window
    }

    /// Lets the background threads answer.
    fn settle(files: &Files, window: &ViewWindow<Files>, rounds: u32) {
        for _ in 0..rounds {
            window.snapshot().unwrap();
            std::thread::sleep(Duration::from_millis(120));
            files.take_checked();
            files.take_answers();
        }
        // Files are looked at before they are changed.
        for _ in 0..100 {
            if files.running.get() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
            files.take_checked();
            files.take_finished();
            files.take_answers();
        }
        // A busy computer needs longer to read the folder.
        let is_folder = || files.with_tab(|tab| matches!(tab.location, Location::Folder(_)));
        for _ in 0..50 {
            if !is_folder() || !files.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            files.take_answers();
        }
    }

    fn sandbox(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("rs-files-ui-{name}-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("Music")).unwrap();
        for file in ["b.txt", "a.txt", "صورة.txt"] {
            std::fs::write(folder.join(file), file).unwrap();
        }
        folder
    }

    fn files() -> Rc<Files> {
        Rc::new(Files::new(&Config::default(), &Saved::default()))
    }

    #[test]
    fn folders_have_a_size_and_can_be_sorted_by_it() {
        let folder = sandbox("sizes");
        for (name, bytes) in [("large", 5000), ("small", 10)] {
            std::fs::create_dir_all(folder.join(name).join("deeper")).unwrap();
            std::fs::write(folder.join(name).join("deeper/file"), vec![0; bytes]).unwrap();
        }
        let files = files();
        let window = window(&files, (1000, 600), 1.0);
        files.open(Location::Folder(folder.clone()));
        settle(&files, &window, 3);
        for _ in 0..100 {
            if files.sizes.borrow().len() == 3 {
                break;
            }
            settle(&files, &window, 1);
        }
        let entry = |name: &str| {
            files.with_tab(|tab| tab.entries.iter().find(|entry| entry.name == name).cloned())
        };
        assert_eq!(files.folder_size(&entry("large").unwrap()), Some(5000));
        assert_eq!(files.folder_size(&entry("Music").unwrap()), Some(0));
        assert_eq!(files.folder_size(&entry("a.txt").unwrap()), None, "not a folder");
        files.set_order(Order { by: Column::Size, descending: true });
        let first = files.with_tab(|tab| tab.entries[0].name.clone());
        assert_eq!(first, "large");
        files.folder_sizes.set(false);
        assert_eq!(files.folder_size(&entry("large").unwrap()), None);
        drop(window);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn browsing_with_the_keyboard() {
        let folder = sandbox("keys");
        let files = files();
        let window = window(&files, (1000, 600), 1.0);
        files.open(Location::Folder(folder.clone()));
        settle(&files, &window, 3);
        let names = || {
            files
                .with_tab(|tab| tab.selection().map(|entry| entry.name.clone()).collect::<Vec<_>>())
        };
        assert_eq!(files.with_tab(|tab| tab.entries.len()), 4);
        files.key(VK_DOWN, false);
        assert_eq!(names(), ["Music"], "folders come first");
        files.key(VK_DOWN, false);
        assert_eq!(names(), ["a.txt"]);
        files.character(u16::from(b'b'));
        assert_eq!(names(), ["b.txt"]);
        files.key(VK_HOME, false);
        files.key(VK_RETURN, false);
        assert_eq!(
            files.with_tab(|tab| tab.location.clone()),
            Location::Folder(folder.join("Music"))
        );
        files.key(VK_LEFT, true);
        settle(&files, &window, 3);
        assert_eq!(names(), ["Music"], "going back selects where one was");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_home_page_knows_files() {
        let folder = sandbox("known");
        let files = files();
        let window = window(&files, (1000, 600), 1.0);
        settle(&files, &window, 2);
        let entry = |name: &str, is_dir: bool| {
            let path = folder.join(name);
            let mut entry = entry::describe(
                path.clone(),
                path.file_name().unwrap(),
                &std::fs::metadata(&path).unwrap(),
            );
            entry.is_dir = is_dir;
            entry
        };
        let (a, b, music) = (entry("a.txt", false), entry("b.txt", false), entry("Music", true));
        files.known.replace(Known {
            recent: vec![b.clone(), a.clone()],
            favorites: vec![a.clone()],
            shared: Vec::new(),
            often: vec![a.clone(), music.clone(), b],
        });
        // Below Videos, the last of the usual folders.
        let first = 1 + files.usual.len();
        let rows = files.sidebar();
        assert!(matches!(&rows[first], Side::File(entry) if entry.path == a.path));
        let known = Location::Folder(music.path.clone());
        assert_eq!(rows[first + 1].location(), Some(&known));
        assert!(files.quick().iter().any(|(place, stays)| place.path == music.path && !stays));
        assert!(files.is_favorite(&a.path));
        files.click(Id::HomeList(HomeList::Favorites), Button::Left, (0.0, 0.0));
        assert_eq!(files.home_rows(), vec![a]);
        // The usual folders and This PC are buttons, drives and what was opened lately are not.
        files.drives.replace(places::drives(&[], &mut |_| {}));
        for (index, side) in files.sidebar().iter().enumerate() {
            let Side::Place(location, name) = side else { continue };
            let two = *location == known || location.folder().is_some_and(|p| p.parent().is_none());
            assert_eq!(files.is_button(Id::Place(index)), !two, "{name}");
        }
        assert!(files.is_button(Id::Usual(0)) && !files.is_button(Id::Drive(0)));
        files.click(Id::Place(0), Button::Left, (0.0, 0.0));
        assert_eq!(files.with_tab(|tab| tab.location.clone()), Location::Home);
        // Pinned folders are not shown twice.
        files.pinned.borrow_mut().push(music.path.clone());
        assert!(files.often().iter().all(|entry| entry.path != music.path));
        assert!(files.is_button(Id::Place(first)));
        files.pinned.borrow_mut().clear();
        // Once only marks it. Above it is the file.
        let first = first + 1;
        // Somewhere else than the click just now, which does not matter then.
        let press = |count| files.press(Some(Id::Place(first)), Button::Left, (9.0, 90.0), count);
        press(1);
        files.click(Id::Place(first), Button::Left, (0.0, 0.0));
        assert_ne!(files.with_tab(|tab| tab.location.clone()), known);
        assert!(files.marked.get() == Some(Id::Place(first)));
        press(2);
        assert_eq!(files.with_tab(|tab| tab.location.clone()), known);
        assert!(files.marked.get().is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn more_presses_than_two_do_not_go_further() {
        let folder = sandbox("presses");
        std::fs::create_dir_all(folder.join(r"Music\inside")).unwrap();
        let files = files();
        let window = window(&files, (1000, 600), 1.0);
        files.open(Location::Folder(folder.clone()));
        settle(&files, &window, 2);
        let press = |count| files.press(Some(Id::Item(0)), Button::Left, (300.0, 200.0), count);
        let place = || files.with_tab(|tab| tab.location.clone());
        let music = Location::Folder(folder.join("Music"));
        press(1);
        press(2);
        assert_eq!(place(), music);
        settle(&files, &window, 2);
        // Still from the same burst.
        files.entered.set(Some((Instant::now(), (300.0, 200.0))));
        press(1);
        press(2);
        assert_eq!(place(), music);
        // The first press was in another folder.
        files.entered.set(None);
        press(1);
        files.steps.set(files.steps.get() + 1);
        press(2);
        assert_eq!(place(), music);
        press(1);
        press(2);
        assert_eq!(place(), Location::Folder(folder.join(r"Music\inside")));
        drop(window);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn creating_and_renaming() {
        let folder = sandbox("rename");
        let files = files();
        let window = window(&files, (1000, 600), 1.0);
        files.open(Location::Folder(folder.clone()));
        settle(&files, &window, 2);
        files.create(true);
        assert!(folder.join("New folder").is_dir());
        settle(&files, &window, 2);
        assert_eq!(files.focus.get(), Focus::Rename);
        "مشاريع".encode_utf16().for_each(|unit| files.character(unit));
        files.key(VK_RETURN, false);
        let renamed = folder.join("مشاريع");
        for _ in 0..200 {
            if renamed.is_dir() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
            files.take_checked();
        }
        assert!(renamed.is_dir() && !folder.join("New folder").exists());
        drop(window);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn drops_go_to_the_folder_under_the_pointer() {
        let folder = sandbox("drop");
        let files = files();
        let window = window(&files, (1000, 600), 1.0);
        files.open(Location::Folder(folder.clone()));
        settle(&files, &window, 2);
        let list = files.window_layout().list;
        let place = |index| {
            let (x, y) = files.with_tab(|tab| files.grid(tab, list).item(index, 0.0)).center();
            files.drop_at(window.hwnd(), Some((x as i32, y as i32)))
        };
        assert_eq!(place(0), Some(folder.join("Music")));
        assert_eq!(place(1), Some(folder.clone()), "a file is not a place");
        assert_eq!(files.drop_at(window.hwnd(), Some((500, 20))), None);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Only a press on a file leaves the other window in front.
    #[test]
    fn files_can_be_told_from_the_rest() {
        let root = sandbox("press");
        std::fs::write(root.join("a.txt"), "a").unwrap();
        let files = files();
        let window = window(&files, (1000, 700), 1.0);
        files.open(Location::Folder(root.clone()));
        settle(&files, &window, 40);
        let list = files.window_layout().list;
        let place = files.with_tab(|tab| files.grid(tab, list).item(0, 0.0)).center();
        assert!(files.is_file(place));
        assert!(!files.is_file((place.0, list.bottom() - 5.0)) && !files.is_file((5.0, 5.0)));
        // The window comes to the pointer, not the other way round.
        let press = |under: Position| {
            use windows::Win32::UI::WindowsAndMessaging::{
                HTCLIENT, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetWindowPos,
            };
            let hwnd = window.hwnd();
            let (at, off) = (cursor(), window.margin());
            let left = at.x - under.0 as i32 - off;
            let top = at.y - under.1 as i32 - off;
            let what = LPARAM(((WM_LBUTTONDOWN as isize) << 16) | HTCLIENT as isize);
            // SAFETY: our own live window, which stays hidden.
            unsafe {
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                SetWindowPos(hwnd, None, left, top, 0, 0, flags).unwrap();
                let answer = SendMessageW(hwnd, WM_MOUSEACTIVATE, None, Some(what));
                answer.0 == MA_NOACTIVATE as isize
            }
        };
        // Somebody may be using the mouse meanwhile.
        assert!((0..20).any(|_| press(place)), "the other window stays in front");
        assert!((0..20).any(|_| !press((5.0, 5.0))), "elsewhere a click brings it forward");
        files.waits.set(false);
        let moved = files.receive(vec![root.join("a.txt")], root.join("x"), true);
        assert_eq!(moved.map(|progress| progress.work), Some(crate::transfer::Work::Move));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn several_files_get_one_name() {
        let folder = sandbox("many");
        let files = files();
        let window = window(&files, (1000, 600), 1.0);
        files.open(Location::Folder(folder.clone()));
        settle(&files, &window, 2);
        files.change_tab(|tab| {
            tab.choose(1, false, false);
            tab.choose(3, false, true);
        });
        files.key(VK_F2, false);
        "Trip".encode_utf16().for_each(|unit| files.character(unit));
        files.key(VK_RETURN, false);
        let all = || (1..=3).all(|number| folder.join(format!("Trip ({number}).txt")).exists());
        for _ in 0..200 {
            if all() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
            files.take_checked();
        }
        assert!(all());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn every_view_and_heading_draws() {
        let folder = sandbox("views");
        let files = files();
        let window = window(&files, (1000, 600), 1.0);
        files.open(Location::Folder(folder.clone()));
        settle(&files, &window, 2);
        for (mode, _) in Mode::ALL {
            files.set_mode(mode);
            for (group, _) in GROUPS {
                files.set_group(group);
                window.snapshot().unwrap();
                assert_eq!(files.with_tab(|tab| tab.headings.is_empty()), group == Group::None);
            }
        }
        let look = files.saved.borrow().look_of(Some(&folder));
        assert_eq!((look.mode, look.group), (Mode::Tiles, Group::Size));
        files.open(Location::Home);
        files.step(false);
        assert_eq!(files.mode.get(), Mode::Tiles, "the folder remembers");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_card_appears_where_the_pointer_rests() {
        let folder = sandbox("tip");
        let files = files();
        let window = window(&files, (1000, 600), 1.0);
        files.open(Location::Folder(folder.clone()));
        settle(&files, &window, 2);
        let index = |name: &str| {
            files.with_tab(|tab| tab.entries.iter().position(|entry| entry.name == name).unwrap())
        };
        let is_there = || files.tip.borrow().is_some();
        let hwnd = window.hwnd();
        files.input(hwnd, Input::Hover(Some(Id::Item(index("a.txt")))));
        let without = window.snapshot().unwrap().2;
        files.input(hwnd, Input::Move { at: (990.0, 560.0), held: None });
        files.show_tip();
        settle(&files, &window, 3);
        assert!(window.snapshot().unwrap().2 != without, "something is drawn");
        files.input(hwnd, Input::Hover(Some(Id::Item(index("Music")))));
        files.show_tip();
        settle(&files, &window, 3);
        assert!(is_there());
        let press = Input::Press { id: None, button: Button::Left, at: (1.0, 1.0), count: 1 };
        files.input(hwnd, press);
        assert!(!is_there(), "a click takes it away");
        files.hover_info.set(false);
        files.input(hwnd, Input::Hover(Some(Id::Item(0))));
        assert!(!is_there(), "it can be turned off");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn tabs_come_back() {
        let files = files();
        let _window = window(&files, (1000, 600), 1.0);
        files.open(Location::Folder(r"C:\Windows".into()));
        files.new_tab(Location::RecycleBin);
        files.close_tab(0);
        files.reopen_tab();
        let last = files.with_tab(|tab| tab.location.clone());
        assert_eq!((last, files.active.get()), (Location::Folder(r"C:\Windows".into()), 1));
        files.tab_width.set(100.0);
        files.drag_tab(20.0);
        assert_eq!(files.active.get(), 0);
        files.address.set(r"C:\Windo");
        files.complete_address();
        assert_eq!(files.address.text().to_lowercase(), r"c:\windows");
    }

    /// `RS_PICTURES=folder cargo test -p rs-files -- --ignored pictures`
    #[test]
    #[ignore = "needs a folder for the pictures"]
    fn pictures() {
        let target = PathBuf::from(std::env::var("RS_PICTURES").unwrap());
        let files = files();
        let window = window(&files, (1120, 720), 1.0);
        let save = |name: &str| window.save_picture(&target.join(name)).unwrap();
        let starred: Vec<PathBuf> =
            ["win.ini", "system.ini"].map(|n| Path::new(r"C:\Windows").join(n)).into();
        for path in &starred {
            files.worker.get().unwrap().visit(path.clone(), false);
        }
        for folder in [r"C:\Windows\Web", r"C:\Windows\Fonts"] {
            files.worker.get().unwrap().visit(folder.into(), true);
        }
        files.set_favorite(starred, true);
        files.open(Location::Home);
        for (list, name) in [
            (HomeList::Recent, "files-home.bmp"),
            (HomeList::Favorites, "files-favorites.bmp"),
            (HomeList::Shared, "files-shared.bmp"),
        ] {
            files.home_list.set(list);
            settle(&files, &window, 8);
            save(name);
        }
        files.home_list.set(HomeList::Recent);
        files.open(Location::Folder(r"C:\Windows".into()));
        files.details.set(true);
        settle(&files, &window, 8);
        files.change_tab(|tab| {
            let index = tab.entries.iter().position(|e| e.name == "regedit.exe").unwrap();
            tab.choose(index, false, false);
        });
        files.reveal_focus();
        settle(&files, &window, 6);
        save("files-details.bmp");
        files.new_tab(Location::Folder(r"C:\Windows\Web\Wallpaper\ThemeA".into()));
        files.details.set(false);
        files.mode.set(Mode::Large);
        settle(&files, &window, 16);
        save("files-large.bmp");
        files.open(Location::Folder(r"C:\Windows".into()));
        settle(&files, &window, 6);
        files.set_mode(Mode::Tiles);
        files.set_group(Group::Kind);
        settle(&files, &window, 8);
        save("files-groups.bmp");
        for (name, at, file) in [
            ("regedit.exe", (420.0, 300.0), "files-tip.bmp"),
            ("Web", (420.0, 420.0), "files-tip-folder.bmp"),
        ] {
            let index =
                files.with_tab(|tab| tab.entries.iter().position(|e| e.name == name)).unwrap();
            files.input(window.hwnd(), Input::Hover(Some(Id::Item(index))));
            files.input(window.hwnd(), Input::Move { at, held: None });
            files.show_tip();
            settle(&files, &window, 8);
            save(file);
        }
        files.hide_tip();
        files.change_tab(|tab| {
            let index = tab.entries.iter().position(|e| e.name == "win.ini").unwrap_or(0);
            tab.choose(index, false, false);
        });
        files.reveal_focus();
        settle(&files, &window, 8);
        save("files-text.bmp");
        files.details.set(false);
        files.open(Location::parse(redirect::TOOLS).unwrap());
        settle(&files, &window, 14);
        save("files-tools.bmp");
        files.open(Location::parse(redirect::CONTROL_PANEL).unwrap());
        settle(&files, &window, 14);
        save("files-control.bmp");
    }
}
