//! Tasks in lists, with days, reminders and steps.

use std::cell::{Cell, RefCell};

use rs_ipc::alarms::{Alarms, Due};
use rs_ui::{
    editor::Editor,
    field::{Field, Reaction, ctrl_down},
    geometry::{Rect, rect},
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::Align,
    theme,
    view::{Button, Input},
};
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_DELETE, VK_ESCAPE, VK_F, VK_N, VK_RETURN,
};

use crate::{
    app::{self, App, Id, P, Scroll, Ui, button, empty, side_row},
    dates::{self, Date},
};

const SMART: [(&str, char); 5] = [
    ("My Day", '\u{E706}'),
    ("Important", '\u{E734}'),
    ("Planned", '\u{E787}'),
    ("Completed", '\u{E73E}'),
    ("Tasks", '\u{E80F}'),
];
const MY_DAY: usize = 0;
const IMPORTANT: usize = 1;
const PLANNED: usize = 2;
const COMPLETED: usize = 3;
/// The first list that tasks belong to.
const TASKS: usize = 4;

const REPEATS: [&str; 5] = ["Never", "Every day", "Every weekday", "Every week", "Every month"];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    pub id: u64,
    pub title: String,
    pub done: bool,
    pub star: bool,
    /// 0 is "Tasks", the others count from 1.
    pub list: usize,
    /// The day it was put on "My Day", and the day it is due.
    pub my_day: Option<i64>,
    pub due: Option<i64>,
    /// Seconds of the local clock.
    pub remind: Option<u64>,
    pub repeat: usize,
    pub note: String,
    pub steps: Vec<(bool, String)>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    page: usize,
    lists: Vec<String>,
    tasks: Vec<Task>,
}

impl Task {
    fn is_today(&self, today: Date) -> bool {
        self.my_day == Some(today.0) || self.due == Some(today.0)
    }

    /// Whether it belongs on the page.
    fn is_on(&self, page: usize, today: Date) -> bool {
        match page {
            MY_DAY => self.is_today(today),
            IMPORTANT => self.star && !self.done,
            PLANNED => self.due.is_some() && !self.done,
            COMPLETED => self.done,
            _ => self.list == page - TASKS,
        }
    }

    /// The next day of a task that repeats.
    fn next_due(&self, today: Date) -> Option<i64> {
        let mut day = self.due.map_or(today, Date);
        loop {
            day = match self.repeat {
                1 => Date(day.0 + 1),
                2 => Date(day.0 + 1),
                3 => Date(day.0 + 7),
                4 => day.plus_months(1),
                _ => return None,
            };
            // Friday and Saturday are the weekend in Iraq, elsewhere it is another one.
            let weekend = self.repeat == 2 && matches!(day.weekday(), 5 | 6);
            if day > today && !weekend {
                return Some(day.0);
            }
        }
    }
}

/// Tasks for today that are not done, for the widgets.
pub fn today() -> Vec<Task> {
    let today = dates::now().0;
    let saved: Saved = app::load("todo");
    saved.tasks.into_iter().filter(|task| !task.done && task.is_today(today)).collect()
}

/// Marks a task as done from outside.
pub fn finish(title: &str) {
    let mut saved: Saved = app::load("todo");
    if let Some(task) = saved.tasks.iter_mut().find(|task| !task.done && task.title == title) {
        task.done = true;
    }
    app::save("todo", &saved);
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    New,
    Search,
    Title,
    Step,
    Note,
    List,
}

pub struct ToDo {
    data: RefCell<Saved>,
    chosen: Cell<Option<u64>>,
    focus: Cell<Focus>,
    new: Field,
    search: Field,
    title: Field,
    step: Field,
    note: Editor,
    /// The name of a list while it is written, and which one it is.
    list_name: Field,
    naming: Cell<Option<usize>>,
    scroll: Scroll,
    side: Scroll,
    detail: Scroll,
    note_area: Cell<Rect>,
}

impl ToDo {
    pub fn new() -> Self {
        Self {
            data: RefCell::new(app::load("todo")),
            chosen: Cell::default(),
            focus: Cell::new(Focus::New),
            new: Field::default(),
            search: Field::default(),
            title: Field::default(),
            step: Field::default(),
            note: Editor::new(theme::BODY),
            list_name: Field::default(),
            naming: Cell::default(),
            scroll: Scroll::default(),
            side: Scroll::default(),
            detail: Scroll::default(),
            note_area: Cell::default(),
        }
    }

