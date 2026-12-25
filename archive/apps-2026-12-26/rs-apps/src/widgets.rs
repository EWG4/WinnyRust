//! A board that slides in from the side: weather, tasks, alarms, the calendar and headlines.

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

use anyhow::{Context, Result};
use rs_ipc::alarms::{self, Alarms};
use rs_ui::{
    geometry::{Rect, rect},
    monitor::{Screen, cursor},
    painter::{Align, Painter},
    programs::{self, SCHEME},
    shell,
    text::Type,
    theme,
    view::{Button, Input, View, ViewOptions, ViewWindow, fade, request_repaint},
    window::run_message_loop,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        UI::{
            Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE},
            WindowsAndMessaging::{
                FindWindowW, PostMessageW, PostQuitMessage, SetForegroundWindow, WA_INACTIVE,
                WM_ACTIVATE, WM_CLOSE, WM_DESTROY, WM_KEYDOWN,
            },
        },
    },
    core::w,
};

use crate::{
    app::{Id, Mailbox, P, Scroll, Ui, WM_APP_NEWS},
    dates::{self, Date},
    news::{self, Story},
    todo::{self, Task},
    weather::{self, City, Forecast, Pictures},
};

const WIDTH: f32 = 420.0;
const GAP: f32 = 12.0;

enum News {
    Weather(Option<(City, Forecast, bool)>),
    Stories(Vec<Story>),
}

/// The names in the row at the bottom.
const LINKS: [&str; 6] = ["calculator", "clock", "todo", "photos", "player", "store"];

struct Board {
    weather: RefCell<Option<Option<(City, Forecast, bool)>>>,
    stories: RefCell<Option<Vec<Story>>>,
    tasks: RefCell<Vec<Task>>,
    next: Cell<Option<u64>>,
    /// The month that is shown.
    month: Cell<Date>,
    pictures: Pictures,
    icons: OnceCell<Vec<rs_ui::image::Icon>>,
    scroll: Scroll,
    mail: Mailbox<News>,
}

impl Board {
    fn new() -> Self {
        Self {
            weather: RefCell::default(),
            stories: RefCell::default(),
            tasks: RefCell::default(),
            next: Cell::default(),
            month: Cell::new(dates::now().0),
            pictures: Pictures::default(),
            icons: OnceCell::new(),
            scroll: Scroll::default(),
            mail: Mailbox::default(),
        }
    }

    fn load(&self, ui: Ui) {
        self.tasks.replace(todo::today());
        self.next.set(Alarms::load().next());
        self.mail.work(ui, |post| _ = post.send(News::Weather(weather::first())));
        self.mail.work(ui, |post| _ = post.send(News::Stories(news::first())));
    }

    /// The card of each part with its height, in the order they are shown.
    fn draw_all(&self, p: &mut P<'_>, area: Rect, top: f32) {
        let mut y = top;
        let mut place = |height: f32| {
            let card = rect(area.x, y, area.w - 12.0, height);
            y += height + GAP;
            card
        };
        self.draw_weather(p, place(WEATHER));
        self.draw_tasks(p, place(self.tasks_height()));
        self.draw_clock(p, place(CLOCK));
        self.draw_month(p, place(MONTH));
        self.draw_links(p, place(LINKS_HEIGHT));
        self.draw_news(p, place(self.news_height()));
    }

    fn height(&self) -> f32 {
        WEATHER
            + self.tasks_height()
            + CLOCK
            + MONTH
            + LINKS_HEIGHT
            + self.news_height()
            + 6.0 * GAP
    }

    fn tasks_height(&self) -> f32 {
        54.0 + self.tasks.borrow().len().clamp(1, 5) as f32 * 36.0
    }

    fn news_height(&self) -> f32 {
        let count = self.stories.borrow().as_ref().map_or(0, Vec::len).clamp(1, 6);
        54.0 + count as f32 * 58.0
    }

