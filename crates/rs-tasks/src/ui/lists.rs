//! Every page that is a list: which lines there are, what their cells say, and the table itself.

use std::cmp::Reverse;

use rs_ui::{
    geometry::{Color, Rect, rect},
    motion::Feel,
    painter::{Align, Painter},
    theme,
};
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_LEFT, VK_RIGHT};

use super::{Id, TOOLBAR, Tasks, letters, sign};
use crate::{
    actions::PRIORITIES,
    fields::{
        Field, Page, disk_text, kilobytes, network_text, percent_text, share, size_text, thousands,
        time_text,
    },
    groups::{self, Section},
    services::State,
    startup::Impact,
    system::Process,
    users::User,
    worker::Details,
};

const ROW: f32 = 40.0;
/// Lists with hundreds of entries.
const DENSE: f32 = 32.0;
const HEADING: f32 = 38.0;
const NARROWEST: f32 = 56.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    pub by: Field,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Table {
    /// With their widths in points. The name comes first and never moves.
    pub columns: Vec<(Field, f32)>,
    pub order: Order,
}

impl Table {
    pub fn new(page: Page) -> Self {
        let by = match page {
            Page::Processes | Page::Users => Field::Cpu,
            Page::History => Field::CpuTime,
            _ => Field::Name,
        };
        let columns = page.first_columns().iter().map(|field| (*field, field.width())).collect();
        Self { columns, order: Order { by, descending: by != Field::Name } }
    }
}

/// Somebody who is signed in, and what their programs use.
#[derive(Debug, Clone, Default)]
pub struct Signed {
    pub user: User,
    pub total: Process,
    /// Positions in the list of processes.
    pub processes: Vec<usize>,
}

impl Signed {
    pub fn new(user: User) -> Self {
        Self { user, ..Self::default() }
    }
}

/// Where a line gets its content. Numbers are positions in the lists of `Tasks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Section(Section, usize),
    Group(usize),
    Member(usize, usize),
    /// A service inside a group.
    Inside(usize, usize),
    Process(usize),
    Service(usize),
    User(usize),
    UserProcess(usize, usize),
    Startup(usize),
    Program(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub what: What,
    /// Stays the same while everything else changes.
    pub key: String,
    /// Whether it is open, if there is something inside.
    pub open: Option<bool>,
}

impl Line {
    fn is_child(&self) -> bool {
        matches!(self.what, What::Member(..) | What::Inside(..) | What::UserProcess(..))
    }
}

/// How cells of one column are compared.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    Number(i64),
    Text(String),
}

#[derive(Debug, Clone)]
struct Cell {
    text: String,
    rank: Rank,
    /// Nothing worth reading.
    quiet: bool,
    glyph: Option<(char, Color)>,
}

impl Cell {
    fn text(text: impl Into<String>) -> Self {
        let text = text.into();
        let rank = Rank::Text(text.to_lowercase());
        Self { text, rank, quiet: false, glyph: None }
    }

    /// Ranked by the number instead of its text.
    fn number(text: impl Into<String>, number: impl TryInto<i64>) -> Self {
        let rank = Rank::Number(number.try_into().unwrap_or(i64::MAX));
        Self { text: text.into(), rank, quiet: false, glyph: None }
    }

    fn nothing() -> Self {
        Self { quiet: true, ..Self::text("") }
    }

    fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }

    fn glyph(mut self, glyph: char, color: Color) -> Self {
        self.glyph = Some((glyph, color));
        self
    }
}

/// An estimate of the power a process uses, from what it keeps busy. Windows has no public number.
pub fn power(process: &Process) -> f32 {
    process.cpu + 0.6 * process.gpu + 0.08 * (process.disk as f32 / 1e6)
}

fn power_name(power: f32) -> (&'static str, i64) {
    match power {
        ..1.0 => ("Very low", 0),
        ..5.0 => ("Low", 1),
        ..15.0 => ("Moderate", 2),
        ..35.0 => ("High", 3),
        _ => ("Very high", 4),
    }
}

pub fn process_key(process: &Process) -> String {
    format!("process {} {}", process.pid, process.created)
}

impl Tasks {
    // Columns.

    pub fn table(&self) -> Table {
        let page = self.page.get();
        self.saved.borrow().table(page)
    }

    fn change_table(&self, change: impl FnOnce(&mut Table)) {
        let mut table = self.table();
        change(&mut table);
        self.saved.borrow_mut().set_table(self.page.get(), table);
        self.scroll_sideways(self.sideways.get());
    }

    pub fn width_of(&self, field: Field) -> f32 {
        let table = self.table();
        table.columns.iter().find(|(known, _)| *known == field).map_or(0.0, |(_, width)| *width)
    }

    pub fn set_width(&self, field: Field, width: f32) {
        self.change_table(|table| {
            if let Some(column) = table.columns.iter_mut().find(|(known, _)| *known == field) {
                column.1 = width.clamp(NARROWEST, 900.0);
            }
        });
    }

    pub fn columns_width(&self) -> f32 {
        self.table().columns.iter().map(|(_, width)| width).sum::<f32>() + 28.0
    }

