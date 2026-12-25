//! The weather of the cities the user has chosen, from open-meteo.com.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use anyhow::{Context, Result};
use rs_ui::{
    emoji,
    field::{Field, Reaction},
    geometry::{Rect, rect},
    image::Icon,
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::Align,
    text::Type,
    theme,
    view::{Button, Input},
};
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_F5, VK_RETURN};

use crate::{
    app::{self, App, Id, Mailbox, P, Scroll, Ui, button, empty},
    dates::{self, Date},
    http,
    json::Json,
};

/// Nothing new comes sooner.
const FRESH: u64 = 30 * 60;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct City {
    pub name: String,
    pub region: String,
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hour {
    /// `2026-12-25T14:00`
    time: String,
    pub degrees: f64,
    code: u32,
    rain: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Day {
    date: String,
    code: u32,
    pub high: f64,
    pub low: f64,
    rain: f64,
    sunrise: String,
    sunset: String,
    ultraviolet: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Forecast {
    /// When it was fetched, in seconds of the local clock.
    pub at: u64,
    pub degrees: f64,
    pub feels: f64,
    pub humidity: f64,
    pub wind: f64,
    pub pressure: f64,
    pub code: u32,
    pub day: bool,
    pub hours: Vec<Hour>,
    pub days: Vec<Day>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    cities: Vec<City>,
    fahrenheit: bool,
    /// By the place of the city in the list.
    known: Vec<Forecast>,
}

/// What a number of the weather services means, and its picture.
fn meaning(code: u32, day: bool) -> (&'static str, &'static str) {
    match code {
        0 if day => ("Clear", "☀️"),
        0 => ("Clear", "🌙"),
        1 if day => ("Mostly clear", "🌤️"),
        1 => ("Mostly clear", "🌙"),
        2 if day => ("Partly cloudy", "⛅"),
        2 => ("Partly cloudy", "☁️"),
        3 => ("Cloudy", "☁️"),
        45 | 48 => ("Fog", "🌫️"),
        51..=57 => ("Drizzle", "🌦️"),
        61..=65 => ("Rain", "🌧️"),
        66 | 67 => ("Freezing rain", "🌧️"),
        71..=77 => ("Snow", "🌨️"),
        80..=82 => ("Showers", "🌦️"),
        85 | 86 => ("Snow showers", "🌨️"),
        95..=99 => ("Thunderstorm", "⛈️"),
        _ => ("Unknown", "🌡️"),
    }
}

impl Forecast {
    pub fn meaning(&self) -> (&'static str, &'static str) {
        meaning(self.code, self.day)
    }

    fn parse(json: &Json, at: u64) -> Option<Self> {
        let now = json.get("current");
        let value = |name: &str| now.get(name).number();
        let row = |part: &str, name: &str, index: usize| {
            json.get(part).get(name).list().get(index).cloned().unwrap_or_default()
        };
        let hours = (0..json.get("hourly").get("time").list().len()).map(|index| Hour {
            time: row("hourly", "time", index).text().to_owned(),
            degrees: row("hourly", "temperature_2m", index).number().unwrap_or(0.0),
            code: row("hourly", "weather_code", index).number().unwrap_or(0.0) as u32,
            rain: row("hourly", "precipitation_probability", index).number().unwrap_or(0.0),
        });
        let start = now.get("time").text().get(..13).unwrap_or_default().to_owned();
        let days = (0..json.get("daily").get("time").list().len()).map(|index| Day {
            date: row("daily", "time", index).text().to_owned(),
            code: row("daily", "weather_code", index).number().unwrap_or(0.0) as u32,
            high: row("daily", "temperature_2m_max", index).number().unwrap_or(0.0),
            low: row("daily", "temperature_2m_min", index).number().unwrap_or(0.0),
            rain: row("daily", "precipitation_probability_max", index).number().unwrap_or(0.0),
            sunrise: row("daily", "sunrise", index).text().to_owned(),
            sunset: row("daily", "sunset", index).text().to_owned(),
            ultraviolet: row("daily", "uv_index_max", index).number().unwrap_or(0.0),
        });
        Some(Self {
            at,
            degrees: value("temperature_2m")?,
            feels: value("apparent_temperature").unwrap_or(0.0),
            humidity: value("relative_humidity_2m").unwrap_or(0.0),
            wind: value("wind_speed_10m").unwrap_or(0.0),
            pressure: value("pressure_msl").unwrap_or(0.0),
            code: value("weather_code").unwrap_or(0.0) as u32,
            day: value("is_day") != Some(0.0),
            hours: hours
                .filter(|hour| hour.time.get(..13).unwrap_or_default() >= start.as_str())
                .take(26)
                .collect(),
            days: days.collect(),
        })
    }
}

fn fetch(city: &City) -> Result<Forecast> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.3}&longitude={:.3}\
         &current=temperature_2m,relative_humidity_2m,apparent_temperature,is_day,weather_code,\
         wind_speed_10m,pressure_msl&hourly=temperature_2m,weather_code,precipitation_probability\
         &daily=weather_code,temperature_2m_max,temperature_2m_min,sunrise,sunset,\
         precipitation_probability_max,uv_index_max&timezone=auto&forecast_days=10",
        city.latitude, city.longitude
    );
    let json = Json::parse(&http::text(&url)?).context("not an answer")?;
    Forecast::parse(&json, rs_ipc::alarms::now()).context("no weather in the answer")
}

