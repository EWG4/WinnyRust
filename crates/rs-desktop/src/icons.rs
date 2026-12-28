//! The files on the desktop: a transparent window right above the wallpaper.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use anyhow::Context;
use rs_files::{
    dragdrop::{self, DropZone, Registration},
    entry::{self, Column, Entry, Group, Order},
    newfiles::Template,
    ops::{self, Clip, Operation, Undo},
    others, shellmenu,
    transfer::Progress,
    watch::Watch,
    worker::{Answer, Worker},
};
use rs_ipc::config::Config;
use rs_ui::{
    field::{Field, Reaction, ctrl_down, key_down},
    flow,
    geometry::{Color, Rect, rect},
    glass::Edge,
    image::{Icon, Image},
    kept,
    menu::{self, Item},
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter},
    shell, theme,
    view::{Button, Input, Position, View, ViewOptions, ViewWindow, request_repaint},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree},
            Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
        },
        UI::{
            Input::KeyboardAndMouse::{
                ReleaseCapture, VIRTUAL_KEY, VK_A, VK_C, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F2,
                VK_F5, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP, VK_V, VK_X, VK_Z,
            },
            Shell::{
                FOLDERID_Desktop, FOLDERID_Profile, FOLDERID_PublicDesktop, KF_FLAG_DEFAULT,
                SHGetKnownFolderPath,
            },
            WindowsAndMessaging::{
                GW_HWNDPREV, GetWindow, HWND_BOTTOM, IsWindowVisible, KillTimer, PostMessageW,
                SPI_SETWORKAREA, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetTimer,
                SetWindowPos, ShowWindow, WINDOWPOS, WM_APP, WM_CHAR, WM_CLOSE, WM_KEYDOWN,
                WM_SETTINGCHANGE, WM_TIMER, WM_WINDOWPOSCHANGING, WS_EX_TOOLWINDOW, WS_POPUP,
                WindowFromPoint,
            },
        },
    },
    core::{GUID, w},
};

use crate::{
    folders::{self, AppFolders, Member},
    layout::{Cells, Saved, Size},
    panel::{self, Panel},
    shelf::ShelfWindow,
};

/// Of the names. They stand on a picture, so they are bolder than other text.
const NAME: rs_ui::text::Type = rs_ui::text::Type::text(12.0, 640);
const WM_APP_ANSWER: u32 = WM_APP + 1;
const WM_APP_CHANGED: u32 = WM_APP + 2;
const WM_APP_DONE: u32 = WM_APP + 3;
/// The picture of the folder has arrived where its window goes.
const WM_APP_ARRIVED: u32 = WM_APP + 4;
const TRIM_TIMER: usize = 1;
const TRIM_DELAY: u32 = 8_000;
const JOIN_TIMER: usize = 2;
const CHECK_TIMER: usize = 3;
/// Before the pictures from the last time are asked for again.
const CHECK_DELAY: u32 = 12_000;
/// How long an icon has to be held over another one until both go into a folder. Shorter, and
/// folders would be made by accident while icons are moved around.
const JOIN_DELAY: u32 = 260;
const JUST_NOW: Duration = Duration::from_millis(250);
/// The pictures as they were the last time. Asking Windows for all of them takes seconds.
const PICTURES: &str = "desktop-icons.bin";

const RECYCLE_BIN: &str = dragdrop::BIN;
const NETWORK: &str = "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}";
const CONTROL_PANEL: &str = "::{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}";
const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Item(usize),
    Blank,
    Rename,
}

pub struct IconWindow {
    window: ViewWindow<Icons>,
    // Ends before the window does.
    _drops: Option<Registration>,
    _watches: Vec<Watch>,
}

pub struct Icons {
    hwnd: Cell<HWND>,
    me: OnceCell<Weak<Icons>>,
    /// The wallpaper.
    below: HWND,
    folders: Vec<PathBuf>,
    entries: RefCell<Vec<Entry>>,
    /// One for each entry.
    cells: RefCell<Vec<crate::layout::Cell>>,
    saved: RefCell<Saved>,
    selected: RefCell<BTreeSet<usize>>,
    focus: Cell<Option<usize>>,
    pictures: RefCell<HashMap<String, Option<Icon>>>,
    /// Pictures from the last time. They are shown at once, and asked for again.
    from_before: RefCell<HashSet<String>>,
    /// Not right after the start, when the computer has enough to do.
    checks: Cell<bool>,
    /// Pictures have changed since they were written down.
    unsaved: Cell<bool>,
    /// Icons without a picture in this frame.
    missing: Cell<usize>,
    /// Until every icon has its picture.
    began: Cell<Option<Instant>>,
    show_extensions: Cell<bool>,
    worker: OnceCell<Worker>,
    answers: OnceCell<Receiver<Answer>>,
    templates: RefCell<Vec<Template>>,
    finished: (Sender<Finished>, Receiver<Finished>),
    undo: RefCell<Vec<Undo>>,
    cut: RefCell<HashSet<PathBuf>>,
    rename: Field,
    renaming: RefCell<Option<PathBuf>>,
    rename_place: Cell<Rect>,
    marquee: Cell<Option<(Position, Position)>>,
    /// Where an icon was pressed, until it is dragged or released.
    pressed: Cell<Option<(usize, (f32, f32))>>,
    /// How far the selection has been dragged.
    drag: Cell<Option<(f32, f32)>>,
    drop_target: RefCell<Option<PathBuf>>,
    /// The icon that is on its way over other windows, and where it was gripped.
    away: Cell<Option<(usize, Position)>>,
    /// Where something was dropped or made, for the icon that will appear.
    landing: Cell<Option<(Position, Instant)>>,
    /// Whether icons can be put into each other, as on a phone.
    app_folders: Cell<bool>,
    solar_system: Cell<bool>,
    other_programs: Cell<bool>,
    groups: RefCell<AppFolders>,
    /// What is in each folder and exists.
    inside: RefCell<HashMap<u32, Vec<Entry>>>,
    /// The folder that is open.
    panel: RefCell<Option<ViewWindow<Panel>>>,
    /// The one that was closed last. A click on its icon closes it and must not open it again.
    shut: Cell<Option<(u32, Instant)>>,
    keep_shut: Cell<bool>,
    /// The icon below the one that is dragged, and whether it would be joined now.
    partner: Cell<Option<usize>>,
    joining: Cell<bool>,
    /// Whether there is one, and whether it goes to the left.
    shelf_wanted: Cell<Option<bool>>,
    shelf: RefCell<Option<ShelfWindow>>,
    drag_began: u32,
}

type Finished = Result<Option<Undo>, String>;

fn known(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the string is copied, then released as the function requires.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(PathBuf::from(path))
    }
}

/// What the user has chosen in Windows for "This PC" and the Recycle Bin.
fn special() -> Vec<Entry> {
    let hidden = |name| {
        theme::read_dword(
            w!(
                "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\HideDesktopIcons\\NewStartPanel"
            ),
            name,
        )
    };
    let entry = |name: &str, path: &str| Entry {
        name: name.into(),
        path: path.into(),
        is_dir: false,
        hidden: false,
        size: 0,
        modified: 0,
        created: 0,
        origin: None,
        is_shell: true,
    };
    let mut found = Vec::new();
    if hidden(w!("{20D04FE0-3AEA-1069-A2D8-08002B30309D}")).unwrap_or(1) == 0 {
        found.push(entry("This PC", THIS_PC));
    }
    if hidden(w!("{645FF040-5081-101B-9F08-00AA002F954E}")).unwrap_or(0) == 0 {
        found.push(entry("Recycle Bin", RECYCLE_BIN));
    }
    if hidden(w!("{59031A47-3F72-44A7-89C5-5595FE6B30EE}")).unwrap_or(1) == 0
        && let Some(home) = known(&FOLDERID_Profile)
    {
        let name = home.file_name().unwrap_or_default().to_string_lossy();
        found.push(entry(&name, &home.display().to_string()));
    }
    if hidden(w!("{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}")).unwrap_or(1) == 0 {
        found.push(entry("Network", NETWORK));
    }
    if hidden(w!("{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}")).unwrap_or(1) == 0 {
        found.push(entry("Control Panel", CONTROL_PANEL));
    }
    found
}

pub fn key_of(entry: &Entry) -> String {
    entry.path.display().to_string().to_lowercase()
}

fn is_folder(entry: &Entry) -> bool {
    folders::id_of(&entry.path).is_some()
}

fn is_bin(entry: &Entry) -> bool {
    entry.path == Path::new(RECYCLE_BIN)
}

/// The main screen.
fn screen() -> Screen {
    Screen::at(POINT { x: 0, y: 0 })
}

impl IconWindow {
    /// `below` is the wallpaper.
    pub fn create(below: HWND, config: &Config) -> anyhow::Result<Self> {
        theme::apply(&config.ui);
        let folders: Vec<PathBuf> =
            [FOLDERID_Desktop, FOLDERID_PublicDesktop].iter().filter_map(known).collect();
        let icons = Rc::new(Icons::new(below, folders, Saved::load(), AppFolders::load()));
        icons.remember(kept::load(PICTURES));
        icons.checks.set(false);
        let screen = screen();
        let options = ViewOptions {
            class: "rs-desktop-icons",
            title: "",
            rect: screen.rect,
            scale: screen.scale,
            style: WS_POPUP,
            ex_style: WS_EX_TOOLWINDOW,
            edge: Edge::Clear,
        };
        let window = ViewWindow::create(&options, Rc::clone(&icons))
            .context("could not create the window for icons")?;
        let hwnd = window.hwnd();
        icons.attach(hwnd)?;
        let zone: Weak<dyn DropZone> = Rc::downgrade(&(Rc::clone(&icons) as Rc<dyn DropZone>));
        let drops = Registration::new(hwnd, zone)
            .inspect_err(|error| tracing::warn!(%error, "files cannot be dropped here"))
            .ok();
        let watches = icons
            .folders
            .iter()
            .filter_map(|folder| Watch::start(folder, hwnd, WM_APP_CHANGED, 0))
            .collect();
        let created = Self { window, _drops: drops, _watches: watches };
        created.apply(config);
        // SAFETY: our own live window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if SetTimer(Some(hwnd), CHECK_TIMER, CHECK_DELAY, None) == 0 {
                icons.checks.set(true);
            }
        }
        created.place();
        Ok(created)
    }

    pub fn apply(&self, config: &Config) {
        let icons = self.window.view();
        icons.show_extensions.set(config.files.show_extensions);
        icons.app_folders.set(config.desktop.app_folders);
        icons.solar_system.set(config.orbit.enabled);
        icons.other_programs.set(config.files.other_programs);
        let left = config.bar.edge == rs_ipc::config::Edge::Right;
        icons.shelf_wanted.set(config.desktop.shelf.then_some(left));
        if !config.desktop.shelf {
            icons.put_shelf_away();
        }
        shell::replace_explorer(config.files.replace_explorer);
        icons.refresh();
    }

    pub fn draw_now(&self) {
        self.window.draw_now();
    }

    /// Covers the main screen, whatever its size is now.
    pub fn place(&self) {
        let RECT { left, top, right, bottom } = screen().rect;
        // SAFETY: our own live window.
        let result = unsafe {
            let flags = SWP_NOACTIVATE;
            let hwnd = self.window.hwnd();
            SetWindowPos(hwnd, Some(HWND_BOTTOM), left, top, right - left, bottom - top, flags)
        };
        if let Err(error) = result {
            tracing::error!(%error, "could not place the icons");
        }
        self.window.view().refresh();
    }
}