    pub fn show_column(&self, field: Field, shown: bool) {
        self.change_table(|table| {
            table.columns.retain(|(known, _)| *known != field);
            if shown {
                table.columns.push((field, field.width()));
            }
        });
        self.arrange();
    }

    pub fn reset_columns(&self) {
        let new = Table::new(self.page.get());
        self.change_table(|table| *table = new);
        self.arrange();
    }

    pub fn sort_by(&self, field: Field) {
        self.change_table(|table| {
            let order = table.order;
            // Texts start with A, numbers with the largest.
            let descending = if order.by == field { !order.descending } else { field.is_number() };
            table.order = Order { by: field, descending };
        });
        self.arrange();
    }

    /// The processes with those that use the network the most at the top.
    pub fn sort_by_network(&self) {
        self.go(Page::Processes);
        self.change_table(|table| table.order = Order { by: Field::Network, descending: true });
        self.arrange();
        self.repaint();
    }

    /// Moves a column to where the pointer holds it.
    pub fn drag_column(&self, field: Field, at: (f32, f32)) {
        let table = self.table();
        let places = self.column_places(self.list_area(self.area()), self.sideways.get());
        let under = places.iter().position(|(_, x, width)| at.0 >= *x && at.0 < x + width);
        let from = table.columns.iter().position(|(known, _)| *known == field);
        let (Some(to @ 1..), Some(from @ 1..)) = (under, from) else { return };
        // Only once the column has room there, or two of different width would swap forever.
        let (_, x, _) = places[to];
        let width = table.columns[from].1;
        let fits = if to > from { at.0 >= x + places[to].2 - width } else { at.0 < x + width };
        if to != from && fits {
            self.change_table(|table| {
                let column = table.columns.remove(from);
                table.columns.insert(to, column);
            });
            self.moved_column.set(true);
        }
    }

    /// Left edges and widths. The name keeps its place; the others slide below it.
    fn column_places(&self, list: Rect, sideways: f32) -> Vec<(Field, f32, f32)> {
        let table = self.table();
        // Room to spare goes to the names, or they would be cut off for nothing.
        let sum: f32 = table.columns.iter().map(|(_, width)| width).sum();
        let spare = (list.w - 28.0 - sum).max(0.0);
        let mut x = list.x + 8.0;
        let mut places = Vec::with_capacity(table.columns.len());
        for (index, (field, width)) in table.columns.into_iter().enumerate() {
            let width = if index == 0 { width + spare } else { width };
            places.push((field, if index == 0 { x } else { x - sideways }, width));
            x += width;
        }
        places
    }

    // Lines.

    fn header_height(&self) -> f32 {
        if self.page.get().has_totals() { 60.0 } else { 40.0 }
    }

    pub fn list_area(&self, area: Rect) -> Rect {
        let sheet = Self::sheet(area);
        let top = TOOLBAR + self.header_height();
        rect(sheet.x, sheet.y + top, sheet.w, sheet.h - top - 8.0)
    }

    fn line_height(&self, line: &Line) -> f32 {
        let dense = matches!(self.page.get(), Page::Details | Page::Services | Page::History);
        match line.what {
            What::Section(..) => HEADING,
            _ if dense || line.is_child() => DENSE,
            _ => ROW,
        }
    }

    pub fn lines_height(&self) -> f32 {
        self.lines.borrow().iter().map(|line| self.line_height(line)).sum::<f32>() + 16.0
    }

    /// Sorts positions by the current column.
    fn sorted(&self, count: usize, what: impl Fn(usize) -> What) -> Vec<usize> {
        let order = self.table().order;
        let mut places: Vec<usize> = (0..count).collect();
        let name = |index: usize| self.cell(what(index), Field::Name).rank;
        let rank = |index: usize| self.cell(what(index), order.by).rank;
        if order.descending {
            places.sort_by_cached_key(|&index| (Reverse(rank(index)), name(index)));
        } else {
            places.sort_by_cached_key(|&index| (rank(index), name(index)));
        }
        places
    }

    /// Whether the search finds any of these texts.
    fn finds(search: &str, texts: &[&str]) -> bool {
        search.is_empty() || texts.iter().any(|text| text.to_lowercase().contains(search))
    }

    /// Collects and sorts the lines of the current page again.
    pub fn arrange(&self) {
        let page = self.page.get();
        let search = self.search.text().trim().to_lowercase();
        let lines = match page {
            Page::Processes => self.group_lines(&search),
            Page::Details => self.process_lines(&search),
            Page::Services => self.service_lines(&search),
            Page::Users => self.user_lines(&search),
            Page::Startup => self.startup_lines(&search),
            Page::History => self.program_lines(&search),
            Page::Performance | Page::Settings => Vec::new(),
        };
        // What has ended cannot stay chosen.
        let gone = |key: &String| !lines.iter().any(|line| line.key == *key);
        if page.is_list() && self.chosen.borrow().as_ref().is_some_and(gone) {
            self.chosen.replace(None);
        }
        self.lines.replace(lines);
        self.scroll_to(self.scroll.get());
    }

