//! Alarms, a timer, a stopwatch, the time elsewhere, and sessions without interruptions.

use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};

use rs_ipc::{
    alarms::{self, Alarm, Alarms, Due},
    focus,
};
use rs_ui::{
    field::{Field, Reaction},
    geometry::{Color, Rect, rect},
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::Align,
    text::Type,
    theme,
    view::{Button, Input},
};
use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::SYSTEMTIME,
        Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_LOOP, SND_NODEFAULT},
        System::{
            SystemInformation::{GetLocalTime, GetSystemTime},
            Time::{
                DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation,
                SystemTimeToTzSpecificLocalTimeEx,
            },
        },
        UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN, VK_SPACE},
    },
    core::{HSTRING, PCWSTR},
};

use crate::{
    app::{self, App, Id, P, Scroll, Ui, button, empty, main_button, side_row, time_text},
    dates::{self, Date},
};

const PAGES: [(&str, char); 5] = [
    ("Alarms", '\u{EA8F}'),
    ("Timer", '\u{E823}'),
    ("Stopwatch", '\u{E916}'),
    ("World clock", '\u{E909}'),
    ("Focus", '\u{E708}'),
];
const ALARMS: usize = 0;
const TIMER: usize = 1;
const STOPWATCH: usize = 2;
const WORLD: usize = 3;

const TICK: usize = 1;
/// Of a ring that stands still. Opaque, because its parts overlap.
const IDLE: Color = Color::rgb(0xa9afb8);
const PRESETS: [u64; 6] = [60, 180, 300, 600, 1800, 3600];

/// City, country and the name Windows gives its time zone.
const CITIES: [(&str, &str, &str); 44] = [
    ("Baghdad", "Iraq", "Arabic Standard Time"),
    ("Riyadh", "Saudi Arabia", "Arab Standard Time"),
    ("Kuwait City", "Kuwait", "Arab Standard Time"),
    ("Dubai", "United Arab Emirates", "Arabian Standard Time"),
    ("Doha", "Qatar", "Arab Standard Time"),
    ("Amman", "Jordan", "Jordan Standard Time"),
    ("Damascus", "Syria", "Syria Standard Time"),
    ("Beirut", "Lebanon", "Middle East Standard Time"),
    ("Cairo", "Egypt", "Egypt Standard Time"),
    ("Casablanca", "Morocco", "Morocco Standard Time"),
    ("Algiers", "Algeria", "W. Central Africa Standard Time"),
    ("Istanbul", "Türkiye", "Turkey Standard Time"),
    ("Tehran", "Iran", "Iran Standard Time"),
    ("London", "United Kingdom", "GMT Standard Time"),
    ("Paris", "France", "Romance Standard Time"),
    ("Berlin", "Germany", "W. Europe Standard Time"),
    ("Rome", "Italy", "W. Europe Standard Time"),
    ("Madrid", "Spain", "Romance Standard Time"),
    ("Stockholm", "Sweden", "W. Europe Standard Time"),
    ("Athens", "Greece", "GTB Standard Time"),
    ("Moscow", "Russia", "Russian Standard Time"),
    ("Lagos", "Nigeria", "W. Central Africa Standard Time"),
    ("Nairobi", "Kenya", "E. Africa Standard Time"),
    ("Johannesburg", "South Africa", "South Africa Standard Time"),
    ("New York", "United States", "Eastern Standard Time"),
    ("Chicago", "United States", "Central Standard Time"),
    ("Denver", "United States", "Mountain Standard Time"),
    ("Los Angeles", "United States", "Pacific Standard Time"),
    ("Toronto", "Canada", "Eastern Standard Time"),
    ("Mexico City", "Mexico", "Central Standard Time (Mexico)"),
    ("São Paulo", "Brazil", "E. South America Standard Time"),
    ("Buenos Aires", "Argentina", "Argentina Standard Time"),
    ("Karachi", "Pakistan", "Pakistan Standard Time"),
    ("Delhi", "India", "India Standard Time"),
    ("Dhaka", "Bangladesh", "Bangladesh Standard Time"),
    ("Bangkok", "Thailand", "SE Asia Standard Time"),
    ("Jakarta", "Indonesia", "SE Asia Standard Time"),
    ("Kuala Lumpur", "Malaysia", "Singapore Standard Time"),
    ("Singapore", "Singapore", "Singapore Standard Time"),
    ("Beijing", "China", "China Standard Time"),
    ("Tokyo", "Japan", "Tokyo Standard Time"),
    ("Seoul", "South Korea", "Korea Standard Time"),
    ("Sydney", "Australia", "AUS Eastern Standard Time"),
    ("Auckland", "New Zealand", "New Zealand Standard Time"),
];

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    page: usize,
    cities: Vec<String>,
    timer: u64,
    focus: u64,
}

impl Default for Saved {
    fn default() -> Self {
        let cities = ["Baghdad", "London", "New York", "Tokyo"].map(str::to_owned).to_vec();
        Self { page: 0, cities, timer: 300, focus: 30 }
    }
}

#[derive(Default)]
struct Watch {
    /// Before the last start.
    passed: Duration,
    since: Option<Instant>,
    laps: Vec<Duration>,
}

impl Watch {
    fn total(&self) -> Duration {
        self.passed + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }
}

/// An alarm that is being changed.
struct Draft {
    alarm: Alarm,
    title: Field,
}

