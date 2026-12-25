//! The settings page, and what the window remembers between runs.

use rs_ui::{
    geometry::{Rect, rect},
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::{Align, Painter},
    theme,
};
use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        Globalization::{DATE_SHORTDATE, GetDateFormatEx},
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    },
    core::PCWSTR,
};

use super::{Id, TOOLBAR, Tasks, letters, lists::Table};
use crate::{fields::Page, history};

const FILE: &str = "tasks.bin";
const VERSION: u32 = 1;
const ROW: f32 = 56.0;
const ROWS: usize = 7;
pub const HEIGHT: f32 = ROW * ROWS as f32 + 20.0;

const SPEEDS: [(&str, u32); 4] = [("High", 500), ("Normal", 1000), ("Low", 4000), ("Paused", 0)];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// In points.
    pub width: f32,
    pub height: f32,
    pub start_page: Page,
    /// Milliseconds between measurements. 0 is paused.
    pub interval: u32,
    pub on_top: bool,
    pub minimize_on_use: bool,
    /// Only an icon in the notification area remains when minimized.
    pub hide: bool,
    pub ask_efficiency: bool,
    /// Processes in sections: apps, background, Windows.
    pub by_type: bool,
    /// The processor page shows every core.
    pub cores: bool,
    pub kernel: bool,
    tables: Vec<(Page, Table)>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            width: 1240.0,
            height: 780.0,
            start_page: Page::Processes,
            interval: 1000,
            on_top: false,
            minimize_on_use: false,
            hide: false,
            ask_efficiency: true,
            by_type: true,
            cores: false,
            kernel: false,
            tables: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Toggle {
    OnTop,
    MinimizeOnUse,
    Hide,
    AskEfficiency,
    ByType,
}

