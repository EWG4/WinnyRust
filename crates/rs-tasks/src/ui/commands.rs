//! What can be done: buttons, menus and dialogs.

use std::collections::HashMap;

use anyhow::Context;
use rs_ui::{
    clipboard,
    geometry::{Color, Rect, rect},
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::{Align, Painter},
    shell, theme,
    view::content_rect,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::{
            Shell::{
                FileOpenDialog, IFileOpenDialog, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
                NIM_DELETE, NOTIFYICONDATAW, SIGDN_FILESYSPATH, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                DestroyWindow, HICON, HWND_NOTOPMOST, HWND_TOPMOST, ICON_SMALL, SW_HIDE,
                SW_MINIMIZE, SW_RESTORE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW,
                SetForegroundWindow, SetWindowPos, ShowWindow, WM_GETICON,
            },
        },
    },
    core::w,
};

use super::{
    Id, Tasks, WM_APP_TRAY,
    lists::{What, process_key},
    settings::Toggle,
};
use crate::{
    actions::{self, PRIORITIES},
    fields::{Field, Page},
    groups::{self, Section},
    services::{self, Change, State},
    system::Process,
    users,
};

const NEEDS_RIGHTS: &str =
    "Windows refused. Try \"Restart as administrator\" in the ... menu at the top";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Act {
    Run,
    End,
    EndTree,
    Efficiency,
    SwitchTo,
    /// Position in `PRIORITIES`.
    Priority(usize),
    Affinity,
    WaitChain,
    Virtualization,
    Dump,
    ToDetails,
    ToServices,
    OpenLocation,
    SearchOnline,
    Properties,
    Copy,
    CopyPath,
    Start,
    Stop,
    Restart,
    OpenServices,
    Enable,
    Disable,
    Disconnect,
    SignOff,
    ManageAccounts,
    ClearHistory,
    CopyDevice,
}

impl Act {
    pub fn title(self) -> &'static str {
        match self {
            Self::Run => "Run new task",
            Self::End => "End task",
            Self::EndTree => "End process tree",
            Self::Efficiency => "Efficiency mode",
            Self::SwitchTo => "Switch to",
            Self::Priority(index) => PRIORITIES[index].0,
            Self::Affinity => "Set affinity",
            Self::WaitChain => "Analyze wait chain",
            Self::Virtualization => "UAC virtualization",
            Self::Dump => "Create memory dump file",
            Self::ToDetails => "Go to details",
            Self::ToServices => "Go to services",
            Self::OpenLocation => "Open file location",
            Self::SearchOnline => "Search online",
            Self::Properties => "Properties",
            Self::Copy => "Copy",
            Self::CopyPath => "Copy path",
            Self::Start => "Start",
            Self::Stop => "Stop",
            Self::Restart => "Restart",
            Self::OpenServices => "Open Services",
            Self::Enable => "Enable",
            Self::Disable => "Disable",
            Self::Disconnect => "Disconnect",
            Self::SignOff => "Sign off",
            Self::ManageAccounts => "Manage user accounts",
            Self::ClearHistory => "Delete usage history",
            Self::CopyDevice => "Copy",
        }
    }

    pub fn glyph(self) -> char {
        match self {
            Self::Run => '\u{E710}',
            Self::End => '\u{E711}',
            Self::EndTree => '\u{E74D}',
            Self::Efficiency => '\u{EC48}',
            Self::SwitchTo => '\u{E8A7}',
            Self::Priority(_) => '\u{E9D9}',
            Self::Affinity => '\u{E950}',
            Self::WaitChain => '\u{E71B}',
            Self::Virtualization => '\u{E83D}',
            Self::Dump => '\u{E74E}',
            Self::ToDetails => '\u{E8FD}',
            Self::ToServices | Self::OpenServices => super::sign::SERVICE,
            Self::OpenLocation => '\u{E838}',
            Self::SearchOnline => '\u{E774}',
            Self::Properties => '\u{E90F}',
            Self::Copy | Self::CopyPath | Self::CopyDevice => '\u{E8C8}',
            Self::Start => '\u{E768}',
            Self::Stop => '\u{E71A}',
            Self::Restart => '\u{E72C}',
            Self::Enable => '\u{E73E}',
            Self::Disable => '\u{E711}',
            Self::Disconnect => '\u{E703}',
            Self::SignOff => '\u{F3B1}',
            Self::ManageAccounts => '\u{E77B}',
            Self::ClearHistory => '\u{E74D}',
        }
    }
}