pub struct Clock {
    page: Cell<usize>,
    alarms: RefCell<Alarms>,
    draft: RefCell<Option<Draft>>,
    list: Scroll,
    /// How long the timer runs, in seconds.
    length: Cell<u64>,
    /// The rest of a timer that is paused.
    rest: Cell<Option<u64>>,
    watch: RefCell<Watch>,
    cities: RefCell<Vec<String>>,
    zones: RefCell<Vec<(String, DYNAMIC_TIME_ZONE_INFORMATION)>>,
    focus: Cell<u64>,
}

impl Clock {
    pub fn new() -> Self {
        let saved: Saved = app::load("clock");
        let alarms = if cfg!(test) { Alarms::default() } else { Alarms::load() };
        Self {
            page: Cell::new(saved.page.min(PAGES.len() - 1)),
            alarms: RefCell::new(alarms),
            draft: RefCell::default(),
            list: Scroll::default(),
            length: Cell::new(saved.timer.clamp(1, 359_999)),
            rest: Cell::default(),
            watch: RefCell::default(),
            cities: RefCell::new(saved.cities),
            zones: RefCell::default(),
            focus: Cell::new(saved.focus.clamp(5, 480)),
        }
    }

    fn change(&self, body: impl FnOnce(&mut Alarms)) {
        if cfg!(test) {
            return body(&mut self.alarms.borrow_mut());
        }
        // The bar may have changed it since.
        let mut alarms = Alarms::load();
        body(&mut alarms);
        if let Err(error) = alarms.save() {
            tracing::error!(%error, "could not save the alarms");
        }
        self.alarms.replace(alarms);
    }

    fn timer_end(&self) -> Option<u64> {
        self.alarms.borrow().due.iter().find(|due| due.kind == "timer").map(|due| due.at)
    }

    fn start_timer(&self, seconds: u64) {
        self.rest.set(None);
        self.change(|alarms| {
            alarms.due.retain(|due| due.kind != "timer");
            alarms.due.push(Due {
                id: new_id(),
                title: "Timer".into(),
                at: alarms::now() + seconds,
                kind: "timer".into(),
                sound: 5,
            });
        });
    }

    fn stop_timer(&self) {
        self.change(|alarms| alarms.due.retain(|due| due.kind != "timer"));
    }

    /// Draws often enough for what is on the page, and not at all when nothing moves.
    fn plan(&self, ui: Ui) {
        let interval = match self.page.get() {
            _ if ui.is_minimized() => 0,
            STOPWATCH if self.watch.borrow().since.is_some() => 33,
            STOPWATCH => 0,
            TIMER if self.timer_end().is_none() => 0,
            ALARMS => 20_000,
            _ => 1000,
        };
        if interval == 0 {
            ui.stop_timer(TICK);
        } else {
            ui.timer(TICK, interval);
        }
    }

    fn draw_alarms(&self, p: &mut P<'_>, area: Rect) {
        let head = rect(area.x, area.y, area.w, 36.0);
        p.label(head, "Alarms", theme::SUBTITLE, theme::text(), Align::Left);
        let add = rect(area.right() - 130.0, area.y, 130.0, 34.0);
        main_button(p, add, Some('\u{E710}'), "New alarm", Id::Act("new alarm"));
        let list = rect(area.x, area.y + 48.0, area.w, area.h - 48.0);
        let alarms = self.alarms.borrow();
        if alarms.alarms.is_empty() {
            return empty(
                p,
                list,
                '\u{EA8F}',
                "No alarms",
                "They ring even when this window is closed.",
            );
        }
        let now = alarms::now();
        let row = 92.0;
        self.list.draw(p, list, alarms.alarms.len() as f32 * row, "list", |p, top| {
            for (index, alarm) in alarms.alarms.iter().enumerate() {
                let card = rect(list.x, top + index as f32 * row, list.w - 12.0, row - 10.0);
                p.card(card, 18.0);
                p.button(card, 18.0, Id::Item("alarm", index));
                let color = if alarm.on { theme::text() } else { theme::faint() };
                let line = rect(card.x + 20.0, card.y + 10.0, card.w - 110.0, 38.0);
                p.label(
                    line,
                    &dates::clock(alarm.minute),
                    Type::display(28.0, 600),
                    color,
                    Align::Left,
                );
                let mut text = if alarm.title.is_empty() {
                    String::new()
                } else {
                    format!("{} · ", alarm.title)
                };
                text += &days_text(alarm.days);
                if alarm.on && alarm.next > now {
                    let minutes = (alarm.next - now).div_ceil(60);
                    text += &format!(" · in {}", span_text(minutes));
                }
                let line = rect(card.x + 20.0, card.y + 50.0, card.w - 110.0, 20.0);
                p.label(line, &text, theme::CAPTION, theme::muted(), Align::Left);
                let at = rect(card.right() - 76.0, card.y, 60.0, card.h);
                p.switch(at, alarm.on, Id::Item("on", index));
            }
        });
    }