    fn draw_weather(&self, p: &mut P<'_>, card: Rect) {
        pane(p, card, Some("weather"));
        let weather = self.weather.borrow();
        let Some(Some((city, now, fahrenheit))) = &*weather else {
            let text = match &*weather {
                None => "Asking for the weather…",
                _ => "Choose your city in Weather",
            };
            p.glyph(rect(card.x + 16.0, card.y, 40.0, card.h), '\u{E706}', 22.0, theme::muted());
            p.label(card.skip_left(68.0), text, theme::BODY, theme::muted(), Align::Left);
            return;
        };
        let (words, picture) = now.meaning();
        self.pictures.draw(p, rect(card.x + 16.0, card.y + 14.0, 64.0, 64.0), picture);
        let line = rect(card.x + 94.0, card.y + 10.0, 130.0, 46.0);
        p.label(
            line,
            &weather::degrees(now.degrees, *fahrenheit),
            Type::display(38.0, 600),
            theme::text(),
            Align::Left,
        );
        p.label(
            rect(line.x, card.y + 56.0, 200.0, 20.0),
            words,
            theme::BODY,
            theme::muted(),
            Align::Left,
        );
        let right = rect(card.x + 200.0, card.y + 16.0, card.w - 216.0, 22.0);
        p.label(right, &city.name, theme::STRONG, theme::text(), Align::Right);
        if let Some(day) = now.days.first() {
            let text = format!(
                "{} / {}",
                weather::degrees(day.high, *fahrenheit),
                weather::degrees(day.low, *fahrenheit)
            );
            p.label(right.offset(0.0, 22.0), &text, theme::CAPTION, theme::muted(), Align::Right);
        }
    }

    fn draw_tasks(&self, p: &mut P<'_>, card: Rect) {
        pane(p, card, None);
        title(p, card, "Today", "todo");
        let tasks = self.tasks.borrow();
        if tasks.is_empty() {
            let line = rect(card.x + 18.0, card.y + 46.0, card.w - 36.0, 30.0);
            p.label(line, "Nothing to do today", theme::BODY, theme::muted(), Align::Left);
        }
        for (index, task) in tasks.iter().take(5).enumerate() {
            let row = rect(card.x + 12.0, card.y + 44.0 + index as f32 * 36.0, card.w - 24.0, 34.0);
            let check = rect(row.x + 4.0, row.y + 4.0, 26.0, 26.0);
            todo::draw_check(p, check, false, index as u64, Id::Item("done", index));
            p.label(row.skip_left(40.0), &task.title, theme::BODY, theme::text(), Align::Left);
        }
    }

    fn draw_clock(&self, p: &mut P<'_>, card: Rect) {
        pane(p, card, Some("clock"));
        let now = alarms::now();
        let text = match self.next.get().filter(|at| *at > now) {
            Some(at) => {
                let day = todo::day_name(Date((at / 86_400) as i64), dates::now().0);
                format!("{day}, {}", dates::clock((at % 86_400 / 60) as u32))
            }
            None => "No alarm is set".into(),
        };
        p.glyph(rect(card.x + 14.0, card.y, 32.0, card.h), '\u{EA8F}', 18.0, theme::muted());
        p.label(card.skip_left(58.0), &text, theme::BODY, theme::text(), Align::Left);
    }

    fn draw_month(&self, p: &mut P<'_>, card: Rect) {
        pane(p, card, None);
        let month = self.month.get();
        let (year, number, _) = month.parts();
        let name = rect(card.x + 18.0, card.y + 10.0, card.w - 110.0, 26.0);
        p.label(name, &month.text("MMMM yyyy"), theme::STRONG, theme::text(), Align::Left);
        for (index, glyph) in ['\u{E76B}', '\u{E76C}'].into_iter().enumerate() {
            let place = rect(card.right() - 78.0 + index as f32 * 34.0, card.y + 8.0, 32.0, 30.0);
            p.button(place, 12.0, Id::Item("month", index));
            p.glyph(place, glyph, 11.0, theme::text());
        }
        let first = Date::new(year, number, 1);
        let today = dates::now().0;
        let w = (card.w - 24.0) / 7.0;
        for column in 0..7 {
            // 2023-01-01 was a Sunday.
            let day = Date(Date::new(2023, 1, 1).0 + column).text("ddd");
            let place = rect(card.x + 12.0 + column as f32 * w, card.y + 42.0, w, 20.0);
            p.label(place, &day, theme::SMALL, theme::faint(), Align::Center);
        }
        for day in 1..=dates::length(year, number) {
            let at = first.weekday() + day - 1;
            let place = rect(
                card.x + 12.0 + (at % 7) as f32 * w,
                card.y + 64.0 + (at / 7) as f32 * 29.0,
                w,
                28.0,
            );
            let is_today = Date(first.0 + i64::from(day) - 1) == today;
            if is_today {
                p.fill(place.middle(27.0, 27.0), 13.5, theme::accent());
            }
            let color = if is_today { theme::on_accent() } else { theme::text() };
            p.label(place, &day.to_string(), theme::CAPTION, color, Align::Center);
        }
    }