impl Toggle {
    pub fn title(self) -> &'static str {
        match self {
            Self::OnTop => "Always on top",
            Self::MinimizeOnUse => "Minimize on use",
            Self::Hide => "Hide when minimized",
            Self::AskEfficiency => "Ask me before applying Efficiency mode",
            Self::ByType => "Group by type",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::MinimizeOnUse => "After \"Switch to\"",
            Self::Hide => "Leaves an icon next to the clock",
            Self::OnTop | Self::AskEfficiency | Self::ByType => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Choice {
    StartPage,
    Speed,
}

impl Saved {
    pub fn load() -> Self {
        history::load(FILE, VERSION).unwrap_or_default()
    }

    pub fn save(&self) {
        if let Err(error) = history::save(FILE, VERSION, self) {
            tracing::warn!(%error, "could not save the settings");
        }
    }

    pub fn is_on(&self, toggle: Toggle) -> bool {
        match toggle {
            Toggle::OnTop => self.on_top,
            Toggle::MinimizeOnUse => self.minimize_on_use,
            Toggle::Hide => self.hide,
            Toggle::AskEfficiency => self.ask_efficiency,
            Toggle::ByType => self.by_type,
        }
    }

    pub fn table(&self, page: Page) -> Table {
        let known = self.tables.iter().find(|(known, _)| *known == page);
        let mut table = known.map_or_else(|| Table::new(page), |(_, table)| table.clone());
        for (field, width) in &mut table.columns {
            if (*width - field.former_width()).abs() < 0.1 {
                *width = field.width();
            }
        }
        table
    }

    pub fn set_table(&mut self, page: Page, table: Table) {
        match self.tables.iter_mut().find(|(known, _)| *known == page) {
            Some((_, known)) => *known = table,
            None => self.tables.push((page, table)),
        }
    }
}

impl Tasks {
    pub fn flip(&self, toggle: Toggle) {
        {
            let mut saved = self.saved.borrow_mut();
            let value = match toggle {
                Toggle::OnTop => &mut saved.on_top,
                Toggle::MinimizeOnUse => &mut saved.minimize_on_use,
                Toggle::Hide => &mut saved.hide,
                Toggle::AskEfficiency => &mut saved.ask_efficiency,
                Toggle::ByType => &mut saved.by_type,
            };
            *value = !*value;
            saved.save();
        }
        match toggle {
            Toggle::OnTop => self.apply_on_top(),
            Toggle::ByType => self.arrange(),
            _ => {}
        }
        self.repaint();
    }

    pub fn choice_menu(&self, choice: Choice) {
        let (page, interval) = {
            let saved = self.saved.borrow();
            (saved.start_page, saved.interval)
        };
        let items: Vec<Item> = match choice {
            Choice::StartPage => Page::ALL
                .iter()
                .zip(1..)
                .map(|((known, title, glyph), id)| {
                    Item::new(id, *title).glyph(*glyph).checked(*known == page)
                })
                .collect(),
            Choice::Speed => SPEEDS
                .iter()
                .zip(1..)
                .map(|((title, time), id)| Item::new(id, *title).checked(*time == interval))
                .collect(),
        };
        let Some(index) = menu::show(items, cursor(), false).map(|id| id as usize - 1) else {
            return;
        };
        match choice {
            Choice::StartPage => self.saved.borrow_mut().start_page = Page::ALL[index].0,
            Choice::Speed => {
                let time = SPEEDS[index].1;
                self.saved.borrow_mut().interval = time;
                self.set_timer(if time == 0 { u32::MAX / 4 } else { time });
            }
        }
        self.saved.borrow().save();
        self.repaint();
    }

    pub fn draw_settings(&self, p: &mut Painter<'_, Id>) {
        let sheet = Self::sheet(p.area());
        let pane = rect(sheet.x, sheet.y + TOOLBAR, sheet.w, sheet.h - TOOLBAR - 6.0);
        let scroll = p.spring("settings", self.scroll.get(), Feel::SNAPPY);
        let saved = self.saved.borrow().clone();
        let speed = SPEEDS.iter().find(|(_, time)| *time == saved.interval);
        let choices = [
            (Choice::StartPage, "Default start page", "", saved.start_page.title()),
            (
                Choice::Speed,
                "Real time update speed",
                "",
                speed.map_or("Normal", |(title, _)| title),
            ),
        ];
        let toggles = [
            Toggle::OnTop,
            Toggle::MinimizeOnUse,
            Toggle::Hide,
            Toggle::AskEfficiency,
            Toggle::ByType,
        ];
        let place = |index: usize| {
            rect(pane.x + 14.0, pane.y + index as f32 * ROW - scroll, pane.w - 32.0, ROW)
        };
        p.clipped(pane, |p| {
            for (index, (choice, title, about, value)) in choices.into_iter().enumerate() {
                let row = place(index);
                p.zone(row, Id::Choice(choice));
                p.divider(row.x, row.bottom(), row.w);
                draw_texts(p, row, title, about);
                let value_place = row.skip_right(40.0);
                p.label(value_place, value, letters::BODY, theme::muted(), Align::Right);
                let arrow = rect(row.right() - 34.0, row.y, 20.0, row.h);
                p.glyph(arrow, '\u{E70D}', 9.0, theme::muted());
            }
            for (index, toggle) in toggles.into_iter().enumerate() {
                let row = place(choices_count() + index);
                p.zone(row, Id::Toggle(toggle));
                p.divider(row.x, row.bottom(), row.w);
                draw_texts(p, row, toggle.title(), toggle.about());
                let switch = rect(row.right() - 62.0, row.y, 46.0, row.h);
                p.switch(switch, saved.is_on(toggle), Id::Toggle(toggle));
            }
        });
        p.scroll_bar(pane, scroll, HEIGHT, Id::ScrollBar);
    }
}

const fn choices_count() -> usize {
    ROWS - 5
}

fn draw_texts(p: &mut Painter<'_, Id>, row: Rect, title: &str, about: &str) {
    let text = row.skip_left(4.0).skip_right(170.0);
    if about.is_empty() {
        p.label(text, title, letters::BODY, theme::text(), Align::Left);
        return;
    }
    let upper = Rect { h: 24.0, ..text }.offset(0.0, 6.0);
    p.label(upper, title, letters::BODY, theme::text(), Align::Left);
    let lower = Rect { h: 20.0, ..text }.offset(0.0, 30.0);
    p.label(lower, about, letters::CAPTION, theme::faint(), Align::Left);
}

/// The day in the user's own format, from seconds since 1970.
pub fn date_text(seconds: u64) -> String {
    let ticks = (seconds + 11_644_473_600) * 10_000_000;
    let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let mut date = [0u16; 40];
    let none = PCWSTR::null();
    // SAFETY: all pointers are valid; a null locale name means the user's locale.
    let length = unsafe {
        if FileTimeToSystemTime(&time, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
        {
            return String::new();
        }
        GetDateFormatEx(none, DATE_SHORTDATE, Some(&local), none, Some(&mut date), none)
    };
    String::from_utf16_lossy(&date[..(length.max(1) - 1) as usize])
}