    fn draw_draft(&self, p: &mut P<'_>, area: Rect, draft: &Draft) {
        let card = area.middle(area.w.min(430.0), 350.0);
        p.fill(area, 18.0, Color::rgb(0).alpha(0.45));
        p.zone(area, Id::Blank);
        p.fill(card, 24.0, theme::sheet().alpha(0.96));
        p.raised(card, 24.0, 0.7);
        let alarm = &draft.alarm;
        let line = rect(card.x + 24.0, card.y + 16.0, card.w - 48.0, 26.0);
        let title = if alarm.id == 0 { "New alarm" } else { "Change alarm" };
        p.label(line, title, theme::STRONG, theme::text(), Align::Left);
        let (hour, minute) = (alarm.minute / 60, alarm.minute % 60);
        let (middle, top) = (card.center().0, card.y + 56.0);
        for (index, value) in [hour, minute].into_iter().enumerate() {
            let place = rect(middle - 96.0 + index as f32 * 102.0, top, 90.0, 74.0);
            p.glass(place, 16.0, 0.5);
            let kind = Type::display(38.0, 600);
            p.zone(place, Id::Item("wheel", index));
            p.label(place, &format!("{value:02}"), kind, theme::text(), Align::Center);
            let step = if index == 0 { 0 } else { 2 };
            for (half, glyph) in [(0, '\u{E70E}'), (1, '\u{E70D}')] {
                let x = if index == 0 { place.x - 40.0 } else { place.right() + 8.0 };
                let at = rect(x, place.y + 4.0 + half as f32 * 34.0, 32.0, 32.0);
                button(p, at, Some(glyph), "", Id::Item("turn", step + half));
            }
        }
        p.label(
            rect(middle - 6.0, top, 12.0, 70.0),
            ":",
            Type::display(34.0, 600),
            theme::muted(),
            Align::Center,
        );
        let row = rect(card.x + 24.0, card.y + 144.0, card.w - 48.0, 36.0);
        let width = row.w / 7.0;
        for (index, name) in DAYS.into_iter().enumerate() {
            let place = rect(row.x + index as f32 * width, row.y, width, 34.0).inset(3.0, 0.0);
            let on = alarm.days >> index & 1 != 0;
            p.raised(place, 12.0, 0.35);
            let light = p.spring(("day", index), f32::from(on), Feel::SMOOTH);
            p.tinted_glass(place, 12.0, theme::accent().alpha(0.7), light);
            p.button(place, 12.0, Id::Item("day", index));
            let color = theme::text_on(theme::accent(), light);
            p.label(place, name, theme::CAPTION_STRONG, color, Align::Center);
        }
        let row = rect(card.x + 24.0, card.y + 194.0, card.w - 48.0, 36.0);
        app::field(p, row, &draft.title, "Name", true, Id::Act("alarm name"));
        let row = rect(card.x + 24.0, card.y + 244.0, card.w / 2.0 - 30.0, 34.0);
        let sound = format!("Sound {}", alarm.sound);
        button(p, row, Some('\u{E8D6}'), &sound, Id::Act("alarm sound"));
        let snooze = format!("Snooze {} min", alarm.snooze);
        button(
            p,
            row.offset(row.w + 12.0, 0.0),
            Some('\u{E916}'),
            &snooze,
            Id::Act("alarm snooze"),
        );
        let bottom = card.bottom() - 52.0;
        main_button(
            p,
            rect(card.right() - 124.0, bottom, 100.0, 34.0),
            None,
            "Save",
            Id::Act("save alarm"),
        );
        button(
            p,
            rect(card.right() - 232.0, bottom, 100.0, 34.0),
            None,
            "Cancel",
            Id::Act("cancel alarm"),
        );
        if alarm.id != 0 {
            button(
                p,
                rect(card.x + 24.0, bottom, 90.0, 34.0),
                Some('\u{E74D}'),
                "Delete",
                Id::Act("delete alarm"),
            );
        }
    }

    fn draw_timer(&self, p: &mut P<'_>, area: Rect) {
        let end = self.timer_end();
        let now = alarms::now();
        let left = end.map(|end| end.saturating_sub(now)).or(self.rest.get());
        let length = self.length.get();
        let size = (area.h - 130.0).min(area.w - 40.0).clamp(140.0, 300.0);
        let ring = rect(area.center().0 - size / 2.0, area.y + 10.0, size, size);
        let share = left.map_or(1.0, |left| left as f32 / length.max(1) as f32);
        let share = p.spring("share", share, Feel::SMOOTH);
        draw_ring(p, ring, share, if end.is_some() { theme::accent() } else { IDLE });
        let text = time_text(left.unwrap_or(length));
        let kind = Type::display(size * 0.18, 600);
        p.label(ring, &text, kind, theme::text(), Align::Center);
        if left.is_none() {
            // Hours, minutes and seconds, up and down.
            for (index, name) in ["h", "min", "s"].into_iter().enumerate() {
                let x = ring.center().0 - 84.0 + index as f32 * 60.0;
                for (half, y) in
                    [(0, ring.center().1 - size * 0.27), (1, ring.center().1 + size * 0.15)]
                {
                    let at = rect(x, y, 48.0, 28.0);
                    p.button(at, 12.0, Id::Item("length", index * 2 + half));
                    let glyph = if half == 0 { '\u{E70E}' } else { '\u{E70D}' };
                    let sign = rect(at.x, at.y, 24.0, at.h);
                    p.glyph(sign, glyph, 9.0, theme::muted());
                    p.label(at.skip_left(22.0), name, theme::CAPTION, theme::muted(), Align::Left);
                }
            }
        } else if let Some(end) = end {
            let line = rect(ring.x, ring.center().1 + size * 0.15, ring.w, 20.0);
            let minute = (end % 86_400 / 60) as u32;
            let text = format!("until {}", dates::clock(minute));
            p.label(line, &text, theme::CAPTION, theme::muted(), Align::Center);
        }
        let row = rect(area.center().0 - 110.0, ring.bottom() + 16.0, 220.0, 38.0);
        match (end.is_some(), left.is_some()) {
            (true, _) => {
                button(p, Rect { w: 104.0, ..row }, Some('\u{E769}'), "Pause", Id::Act("pause"));
                button(
                    p,
                    Rect { w: 104.0, ..row.offset(116.0, 0.0) },
                    Some('\u{E71A}'),
                    "Stop",
                    Id::Act("stop"),
                );
            }
            (_, true) => {
                main_button(
                    p,
                    Rect { w: 104.0, ..row },
                    Some('\u{E768}'),
                    "Go on",
                    Id::Act("start"),
                );
                button(
                    p,
                    Rect { w: 104.0, ..row.offset(116.0, 0.0) },
                    Some('\u{E71A}'),
                    "Stop",
                    Id::Act("stop"),
                );
            }
            _ => {
                main_button(p, row.middle(130.0, 38.0), Some('\u{E768}'), "Start", Id::Act("start"))
            }
        }
        let width = area.w.min(480.0) / PRESETS.len() as f32;
        let first = area.center().0 - width * PRESETS.len() as f32 / 2.0;
        for (index, seconds) in PRESETS.into_iter().enumerate() {
            let place = rect(first + index as f32 * width, row.bottom() + 14.0, width, 32.0)
                .inset(4.0, 0.0);
            button(p, place, None, &span_text(seconds / 60), Id::Item("preset", index));
        }
    }