fn search(name: &str) -> Result<Vec<City>> {
    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=8&language=en",
        http::escape(name)
    );
    let json = Json::parse(&http::text(&url)?).context("not an answer")?;
    let cities = json.get("results").list().iter().filter_map(|city| {
        let parts = [city.get("admin1").text(), city.get("country").text()];
        Some(City {
            name: city.get("name").text().to_owned(),
            region: parts
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
            latitude: city.get("latitude").number()?,
            longitude: city.get("longitude").number()?,
        })
    });
    Ok(cities.collect())
}

/// The first city and what is known about it, for the widgets. Fetches if it is old.
pub fn first() -> Option<(City, Forecast, bool)> {
    let mut saved: Saved = app::load("weather");
    let city = saved.cities.first()?.clone();
    let known = saved.known.first().cloned().unwrap_or_default();
    if rs_ipc::alarms::now().saturating_sub(known.at) < FRESH {
        return Some((city, known, saved.fahrenheit));
    }
    match fetch(&city) {
        Ok(forecast) => {
            saved.known.resize(saved.cities.len(), Forecast::default());
            saved.known[0] = forecast.clone();
            app::save("weather", &saved);
            Some((city, forecast, saved.fahrenheit))
        }
        Err(error) => {
            tracing::warn!("no weather: {error:#}");
            (known.at > 0).then_some((city, known, saved.fahrenheit))
        }
    }
}

pub fn degrees(celsius: f64, fahrenheit: bool) -> String {
    let value = if fahrenheit { celsius * 1.8 + 32.0 } else { celsius };
    // Never "-0".
    format!("{}°", value.round() as i64)
}