    fn draw_links(&self, p: &mut P<'_>, card: Rect) {
        pane(p, card, None);
        let icons = self.icons.get_or_init(|| {
            LINKS
                .iter()
                .filter_map(|id| programs::find(id))
                .map(|program| program.icon(64).into())
                .collect()
        });
        let w = (card.w - 20.0) / icons.len().max(1) as f32;
        for (index, icon) in icons.iter().enumerate() {
            let place = rect(card.x + 10.0 + index as f32 * w, card.y + 8.0, w, card.h - 16.0);
            p.button(place, 14.0, Id::Item("link", index));
            p.icon(place.middle(34.0, 34.0), icon, 1.0);
        }
    }

    fn draw_news(&self, p: &mut P<'_>, card: Rect) {
        pane(p, card, None);
        title(p, card, "News", "news");
        let stories = self.stories.borrow();
        let line = rect(card.x + 18.0, card.y + 46.0, card.w - 36.0, 30.0);
        match &*stories {
            None => {
                _ = p.label(line, "Fetching the news…", theme::BODY, theme::muted(), Align::Left)
            }
            Some(list) if list.is_empty() => {
                p.label(
                    line,
                    "No connection to the internet",
                    theme::BODY,
                    theme::muted(),
                    Align::Left,
                );
            }
            Some(list) => {
                for (index, story) in list.iter().take(6).enumerate() {
                    let row = rect(
                        card.x + 8.0,
                        card.y + 44.0 + index as f32 * 58.0,
                        card.w - 16.0,
                        54.0,
                    );
                    p.button(row, 12.0, Id::Item("story", index));
                    p.paragraph(
                        row.inset(12.0, 4.0),
                        &story.title,
                        theme::BODY,
                        theme::text(),
                        Align::Left,
                        2,
                    );
                }
            }
        }
    }
}

const WEATHER: f32 = 92.0;
const CLOCK: f32 = 52.0;
const MONTH: f32 = 250.0;
const LINKS_HEIGHT: f32 = 66.0;

fn pane(p: &mut P<'_>, card: Rect, opens: Option<&'static str>) {
    p.card(card, 20.0);
    if let Some(name) = opens {
        p.button(card, 20.0, Id::Act(name));
    }
}

fn title(p: &mut P<'_>, card: Rect, text: &str, opens: &'static str) {
    let line = rect(card.x + 18.0, card.y + 10.0, card.w - 70.0, 28.0);
    p.label(line, text, theme::STRONG, theme::text(), Align::Left);
    let place = rect(card.right() - 44.0, card.y + 8.0, 32.0, 30.0);
    p.button(place, 12.0, Id::Act(opens));
    p.glyph(place, '\u{E8A7}', 12.0, theme::muted());
}

fn launch(what: &str) {
    if let Err(error) = shell::launch(what) {
        tracing::warn!(%error, what, "could not start it");
    }
}