    fn draw_stopwatch(&self, p: &mut P<'_>, area: Rect) {
        let watch = self.watch.borrow();
        let total = watch.total();
        let line = rect(area.x, area.y + 10.0, area.w, 84.0);
        p.label(line, &exact(total), Type::display(58.0, 600), theme::text(), Align::Center);
        let running = watch.since.is_some();
        let row = rect(area.center().0 - 114.0, area.y + 104.0, 228.0, 38.0);
        let first = Rect { w: 108.0, ..row };
        let second = first.offset(120.0, 0.0);
        if running {
            button(p, first, Some('\u{E769}'), "Pause", Id::Act("watch"));
            main_button(p, second, Some('\u{E7C1}'), "Lap", Id::Act("lap"));
        } else {
            let text = if total.is_zero() { "Start" } else { "Go on" };
            main_button(p, first, Some('\u{E768}'), text, Id::Act("watch"));
            button(p, second, Some('\u{E777}'), "Reset", Id::Act("reset"));
        }
        let list = rect(area.x, area.y + 162.0, area.w, area.h - 162.0)
            .middle(area.w.min(460.0), area.h - 162.0);
        let laps = &watch.laps;
        let lengths: Vec<Duration> = laps
            .iter()
            .enumerate()
            .map(|(i, lap)| *lap - if i > 0 { laps[i - 1] } else { Duration::ZERO })
            .collect();
        let (best, worst) = (lengths.iter().min(), lengths.iter().max());
        self.list.draw(p, list, laps.len() as f32 * 38.0, "list", |p, top| {
            for (place, index) in (0..laps.len()).rev().enumerate() {
                let row = rect(list.x, top + place as f32 * 38.0, list.w - 12.0, 34.0);
                p.raised(row, 12.0, 0.3);
                let inner = row.inset(16.0, 0.0);
                p.label(
                    inner,
                    &format!("Lap {}", index + 1),
                    theme::BODY,
                    theme::muted(),
                    Align::Left,
                );
                let color = match () {
                    () if laps.len() < 3 => theme::text(),
                    () if Some(&lengths[index]) == best => theme::good(),
                    () if Some(&lengths[index]) == worst => theme::attention(),
                    () => theme::text(),
                };
                p.label(inner, &exact(lengths[index]), theme::STRONG, color, Align::Center);
                p.label(inner, &exact(laps[index]), theme::BODY, theme::muted(), Align::Right);
            }
        });
    }

    fn draw_world(&self, p: &mut P<'_>, area: Rect) {
        let head = rect(area.x, area.y, area.w, 36.0);
        p.label(head, "World clock", theme::SUBTITLE, theme::text(), Align::Left);
        let add = rect(area.right() - 120.0, area.y, 120.0, 34.0);
        main_button(p, add, Some('\u{E710}'), "Add city", Id::Act("add city"));
        let list = rect(area.x, area.y + 48.0, area.w, area.h - 48.0);
        let cities = self.cities.borrow();
        let columns = (list.w / 230.0).floor().max(1.0) as usize;
        let (w, h) = ((list.w - 12.0) / columns as f32, 108.0);
        // SAFETY: no arguments.
        let (utc, local) = unsafe { (GetSystemTime(), GetLocalTime()) };
        let here = moment(&local);
        let rows = cities.len().div_ceil(columns);
        self.list.draw(p, list, rows as f32 * h, "list", |p, top| {
            for (index, city) in cities.iter().enumerate() {
                let card = rect(
                    list.x + (index % columns) as f32 * w,
                    top + (index / columns) as f32 * h,
                    w,
                    h,
                )
                .inset(5.0, 5.0);
                p.card(card, 18.0);
                let Some(&(_, country, zone)) = CITIES.iter().find(|known| known.0 == city) else {
                    continue;
                };
                let there = self.time_in(zone, &utc).unwrap_or(local);
                let text = dates::clock(u32::from(there.wHour) * 60 + u32::from(there.wMinute));
                let line = rect(card.x + 18.0, card.y + 10.0, card.w - 36.0, 22.0);
                p.label(line, city, theme::STRONG, theme::text(), Align::Left);
                let line = line.offset(0.0, 22.0);
                p.label(
                    Rect { h: 34.0, ..line },
                    &text,
                    Type::display(24.0, 600),
                    theme::text(),
                    Align::Left,
                );
                let ahead = (moment(&there) - here).div_euclid(60);
                let ahead = (ahead as f32 / 15.0).round() as i64 * 15;
                let when =
                    match Date::new(there.wYear.into(), there.wMonth.into(), there.wDay.into()).0
                        - Date::new(local.wYear.into(), local.wMonth.into(), local.wDay.into()).0
                    {
                        0 => "today",
                        1.. => "tomorrow",
                        _ => "yesterday",
                    };
                let text = match ahead {
                    0 => format!("{country} · same time"),
                    _ => {
                        let hours = ahead as f32 / 60.0;
                        format!("{country} · {when}, {hours:+} h")
                    }
                };
                let line = rect(card.x + 18.0, card.y + 68.0, card.w - 36.0, 18.0);
                p.label(line, &text, theme::CAPTION, theme::muted(), Align::Left);
                let away = rect(card.right() - 34.0, card.y + 6.0, 28.0, 28.0);
                p.button(away, 12.0, Id::Item("remove city", index));
                p.glyph(away, '\u{E711}', 10.0, theme::faint());
            }
        });
    }