    fn group_lines(&self, search: &str) -> Vec<Line> {
        let groups = groups::build(
            &self.processes.borrow(),
            &self.known.borrow(),
            &self.windows.borrow(),
            &self.services.borrow(),
            search,
        );
        let count = groups.len();
        self.groups.replace(groups);
        let sorted = self.sorted(count, What::Group);
        let groups = self.groups.borrow();
        let expanded = self.expanded.borrow();
        let mut lines = Vec::new();
        let add = |lines: &mut Vec<Line>, index: usize| {
            let group = &groups[index];
            let key = format!("group {}", group.key);
            let many = group.members.len() > 1 || !group.services.is_empty();
            let open = many.then(|| expanded.contains(&key));
            lines.push(Line { what: What::Group(index), key, open });
            if open != Some(true) {
                return;
            }
            // A host with its services has nothing to tell about itself.
            if group.members.len() > 1 {
                lines.extend(group.members.iter().enumerate().map(|(member, process)| Line {
                    what: What::Member(index, member),
                    key: process_key(process),
                    open: None,
                }));
            }
            lines.extend(group.services.iter().enumerate().map(|(service, title)| Line {
                what: What::Inside(index, service),
                key: format!("inside {} {title}", group.key),
                open: None,
            }));
        };
        if !self.saved.borrow().by_type {
            sorted.into_iter().for_each(|index| add(&mut lines, index));
            return lines;
        }
        for section in [Section::Apps, Section::Background, Section::Windows] {
            let own: Vec<usize> =
                sorted.iter().copied().filter(|&index| groups[index].section == section).collect();
            if own.is_empty() {
                continue;
            }
            let what = What::Section(section, own.len());
            lines.push(Line { what, key: section.title().into(), open: None });
            own.into_iter().for_each(|index| add(&mut lines, index));
        }
        lines
    }

    fn process_lines(&self, search: &str) -> Vec<Line> {
        let count = self.processes.borrow().len();
        let sorted = self.sorted(count, What::Process);
        let (processes, known) = (self.processes.borrow(), self.known.borrow());
        sorted
            .into_iter()
            .filter(|&index| {
                let process = &processes[index];
                let details = known.get(&(process.pid, process.created));
                let text = |read: fn(&Details) -> &Option<String>| {
                    details.and_then(|details| read(details).as_deref()).unwrap_or_default()
                };
                process.pid.to_string() == search
                    || Self::finds(
                        search,
                        &[
                            &process.name,
                            text(|details| &details.title),
                            text(|details| &details.publisher),
                            text(|details| &details.user),
                        ],
                    )
            })
            .map(|index| Line {
                what: What::Process(index),
                key: process_key(&processes[index]),
                open: None,
            })
            .collect()
    }

    fn service_lines(&self, search: &str) -> Vec<Line> {
        let sorted = self.sorted(self.services.borrow().len(), What::Service);
        let services = self.services.borrow();
        sorted
            .into_iter()
            .filter(|&index| {
                let service = &services[index];
                (service.pid != 0 && service.pid.to_string() == search)
                    || Self::finds(search, &[&service.name, &service.title, &service.group])
            })
            .map(|index| Line {
                what: What::Service(index),
                key: format!("service {}", services[index].name),
                open: None,
            })
            .collect()
    }

    fn user_lines(&self, search: &str) -> Vec<Line> {
        for signed in self.users.borrow_mut().iter_mut() {
            let processes = self.processes.borrow();
            let own = processes.iter().enumerate();
            let own = own.filter(|(_, process)| process.session == signed.user.session);
            signed.processes = own.map(|(index, _)| index).collect();
            signed.total = Process::default();
            for &index in &signed.processes {
                groups::add(&mut signed.total, &processes[index]);
            }
        }
        let count = self.users.borrow().len();
        let mut lines = Vec::new();
        for index in self.sorted(count, What::User) {
            let (key, inside) = {
                let signed = &self.users.borrow()[index];
                (format!("user {}", signed.user.session), signed.processes.len())
            };
            // Whoever searches wants to see the programs.
            let open = self.expanded.borrow().contains(&key) || !search.is_empty();
            lines.push(Line { what: What::User(index), key, open: Some(open) });
            if !open {
                continue;
            }
            for member in self.sorted(inside, |member| What::UserProcess(index, member)) {
                let what = What::UserProcess(index, member);
                let name = self.cell(what, Field::Name).text;
                if let Some(process) = self.process_of(what)
                    && (process.pid.to_string() == search
                        || Self::finds(search, &[&process.name, &name]))
                {
                    lines.push(Line { what, key: process_key(&process), open: None });
                }
            }
        }
        lines
    }

    fn startup_lines(&self, search: &str) -> Vec<Line> {
        let sorted = self.sorted(self.startup.borrow().len(), What::Startup);
        let startup = self.startup.borrow();
        sorted
            .into_iter()
            .filter(|&index| {
                let item = &startup[index];
                let publisher = item.publisher.as_deref().unwrap_or_default();
                Self::finds(search, &[item.title(), publisher, &item.command])
            })
            .map(|index| Line {
                what: What::Startup(index),
                key: format!("startup {} {}", startup[index].name, startup[index].command),
                open: None,
            })
            .collect()
    }