pub enum Dialog {
    /// Run new task, perhaps as administrator.
    Run { elevated: bool },
    /// One bit for each processor.
    Affinity { pid: u32, name: String, mask: usize, all: usize },
}

/// Builds a menu out of actions.
#[derive(Default)]
struct Menu {
    items: Vec<Item>,
    acts: Vec<Act>,
}

impl Menu {
    fn item(&mut self, act: Act, enabled: bool) -> Item {
        self.acts.push(act);
        Item::new(self.acts.len() as u32, act.title()).glyph(act.glyph()).enabled(enabled)
    }

    fn add(&mut self, act: Act, enabled: bool) {
        let item = self.item(act, enabled);
        let item = match act {
            Act::End => item.hint("Del").danger(),
            Act::EndTree | Act::SignOff => item.danger(),
            _ => item,
        };
        self.items.push(item);
    }

    fn separate(&mut self) {
        self.items.push(Item::separator());
    }

    fn show(self) -> Option<Act> {
        let choice = menu::show(self.items, cursor(), false)?;
        self.acts.get(choice as usize - 1).copied()
    }
}

/// One more click, right where the pointer is.
fn confirmed(question: &str) -> bool {
    let items = vec![
        Item::new(1, question).glyph('\u{E7BA}').danger(),
        Item::new(2, "Cancel").glyph('\u{E711}'),
    ];
    menu::show(items, cursor(), true) == Some(1)
}

pub fn report(result: windows::core::Result<()>) {
    if let Err(error) = result {
        tracing::warn!(%error, "the action failed");
    }
}

impl Tasks {
    /// The processes of the chosen line, and whether they are part of Windows.
    fn targets(&self) -> (Vec<Process>, bool) {
        match self.chosen_what() {
            Some(What::Group(index) | What::Inside(index, _)) => {
                let groups = self.groups.borrow();
                groups.get(index).map_or_else(Default::default, |group| {
                    (group.members.clone(), group.section == Section::Windows)
                })
            }
            Some(what) => {
                let Some(process) = self.process_of(what) else { return Default::default() };
                let system = std::env::var("SystemRoot").unwrap_or_default().to_lowercase();
                let path = self.details_of(&process).and_then(|details| details.path);
                let own = path.is_none_or(|path| path.to_lowercase().starts_with(&system));
                // Tools of Windows that somebody opened are like any other program.
                let has_window = self.windows.borrow().contains_key(&process.pid);
                (vec![process], own && !has_window)
            }
            None => Default::default(),
        }
    }

    /// The file behind the chosen line.
    fn chosen_path(&self) -> Option<String> {
        match self.chosen_what()? {
            What::Startup(index) => self.startup.borrow().get(index)?.program.clone(),
            What::Program(index) => {
                let programs = self.programs.borrow();
                Some(self.history.borrow().programs.get(programs.get(index)?)?.path.clone())
            }
            _ => self.details_of(self.targets().0.first()?)?.path,
        }
    }

    fn chosen_service(&self) -> Option<(String, State, u32)> {
        let What::Service(index) = self.chosen_what()? else { return None };
        let services = self.services.borrow();
        let service = services.get(index)?;
        Some((service.name.clone(), service.state, service.pid))
    }

    /// The buttons above the page, and whether they can be used now.
    pub fn toolbar_acts(&self) -> Vec<(Act, bool)> {
        let (targets, _) = self.targets();
        let can_end = targets.iter().any(|process| !groups::is_critical(&process.name));
        match self.page.get() {
            Page::Processes | Page::Details => {
                vec![(Act::Run, true), (Act::End, can_end), (Act::Efficiency, can_end)]
            }
            Page::Performance => vec![(Act::Run, true), (Act::CopyDevice, true)],
            Page::History => vec![(Act::Run, true), (Act::ClearHistory, true)],
            Page::Startup => {
                let enabled = match self.chosen_what() {
                    Some(What::Startup(index)) => {
                        self.startup.borrow().get(index).map(|item| item.enabled)
                    }
                    _ => None,
                };
                vec![
                    (Act::Run, true),
                    (Act::Enable, enabled == Some(false)),
                    (Act::Disable, enabled == Some(true)),
                ]
            }
            Page::Users => {
                let is_user = matches!(self.chosen_what(), Some(What::User(_)));
                vec![
                    (Act::Run, true),
                    (Act::End, can_end),
                    (Act::Disconnect, is_user),
                    (Act::ManageAccounts, true),
                ]
            }
            Page::Services => {
                let state = self.chosen_service().map(|(_, state, _)| state);
                vec![
                    (Act::Run, true),
                    (Act::Start, state == Some(State::Stopped)),
                    (Act::Stop, state == Some(State::Running)),
                    (Act::Restart, state == Some(State::Running)),
                    (Act::OpenServices, true),
                ]
            }
            Page::Settings => Vec::new(),
        }
    }