impl Icons {
    fn new(below: HWND, folders: Vec<PathBuf>, saved: Saved, groups: AppFolders) -> Self {
        Self {
            hwnd: Cell::default(),
            me: OnceCell::new(),
            below,
            folders,
            entries: RefCell::default(),
            cells: RefCell::default(),
            saved: RefCell::new(saved),
            selected: RefCell::default(),
            focus: Cell::new(None),
            pictures: RefCell::default(),
            from_before: RefCell::default(),
            checks: Cell::new(true),
            unsaved: Cell::new(false),
            missing: Cell::new(0),
            began: Cell::new(Some(Instant::now())),
            show_extensions: Cell::new(false),
            worker: OnceCell::new(),
            answers: OnceCell::new(),
            templates: RefCell::default(),
            finished: mpsc::channel(),
            undo: RefCell::default(),
            cut: RefCell::default(),
            rename: Field::default(),
            renaming: RefCell::default(),
            rename_place: Cell::default(),
            marquee: Cell::new(None),
            pressed: Cell::new(None),
            drag: Cell::new(None),
            drop_target: RefCell::default(),
            away: Cell::new(None),
            landing: Cell::new(None),
            app_folders: Cell::new(true),
            solar_system: Cell::new(true),
            other_programs: Cell::new(true),
            groups: RefCell::new(groups),
            inside: RefCell::default(),
            panel: RefCell::default(),
            shut: Cell::new(None),
            keep_shut: Cell::new(false),
            partner: Cell::new(None),
            joining: Cell::new(false),
            shelf_wanted: Cell::new(None),
            shelf: RefCell::default(),
            drag_began: rs_ui::view::drag_message(),
        }
    }

    fn attach(self: &Rc<Self>, hwnd: HWND) -> std::io::Result<()> {
        self.hwnd.set(hwnd);
        let _ = self.me.set(Rc::downgrade(self));
        let (worker, answers) = Worker::start(hwnd, WM_APP_ANSWER)?;
        worker.templates();
        let _ = self.worker.set(worker);
        let _ = self.answers.set(answers);
        Ok(())
    }

    fn repaint(&self) {
        request_repaint(self.hwnd.get());
    }

    fn save(&self) {
        // Tests must not change what the user has set.
        if cfg!(test) {
            return;
        }
        if let Err(error) = self.saved.borrow().save() {
            tracing::warn!(%error, "could not save the desktop");
        }
    }

    fn save_groups(&self) {
        if cfg!(test) {
            return;
        }
        if let Err(error) = self.groups.borrow().save() {
            tracing::warn!(%error, "could not save the app folders");
        }
    }

    /// The free part of the main screen, in points from the corner of the window.
    fn grid(&self) -> Cells {
        let screen = screen();
        let points = |pixels: i32| pixels as f32 / screen.scale;
        let RECT { left, top, right, bottom } = screen.work;
        let area = rect(
            points(left - screen.rect.left),
            points(top - screen.rect.top),
            points(right - left),
            points(bottom - top),
        );
        Cells::new(area, self.saved.borrow().size)
    }

    /// Reads the desktop again, and keeps everything where it was.
    fn refresh(&self) {
        let chosen: Vec<PathBuf> = self.paths();
        let mut entries: Vec<Entry> = self
            .folders
            .iter()
            .flat_map(|folder| entry::read(folder, false).unwrap_or_default())
            .collect();
        entry::arrange(&mut entries, self.saved.borrow().order, Group::None);
        let mut all = special();
        all.append(&mut entries);
        if self.app_folders.get() {
            let folders = self.fill_folders(&mut all);
            let first = all.iter().take_while(|entry| entry.is_shell).count();
            all.splice(first..first, folders);
        } else {
            self.inside.take();
        }
        let keys: Vec<String> = all.iter().map(key_of).collect();
        let grid = self.grid();
        let near = self.landing.get().filter(|(_, when)| when.elapsed() < Duration::from_secs(4));
        let near = near.map(|(at, _)| grid.at(at));
        let cells = {
            let saved = self.saved.borrow();
            let nothing = HashMap::new();
            let places = self.places(&saved.cells);
            let known = if saved.auto { &nothing } else { &places };
            grid.arrange(&keys, known, near.filter(|_| !saved.auto))
        };
        let moved = {
            let mut groups = self.groups.borrow_mut();
            let mut moved = false;
            for (entry, &cell) in all.iter().zip(&cells) {
                if let Some(group) = folders::id_of(&entry.path).and_then(|id| groups.get_mut(id)) {
                    moved |= group.cell.replace(cell) != Some(cell);
                }
            }
            moved
        };
        if moved {
            self.save_groups();
        }
        let index_of = |path: &PathBuf| all.iter().position(|entry| entry.path == *path);
        self.selected.replace(chosen.iter().filter_map(index_of).collect());
        self.focus.set(self.selected.borrow().first().copied());
        let changed = {
            let mut saved = self.saved.borrow_mut();
            let now: HashMap<_, _> = keys.into_iter().zip(cells.iter().copied()).collect();
            let changed = saved.cells != now;
            saved.cells = now;
            changed
        };
        self.entries.replace(all);
        self.cells.replace(cells);
        if changed {
            self.save();
        }
        // SAFETY: our own live window; no callback is passed.
        unsafe { SetTimer(Some(self.hwnd.get()), TRIM_TIMER, TRIM_DELAY, None) };
        self.repaint();
        self.update_panel();
    }

    /// Takes what is in a folder out of the list. Returns the folders. An icon that is missing
    /// right now keeps its place, since installers delete shortcuts and make them again.
    fn fill_folders(&self, all: &mut Vec<Entry>) -> Vec<Entry> {
        let groups = self.groups.borrow();
        let wanted: HashSet<&str> = groups
            .0
            .iter()
            .flat_map(|group| group.members.iter().map(|member| member.key.as_str()))
            .collect();
        let mut taken = HashMap::new();
        all.retain(|entry| {
            let key = key_of(entry);
            let inside = wanted.contains(key.as_str());
            if inside {
                taken.insert(key, entry.clone());
            }
            !inside
        });
        let (mut inside, mut folders) = (HashMap::new(), Vec::new());
        for group in &groups.0 {
            let apps: Vec<Entry> =
                group.members.iter().filter_map(|member| taken.remove(&member.key)).collect();
            if !apps.is_empty() {
                inside.insert(group.id, apps);
                folders.push(group.entry());
            }
        }
        self.inside.replace(inside);
        folders
    }

    /// Where the icons were, also those that have been in a folder or are one.
    fn places(
        &self,
        saved: &HashMap<String, crate::layout::Cell>,
    ) -> HashMap<String, crate::layout::Cell> {
        let mut places = saved.clone();
        for group in &self.groups.borrow().0 {
            let folder = (folders::path_of(group.id).display().to_string(), group.cell);
            let members = group.members.iter().map(|member| (member.key.clone(), member.home));
            for (key, cell) in members.chain([folder]) {
                if let Some(cell) = cell {
                    places.entry(key).or_insert(cell);
                }
            }
        }
        places
    }

    // App folders.

    /// What is in a folder, for its window.
    pub fn inside(&self, id: u32) -> Vec<Entry> {
        self.inside.borrow().get(&id).cloned().unwrap_or_default()
    }

    pub fn title(&self, entry: &Entry) -> String {
        if is_folder(entry) {
            return entry.name.clone();
        }
        entry.display_name(self.show_extensions.get()).to_owned()
    }

    pub fn folder_name(&self, id: u32) -> String {
        self.groups.borrow_mut().get_mut(id).map(|group| group.name.clone()).unwrap_or_default()
    }

    pub fn rename_folder(&self, id: u32, name: &str) {
        if name.is_empty() || self.folder_name(id) == name {
            return;
        }
        if let Some(group) = self.groups.borrow_mut().get_mut(id) {
            group.name = name.chars().take(60).collect();
        }
        self.save_groups();
        self.refresh();
    }

    pub fn reorder(&self, id: u32, key: &str, before: Option<&str>) {
        self.groups.borrow_mut().reorder(id, key, before);
        self.save_groups();
        self.refresh();
    }

    /// Puts an icon back on the desktop: where the pointer is, or next to the folder.
    pub fn take_out(&self, id: u32, key: &str, at: Option<POINT>) {
        self.close_panel();
        let screen = screen();
        let cell = self.groups.borrow_mut().get_mut(id).and_then(|group| group.cell);
        let near = match at {
            Some(POINT { x, y }) => (
                (x - screen.rect.left) as f32 / screen.scale,
                (y - screen.rect.top) as f32 / screen.scale,
            ),
            None => self.grid().place(cell.unwrap_or_default()).center(),
        };
        self.landing.set(Some((near, Instant::now())));
        let last = self.groups.borrow_mut().take_out(id, key);
        self.bring_back(id, last);
    }

    /// Takes a whole folder apart.
    fn dissolve(&self, id: u32) {
        self.close_panel();
        self.landing.set(None);
        let members = self.groups.borrow_mut().dissolve(id);
        self.bring_back(id, members);
    }

    fn bring_back(&self, id: u32, members: impl IntoIterator<Item = Member>) {
        {
            let mut saved = self.saved.borrow_mut();
            if self.groups.borrow_mut().get_mut(id).is_none() {
                saved.cells.remove(&folders::path_of(id).display().to_string());
            }
            for Member { key, home } in members {
                if let Some(cell) = home.filter(|cell| !saved.cells.values().any(|old| old == cell))
                {
                    saved.cells.insert(key, cell);
                }
            }
        }
        self.save_groups();
        self.selected.take();
        self.refresh();
    }