    fn program_lines(&self, search: &str) -> Vec<Line> {
        let paths: Vec<String> = {
            let history = self.history.borrow();
            let found = history
                .programs
                .iter()
                .filter(|(path, entry)| Self::finds(search, &[&entry.name, path]));
            found.map(|(path, _)| path.clone()).collect()
        };
        self.programs.replace(paths);
        let sorted = self.sorted(self.programs.borrow().len(), What::Program);
        let programs = self.programs.borrow();
        sorted
            .into_iter()
            .map(|index| Line {
                what: What::Program(index),
                key: format!("program {}", programs[index]),
                open: None,
            })
            .collect()
    }

    // Cells.

    /// The process a line is about, if it is about one.
    pub fn process_of(&self, what: What) -> Option<Process> {
        match what {
            What::Member(group, member) => {
                self.groups.borrow().get(group)?.members.get(member).cloned()
            }
            What::Process(index) => self.processes.borrow().get(index).cloned(),
            What::UserProcess(user, member) => {
                let index = *self.users.borrow().get(user)?.processes.get(member)?;
                self.processes.borrow().get(index).cloned()
            }
            _ => None,
        }
    }

    pub fn details_of(&self, process: &Process) -> Option<Details> {
        self.known.borrow().get(&(process.pid, process.created)).cloned()
    }

    fn cell(&self, what: What, field: Field) -> Cell {
        match what {
            What::Section(section, count) => Cell::text(format!("{} ({count})", section.title())),
            What::Group(index) => {
                let groups = self.groups.borrow();
                let Some(group) = groups.get(index) else { return Cell::nothing() };
                let only = match &group.members[..] {
                    [only] => Some(only),
                    _ => None,
                };
                match field {
                    Field::Name if only.is_none() => {
                        let text = format!("{} ({})", group.name, group.members.len());
                        Cell { text, ..Cell::text(group.name.clone()) }
                    }
                    Field::Name => Cell::text(group.name.clone()),
                    Field::Type => Cell::text(match group.section {
                        Section::Apps => "App",
                        Section::Background => "Background process",
                        Section::Windows => "Windows process",
                    }),
                    Field::Trend => {
                        let trends = self.trends.borrow();
                        let known = group
                            .members
                            .iter()
                            .filter_map(|process| trends.get(&(process.pid, process.created)));
                        let (text, rank) = power_name(known.sum());
                        Cell::number(text, rank).quiet(rank == 0)
                    }
                    Field::Status => self.status_cell(&group.members, &group.total),
                    // These belong to one process, not to all together.
                    Field::Pid | Field::CommandLine if only.is_none() => Cell::nothing(),
                    _ => {
                        let first = &group.members[0];
                        let details = self.known.borrow();
                        let details = details.get(&(first.pid, first.created));
                        let mut process = group.total.clone();
                        process.name.clone_from(&first.name);
                        self.process_cell(&process, details, field)
                    }
                }
            }
            What::Inside(group, service) => {
                let groups = self.groups.borrow();
                let name = groups.get(group).and_then(|group| group.services.get(service));
                match (field, name) {
                    (Field::Name, Some(name)) => {
                        Cell::text(name.clone()).glyph(sign::SERVICE, theme::accent())
                    }
                    _ => Cell::nothing(),
                }
            }
            What::Member(..) | What::Process(_) | What::UserProcess(..) => {
                let Some(process) = self.process_of(what) else { return Cell::nothing() };
                let details = self.known.borrow();
                let details = details.get(&(process.pid, process.created));
                match (field, what) {
                    (Field::Name, What::Process(_)) => Cell::text(process.name.clone()),
                    (Field::Name, _) => {
                        let windows = self.windows.borrow();
                        let window = windows.get(&process.pid).and_then(|all| all.first());
                        let title = details.and_then(|details| details.title.clone());
                        let own = || title.unwrap_or_else(|| process.name.clone());
                        Cell::text(window.map_or_else(own, |window| window.title.clone()))
                    }
                    (Field::Status, _) => {
                        self.status_cell(std::slice::from_ref(&process), &process)
                    }
                    _ => self.process_cell(&process, details, field),
                }
            }
            What::Service(index) => {
                let services = self.services.borrow();
                let Some(service) = services.get(index) else { return Cell::nothing() };
                match field {
                    Field::Name => {
                        let running = service.state == State::Running;
                        let color = if running { theme::accent() } else { theme::faint() };
                        Cell::text(service.name.clone()).glyph(sign::SERVICE, color)
                    }
                    Field::Pid if service.pid == 0 => Cell::number("", 0),
                    Field::Pid => Cell::number(service.pid.to_string(), service.pid),
                    Field::Description => Cell::text(service.title.clone()),
                    Field::Status => {
                        Cell::text(service.state.name()).quiet(service.state == State::Stopped)
                    }
                    Field::Group => Cell::text(service.group.clone()),
                    _ => Cell::nothing(),
                }
            }
            What::User(index) => {
                let users = self.users.borrow();
                let Some(signed) = users.get(index) else { return Cell::nothing() };
                match field {
                    Field::Name => {
                        let count = signed.processes.len();
                        let text = format!("{} ({count})", signed.user.name);
                        Cell { text, ..Cell::text(signed.user.name.clone()) }
                    }
                    Field::Status if signed.user.active => Cell::text("Active"),
                    Field::Status => Cell::text("Disconnected").quiet(true),
                    Field::Session => {
                        Cell::number(signed.user.session.to_string(), signed.user.session)
                    }
                    Field::Station => Cell::text(signed.user.station.clone()),
                    _ => self.process_cell(&signed.total, None, field),
                }
            }
            What::Startup(index) => {
                let startup = self.startup.borrow();
                let Some(item) = startup.get(index) else { return Cell::nothing() };
                match field {
                    Field::Name => Cell::text(item.title()),
                    Field::Publisher => Cell::text(item.publisher.clone().unwrap_or_default()),
                    Field::Status if item.enabled => Cell::text("Enabled"),
                    Field::Status => Cell::text("Disabled").quiet(true),
                    Field::Impact => match item.impact {
                        Some(impact) => {
                            Cell::number(impact.name(), impact as i64).quiet(impact == Impact::None)
                        }
                        None => Cell::number("Not measured", -1).quiet(true),
                    },
                    Field::StartupType => {
                        Cell::text(if item.shared { "All users" } else { "This user" })
                    }
                    Field::CommandLine => Cell::text(item.command.clone()),
                    _ => Cell::nothing(),
                }
            }
            What::Program(index) => {
                let programs = self.programs.borrow();
                let history = self.history.borrow();
                let Some(entry) = programs.get(index).and_then(|path| history.programs.get(path))
                else {
                    return Cell::nothing();
                };
                let usage = &entry.usage;
                let size = |bytes: u64| Cell::number(size_text(bytes), bytes).quiet(bytes < 1024);
                match field {
                    Field::Name => Cell::text(entry.name.clone()),
                    Field::CpuTime => Cell::number(time_text(usage.cpu_time), usage.cpu_time)
                        .quiet(usage.cpu_time < 10_000_000),
                    Field::Network => size(usage.received + usage.sent),
                    Field::Received => size(usage.received),
                    Field::Sent => size(usage.sent),
                    Field::ReadBytes => size(usage.read),
                    Field::WrittenBytes => size(usage.written),
                    _ => Cell::nothing(),
                }
            }
        }
    }