    pub fn act(&self, act: Act) {
        match act {
            Act::Run => {
                self.dialog_text.set("");
                self.searching.set(false);
                self.dialog.replace(Some(Dialog::Run { elevated: false }));
            }
            Act::End => self.end(false),
            Act::EndTree => self.end(true),
            Act::Efficiency => self.switch_efficiency(),
            Act::SwitchTo => self.switch_to(),
            Act::Priority(index) => {
                let (targets, _) = self.targets();
                let (_, _, class) = PRIORITIES[index];
                // Realtime can stop the mouse and the keyboard.
                let safe = PRIORITIES[index].1 != 6
                    || confirmed("Realtime can freeze the computer. Set it anyway");
                let set = |process: &Process| actions::set_priority(process.pid, class).is_ok();
                if safe && !targets.iter().all(set) {
                    self.tell(NEEDS_RIGHTS);
                }
                self.measure();
            }
            Act::Affinity => {
                let Some(process) = self.targets().0.into_iter().next() else { return };
                match actions::affinity(process.pid) {
                    Ok((mask, all)) if all != 0 => {
                        let (pid, name) = (process.pid, process.name);
                        self.dialog.replace(Some(Dialog::Affinity { pid, name, mask, all }));
                    }
                    _ => self.tell(NEEDS_RIGHTS),
                }
            }
            Act::WaitChain => self.analyze(),
            Act::Virtualization => {
                let Some(process) = self.targets().0.into_iter().next() else { return };
                let on = actions::virtualization(process.pid).unwrap_or(false);
                if actions::set_virtualization(process.pid, !on).is_err() {
                    self.tell(NEEDS_RIGHTS);
                }
            }
            Act::Dump => self.dump(),
            Act::ToDetails => {
                let from_service = self.chosen_service().map(|(_, _, pid)| pid);
                let processes = self.processes.borrow().clone();
                let process = match from_service {
                    Some(pid) => processes.into_iter().find(|process| process.pid == pid),
                    None => self.targets().0.into_iter().next(),
                };
                if let Some(process) = process {
                    self.show_on(Page::Details, process_key(&process));
                }
            }
            Act::ToServices => {
                let pids: Vec<u32> =
                    self.targets().0.into_iter().map(|process| process.pid).collect();
                let name = {
                    let services = self.services.borrow();
                    let found = services.iter().find(|service| pids.contains(&service.pid));
                    found.map(|service| service.name.clone())
                };
                match name {
                    Some(name) => self.show_on(Page::Services, format!("service {name}")),
                    None => self.tell("There are no services in this process"),
                }
            }
            Act::OpenLocation => {
                if let Some(path) = self.chosen_path() {
                    report(shell::show_in_folder(&path));
                }
            }
            Act::SearchOnline => self.search_online(),
            Act::Properties => {
                if let Some(path) = self.chosen_path() {
                    report(shell::invoke(&path, "properties"));
                }
            }
            Act::Copy => {
                if let Some(what) = self.chosen_what() {
                    report(clipboard::set_text(&self.line_text(what)));
                }
            }
            Act::CopyPath => {
                if let Some(path) = self.chosen_path() {
                    report(clipboard::set_text(&path));
                }
            }
            Act::CopyDevice => self.copy_device(),
            Act::Start => self.change_service(Change::Start),
            Act::Stop => self.change_service(Change::Stop),
            Act::Restart => self.change_service(Change::Restart),
            Act::OpenServices => report(shell::launch("services.msc")),
            Act::Enable | Act::Disable => self.switch_startup(),
            Act::Disconnect | Act::SignOff => self.leave_session(act),
            Act::ManageAccounts => report(shell::launch("netplwiz.exe")),
            Act::ClearHistory => {
                if confirmed("Delete the usage history") {
                    self.history.borrow_mut().clear();
                    self.arrange();
                }
            }
        }
        self.repaint();
    }