    /// Puts the selection into the folder at `index`, or into a new one with the icon there.
    fn join(&self, index: usize) {
        let Some(target) = self.entries.borrow().get(index).cloned() else { return };
        let (members, target_member, cell) = {
            let (entries, cells) = (self.entries.borrow(), self.cells.borrow());
            let member = |index: usize| Member {
                key: key_of(&entries[index]),
                home: cells.get(index).copied(),
            };
            let selected = self.selected.borrow();
            let members: Vec<Member> =
                selected.iter().copied().filter(|&other| other != index).map(member).collect();
            (members, member(index), cells.get(index).copied().unwrap_or_default())
        };
        if members.is_empty() {
            return;
        }
        let known = folders::id_of(&target.path);
        let id = {
            let mut groups = self.groups.borrow_mut();
            match known {
                Some(id) => {
                    groups.add(id, members);
                    id
                }
                None => {
                    let all = [target_member].into_iter().chain(members).collect();
                    groups.make("Folder", cell, all)
                }
            }
        };
        self.save_groups();
        self.refresh();
        let path = folders::path_of(id);
        let index = self.entries.borrow().iter().position(|entry| entry.path == path);
        self.selected.replace(index.into_iter().collect());
        self.focus.set(index);
        if known.is_none() {
            // Like any new folder.
            self.start_rename();
        }
    }

    /// Whether the selection could go into a folder: neither folders nor the Recycle Bin.
    fn can_join(&self) -> bool {
        let (entries, selected) = (self.entries.borrow(), self.selected.borrow());
        self.app_folders.get()
            && !selected.is_empty()
            && selected
                .iter()
                .filter_map(|&index| entries.get(index))
                .all(|entry| !is_folder(entry) && !is_bin(entry))
    }

    /// The icon that the dragged ones would share a folder with.
    fn partner_at(&self, at: (f32, f32)) -> Option<usize> {
        let index = self.under(at).filter(|index| !self.selected.borrow().contains(index))?;
        let entry = self.entries.borrow().get(index).cloned()?;
        if entry.is_dir || is_bin(&entry) || !self.can_join() {
            return None;
        }
        // Between two icons one wants to move, not to join.
        let size = self.saved.borrow().size.icon();
        let cell = self.grid().place(*self.cells.borrow().get(index)?).inset(3.0, 3.0);
        let picture = rect(cell.x, cell.y + 5.0, cell.w, size).middle(size + 14.0, size + 14.0);
        picture.contains(at).then_some(index)
    }

    fn look_for_partner(&self, at: Option<(f32, f32)>) {
        let partner = at.and_then(|at| self.partner_at(at));
        if self.partner.replace(partner) == partner {
            return;
        }
        let into_folder =
            partner.is_some_and(|index| self.entries.borrow().get(index).is_some_and(is_folder));
        self.joining.set(into_folder);
        // SAFETY: our own live window; no callback is passed.
        unsafe {
            if partner.is_some() && !into_folder {
                SetTimer(Some(self.hwnd.get()), JOIN_TIMER, JOIN_DELAY, None);
            } else {
                let _ = KillTimer(Some(self.hwnd.get()), JOIN_TIMER);
            }
        }
    }

    fn open_folder(&self, id: u32) {
        if self.panel.borrow().as_ref().is_some_and(|panel| panel.view().id == id) {
            return;
        }
        self.close_panel();
        let Some(me) = self.me.get().and_then(Weak::upgrade) else { return };
        let path = folders::path_of(id);
        let index = self.entries.borrow().iter().position(|entry| entry.path == path);
        let cell = index.and_then(|index| self.cells.borrow().get(index).copied());
        let Some(cell) = cell else { return };
        let screen = screen();
        let place = self.grid().place(cell);
        let size = self.saved.borrow().size.icon();
        let icon = rect(place.x, place.y + 8.0, place.w, size).middle(size, size);
        let RECT { left, top, right, bottom } = icon.to_pixels(screen.scale);
        let (x, y) = (screen.rect.left, screen.rect.top);
        let icon = RECT { left: left + x, top: top + y, right: right + x, bottom: bottom + y };
        let count = self.inside(id).len();
        match panel::open(&me, id, &screen, icon, count) {
            Ok(window) => {
                let hwnd = window.hwnd();
                let (picture, side) = (window.picture(), window.view().side);
                self.panel.replace(Some(window));
                let (target, panel) = (self.hwnd.get().0 as isize, hwnd.0 as isize);
                let arrived = move || {
                    // SAFETY: posting from another thread is allowed; no pointers are passed.
                    let _ = unsafe {
                        let icons = Some(HWND(target as *mut _));
                        PostMessageW(icons, WM_APP_ARRIVED, WPARAM(panel as usize), LPARAM(0))
                    };
                };
                match picture {
                    Ok(picture) => flow::play(picture, icon, side, true, arrived),
                    Err(_) => arrived(),
                }
            }
            Err(error) => tracing::warn!(%error, "could not open an app folder"),
        }
    }

    /// The bar has noticed that somebody drags something.
    fn show_shelf(&self) {
        let Some(left) = self.shelf_wanted.get() else { return };
        if self.shelf.borrow().is_none()
            && let Some(me) = self.me.get().and_then(Weak::upgrade)
        {
            match ShelfWindow::create(&me, left) {
                Ok(window) => _ = self.shelf.replace(Some(window)),
                Err(error) => return tracing::warn!(%error, "no shelf"),
            }
        }
        if let Some(shelf) = &*self.shelf.borrow() {
            shelf.drag_began();
        }
    }

    pub fn put_shelf_away(&self) {
        // Not borrowed any more: this sends messages.
        let shelf = self.shelf.take();
        drop(shelf);
        // SAFETY: our own live window; no callback is passed.
        unsafe { SetTimer(Some(self.hwnd.get()), TRIM_TIMER, TRIM_DELAY, None) };
    }

    pub fn close_panel(&self) {
        let Some(window) = self.panel.take() else { return };
        self.shut.set(Some((window.view().id, Instant::now())));
        let panel = Rc::clone(window.view());
        // SAFETY: our own live window.
        let shown = unsafe { IsWindowVisible(window.hwnd()) }.as_bool();
        if shown && let Ok(picture) = window.picture() {
            flow::play(picture, panel.icon, panel.side, false, || {});
        }
        drop(window);
        panel.commit_rename();
        // SAFETY: our own live window; no callback is passed.
        unsafe { SetTimer(Some(self.hwnd.get()), TRIM_TIMER, TRIM_DELAY, None) };
    }

    /// After something has changed on the desktop.
    fn update_panel(&self) {
        let open = self.panel.borrow().as_ref().map(|panel| (panel.view().id, panel.view().count));
        let Some((id, count)) = open else { return };
        if self.inside.borrow().get(&id).map(Vec::len) != Some(count) {
            return self.close_panel();
        }
        if let Some(panel) = &*self.panel.borrow() {
            panel.repaint();
        }
    }

    /// The picture if it is there already.
    pub fn picture_now(&self, entry: &Entry) -> Option<Icon> {
        self.picture(entry, self.pixels(screen().scale))
    }

    pub fn icon_in_panel(&self) -> f32 {
        self.saved.borrow().size.icon().clamp(42.0, 56.0)
    }

    /// Only the picture of an icon, as large as `at`.
    pub fn draw_small<I: Clone + PartialEq + std::hash::Hash>(
        &self,
        p: &mut Painter<'_, I>,
        entry: &Entry,
        at: Rect,
        opacity: f32,
    ) {
        match self.picture(entry, self.pixels(p.scale())) {
            Some(image) => p.icon(at, &image, opacity),
            None => {
                self.missing.set(self.missing.get() + 1);
                p.glyph(at, '\u{E7C3}', at.h * 0.5, theme::faint());
            }
        }
    }

    /// A tile with the first apps in it.
    fn draw_folder(&self, p: &mut Painter<'_, Id>, id: u32, icon: Rect, opacity: f32) {
        let size = icon.h * 1.16;
        let tile = icon.middle(size, size);
        let radius = size * 0.27;
        p.fill(tile, radius, theme::sheet().alpha(0.62 * opacity));
        p.stroke(tile, radius, theme::text().alpha(0.22 * opacity));
        let across = if size > 70.0 { 3 } else { 2 };
        let (edge, gap) = (size * 0.13, size * 0.07);
        let small = (size - 2.0 * edge - (across - 1) as f32 * gap) / across as f32;
        let inside = self.inside.borrow();
        for (index, app) in inside.get(&id).into_iter().flatten().take(across * across).enumerate()
        {
            let (column, row) = ((index % across) as f32, (index / across) as f32);
            let (x, y) = (column * (small + gap), row * (small + gap));
            let place = rect(tile.x + edge + x, tile.y + edge + y, small, small);
            self.draw_small(p, app, place, opacity);
        }
    }

    fn paths(&self) -> Vec<PathBuf> {
        let entries = self.entries.borrow();
        let selected = self.selected.borrow();
        selected.iter().filter_map(|&index| entries.get(index)).map(|e| e.path.clone()).collect()
    }

    /// Only what is a file, which the Recycle Bin is not.
    fn files(&self) -> Vec<PathBuf> {
        self.paths().into_iter().filter(|path| path.is_absolute()).collect()
    }

    fn desktop(&self) -> Option<PathBuf> {
        self.folders.first().cloned()
    }

    fn picture(&self, entry: &Entry, size: u32) -> Option<Icon> {
        let preview = entry.has_preview() && !entry.is_shell;
        let load = |key: String, preview: bool| {
            let known = self.pictures.borrow().get(&key).cloned();
            let is_checked = !self.checks.get() || !self.from_before.borrow_mut().remove(&key);
            if known.is_some() && is_checked {
                return known.flatten();
            }
            let known = known.flatten();
            self.pictures.borrow_mut().insert(key.clone(), known.clone());
            if let Some(worker) = self.worker.get() {
                worker.picture(key, &entry.path, size, preview, None);
            }
            known
        };
        let path = entry.path.display();
        if preview && let Some(icon) = load(format!("pre|{size}|{}|{path}", entry.modified), true) {
            return Some(icon);
        }
        let key = if entry.has_own_icon() || entry.is_shell || entry.is_dir {
            // A shortcut can change what it points to.
            format!("{size}|{}|{path}", entry.modified)
        } else {
            format!("{size}|.{}", entry.extension())
        };
        load(key, false)
    }

    fn remember(&self, pictures: Vec<(String, Image)>) {
        let keys = pictures.iter().map(|(key, _)| key.clone()).collect();
        self.from_before.replace(keys);
        let pictures = pictures.into_iter().map(|(key, image)| (key, Some(image.into())));
        self.pictures.replace(pictures.collect());
    }

    fn take_picture(&self, key: String, icon: Option<Icon>) {
        let mut pictures = self.pictures.borrow_mut();
        if let Some(Some(known)) = pictures.get(&key)
            && icon.as_ref().is_none_or(|icon| icon.image == known.image)
        {
            // As before, or Windows has none right now.
            return;
        }
        self.unsaved.set(self.unsaved.get() || icon.is_some());
        pictures.insert(key, icon);
    }

