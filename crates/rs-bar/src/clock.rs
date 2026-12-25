//! Clock text in the user's own regional format.

use rs_system::registry;
use windows::{
    Win32::{
        Foundation::SYSTEMTIME,
        Globalization::{
            DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, TIME_FORMAT_FLAGS, TIME_NOSECONDS,
        },
        System::{
            Registry::HKEY_CURRENT_USER,
            SystemInformation::{GetLocalTime, GetSystemTime},
            Time::{
                DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation,
                SystemTimeToTzSpecificLocalTimeEx,
            },
        },
    },
    core::PCWSTR,
};

pub struct Clock {
    pub time: String,
    pub date: String,
    /// Milliseconds until the time text changes.
    pub next_change: u32,
}

pub fn now(show_seconds: bool) -> Clock {
    // SAFETY: no arguments; always succeeds.
    let time = unsafe { GetLocalTime() };
    Clock {
        time: time_text(&time, show_seconds),
        date: date_text(&time),
        next_change: until_change(&time, show_seconds),
    }
}

/// Minutes since midnight.
pub fn minute() -> u32 {
    // SAFETY: no arguments; always succeeds.
    let time = unsafe { GetLocalTime() };
    u32::from(time.wHour) * 60 + u32::from(time.wMinute)
}

/// The additional clocks chosen in the settings: name and time.
pub fn elsewhere() -> Vec<(String, String)> {
    (1..=2)
        .filter_map(|index| {
            let key = format!(r"Control Panel\TimeDate\AdditionalClocks\{index}");
            if registry::number(HKEY_CURRENT_USER, &key, "Enable") != Some(1) {
                return None;
            }
            let zone = registry::user_text(&key, "TzRegKeyName")?;
            let name = registry::user_text(&key, "DisplayName").unwrap_or_else(|| zone.clone());
            Some((name, time_text(&time_in(&zone)?, false)))
        })
        .collect()
}

fn time_in(zone: &str) -> Option<SYSTEMTIME> {
    let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: all pointers are valid. The list ends with an error.
    unsafe {
        for index in 0.. {
            if EnumDynamicTimeZoneInformation(index, &mut info) != 0 {
                return None;
            }
            let end = info.TimeZoneKeyName.iter().position(|&unit| unit == 0).unwrap_or(0);
            if String::from_utf16_lossy(&info.TimeZoneKeyName[..end]) == zone {
                break;
            }
        }
        let (now, mut there) = (GetSystemTime(), SYSTEMTIME::default());
        SystemTimeToTzSpecificLocalTimeEx(Some(&info), &now, &mut there).ok()?;
        Some(there)
    }
}

fn until_change(time: &SYSTEMTIME, show_seconds: bool) -> u32 {
    // Land just after the boundary: a tick that comes early would show the old time.
    const MARGIN: u32 = 5;
    let second = 1000 - u32::from(time.wMilliseconds).min(999);
    let rest_of_minute = 59 - u32::from(time.wSecond).min(59);
    second + MARGIN + if show_seconds { 0 } else { rest_of_minute * 1000 }
}

fn time_text(time: &SYSTEMTIME, show_seconds: bool) -> String {
    let flags = if show_seconds { TIME_FORMAT_FLAGS(0) } else { TIME_NOSECONDS };
    let mut buffer = [0u16; 80];
    // SAFETY: `time` and the buffer are valid; a null locale name means the user's locale.
    let length = unsafe {
        GetTimeFormatEx(PCWSTR::null(), flags, Some(time), PCWSTR::null(), Some(&mut buffer))
    };
    to_text(&buffer, length)
}

fn date_text(time: &SYSTEMTIME) -> String {
    let mut buffer = [0u16; 80];
    // SAFETY: as above.
    let length = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            DATE_SHORTDATE,
            Some(time),
            PCWSTR::null(),
            Some(&mut buffer),
            PCWSTR::null(),
        )
    };
    to_text(&buffer, length)
}

/// `length` counts the terminating NUL and is 0 on failure.
fn to_text(buffer: &[u16], length: i32) -> String {
    String::from_utf16_lossy(&buffer[..(length.max(1) - 1) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wakes_once_per_visible_change() {
        let time = SYSTEMTIME { wSecond: 58, wMilliseconds: 250, ..Default::default() };
        assert_eq!(until_change(&time, true), 755);
        assert_eq!(until_change(&time, false), 1755);
    }

    #[test]
    fn other_places() {
        let hour = |zone: &str| time_in(zone).map(|time| i32::from(time.wHour));
        let (here, there) = (hour("UTC").unwrap(), hour("Arabic Standard Time").unwrap());
        assert_eq!((there - here).rem_euclid(24), 3);
        assert_eq!(hour("Nowhere"), None);
    }

    #[test]
    fn text_is_not_empty() {
        let time = SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 24, wHour: 9, ..Default::default() };
        assert!(!time_text(&time, true).is_empty());
        assert!(date_text(&time).contains("24"));
    }
}