    fn time_in(&self, zone: &str, utc: &SYSTEMTIME) -> Option<SYSTEMTIME> {
        if self.zones.borrow().is_empty() {
            self.zones.replace(zones());
        }
        let zones = self.zones.borrow();
        let (_, zone) = zones.iter().find(|(name, _)| name == zone)?;
        let mut there = SYSTEMTIME::default();
        // SAFETY: all pointers are valid for the call.
        unsafe { SystemTimeToTzSpecificLocalTimeEx(Some(zone), utc, &mut there) }.ok()?;
        Some(there)
    }

    fn draw_focus(&self, p: &mut P<'_>, area: Rect) {
        let left = if cfg!(test) { None } else { focus::until() };
        let size = (area.h - 150.0).min(area.w - 40.0).clamp(140.0, 280.0);
        let ring = rect(area.center().0 - size / 2.0, area.y + 10.0, size, size);
        let minutes = self.focus.get();
        let share = left.map_or(1.0, |left| left as f32 / (minutes * 60) as f32);
        draw_ring(p, ring, share.min(1.0), if left.is_some() { theme::good() } else { IDLE });
        let text = left.map_or_else(|| span_text(minutes), time_text);
        p.label(ring, &text, Type::display(size * 0.15, 600), theme::text(), Align::Center);
        let row = rect(area.center().0 - 65.0, ring.bottom() + 16.0, 130.0, 38.0);
        if left.is_some() {
            button(p, row, Some('\u{E71A}'), "End now", Id::Act("end focus"));
        } else {
            for (index, glyph) in ['\u{E738}', '\u{E710}'].into_iter().enumerate() {
                let x = ring.center().0 + (index as f32 * 2.0 - 1.0) * size * 0.32 - 17.0;
                button(
                    p,
                    rect(x, ring.center().1 - 17.0, 34.0, 34.0),
                    Some(glyph),
                    "",
                    Id::Item("focus", index),
                );
            }
            main_button(p, row, Some('\u{E768}'), "Start", Id::Act("start focus"));
        }
        let line = rect(area.x + 20.0, row.bottom() + 12.0, area.w - 40.0, 40.0);
        let text = "Nothing pops up and no button flashes until the time is over.";
        p.paragraph(line, text, theme::CAPTION, theme::muted(), Align::Center, 2);
    }

    fn save_draft(&self) {
        let Some(Draft { mut alarm, title }) = self.draft.take() else { return };
        alarm.title = title.text().trim().to_owned();
        alarm.on = true;
        alarm.plan(alarms::now());
        self.change(|all| match all.alarms.iter_mut().find(|known| known.id == alarm.id) {
            Some(known) => *known = alarm,
            None => {
                alarm.id = new_id();
                all.alarms.push(alarm);
                all.alarms.sort_by_key(|alarm| alarm.minute);
            }
        });
        silence();
    }

    fn turn(&self, index: usize, by: i32) {
        let mut draft = self.draft.borrow_mut();
        let Some(draft) = &mut *draft else { return };
        let minute = draft.alarm.minute as i32;
        draft.alarm.minute = if index == 0 {
            (minute + by * 60).rem_euclid(1440)
        } else {
            // The hour stays.
            minute / 60 * 60 + (minute % 60 + by).rem_euclid(60)
        } as u32;
    }