    /// For the next start: only what is on the desktop now.
    fn keep_pictures(&self) {
        if !self.unsaved.replace(false) || cfg!(test) {
            return;
        }
        let paths: Vec<(String, String)> = {
            let (entries, inside) = (self.entries.borrow(), self.inside.borrow());
            let ends = |entry: &Entry| {
                (format!("|{}", entry.path.display()), format!("|.{}", entry.extension()))
            };
            entries.iter().chain(inside.values().flatten()).map(ends).collect()
        };
        let size = format!("{}|", self.pixels(screen().scale));
        let wanted = |key: &str| {
            key.strip_prefix("pre|").unwrap_or(key).starts_with(&size)
                && paths.iter().any(|(path, kind)| key.ends_with(path) || key.ends_with(kind))
        };
        let pictures: Vec<(String, Icon)> = {
            let pictures = self.pictures.borrow();
            let there = pictures.iter().filter(|(key, _)| wanted(key));
            there.filter_map(|(key, icon)| Some((key.clone(), icon.clone()?))).collect()
        };
        let work = move || {
            let pairs = pictures.iter().map(|(key, icon)| (key.as_str(), &*icon.image));
            if let Err(error) = kept::save(PICTURES, pairs) {
                tracing::warn!(%error, "could not save the pictures");
            }
        };
        // The drive may be busy.
        if let Err(error) = std::thread::Builder::new().name("keep".into()).spawn(work) {
            tracing::warn!(%error, "could not start a thread");
        }
    }

    /// How large the pictures are that Windows is asked for.
    fn pixels(&self, scale: f32) -> u32 {
        ((self.saved.borrow().size.icon() * scale).ceil() as u32).max(48)
    }

    fn take_answers(&self) {
        let Some(answers) = self.answers.get() else { return };
        while let Ok(answer) = answers.try_recv() {
            match answer {
                Answer::Icon(key, icon) => self.take_picture(key, icon),
                Answer::Templates(templates) => _ = self.templates.replace(templates),
                _ => {}
            }
        }
        if self.unsaved.get() {
            // SAFETY: our own live window; no callback is passed.
            unsafe { SetTimer(Some(self.hwnd.get()), TRIM_TIMER, TRIM_DELAY, None) };
        }
        self.repaint();
        if let Some(shelf) = &*self.shelf.borrow() {
            shelf.repaint();
        }
    }

    // Doing things.

    fn run(&self, operation: Operation) {
        self.start(operation);
    }

    fn start(&self, operation: Operation) -> Option<Arc<Progress>> {
        let (sender, target) = (self.finished.0.clone(), self.hwnd.get().0 as isize);
        ops::start(operation, move |result| {
            let result = result.map_err(|error| error.message().trim().to_owned());
            let _ = sender.send(result);
            // SAFETY: posting from another thread is allowed; no pointers are passed.
            let _ = unsafe {
                let window = HWND(target as *mut _);
                PostMessageW(Some(window), WM_APP_DONE, WPARAM(0), LPARAM(0))
            };
        })
    }

    fn take_finished(&self) {
        while let Ok(result) = self.finished.1.try_recv() {
            match result {
                Ok(undo) => self.undo.borrow_mut().extend(undo),
                Err(problem) => tracing::warn!(problem, "the operation failed"),
            }
        }
        // The Recycle Bin may look different now.
        self.pictures.borrow_mut().retain(|key, _| !key.ends_with(RECYCLE_BIN));
        self.refresh();
    }

    fn undo(&self) {
        let last = self.undo.borrow_mut().pop();
        if let Some(undo) = last {
            self.run(Operation::Undo(undo));
        }
    }

    fn open_selection(&self) {
        let paths = self.paths();
        for path in paths.iter().filter(|path| folders::id_of(path).is_none()).take(12) {
            self.launch(path);
        }
        // There is room for one.
        if let Some(id) = paths.iter().find_map(|path| folders::id_of(path)) {
            self.open_folder(id);
        }
    }

    pub fn launch(&self, path: &Path) {
        let name = path.display().to_string();
        let what = match name.as_str() {
            RECYCLE_BIN => "shell:RecycleBinFolder".into(),
            NETWORK => "shell:NetworkPlacesFolder".into(),
            // The folder itself would only open in explorer.exe.
            CONTROL_PANEL => "control.exe".into(),
            _ => name,
        };
        start(move || shell::launch(&what));
    }

    fn invoke(&self, verb: &'static str) {
        if let Some(path) = self.paths().into_iter().next() {
            self.invoke_on(&path, verb);
        }
    }

    pub fn invoke_on(&self, path: &Path, verb: &'static str) {
        let name = path.display().to_string();
        start(move || match verb {
            "runas" => shell::launch_elevated(&name),
            _ => shell::invoke(&name, verb),
        });
    }

    pub fn recycle(&self, path: PathBuf) {
        self.run(Operation::Recycle(vec![path]));
    }

    fn put_on_clipboard(&self, cut: bool) {
        let items = self.files();
        if items.is_empty() {
            return;
        }
        let clip = Clip { items, cut };
        match ops::set_clipboard(&clip) {
            Ok(()) => {
                let pale = if cut { clip.items.into_iter().collect() } else { HashSet::new() };
                self.cut.replace(pale);
            }
            Err(error) => tracing::warn!(%error, "could not copy"),
        }
        self.repaint();
    }

    fn paste(&self) {
        let Some(to) = self.desktop() else { return };
        let Some(Clip { items, cut }) = ops::clipboard() else {
            if ops::shell_on_clipboard() {
                self.run(Operation::PasteShell { to });
            }
            return;
        };
        if cut {
            self.cut.take();
            ops::clear_clipboard();
            if items.iter().any(|item| item.parent() != Some(&to)) {
                self.run(Operation::Move { items, to });
            }
        } else {
            self.run(Operation::Copy { items, to });
        }
    }

    fn delete(&self) {
        let items = self.files();
        if !items.is_empty() {
            self.run(Operation::Recycle(items));
        }
    }

    fn start_rename(&self) {
        let entry = {
            let entries = self.entries.borrow();
            self.focus
                .get()
                .and_then(|index| entries.get(index))
                .filter(|e| !e.is_shell || is_folder(e))
                .cloned()
        };
        let Some(entry) = entry else { return };
        self.rename.set(&self.title(&entry));
        self.rename.select_all();
        self.renaming.replace(Some(entry.path));
        self.repaint();
    }

    fn commit_rename(&self) {
        let Some(path) = self.renaming.take() else { return };
        if let Some(id) = folders::id_of(&path) {
            self.rename_folder(id, self.rename.text().trim());
            return self.repaint();
        }
        let entries = self.entries.borrow();
        let Some(entry) = entries.iter().find(|entry| entry.path == path) else { return };
        let shown = entry.display_name(self.show_extensions.get());
        let typed = self.rename.text().trim().to_owned();
        // The part that was not shown stays as it is.
        let hidden = entry.name[shown.len()..].to_owned();
        let unchanged = typed == shown;
        drop(entries);
        let name = format!("{typed}{hidden}");
        if !unchanged && !typed.is_empty() && entry::name_problem(&name).is_none() {
            // It keeps its place under the new name.
            let mut saved = self.saved.borrow_mut();
            let key = |path: &Path| path.display().to_string().to_lowercase();
            if let Some(cell) = saved.cells.get(&key(&path)).copied() {
                saved.cells.insert(key(&path.with_file_name(&name)), cell);
            }
            drop(saved);
            self.run(Operation::Rename { item: path, name });
        }
        self.repaint();
    }

    fn create(&self, stem: &str, extension: &str, make: impl FnOnce(PathBuf) -> Operation) {
        let Some(folder) = self.desktop() else { return };
        let path = entry::free_name(&folder, stem, extension);
        match ops::run(make(path.clone())) {
            Ok(undo) => {
                self.undo.borrow_mut().extend(undo);
                self.refresh();
                let index = self.entries.borrow().iter().position(|entry| entry.path == path);
                self.selected.replace(index.into_iter().collect());
                self.focus.set(index);
                self.start_rename();
            }
            Err(error) => tracing::warn!(%error, "could not make something new"),
        }
    }

    fn sort(&self, order: Order) {
        {
            let mut saved = self.saved.borrow_mut();
            saved.order = order;
            saved.cells.clear();
        }
        for group in &mut self.groups.borrow_mut().0 {
            group.cell = None;
            group.members.iter_mut().for_each(|member| member.home = None);
        }
        self.refresh();
        self.save();
    }

    fn change(&self, change: impl FnOnce(&mut Saved)) {
        change(&mut self.saved.borrow_mut());
        self.save();
        self.refresh();
    }

    // Menus.

    fn item_menu(&self) {
        let (first, count) = {
            let entries = self.entries.borrow();
            let selected = self.selected.borrow();
            let first = selected.first().and_then(|&index| entries.get(index)).cloned();
            (first, selected.len())
        };
        let Some(first) = first else { return };
        let mut others = None;
        let mut items = vec![Item::new(OPEN, "Open").glyph('\u{E8E5}').hint("Enter")];
        if count == 1 && is_folder(&first) {
            items.extend([
                Item::new(RENAME, "Rename").glyph('\u{E8AC}').hint("F2"),
                Item::separator(),
                Item::new(DISSOLVE, "Take the folder apart").glyph('\u{E8A7}'),
            ]);
        } else if count == 1 && is_bin(&first) {
            items.push(Item::separator());
            items.push(Item::new(EMPTY_BIN, "Empty Recycle Bin").glyph('\u{E74D}').danger());
        } else {
            let extension = first.extension();
            if count == 1 && ["exe", "bat", "cmd", "msi", "lnk"].contains(&extension.as_str()) {
                items.push(Item::new(ELEVATED, "Run as administrator").glyph('\u{E7EF}'));
            }
            if count == 1 && !first.is_dir && !first.is_shell && extension != "lnk" {
                items.push(Item::new(OPEN_WITH, "Open with...").glyph('\u{E7AC}'));
            }
            if count == 1 && extension == "lnk" {
                items.push(Item::new(LOCATION, "Open file location").glyph('\u{E838}'));
            }
            let is_file = !first.is_shell;
            if count > 1 && self.can_join() {
                items.push(Item::new(JOIN, "Put into an app folder").glyph('\u{F168}'));
            }
            items.extend([
                Item::separator(),
                Item::new(CUT, "Cut").glyph('\u{E8C6}').hint("Ctrl+X").enabled(is_file),
                Item::new(COPY, "Copy").glyph('\u{E8C8}').hint("Ctrl+C").enabled(is_file),
                Item::separator(),
                Item::new(RENAME, "Rename")
                    .glyph('\u{E8AC}')
                    .hint("F2")
                    .enabled(is_file && count == 1),
                Item::new(DELETE, "Delete").glyph('\u{E74D}').hint("Del").enabled(is_file),
                Item::separator(),
            ]);
            if is_file && self.other_programs.get() {
                let paths = self.files();
                let folder = paths.first().and_then(|path| path.parent()).map(Path::to_owned);
                if let Some(folder) = folder {
                    let (found, more) = others::find(&folder, &paths, OTHERS);
                    if !more.is_empty() {
                        items.extend(more);
                        items.push(Item::separator());
                    }
                    others = Some(found);
                }
            }
            items.extend([
                Item::new(PROPERTIES, "Properties").glyph('\u{E90F}'),
                Item::new(MORE, "More options").glyph('\u{E712}').enabled(is_file),
            ]);
        }
        let Some(choice) = menu::show(items, cursor(), false) else { return };
        match others.filter(|others| others.knows(choice)) {
            Some(others) => {
                if let Err(error) = others.run(self.hwnd.get(), choice) {
                    tracing::warn!(%error, "another program did not do what it offered");
                }
            }
            None => self.command(choice),
        }
    }

