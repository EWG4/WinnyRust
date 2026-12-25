//! Days of the calendar.

use windows::{
    Win32::{
        Foundation::SYSTEMTIME,
        Globalization::{
            ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetTimeFormatEx, TIME_FORMAT_FLAGS,
        },
        System::SystemInformation::GetLocalTime,
    },
    core::{HSTRING, PCWSTR, w},
};

/// Counts days since 1970-01-01.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(pub i64);

impl Date {
    /// By the calendar in use today, whatever the year.
    pub fn new(year: i64, month: u32, day: u32) -> Self {
        // Howard Hinnant's algorithm: years begin in March, so that the odd day comes last.
        let year = if month <= 2 { year - 1 } else { year };
        let era = year.div_euclid(400);
        let of_era = year.rem_euclid(400);
        let month = i64::from(month);
        let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
        Self(era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468)
    }

    pub fn parts(self) -> (i64, u32, u32) {
        let days = self.0 + 719_468;
        let era = days.div_euclid(146_097);
        let of_era = days.rem_euclid(146_097);
        let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year + year / 4 - year / 100);
        let month = (5 * of_year + 2) / 153;
        let day = (of_year - (153 * month + 2) / 5 + 1) as u32;
        let month = if month < 10 { month + 3 } else { month - 9 } as u32;
        (year + era * 400 + i64::from(month <= 2), month, day)
    }

    /// 0 is Sunday.
    pub fn weekday(self) -> u32 {
        (self.0 + 4).rem_euclid(7) as u32
    }

    pub fn plus_months(self, months: i64) -> Self {
        let (year, month, day) = self.parts();
        let count = year * 12 + i64::from(month) - 1 + months;
        let (year, month) = (count.div_euclid(12), count.rem_euclid(12) as u32 + 1);
        Self::new(year, month, day.min(length(year, month)))
    }

    /// `2026-12-25`, as it is saved.
    pub fn code(self) -> String {
        let (year, month, day) = self.parts();
        format!("{year:04}-{month:02}-{day:02}")
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().splitn(3, '-').map(str::parse::<i64>);
        let mut next = || parts.next()?.ok();
        let (year, month, day) = (next()?, next()? as u32, next()? as u32);
        ((1..=12).contains(&month) && (1..=length(year, month)).contains(&day))
            .then(|| Self::new(year, month, day))
    }

    fn system(self) -> SYSTEMTIME {
        let (year, month, day) = self.parts();
        SYSTEMTIME {
            wYear: year.clamp(1601, 30_000) as u16,
            wMonth: month as u16,
            wDay: day as u16,
            ..Default::default()
        }
    }

    /// In words, with a pattern such as `dddd, d MMMM`.
    pub fn text(self, pattern: &str) -> String {
        let mut buffer = [0u16; 128];
        // SAFETY: the strings and the time outlive the call, and the buffer comes with its length.
        let length = unsafe {
            GetDateFormatEx(
                w!("en-US"),
                ENUM_DATE_FORMATS_FLAGS(0),
                Some(&self.system()),
                &HSTRING::from(pattern),
                Some(&mut buffer),
                PCWSTR::null(),
            )
        };
        String::from_utf16_lossy(&buffer[..(length.max(1) - 1) as usize])
    }

    pub fn long(self) -> String {
        self.text("dddd, d MMMM yyyy")
    }
}

/// Days of a month.
pub fn length(year: i64, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The local day, and the seconds since midnight.
pub fn now() -> (Date, u32) {
    // SAFETY: no arguments.
    let now = unsafe { GetLocalTime() };
    let date = Date::new(now.wYear.into(), now.wMonth.into(), now.wDay.into());
    (date, u32::from(now.wHour) * 3600 + u32::from(now.wMinute) * 60 + u32::from(now.wSecond))
}

/// A time of day as the user has set it in Windows: `4:05 PM` or `16:05`.
pub fn clock(minute: u32) -> String {
    let time = SYSTEMTIME {
        wHour: (minute / 60 % 24) as u16,
        wMinute: (minute % 60) as u16,
        ..Default::default()
    };
    let mut buffer = [0u16; 64];
    // SAFETY: the time outlives the call, and the buffer comes with its length.
    let length = unsafe {
        let user = PCWSTR::null();
        GetTimeFormatEx(user, TIME_FORMAT_FLAGS(2), Some(&time), PCWSTR::null(), Some(&mut buffer))
    };
    String::from_utf16_lossy(&buffer[..(length.max(1) - 1) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_parts_agree() {
        assert_eq!(Date::new(1970, 1, 1), Date(0));
        assert_eq!(Date::new(2026, 12, 25).weekday(), 5);
        for day in (-800_000..800_000).step_by(397) {
            let (year, month, of_month) = Date(day).parts();
            assert_eq!(Date::new(year, month, of_month), Date(day));
        }
    }

    #[test]
    fn months_keep_the_day_if_they_have_it() {
        let day = Date::parse("2028-01-31").unwrap();
        assert_eq!(day.plus_months(1).code(), "2028-02-29");
        assert_eq!(day.plus_months(-2).code(), "2027-11-30");
        assert!(Date::parse("2026-02-29").is_none() && Date::parse("x").is_none());
    }

    #[test]
    fn times_of_the_day() {
        assert!(clock(16 * 60 + 5).contains("05"));
        assert!(Date::new(2026, 12, 25).text("yyyy").contains("2026"));
    }
}
