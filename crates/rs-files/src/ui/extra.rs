//! Menus and commands beyond the basics: tabs, crumbs, filters, sending files elsewhere, and
//! what the details pane asks for.

use rs_ui::{redirect, shell};
use windows::Win32::{
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::Shell::{
        FOLDERID_Desktop, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
        KF_FLAG_DEFAULT, SHFMT_ID_DEFAULT, SHFMT_OPT_FULL, SHFormatDrive, SHGetKnownFolderPath,
        SIGDN_FILESYSPATH,
    },
};

use super::*;
use crate::{defaults, entry::Group, facts, places::Location, shellspace, state::Look};

impl Files {
    // How the folder looks.

    fn look(&self) -> Look {
        Look { mode: self.mode.get(), order: self.order.get(), group: self.group.get() }
    }

    /// Every folder keeps its own look.
    pub fn apply_look(&self) {
        let look = self.with_tab(|tab| match &tab.location {
            Location::Shell { .. } => Look { mode: Mode::Tiles, ..Look::default() },
            location => self.saved.borrow().look_of(location.folder()),
        });
        self.mode.set(look.mode);
        self.order.set(look.order);
        self.group.set(look.group);
    }

    pub fn keep_look(&self) {
        let folder = self.with_tab(|tab| tab.location.folder().map(Path::to_owned));
        self.saved.borrow_mut().remember(folder.as_deref(), self.look());
        self.save_state();
    }

    pub fn use_look_everywhere(&self) {
        {
            let mut saved = self.saved.borrow_mut();
            saved.look = self.look();
            saved.looks.clear();
        }
        self.save_state();
        self.notice.replace(Some("All folders look like this one now".into()));
    }

    pub fn set_group(&self, group: Group) {
        self.group.set(group);
        self.change_tab(|tab| tab.sort(self.order.get(), group));
        self.keep_look();
        self.scroll_to(self.with_tab(|tab| tab.scroll));
    }

    pub fn group_items(&self) -> Vec<Item> {
        GROUPS
            .iter()
            .zip(GROUP_BY..)
            .map(|((group, title), id)| Item::new(id, *title).checked(*group == self.group.get()))
            .collect()
    }

    /// The columns of the list, for a right click on their titles.
    pub fn column_menu(&self) {
        let shown: Vec<Column> =
            self.saved.borrow().columns.iter().map(|(column, _)| *column).collect();
        let all = [
            (Column::Modified, "Date modified", 160.0),
            (Column::Created, "Date created", 160.0),
            (Column::Kind, "Type", 170.0),
            (Column::Size, "Size", 90.0),
        ];
        let items = all
            .iter()
            .zip(1..)
            .map(|((column, title, _), id)| Item::new(id, *title).checked(shown.contains(column)))
            .collect();
        let Some(choice) = menu::show(items, cursor(), false) else { return };
        let (column, _, width) = all[choice as usize - 1];
        {
            let mut saved = self.saved.borrow_mut();
            if shown.contains(&column) {
                saved.columns.retain(|(known, _)| *known != column);
            } else {
                saved.columns.push((column, width));
                let rank = |wanted: Column| all.iter().position(|(known, ..)| *known == wanted);
                saved.columns.sort_by_key(|(known, _)| rank(*known));
            }
        }
        self.save_state();
        self.repaint();
    }

    /// Drags the left edge of a column. The name takes or gives the room.
    pub fn resize_column(&self, column: Column, x: f32) {
        let Some((start, width)) = self.grip.get() else { return };
        let mut saved = self.saved.borrow_mut();
        if let Some(known) = saved.columns.iter_mut().find(|(known, _)| *known == column) {
            known.1 = (width - (x - start)).clamp(60.0, 480.0);
        }
        drop(saved);
        self.repaint();
    }

    // Tabs.