    fn desktop_menu(&self) {
        let saved = self.saved.borrow().clone();
        let mut view: Vec<Item> = Size::ALL
            .iter()
            .zip(SIZE..)
            .map(|((size, title), id)| Item::new(id, *title).checked(*size == saved.size))
            .collect();
        view.extend([
            Item::separator(),
            Item::new(AUTO, "Auto arrange icons").checked(saved.auto),
            Item::new(APP_FOLDERS, "App folders").checked(self.app_folders.get()),
            Item::new(SHOWN, "Show desktop icons").checked(saved.shown),
        ]);
        let sort = SORTS
            .iter()
            .zip(SORT..)
            .map(|((by, title), id)| Item::new(id, *title).checked(*by == saved.order.by))
            .collect();
        let mut new = vec![
            Item::new(NEW_FOLDER, "Folder").glyph('\u{E8F4}'),
            Item::new(NEW_FILE, "Text file").glyph('\u{E8A5}'),
        ];
        new.extend(
            self.templates
                .borrow()
                .iter()
                .take(20)
                .zip(NEW_FROM..)
                .map(|(template, id)| Item::new(id, template.title.clone()).glyph('\u{E8A5}')),
        );
        let can_paste = ops::clipboard().is_some() || ops::shell_on_clipboard();
        let mut items = vec![
            Item::submenu("View", view).glyph('\u{E8A9}'),
            Item::submenu("Sort by", sort).glyph('\u{E8CB}'),
            Item::new(REFRESH, "Refresh").glyph('\u{E72C}').hint("F5"),
            Item::separator(),
            Item::new(PASTE, "Paste").glyph('\u{E77F}').hint("Ctrl+V").enabled(can_paste),
            Item::new(UNDO, "Undo")
                .glyph('\u{E7A7}')
                .hint("Ctrl+Z")
                .enabled(!self.undo.borrow().is_empty()),
            Item::submenu("New", new).glyph('\u{E710}'),
            Item::separator(),
            Item::new(DISPLAY, "Display settings").glyph('\u{E7F4}'),
            Item::new(PERSONALIZE, "Personalize").glyph('\u{E771}'),
            Item::new(ORBIT, "Solar system").glyph('\u{E708}').hint("Win+Shift+E"),
            Item::new(FEATURES, "WinnyRust settings").glyph('\u{E777}'),
            Item::separator(),
            Item::new(OPEN_FOLDER, "Open the desktop folder").glyph('\u{E838}'),
            Item::new(MORE, "More options").glyph('\u{E712}'),
        ];
        if !self.solar_system.get() {
            items.retain(|item| item.id() != ORBIT);
        }
        if let Some(choice) = menu::show(items, cursor(), false) {
            self.command(choice);
        }
    }

    fn command(&self, command: u32) {
        match command {
            OPEN => self.open_selection(),
            ELEVATED => self.invoke("runas"),
            OPEN_WITH => self.invoke("openas"),
            LOCATION => self.open_location(),
            CUT => self.put_on_clipboard(true),
            COPY => self.put_on_clipboard(false),
            PASTE => self.paste(),
            RENAME => self.start_rename(),
            DELETE => self.delete(),
            PROPERTIES => self.invoke("properties"),
            UNDO => self.undo(),
            DISPLAY => start(|| shell::launch("ms-settings:display")),
            PERSONALIZE => start(|| shell::launch("ms-settings:personalization")),
            FEATURES => start(|| shell::launch("ms-settings:winnyrust")),
            ORBIT => {
                if let Some(program) = shell::solar_system() {
                    start(move || shell::launch_with(&program, ""));
                }
            }
            REFRESH => {
                self.pictures.borrow_mut().clear();
                self.refresh();
            }
            EMPTY_BIN => {
                let question = Item::new(1, "Empty the Recycle Bin permanently");
                let items = vec![
                    question.glyph('\u{E74D}').danger(),
                    Item::new(2, "Cancel").glyph('\u{E711}'),
                ];
                if menu::show(items, cursor(), false) == Some(1) {
                    self.run(Operation::EmptyRecycleBin);
                }
            }
            OPEN_FOLDER => {
                if let Some(folder) = self.desktop() {
                    start(move || shell::launch(&folder.display().to_string()));
                }
            }
            MORE => {
                let Some(folder) = self.desktop() else { return };
                let items = self.files();
                if let Err(error) = shellmenu::show(self.hwnd.get(), &folder, &items, cursor()) {
                    tracing::warn!(%error, "the menu failed");
                }
                self.refresh();
            }
            JOIN => {
                let first = self.selected.borrow().first().copied();
                if let Some(first) = first {
                    self.join(first);
                }
            }
            DISSOLVE => {
                if let Some(id) = self.paths().iter().find_map(|path| folders::id_of(path)) {
                    self.dissolve(id);
                }
            }
            APP_FOLDERS => self.switch_folders(!self.app_folders.get()),
            AUTO => self.change(|saved| saved.auto = !saved.auto),
            SHOWN => self.change(|saved| saved.shown = !saved.shown),
            NEW_FOLDER => self.create("New folder", "", Operation::NewFolder),
            NEW_FILE => self.create("New file", ".txt", Operation::NewFile),
            SIZE.. if command < SIZE + 3 => {
                self.pictures.borrow_mut().clear();
                self.change(|saved| saved.size = Size::ALL[(command - SIZE) as usize].0);
            }
            SORT.. if command < SORT + 4 => {
                self.sort(Order { by: SORTS[(command - SORT) as usize].0, descending: false });
            }
            NEW_FROM.. => {
                let new = self.templates.borrow().get((command - NEW_FROM) as usize).cloned();
                if let Some(new) = new {
                    let stem = format!("New {}", new.title);
                    self.create(&stem, &new.extension, |path| Operation::NewFrom {
                        path,
                        contents: new.contents,
                    });
                }
            }
            _ => {}
        }
        self.repaint();
    }

    /// Every icon comes back to where it was, and goes into its folder again later.
    fn switch_folders(&self, on: bool) {
        self.close_panel();
        self.app_folders.set(on);
        if !cfg!(test)
            && let Err(error) = rs_ipc::config::set("desktop", "app_folders", on)
        {
            tracing::warn!(%error, "could not save the setting");
        }
        self.refresh();
    }

    /// The folder of the program behind a shortcut.
    fn open_location(&self) {
        if let Some(link) = self.paths().into_iter().next() {
            self.open_location_of(link);
        }
    }

    pub fn open_location_of(&self, link: PathBuf) {
        start(move || {
            let link = link.display().to_string();
            match rs_ui::redirect::read_link(&link) {
                Ok((target, _)) => shell::show_in_folder(&target),
                Err(error) => Err(error),
            }
        });
    }

    // Mouse and keyboard.

    fn choose(&self, index: usize, ctrl: bool, shift: bool) {
        let mut selected = self.selected.borrow_mut();
        if ctrl {
            if !selected.remove(&index) {
                selected.insert(index);
            }
        } else if shift && let Some(focus) = self.focus.get() {
            selected.extend(focus.min(index)..=focus.max(index));
        } else {
            *selected = BTreeSet::from([index]);
        }
        self.focus.set(Some(index));
    }

    fn press(&self, id: Option<Id>, button: Button, at: (f32, f32), count: u32) {
        if id != Some(Id::Rename) {
            self.commit_rename();
        }
        match id {
            Some(Id::Rename) => {
                let x = at.0 - self.rename_place.get().x - 5.0;
                self.rename.point(x, theme::CAPTION, screen().scale, false);
            }
            Some(Id::Item(index)) => {
                let chosen = self.selected.borrow().contains(&index);
                let (ctrl, shift) = (ctrl_down(), key_down(VK_SHIFT));
                // Pressing on a selection may start to drag all of it, so it stays for now.
                if !chosen || ctrl || shift {
                    self.choose(index, ctrl, shift);
                }
                let folder = self.entries.borrow().get(index).and_then(|e| folders::id_of(&e.path));
                let shut = self.shut.get().filter(|(_, when)| when.elapsed() < JUST_NOW);
                self.keep_shut.set(folder.is_some() && shut.map(|(id, _)| id) == folder);
                if button == Button::Left {
                    if count == 2 && !ctrl && !shift && folder.is_none() {
                        self.pressed.set(None);
                        self.open_selection();
                    } else {
                        self.pressed.set(Some((index, at)));
                    }
                }
            }
            _ => {
                if !ctrl_down() {
                    self.selected.take();
                }
                self.landing.set(Some((at, Instant::now())));
                if button == Button::Left {
                    self.marquee.set(Some((at, at)));
                }
            }
        }
        self.repaint();
    }

    fn drag_to(&self, at: (f32, f32)) {
        let Some((index, from)) = self.pressed.get() else { return };
        let by = (at.0 - from.0, at.1 - from.1);
        if self.drag.get().is_none() && by.0.abs() < 5.0 && by.1.abs() < 5.0 {
            return;
        }
        // Over another window the files belong to whoever takes them.
        // SAFETY: passed by value.
        let under = unsafe { WindowFromPoint(cursor()) };
        let items = self.files();
        if under != self.hwnd.get() && under != self.below && !items.is_empty() {
            self.pressed.set(None);
            self.drag.set(None);
            self.look_for_partner(None);
            self.repaint();
            // SAFETY: no arguments. OLE takes the mouse over from here.
            let _ = unsafe { ReleaseCapture() };
            self.away.set(Some((index, from)));
            // Runs until the files are dropped; nothing is borrowed meanwhile.
            if let Err(error) = dragdrop::drag(self.hwnd.get(), &items) {
                tracing::warn!(%error, "could not drag");
            }
            self.away.set(None);
            return self.refresh();
        }
        self.drag.set(Some(by));
        let target = self.under(at).filter(|index| !self.selected.borrow().contains(index));
        let target = target.and_then(|index| self.entries.borrow().get(index).cloned());
        let target = target.filter(|entry| entry.is_dir || is_bin(entry)).map(|entry| entry.path);
        self.look_for_partner(target.is_none().then_some(at));
        self.drop_target.replace(target);
        self.repaint();
    }

