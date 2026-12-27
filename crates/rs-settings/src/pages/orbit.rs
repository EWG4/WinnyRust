//! The page with the solar system.

use rs_ipc::config::{self, Config, OrbitConfig, StartView};
use rs_system::zones::ZONES;

use crate::{model::Row, sys};

pub fn rows() -> Vec<Row> {
    let config = Config::load().unwrap_or_default().orbit;
    let mut rows = vec![enabled(&config)];
    // Nothing else counts while it is off.
    if config.enabled {
        rows.extend([
            open(),
            start(&config),
            shortcut(&config),
            after(&config),
            lock(&config),
            online(&config),
            place(&config),
        ]);
    }
    rows
}

fn open() -> Row {
    let row = Row::new('\u{E708}', "Open it now")
        .about("A quiet page for a computer that rests: planets, the clock and who has written");
    match rs_ui::shell::solar_system() {
        Some(program) => row.open(&program, ""),
        None => row.text("Missing"),
    }
}

fn enabled(config: &OrbitConfig) -> Row {
    Row::new('\u{E7E8}', "Solar system")
        .about(
            "Off: no shortcut, no entry in the menu of the desktop, and it never opens by itself",
        )
        .switch(config.enabled, |on| sys::set_own("orbit", "enabled", on))
}

fn start(config: &OrbitConfig) -> Row {
    let views = [(StartView::System, "system"), (StartView::Earth, "earth")];
    let now = views.iter().position(|(view, _)| *view == config.start);
    Row::new('\u{E7B5}', "Opens with")
        .about("Earth mode flies low above the Earth, along the blue line. Also with the key E")
        .choice(crate::pages::names(&["Solar system", "Earth mode"]), now, move |index| {
            sys::set_own("orbit", "start", views[index].1)
        })
}

fn shortcut(config: &OrbitConfig) -> Row {
    Row::new('\u{E765}', "Shortcut")
        .about("Win+Shift+E opens and closes it")
        .switch(config.shortcut, |on| sys::set_own("orbit", "shortcut", on))
}

const MINUTES: [(u32, &str); 8] = [
    (0, "Never"),
    (1, "After 1 minute"),
    (3, "After 3 minutes"),
    (5, "After 5 minutes"),
    (10, "After 10 minutes"),
    (15, "After 15 minutes"),
    (30, "After 30 minutes"),
    (60, "After 1 hour"),
];

fn after(config: &OrbitConfig) -> Row {
    let now = MINUTES.iter().position(|(minutes, _)| *minutes == config.after_minutes);
    Row::new('\u{E823}', "Open by itself")
        .about("When nobody uses the computer. Not while a film or a game is on")
        .choice(MINUTES.iter().map(|(_, name)| (*name).to_owned()).collect(), now, |index| {
            sys::set_own("orbit", "after_minutes", i64::from(MINUTES[index].0))
        })
}

fn lock(config: &OrbitConfig) -> Row {
    Row::new('\u{E72E}', "Lock when leaving")
        .about("Whoever comes back has to sign in")
        .switch(config.lock, |on| sys::set_own("orbit", "lock", on))
}

fn online(config: &OrbitConfig) -> Row {
    Row::new('\u{E774}', "Weather, space station and real clouds")
        .about(
            "Asks open-meteo.com, which gets your place, rounded to 10 km, celestrak.org and NASA",
        )
        .switch(config.online, |on| sys::set_own("orbit", "online", on))
}

/// The cities of all time zones in alphabetical order.
fn cities() -> Vec<(&'static str, f64, f64)> {
    let mut cities: Vec<_> = ZONES
        .iter()
        .filter(|(_, city, ..)| !city.is_empty())
        .map(|(_, city, latitude, longitude)| (*city, *latitude, *longitude))
        .collect();
    cities.sort_by_key(|(city, ..)| *city);
    cities.dedup_by_key(|(city, ..)| *city);
    cities
}

fn place(config: &OrbitConfig) -> Row {
    let cities = cities();
    let mut names = vec!["From the time zone".to_owned()];
    names.extend(cities.iter().map(|(city, ..)| (*city).to_owned()));
    let chosen = config.latitude.is_some() && config.longitude.is_some();
    let now = if chosen {
        cities.iter().position(|(city, ..)| *city == config.city).map(|index| index + 1)
    } else {
        Some(0)
    };
    Row::new('\u{E707}', "Your place")
        .about(
            "For the weather, and the dot on the Earth. Any other place can be set in config.toml",
        )
        .choice(names, now, move |index| {
            let Some((city, latitude, longitude)) =
                index.checked_sub(1).and_then(|index| cities.get(index))
            else {
                for key in ["city", "latitude", "longitude"] {
                    config::remove("orbit", key)?;
                }
                return Ok(());
            };
            config::set("orbit", "city", *city)?;
            config::set("orbit", "latitude", *latitude)?;
            config::set("orbit", "longitude", *longitude)?;
            Ok(())
        })
}