    fn page(&self) -> usize {
        let data = self.data.borrow();
        data.page.min(TASKS + data.lists.len())
    }

    fn change(&self, id: u64, body: impl FnOnce(&mut Task)) {
        if let Some(task) = self.data.borrow_mut().tasks.iter_mut().find(|task| task.id == id) {
            body(task);
        }
        self.save();
    }

    fn save(&self) {
        app::save("todo", &*self.data.borrow());
    }

    /// Tells the bar when to remind.
    fn remind(&self, id: u64) {
        let task = self.data.borrow().tasks.iter().find(|task| task.id == id).cloned();
        if cfg!(test) {
            return;
        }
        let result = Alarms::change(|alarms| {
            alarms.due.retain(|due| !(due.kind == "task" && due.id == id));
            if let Some(task) = task.filter(|task| !task.done)
                && let Some(at) = task.remind.filter(|at| *at > rs_ipc::alarms::now())
            {
                alarms.due.push(Due { id, title: task.title, at, kind: "task".into(), sound: 1 });
            }
        });
        if let Err(error) = result {
            tracing::error!(%error, "could not set the reminder");
        }
    }

    /// What is on the page: open tasks first.
    fn shown(&self) -> Vec<Task> {
        let wanted = self.search.text().trim().to_lowercase();
        let (page, today) = (self.page(), dates::now().0);
        let data = self.data.borrow();
        let mut tasks: Vec<Task> = data
            .tasks
            .iter()
            .filter(|task| {
                if wanted.is_empty() {
                    task.is_on(page, today)
                } else {
                    task.title.to_lowercase().contains(&wanted)
                        || task.note.to_lowercase().contains(&wanted)
                }
            })
            .cloned()
            .collect();
        if page == PLANNED {
            tasks.sort_by_key(|task| (task.done, task.due));
        } else {
            tasks.sort_by_key(|task| (task.done, !task.star));
        }
        tasks
    }

    fn add(&self) {
        let title = self.new.text().trim().to_owned();
        if title.is_empty() {
            return;
        }
        let (page, today) = (self.page(), dates::now().0.0);
        let task = Task {
            id: new_id(),
            title,
            star: page == IMPORTANT,
            list: page.saturating_sub(TASKS),
            my_day: (page == MY_DAY).then_some(today),
            due: (page == PLANNED).then_some(today),
            ..Default::default()
        };
        self.data.borrow_mut().tasks.insert(0, task);
        self.new.set("");
        self.save();
    }

    fn toggle(&self, id: u64) {
        let today = dates::now().0;
        let mut again = None;
        self.change(id, |task| {
            task.done = !task.done;
            if task.done
                && let Some(due) = task.next_due(today)
            {
                let mut next = task.clone();
                next.id = new_id();
                next.done = false;
                next.remind = task
                    .remind
                    .map(|at| at + (due - task.due.unwrap_or(today.0)).max(0) as u64 * 86_400);
                next.due = Some(due);
                next.my_day = None;
                next.steps.iter_mut().for_each(|step| step.0 = false);
                task.repeat = 0;
                again = Some(next);
            }
        });
        if let Some(next) = again {
            let new = next.id;
            self.data.borrow_mut().tasks.insert(0, next);
            self.save();
            self.remind(new);
        }
        self.remind(id);
    }

    fn choose(&self, id: Option<u64>) {
        self.keep_texts();
        self.chosen.set(id);
        self.detail.to(0.0);
        let task = self.data.borrow().tasks.iter().find(|task| Some(task.id) == id).cloned();
        if let Some(task) = task {
            self.title.set(&task.title);
            self.note.set(&task.note);
            self.step.set("");
        } else {
            self.focus.set(Focus::New);
        }
    }

    fn keep_texts(&self) {
        let Some(id) = self.chosen.get() else { return };
        let (title, note) = (self.title.text().trim().to_owned(), self.note.text());
        self.change(id, |task| {
            if !title.is_empty() {
                task.title = title;
            }
            task.note = note;
        });
    }