    fn under(&self, at: (f32, f32)) -> Option<usize> {
        let grid = self.grid();
        self.cells.borrow().iter().position(|&cell| grid.place(cell).contains(at))
    }

    fn release(&self) {
        let pressed = self.pressed.take();
        self.marquee.set(None);
        let target = self.drop_target.take();
        let partner = self.partner.get().filter(|_| self.joining.get());
        self.look_for_partner(None);
        self.joining.set(false);
        let Some(by) = self.drag.take() else {
            // A click on one of several selected icons selects only that one.
            if let Some((index, _)) = pressed
                && !ctrl_down()
                && !key_down(VK_SHIFT)
            {
                self.choose(index, false, false);
                let id = self.entries.borrow().get(index).and_then(|e| folders::id_of(&e.path));
                // One click, as on a phone.
                if let Some(id) = id.filter(|_| !self.keep_shut.get()) {
                    self.open_folder(id);
                }
            }
            return self.repaint();
        };
        if let Some(partner) = partner {
            return self.join(partner);
        }
        if let Some(target) = target {
            let items = self.files();
            if target == Path::new(RECYCLE_BIN) {
                self.run(Operation::Recycle(items));
            } else if !items.is_empty() {
                self.run(Operation::Move { items, to: target });
            }
            return self.repaint();
        }
        if let Some((index, _)) = pressed {
            self.shift(index, by);
        }
    }

    /// Gives the selection other places. The one that was gripped has the first choice.
    fn shift(&self, index: usize, by: Position) {
        let grid = self.grid();
        let shifted = {
            let cells = self.cells.borrow();
            let center = grid.place(cells[index]).center();
            let to = grid.at((center.0 + by.0, center.1 + by.1));
            let from = cells[index];
            let by = (i32::from(to.0) - i32::from(from.0), i32::from(to.1) - i32::from(from.1));
            let keys: Vec<String> = self.entries.borrow().iter().map(key_of).collect();
            let mut moved = vec![index];
            moved.extend(self.selected.borrow().iter().copied().filter(|&other| other != index));
            grid.shift(&keys, &cells, &moved, by)
        };
        self.change(|saved| saved.cells = shifted);
    }

    fn mark(&self, at: (f32, f32)) {
        let Some((from, _)) = self.marquee.get() else { return };
        self.marquee.set(Some((from, at)));
        let area = rs_files::draw::marquee_rect(from, at);
        let grid = self.grid();
        let cells = self.cells.borrow();
        let hit =
            |index: &usize| !grid.place(cells[*index]).inset(12.0, 6.0).intersect(&area).is_empty();
        self.selected.replace((0..cells.len()).filter(hit).collect());
        self.repaint();
    }

    fn arrow(&self, key: VIRTUAL_KEY) {
        let cells = self.cells.borrow();
        let Some(here) = self.focus.get().and_then(|index| cells.get(index)).copied() else {
            drop(cells);
            if !self.entries.borrow().is_empty() {
                self.choose(0, false, false);
            }
            return;
        };
        let (x, y) = (i32::from(here.0), i32::from(here.1));
        // The closest one in that direction; those straight ahead first.
        let away = |cell: crate::layout::Cell| {
            let (dx, dy) = (i32::from(cell.0) - x, i32::from(cell.1) - y);
            let (ahead, aside) = match key {
                VK_LEFT => (-dx, dy),
                VK_RIGHT => (dx, dy),
                VK_UP => (-dy, dx),
                _ => (dy, dx),
            };
            (ahead > 0).then_some(ahead + 3 * aside.abs())
        };
        let next = (0..cells.len())
            .filter_map(|index| Some((away(cells[index])?, index)))
            .min()
            .map(|(_, index)| index);
        drop(cells);
        if let Some(next) = next {
            self.choose(next, false, false);
        }
    }

    fn key(&self, key: VIRTUAL_KEY) -> bool {
        if self.renaming.borrow().is_some() {
            match key {
                VK_RETURN => self.commit_rename(),
                VK_ESCAPE => _ = self.renaming.replace(None),
                _ => return self.rename.key(key) != Reaction::Ignored,
            }
            return true;
        }
        let ctrl = ctrl_down();
        match key {
            VK_A if ctrl => {
                let count = self.entries.borrow().len();
                self.selected.replace((0..count).collect());
            }
            VK_C if ctrl => self.put_on_clipboard(false),
            VK_X if ctrl => self.put_on_clipboard(true),
            VK_V if ctrl => self.paste(),
            VK_Z if ctrl => self.undo(),
            VK_RETURN => self.open_selection(),
            VK_DELETE => self.delete(),
            VK_F2 => self.start_rename(),
            VK_F5 => self.command(REFRESH),
            VK_ESCAPE => {
                self.selected.take();
                self.cut.take();
            }
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN => self.arrow(key),
            _ => return false,
        }
        true
    }

    fn character(&self, unit: u16) {
        if self.renaming.borrow().is_some() {
            self.rename.character(unit);
            return;
        }
        // Typing a letter goes to the next icon that starts with it.
        let Some(letter) = char::from_u32(unit.into()).filter(|c| c.is_alphanumeric()) else {
            return;
        };
        let letter: String = letter.to_lowercase().collect();
        let found = {
            let entries = self.entries.borrow();
            let start = self.focus.get().map_or(0, |index| index + 1);
            (0..entries.len())
                .map(|step| (start + step) % entries.len())
                .find(|&index| entries[index].name.to_lowercase().starts_with(&letter))
        };
        if let Some(index) = found {
            self.choose(index, false, false);
        }
    }

    // Drawing.

    /// Text that can be read on any picture.
    fn draw_name(&self, p: &mut Painter<'_, Id>, area: Rect, name: &str, opacity: f32) {
        let dark = Color::rgb(0).alpha(0.75 * opacity);
        p.glow_behind(area, name, NAME, dark, 2);
        let light = theme::text().alpha(opacity);
        p.paragraph(area, name, NAME, light, Align::Center, 2);
    }

    fn draw_icon(&self, p: &mut Painter<'_, Id>, index: usize, entry: &Entry, cell: Rect) {
        let size = self.saved.borrow().size.icon();
        let place = cell.inset(3.0, 3.0);
        let touch = p.zone(place, Id::Item(index));
        let selected = self.selected.borrow().contains(&index);
        let target = self.drop_target.borrow().as_ref() == Some(&entry.path);
        let light = p.spring(("hover", &entry.path), f32::from(touch.hovered), Feel::SNAPPY);
        let chosen = p.spring(("chosen", &entry.path), f32::from(selected || target), Feel::SNAPPY);
        let (light, chosen) = (light.clamp(0.0, 1.0), chosen.clamp(0.0, 1.0));
        p.glass(place, 16.0, 0.8 * light * (1.0 - chosen));
        p.tinted_glass(place, 16.0, theme::accent().alpha(0.42), chosen);
        if target {
            p.stroke(place, 16.0, theme::accent());
        }
        let dragged = selected && self.drag.get().is_some();
        let pale = dragged || self.cut.borrow().contains(&entry.path);
        let opacity = if pale { 0.45 } else { 1.0 };
        let joins = self.joining.get() && self.partner.get() == Some(index);
        let joins = p.spring(("joins", &entry.path), f32::from(joins), Feel::BOUNCY);
        if joins > 0.02 {
            // The folder that would be made grows behind the icon.
            let wide = size * (1.0 + 0.36 * joins);
            let icon = rect(place.x, place.y + 5.0, place.w, size).middle(wide, wide);
            p.fill(icon, wide * 0.27, theme::accent().alpha(0.55 * joins.min(1.0)));
            p.stroke(icon, wide * 0.27, theme::text().alpha(0.5 * joins.min(1.0)));
        }
        self.draw_picture(p, entry, place, size, opacity);
        let name = Rect { y: place.y + size + 9.0, h: 34.0, ..place };
        if self.renaming.borrow().as_ref() == Some(&entry.path) {
            let field = Rect { h: 24.0, ..name.inset(-3.0, 0.0) };
            p.zone(field, Id::Rename);
            p.fill(field, 7.0, theme::sheet());
            p.stroke(field, 7.0, theme::accent());
            self.rename.draw(p, field.inset(5.0, 0.0), theme::CAPTION, "", true);
            self.rename_place.set(field);
        } else {
            let shown = &self.title(entry);
            // One line stands right below the picture, where the first of two would be.
            // So does a long word that cannot be broken.
            let one = p.text_width(shown, NAME) <= name.w || !shown.contains([' ', '-']);
            let name = Rect { h: if one { 17.0 } else { name.h }, ..name };
            self.draw_name(p, name, shown, opacity);
        }
    }

    fn draw_picture(
        &self,
        p: &mut Painter<'_, Id>,
        entry: &Entry,
        at: Rect,
        size: f32,
        opacity: f32,
    ) {
        let icon = rect(at.x, at.y + 5.0, at.w, size).middle(size, size);
        match folders::id_of(&entry.path) {
            Some(id) => self.draw_folder(p, id, icon, opacity),
            None => self.draw_small(p, entry, icon, opacity),
        }
    }
}

/// On a thread of its own, since it may wait.
fn start(what: impl FnOnce() -> windows::core::Result<()> + Send + 'static) {
    let spawned = std::thread::Builder::new().name("start".into()).spawn(move || {
        // SAFETY: COM for this short-lived thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if let Err(error) = what() {
            tracing::warn!(%error, "could not start it");
        }
        // A properties window belongs to this thread and would close with it.
        let _ = rs_files::ui::run_message_loop_while_windows_exist();
    });
    if let Err(error) = spawned {
        tracing::error!(%error, "could not start a thread");
    }
}

const OPEN: u32 = 1;
const ELEVATED: u32 = 2;
const OPEN_WITH: u32 = 3;
const LOCATION: u32 = 4;
const CUT: u32 = 5;
const COPY: u32 = 6;
const PASTE: u32 = 7;
const RENAME: u32 = 8;
const DELETE: u32 = 9;
const PROPERTIES: u32 = 10;
const MORE: u32 = 11;
const EMPTY_BIN: u32 = 12;
const REFRESH: u32 = 13;
const UNDO: u32 = 14;
const OPEN_FOLDER: u32 = 15;
const AUTO: u32 = 16;
const SHOWN: u32 = 17;
const NEW_FOLDER: u32 = 18;
const NEW_FILE: u32 = 19;
const DISPLAY: u32 = 20;
const PERSONALIZE: u32 = 21;
const JOIN: u32 = 22;
const DISSOLVE: u32 = 23;
const APP_FOLDERS: u32 = 24;
const FEATURES: u32 = 25;
const ORBIT: u32 = 26;
/// From here on everything belongs to other programs.
const OTHERS: u32 = 10_000;
/// One for each of `Size::ALL`, `SORTS` and the first templates.
const SIZE: u32 = 30;
const SORT: u32 = 40;
const NEW_FROM: u32 = 100;