    fn click(&self, ui: Ui, id: Id) {
        match id {
            Id::Item("page", index) => {
                self.page.set(index);
                self.draft.take();
                self.list.to(0.0);
            }
            Id::Act("new alarm") => {
                let draft = Draft { alarm: Alarm::default(), title: Field::default() };
                self.draft.replace(Some(draft));
            }
            Id::Item("alarm", index) => {
                let alarm = self.alarms.borrow().alarms.get(index).cloned();
                self.draft.replace(alarm.map(|alarm| {
                    let title = Field::default();
                    title.set(&alarm.title);
                    Draft { alarm, title }
                }));
            }
            Id::Item("on", index) => {
                let id = self.alarms.borrow().alarms.get(index).map(|alarm| alarm.id);
                self.change(|all| {
                    if let Some(alarm) = all.alarms.iter_mut().find(|alarm| Some(alarm.id) == id) {
                        alarm.on = !alarm.on;
                        alarm.plan(alarms::now());
                    }
                });
            }
            Id::Item("turn", index) => self.turn(index / 2, if index % 2 == 0 { 1 } else { -1 }),
            Id::Item("day", index) => {
                if let Some(draft) = &mut *self.draft.borrow_mut() {
                    draft.alarm.days ^= 1 << index;
                }
            }
            Id::Act("alarm sound") => {
                let items = (1..=10).map(|n| Item::new(n, format!("Sound {n}"))).collect();
                if let Some(sound) = menu::show(items, cursor(), false) {
                    if let Some(draft) = &mut *self.draft.borrow_mut() {
                        draft.alarm.sound = sound as u8;
                    }
                    play(sound as u8, false);
                }
            }
            Id::Act("alarm snooze") => {
                let items =
                    [5, 10, 15, 20, 30, 60].map(|n| Item::new(n, format!("{n} minutes"))).to_vec();
                if let Some(snooze) = menu::show(items, cursor(), false)
                    && let Some(draft) = &mut *self.draft.borrow_mut()
                {
                    draft.alarm.snooze = snooze;
                }
            }
            Id::Act("save alarm") => self.save_draft(),
            Id::Act("cancel alarm") => {
                self.draft.take();
                silence();
            }
            Id::Act("delete alarm") => {
                let id = self.draft.take().map(|draft| draft.alarm.id);
                self.change(|all| all.alarms.retain(|alarm| Some(alarm.id) != id));
                silence();
            }
            Id::Item("length", index) => {
                let unit = [3600, 60, 1][index / 2];
                let old = self.length.get();
                let new = if index % 2 == 0 { old + unit } else { old.saturating_sub(unit) };
                self.length.set(new.clamp(1, 359_999));
            }
            Id::Item("preset", index) => {
                self.length.set(PRESETS[index]);
                self.start_timer(PRESETS[index]);
            }
            Id::Act("start") => self.start_timer(self.rest.get().unwrap_or(self.length.get())),
            Id::Act("pause") => {
                self.rest.set(self.timer_end().map(|end| end.saturating_sub(alarms::now()).max(1)));
                self.stop_timer();
            }
            Id::Act("stop") => {
                self.rest.set(None);
                self.stop_timer();
            }
            Id::Act("watch") => self.toggle_watch(),
            Id::Act("lap") => {
                let mut watch = self.watch.borrow_mut();
                let total = watch.total();
                watch.laps.push(total);
            }
            Id::Act("reset") => _ = self.watch.take(),
            Id::Act("add city") => {
                let items = {
                    let known = self.cities.borrow();
                    let item = |(index, city): (usize, &(&str, &str, &str))| {
                        (!known.iter().any(|name| name == city.0))
                            .then(|| Item::new(index as u32 + 1, city.0).hint(city.1))
                    };
                    CITIES.iter().enumerate().filter_map(item).collect()
                };
                if let Some(index) = menu::show(items, cursor(), false) {
                    self.cities.borrow_mut().push(CITIES[index as usize - 1].0.to_owned());
                }
            }
            Id::Item("remove city", index) => _ = self.cities.borrow_mut().remove(index),
            Id::Item("focus", index) => {
                let step = if index == 0 { -5 } else { 5 };
                let new = self.focus.get().saturating_add_signed(step);
                self.focus.set(new.clamp(5, 480));
            }
            Id::Act("start focus") => {
                if let Err(error) = focus::start(self.focus.get() * 60) {
                    tracing::error!(%error, "could not start the session");
                }
            }
            Id::Act("end focus") => {
                if let Err(error) = focus::end() {
                    tracing::error!(%error, "could not end the session");
                }
            }
            _ => {}
        }
        self.plan(ui);
    }

    fn toggle_watch(&self) {
        let mut watch = self.watch.borrow_mut();
        watch.passed = watch.total();
        watch.since = if watch.since.is_some() { None } else { Some(Instant::now()) };
    }
}

fn new_id() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |time| time.as_micros() as u64)
}

pub fn days_text(days: u8) -> String {
    match days {
        0 => "Once".into(),
        127 => "Every day".into(),
        0b0011_1110 => "Monday to Friday".into(),
        0b0100_0001 => "Weekends".into(),
        _ => {
            let names = DAYS.iter().enumerate().filter(|(index, _)| days >> index & 1 != 0);
            names.map(|(_, name)| *name).collect::<Vec<_>>().join(", ")
        }
    }
}

fn span_text(minutes: u64) -> String {
    match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
        (0, 0, minutes) => format!("{minutes} min"),
        (0, hours, 0) => format!("{hours} h"),
        (0, hours, minutes) => format!("{hours} h {minutes} min"),
        (days, hours, _) => format!("{days} d {hours} h"),
    }
}

/// With hundredths.
fn exact(time: Duration) -> String {
    format!("{}.{:02}", time_text(time.as_secs()), time.subsec_millis() / 10)
}

fn moment(time: &SYSTEMTIME) -> i64 {
    Date::new(time.wYear.into(), time.wMonth.into(), time.wDay.into()).0 * 86_400
        + i64::from(time.wHour) * 3600
        + i64::from(time.wMinute) * 60
        + i64::from(time.wSecond)
}