    fn delete(&self, id: u64) {
        self.chosen.set(None);
        self.data.borrow_mut().tasks.retain(|task| task.id != id);
        self.save();
        self.remind(id);
        self.focus.set(Focus::New);
    }

    fn draw_side(&self, p: &mut P<'_>, area: Rect) {
        let data = self.data.borrow();
        let today = dates::now().0;
        let place = rect(area.x, area.y, area.w, 34.0);
        let searching = self.focus.get() == Focus::Search;
        app::field(p, place, &self.search, "Search", searching, Id::Act("search"));
        let list = rect(area.x, area.y + 44.0, area.w, area.h - 90.0);
        let count = TASKS + 1 + data.lists.len();
        let page = self.page();
        let content = count as f32 * 40.0 + 12.0;
        self.side.draw(p, list, content, "side", |p, top| {
            for index in 0..count {
                let gap = if index > TASKS { 12.0 } else { 0.0 };
                let row = rect(list.x, top + index as f32 * 40.0 + gap, list.w - 2.0, 37.0);
                let (name, glyph) = match SMART.get(index) {
                    Some((name, glyph)) => (*name, *glyph),
                    None => (data.lists[index - TASKS - 1].as_str(), '\u{EA37}'),
                };
                if self.naming.get() == Some(index) {
                    app::field(
                        p,
                        row,
                        &self.list_name,
                        "Name of the list",
                        true,
                        Id::Act("list name"),
                    );
                    continue;
                }
                let chosen = index == page && self.search.is_empty();
                side_row(p, row, glyph, name, chosen, Id::Item("page", index));
                let open =
                    data.tasks.iter().filter(|task| !task.done && task.is_on(index, today)).count();
                if open > 0 {
                    let line = row.skip_right(12.0);
                    p.label(line, &open.to_string(), theme::CAPTION, theme::muted(), Align::Right);
                }
            }
            if self.naming.get() == Some(count) {
                let row = rect(list.x, top + count as f32 * 40.0 + 12.0, list.w - 2.0, 37.0);
                app::field(p, row, &self.list_name, "Name of the list", true, Id::Act("list name"));
            }
        });
        let add = rect(area.x, area.bottom() - 38.0, area.w, 36.0);
        side_row(p, add, '\u{E710}', "New list", false, Id::Act("new list"));
    }

    fn draw_tasks(&self, p: &mut P<'_>, area: Rect) {
        let data = self.data.borrow();
        let page = self.page();
        let today = dates::now().0;
        let title = match (self.search.is_empty(), SMART.get(page)) {
            (false, _) => "Search",
            (_, Some((name, _))) => name,
            _ => data.lists[page - TASKS - 1].as_str(),
        };
        let head = rect(area.x + 4.0, area.y, area.w - 60.0, 34.0);
        p.label(head, title, theme::TITLE, theme::text(), Align::Left);
        if page == MY_DAY {
            let line = head.offset(0.0, 30.0);
            p.label(line, &today.text("dddd, d MMMM"), theme::CAPTION, theme::muted(), Align::Left);
        }
        if page > TASKS {
            let more = rect(area.right() - 40.0, area.y, 36.0, 34.0);
            p.button(more, 12.0, Id::Act("list menu"));
            p.glyph(more, '\u{E712}', 15.0, theme::text());
        }
        drop(data);
        let top = area.y + 70.0;
        let list = rect(area.x, top, area.w, area.bottom() - top - 52.0);
        let tasks = self.shown();
        if tasks.is_empty() {
            let text = match page {
                MY_DAY => "What do you want to get done today?",
                COMPLETED => "Finished tasks gather here.",
                _ => "Write the first one below.",
            };
            empty(p, list, '\u{E73A}', "Nothing here", text);
        }
        let row = 58.0;
        self.scroll.draw(p, list, tasks.len() as f32 * row, "tasks", |p, top| {
            for (index, task) in tasks.iter().enumerate() {
                let to = top + index as f32 * row;
                let y = p.spring(("task", task.id), to - top, Feel::SMOOTH) + top;
                let card = rect(list.x, y, list.w - 12.0, row - 7.0);
                if card.bottom() < list.y || card.y > list.bottom() {
                    continue;
                }
                let chosen = self.chosen.get() == Some(task.id);
                p.raised(card, 14.0, if chosen { 0.95 } else { 0.42 });
                p.button(card, 14.0, Id::Item("task", index));
                let check = rect(card.x + 12.0, card.center().1 - 14.0, 28.0, 28.0);
                draw_check(p, check, task.done, task.id, Id::Item("check", index));
                let small = self.describe(task, today);
                let line = card.skip_left(52.0).skip_right(48.0);
                let color = if task.done { theme::faint() } else { theme::text() };
                let first =
                    if small.is_empty() { line } else { Rect { h: 28.0, y: line.y + 5.0, ..line } };
                let used = p.label(first, &task.title, theme::BODY, color, Align::Left);
                if task.done {
                    let y = first.center().1 + 1.0;
                    p.line((first.x, y), (first.x + used, y), 1.0, theme::faint());
                }
                let late = !task.done && task.due.is_some_and(|due| due < today.0);
                let color = if late { theme::attention() } else { theme::muted() };
                let second = Rect { h: 16.0, y: line.y + 29.0, ..line };
                p.label(second, &small, theme::SMALL, color, Align::Left);
                let star = rect(card.right() - 42.0, card.y + 8.0, 34.0, card.h - 16.0);
                p.button(star, 12.0, Id::Item("star", index));
                let (glyph, color) = if task.star {
                    ('\u{E735}', theme::accent())
                } else {
                    ('\u{E734}', theme::muted())
                };
                p.glyph(star, glyph, 15.0, color);
            }
        });
        if page != COMPLETED {
            let place = rect(area.x, area.bottom() - 42.0, area.w - 12.0, 40.0);
            let focused = self.focus.get() == Focus::New;
            app::field(p, place, &self.new, "Add a task", focused, Id::Act("new"));
        }
    }