const SORTS: [(Column, &str); 4] = [
    (Column::Name, "Name"),
    (Column::Kind, "Type"),
    (Column::Modified, "Date modified"),
    (Column::Size, "Size"),
];

impl View for Icons {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        p.zone(p.area(), Id::Blank);
        if self.saved.borrow().shown {
            let grid = self.grid();
            let entries = self.entries.borrow();
            let cells = self.cells.borrow();
            self.missing.set(0);
            for (index, (entry, &cell)) in entries.iter().zip(cells.iter()).enumerate() {
                // An icon that gets another place slides there.
                let place = p.glide(("icon", index, key_hash(entry)), grid.place(cell));
                self.draw_icon(p, index, entry, place);
            }
            if self.missing.get() == 0
                && let Some(began) = self.began.take()
            {
                tracing::info!(icons = entries.len(), time = ?began.elapsed(), "every icon is there");
            }
            if let Some((x, y)) = self.drag.get() {
                let size = self.saved.borrow().size.icon();
                for &index in self.selected.borrow().iter() {
                    let (Some(entry), Some(&cell)) = (entries.get(index), cells.get(index)) else {
                        continue;
                    };
                    let place = grid.place(cell).inset(3.0, 3.0).offset(x, y);
                    self.draw_picture(p, entry, place, size, 0.85);
                }
            }
        }
        if let Some((from, to)) = self.marquee.get() {
            let area = rs_files::draw::marquee_rect(from, to);
            p.fill(area, 6.0, theme::accent().alpha(0.18));
            p.stroke(area, 6.0, theme::accent().alpha(0.8));
        }
    }

    fn input(&self, _: HWND, input: Input<Id>) {
        match input {
            Input::Press { id, button, at, count } => self.press(id, button, at, count),
            Input::Click { id, button: Button::Right, .. } => match id {
                Id::Item(_) => self.item_menu(),
                Id::Blank => self.desktop_menu(),
                Id::Rename => {}
            },
            Input::Release { button: Button::Left, .. } => self.release(),
            Input::Move { at, held: Some(Id::Item(_)) } => self.drag_to(at),
            Input::Move { at, held: Some(Id::Blank) } => self.mark(at),
            Input::Move { at, held: Some(Id::Rename) } => {
                let x = at.0 - self.rename_place.get().x - 5.0;
                self.rename.point(x, theme::CAPTION, screen().scale, true);
                self.repaint();
            }
            _ => {}
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        if let Some(result) = shellmenu::message(msg, w, l) {
            return Some(result);
        }
        match msg {
            WM_WINDOWPOSCHANGING => {
                // SAFETY: for this message `l` points to a WINDOWPOS that may be changed.
                let position = unsafe { &mut *(l.0 as *mut WINDOWPOS) };
                // Right above the wallpaper and below everything else, also when it is active.
                // SAFETY: passed by value; without a window in front there is none.
                match unsafe { GetWindow(self.below, GW_HWNDPREV) } {
                    Ok(above) if above != hwnd => {
                        position.hwndInsertAfter = above;
                        position.flags &= !SWP_NOZORDER;
                    }
                    _ => position.flags |= SWP_NOZORDER,
                }
            }
            WM_KEYDOWN => {
                if !self.key(VIRTUAL_KEY(w.0 as u16)) {
                    return None;
                }
                self.repaint();
            }
            WM_CHAR => {
                self.character(w.0 as u16);
                self.repaint();
            }
            WM_APP_ANSWER => self.take_answers(),
            WM_APP_CHANGED => self.refresh(),
            WM_APP_DONE => self.take_finished(),
            WM_APP_ARRIVED => {
                let panel = HWND(w.0 as *mut _);
                if let Some(window) = &*self.panel.borrow()
                    && window.hwnd() == panel
                {
                    window.show();
                }
                // Not while anything is borrowed: this sends messages.
                if self.panel.borrow().as_ref().is_some_and(|window| window.hwnd() == panel) {
                    panel::focus(panel);
                }
            }
            WM_SETTINGCHANGE if w.0 as u32 == SPI_SETWORKAREA.0 => self.refresh(),
            _ if msg == self.drag_began => self.show_shelf(),
            _ if msg == theme::changed_message() => {
                // SAFETY: our own live window; no callback is passed.
                unsafe { SetTimer(Some(hwnd), TRIM_TIMER, TRIM_DELAY, None) };
            }
            WM_TIMER if w.0 == JOIN_TIMER => {
                // SAFETY: our own live window.
                let _ = unsafe { KillTimer(Some(hwnd), JOIN_TIMER) };
                self.joining.set(self.partner.get().is_some());
                self.repaint();
            }
            WM_TIMER if w.0 == CHECK_TIMER => {
                // SAFETY: our own live window.
                let _ = unsafe { KillTimer(Some(hwnd), CHECK_TIMER) };
                self.checks.set(true);
                self.repaint();
            }
            WM_TIMER if w.0 == TRIM_TIMER => {
                self.keep_pictures();
                // Everything is on the screen. What it took to get there goes back to Windows.
                // SAFETY: our own live window; the pseudo-handle is always valid, and the two
                // maximum values mean "trim".
                unsafe {
                    let _ = KillTimer(Some(hwnd), TRIM_TIMER);
                    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
                }
            }
            WM_CLOSE => {}
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

fn key_hash(entry: &Entry) -> u64 {
    rs_ui::motion::key(&entry.path)
}

impl DropZone for Icons {
    fn drop_at(&self, _: HWND, at: Option<(i32, i32)>) -> Option<PathBuf> {
        let folder = at.and_then(|(x, y)| {
            let scale = screen().scale;
            let at = (x as f32 / scale, y as f32 / scale);
            self.landing.set(Some((at, Instant::now())));
            let entry = self.under(at).and_then(|index| self.entries.borrow().get(index).cloned());
            let into = entry.filter(|entry| entry.is_dir || is_bin(entry)).map(|entry| entry.path);
            into.or_else(|| self.desktop())
        });
        let mark = folder.clone().filter(|folder| Some(folder) != self.desktop().as_ref());
        if *self.drop_target.borrow() != mark {
            self.drop_target.replace(mark);
            self.repaint();
        }
        folder
    }

    fn receive(&self, items: Vec<PathBuf>, to: PathBuf, moving: bool) -> Option<Arc<Progress>> {
        self.start(if to.as_os_str() == dragdrop::BIN {
            Operation::Recycle(items)
        } else if moving {
            Operation::Move { items, to }
        } else {
            Operation::Copy { items, to }
        })
    }

    fn take(&self, at: (i32, i32)) -> bool {
        // Back on the desktop: nobody wanted to move files from one desktop folder to the other.
        let Some((index, from)) = self.away.get() else { return false };
        let scale = screen().scale;
        let at = (at.0 as f32 / scale, at.1 as f32 / scale);
        let target = self.under(at).and_then(|index| self.entries.borrow().get(index).cloned());
        if target.is_some_and(|entry| entry.is_dir || is_bin(&entry)) {
            return false;
        }
        self.drop_target.take();
        self.shift(index, (at.0 - from.0, at.1 - from.1));
        true
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Ole::OleInitialize;

    use super::*;

    fn sandbox(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rs-desktop-{name}-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("Folder")).unwrap();
        for file in ["b.txt", "a.txt", "صورة.txt"] {
            std::fs::write(folder.join(file), file).unwrap();
        }
        folder
    }

    fn window(folders: Vec<PathBuf>) -> (Rc<Icons>, ViewWindow<Icons>) {
        // SAFETY: OLE for this test thread.
        let _ = unsafe { OleInitialize(None) };
        let icons =
            Rc::new(Icons::new(HWND::default(), folders, Saved::default(), AppFolders::default()));
        let options = ViewOptions {
            class: "rs-desktop-icons-test",
            title: "",
            rect: screen().rect,
            scale: screen().scale,
            style: WS_POPUP,
            ex_style: WS_EX_TOOLWINDOW,
            edge: Edge::Clear,
        };
        let window = ViewWindow::create(&options, Rc::clone(&icons)).unwrap();
        icons.attach(window.hwnd()).unwrap();
        icons.refresh();
        (icons, window)
    }

    #[test]
    fn icons_can_be_moved_and_stay() {
        let folder = sandbox("move");
        let (icons, window) = window(vec![folder.clone()]);
        window.snapshot().unwrap();
        let find = |name: &str| {
            icons.entries.borrow().iter().position(|entry| entry.name == name).unwrap()
        };
        let index = find("a.txt");
        let place = icons.grid().place(icons.cells.borrow()[index]).center();
        icons.press(Some(Id::Item(index)), Button::Left, place, 1);
        // As far as three columns to the right.
        let width = icons.grid().place((1, 0)).x - icons.grid().place((0, 0)).x;
        icons.drag.set(Some((3.0 * width, 0.0)));
        icons.release();
        let moved = icons.cells.borrow()[index];
        assert_eq!(moved.0, 3);
        std::fs::write(folder.join("0 new.txt"), "").unwrap();
        icons.refresh();
        assert_eq!(icons.cells.borrow()[find("a.txt")], moved, "it stays there");
        icons.command(SIZE);
        window.snapshot().unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn pictures_from_the_last_time_are_there_at_once() {
        let folder = sandbox("before");
        let (icons, window) = window(vec![folder.clone()]);
        let entry = icons.entries.borrow().iter().find(|e| e.name == "Folder").cloned().unwrap();
        let key = format!("48|{}|{}", entry.modified, entry.path.display());
        let before = Image::new(1, 1, vec![0xff00_ff00]);
        icons.remember(vec![(key.clone(), before.clone())]);
        let shown = |icons: &Icons| icons.picture(&entry, 48).map(|icon| (*icon.image).clone());
        assert_eq!(shown(&icons), Some(before.clone()));
        assert!(!icons.from_before.borrow().contains(&key), "asked for again, but only once");
        icons.take_picture(key.clone(), None);
        icons.take_picture(key.clone(), Some(before.clone().into()));
        assert!(!icons.unsaved.get() && shown(&icons) == Some(before.clone()));
        // Windows has a newer one.
        for _ in 0..200 {
            icons.take_answers();
            if shown(&icons) != Some(before.clone()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(icons.unsaved.get() && shown(&icons).is_some_and(|image| image != before));
        drop(window);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn coming_back_from_another_window_only_moves_the_icon() {
        let folder = sandbox("back");
        let (icons, _window) = window(vec![folder.clone()]);
        let index = icons.entries.borrow().iter().position(|e| e.name == "b.txt").unwrap();
        icons.choose(index, false, false);
        let from = icons.grid().place(icons.cells.borrow()[index]).center();
        assert!(!icons.take((500, 500)), "files of others are taken by the folder");
        icons.away.set(Some((index, from)));
        let to = icons.grid().place((5, 2)).center();
        let scale = screen().scale;
        assert!(icons.take(((to.0 * scale) as i32, (to.1 * scale) as i32)));
        assert_eq!(icons.cells.borrow()[index], (5, 2));
        assert!(folder.join("b.txt").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    fn index_of(icons: &Icons, name: &str) -> usize {
        icons.entries.borrow().iter().position(|entry| entry.name == name).unwrap()
    }

    /// Drags one icon onto the middle of the picture of another one.
    fn drag_onto(icons: &Icons, from: &str, to: &str, wait: bool) {
        let place = |index: usize| {
            let cell = icons.grid().place(icons.cells.borrow()[index]);
            (cell.center().0, cell.y + 28.0)
        };
        let (index, target) = (index_of(icons, from), place(index_of(icons, to)));
        icons.press(Some(Id::Item(index)), Button::Left, place(index), 1);
        icons.drag.set(Some((9.0, 9.0)));
        icons.look_for_partner(Some(target));
        if wait {
            icons.message(icons.hwnd.get(), WM_TIMER, WPARAM(JOIN_TIMER), LPARAM(0));
        }
        icons.release();
        icons.commit_rename();
    }

    #[test]
    fn one_icon_on_another_makes_a_folder() {
        let folder = sandbox("group");
        let (icons, window) = window(vec![folder.clone()]);
        let homes = icons.saved.borrow().cells.clone();
        let count = icons.entries.borrow().len();
        drag_onto(&icons, "a.txt", "b.txt", false);
        assert!(icons.groups.borrow().0.is_empty(), "only passing by");
        icons.saved.borrow_mut().cells = homes.clone();
        icons.refresh();

        drag_onto(&icons, "a.txt", "b.txt", true);
        assert_eq!(icons.entries.borrow().len(), count - 1);
        let names = |icons: &Icons| {
            icons.inside(1).iter().map(|entry| entry.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(&icons), ["b.txt", "a.txt"]);
        icons.rename_folder(1, "Mine");
        window.snapshot().unwrap();
        // Joining another one does not wait.
        drag_onto(&icons, "صورة.txt", "Mine", false);
        assert_eq!(icons.inside(1).len(), 3);
        assert!(folder.join("a.txt").exists(), "no file is moved");

        icons.switch_folders(false);
        assert_eq!(icons.saved.borrow().cells, homes, "everything is back where it was");
        icons.switch_folders(true);
        assert_eq!(icons.inside(1).len(), 3);

        // Gone for a moment, as when a program is updated.
        std::fs::remove_file(folder.join("a.txt")).unwrap();
        icons.refresh();
        assert_eq!(names(&icons), ["b.txt", "صورة.txt"]);
        std::fs::write(folder.join("a.txt"), "").unwrap();
        icons.refresh();
        assert_eq!(names(&icons), ["b.txt", "a.txt", "صورة.txt"]);

        let key = |name: &str| folder.join(name).display().to_string().to_lowercase();
        icons.take_out(1, &key("a.txt"), None);
        icons.take_out(1, &key("b.txt"), None);
        assert!(icons.groups.borrow().0.is_empty() && icons.entries.borrow().len() == count);
        let cells = icons.cells.borrow();
        assert_eq!(cells.iter().collect::<HashSet<_>>().len(), count, "each has its own place");
        drop(cells);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_folder_opens_and_closes() {
        let folder = sandbox("open");
        let (icons, _window) = window(vec![folder.clone()]);
        drag_onto(&icons, "a.txt", "b.txt", true);
        icons.open_folder(1);
        let panel = icons.panel.borrow().as_ref().map(ViewWindow::snapshot).unwrap().unwrap();
        assert!(panel.0 > 200 && panel.1 > 100);
        icons.rename_folder(1, "Texts");
        assert_eq!(icons.entries.borrow()[index_of(&icons, "Texts")].path, folders::path_of(1));
        assert!(icons.panel.borrow().is_some());
        std::fs::remove_file(folder.join("a.txt")).unwrap();
        icons.refresh();
        assert!(icons.panel.borrow().is_none(), "it would have the wrong size");
        icons.dissolve(1);
        assert!(icons.inside.borrow().is_empty());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn dropping_on_a_folder_moves_into_it() {
        let folder = sandbox("into");
        let (icons, _window) = window(vec![folder.clone()]);
        let index = icons.entries.borrow().iter().position(|e| e.name == "b.txt").unwrap();
        icons.choose(index, false, false);
        icons.pressed.set(Some((index, (0.0, 0.0))));
        icons.drag.set(Some((50.0, 50.0)));
        icons.drop_target.replace(Some(folder.join("Folder")));
        icons.release();
        let inside = folder.join(r"Folder\b.txt");
        for _ in 0..60 {
            if inside.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(inside.exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// `cargo test --release -p rs-desktop -- --ignored --nocapture live`
    #[test]
    #[ignore = "shows windows for two seconds"]
    fn live() {
        use windows::Win32::{
            System::{
                ProcessStatus::{
                    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
                },
                Threading::GetProcessTimes,
            },
            UI::WindowsAndMessaging::{
                DispatchMessageW, GetForegroundWindow, IsWindow, MSG, PM_REMOVE, PeekMessageW,
            },
        };
        let memory = || {
            let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
            let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            // SAFETY: the structure is as large as stated.
            unsafe {
                let pointer = (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>();
                GetProcessMemoryInfo(GetCurrentProcess(), pointer, size).unwrap();
            }
            counters.PrivateUsage as f64 / 1048576.0
        };
        let busy = || {
            let mut times = [windows::Win32::Foundation::FILETIME::default(); 4];
            let [a, b, kernel, user] = &mut times;
            // SAFETY: valid out-pointers.
            unsafe { GetProcessTimes(GetCurrentProcess(), a, b, kernel, user).unwrap() };
            f64::from(times[2].dwLowDateTime.wrapping_add(times[3].dwLowDateTime)) / 1e4
        };
        let pump = |milliseconds: u64| {
            let end = Instant::now() + Duration::from_millis(milliseconds);
            let mut msg = MSG::default();
            while Instant::now() < end {
                // SAFETY: a valid out-pointer; messages of this thread.
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let folders = [FOLDERID_Desktop, FOLDERID_PublicDesktop].iter().filter_map(known).collect();
        let (icons, window) = window(folders);
        window.snapshot().unwrap();
        pump(700);
        window.snapshot().unwrap();
        pump(300);
        println!("without folders: {:.1} MB", memory());
        icons.selected.replace((2..9).collect());
        icons.join(1);
        icons.renaming.take();
        window.snapshot().unwrap();
        println!("with a folder: {:.1} MB", memory());
        for turn in 0..4 {
            let start = Instant::now();
            icons.open_folder(1);
            let opened = start.elapsed();
            let hwnd = icons.panel.borrow().as_ref().map(ViewWindow::hwnd);
            pump(500);
            let quiet = busy();
            pump(300);
            // SAFETY: no pointers.
            let front = Some(unsafe { GetForegroundWindow() }) == hwnd;
            println!(
                "{turn}: open after {opened:?}, in front {front}, {:.1} MB, {:.1} ms work while it rests",
                memory(),
                busy() - quiet
            );
            icons.close_panel();
            pump(350);
            // SAFETY: a handle by value.
            assert!(!unsafe { IsWindow(hwnd) }.as_bool(), "really gone");
            println!("   closed: {:.1} MB", memory());
        }
    }

    /// `cargo test --release -p rs-desktop -- --ignored --nocapture pointer_cost`
    #[test]
    #[ignore = "a measurement"]
    fn pointer_cost() {
        use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_MOUSEMOVE};
        let folders = [FOLDERID_Desktop, FOLDERID_PublicDesktop].iter().filter_map(known).collect();
        let (icons, window) = window(folders);
        for _ in 0..40 {
            window.draw_now();
            std::thread::sleep(Duration::from_millis(20));
            icons.take_answers();
        }
        let count = icons.entries.borrow().len();
        let mut times = Vec::new();
        for turn in 0..30 {
            let place = icons.grid().place(icons.cells.borrow()[turn % count]).center();
            let scale = window.scale();
            let at = ((place.1 * scale) as isize) << 16 | (place.0 * scale) as isize;
            // SAFETY: our own live window on this thread; no pointers are passed.
            unsafe { SendMessageW(window.hwnd(), WM_MOUSEMOVE, None, Some(LPARAM(at))) };
            for _ in 0..12 {
                let start = Instant::now();
                window.draw_now();
                times.push(start.elapsed().as_secs_f64() * 1e3);
                std::thread::sleep(Duration::from_millis(8));
            }
        }
        let total: f64 = times.iter().sum();
        times.sort_by(f64::total_cmp);
        println!(
            "{count} icons: {:.3} ms in the middle, {:.3} slowest, {:.1} ms for one icon",
            times[times.len() / 2],
            times[times.len() - 1],
            total / 30.0
        );
    }

    /// `RS_PICTURES=folder cargo test -p rs-desktop -- --ignored pictures`
    #[test]
    #[ignore = "needs a folder for the pictures"]
    fn pictures() {
        let target = PathBuf::from(std::env::var("RS_PICTURES").unwrap());
        let folders = [FOLDERID_Desktop, FOLDERID_PublicDesktop].iter().filter_map(known).collect();
        let (icons, window) = window(folders);
        icons.choose(2, false, false);
        for _ in 0..120 {
            window.snapshot().unwrap();
            std::thread::sleep(Duration::from_millis(25));
            icons.take_answers();
        }
        window.save_picture(&target.join("desktop.bmp")).unwrap();
        let cells: Vec<usize> = (0..icons.entries.borrow().len())
            .filter(|&index| !icons.entries.borrow()[index].is_shell)
            .collect();
        icons.selected.replace(cells.iter().copied().skip(1).take(6).collect());
        icons.join(cells[0]);
        icons.rename_folder(1, "Games");
        icons.renaming.take();
        icons.selected.replace(cells.iter().copied().skip(3).take(2).collect());
        icons.join(cells[5]);
        icons.renaming.take();
        icons.selected.take();
        icons.open_folder(1);
        for _ in 0..80 {
            window.snapshot().unwrap();
            icons.panel.borrow().as_ref().unwrap().snapshot().unwrap();
            std::thread::sleep(Duration::from_millis(15));
            icons.take_answers();
        }
        window.save_picture(&target.join("folders.bmp")).unwrap();
        icons.panel.borrow().as_ref().unwrap().save_picture(&target.join("panel.bmp")).unwrap();
    }
}