    pub fn tab_menu(&self, index: usize) {
        const DUPLICATE: u32 = 1;
        const CLOSE: u32 = 2;
        const OTHERS: u32 = 3;
        const RIGHT: u32 = 4;
        const REOPEN: u32 = 5;
        let count = self.tabs.borrow().len();
        let items = vec![
            Item::new(DUPLICATE, "Duplicate tab").glyph('\u{E8C8}'),
            Item::separator(),
            Item::new(CLOSE, "Close tab").glyph('\u{E711}').hint("Ctrl+W"),
            Item::new(OTHERS, "Close other tabs").enabled(count > 1),
            Item::new(RIGHT, "Close tabs to the right").enabled(index + 1 < count),
            Item::separator(),
            Item::new(REOPEN, "Reopen closed tab")
                .glyph('\u{E7A7}')
                .hint("Ctrl+Shift+T")
                .enabled(!self.closed.borrow().is_empty()),
        ];
        match menu::show(items, cursor(), false) {
            Some(DUPLICATE) => {
                let location = self.tabs.borrow().get(index).map(|tab| tab.location.clone());
                location.into_iter().for_each(|location| self.new_tab(location));
            }
            Some(CLOSE) => self.close_tab(index),
            Some(OTHERS) => {
                (index + 1..count).rev().for_each(|other| self.close_tab(other));
                (0..index).rev().for_each(|other| self.close_tab(other));
            }
            Some(RIGHT) => (index + 1..count).rev().for_each(|other| self.close_tab(other)),
            Some(REOPEN) => self.reopen_tab(),
            _ => {}
        }
    }

    pub fn reopen_tab(&self) {
        let location = self.closed.borrow_mut().pop();
        location.into_iter().for_each(|location| self.new_tab(location));
    }

    /// Moves a tab to where the pointer holds it.
    pub fn drag_tab(&self, x: f32) {
        let width = self.tab_width.get().max(1.0);
        let from = self.active.get();
        let count = self.tabs.borrow().len();
        let to = (((x - 8.0) / width).max(0.0) as usize).min(count - 1);
        if to != from {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs.remove(from);
            tabs.insert(to, tab);
            drop(tabs);
            self.active.set(to);
            self.repaint();
        }
    }

    // The address bar.

    /// The folders beside the way, behind the arrow of a crumb.
    pub fn crumb_menu(&self, index: usize) {
        const MOST: usize = 40;
        let place = self.with_tab(|tab| tab.location.crumbs().into_iter().nth(index));
        let Some((_, place)) = place else { return };
        let folders: Vec<(String, Location)> = match &place {
            Location::Home => {
                let usual = self.usual.iter().map(|p| (p.name.clone(), p.path.clone()));
                let drives = self.drives.borrow();
                let drives = drives.iter().map(|drive| (drive.name.clone(), drive.path.clone()));
                usual.chain(drives).map(|(name, path)| (name, Location::Folder(path))).collect()
            }
            Location::Computer => {
                let drives = self.drives.borrow();
                let drives = drives.iter().map(|drive| (drive.name.clone(), drive.path.clone()));
                drives.map(|(name, path)| (name, Location::Folder(path))).collect()
            }
            Location::Folder(path) => {
                let mut entries = entry::read(path, self.show_hidden.get()).unwrap_or_default();
                entries.retain(|entry| entry.is_dir);
                entry::sort(&mut entries, Order::default());
                entries.into_iter().map(|e| (e.name, Location::Folder(e.path))).collect()
            }
            _ => Vec::new(),
        };
        let items: Vec<Item> = folders
            .iter()
            .take(MOST)
            .zip(1..)
            .map(|((name, _), id)| Item::new(id, name.clone()).glyph('\u{E8B7}'))
            .collect();
        if items.is_empty() {
            return;
        }
        if let Some(choice) = menu::show(items, cursor(), false) {
            self.open(folders[choice as usize - 1].1.clone());
        }
    }