fn zones() -> Vec<(String, DYNAMIC_TIME_ZONE_INFORMATION)> {
    let mut zones = Vec::new();
    for index in 0..1000 {
        let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
        // SAFETY: `zone` is a valid out-pointer. Ends with an error after the last one.
        if unsafe { EnumDynamicTimeZoneInformation(index, &mut zone) } != 0 {
            break;
        }
        let end = zone.TimeZoneKeyName.iter().position(|unit| *unit == 0).unwrap_or(0);
        zones.push((String::from_utf16_lossy(&zone.TimeZoneKeyName[..end]), zone));
    }
    zones
}

/// A ring that is filled clockwise from the top.
pub fn draw_ring(p: &mut P<'_>, area: Rect, share: f32, color: Color) {
    let (x, y) = area.center();
    let radius = area.w.min(area.h) / 2.0 - 8.0;
    const PARTS: usize = 120;
    let at = |part: usize| {
        let angle = part as f32 / PARTS as f32 * std::f32::consts::TAU;
        (x + angle.sin() * radius, y - angle.cos() * radius)
    };
    let full = (share.clamp(0.0, 1.0) * PARTS as f32).round() as usize;
    for part in 0..PARTS {
        if part >= full {
            p.line(at(part), at(part + 1), 5.0, Color::rgb(0x3f444d));
        }
    }
    for part in 0..full {
        p.line(at(part), at(part + 1), 8.0, color);
    }
}

/// One of the alarm sounds of Windows.
pub fn play(sound: u8, again_and_again: bool) {
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let file = format!(r"{windows}\Media\Alarm{:02}.wav", sound.clamp(1, 10));
    let mut flags = SND_FILENAME | SND_ASYNC | SND_NODEFAULT;
    if again_and_again {
        flags |= SND_LOOP;
    }
    // SAFETY: the string is copied before the call returns.
    if !unsafe { PlaySoundW(&HSTRING::from(file), None, flags) }.as_bool() {
        tracing::warn!("could not play the sound");
    }
}

pub fn silence() {
    // SAFETY: a null name stops what is playing.
    let _ = unsafe { PlaySoundW(PCWSTR::null(), None, SND_ASYNC) };
}

impl App for Clock {
    fn size(&self) -> (f32, f32) {
        (740.0, 560.0)
    }

    fn opened(&self, ui: Ui) {
        self.plan(ui);
    }

    fn arguments(&self, ui: Ui, words: Vec<String>) {
        let page = words.first().and_then(|word| {
            PAGES.iter().position(|(name, _)| name.to_lowercase().starts_with(&word.to_lowercase()))
        });
        if let Some(page) = page {
            self.page.set(page);
        }
        self.plan(ui);
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        let page = self.page.get();
        let whole = area;
        let area = area.inset(10.0, 10.0);
        let wide = area.w > 520.0;
        let side = if wide { 150.0 } else { 46.0 };
        for (index, (name, glyph)) in PAGES.into_iter().enumerate() {
            let row = rect(area.x, area.y + index as f32 * 42.0, side, 38.0);
            side_row(
                p,
                row,
                glyph,
                if wide { name } else { "" },
                index == page,
                Id::Item("page", index),
            );
        }
        let place = area.skip_left(side + 14.0);
        let new = p.spring_from(("enter", page), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
        p.faded(0.2 + 0.8 * new, |p| match page {
            ALARMS => self.draw_alarms(p, place),
            TIMER => self.draw_timer(p, place),
            STOPWATCH => self.draw_stopwatch(p, place),
            WORLD => self.draw_world(p, place),
            _ => self.draw_focus(p, place),
        });
        if let Some(draft) = &*self.draft.borrow() {
            self.draw_draft(p, whole, draft);
        }
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        match input {
            Input::Click { id, button: Button::Left, .. } => self.click(ui, id),
            Input::Move { held: Some(Id::Act("list")), at } => self.list.drag(at.1),
            Input::Wheel { over: Some(Id::Item("wheel", index)), notches, .. } => {
                self.turn(index, notches.signum() as i32);
            }
            Input::Wheel { notches, .. } => self.list.wheel(notches),
            _ => return,
        }
        ui.repaint();
    }

    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        if self.draft.borrow().is_some() {
            match key {
                VK_ESCAPE => self.click(ui, Id::Act("cancel alarm")),
                VK_RETURN => self.save_draft(),
                _ => {
                    let draft = self.draft.borrow();
                    return draft.as_ref().is_some_and(|d| d.title.key(key) != Reaction::Ignored);
                }
            }
            return true;
        }
        if key == VK_SPACE && self.page.get() == STOPWATCH {
            self.toggle_watch();
            self.plan(ui);
            return true;
        }
        false
    }

    fn character(&self, _: Ui, unit: u16) -> bool {
        self.draft.borrow().as_ref().is_some_and(|draft| draft.title.character(unit))
    }

    fn timer(&self, ui: Ui, _: usize) {
        if self.page.get() != STOPWATCH && !cfg!(test) {
            let alarms = Alarms::load();
            self.alarms.replace(alarms);
        }
        self.plan(ui);
        ui.repaint();
    }

    fn minimized(&self, ui: Ui, _: bool) {
        self.plan(ui);
    }

    fn closing(&self, ui: Ui) -> bool {
        silence();
        app::save(
            "clock",
            &Saved {
                page: self.page.get(),
                cities: self.cities.borrow().clone(),
                timer: self.length.get(),
                focus: self.focus.get(),
            },
        );
        app::remember_place("clock", ui);
        true
    }
}