    fn end(&self, with_children: bool) {
        let (targets, of_windows) = self.targets();
        let Some(first) = targets.first() else { return };
        if targets.iter().any(|process| groups::is_critical(&process.name)) {
            return self.tell("Windows cannot run without this process");
        }
        if of_windows && !confirmed(&format!("End {} anyway", first.name)) {
            return;
        }
        let mut pids: Vec<u32> = Vec::new();
        for process in &targets {
            if with_children {
                pids.extend(groups::tree(process.pid, &self.processes.borrow()));
            } else {
                pids.push(process.pid);
            }
        }
        let names: HashMap<u32, String> =
            self.processes.borrow().iter().map(|p| (p.pid, p.name.clone())).collect();
        let mut refused = 0;
        for pid in pids {
            let name = names.get(&pid).map_or("", String::as_str);
            if pid == std::process::id() || groups::is_critical(name) {
                continue;
            }
            if let Err(error) = actions::terminate(pid) {
                tracing::info!(%error, pid, name, "could not end the process");
                refused += 1;
            }
        }
        if refused > 0 {
            self.tell(NEEDS_RIGHTS);
        } else {
            self.chosen.replace(None);
        }
        self.measure();
    }

    fn switch_efficiency(&self) {
        let (targets, _) = self.targets();
        let Some(first) = targets.first() else { return };
        let on = !targets.iter().all(|process| process.efficient);
        let ask = on && self.saved.borrow().ask_efficiency;
        if ask && !confirmed(&format!("Slow down {} to save power", first.name)) {
            return;
        }
        let set = |process: &&Process| actions::set_efficient(process.pid, on).is_err();
        if targets.iter().filter(set).count() > 0 {
            self.tell(NEEDS_RIGHTS);
        }
        self.measure();
    }

    fn window_of(&self, targets: &[Process]) -> Option<HWND> {
        let windows = self.windows.borrow();
        let window = targets.iter().find_map(|process| windows.get(&process.pid)?.first())?;
        Some(HWND(window.handle as *mut _))
    }

    fn switch_to(&self) {
        let (targets, _) = self.targets();
        let Some(window) = self.window_of(&targets) else { return };
        actions::switch_to(window);
        if self.saved.borrow().minimize_on_use {
            // SAFETY: our own live window.
            let _ = unsafe { ShowWindow(self.hwnd.get(), SW_MINIMIZE) };
        }
    }

    fn analyze(&self) {
        let Some(process) = self.targets().0.into_iter().next() else { return };
        let names: HashMap<u32, String> =
            self.processes.borrow().iter().map(|p| (p.pid, p.name.clone())).collect();
        let Some(worker) = self.worker.get() else { return };
        self.tell(format!("Looking at what {} waits for...", process.name));
        worker.run(move || {
            let threads = actions::threads_of(process.pid);
            let name_of = |pid| names.get(&pid).cloned().unwrap_or_else(|| "a process".into());
            let lines = actions::wait_chain(&threads, name_of);
            match lines.first() {
                Some(line) if lines.len() == 1 => format!("{}: {line}", process.name),
                Some(line) => format!("{}: {line}, and {} more", process.name, lines.len() - 1),
                None => format!("{} does not wait for another program", process.name),
            }
        });
    }

    fn dump(&self) {
        let Some(process) = self.targets().0.into_iter().next() else { return };
        let Some(worker) = self.worker.get() else { return };
        self.tell(format!("Writing the memory of {}...", process.name));
        worker.run(move || match actions::dump(process.pid, &process.name) {
            Ok(path) => {
                report(shell::show_in_folder(&path.display().to_string()));
                format!("Saved as {}", path.display())
            }
            Err(error) => {
                tracing::info!(%error, "no memory dump");
                NEEDS_RIGHTS.into()
            }
        });
    }

    /// Opens the browser with the names of the program and its file, as Windows does.
    fn search_online(&self) {
        let Some(what) = self.chosen_what() else { return };
        let mut words = self.name_of(what);
        if let Some(process) = self.targets().0.first()
            && process.name != words
        {
            words = format!("{} {words}", process.name);
        }
        report(shell::launch(&format!("https://www.bing.com/search?q={}", encode(&words))));
    }

    fn change_service(&self, change: Change) {
        let Some((name, ..)) = self.chosen_service() else { return };
        let Some(worker) = self.worker.get() else { return };
        let doing = match change {
            Change::Start => "Starting",
            Change::Stop => "Stopping",
            Change::Restart => "Restarting",
        };
        self.tell(format!("{doing} {name}..."));
        worker.run(move || match services::change(&name, change) {
            Ok(()) if change == Change::Stop => format!("{name} has stopped"),
            Ok(()) => format!("{name} is running"),
            Err(error) => {
                tracing::info!(%error, name, "could not change the service");
                let denied = error.code() == windows::Win32::Foundation::E_ACCESSDENIED;
                if denied { NEEDS_RIGHTS.into() } else { error.message().trim().to_owned() }
            }
        });
    }