/// Colored pictures, drawn once.
#[derive(Default)]
pub struct Pictures(RefCell<HashMap<&'static str, Option<Icon>>>);

impl Pictures {
    pub fn draw(&self, p: &mut P<'_>, area: Rect, emoji: &'static str) {
        let mut known = self.0.borrow_mut();
        let icon =
            known.entry(emoji).or_insert_with(|| emoji::picture(emoji, 160).ok().map(Icon::from));
        if let Some(icon) = icon {
            p.icon(area, icon, 1.0);
        }
    }
}

enum News {
    Weather(City, Option<Forecast>),
    Cities(String, Vec<City>),
    Failed,
}

pub struct Weather {
    cities: RefCell<Vec<City>>,
    known: RefCell<Vec<Forecast>>,
    chosen: Cell<usize>,
    fahrenheit: Cell<bool>,
    search: Field,
    found: RefCell<Option<Vec<City>>>,
    failed: Cell<bool>,
    loading: Cell<usize>,
    pictures: Rc<Pictures>,
    list: Scroll,
    page: Scroll,
    mail: Mailbox<News>,
}

impl Weather {
    pub fn new() -> Self {
        let mut saved: Saved = app::load("weather");
        saved.known.resize(saved.cities.len(), Forecast::default());
        Self {
            cities: RefCell::new(saved.cities),
            known: RefCell::new(saved.known),
            chosen: Cell::default(),
            fahrenheit: Cell::new(saved.fahrenheit),
            search: Field::default(),
            found: RefCell::default(),
            failed: Cell::default(),
            loading: Cell::default(),
            pictures: Rc::default(),
            list: Scroll::default(),
            page: Scroll::default(),
            mail: Mailbox::default(),
        }
    }

    fn save(&self) {
        app::save(
            "weather",
            &Saved {
                cities: self.cities.borrow().clone(),
                fahrenheit: self.fahrenheit.get(),
                known: self.known.borrow().clone(),
            },
        );
    }

    fn refresh(&self, ui: Ui, force: bool) {
        let now = rs_ipc::alarms::now();
        let old: Vec<City> = self
            .cities
            .borrow()
            .iter()
            .zip(&*self.known.borrow())
            .filter(|(_, known)| force || now.saturating_sub(known.at) >= FRESH)
            .map(|(city, _)| city.clone())
            .collect();
        self.loading.set(self.loading.get() + old.len());
        for city in old {
            self.mail.work(ui, move |post| {
                let forecast =
                    fetch(&city).inspect_err(|error| tracing::warn!("no weather: {error:#}")).ok();
                post.send(News::Weather(city, forecast));
            });
        }
    }

    fn look_up(&self, ui: Ui) {
        let name = self.search.text().trim().to_owned();
        if name.chars().count() < 2 {
            return;
        }
        self.mail.work(ui, move |post| {
            let news = match search(&name) {
                Ok(cities) => News::Cities(name, cities),
                Err(error) => {
                    tracing::warn!("no cities: {error:#}");
                    News::Failed
                }
            };
            post.send(news);
        });
    }

    fn draw_side(&self, p: &mut P<'_>, area: Rect) {
        let place = rect(area.x, area.y, area.w, 36.0);
        app::field(p, place, &self.search, "Add a city", true, Id::Act("search"));
        let list = rect(area.x, area.y + 46.0, area.w, area.h - 46.0);
        if let Some(found) = &*self.found.borrow() {
            if found.is_empty() {
                let line = Rect { h: 40.0, ..list };
                p.paragraph(line, "No such city", theme::CAPTION, theme::muted(), Align::Center, 2);
            }
            for (index, city) in found.iter().enumerate() {
                let row = rect(list.x, list.y + index as f32 * 52.0, list.w, 48.0);
                p.button(row, 12.0, Id::Item("found", index));
                let text = row.inset(12.0, 0.0);
                p.label(
                    Rect { h: 24.0, y: row.y + 3.0, ..text },
                    &city.name,
                    theme::BODY,
                    theme::text(),
                    Align::Left,
                );
                p.label(
                    Rect { h: 16.0, y: row.y + 26.0, ..text },
                    &city.region,
                    theme::SMALL,
                    theme::muted(),
                    Align::Left,
                );
            }
            return;
        }
        let cities = self.cities.borrow();
        let known = self.known.borrow();
        let row = 74.0;
        self.list.draw(p, list, cities.len() as f32 * row, "list", |p, top| {
            for (index, (city, now)) in cities.iter().zip(&*known).enumerate() {
                let card = rect(list.x, top + index as f32 * row, list.w - 10.0, row - 8.0);
                p.raised(card, 16.0, if index == self.chosen.get() { 0.95 } else { 0.4 });
                p.button(card, 16.0, Id::Item("city", index));
                let text = card.inset(14.0, 0.0);
                p.label(
                    Rect { h: 26.0, y: card.y + 8.0, ..text.skip_right(84.0) },
                    &city.name,
                    theme::STRONG,
                    theme::text(),
                    Align::Left,
                );
                if now.at == 0 {
                    continue;
                }
                let (words, picture) = now.meaning();
                p.label(
                    Rect { h: 18.0, y: card.y + 34.0, ..text.skip_right(84.0) },
                    words,
                    theme::CAPTION,
                    theme::muted(),
                    Align::Left,
                );
                self.pictures.draw(
                    p,
                    rect(card.right() - 88.0, card.y + 18.0, 30.0, 30.0),
                    picture,
                );
                let line = rect(card.right() - 60.0, card.y, 48.0, card.h);
                p.label(
                    line,
                    &degrees(now.degrees, self.fahrenheit.get()),
                    theme::SUBTITLE,
                    theme::text(),
                    Align::Right,
                );
            }
        });
    }

    fn draw_city(&self, p: &mut P<'_>, area: Rect, city: &City, now: &Forecast) {
        let fahrenheit = self.fahrenheit.get();
        let show = |value: f64| degrees(value, fahrenheit);
        let (words, picture) = now.meaning();
        let content = 130.0 + 150.0 + now.days.len() as f32 * 40.0 + 40.0 + 196.0;
        self.page.draw(p, area, content, "page", |p, top| {
            let width = area.w - 14.0;
            self.pictures.draw(p, rect(area.x + 6.0, top + 14.0, 96.0, 96.0), picture);
            let large = rect(area.x + 118.0, top + 6.0, 150.0, 76.0);
            p.label(
                large,
                &show(now.degrees),
                Type::display(60.0, 600),
                theme::text(),
                Align::Left,
            );
            let line = rect(area.x + 120.0, top + 82.0, width - 130.0, 22.0);
            let text = format!("{words} · Feels like {}", show(now.feels));
            p.label(line, &text, theme::BODY, theme::muted(), Align::Left);
            let right = rect(area.x + 260.0, top + 12.0, width - 264.0, 26.0);
            p.label(right, &city.name, theme::SUBTITLE, theme::text(), Align::Right);
            p.label(
                right.offset(0.0, 26.0),
                &city.region,
                theme::CAPTION,
                theme::muted(),
                Align::Right,
            );
            let minutes = (now.at % 86_400 / 60) as u32;
            let text = format!("Updated {}", dates::clock(minutes));
            p.label(right.offset(0.0, 46.0), &text, theme::SMALL, theme::faint(), Align::Right);

            // The next hours.
            let card = rect(area.x, top + 122.0, width, 138.0);
            p.card(card, 18.0);
            let count = ((card.w - 20.0) / 58.0) as usize;
            let shown: Vec<&Hour> = now.hours.iter().take(count.max(1)).collect();
            let low = shown.iter().map(|hour| hour.degrees).fold(f64::MAX, f64::min);
            let high = shown.iter().map(|hour| hour.degrees).fold(f64::MIN, f64::max);
            let step = (card.w - 20.0) / shown.len().max(1) as f32;
            let mut last = None;
            for (index, hour) in shown.iter().enumerate() {
                let x = card.x + 10.0 + index as f32 * step;
                let place = rect(x, card.y + 8.0, step, 16.0);
                let clock: u32 = hour.time.get(11..13).and_then(|h| h.parse().ok()).unwrap_or(0);
                let text = if index == 0 { "Now".into() } else { dates::clock(clock * 60) };
                p.label(place, &text, theme::SMALL, theme::muted(), Align::Center);
                let day = (6..19).contains(&clock);
                let picture = meaning(hour.code, day).1;
                self.pictures.draw(
                    p,
                    rect(x, card.y + 28.0, step, 26.0).middle(26.0, 26.0),
                    picture,
                );
                let share = ((hour.degrees - low) / (high - low).max(1.0)) as f32;
                let y = card.y + 98.0 - share * 18.0;
                let middle = x + step / 2.0;
                if let Some(last) = last {
                    p.line(last, (middle, y), 2.0, theme::accent().alpha(0.7));
                }
                last = Some((middle, y));
                p.fill(rect(middle - 3.0, y - 3.0, 6.0, 6.0), 3.0, theme::accent());
                p.label(
                    rect(x, y - 22.0, step, 16.0),
                    &show(hour.degrees),
                    theme::CAPTION_STRONG,
                    theme::text(),
                    Align::Center,
                );
                if hour.rain >= 10.0 {
                    let text = format!("{}%", hour.rain as u32);
                    p.label(
                        rect(x, card.y + 114.0, step, 16.0),
                        &text,
                        theme::SMALL,
                        theme::accent(),
                        Align::Center,
                    );
                }
            }

            // The next days, with their range of temperatures.
            let y = top + 272.0;
            let card = rect(area.x, y, width, now.days.len() as f32 * 40.0 + 16.0);
            p.card(card, 18.0);
            let low = now.days.iter().map(|day| day.low).fold(f64::MAX, f64::min);
            let high = now.days.iter().map(|day| day.high).fold(f64::MIN, f64::max);
            for (index, day) in now.days.iter().enumerate() {
                let row =
                    rect(card.x + 16.0, card.y + 8.0 + index as f32 * 40.0, card.w - 32.0, 40.0);
                let name = match (index, Date::parse(&day.date)) {
                    (0, _) => "Today".into(),
                    (_, Some(date)) => date.text("dddd"),
                    _ => day.date.clone(),
                };
                p.label(Rect { w: 110.0, ..row }, &name, theme::BODY, theme::text(), Align::Left);
                self.pictures.draw(
                    p,
                    rect(row.x + 112.0, row.y + 7.0, 26.0, 26.0),
                    meaning(day.code, true).1,
                );
                if day.rain >= 10.0 {
                    let text = format!("{}%", day.rain as u32);
                    p.label(
                        rect(row.x + 142.0, row.y, 44.0, row.h),
                        &text,
                        theme::CAPTION,
                        theme::accent(),
                        Align::Left,
                    );
                }
                let bar = rect(row.x + 236.0, row.center().1 - 3.0, (row.w - 290.0).max(20.0), 6.0);
                p.label(
                    rect(bar.x - 50.0, row.y, 42.0, row.h),
                    &show(day.low),
                    theme::BODY,
                    theme::muted(),
                    Align::Right,
                );
                p.fill(bar, 3.0, theme::piece());
                let span = (high - low).max(1.0);
                let from = ((day.low - low) / span) as f32;
                let to = ((day.high - low) / span) as f32;
                let part =
                    Rect { x: bar.x + bar.w * from, w: (bar.w * (to - from)).max(8.0), ..bar };
                p.fill(part, 3.0, theme::accent());
                p.label(
                    rect(bar.right() + 8.0, row.y, 44.0, row.h),
                    &show(day.high),
                    theme::STRONG,
                    theme::text(),
                    Align::Left,
                );
            }

            // Everything else.
            let y = card.bottom() + 12.0;
            let today = now.days.first().cloned().unwrap_or_default();
            let clock = |text: &str| -> String {
                let part = |range: std::ops::Range<usize>| {
                    text.get(range).and_then(|t| t.parse::<u32>().ok())
                };
                match (part(11..13), part(14..16)) {
                    (Some(hour), Some(minute)) => dates::clock(hour * 60 + minute),
                    _ => "–".into(),
                }
            };
            let facts = [
                ("Humidity", '\u{EB42}', format!("{}%", now.humidity as u32)),
                ("Wind", '\u{EC4A}', format!("{} km/h", now.wind.round())),
                ("Pressure", '\u{EC48}', format!("{} hPa", now.pressure.round())),
                ("UV index", '\u{E706}', format!("{}", today.ultraviolet.round())),
                ("Sunrise", '\u{E70E}', clock(&today.sunrise)),
                ("Sunset", '\u{E70D}', clock(&today.sunset)),
            ];
            let w = width / 3.0;
            for (index, (name, glyph, value)) in facts.iter().enumerate() {
                let card =
                    rect(area.x + (index % 3) as f32 * w, y + (index / 3) as f32 * 84.0, w, 84.0)
                        .inset(4.0, 4.0);
                p.card(card, 16.0);
                p.glyph(
                    rect(card.x + 10.0, card.y + 8.0, 24.0, 24.0),
                    *glyph,
                    13.0,
                    theme::muted(),
                );
                p.label(
                    rect(card.x + 38.0, card.y + 8.0, card.w - 46.0, 24.0),
                    name,
                    theme::CAPTION,
                    theme::muted(),
                    Align::Left,
                );
                p.label(
                    rect(card.x + 14.0, card.y + 36.0, card.w - 24.0, 30.0),
                    value,
                    theme::SUBTITLE,
                    theme::text(),
                    Align::Left,
                );
            }
        });
    }
}

impl App for Weather {
    fn size(&self) -> (f32, f32) {
        (900.0, 680.0)
    }

    fn opened(&self, ui: Ui) {
        self.refresh(ui, false);
        ui.timer(1, 10 * 60_000);
    }

    fn timer(&self, ui: Ui, _: usize) {
        if !ui.is_minimized() {
            self.refresh(ui, false);
        }
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        let area = area.inset(12.0, 12.0);
        let side = 240.0f32.min(area.w * 0.4);
        self.draw_side(p, Rect { w: side, h: area.h - 46.0, ..area });
        let unit = if self.fahrenheit.get() { "°F" } else { "°C" };
        let y = area.bottom() - 36.0;
        button(p, rect(area.x, y, 60.0, 34.0), None, unit, Id::Act("unit"));
        let text = if self.loading.get() > 0 { "Updating…" } else { "Update" };
        button(p, rect(area.x + 68.0, y, 110.0, 34.0), Some('\u{E72C}'), text, Id::Act("refresh"));
        let page = area.skip_left(side + 14.0);
        let chosen = self.chosen.get();
        let (cities, known) = (self.cities.borrow(), self.known.borrow());
        match (cities.get(chosen), known.get(chosen)) {
            (Some(city), Some(now)) if now.at > 0 => {
                let new = p.spring_from(("enter", chosen), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
                p.faded(0.2 + 0.8 * new, |p| self.draw_city(p, page, city, now));
            }
            (Some(_), _) if self.failed.get() => {
                empty(p, page, '\u{EB55}', "No weather", "Is there a connection to the internet?");
            }
            (Some(_), _) => empty(p, page, '\u{E9CA}', "Asking for the weather…", ""),
            _ => {
                let text = "Write the name of your city at the left. It is sent to open-meteo.com, which knows the weather.";
                empty(p, page, '\u{E707}', "No city yet", text);
            }
        }
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        match input {
            Input::Click { id: Id::Item("city", index), button, .. } => {
                self.chosen.set(index);
                self.page.to(0.0);
                if button == Button::Right {
                    let items = vec![
                        Item::new(1, "Move to the top").glyph('\u{E74A}').enabled(index > 0),
                        Item::new(2, "Remove").glyph('\u{E74D}').danger(),
                    ];
                    let choice = menu::show(items, cursor(), false);
                    let (mut cities, mut known) =
                        (self.cities.borrow_mut(), self.known.borrow_mut());
                    if choice.is_some() && index < cities.len() {
                        let (city, now) = (cities.remove(index), known.remove(index));
                        if choice == Some(1) {
                            cities.insert(0, city);
                            known.insert(0, now);
                        }
                        self.chosen.set(0);
                        drop((cities, known));
                        self.save();
                    }
                }
            }
            Input::Click { id: Id::Item("found", index), .. } => {
                let city = self.found.take().and_then(|found| found.get(index).cloned());
                self.search.set("");
                if let Some(city) = city {
                    let at = self.cities.borrow().iter().position(|known| *known == city);
                    self.chosen.set(at.unwrap_or(self.cities.borrow().len()));
                    if at.is_none() {
                        self.cities.borrow_mut().push(city);
                        self.known.borrow_mut().push(Forecast::default());
                        self.save();
                        self.refresh(ui, false);
                    }
                }
            }
            Input::Click { id: Id::Act("unit"), .. } => {
                self.fahrenheit.set(!self.fahrenheit.get());
                self.save();
            }
            Input::Click { id: Id::Act("refresh"), .. } => self.refresh(ui, true),
            Input::Move { held: Some(Id::Act("page")), at } => self.page.drag(at.1),
            Input::Move { held: Some(Id::Act("list")), at } => self.list.drag(at.1),
            Input::Wheel { over: Some(Id::Item("city", _) | Id::Act("list")), notches, .. } => {
                self.list.wheel(notches);
            }
            Input::Wheel { notches, .. } => self.page.wheel(notches),
            _ => return,
        }
        ui.repaint();
    }

    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        match key {
            VK_ESCAPE => {
                self.search.set("");
                self.found.take();
            }
            VK_RETURN => self.look_up(ui),
            VK_F5 => self.refresh(ui, true),
            _ => match self.search.key(key) {
                Reaction::Ignored => return false,
                Reaction::Changed if self.search.is_empty() => _ = self.found.take(),
                _ => {}
            },
        }
        true
    }

    fn character(&self, ui: Ui, unit: u16) -> bool {
        let changed = self.search.character(unit);
        if changed {
            self.look_up(ui);
        }
        changed
    }

    fn news(&self, _: Ui) {
        while let Some(news) = self.mail.take() {
            match news {
                News::Weather(city, forecast) => {
                    self.loading.set(self.loading.get().saturating_sub(1));
                    self.failed.set(forecast.is_none());
                    let at = self.cities.borrow().iter().position(|known| *known == city);
                    if let (Some(at), Some(forecast)) = (at, forecast) {
                        self.known.borrow_mut()[at] = forecast;
                        self.save();
                    }
                }
                News::Cities(name, cities) => {
                    // Only the answer to what stands there now.
                    if self.search.text().trim() == name {
                        self.found.replace(Some(cities));
                    }
                }
                News::Failed => self.failed.set(true),
            }
        }
    }

    fn closing(&self, ui: Ui) -> bool {
        app::remember_place("weather", ui);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer() -> Json {
        let list = |body: &dyn Fn(usize) -> String, count: usize| {
            (0..count).map(body).collect::<Vec<_>>().join(",")
        };
        let hours = list(&|n| format!("\"2026-12-{:02}T{:02}:00\"", 25 + n / 24, n % 24), 48);
        let degrees = list(&|n| format!("{}", 10 + (n % 24) / 2), 48);
        let days = list(&|n| format!("\"2026-12-{:02}\"", 25 + n), 7);
        let high = list(&|n| format!("{}.4", 18 + n), 7);
        let codes = list(&|n| [0, 2, 3, 61, 95, 71, 45][n].to_string(), 7);
        let sun = list(&|_| "\"2026-12-25T07:04\"".into(), 7);
        let text = format!(
            r#"{{"current":{{"time":"2026-12-25T14:15","temperature_2m":17.6,"apparent_temperature":-0.2,
            "relative_humidity_2m":40,"is_day":1,"weather_code":2,"wind_speed_10m":12.4,"pressure_msl":1018.2}},
            "hourly":{{"time":[{hours}],"temperature_2m":[{degrees}],"weather_code":[],"precipitation_probability":[{degrees}]}},
            "daily":{{"time":[{days}],"weather_code":[{codes}],"temperature_2m_max":[{high}],"temperature_2m_min":[{degrees}],
            "sunrise":[{sun}],"sunset":[{sun}],"precipitation_probability_max":[{degrees}],"uv_index_max":[4.2]}}}}"#
        );
        Json::parse(&text).unwrap()
    }

    #[test]
    fn answers_are_understood() {
        let forecast = Forecast::parse(&answer(), 5).unwrap();
        assert_eq!(forecast.degrees, 17.6);
        assert_eq!(forecast.hours[0].time, "2026-12-25T14:00", "the past is left out");
        assert_eq!((forecast.hours.len(), forecast.days.len()), (26, 7));
        assert_eq!(forecast.meaning().0, "Partly cloudy");
        assert!(Forecast::parse(&Json::Null, 0).is_none());
        assert_eq!(degrees(-0.2, false), "0°");
        assert_eq!(degrees(100.0, true), "212°");
    }

    /// Asks the real servers: `cargo test -p rs-apps -- --ignored internet`
    #[test]
    #[ignore = "needs the internet"]
    fn internet() {
        let city = search("Baghdad").unwrap().into_iter().next().unwrap();
        let forecast = fetch(&city).unwrap();
        assert!(forecast.days.len() == 10 && forecast.hours.len() == 26);
    }

    #[test]
    fn can_be_drawn() {
        let weather = Weather::new();
        let city = |name: &str, region: &str| City {
            name: name.into(),
            region: region.into(),
            ..Default::default()
        };
        weather.cities.replace(vec![city("Baghdad", "Baghdad, Iraq"), city("البصرة", "العراق")]);
        let forecast = Forecast::parse(&answer(), 50_000).unwrap();
        weather.known.replace(vec![forecast.clone(), Forecast { code: 63, ..forecast }]);
        app::picture(weather, "weather", (900.0, 680.0), 1.0);
    }
}