    fn status_cell(&self, members: &[Process], total: &Process) -> Cell {
        let windows = self.windows.borrow();
        let hung = members.iter().any(|process| {
            windows.get(&process.pid).is_some_and(|all| all.iter().any(|window| window.hung))
        });
        let details = self.page.get() == Page::Details;
        if hung {
            Cell::text("Not responding")
        } else if total.suspended {
            Cell::text("Suspended")
        } else if total.efficient {
            Cell::text("Efficiency mode")
        } else if details {
            Cell::text("Running")
        } else {
            Cell::nothing()
        }
    }

    fn process_cell(&self, process: &Process, details: Option<&Details>, field: Field) -> Cell {
        let counts = &process.counts;
        let plain = |number: u64| Cell::number(thousands(number), number);
        let memory = |bytes: u64| Cell::number(kilobytes(bytes), bytes);
        let known = |text: Option<&String>| text.map_or_else(Cell::nothing, Cell::text);
        // Rounded as on the screen, so that noise does not shuffle idle programs.
        let load = |percent: f32| {
            Cell::number(percent_text(percent), (percent * 10.0).round() as i64)
                .quiet(percent < 0.05)
        };
        match field {
            Field::Name | Field::ProcessName => Cell::text(process.name.clone()),
            Field::Pid => Cell::number(process.pid.to_string(), process.pid),
            Field::Parent => Cell::number(process.parent.to_string(), process.parent),
            Field::Cpu => load(process.cpu),
            Field::Gpu => load(process.gpu),
            Field::Memory if self.page.get() == Page::Details => memory(process.memory),
            Field::Memory => Cell::number(size_text(process.memory), process.memory >> 20),
            Field::Disk => Cell::number(disk_text(process.disk), process.disk / 50_000)
                .quiet(process.disk < 52_430),
            Field::Network => Cell::number(network_text(process.network), process.network / 6_250)
                .quiet(process.network < 6_250),
            Field::Engine => Cell::text(process.engine.clone()),
            Field::GpuMemory => memory(process.gpu_memory).quiet(process.gpu_memory == 0),
            Field::Power => {
                let (text, rank) = power_name(power(process));
                Cell::number(text, rank).quiet(rank == 0)
            }
            Field::Trend => {
                let trend = self.trends.borrow().get(&(process.pid, process.created)).copied();
                let (text, rank) = power_name(trend.unwrap_or(0.0));
                Cell::number(text, rank).quiet(rank == 0)
            }
            Field::Publisher => known(details.and_then(|details| details.publisher.as_ref())),
            Field::CommandLine => known(details.and_then(|details| details.command.as_ref())),
            Field::User => known(details.and_then(|details| details.user.as_ref())),
            Field::Path => known(details.and_then(|details| details.path.as_ref())),
            Field::Description => {
                let title = details.and_then(|details| details.title.clone());
                Cell::text(title.unwrap_or_else(|| process.name.clone()))
            }
            Field::Architecture => Cell::text(details.map_or("", |details| details.architecture)),
            Field::Elevated => match details.and_then(|details| details.elevated) {
                Some(true) => Cell::text("Yes"),
                Some(false) => Cell::text("No"),
                None => Cell::nothing(),
            },
            Field::CpuTime => Cell::number(time_text(counts.cpu_time), counts.cpu_time),
            Field::Threads => plain(process.threads.into()),
            Field::Handles => plain(process.handles.into()),
            Field::Session => plain(process.session.into()),
            Field::Priority => {
                let found = PRIORITIES.iter().find(|(_, number, _)| *number == process.priority);
                Cell::number(found.map_or("", |(name, ..)| name), process.priority)
            }
            Field::WorkingSet => memory(counts.working_set),
            Field::PeakWorkingSet => memory(counts.peak_working_set),
            Field::Commit => memory(counts.commit),
            Field::PagedPool => memory(counts.paged_pool),
            Field::NonpagedPool => memory(counts.nonpaged_pool),
            Field::Faults => plain(counts.faults.into()),
            Field::Reads => plain(counts.reads),
            Field::Writes => plain(counts.writes),
            Field::ReadBytes => memory(counts.read),
            Field::WrittenBytes => memory(counts.written),
            Field::Gdi => plain(counts.gdi.into()),
            Field::UserObjects => plain(counts.user.into()),
            Field::Started => {
                let age = running_for(process.created);
                Cell::number(time_text(age), age)
            }
            _ => Cell::nothing(),
        }
    }