    fn leave_session(&self, act: Act) {
        let Some(What::User(index)) = self.chosen_what() else { return };
        let user = self.users.borrow().get(index).map(|signed| signed.user.clone());
        let Some(user) = user else { return };
        let sign_off = act == Act::SignOff;
        let question = if sign_off {
            format!("Sign off {}. Unsaved work is lost", user.name)
        } else {
            format!("Disconnect {}", user.name)
        };
        if !confirmed(&question) {
            return;
        }
        let result =
            if sign_off { users::sign_off(user.session) } else { users::disconnect(user.session) };
        if let Err(error) = result {
            tracing::info!(%error, "could not end the session");
            self.tell(NEEDS_RIGHTS);
        }
    }

    pub fn switch_startup(&self) {
        let Some(What::Startup(index)) = self.chosen_what() else { return };
        let item = self.startup.borrow().get(index).cloned();
        let Some(item) = item else { return };
        let enabled = !item.enabled;
        match item.set_enabled(enabled) {
            Ok(()) => {
                if let Some(item) = self.startup.borrow_mut().get_mut(index) {
                    item.enabled = enabled;
                }
                self.arrange();
            }
            Err(error) => {
                tracing::info!(%error, item.name, "could not change the startup program");
                self.tell(NEEDS_RIGHTS);
            }
        }
    }

    // Menus.

    pub fn line_menu(&self) {
        let Some(what) = self.chosen_what() else { return };
        let mut menu = Menu::default();
        let has_file = self.chosen_path().is_some();
        match what {
            What::Section(..) => return,
            What::Service(_) => {
                let state = self.chosen_service().map(|(_, state, _)| state);
                menu.add(Act::Start, state == Some(State::Stopped));
                menu.add(Act::Stop, state == Some(State::Running));
                menu.add(Act::Restart, state == Some(State::Running));
                menu.separate();
                menu.add(Act::OpenServices, true);
                menu.add(Act::SearchOnline, true);
                menu.add(Act::ToDetails, state == Some(State::Running));
                menu.add(Act::Copy, true);
            }
            What::User(_) => {
                menu.add(Act::Disconnect, true);
                menu.add(Act::SignOff, true);
                menu.separate();
                menu.add(Act::ManageAccounts, true);
                menu.add(Act::Copy, true);
            }
            What::Startup(index) => {
                let enabled = self.startup.borrow().get(index).is_some_and(|item| item.enabled);
                menu.add(if enabled { Act::Disable } else { Act::Enable }, true);
                menu.separate();
                menu.add(Act::OpenLocation, has_file);
                menu.add(Act::SearchOnline, true);
                menu.add(Act::Properties, has_file);
                menu.add(Act::Copy, true);
            }
            What::Program(_) => {
                menu.add(Act::OpenLocation, has_file);
                menu.add(Act::SearchOnline, true);
                menu.add(Act::Properties, has_file);
                menu.add(Act::Copy, true);
            }
            _ => self.fill_process_menu(&mut menu, has_file),
        }
        if let Some(act) = menu.show() {
            self.act(act);
        }
    }

    fn fill_process_menu(&self, menu: &mut Menu, has_file: bool) {
        let (targets, _) = self.targets();
        let Some(first) = targets.first() else { return };
        let one = targets.len() == 1;
        let free = !groups::is_critical(&first.name);
        let efficient = targets.iter().all(|process| process.efficient);
        if self.window_of(&targets).is_some() {
            menu.add(Act::SwitchTo, true);
            menu.separate();
        }
        menu.add(Act::End, free);
        menu.add(Act::EndTree, free);
        let item = menu.item(Act::Efficiency, free).checked(efficient);
        menu.items.push(item);
        menu.separate();
        let mut priorities = Vec::new();
        for (index, (_, number, _)) in PRIORITIES.iter().enumerate() {
            let current = targets.iter().all(|process| process.priority == *number);
            let item = menu.item(Act::Priority(index), free);
            priorities.push(item.checked(current));
        }
        menu.items.push(Item::submenu("Set priority", priorities).glyph('\u{E9D9}'));
        menu.add(Act::Affinity, free && one);
        menu.separate();
        menu.add(Act::WaitChain, one);
        if let Some(on) = actions::virtualization(first.pid) {
            let item = menu.item(Act::Virtualization, one).checked(on);
            menu.items.push(item);
        }
        menu.add(Act::Dump, one && free);
        menu.separate();
        if self.page.get() != Page::Details {
            menu.add(Act::ToDetails, true);
        }
        let hosts = self
            .services
            .borrow()
            .iter()
            .any(|service| targets.iter().any(|process| process.pid == service.pid));
        menu.add(Act::ToServices, hosts);
        menu.add(Act::OpenLocation, has_file);
        menu.add(Act::SearchOnline, true);
        menu.add(Act::Properties, has_file);
        menu.separate();
        menu.add(Act::Copy, true);
        menu.add(Act::CopyPath, has_file);
    }