    fn describe(&self, task: &Task, today: Date) -> String {
        let mut parts = Vec::new();
        if !task.steps.is_empty() {
            let done = task.steps.iter().filter(|step| step.0).count();
            parts.push(format!("{done} of {}", task.steps.len()));
        }
        if let Some(due) = task.due {
            parts.push(day_name(Date(due), today));
        }
        if let Some(at) = task.remind {
            parts.push(format!("Reminder {}", dates::clock((at % 86_400 / 60) as u32)));
        }
        if task.repeat > 0 {
            parts.push(REPEATS[task.repeat.min(4)].into());
        }
        if !task.note.trim().is_empty() {
            parts.push("Note".into());
        }
        parts.join(" · ")
    }

    fn draw_detail(&self, p: &mut P<'_>, area: Rect, task: &Task) {
        let today = dates::now().0;
        p.card(area, 18.0);
        p.zone(area, Id::Blank);
        let inner = area.inset(14.0, 14.0);
        let check = rect(inner.x, inner.y + 4.0, 28.0, 28.0);
        draw_check(p, check, task.done, task.id + 1, Id::Act("done"));
        let place = rect(inner.x + 36.0, inner.y, inner.w - 70.0, 36.0);
        let focus = self.focus.get();
        app::field(p, place, &self.title, "Task", focus == Focus::Title, Id::Act("title"));
        let close = rect(inner.right() - 30.0, inner.y + 3.0, 30.0, 30.0);
        p.button(close, 12.0, Id::Act("close detail"));
        p.glyph(close, '\u{E8BB}', 10.0, theme::muted());
        let list = rect(inner.x, inner.y + 48.0, inner.w, inner.h - 96.0);
        let note = 130.0;
        let content = task.steps.len() as f32 * 34.0 + 44.0 + 4.0 * 42.0 + note + 24.0;
        self.detail.draw(p, list, content, "detail", |p, top| {
            let mut y = top;
            let wide = list.w - 12.0;
            for (index, (done, text)) in task.steps.iter().enumerate() {
                let row = rect(list.x, y, wide, 32.0);
                let id = Id::Item("step", index);
                draw_check(
                    p,
                    rect(row.x + 4.0, row.y + 5.0, 22.0, 22.0),
                    *done,
                    task.id + 10 + index as u64,
                    id,
                );
                let color = if *done { theme::faint() } else { theme::text() };
                p.label(
                    row.skip_left(36.0).skip_right(30.0),
                    text,
                    theme::BODY,
                    color,
                    Align::Left,
                );
                let away = rect(row.right() - 28.0, row.y + 2.0, 28.0, 28.0);
                p.button(away, 12.0, Id::Item("remove step", index));
                p.glyph(away, '\u{E711}', 9.0, theme::faint());
                y += 34.0;
            }
            let row = rect(list.x, y, wide, 34.0);
            app::field(p, row, &self.step, "Add a step", focus == Focus::Step, Id::Act("step"));
            y += 48.0;
            let on_day = task.my_day == Some(today.0);
            let rows = [
                (
                    "my day",
                    '\u{E706}',
                    if on_day { "On My Day".into() } else { "Add to My Day".to_owned() },
                    on_day,
                ),
                (
                    "due",
                    '\u{E787}',
                    task.due.map_or("Due day".into(), |due| {
                        format!("Due {}", day_name(Date(due), today))
                    }),
                    task.due.is_some(),
                ),
                (
                    "remind",
                    '\u{EA8F}',
                    task.remind.map_or("Remind me".into(), |at| {
                        let day = day_name(Date((at / 86_400) as i64), today);
                        format!("{day}, {}", dates::clock((at % 86_400 / 60) as u32))
                    }),
                    task.remind.is_some(),
                ),
                (
                    "repeat",
                    '\u{E8EE}',
                    if task.repeat == 0 {
                        "Repeat".into()
                    } else {
                        REPEATS[task.repeat.min(4)].to_owned()
                    },
                    task.repeat > 0,
                ),
            ];
            for (name, glyph, text, on) in rows {
                let row = rect(list.x, y, wide, 38.0);
                p.button(row, 12.0, Id::Act(name));
                let color = if on { theme::accent() } else { theme::muted() };
                p.glyph(rect(row.x + 6.0, row.y, 24.0, row.h), glyph, 15.0, color);
                let color = if on { theme::text() } else { theme::muted() };
                p.label(row.skip_left(40.0), &text, theme::BODY, color, Align::Left);
                y += 42.0;
            }
            let place = rect(list.x, y + 6.0, wide, note);
            p.well(place, 14.0, 0.22);
            p.zone(place, Id::Act("note"));
            let text = place.inset(12.0, 10.0);
            self.note_area.set(text);
            self.note.draw(p, text, "Add a note", theme::text(), focus == Focus::Note);
        });
        let y = inner.bottom() - 34.0;
        button(
            p,
            rect(inner.x, y, inner.w, 34.0),
            Some('\u{E74D}'),
            "Delete task",
            Id::Act("delete"),
        );
    }