    /// The whole line as text, for the clipboard.
    pub fn line_text(&self, what: What) -> String {
        let table = self.table();
        let cells = table.columns.iter().map(|(field, _)| self.cell(what, *field).text);
        cells.collect::<Vec<_>>().join("\t")
    }

    pub fn name_of(&self, what: What) -> String {
        match what {
            What::Group(index) => {
                self.groups.borrow().get(index).map_or_else(String::new, |group| group.name.clone())
            }
            _ => self.cell(what, Field::Name).text,
        }
    }

    // Choosing.

    pub fn chosen_line(&self) -> Option<usize> {
        let chosen = self.chosen.borrow();
        let key = chosen.as_ref()?;
        self.lines.borrow().iter().position(|line| line.key == *key)
    }

    pub fn chosen_what(&self) -> Option<What> {
        let index = self.chosen_line()?;
        self.lines.borrow().get(index).map(|line| line.what)
    }

    pub fn choose_line(&self, index: usize) {
        let key = self.lines.borrow().get(index).map(|line| line.key.clone());
        self.chosen.replace(key);
        self.repaint();
    }

    /// Shows the line with this key on another page.
    pub fn show_on(&self, page: Page, key: String) {
        self.go(page);
        self.chosen.replace(Some(key));
        self.arrange();
        self.reveal();
    }

    fn reveal(&self) {
        let Some(index) = self.chosen_line() else { return };
        let (top, bottom) = {
            let lines = self.lines.borrow();
            let height = |line: &Line| self.line_height(line);
            let top: f32 = lines.iter().take(index).map(height).sum();
            (top, top + height(&lines[index]) + 12.0)
        };
        let list = self.list_area(self.area());
        self.scroll_to(self.scroll.get().min(top).max(bottom - list.h));
    }

    pub fn step(&self, down: bool) {
        let mut index = self.chosen_line();
        let count = self.lines.borrow().len();
        for _ in 0..count {
            let next = match index {
                None => 0,
                Some(at) if down => (at + 1).min(count - 1),
                Some(at) => at.saturating_sub(1),
            };
            index = Some(next);
            if !matches!(self.lines.borrow()[next].what, What::Section(..)) {
                break;
            }
        }
        if let Some(index) = index {
            self.choose_line(index);
            self.reveal();
        }
    }

    pub fn toggle(&self, index: usize) {
        let key = match self.lines.borrow().get(index) {
            Some(Line { key, open: Some(_), .. }) => key.clone(),
            _ => return,
        };
        let mut expanded = self.expanded.borrow_mut();
        if !expanded.remove(&key) {
            expanded.insert(key);
        }
        drop(expanded);
        self.arrange();
    }

    /// The arrows open and close; other keys switch.
    pub fn open(&self, index: usize, key: VIRTUAL_KEY) {
        let open = self.lines.borrow().get(index).and_then(|line| line.open);
        let wanted = match key {
            VK_RIGHT => Some(true),
            VK_LEFT => Some(false),
            _ => open.map(|open| !open),
        };
        if open.is_some() && open != wanted {
            self.toggle(index);
        }
    }

    // Drawing.