    /// Which columns the list has.
    pub fn column_menu(&self) {
        const RESET: u32 = 1000;
        let table = self.table();
        let all = self.page.get().all_columns();
        let shown = |field: &Field| table.columns.iter().any(|(known, _)| known == field);
        let mut items: Vec<Item> = all
            .iter()
            .zip(1..)
            .skip(1)
            .map(|(field, id)| Item::new(id, field.title()).checked(shown(field)))
            .collect();
        // Too many for one menu on a small screen.
        let more = items.split_off(items.len().min(17));
        items.push(Item::separator());
        if !more.is_empty() {
            items.push(Item::submenu("More columns", more).glyph('\u{E712}'));
        }
        items.push(Item::new(RESET, "Reset columns").glyph('\u{E72C}'));
        match menu::show(items, cursor(), false) {
            Some(RESET) => self.reset_columns(),
            Some(id) => {
                let field = all[id as usize - 1];
                self.show_column(field, !shown(&field));
            }
            None => {}
        }
    }

    pub fn more_menu(&self) {
        const RUN: u32 = 1;
        const REFRESH: u32 = 2;
        const COLUMNS: u32 = 3;
        const EXPAND: u32 = 4;
        const COLLAPSE: u32 = 5;
        const ELEVATED: u32 = 6;
        const WINDOWS: u32 = 7;
        const TOGGLE: u32 = 20;
        let page = self.page.get();
        let mut items = vec![
            Item::new(RUN, "Run new task").glyph('\u{E710}').hint("Ctrl+N"),
            Item::new(REFRESH, "Refresh now").glyph('\u{E72C}').hint("F5"),
        ];
        if page.is_list() {
            items.push(Item::new(COLUMNS, "Select columns").glyph('\u{E8FD}'));
        }
        if matches!(page, Page::Processes | Page::Users) {
            items.push(Item::new(EXPAND, "Expand all").glyph('\u{E8C4}'));
            items.push(Item::new(COLLAPSE, "Collapse all").glyph('\u{E8C5}'));
        }
        items.push(Item::separator());
        let toggles = [Toggle::OnTop, Toggle::ByType];
        for (toggle, id) in toggles.into_iter().zip(TOGGLE..) {
            items.push(Item::new(id, toggle.title()).checked(self.saved.borrow().is_on(toggle)));
        }
        items.push(Item::separator());
        items.push(Item::new(ELEVATED, "Restart as administrator").glyph('\u{E7EF}'));
        items.push(Item::new(WINDOWS, "Windows Task Manager").glyph('\u{E8A7}'));
        let content = content_rect(self.hwnd.get());
        let at = cursor();
        let at = POINT { x: at.x.min(content.right - 40), y: at.y };
        match menu::show(items, at, false) {
            Some(RUN) => self.act(Act::Run),
            Some(REFRESH) => self.measure(),
            Some(COLUMNS) => self.column_menu(),
            Some(EXPAND) => {
                let lines = self.lines.borrow();
                let keys = lines.iter().filter(|line| line.open.is_some());
                self.expanded.borrow_mut().extend(keys.map(|line| line.key.clone()));
                drop(lines);
                self.arrange();
            }
            Some(COLLAPSE) => {
                self.expanded.borrow_mut().clear();
                self.arrange();
            }
            Some(ELEVATED) => self.restart_elevated(),
            Some(WINDOWS) => report(shell::launch("taskmgr.exe")),
            Some(id) if id >= TOGGLE => self.flip(toggles[(id - TOGGLE) as usize]),
            _ => {}
        }
        self.repaint();
    }

    fn restart_elevated(&self) {
        let program = std::env::current_exe().map(|path| path.display().to_string());
        // The new one reads what this one has counted.
        self.save();
        if program.is_ok_and(|program| shell::launch_elevated(&program).is_ok()) {
            // At once, or the new one would find this window and leave it at that.
            // SAFETY: our own window, on its own thread.
            let _ = unsafe { DestroyWindow(self.hwnd.get()) };
        }
    }