impl View for Board {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let area = p.area();
        let (day, second) = dates::now();
        let head = rect(24.0, 16.0, area.w - 48.0, 44.0);
        p.label(
            head,
            &dates::clock(second / 60),
            Type::display(32.0, 600),
            theme::text(),
            Align::Left,
        );
        p.label(head, &day.text("dddd, d MMMM"), theme::BODY, theme::muted(), Align::Right);
        let list = rect(16.0, 70.0, area.w - 24.0, area.h - 84.0);
        self.scroll.draw(p, list, self.height(), "board", |p, top| self.draw_all(p, list, top));
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        match input {
            Input::Click { id, button: Button::Left, .. } => match id {
                Id::Act(name @ ("weather" | "todo" | "clock" | "news")) => {
                    launch(&format!("{SCHEME}{name}"));
                    return fade(hwnd);
                }
                Id::Item("link", index) => {
                    launch(&format!("{SCHEME}{}", LINKS[index]));
                    return fade(hwnd);
                }
                Id::Item("story", index) => {
                    if let Some(story) =
                        self.stories.borrow().as_ref().and_then(|list| list.get(index))
                    {
                        news::open(&story.link);
                    }
                    return fade(hwnd);
                }
                Id::Item("done", index) => {
                    let task = (index < self.tasks.borrow().len())
                        .then(|| self.tasks.borrow_mut().remove(index));
                    if let Some(task) = task {
                        todo::finish(&task.title);
                    }
                }
                Id::Item("month", index) => {
                    self.month.set(self.month.get().plus_months(if index == 0 { -1 } else { 1 }));
                }
                _ => return,
            },
            Input::Move { held: Some(Id::Act("board")), at } => self.scroll.drag(at.1),
            Input::Wheel { notches, .. } => self.scroll.wheel(notches),
            _ => return,
        }
        request_repaint(hwnd);
    }

    fn outside(&self, hwnd: HWND) {
        fade(hwnd);
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_APP_NEWS => {
                while let Some(news) = self.mail.take() {
                    match news {
                        News::Weather(weather) => _ = self.weather.replace(Some(weather)),
                        News::Stories(stories) => _ = self.stories.replace(Some(stories)),
                    }
                }
                request_repaint(hwnd);
            }
            WM_ACTIVATE if (w.0 & 0xffff) as u32 == WA_INACTIVE => fade(hwnd),
            WM_KEYDOWN if VIRTUAL_KEY(w.0 as u16) == VK_ESCAPE => fade(hwnd),
            WM_CLOSE => fade(hwnd),
            // SAFETY: no pointers are passed.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

fn place(screen: &Screen) -> RECT {
    let gap = screen.px(12.0);
    let work = screen.work;
    let width = screen.px(WIDTH).min(work.right - work.left - 2 * gap);
    let left = work.left + gap;
    let top = work.top + gap;
    let height = (work.bottom - work.top - 2 * gap).min(screen.px(900.0));
    // Next to the bar, which usually is at the bottom.
    let top = top.max(work.bottom - gap - height);
    RECT { left, top, right: left + width, bottom: top + height }
}

/// Shows the board, or closes it if it is there already.
pub fn run() -> Result<()> {
    // SAFETY: static strings; posting takes no pointers.
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("rs-app-widgets"), None) {
            PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))?;
            return Ok(());
        }
    }
    let screen = Screen::at(cursor());
    let board = Rc::new(Board::new());
    let options =
        ViewOptions::popup("rs-app-widgets", place(&screen), screen.scale).round(28.0).focused();
    let window =
        ViewWindow::create(&options, Rc::clone(&board)).context("could not create the window")?;
    let ui = Ui { hwnd: window.hwnd() };
    board.load(ui);
    window.animate_in(false);
    window.show();
    // SAFETY: our own live window. It has to be in front to notice a click elsewhere.
    let _ = unsafe { SetForegroundWindow(ui.hwnd) };
    run_message_loop().context("the message loop failed")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_be_drawn() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let board = Board::new();
        let forecast = Forecast { degrees: 18.4, ..Default::default() };
        let city = City { name: "Baghdad".into(), ..Default::default() };
        board.weather.replace(Some(Some((city, forecast, false))));
        let task = |title: &str| Task { title: title.into(), ..Default::default() };
        board.tasks.replace(vec![task("Call the bank"), task("شراء خبز")]);
        let story = |title: &str| Story { title: title.into(), ..Default::default() };
        board.stories.replace(Some(vec![
            story("A headline that is long enough to need two lines on this board"),
            story("خبر"),
        ]));
        let options = ViewOptions::popup(
            "rs-app-test-board",
            RECT { left: 0, top: 0, right: 420, bottom: 860 },
            1.0,
        )
        .round(28.0);
        let window = ViewWindow::create(&options, Rc::new(board)).unwrap();
        for _ in 0..3 {
            window.snapshot().unwrap();
        }
        if let Some(folder) = std::env::var_os("RS_PICTURES") {
            window.save_picture(&std::path::PathBuf::from(folder).join("widgets.bmp")).unwrap();
        }
    }
}
