//! The time and the place of the user.

use std::time::{SystemTime, UNIX_EPOCH};

use rs_ipc::config::OrbitConfig;
use rs_system::zones;
use windows::{
    Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        Globalization::{
            GEO_FRIENDLYNAME, GEO_LATITUDE, GEO_LONGITUDE, GetGeoInfoEx, GetLocaleInfoEx,
            GetTimeFormatEx, GetUserDefaultGeoName, LOCALE_IMEASURE, LOCALE_RETURN_NUMBER,
            SYSGEOTYPE, TIME_NOSECONDS,
        },
        System::Time::{
            DYNAMIC_TIME_ZONE_INFORMATION, FileTimeToSystemTime, GetDynamicTimeZoneInformation,
            SystemTimeToTzSpecificLocalTime,
        },
    },
    core::{HSTRING, PCWSTR},
};

/// Seconds since 1970.
pub fn unix() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |passed| passed.as_secs_f64())
}

/// What the clock on the wall shows at that time.
pub fn local(unix: f64) -> SYSTEMTIME {
    let ticks = ((unix + 11_644_473_600.0) * 1e7) as u64;
    let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: valid pointers that outlive the calls. On failure the zeros stay.
    unsafe {
        let _ = FileTimeToSystemTime(&time, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
    }
    local
}

/// As the user has it in Windows, without seconds.
pub fn time_text(time: &SYSTEMTIME) -> String {
    let mut buffer = [0u16; 64];
    // SAFETY: the buffer comes with its length, null means the language of the user.
    let length = unsafe {
        GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(time), None, Some(&mut buffer))
    };
    String::from_utf16_lossy(&buffer[..(length - 1).max(0) as usize])
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] =
    ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

fn month(time: &SYSTEMTIME) -> &'static str {
    MONTHS[(time.wMonth as usize + 11) % 12]
}

pub fn date_text(time: &SYSTEMTIME) -> String {
    format!("{}, {} {}", WEEKDAYS[time.wDayOfWeek as usize % 7], time.wDay, month(time))
}

/// For days far from now.
pub fn far_date(time: &SYSTEMTIME) -> String {
    format!("{} {} {}", time.wDay, month(time), time.wYear)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Home {
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
}

/// The place the user has chosen, or a city in the same time zone, or the country of Windows.
pub fn home(config: &OrbitConfig) -> Option<Home> {
    let valid = |home: &Home| home.latitude.abs() <= 90.0 && home.longitude.abs() <= 180.0;
    if let (Some(latitude), Some(longitude)) = (config.latitude, config.longitude) {
        return Some(Home { name: config.city.clone(), latitude, longitude }).filter(valid);
    }
    let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: a valid out-pointer.
    unsafe { GetDynamicTimeZoneInformation(&mut zone) };
    let zone = String::from_utf16_lossy(&zone.TimeZoneKeyName);
    if let Some((city, latitude, longitude)) = zones::find(zone.trim_end_matches('\0')) {
        return Some(Home { name: city.into(), latitude, longitude });
    }
    let mut buffer = [0u16; 16];
    // SAFETY: the buffer comes with its length.
    let length = unsafe { GetUserDefaultGeoName(&mut buffer) };
    let code = HSTRING::from(String::from_utf16_lossy(&buffer[..(length - 1).max(0) as usize]));
    let ask = |kind: SYSGEOTYPE| {
        let mut buffer = [0u16; 128];
        // SAFETY: as above, and the string outlives the call.
        let length = unsafe { GetGeoInfoEx(&code, kind, Some(&mut buffer)) };
        String::from_utf16_lossy(&buffer[..(length - 1).max(0) as usize])
    };
    let latitude = ask(GEO_LATITUDE).trim().parse().ok()?;
    let longitude = ask(GEO_LONGITUDE).trim().parse().ok()?;
    Some(Home { name: ask(GEO_FRIENDLYNAME), latitude, longitude }).filter(valid)
}

/// Whether the user measures in miles, and so also in Fahrenheit. Many people elsewhere have a
/// Windows from the United States and never change that.
pub fn is_fahrenheit(home: &Home) -> bool {
    let is_there = home.longitude < -60.0 && home.latitude > 17.0;
    let mut number = 0u32;
    let kind = LOCALE_IMEASURE | LOCALE_RETURN_NUMBER;
    // SAFETY: with this flag Windows writes a number of two units.
    unsafe {
        let data = std::slice::from_raw_parts_mut((&raw mut number).cast::<u16>(), 2);
        is_there && GetLocaleInfoEx(PCWSTR::null(), kind, Some(data)) > 0 && number == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        let time = SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDay: 27,
            wDayOfWeek: 0,
            wHour: 9,
            ..Default::default()
        };
        assert_eq!(date_text(&time), "Sunday, 27 December");
        assert_eq!(far_date(&time), "27 December 2026");
        assert!(time_text(&time).contains('9'));
        let now = local(unix());
        assert!(now.wYear >= 2026 && (1..=12).contains(&now.wMonth));
    }

    #[test]
    fn a_chosen_place_wins() {
        let mut config = OrbitConfig {
            city: "Paris".into(),
            latitude: Some(48.86),
            longitude: Some(2.35),
            ..OrbitConfig::default()
        };
        assert_eq!(home(&config).unwrap().name, "Paris");
        config.latitude = Some(1000.0);
        assert_eq!(home(&config), None);
    }
}