    // The window among others.

    pub fn apply_on_top(&self) {
        let on_top = self.saved.borrow().on_top;
        let after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        // SAFETY: our own live window.
        let _ = unsafe { SetWindowPos(self.hwnd.get(), Some(after), 0, 0, 0, 0, flags) };
    }

    pub fn resized(&self, minimized: bool) {
        let hwnd = self.hwnd.get();
        if hwnd.is_invalid() {
            return;
        }
        if minimized {
            if self.saved.borrow().hide {
                self.show_tray_icon(true);
                // SAFETY: our own live window.
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            return;
        }
        let area = self.area();
        if !rs_ui::frame::is_maximized(hwnd) && area.w > 300.0 && area.h > 200.0 {
            let mut saved = self.saved.borrow_mut();
            (saved.width, saved.height) = (area.w, area.h);
        }
    }

    pub fn show_again(&self) {
        let hwnd = self.hwnd.get();
        self.show_tray_icon(false);
        // SAFETY: our own live window.
        unsafe {
            if windows::Win32::UI::WindowsAndMessaging::IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        self.measure();
    }

    /// The only way back while the window is hidden.
    pub fn show_tray_icon(&self, shown: bool) {
        let hwnd = self.hwnd.get();
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            ..Default::default()
        };
        for (target, unit) in data.szTip.iter_mut().zip("Task Manager".encode_utf16()) {
            *target = unit;
        }
        // SAFETY: our own window, whose icon lives as long as the process. `data` is complete.
        unsafe {
            let icon =
                SendMessageW(hwnd, WM_GETICON, Some(WPARAM(ICON_SMALL as usize)), None::<LPARAM>);
            data.hIcon = HICON(icon.0 as *mut _);
            let _ = Shell_NotifyIconW(if shown { NIM_ADD } else { NIM_DELETE }, &data);
        }
    }

    // Dialogs.

    pub fn dialog_switch(&self, index: usize) {
        match &mut *self.dialog.borrow_mut() {
            Some(Dialog::Run { elevated }) => *elevated = !*elevated,
            Some(Dialog::Affinity { mask, all, .. }) if index == 0 => {
                *mask = if mask == all { 1 << all.trailing_zeros() } else { *all };
            }
            Some(Dialog::Affinity { mask, .. }) => *mask ^= 1 << (index - 1),
            None => {}
        }
    }

    pub fn dialog_ok(&self) {
        let dialog = self.dialog.take();
        match dialog {
            Some(Dialog::Run { elevated }) => {
                let line = self.dialog_text.text();
                if line.trim().is_empty() {
                    self.dialog.replace(dialog);
                    return;
                }
                let result =
                    if elevated { shell::run_line_elevated(&line) } else { shell::run_line(&line) };
                if let Err(error) = result {
                    self.tell(format!("{}: {}", line.trim(), error.message().trim()));
                    self.dialog.replace(dialog);
                }
            }
            Some(Dialog::Affinity { mask: 0, .. }) => {
                self.tell("At least one processor is needed");
                self.dialog.replace(dialog);
            }
            Some(Dialog::Affinity { pid, mask, .. })
                if actions::set_affinity(pid, mask).is_err() =>
            {
                self.tell(NEEDS_RIGHTS);
            }
            _ => {}
        }
        self.repaint();
    }

    pub fn dialog_browse(&self) {
        match pick_file(self.hwnd.get()) {
            Ok(path) => self.dialog_text.set(&format!("\"{path}\"")),
            // Also when nothing was picked.
            Err(error) => tracing::debug!(%error, "no file"),
        }
    }

    pub fn draw_dialog(&self, p: &mut Painter<'_, Id>) {
        let dialog = self.dialog.borrow();
        let shown = p.spring("dialog", f32::from(dialog.is_some()), Feel::SMOOTH).clamp(0.0, 1.0);
        let Some(dialog) = &*dialog else { return };
        let area = p.area();
        p.zone(area, Id::Scrim);
        p.fill(area, 26.0, Color::rgb(0).alpha(0.45 * shown));
        let rows = match dialog {
            Dialog::Run { .. } => 0,
            Dialog::Affinity { all, .. } => (all.count_ones() as usize).div_ceil(6),
        };
        let height = if rows == 0 { 222.0 } else { 178.0 + rows as f32 * 40.0 };
        let (x, y) = area.center();
        let rise = 18.0 * (1.0 - shown);
        let card = rect(x - 240.0, y - height / 2.0 + rise, 480.0, height);
        p.faded(shown, |p| {
            p.zone(card, Id::Dialog);
            p.fill(card, 26.0, theme::sheet().alpha(0.94));
            p.raised(card, 26.0, 0.8);
            let inner = card.inset(24.0, 18.0);
            match dialog {
                Dialog::Run { elevated } => self.draw_run(p, inner, *elevated),
                Dialog::Affinity { name, mask, all, .. } => {
                    draw_affinity(p, inner, name, *mask, *all);
                }
            }
            let ok = rect(inner.right() - 214.0, inner.bottom() - 36.0, 102.0, 36.0);
            let color = p.plain(ok, Id::DialogOk, theme::accent());
            p.label(ok, "OK", theme::STRONG, color, Align::Center);
            let cancel = ok.offset(112.0, 0.0);
            let color = p.plain(cancel, Id::DialogCancel, theme::text());
            p.label(cancel, "Cancel", theme::BODY, color, Align::Center);
        });
    }

    fn draw_run(&self, p: &mut Painter<'_, Id>, area: Rect, elevated: bool) {
        let line = Rect { h: 28.0, ..area };
        p.label(line, "Run new task", theme::SUBTITLE, theme::text(), Align::Left);
        let hint = "A program, folder, document or web address";
        p.label(line.offset(0.0, 26.0), hint, theme::CAPTION, theme::muted(), Align::Left);
        let field = rect(area.x, area.y + 60.0, area.w - 100.0, 36.0);
        p.zone(field, Id::DialogField);
        p.well(field, 14.0, 0.24);
        p.stroke(field, 14.0, theme::accent());
        self.dialog_text.draw(p, field.inset(12.0, 0.0), theme::BODY, "notepad", true);
        let browse = rect(area.right() - 92.0, field.y, 92.0, 36.0);
        let color = p.plain(browse, Id::DialogBrowse, theme::text());
        p.label(browse, "Browse...", theme::BODY, color, Align::Center);
        let row = rect(area.x, area.y + 106.0, area.w, 32.0);
        p.switch(Rect { w: 46.0, ..row }, elevated, Id::DialogSwitch(0));
        let text = "Create this task with administrative privileges";
        p.label(row.skip_left(58.0), text, theme::BODY, theme::text(), Align::Left);
    }
}

fn draw_affinity(p: &mut Painter<'_, Id>, area: Rect, name: &str, mask: usize, all: usize) {
    let line = Rect { h: 28.0, ..area };
    p.label(line, "Processor affinity", theme::SUBTITLE, theme::text(), Align::Left);
    let text = format!("Which processors may run \"{name}\"?");
    p.label(line.offset(0.0, 26.0), &text, theme::CAPTION, theme::muted(), Align::Left);
    let row = rect(area.x, area.y + 58.0, area.w, 32.0);
    p.switch(Rect { w: 46.0, ..row }, mask == all, Id::DialogSwitch(0));
    p.label(row.skip_left(58.0), "All processors", theme::BODY, theme::text(), Align::Left);
    let width = area.w / 6.0;
    let bits = (0..usize::BITS as usize).filter(|bit| all & 1 << bit != 0);
    for (index, bit) in bits.enumerate() {
        let place = rect(
            area.x + (index % 6) as f32 * width,
            area.y + 98.0 + (index / 6) as f32 * 40.0,
            width - 6.0,
            34.0,
        );
        let on = mask & 1 << bit != 0;
        let color = p.plain(place, Id::DialogSwitch(bit + 1), theme::text());
        let (sign, ink) =
            if on { ('\u{E73A}', theme::accent()) } else { ('\u{E739}', theme::muted()) };
        p.glyph(Rect { w: 16.0, ..place }, sign, 14.0, ink);
        let text = format!("CPU {bit}");
        p.label(place.skip_left(22.0), &text, theme::CAPTION, color, Align::Left);
    }
}

fn pick_file(owner: HWND) -> anyhow::Result<String> {
    // SAFETY: COM is initialized on this thread. The text is copied, then freed as documented.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            .context("no file dialog")?;
        dialog.SetTitle(w!("Run new task"))?;
        dialog.Show(Some(owner))?;
        let text = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Ok(path)
    }
}

/// For a web address.
fn encode(text: &str) -> String {
    let mut result = String::new();
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                result.push(byte as char);
            }
            b' ' => result.push('+'),
            _ => result.push_str(&format!("%{byte:02X}")),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_in_web_addresses() {
        assert_eq!(encode("a.exe C&A é"), "a.exe+C%26A+%C3%A9");
    }
}