    /// Tab goes through the folders that start with what was typed.
    pub fn complete_address(&self) {
        let text = self.address.text();
        let (typed, step) = match &*self.completion.borrow() {
            Some((typed, last, step)) if *last == text => (typed.clone(), step + 1),
            _ => (text, 0),
        };
        let Some((folder, start)) = typed.rsplit_once('\\') else { return };
        let root = PathBuf::from(format!("{folder}\\"));
        let start = start.to_lowercase();
        let mut names: Vec<String> = entry::read(&root, true)
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| entry.is_dir && entry.name.to_lowercase().starts_with(&start))
            .map(|entry| entry.name)
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        if names.is_empty() {
            return;
        }
        let whole = format!("{folder}\\{}", names[step % names.len()]);
        self.address.set(&whole);
        self.completion.replace(Some((typed, whole, step)));
        self.repaint();
    }

    // Searching.

    pub fn filter_menu(&self, at: (f32, f32)) {
        const WORDS: [&str; 15] = [
            "kind:folder",
            "kind:document",
            "kind:image",
            "kind:video",
            "kind:music",
            "kind:program",
            "date:today",
            "date:week",
            "date:month",
            "date:year",
            "size:<100kb",
            "size:>1mb",
            "size:>100mb",
            "size:>1gb",
            "content:",
        ];
        const TITLES: [&str; 15] = [
            "Folders",
            "Documents",
            "Pictures",
            "Videos",
            "Music",
            "Programs",
            "Today",
            "Last week",
            "Last month",
            "Last year",
            "Up to 100 KB",
            "Over 1 MB",
            "Over 100 MB",
            "Over 1 GB",
            "Words inside files",
        ];
        const NONE: u32 = 100;
        let now = self.search.text().to_lowercase();
        let pick = |range: std::ops::Range<usize>| -> Vec<Item> {
            range
                .map(|at| Item::new(at as u32 + 1, TITLES[at]).checked(now.contains(WORDS[at])))
                .collect()
        };
        let mut items = vec![
            Item::submenu("Kind", pick(0..6)).glyph('\u{E8FD}'),
            Item::submenu("Date modified", pick(6..10)).glyph('\u{E787}'),
            Item::submenu("Size", pick(10..14)).glyph('\u{E74C}'),
        ];
        items.extend(pick(14..15));
        items.extend([Item::separator(), Item::new(NONE, "Without filters").glyph('\u{E894}')]);
        let place = self.below(at.0 - 20.0, crate::draw::TITLE_BAR + crate::draw::TOOLBAR + 40.0);
        let Some(choice) = menu::show(items, place, false) else { return };
        let text = self.search.text();
        let is_filter = |word: &str| {
            ["kind:", "date:", "size:", "ext:"].iter().any(|start| word.starts_with(start))
        };
        let new = if choice == NONE {
            let rest = text.split("content:").next().unwrap_or_default();
            rest.split_whitespace().filter(|word| !is_filter(word)).collect::<Vec<_>>().join(" ")
        } else {
            let word = WORDS[choice as usize - 1];
            // One of each kind: another size instead of a second one.
            let kind = word.split_inclusive(':').next().unwrap_or(word);
            let (before, content) = match text.split_once("content:") {
                Some((before, content)) => (before.to_owned(), format!("content:{content}")),
                None => (text.clone(), String::new()),
            };
            let rest = before.split_whitespace().filter(|old| !old.starts_with(kind));
            let mut words: Vec<&str> = rest.collect();
            if word != "content:" {
                words.push(word);
            }
            let last = if word == "content:" && content.is_empty() { word } else { &content };
            words.push(last);
            words.join(" ").trim().to_owned()
        };
        self.search.set(&new);
        self.focus.set(Focus::Search);
        self.search_changed();
        self.repaint();
    }

    // Sending files elsewhere.

    fn pick_folder(&self, title: &str) -> Option<PathBuf> {
        // SAFETY: COM is initialized on this thread, and strings outlive the calls. The text is
        // copied before it is freed.
        unsafe {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let options = dialog.GetOptions().ok()?;
            dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
            dialog.SetTitle(&HSTRING::from(title)).ok()?;
            dialog.Show(Some(self.hwnd.get())).ok()?;
            ops::name_of(&dialog.GetResult().ok()?, SIGDN_FILESYSPATH).ok().map(PathBuf::from)
        }
    }

    /// Copies or moves the selection to a folder that the user picks.
    pub fn send_to_folder(&self, cut: bool) {
        let items = self.with_tab(Tab::paths);
        let title = if cut { "Move to folder" } else { "Copy to folder" };
        let Some(to) = self.pick_folder(title).filter(|_| !items.is_empty()) else { return };
        self.run_operation(if cut {
            Operation::Move { items, to }
        } else {
            Operation::Copy { items, to }
        });
    }

    pub fn send_to_desktop(&self) {
        // SAFETY: the string is copied, then released as the function requires.
        let desktop = unsafe {
            SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok().map(|text| {
                let path = String::from_utf16_lossy(text.as_wide());
                windows::Win32::System::Com::CoTaskMemFree(Some(text.0.cast()));
                PathBuf::from(path)
            })
        };
        let items = self.with_tab(Tab::paths);
        if let Some(to) = desktop.filter(|_| !items.is_empty()) {
            self.run_operation(Operation::Link { items, to });
            self.notice.replace(Some("Shortcut on the desktop".into()));
        }
    }

    pub fn create_links(&self) {
        let items = self.with_tab(Tab::paths);
        if let Some(to) = self.with_tab(|tab| tab.location.folder().map(Path::to_owned)) {
            self.run_operation(Operation::Link { items, to });
        }
    }

    /// Asks for the target of a new shortcut, as "New > Shortcut" does.
    pub fn new_shortcut(&self) {
        let Some(to) = self.with_tab(|tab| tab.location.folder().map(Path::to_owned)) else {
            return;
        };
        // SAFETY: COM is initialized on this thread.
        let target = unsafe {
            let dialog: windows::core::Result<IFileOpenDialog> =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER);
            dialog.and_then(|dialog| {
                dialog.SetTitle(&HSTRING::from("What should the shortcut open?"))?;
                dialog.Show(Some(self.hwnd.get()))?;
                ops::name_of(&dialog.GetResult()?, SIGDN_FILESYSPATH)
            })
        };
        if let Ok(target) = target {
            self.run_operation(Operation::Link { items: vec![target.into()], to });
        }
    }

    pub fn new_from_template(&self, index: usize) {
        let template = self.templates.borrow().get(index).cloned();
        let folder = self.with_tab(|tab| tab.location.folder().map(Path::to_owned));
        let (Some(template), Some(folder)) = (template, folder) else { return };
        let stem = format!("New {}", template.title);
        let path = entry::free_name(&folder, &stem, &template.extension);
        self.create_with(
            Operation::NewFrom { path: path.clone(), contents: template.contents },
            path,
            false,
        );
    }

    // Drives.

    pub fn drive_items(&self, path: &Path) -> Vec<Item> {
        let is_drive = path.parent().is_none() && !path.display().to_string().starts_with(r"\\");
        if !is_drive {
            return Vec::new();
        }
        let system = std::env::var("SystemDrive").unwrap_or_default().to_lowercase();
        let own = path.display().to_string().to_lowercase().starts_with(&system);
        vec![
            Item::separator(),
            Item::new(EJECT, "Eject").glyph('\u{F847}').enabled(!own),
            Item::new(FORMAT, "Format...").glyph('\u{E894}').enabled(!own),
        ]
    }

    pub fn format_drive(&self, path: &Path) {
        let letter = path.display().to_string().bytes().next().map(|b| b.to_ascii_uppercase());
        let Some(number @ 0..26) = letter.and_then(|letter| letter.checked_sub(b'A')) else {
            return;
        };
        // Windows' own dialog, which explains and asks before anything happens.
        // SAFETY: our own live window; only numbers besides.
        unsafe {
            SHFormatDrive(self.hwnd.get(), number.into(), SHFMT_ID_DEFAULT, SHFMT_OPT_FULL);
        }
    }

    /// The menu of Windows for one folder or drive that is not in the list.
    pub fn windows_menu_of(&self, path: &Path) {
        let items = [path.to_owned()];
        if let Err(error) = shellmenu::show(self.hwnd.get(), path, &items, cursor()) {
            tracing::warn!(%error, "the menu failed");
        }
        self.refresh();
    }

    // Opening.

    /// Where opening this leads inside our own window, if it does.
    pub fn inside(&self, entry: &Entry) -> Option<Location> {
        if entry.is_shell {
            return shellspace::open(&entry.path);
        }
        if entry.is_dir {
            return Some(Location::Folder(entry.path.clone()));
        }
        if entry.extension() == "lnk" {
            let place = redirect::to_files(&entry.path.display().to_string(), "")?;
            return Location::parse(&place);
        }
        (entry.is_archive() && shellspace::opens_as_folder(&entry.path))
            .then(|| shellspace::open(&entry.path))
            .flatten()
    }

    // What Windows and we know about what was opened.

    /// Folders on the home page, and whether they are there for good. Then come those that are
    /// used most.
    pub fn quick(&self) -> Vec<(Place, bool)> {
        let mut places: Vec<_> = self.usual.iter().map(|place| (place.clone(), true)).collect();
        let pinned = self.pinned.borrow();
        let named = |path: &Path| Place { name: places::folder_name(path), path: path.into() };
        places.extend(pinned.iter().map(|path| (named(path), true)));
        let known = self.known.borrow();
        let often = known.often.iter().filter(|e| e.is_dir && !pinned.contains(&e.path)).take(4);
        places.extend(often.map(|entry| (named(&entry.path), false)));
        places
    }

    /// Files and folders for the sidebar.
    pub fn often(&self) -> Vec<Entry> {
        let (known, pinned) = (self.known.borrow(), self.pinned.borrow());
        known.often.iter().filter(|e| !pinned.contains(&e.path)).take(4).cloned().collect()
    }

    /// The rows of the chosen list on the home page.
    pub fn home_rows(&self) -> Vec<Entry> {
        let known = self.known.borrow();
        match self.home_list.get() {
            HomeList::Recent => known.recent.clone(),
            HomeList::Favorites => known.favorites.clone(),
            HomeList::Shared => known.shared.clone(),
        }
    }

    pub fn is_favorite(&self, path: &Path) -> bool {
        self.known.borrow().favorites.iter().any(|entry| entry.path == path)
    }

    pub fn set_favorite(&self, paths: Vec<PathBuf>, on: bool) {
        if let Some(worker) = self.worker.get() {
            worker.set_favorite(paths, on);
        }
    }

    /// Opens a file and remembers that.
    pub fn open_file(&self, path: PathBuf) {
        if let Some(worker) = self.worker.get() {
            worker.visit(path.clone(), false);
        }
        self.start(path, "");
    }

    /// Someone who only passes through a folder does not use it.
    pub fn leave_folder(&self, next: Option<PathBuf>) {
        const STAY: Duration = Duration::from_secs(4);
        let mut stay = self.stay.borrow_mut();
        if stay.as_ref().map(|(folder, _)| folder) == next.as_ref() {
            return;
        }
        let before = std::mem::replace(&mut *stay, next.map(|folder| (folder, Instant::now())));
        if let Some((folder, since)) = before
            && since.elapsed() >= STAY
            && let Some(worker) = self.worker.get()
        {
            worker.visit(folder, true);
        }
    }

    pub fn known_menu(&self, entry: &Entry) {
        if entry.is_dir {
            return self.place_menu(Location::Folder(entry.path.clone()));
        }
        let favorite = self.is_favorite(&entry.path);
        let (star, text) = favorite_text(favorite);
        let mut items = vec![
            Item::new(OPEN, "Open").glyph('\u{E8E5}'),
            Item::new(OPEN_WITH, "Open with...").glyph('\u{E7AC}'),
            Item::new(SHOW_FOLDER, "Open file location").glyph('\u{E838}'),
            Item::separator(),
            Item::new(FAVORITE, text).glyph(star),
        ];
        if self.known.borrow().often.iter().any(|known| known.path == entry.path) {
            items.push(Item::new(FORGET, "Remove from the lists").glyph('\u{E711}'));
        }
        items.push(Item::separator());
        items.push(Item::new(PROPERTIES, "Properties").glyph('\u{E90F}'));
        items.push(Item::new(MORE, "More options").glyph('\u{E712}'));
        let path = entry.path.clone();
        match menu::show(items, cursor(), false) {
            Some(OPEN) => self.open_file(path),
            Some(OPEN_WITH) => self.start(path, "openas"),
            Some(SHOW_FOLDER) => self.show_in_folder(path),
            Some(FAVORITE) => self.set_favorite(vec![path], !favorite),
            Some(FORGET) => {
                if let Some(worker) = self.worker.get() {
                    worker.forget(path);
                }
            }
            Some(PROPERTIES) => self.start(path, "properties"),
            Some(MORE) => self.windows_menu_of(&path),
            _ => {}
        }
    }

    pub fn show_in_folder(&self, path: PathBuf) {
        let Some(parent) = path.parent() else { return };
        self.open(Location::Folder(parent.into()));
        self.change_tab(|tab| tab.reveal = vec![path]);
    }

    pub fn toggle_default(&self) {
        let ours = !defaults::is_ours();
        let text = match defaults::set(ours) {
            Ok(()) if ours => "Folders from other programs open here now".to_owned(),
            Ok(()) => "Folders from other programs open in File Explorer again".to_owned(),
            Err(error) => error.message(),
        };
        self.notice.replace(Some(text));
    }

    pub fn redo(&self) {
        let next = self.redo.borrow_mut().pop();
        if let Some(redo) = next {
            self.redoing.set(true);
            self.run_operation(Operation::Undo(redo));
        }
    }

    // The details pane.

    /// Asks once for each file that is shown.
    pub fn want_facts(&self, entry: &Entry) {
        if self.asked.borrow().as_ref() == Some(&entry.path) {
            return;
        }
        self.asked.replace(Some(entry.path.clone()));
        self.facts.take();
        self.total.take();
        if let Some(worker) = self.worker.get() {
            worker.facts(entry, 0);
            worker.measure((entry.is_dir && !entry.is_shell).then(|| entry.path.clone()));
        }
    }

    /// Another page of the document in the details.
    pub fn turn_page(&self, forward: bool) {
        let chosen = self.with_tab(|tab| tab.selection().next().cloned());
        let page = self.facts.borrow().as_ref().and_then(|facts| facts.page.clone());
        if let (Some(entry), Some(page), Some(worker)) = (chosen, page, self.worker.get()) {
            let to = if forward { page.number + 1 } else { page.number.saturating_sub(1) };
            if to != page.number && to < page.count {
                worker.facts(&entry, to);
            }
        }
    }

    /// Nothing is shown any more, so nothing needs to be added up.
    pub fn forget_facts(&self) {
        if self.asked.take().is_some()
            && let Some(worker) = self.worker.get()
        {
            worker.measure(None);
        }
    }

    pub fn facts_of(&self, path: &Path) -> Option<facts::Facts> {
        self.facts.borrow().clone().filter(|facts| facts.path == path)
    }

    pub fn total_of(&self, path: &Path) -> Option<facts::Total> {
        self.total.borrow().clone().filter(|total| total.path == path)
    }

    pub fn start_shell(&self, path: PathBuf) {
        let spawned = std::thread::Builder::new().name("start".into()).spawn(move || {
            // SAFETY: COM for this short-lived thread.
            let _ = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                )
            };
            let name = path.display().to_string();
            // A tool of Windows is an app of the Start menu; the rest only the shell can open.
            if let Err(error) = shellspace::start(&path).or_else(|_| shell::launch(&name)) {
                tracing::warn!(%error, name, "could not start it");
            }
            let _ = run_message_loop_while_windows_exist();
        });
        if let Err(error) = spawned {
            tracing::error!(%error, "could not start a thread");
        }
    }
}