/// The card that rings. `rs-apps clock --ring kind sound id title`
pub struct Ring {
    due: Due,
    snooze: u32,
}

impl Ring {
    pub fn new(words: &[String]) -> Self {
        let word = |index: usize| words.get(index).cloned().unwrap_or_default();
        let id = word(2).parse().unwrap_or(0);
        let alarms = Alarms::load();
        let snooze = alarms.alarms.iter().find(|alarm| alarm.id == id).map_or(10, |a| a.snooze);
        let sound = word(1).parse().unwrap_or(1);
        Self { due: Due { id, title: word(3), at: 0, kind: word(0), sound }, snooze }
    }

    fn end(&self, ui: Ui, again: bool) {
        silence();
        if again {
            let due = Due {
                at: alarms::now() + u64::from(self.snooze) * 60,
                kind: "snooze".into(),
                ..self.due.clone()
            };
            if let Err(error) = Alarms::change(|alarms| alarms.due.push(due)) {
                tracing::error!(%error, "could not snooze");
            }
        }
        ui.close();
    }
}

impl App for Ring {
    fn size(&self) -> (f32, f32) {
        (400.0, 232.0)
    }

    fn opened(&self, ui: Ui) {
        play(self.due.sound, self.due.kind != "task");
        // Nobody is there.
        ui.timer(TICK, 5 * 60_000);
    }

    fn timer(&self, ui: Ui, _: usize) {
        self.end(ui, false);
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        let (glyph, name) = match self.due.kind.as_str() {
            "timer" => ('\u{E916}', "The time is over"),
            "task" => ('\u{E73A}', "Reminder"),
            _ => ('\u{EA8F}', "Alarm"),
        };
        let beat = rect(area.x + 22.0, area.y + 20.0, 54.0, 54.0);
        p.tinted_glass(beat, 27.0, theme::accent().alpha(0.8), 1.0);
        p.glyph(beat, glyph, 24.0, theme::on_accent());
        let title = if self.due.title.is_empty() || self.due.kind == "timer" {
            name
        } else {
            &self.due.title
        };
        let line = rect(area.x + 92.0, area.y + 18.0, area.w - 112.0, 32.0);
        p.label(line, title, theme::SUBTITLE, theme::text(), Align::Left);
        let now = dates::now().1 / 60;
        p.label(
            line.offset(0.0, 28.0),
            &dates::clock(now),
            theme::BODY,
            theme::muted(),
            Align::Left,
        );
        let y = area.bottom() - 56.0;
        let half = (area.w - 52.0) / 2.0;
        let text = format!("Again in {} min", self.snooze);
        button(p, rect(area.x + 20.0, y, half, 38.0), Some('\u{E916}'), &text, Id::Act("again"));
        let stop = rect(area.x + 32.0 + half, y, half, 38.0);
        main_button(p, stop, Some('\u{E73E}'), "Dismiss", Id::Act("dismiss"));
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        if let Input::Click { id, button: Button::Left, .. } = input {
            match id {
                Id::Act("again") => self.end(ui, true),
                Id::Act("dismiss") => self.end(ui, false),
                _ => {}
            }
        }
    }

    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        let known = matches!(key, VK_ESCAPE | VK_RETURN | VK_SPACE);
        if known {
            self.end(ui, key == VK_SPACE);
        }
        known
    }

    fn closing(&self, _: Ui) -> bool {
        silence();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_for_times() {
        assert_eq!(days_text(0b0011_1110), "Monday to Friday");
        assert_eq!(days_text(0b0000_0101), "Sun, Tue");
        assert_eq!(span_text(95), "1 h 35 min");
        assert_eq!(exact(Duration::from_millis(61_230)), "1:01.23");
    }

    #[test]
    fn every_city_has_a_time_zone() {
        let clock = Clock::new();
        // SAFETY: no arguments.
        let utc = unsafe { GetSystemTime() };
        for (city, _, zone) in CITIES {
            assert!(clock.time_in(zone, &utc).is_some(), "{city}");
        }
        let baghdad = clock.time_in("Arabic Standard Time", &utc).unwrap();
        assert_eq!(moment(&baghdad) - moment(&utc), 3 * 3600);
    }

    #[test]
    fn every_page_can_be_drawn() {
        for (page, (name, _)) in PAGES.iter().enumerate() {
            let clock = Clock::new();
            clock.page.set(page);
            clock.change(|all| {
                all.alarms.push(Alarm {
                    id: 1,
                    title: "Work".into(),
                    days: 0b0011_1110,
                    ..Default::default()
                });
                all.alarms.push(Alarm { id: 2, minute: 600, on: false, ..Default::default() });
                all.alarms[0].plan(alarms::now());
            });
            clock.watch.borrow_mut().laps =
                [12.3, 30.0, 41.2, 60.5].map(Duration::from_secs_f64).to_vec();
            app::picture(clock, &format!("clock-{name}"), (740.0, 560.0), 1.0);
        }
        let clock = Clock::new();
        clock.draft.replace(Some(Draft {
            alarm: Alarm { days: 9, ..Default::default() },
            title: Field::default(),
        }));
        app::picture(clock, "clock-draft", (740.0, 560.0), 1.0);
        let words = ["alarm", "1", "0", "Wake up"].map(str::to_owned);
        app::picture(Ring::new(&words), "clock-ring", (400.0, 232.0), 1.0);
    }
}