    fn end_naming(&self) {
        let Some(index) = self.naming.take() else { return };
        let name = self.list_name.text().trim().to_owned();
        if name.is_empty() {
            return;
        }
        {
            let mut data = self.data.borrow_mut();
            match data.lists.get_mut(index - TASKS - 1) {
                Some(list) => *list = name,
                None => {
                    data.lists.push(name);
                    data.page = TASKS + data.lists.len();
                }
            }
        }
        self.save();
        self.focus.set(Focus::New);
    }

    fn start_naming(&self, index: usize, text: &str) {
        self.naming.set(Some(index));
        self.list_name.set(text);
        self.list_name.select_all();
        self.focus.set(Focus::List);
    }

    fn click(&self, ui: Ui, id: Id) {
        if id != Id::Act("list name") {
            self.end_naming();
        }
        let chosen = self.chosen.get();
        let at = |index: usize| self.shown().get(index).map(|task| task.id);
        let today = dates::now().0;
        match id {
            Id::Item("page", index) => {
                self.search.set("");
                self.choose(None);
                self.data.borrow_mut().page = index;
                self.scroll.to(0.0);
            }
            Id::Act("new list") => {
                let count = TASKS + 1 + self.data.borrow().lists.len();
                self.start_naming(count, "");
            }
            Id::Act("list menu") => {
                let page = self.page();
                let items = vec![
                    Item::new(1, "Rename").glyph('\u{E8AC}'),
                    Item::new(2, "Delete list and its tasks").glyph('\u{E74D}').danger(),
                ];
                match menu::show(items, cursor(), false) {
                    Some(1) => {
                        let name = self.data.borrow().lists[page - TASKS - 1].clone();
                        self.start_naming(page, &name);
                    }
                    Some(2) => {
                        self.choose(None);
                        let mut data = self.data.borrow_mut();
                        let list = page - TASKS;
                        data.lists.remove(list - 1);
                        data.tasks.retain(|task| task.list != list);
                        for task in data.tasks.iter_mut().filter(|task| task.list > list) {
                            task.list -= 1;
                        }
                        data.page = TASKS;
                        drop(data);
                        self.save();
                    }
                    _ => {}
                }
            }
            Id::Item("task", index) => {
                let id = at(index);
                self.choose(if chosen == id { None } else { id });
            }
            Id::Item("check", index) => {
                if let Some(id) = at(index) {
                    self.toggle(id);
                }
            }
            Id::Item("star", index) => {
                if let Some(id) = at(index) {
                    self.change(id, |task| task.star = !task.star);
                }
            }
            Id::Act("close detail") => self.choose(None),
            Id::Act("new") => self.focus.set(Focus::New),
            Id::Act("search") => self.focus.set(Focus::Search),
            Id::Act("title") => self.focus.set(Focus::Title),
            Id::Act("step") => self.focus.set(Focus::Step),
            Id::Act("note") => self.focus.set(Focus::Note),
            _ => {
                let Some(task) = chosen else { return };
                match id {
                    Id::Act("done") => self.toggle(task),
                    Id::Act("delete") => self.delete(task),
                    Id::Item("step", index) => self.change(task, |task| {
                        if let Some(step) = task.steps.get_mut(index) {
                            step.0 = !step.0;
                        }
                    }),
                    Id::Item("remove step", index) => {
                        self.change(task, |task| _ = task.steps.remove(index));
                    }
                    Id::Act("my day") => self.change(task, |task| {
                        task.my_day =
                            if task.my_day == Some(today.0) { None } else { Some(today.0) };
                    }),
                    Id::Act("due") => {
                        if let Some(day) = ask_day(today) {
                            self.change(task, |task| {
                                task.due = day;
                                if day.is_none() {
                                    task.repeat = 0;
                                }
                            });
                        }
                    }
                    Id::Act("remind") => {
                        if let Some(time) = ask_time(today) {
                            self.change(task, |task| task.remind = time);
                            self.remind(task);
                        }
                    }
                    Id::Act("repeat") => {
                        let items = REPEATS
                            .iter()
                            .enumerate()
                            .map(|(index, name)| Item::new(index as u32 + 1, *name))
                            .collect();
                        if let Some(repeat) = menu::show(items, cursor(), false) {
                            self.change(task, |task| {
                                task.repeat = repeat as usize - 1;
                                task.due = task.due.or((task.repeat > 0).then_some(today.0));
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        ui.repaint();
    }

    fn write(&self, body: impl FnOnce(&Field) -> bool) -> bool {
        match self.focus.get() {
            Focus::New => body(&self.new),
            Focus::Search => body(&self.search),
            Focus::Title => body(&self.title),
            Focus::Step => body(&self.step),
            Focus::List => body(&self.list_name),
            Focus::Note => false,
        }
    }
}

fn new_id() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |time| time.as_nanos() as u64 & (i64::MAX as u64))
}

pub fn day_name(day: Date, today: Date) -> String {
    match day.0 - today.0 {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        2..=6 => day.text("dddd"),
        _ => day.text("d MMM yyyy"),
    }
}

/// `Some(None)` takes the day away.
fn ask_day(today: Date) -> Option<Option<i64>> {
    const NONE: u32 = 1000;
    let named = |ahead: i64| {
        let day = Date(today.0 + ahead);
        Item::new(ahead as u32 + 1, day_name(day, today)).hint(&day.text("d MMM"))
    };
    let weeks = (2..=5).map(|week| named(week * 7)).collect();
    let mut items: Vec<Item> = (0..=7).map(named).collect();
    items.push(Item::submenu("Later", weeks));
    items.push(Item::separator());
    items.push(Item::new(NONE, "No day").glyph('\u{E711}'));
    Some(match menu::show(items, cursor(), false)? {
        NONE => None,
        ahead => Some(today.0 + i64::from(ahead) - 1),
    })
}

fn ask_time(today: Date) -> Option<Option<u64>> {
    const NONE: u32 = 90_000;
    let now = dates::now().1 / 60;
    // Counted in quarters of an hour from today at midnight, plus one.
    let hours = |ahead: u32| -> Vec<Item> {
        (6..24)
            .map(|hour| (hour, Item::new((ahead * 24 + hour) * 4 + 1, dates::clock(hour * 60))))
            .filter(|(hour, _)| ahead > 0 || hour * 60 > now)
            .map(|(_, item)| item)
            .collect()
    };
    let soon = now.div_ceil(15);
    let mut items = vec![
        Item::new(soon + 1 + 1, "In a quarter of an hour"),
        Item::new(soon + 4 + 1, "In an hour"),
        Item::separator(),
    ];
    for ahead in 0..=6 {
        let hours = hours(ahead);
        if !hours.is_empty() {
            let day = Date(today.0 + i64::from(ahead));
            items.push(Item::submenu(day_name(day, today), hours));
        }
    }
    items.push(Item::separator());
    items.push(Item::new(NONE, "No reminder").glyph('\u{E711}'));
    Some(match menu::show(items, cursor(), false)? {
        NONE => None,
        quarters => Some(today.0 as u64 * 86_400 + u64::from(quarters - 1) * 900),
    })
}

/// A round box that is filled when something is done.
pub fn draw_check(p: &mut P<'_>, area: Rect, done: bool, key: u64, id: Id) {
    let touch = p.zone(area, id);
    let ring = area.middle(20.0, 20.0);
    let full = p.spring(("check", key), f32::from(done), Feel::BOUNCY).max(0.0);
    p.stroke(ring, 10.0, if touch.hovered { theme::text() } else { theme::muted() });
    let size = 20.0 * full;
    p.fill(ring.middle(size, size), size / 2.0, theme::accent());
    if full > 0.5 || touch.hovered {
        let color = if full > 0.5 { theme::on_accent() } else { theme::faint() };
        p.glyph(ring, '\u{E73E}', 11.0, color);
    }
}

impl App for ToDo {
    fn size(&self) -> (f32, f32) {
        (980.0, 640.0)
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        let area = area.inset(12.0, 12.0);
        let side = 200.0f32.min(area.w * 0.34);
        self.draw_side(p, Rect { w: side, ..area });
        let mut page = area.skip_left(side + 16.0);
        let id = self.chosen.get();
        let task = self.data.borrow().tasks.iter().find(|task| Some(task.id) == id).cloned();
        if let Some(task) = task {
            let width = 300.0f32.min(page.w * 0.55);
            let slide = p.spring_from("slide", 40.0, 0.0, Feel::SMOOTH);
            let detail = rect(page.right() - width + slide, page.y, width, page.h);
            self.draw_detail(p, detail, &task);
            page = page.skip_right(width + 10.0);
        }
        self.draw_tasks(p, page);
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        let place = |at: (f32, f32)| {
            let area = self.note_area.get();
            (at.0 - area.x, at.1 - area.y)
        };
        match input {
            Input::Click { id, button: Button::Left, .. } => self.click(ui, id),
            Input::Click { id: Id::Item("page", index), button: Button::Right, .. }
                if index > TASKS =>
            {
                self.click(ui, Id::Item("page", index));
                self.click(ui, Id::Act("list menu"));
            }
            Input::Press { id: Some(Id::Act("note")), at, count, .. } => {
                let (x, y) = place(at);
                self.note.point(x, y, false);
                if count == 2 {
                    self.note.select_word();
                }
            }
            Input::Move { at, held: Some(Id::Act("note")) } => {
                let (x, y) = place(at);
                self.note.point(x, y, true);
            }
            Input::Move { at, held: Some(Id::Act("tasks")) } => self.scroll.drag(at.1),
            Input::Move { at, held: Some(Id::Act("side")) } => self.side.drag(at.1),
            Input::Move { at, held: Some(Id::Act("detail")) } => self.detail.drag(at.1),
            Input::Wheel { over, notches, .. } => match over {
                Some(Id::Act("note")) if self.note.content_height() > self.note_area.get().h => {
                    self.note.wheel(notches);
                }
                Some(Id::Item("page", _) | Id::Act("side" | "new list")) => {
                    self.side.wheel(notches)
                }
                Some(
                    Id::Blank
                    | Id::Act("detail" | "note" | "step" | "due" | "remind" | "repeat" | "my day")
                    | Id::Item("step" | "remove step", _),
                ) if self.chosen.get().is_some() => self.detail.wheel(notches),
                _ => self.scroll.wheel(notches),
            },
            _ => return,
        }
        ui.repaint();
    }

    fn key(&self, _: Ui, key: VIRTUAL_KEY) -> bool {
        let focus = self.focus.get();
        if ctrl_down() && key == VK_F {
            self.focus.set(Focus::Search);
            return true;
        }
        if ctrl_down() && key == VK_N {
            self.focus.set(Focus::New);
            return true;
        }
        match (key, focus) {
            (VK_ESCAPE, Focus::List) => _ = self.naming.take(),
            (VK_ESCAPE, _) => {
                self.search.set("");
                self.choose(None);
            }
            (VK_RETURN, Focus::New) => self.add(),
            (VK_RETURN, Focus::List) => self.end_naming(),
            (VK_RETURN, Focus::Title) => self.keep_texts(),
            (VK_RETURN, Focus::Step) => {
                let text = self.step.text().trim().to_owned();
                if let Some(id) = self.chosen.get().filter(|_| !text.is_empty()) {
                    self.change(id, |task| task.steps.push((false, text)));
                    self.step.set("");
                }
            }
            (VK_DELETE, Focus::New) if self.new.is_empty() && self.chosen.get().is_some() => {
                if let Some(id) = self.chosen.get() {
                    self.delete(id);
                }
            }
            (_, Focus::Note) => return self.note.key(key) != Reaction::Ignored,
            _ => return self.write(|field| field.key(key) != Reaction::Ignored),
        }
        true
    }

    fn character(&self, _: Ui, unit: u16) -> bool {
        if self.focus.get() == Focus::Note {
            return self.note.character(unit);
        }
        self.write(|field| field.character(unit))
    }

    fn closing(&self, ui: Ui) -> bool {
        self.keep_texts();
        self.save();
        app::remember_place("todo", ui);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled() -> ToDo {
        let todo = ToDo::new();
        for title in ["Water the plants", "Call the bank", "شراء خبز"] {
            todo.new.set(title);
            todo.add();
        }
        todo
    }

    #[test]
    fn tasks_go_where_they_belong() {
        let todo = filled();
        assert_eq!(todo.shown().len(), 3, "My Day is the first page");
        let id = todo.shown()[2].id;
        todo.toggle(id);
        assert_eq!(todo.shown()[2].id, id, "done ones come last");
        todo.data.borrow_mut().page = COMPLETED;
        assert_eq!(todo.shown().len(), 1);
        todo.search.set("BANK");
        assert_eq!(todo.shown()[0].title, "Call the bank");
    }

    #[test]
    fn repeated_tasks_come_back() {
        let todo = filled();
        let today = dates::now().0;
        let id = todo.shown()[0].id;
        todo.change(id, |task| (task.repeat, task.due) = (3, Some(today.0)));
        todo.toggle(id);
        let data = todo.data.borrow();
        let next = data.tasks.iter().find(|task| task.repeat == 3).unwrap();
        assert_eq!((next.due, next.done, data.tasks.len()), (Some(today.0 + 7), false, 4));
        let late = Task { repeat: 1, due: Some(today.0 - 30), ..Default::default() };
        assert_eq!(late.next_due(today), Some(today.0 + 1), "never in the past");
    }

    #[test]
    fn deleting_a_list_moves_the_others() {
        let todo = filled();
        app::picture(filled(), "todo", (980.0, 640.0), 1.0);
        let today = dates::now().0;
        let id = todo.shown()[1].id;
        todo.change(id, |task| {
            task.steps = vec![(true, "Find the number".into()), (false, "Call".into())];
            task.star = true;
            task.due = Some(today.0 + 1);
            task.remind = Some(rs_ipc::alarms::now() + 3600);
            task.note = "Ask about the card".into();
        });
        todo.data.borrow_mut().lists = vec!["Home".into(), "Work".into()];
        todo.choose(Some(id));
        app::picture(todo, "todo-detail", (980.0, 640.0), 1.0);
    }
}
