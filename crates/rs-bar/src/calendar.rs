//! One month on a card.

use std::{cell::Cell, rc::Rc};

use rs_ui::{
    geometry::rect,
    painter::{Align, Painter},
    text::Type,
    theme,
    view::{Input, View, request_repaint},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, SYSTEMTIME, WPARAM},
        Globalization::{
            ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK,
            LOCALE_SSHORTESTDAYNAME1,
        },
        System::SystemInformation::GetLocalTime,
        UI::WindowsAndMessaging::{SetTimer, WM_TIMER},
    },
    core::{HSTRING, PCWSTR},
};

use crate::flyouts::{Owner, dismissal};

pub const WIDTH: f32 = 332.0;
/// The time, above everything else.
const NOW: f32 = 66.0;
const HEIGHT: f32 = 392.0 + NOW;
const SECOND_TIMER: usize = 1;
const CLOCK: f32 = 30.0;
const CELL: f32 = 42.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Month {
    year: i32,
    /// 1 to 12.
    month: i32,
}

impl Month {
    fn plus(self, months: i32) -> Self {
        let index = self.year * 12 + self.month - 1 + months;
        Self { year: index.div_euclid(12), month: index.rem_euclid(12) + 1 }
    }

    fn days(self) -> i32 {
        match self.month {
            2 if self.year % 4 == 0 && (self.year % 100 != 0 || self.year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    /// The weekday of the first, with Monday as 0.
    fn starts_on(self) -> i32 {
        // Sakamoto's method, which gives Sunday as 0.
        const SHIFT: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let year = if self.month < 3 { self.year - 1 } else { self.year };
        let sunday_based =
            (year + year / 4 - year / 100 + year / 400 + SHIFT[self.month as usize - 1] + 1) % 7;
        (sunday_based + 6) % 7
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Previous,
    Next,
    Today,
}

pub struct Calendar {
    owner: Rc<dyn Owner>,
    shown: Cell<Month>,
    /// Monday is 0.
    first_weekday: i32,
    /// Clocks of other places: name and time.
    clocks: Vec<(String, String)>,
}

fn today() -> (Month, i32) {
    // SAFETY: no arguments; always succeeds.
    let now = unsafe { GetLocalTime() };
    (Month { year: now.wYear.into(), month: now.wMonth.into() }, now.wDay.into())
}

fn text(date: (Month, i32), format: &str) -> String {
    let (Month { year, month }, day) = date;
    let time = SYSTEMTIME {
        wYear: year as u16,
        wMonth: month as u16,
        wDay: day as u16,
        ..Default::default()
    };
    let mut buffer = [0u16; 80];
    // SAFETY: `time`, the format and the buffer are valid; a null name means the user's locale.
    let length = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            ENUM_DATE_FORMATS_FLAGS(0),
            Some(&time),
            &HSTRING::from(format),
            Some(&mut buffer),
            PCWSTR::null(),
        )
    };
    String::from_utf16_lossy(&buffer[..(length.max(1) - 1) as usize])
}

fn locale(what: u32) -> String {
    let mut buffer = [0u16; 32];
    // SAFETY: the buffer length is passed with it; a null name means the user's locale.
    let length = unsafe { GetLocaleInfoEx(PCWSTR::null(), what, Some(&mut buffer)) };
    String::from_utf16_lossy(&buffer[..(length.max(1) - 1) as usize])
}

impl Calendar {
    pub fn new(owner: Rc<dyn Owner>, clocks: Vec<(String, String)>) -> Self {
        let first_weekday = locale(LOCALE_IFIRSTDAYOFWEEK).parse().unwrap_or(6);
        Self { owner, shown: Cell::new(today().0), first_weekday, clocks }
    }

    pub fn height(&self) -> f32 {
        let count = self.clocks.len() as f32;
        HEIGHT + if count > 0.0 { count * CLOCK + 14.0 } else { 0.0 }
    }

    /// Counts the seconds. Only while the card is open.
    pub fn watch(&self, hwnd: HWND) {
        let next = crate::clock::now(true).next_change;
        // SAFETY: our own live window; no callback is passed.
        unsafe { SetTimer(Some(hwnd), SECOND_TIMER, next, None) };
    }

    fn turn(&self, hwnd: HWND, months: i32) {
        self.shown.set(self.shown.get().plus(months));
        request_repaint(hwnd);
    }
}

impl View for Calendar {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let area = p.area();
        let left = (area.w - 7.0 * CELL) / 2.0;
        let (now, day) = today();
        let time = rect(left + 8.0, 14.0, area.w - 2.0 * left - 16.0, NOW - 14.0);
        let kind = Type::display(34.0, 600);
        p.label(time, &crate::clock::now(true).time, kind, theme::text(), Align::Left);
        let header = rect(left + 8.0, NOW + 4.0, area.w - 2.0 * left - 16.0, 36.0);
        let title = p.button(rect(left, NOW + 6.0, 230.0, 32.0), 16.0, Id::Today);
        let color = if title.hovered { theme::text() } else { theme::muted() };
        p.label(header, &text((now, day), "dddd, d MMMM"), theme::BODY, color, Align::Left);
        p.divider(0.0, NOW + 48.0, area.w);

        let shown = self.shown.get();
        let title = rect(left + 8.0, NOW + 58.0, 200.0, 32.0);
        p.label(title, &text((shown, 1), "MMMM yyyy"), theme::STRONG, theme::text(), Align::Left);
        let arrows = [(Id::Previous, '\u{E70E}', 72.0), (Id::Next, '\u{E70D}', 36.0)];
        for (id, glyph, from_right) in arrows {
            let button = rect(area.w - left - from_right, NOW + 58.0, 32.0, 32.0);
            p.button(button, 16.0, id);
            p.glyph(button, glyph, 11.0, theme::text());
        }

        let cell = |column: i32, row: i32| {
            rect(left + column as f32 * CELL, NOW + 96.0 + row as f32 * 38.0, CELL, 38.0)
        };
        for column in 0..7 {
            let weekday = (column + self.first_weekday) % 7;
            let name = locale(LOCALE_SSHORTESTDAYNAME1 + weekday as u32);
            p.label(cell(column, 0), &name, theme::CAPTION_STRONG, theme::muted(), Align::Center);
        }
        // Six weeks, with the ends of the neighboring months.
        let lead = (shown.starts_on() - self.first_weekday).rem_euclid(7);
        for index in 0..42 {
            let place = cell(index % 7, index / 7 + 1);
            let number = index - lead + 1;
            let (number, inside) = if number < 1 {
                (number + shown.plus(-1).days(), false)
            } else if number > shown.days() {
                (number - shown.days(), false)
            } else {
                (number, true)
            };
            let is_today = inside && shown == now && number == day;
            if is_today {
                p.fill(place.middle(34.0, 34.0), 17.0, theme::accent());
            }
            let color = match (is_today, inside) {
                (true, _) => theme::on_accent(),
                (_, true) => theme::text(),
                _ => theme::disabled(),
            };
            let kind = if is_today { theme::CAPTION_STRONG } else { theme::CAPTION };
            p.label(place, &number.to_string(), kind, color, Align::Center);
        }
        if !self.clocks.is_empty() {
            p.divider(0.0, HEIGHT - 8.0, area.w);
        }
        for (index, (name, time)) in self.clocks.iter().enumerate() {
            let y = HEIGHT - 2.0 + index as f32 * CLOCK;
            let row = rect(left + 8.0, y, area.w - 2.0 * left - 16.0, CLOCK);
            p.label(row, name, theme::BODY, theme::muted(), Align::Left);
            p.label(row, time, theme::STRONG, theme::text(), Align::Right);
        }
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        match input {
            Input::Click { id: Id::Previous, .. } => self.turn(hwnd, -1),
            Input::Click { id: Id::Next, .. } => self.turn(hwnd, 1),
            Input::Click { id: Id::Today, .. } => {
                self.shown.set(today().0);
                request_repaint(hwnd);
            }
            Input::Wheel { notches, .. } => self.turn(hwnd, if notches > 0.0 { -1 } else { 1 }),
            _ => {}
        }
    }

    fn outside(&self, _: HWND) {
        self.owner.dismiss();
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg == WM_TIMER && w.0 == SECOND_TIMER {
            self.watch(hwnd);
            request_repaint(hwnd);
            return Some(LRESULT(0));
        }
        dismissal(&*self.owner, msg, w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months() {
        let month = |year, month| Month { year, month };
        assert_eq!(month(2026, 12).plus(1), month(2027, 1));
        assert_eq!(month(2026, 1).plus(-1), month(2025, 12));
        assert_eq!([2024, 2100, 2000, 2026].map(|year| month(year, 2).days()), [29, 28, 29, 28]);
        // 1 December 2026 is a Tuesday, 1 January 2023 was a Sunday.
        assert_eq!(month(2026, 12).starts_on(), 1);
        assert_eq!(month(2023, 1).starts_on(), 6);
    }

    #[test]
    fn names_come_from_windows() {
        assert!(text((Month { year: 2026, month: 12 }, 1), "MMMM yyyy").len() > 4);
        assert!(!locale(LOCALE_SSHORTESTDAYNAME1).is_empty());
    }
}