    pub fn draw_list(&self, p: &mut Painter<'_, Id>) {
        let list = self.list_area(p.area());
        let scroll = p.spring("scroll", self.scroll.get(), Feel::SNAPPY);
        let sideways = p.spring("sideways", self.sideways.get(), Feel::SNAPPY);
        let places = self.column_places(list, sideways);
        self.draw_header(p, list, &places);
        let lines = self.lines.borrow();
        let chosen = self.chosen.borrow();
        p.zone(list, Id::Blank);
        p.clipped(list, |p| {
            let mut y = list.y + 4.0;
            for (index, line) in lines.iter().enumerate() {
                let height = self.line_height(line);
                let top = y - scroll;
                y += height;
                if top > list.bottom() || top + height < list.y {
                    continue;
                }
                let row = rect(list.x + 8.0, top, list.w - 24.0, height);
                if let What::Section(..) = line.what {
                    let text = self.cell(line.what, Field::Name).text;
                    let place = row.skip_left(12.0).offset(0.0, 4.0);
                    p.label(place, &text, letters::CAPTION_STRONG, theme::muted(), Align::Left);
                    continue;
                }
                let selected = chosen.as_ref() == Some(&line.key);
                let new = if line.is_child() {
                    p.spring_from(("child", &line.key), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                p.faded(new, |p| self.draw_line(p, index, line, row, list, &places, selected));
            }
        });
        p.scroll_bar(list, scroll, self.lines_height(), Id::ScrollBar);
        self.draw_sideways_bar(p, list, sideways);
        if lines.is_empty() {
            let place = Rect { h: 160.0, ..list };
            let text = if !self.search.is_empty() {
                "Nothing found"
            } else if self.serial.get() == 0 {
                "Looking..."
            } else {
                "Nothing here"
            };
            p.label(place, text, letters::BODY, theme::faint(), Align::Center);
        }
    }

    fn draw_sideways_bar(&self, p: &mut Painter<'_, Id>, list: Rect, sideways: f32) {
        let content = self.columns_width();
        if content <= list.w + 0.5 {
            return;
        }
        let track = rect(list.x, list.bottom() - 4.0, list.w, 12.0);
        let touch = p.zone(track, Id::Sideways);
        let wide = touch.hovered || p.is_held(&Id::Sideways);
        let height = p.spring("sideways bar", if wide { 7.0 } else { 3.0 }, Feel::SNAPPY);
        let width = list.w * list.w / content;
        let share = (sideways / (content - list.w)).clamp(0.0, 1.0);
        let x = list.x + 6.0 + (list.w - 12.0 - width) * share;
        let thumb = rect(x, track.bottom() - 3.0 - height, width, height);
        p.fill(thumb, height / 2.0, if wide { theme::muted() } else { theme::disabled() });
    }

    fn draw_header(&self, p: &mut Painter<'_, Id>, list: Rect, places: &[(Field, f32, f32)]) {
        let height = self.header_height();
        let head = rect(list.x, list.y - height, list.w, height);
        p.zone(head, Id::Header);
        let order = self.table().order;
        let totals = self.totals.borrow();
        let has_totals = self.page.get().has_totals();
        let total = |field: Field| match field {
            Field::Cpu => Some(percent(totals.cpu)),
            Field::Memory => Some(percent(share(totals.memory.used(), totals.memory.total))),
            Field::Disk => Some(percent(totals.disk())),
            Field::Network => Some(percent(totals.network())),
            Field::Gpu => Some(totals.gpu().map_or("-".into(), percent)),
            _ => None,
        };
        let draw = |p: &mut Painter<'_, Id>, field: Field, x: f32, width: f32| {
            let cell = rect(x, head.y + 2.0, width - 4.0, height - 6.0);
            let color = p.plain(cell, Id::Column(field), theme::muted());
            p.zone(rect(cell.right() - 4.0, cell.y, 9.0, cell.h), Id::Edge(field));
            let align = if field.is_number() { Align::Right } else { Align::Left };
            let text = cell.inset(10.0, 0.0);
            let lower = match total(field).filter(|_| has_totals) {
                Some(total) => {
                    let upper = Rect { h: 26.0, ..text }.offset(0.0, 3.0);
                    p.label(upper, &total, letters::STRONG, theme::text(), align);
                    Rect { h: 20.0, ..text }.offset(0.0, 29.0)
                }
                None if has_totals => Rect { h: 20.0, ..text }.offset(0.0, 29.0),
                None => text,
            };
            p.label(lower, field.title(), letters::CAPTION, color, align);
            if order.by == field {
                let glyph = if order.descending { '\u{E70D}' } else { '\u{E70E}' };
                let place = rect(cell.center().0 - 6.0, cell.y - 1.0, 12.0, 9.0);
                p.glyph(place, glyph, 7.0, theme::muted());
            }
        };
        let [(first, x, width), rest @ ..] = places else { return };
        draw(p, *first, *x, *width);
        let inside = Rect { x: x + width, w: list.right() - x - width - 6.0, ..head };
        p.clipped(inside, |p| {
            for (field, x, width) in rest {
                draw(p, *field, *x, *width);
            }
        });
        p.divider(list.x + 10.0, list.y - 2.0, list.w - 20.0);
    }

    #[allow(clippy::too_many_arguments, reason = "all of it differs from line to line")]
    fn draw_line(
        &self,
        p: &mut Painter<'_, Id>,
        index: usize,
        line: &Line,
        row: Rect,
        list: Rect,
        places: &[(Field, f32, f32)],
        selected: bool,
    ) {
        let round = if row.h > DENSE { 14.0 } else { 11.0 };
        p.button(row.inset(0.0, 1.0), round, Id::Row(index));
        let mark = p.spring(("chosen", &line.key), f32::from(selected), Feel::SNAPPY);
        let accent = theme::accent().alpha(0.34);
        p.tinted_glass(row.inset(0.0, 1.0), round, accent, mark.clamp(0.0, 1.0));
        let [(_, x, width), rest @ ..] = places else { return };
        let name = rect(*x, row.y, width - 6.0, row.h);
        p.clipped(name.intersect(&list), |p| self.draw_name(p, index, line, name));
        let inside = Rect { x: x + width, w: list.right() - x - width - 14.0, ..list };
        p.clipped(inside, |p| {
            for (field, x, width) in rest {
                if x + width < inside.x || *x > inside.right() {
                    continue;
                }
                let place = rect(*x, row.y, width - 4.0, row.h);
                self.draw_cell(p, line, *field, place);
            }
        });
    }

    fn draw_name(&self, p: &mut Painter<'_, Id>, index: usize, line: &Line, place: Rect) {
        let cell = self.cell(line.what, Field::Name);
        let child = line.is_child();
        if let Some(open) = line.open {
            let arrow = rect(place.x + 4.0, place.y, 26.0, place.h);
            p.zone(arrow, Id::Expand(index));
            let glyph = if open { '\u{E70D}' } else { '\u{E76C}' };
            p.glyph(arrow, glyph, 9.0, theme::muted());
        }
        let can_open = matches!(self.page.get(), Page::Processes | Page::Users);
        let indent = match (can_open, child) {
            (true, true) => 58.0,
            (true, false) => 32.0,
            _ => 10.0,
        };
        let size = if place.h > DENSE { 22.0 } else { 18.0 };
        let icon = rect(place.x + indent, place.y, 22.0, place.h).middle(size, size);
        let (path, fallback) = self.icon_of(line.what);
        let strength = match line.what {
            What::Startup(index)
                if !self.startup.borrow().get(index).is_some_and(|i| i.enabled) =>
            {
                0.45
            }
            _ => 1.0,
        };
        match path.and_then(|path| self.icon(&path)) {
            Some(image) => p.icon(icon, &image, strength),
            None => {
                let (glyph, color) = cell.glyph.unwrap_or((fallback, theme::faint()));
                sign::draw(p, icon, glyph, 14.0, color);
            }
        }
        let text = place.skip_left(indent + 32.0);
        let kind = if child { letters::CAPTION } else { letters::BODY };
        let color = if child || strength < 1.0 { theme::muted() } else { theme::text() };
        p.label(text, &cell.text, kind, color, Align::Left);
    }

    /// The file whose icon stands for the line, and a symbol in case there is none.
    fn icon_of(&self, what: What) -> (Option<String>, char) {
        const PROGRAM: char = '\u{E950}';
        match what {
            What::Group(index) => {
                (self.groups.borrow().get(index).and_then(|group| group.path.clone()), PROGRAM)
            }
            What::Member(..) | What::Process(_) | What::UserProcess(..) => {
                let details = self.process_of(what).and_then(|process| self.details_of(&process));
                (details.and_then(|details| details.path), PROGRAM)
            }
            What::Startup(index) => {
                let startup = self.startup.borrow();
                let item = startup.get(index);
                let icon = item.and_then(|item| item.icon.clone().or(item.program.clone()));
                (icon, '\u{ECAA}')
            }
            What::Program(index) => {
                let programs = self.programs.borrow();
                let history = self.history.borrow();
                let entry = programs.get(index).and_then(|path| history.programs.get(path));
                (entry.map(|entry| entry.path.clone()), PROGRAM)
            }
            What::User(_) => (None, '\u{E77B}'),
            What::Service(_) | What::Inside(..) => (None, sign::SERVICE),
            What::Section(..) => (None, PROGRAM),
        }
    }

    fn draw_cell(&self, p: &mut Painter<'_, Id>, line: &Line, field: Field, place: Rect) {
        let cell = self.cell(line.what, field);
        let mut text = place.inset(10.0, 0.0);
        if let Some((glyph, color)) = cell.glyph {
            p.glyph(rect(text.x, text.y, 16.0, text.h), glyph, 11.0, color);
            text = text.skip_left(22.0);
        }
        let small = line.is_child() || place.h <= DENSE;
        let kind = if small { letters::CAPTION } else { letters::BODY };
        let color = match (cell.quiet, field.is_number() || small) {
            (true, _) => theme::disabled(),
            (false, true) => theme::text(),
            (false, false) => theme::muted(),
        };
        let align = if field.is_number() { Align::Right } else { Align::Left };
        p.label(text, &cell.text, kind, color, align);
    }
}

fn percent(value: f32) -> String {
    format!("{value:.0}%")
}

/// Since a moment that Windows counts in units of 100 nanoseconds.
fn running_for(created: i64) -> i64 {
    // SAFETY: no pointers are passed.
    let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    let now = i64::from(now.dwHighDateTime) << 32 | i64::from(now.dwLowDateTime);
    if created == 0 { 0 } else { (now - created).max(0) }
}
