//! The weather, and where the space station is. Only if the user wants it: see `orbit.online`.
//!
//! open-meteo.com gets the place, rounded to about ten kilometers. celestrak.org and NASA get nothing.

use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::{Duration, SystemTime},
};

use rs_system::web;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::PostMessageW,
};

use crate::{
    bodies::{BODIES, EARTH},
    clock::Home,
    clouds, maps,
    sky::Satellite,
    texture::Chart,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weather {
    /// Celsius.
    pub degrees: f64,
    /// Of the World Meteorological Organization.
    code: u32,
    is_day: bool,
}

impl Weather {
    fn parse(text: &str) -> Option<Self> {
        // There are units under the same names before it.
        let now = text.split_once("\"current\":{")?.1.split_once('}')?.0;
        let number = |key: &str| -> Option<f64> {
            let rest = now.split_once(&format!("\"{key}\":"))?.1;
            rest.split(',').next()?.trim().parse().ok()
        };
        Some(Self {
            degrees: number("temperature_2m").filter(|degrees| degrees.abs() < 100.0)?,
            code: number("weather_code")? as u32,
            is_day: number("is_day") != Some(0.0),
        })
    }

    /// As a picture and in words.
    pub fn look(self) -> (&'static str, &'static str) {
        match (self.code, self.is_day) {
            (0, true) => ("\u{2600}\u{FE0F}", "Sunny"),
            (0, false) => ("\u{1F319}", "Clear"),
            (1, true) => ("\u{1F324}\u{FE0F}", "Mostly sunny"),
            (1, false) => ("\u{1F319}", "Mostly clear"),
            (2, true) => ("\u{26C5}", "Partly cloudy"),
            (2, false) | (3, _) => ("\u{2601}\u{FE0F}", "Cloudy"),
            (45 | 48, _) => ("\u{1F32B}\u{FE0F}", "Fog"),
            (51..=57, _) => ("\u{1F326}\u{FE0F}", "Drizzle"),
            (61..=67, _) => ("\u{1F327}\u{FE0F}", "Rain"),
            (71..=77 | 85 | 86, _) => ("\u{1F328}\u{FE0F}", "Snow"),
            (80..=82, _) => ("\u{1F327}\u{FE0F}", "Showers"),
            (95..=99, _) => ("\u{26C8}\u{FE0F}", "Thunderstorm"),
            _ => ("\u{1F321}\u{FE0F}", "Outside"),
        }
    }
}

pub enum News {
    Weather(Weather),
    Station(Satellite),
    /// There is a new picture of them.
    Clouds,
}

fn store() -> Option<PathBuf> {
    Some(rs_ipc::paths::data_dir().ok()?.join("space-station.txt"))
}

/// The orbit from last time. Good enough for some days.
pub fn known_station() -> Option<Satellite> {
    Satellite::parse(&std::fs::read_to_string(store()?).ok()?)
}

/// They ask everybody not to come more often than needed.
fn is_station_due() -> bool {
    const DAY: Duration = Duration::from_secs(20 * 3600);
    store()
        .and_then(|path| path.metadata().ok()?.modified().ok())
        .and_then(|time| SystemTime::now().duration_since(time).ok())
        .is_none_or(|age| age > DAY)
}

fn renew_clouds() -> anyhow::Result<()> {
    // SAFETY: COM for this thread. If it has it already, nothing changes.
    let _ = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        )
    };
    let ground = Chart::read(BODIES[EARTH].map.large)?.smaller();
    clouds::renew(&ground, &maps::usual_clouds()?)
}

/// Asks now and every half an hour, until the program ends. `message` says that there is news.
pub fn start(home: Option<Home>, hwnd: HWND, message: u32) -> Receiver<News> {
    let (sender, receiver) = mpsc::channel();
    let window = hwnd.0 as isize;
    let work = move || {
        let tell = |news: News| {
            let sent = sender.send(news).is_ok();
            // SAFETY: posting takes no pointers, and the window may be gone.
            let _ = unsafe {
                PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0))
            };
            sent
        };
        loop {
            let mut wait = Duration::from_secs(30 * 60);
            if let Some(home) = &home {
                let path = format!(
                    "/v1/forecast?latitude={:.1}&longitude={:.1}&current=temperature_2m,weather_code,is_day",
                    home.latitude, home.longitude
                );
                match web::text("api.open-meteo.com", &path, 1 << 16) {
                    Ok(text) => {
                        if let Some(weather) = Weather::parse(&text)
                            && !tell(News::Weather(weather))
                        {
                            return;
                        }
                    }
                    Err(error) => {
                        tracing::info!(%error, "no weather");
                        wait = Duration::from_secs(3 * 60);
                    }
                }
            }
            if is_station_due() {
                match web::text(
                    "celestrak.org",
                    "/NORAD/elements/gp.php?CATNR=25544&FORMAT=TLE",
                    4096,
                ) {
                    Ok(text) => {
                        if let Some(station) = Satellite::parse(&text) {
                            if let Some(path) = store()
                                && let Err(error) = std::fs::write(path, &text)
                            {
                                tracing::info!(%error, "the orbit was not kept");
                            }
                            if !tell(News::Station(station)) {
                                return;
                            }
                        }
                    }
                    Err(error) => tracing::info!(%error, "no orbit of the space station"),
                }
            }
            if clouds::are_due() {
                match renew_clouds() {
                    Ok(()) => {
                        if !tell(News::Clouds) {
                            return;
                        }
                    }
                    Err(error) => tracing::info!(%error, "no new clouds"),
                }
            }
            std::thread::sleep(wait);
        }
    };
    if let Err(error) = std::thread::Builder::new().name("net".into()).spawn(work) {
        tracing::error!(%error, "could not start a thread");
    }
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_read() {
        let text = r#"{"latitude":48.9,"current_units":{"temperature_2m":"C","weather_code":"wmo code"},
            "current":{"time":"2026-12-27T12:00","interval":900,"temperature_2m":-3.4,"weather_code":71,"is_day":1}}"#;
        let weather = Weather::parse(text).unwrap();
        assert_eq!(weather, Weather { degrees: -3.4, code: 71, is_day: true });
        assert_eq!(weather.look().1, "Snow");
        assert_eq!(Weather::parse("{}"), None);
        assert_eq!(Weather::parse(r#""current":{"temperature_2m":9999,"weather_code":1}"#), None);
    }
}
