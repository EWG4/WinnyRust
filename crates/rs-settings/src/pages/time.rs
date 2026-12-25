use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rs_ipc::config::Config;
use windows::{
    Win32::{
        Foundation::{FILETIME, LPARAM, SYSTEMTIME},
        Globalization::{
            DATE_LONGDATE, DATE_SHORTDATE, EnumSystemGeoNames, EnumUILanguagesW, GEO_FRIENDLYNAME,
            GEOCLASS_NATION, GetDateFormatEx, GetGeoInfoEx, GetLocaleInfoEx, GetTimeFormatEx,
            GetUserDefaultGeoName, GetUserDefaultUILanguage, LCIDToLocaleName,
            LOCALE_IDEFAULTANSICODEPAGE, LOCALE_IFIRSTDAYOFWEEK, LOCALE_IMEASURE, LOCALE_SDECIMAL,
            LOCALE_SLOCALIZEDDISPLAYNAME, LOCALE_SLONGDATE, LOCALE_SNATIVELANGUAGENAME,
            LOCALE_SSHORTDATE, LOCALE_SSHORTTIME, LOCALE_STIMEFORMAT, LOCALE_USER_DEFAULT,
            MUI_LANGUAGE_NAME, SetLocaleInfoW, SetUserGeoName, TIME_FORMAT_FLAGS,
        },
        Media::Speech::{ISpVoice, SPF_DEFAULT, SpVoice},
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance},
            Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY},
            SystemInformation::SetLocalTime,
            Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        },
    },
    core::{BOOL, HSTRING, PCWSTR},
};

use super::{Flag, Hive, children, names};
use crate::{
    admin::{self, Task},
    model::{After, Page, Row},
    sys,
};

const ZONES: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Time Zones";
const LAYOUTS: &str = r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts";
const TIME: &str = r"SYSTEM\CurrentControlSet\Services\W32Time\Parameters";

/// Seconds since 1970.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

fn system_time(seconds: u64) -> SYSTEMTIME {
    let ticks = (seconds + 11_644_473_600) * 10_000_000;
    let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut utc = SYSTEMTIME::default();
    // SAFETY: valid pointers.
    let _ = unsafe { FileTimeToSystemTime(&time, &mut utc) };
    utc
}

/// The day in the user's own format, from seconds since 1970.
pub fn date_text(seconds: u64) -> String {
    let utc = system_time(seconds);
    let mut local = SYSTEMTIME::default();
    let mut date = [0u16; 64];
    let none = PCWSTR::null();
    // SAFETY: all pointers are valid; no name means the user's own format.
    let length = unsafe {
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            return String::new();
        }
        GetDateFormatEx(none, DATE_SHORTDATE, Some(&local), none, Some(&mut date), none)
    };
    trimmed(&date, length)
}

/// `2026-12-25T08:30:00Z`
pub fn iso(seconds: u64) -> String {
    let time = system_time(seconds);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    )
}

/// Days since 1970 of a day in the Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> i64 {
    // Years begin in March here, so that leap days come last.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

pub fn parse_iso(text: &str) -> Option<u64> {
    let (date, time) = text.trim_end_matches('Z').split_once(['T', ' '])?;
    let mut date = date.split('-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    let mut time = time.split(':').map(|part| part.parse::<i64>().ok());
    let (hour, minute) = (time.next()??, time.next()??);
    let second = time.next().flatten().unwrap_or(0);
    let fits = (1970..3000).contains(&year)
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && (0..24).contains(&hour)
        && (0..60).contains(&minute);
    let seconds = days(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
    fits.then_some(seconds as u64)
}

/// Used by the copy of this program with administrator rights.
pub fn set_clock(text: &str) -> Result<()> {
    let time = system_time(parse_iso(text).context("not a time")?);
    // SAFETY: the structure outlives the call.
    unsafe { SetLocalTime(&time)? };
    Ok(())
}

fn trimmed(buffer: &[u16], length: i32) -> String {
    String::from_utf16_lossy(&buffer[..(length.max(1) - 1) as usize])
}

/// Such as `UTC+03:00` in minutes, for sorting.
fn offset(name: &str) -> i32 {
    let Some(text) = name.strip_prefix("(UTC").and_then(|rest| rest.split(')').next()) else {
        return 0;
    };
    let Some((hours, minutes)) = text.split_once(':') else { return 0 };
    let sign = if hours.starts_with('-') { -1 } else { 1 };
    let hours: i32 = hours.trim_start_matches(['+', '-']).parse().unwrap_or(0);
    sign * (hours * 60 + minutes.parse::<i32>().unwrap_or(0))
}

/// The names Windows uses inside, and those for people.
fn zones() -> Vec<(String, String)> {
    let mut zones: Vec<(String, String)> = sys::keys(HKEY_LOCAL_MACHINE, ZONES, KEY_WOW64_64KEY)
        .into_iter()
        .filter_map(|key| {
            let name = sys::text(HKEY_LOCAL_MACHINE, &format!(r"{ZONES}\{key}"), "Display")?;
            Some((key, name))
        })
        .collect();
    zones.sort_by_cached_key(|(_, name)| (offset(name), name.clone()));
    zones
}

fn locale(kind: u32) -> String {
    locale_of(None, kind)
}

/// `None` is the user's own.
fn locale_of(name: Option<&str>, kind: u32) -> String {
    let mut buffer = [0u16; 128];
    let name = name.map(HSTRING::from);
    let name = name.as_ref().map_or(PCWSTR::null(), |name| PCWSTR(name.as_ptr()));
    // SAFETY: the buffer comes with its length, and the name outlives the call.
    let length = unsafe { GetLocaleInfoEx(name, kind, Some(&mut buffer)) };
    trimmed(&buffer, length)
}

fn set_locale(kind: u32, value: &str) -> Result<()> {
    // SAFETY: the string outlives the call.
    unsafe { SetLocaleInfoW(LOCALE_USER_DEFAULT, kind, &HSTRING::from(value))? };
    sys::broadcast("intl");
    sys::reload_shell();
    Ok(())
}

pub fn rows() -> Vec<Row> {
    let mut rows = children(
        Page::Time,
        &[
            (Page::DateTime, "Time zones, automatic clock, additional clocks"),
            (Page::Language, "Languages, keyboards, regional format"),
            (Page::Typing, "Suggestions, corrections, touch keyboard"),
            (Page::Speech, "Voices, dictation"),
        ],
    );
    let (mut time, mut date) = ([0u16; 64], [0u16; 128]);
    // SAFETY: the buffers come with their lengths; no name means the user's own format.
    let (time, date) = unsafe {
        let none = PCWSTR::null();
        let time_length = GetTimeFormatEx(none, TIME_FORMAT_FLAGS(0), None, none, Some(&mut time));
        let date_length = GetDateFormatEx(none, DATE_LONGDATE, None, none, Some(&mut date), none);
        (trimmed(&time, time_length), trimmed(&date, date_length))
    };
    rows.insert(0, Row::new('\u{E823}', time).about(date));
    rows
}

pub fn date_rows() -> Vec<Row> {
    let mut rows = vec![rows().swap_remove(0)];
    let automatic = Hive::Machine.text(TIME, "Type").as_deref() != Some("NoSync");
    rows.push(Row::new('\u{E895}', "Set the time automatically").admin().switch(automatic, |on| {
        let start = if on { "start=auto" } else { "start=demand" };
        admin::ask(&[
            Task::text(TIME, "Type", if on { "NTP" } else { "NoSync" }),
            Task::run(&["sc.exe", "config", "w32time", start]),
        ])
    }));
    const FINDER: &str = r"SYSTEM\CurrentControlSet\Services\tzautoupdate";
    rows.push(
        Flag::machine(FINDER, "Start").values(3, 4).row(
            Row::new('\u{E707}', "Set the time zone automatically").about("Needs the location"),
        ),
    );
    let zones = zones();
    if let Ok(current) = sys::run("tzutil.exe", &["/g"]) {
        // Without daylight saving there is something behind the name.
        let current = current.trim().trim_end_matches("_dstoff").to_owned();
        let at = zones.iter().position(|(key, _)| *key == current);
        let options = zones.iter().map(|(_, name)| name.clone()).collect();
        rows.push(Row::new('\u{E909}', "Time zone").choice(options, at, move |index| {
            sys::run("tzutil.exe", &["/s", &zones[index].0])?;
            sys::reload_shell();
            Ok(())
        }));
    }
    rows.push(Row::new('\u{E787}', "Set date and time").admin().ask(
        "Change",
        "Date and time",
        "2026-12-25 14:30",
        |text| {
            let text = text.trim();
            parse_iso(text).context("Year, month and day, then the time: 2026-12-25 14:30")?;
            admin::ask(&[Task::Clock(text.to_owned())])?;
            Ok(After::Reload)
        },
    ));
    let server = Hive::Machine.text(TIME, "NtpServer").unwrap_or_default();
    let server = server.split(',').next().unwrap_or_default().to_owned();
    rows.push(
        Row::new('\u{E895}', "Synchronize now")
            .group("Clock on the internet")
            .about(server.clone())
            .admin()
            .button("Sync now", || {
                admin::ask(&[Task::run(&[
                    "cmd.exe",
                    "/c",
                    "net start w32time & w32tm /resync /force",
                ])])
                .context("The time server did not answer")?;
                Ok(After::Tell("The clock is right".into()))
            }),
    );
    const SERVERS: [&str; 5] = [
        "time.windows.com",
        "time.nist.gov",
        "time.google.com",
        "time.cloudflare.com",
        "pool.ntp.org",
    ];
    rows.push(Row::new('\u{E774}', "Time server").admin().choice(
        names(&SERVERS),
        SERVERS.iter().position(|known| *known == server),
        |index| admin::ask(&[Task::text(TIME, "NtpServer", &format!("{},0x9", SERVERS[index]))]),
    ));
    let seconds = Config::load().unwrap_or_default().bar.show_seconds;
    rows.push(
        Row::new('\u{E823}', "Seconds in the clock")
            .group("On the taskbar")
            .switch(seconds, |on| sys::set_own("bar", "show_seconds", on)),
    );
    let long = locale(LOCALE_STIMEFORMAT);
    rows.push(Row::new('\u{E121}', "Clock").choice(
        names(&["12 hours (1:30 PM)", "24 hours (13:30)"]),
        Some(usize::from(long.contains('H'))),
        |index| {
            let (short, long) = [("h:mm tt", "h:mm:ss tt"), ("HH:mm", "HH:mm:ss")][index];
            set_locale(LOCALE_SSHORTTIME, short)?;
            set_locale(LOCALE_STIMEFORMAT, long)
        },
    ));
    rows.push(
        Row::new('\u{E823}', "Additional clocks")
            .about("Other time zones above the calendar")
            .go(Page::Clocks),
    );
    rows.push(Row::new('\u{F2B7}', "Regional format").group("Related").go(Page::Formats));
    rows
}

pub fn clock_rows() -> Vec<Row> {
    let zones = zones();
    let mut rows = Vec::new();
    for (number, group) in [(1, "First clock"), (2, "Second clock")] {
        let key = format!(r"Control Panel\TimeDate\AdditionalClocks\{number}");
        let zone = Hive::User.text(&key, "TzRegKeyName");
        let own = key.clone();
        rows.push(Flag::user(&key, "Enable").row_then(
            Row::new('\u{E823}', "Show this clock").group(group),
            move || {
                // Without a zone there would be nothing to show.
                if Hive::User.text(&own, "TzRegKeyName").is_none() {
                    Hive::User.set_text(&own, "TzRegKeyName", "UTC")?;
                }
                sys::reload_shell();
                Ok(())
            },
        ));
        let at = zones.iter().position(|(name, _)| Some(name) == zone.as_ref());
        let options = zones.iter().map(|(_, name)| name.clone()).collect();
        let (list, own) = (zones.clone(), key.clone());
        rows.push(Row::new('\u{E909}', "Time zone").choice(options, at, move |index| {
            Hive::User.set_text(&own, "TzRegKeyName", &list[index].0)?;
            sys::reload_shell();
            Ok(())
        }));
        let own = key.clone();
        rows.push(
            Row::new('\u{E8AC}', "Name")
                .about(Hive::User.text(&key, "DisplayName").unwrap_or_default())
                .ask("Change", "Name of the clock", "London", move |name| {
                    Hive::User.set_text(&own, "DisplayName", name.trim())?;
                    sys::reload_shell();
                    Ok(After::Reload)
                }),
        );
    }
    rows
}

// Language

/// Languages Windows itself can show.
fn display_languages() -> Vec<String> {
    unsafe extern "system" fn collect(name: PCWSTR, list: isize) -> BOOL {
        // SAFETY: Windows passes a valid string, and `list` is the Vec passed below, which
        // nothing else uses during enumeration.
        unsafe { (*(list as *mut Vec<String>)).push(String::from_utf16_lossy(name.as_wide())) };
        true.into()
    }
    let mut list: Vec<String> = Vec::new();
    // SAFETY: `list` outlives the call, which invokes the callback synchronously.
    let _ = unsafe { EnumUILanguagesW(Some(collect), MUI_LANGUAGE_NAME, &raw mut list as isize) };
    list
}

fn countries() -> Vec<(String, String)> {
    unsafe extern "system" fn collect(name: PCWSTR, list: LPARAM) -> BOOL {
        // SAFETY: as in `display_languages`.
        unsafe { (*(list.0 as *mut Vec<String>)).push(String::from_utf16_lossy(name.as_wide())) };
        true.into()
    }
    let mut codes: Vec<String> = Vec::new();
    // SAFETY: as in `display_languages`.
    let _ = unsafe {
        EnumSystemGeoNames(GEOCLASS_NATION.0 as u32, Some(collect), LPARAM(&raw mut codes as isize))
    };
    let mut list: Vec<(String, String)> = codes
        .into_iter()
        .map(|code| {
            let mut name = [0u16; 128];
            // SAFETY: the string outlives the call and the buffer comes with its length.
            let length =
                unsafe { GetGeoInfoEx(&HSTRING::from(&code), GEO_FRIENDLYNAME, Some(&mut name)) };
            (code, trimmed(&name, length))
        })
        .filter(|(_, name)| !name.is_empty())
        .collect();
    list.sort_by(|a, b| a.1.cmp(&b.1));
    list
}

#[link(name = "input", kind = "raw-dylib")]
unsafe extern "system" {
    /// Documented by Microsoft, but missing in its headers.
    fn InstallLayoutOrTip(name: PCWSTR, flags: u32) -> BOOL;
}

const UNINSTALL: u32 = 1;

/// `language:layout`, both as hexadecimal numbers.
fn install_keyboard(name: &str, flags: u32) -> Result<()> {
    let name = HSTRING::from(name);
    // SAFETY: the string outlives the call.
    if !unsafe { InstallLayoutOrTip(PCWSTR(name.as_ptr()), flags) }.as_bool() {
        bail!("Windows did not take this keyboard");
    }
    Ok(())
}

/// The keyboards in use, as `(language, layout, name)`.
fn keyboards() -> Vec<(String, String, String)> {
    let mut list = Vec::new();
    for number in 1..40 {
        let Some(id) = Hive::User.text(r"Keyboard Layout\Preload", &number.to_string()) else {
            break;
        };
        // Another layout for the same language.
        let instead = Hive::User.text(r"Keyboard Layout\Substitutes", &id);
        let layout = instead.unwrap_or_else(|| id.clone());
        let name = sys::text(HKEY_LOCAL_MACHINE, &format!(r"{LAYOUTS}\{layout}"), "Layout Text");
        let language = id.get(4..).unwrap_or(&id).to_owned();
        list.push((language, layout.clone(), name.unwrap_or(layout)));
    }
    list
}

pub fn language_rows() -> Vec<Row> {
    let languages = display_languages();
    let mut current = [0u16; 85];
    // SAFETY: the buffer comes with its length.
    let length =
        unsafe { LCIDToLocaleName(GetUserDefaultUILanguage().into(), Some(&mut current), 0) };
    let current = trimmed(&current, length);
    let title = |name: &str| locale_of(Some(name), LOCALE_SLOCALIZEDDISPLAYNAME);
    let at = languages.iter().position(|name| name.eq_ignore_ascii_case(&current));
    let options = languages.iter().map(|name| title(name)).collect::<Vec<_>>();
    let mut rows = Vec::new();
    if !options.is_empty() {
        rows.push(
            Row::new('\u{F2B7}', "Windows display language")
                .group("Language")
                .about("Counts after signing in again")
                .choice(options, at, move |index| {
                    sys::run(
                        "reg.exe",
                        &[
                            "add",
                            r"HKCU\Control Panel\Desktop",
                            "/v",
                            "PreferredUILanguages",
                            "/t",
                            "REG_MULTI_SZ",
                            "/d",
                            &languages[index],
                            "/f",
                        ],
                    )?;
                    Ok(())
                }),
        );
    }
    rows.push(
        Row::new('\u{E896}', "More display languages")
            .about("Installs a language pack: lpksetup")
            .open("lpksetup.exe", ""),
    );
    let mut first = true;
    let own = keyboards();
    let several = own.len() > 1;
    for (language, layout, name) in own {
        let number = u32::from_str_radix(&language, 16).unwrap_or(0);
        let mut tag = [0u16; 85];
        // SAFETY: the buffer comes with its length.
        let length = unsafe { LCIDToLocaleName(number, Some(&mut tag), 0) };
        let mut row = Row::new('\u{E765}', name.clone()).about(title(&trimmed(&tag, length)));
        if several {
            row = row.confirm(
                "Remove",
                &format!("Remove the keyboard {name}?"),
                "It can be added again.",
                move || {
                    install_keyboard(&format!("{language}:{layout}"), UNINSTALL)?;
                    Ok(After::Reload)
                },
            );
        }
        rows.push(if std::mem::take(&mut first) { row.group("Keyboards") } else { row });
    }
    let mut layouts: Vec<(String, String)> =
        sys::keys(HKEY_LOCAL_MACHINE, LAYOUTS, KEY_WOW64_64KEY)
            .into_iter()
            .filter_map(|id| {
                let name =
                    sys::text(HKEY_LOCAL_MACHINE, &format!(r"{LAYOUTS}\{id}"), "Layout Text")?;
                Some((id, name))
            })
            .collect();
    layouts.sort_by(|a, b| a.1.cmp(&b.1));
    let options = layouts.iter().map(|(_, name)| name.clone()).collect();
    rows.push(Row::new('\u{E710}', "Add a keyboard").about("Alt+Shift changes them").choice(
        options,
        None,
        move |index| {
            let id = &layouts[index].0;
            install_keyboard(&format!("{}:{id}", id.get(4..).unwrap_or(id)), 0)
        },
    ));
    let countries = countries();
    if !countries.is_empty() {
        let mut code = [0u16; 16];
        // SAFETY: the buffer comes with its length.
        let length = unsafe { GetUserDefaultGeoName(&mut code) };
        let code = trimmed(&code, length);
        let at = countries.iter().position(|(known, _)| *known == code);
        let options = countries.iter().map(|(_, name)| name.clone()).collect();
        rows.push(
            Row::new('\u{E909}', "Country or region")
                .group("Region")
                .about("Apps may show what fits it")
                .choice(options, at, move |index| {
                    // SAFETY: the string outlives the call.
                    unsafe { SetUserGeoName(&HSTRING::from(&countries[index].0))? };
                    Ok(())
                }),
        );
    }
    rows.push(
        Row::new('\u{F2B7}', "Regional format")
            .about(locale(LOCALE_SLOCALIZEDDISPLAYNAME))
            .go(Page::Formats),
    );
    const PAGES: &str = r"SYSTEM\CurrentControlSet\Control\Nls\CodePage";
    let wide = Hive::Machine.text(PAGES, "ACP").as_deref() == Some("65001");
    rows.push(
        Row::new('\u{E8D2}', "Unicode for old programs (UTF-8)")
            .group("Old programs")
            .about("Shows every script in them. Some may not work. Counts after a restart")
            .admin()
            .switch(wide, |on| {
                let system = locale_of(Some("!x-sys-default-locale"), LOCALE_IDEFAULTANSICODEPAGE);
                let page = if on { "65001".to_owned() } else { system };
                // A language without a page of its own only knows Unicode.
                let page = if page.is_empty() || page == "0" { "1252".to_owned() } else { page };
                let console = if on { "65001" } else { "437" };
                admin::ask(&[Task::text(PAGES, "ACP", &page), Task::text(PAGES, "OEMCP", console)])
            }),
    );
    rows.push(Row::new('\u{F2B7}', "Language of old programs").open("intl.cpl", ",1"));
    rows.push(Row::new('\u{E765}', "Typing").group("Related").go(Page::Typing));
    rows
}

pub fn format_rows() -> Vec<Row> {
    let choice = |row: Row, kind: u32, options: &'static [(&'static str, &'static str)]| {
        let now = locale(kind);
        let mut titles: Vec<String> =
            options.iter().map(|(_, title)| (*title).to_owned()).collect();
        let mut at = options.iter().position(|(value, _)| *value == now);
        if at.is_none() && !now.is_empty() {
            at = Some(titles.len());
            titles.push(now);
        }
        row.choice(titles, at, move |index| match options.get(index) {
            Some((value, _)) => set_locale(kind, value),
            None => Ok(()),
        })
    };
    vec![
        Row::new('\u{F2B7}', "Format")
            .group("Regional format")
            .text(locale(LOCALE_SNATIVELANGUAGENAME)),
        choice(
            Row::new('\u{E787}', "Short date").group("Date and time"),
            LOCALE_SSHORTDATE,
            &[
                ("M/d/yyyy", "12/25/2026"),
                ("dd/MM/yyyy", "25/12/2026"),
                ("dd.MM.yyyy", "25.12.2026"),
                ("yyyy-MM-dd", "2026-12-25"),
                ("dd-MMM-yy", "25-Dec-26"),
            ],
        ),
        choice(
            Row::new('\u{E787}', "Long date"),
            LOCALE_SLONGDATE,
            &[
                ("dddd, MMMM d, yyyy", "Friday, December 25, 2026"),
                ("dddd, d MMMM yyyy", "Friday, 25 December 2026"),
                ("MMMM d, yyyy", "December 25, 2026"),
                ("d MMMM yyyy", "25 December 2026"),
            ],
        ),
        choice(
            Row::new('\u{E823}', "Short time"),
            LOCALE_SSHORTTIME,
            &[
                ("h:mm tt", "2:05 PM"),
                ("hh:mm tt", "02:05 PM"),
                ("H:mm", "14:05"),
                ("HH:mm", "14:05 (09:05)"),
            ],
        ),
        choice(
            Row::new('\u{E823}', "Long time"),
            LOCALE_STIMEFORMAT,
            &[
                ("h:mm:ss tt", "2:05:09 PM"),
                ("hh:mm:ss tt", "02:05:09 PM"),
                ("H:mm:ss", "14:05:09"),
                ("HH:mm:ss", "14:05:09 (09:05:09)"),
            ],
        ),
        choice(
            Row::new('\u{E787}', "First day of the week"),
            LOCALE_IFIRSTDAYOFWEEK,
            &[
                ("0", "Monday"),
                ("1", "Tuesday"),
                ("2", "Wednesday"),
                ("3", "Thursday"),
                ("4", "Friday"),
                ("5", "Saturday"),
                ("6", "Sunday"),
            ],
        ),
        choice(
            Row::new('\u{E8EF}', "Decimal sign").group("Numbers"),
            LOCALE_SDECIMAL,
            &[(".", "Point: 1.5"), (",", "Comma: 1,5")],
        ),
        choice(Row::new('\u{ECC6}', "Units"), LOCALE_IMEASURE, &[("0", "Metric"), ("1", "US")]),
        Row::new('\u{E713}', "All formats").group("More").open("intl.cpl", ""),
    ]
}

// Speech

const VOICES: &str = r"SOFTWARE\Microsoft\Speech\Voices\Tokens";
const OWN_VOICE: &str = r"Software\Microsoft\Speech\Voices";

pub fn speech_rows() -> Vec<Row> {
    let voices: Vec<(String, String)> = sys::keys(HKEY_LOCAL_MACHINE, VOICES, KEY_WOW64_64KEY)
        .into_iter()
        .filter_map(|key| {
            let name = Hive::Machine.text(&format!(r"{VOICES}\{key}"), "")?;
            Some((format!(r"HKEY_LOCAL_MACHINE\{VOICES}\{key}"), name))
        })
        .collect();
    let mut rows = Vec::new();
    if !voices.is_empty() {
        let now = Hive::User.text(OWN_VOICE, "DefaultTokenId");
        let at = voices.iter().position(|(id, _)| Some(id) == now.as_ref()).or(Some(0));
        let options = voices.iter().map(|(_, name)| name.clone()).collect();
        rows.push(Row::new('\u{E720}', "Voice").group("Voices").choice(
            options,
            at,
            move |index| Hive::User.set_text(OWN_VOICE, "DefaultTokenId", &voices[index].0),
        ));
    }
    // From -10 to 10, stored as a number without a sign.
    let speed = Hive::User.number(OWN_VOICE, "DefaultTTSRate").unwrap_or(0) as i32;
    rows.push(Row::new('\u{E945}', "Speed").slider(
        (speed.clamp(-10, 10) + 10) as f32 / 20.0,
        |level| format!("{:+}", (level * 20.0).round() as i32 - 10),
        |level| {
            let speed = (level * 20.0).round() as i32 - 10;
            Hive::User.set_number(OWN_VOICE, "DefaultTTSRate", speed as u32)
        },
    ));
    rows.push(Row::new('\u{E768}', "Listen to it").button("Play", || {
        // SAFETY: COM is initialized on this thread, and the string outlives the call.
        unsafe {
            let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL)?;
            let text = HSTRING::from("You have selected this voice.");
            voice.Speak(&text, SPF_DEFAULT.0 as u32, None)?;
        }
        Ok(After::Stay)
    }));
    rows.push(
        Row::new('\u{E720}', "Speech Recognition")
            .group("Related")
            .open("control.exe", "/name Microsoft.SpeechRecognition"),
    );
    rows.push(Row::new('\u{E720}', "Microphone").go(Page::Sound));
    rows.push(Row::new('\u{E8D7}', "Privacy of speech").go(Page::SpeechPrivacy));
    rows.push(Row::new('\u{F0B2}', "Narrator").go(Page::Narrator));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_are_sorted_by_their_distance() {
        assert_eq!(offset("(UTC+03:00) Baghdad"), 180);
        assert_eq!(offset("(UTC-03:30) Newfoundland"), -210);
        assert_eq!(offset("(UTC) Coordinated Universal Time"), 0);
        let zones = zones();
        assert!(zones.iter().any(|(key, _)| key == "Arabic Standard Time"));
    }

    #[test]
    fn dates_there_and_back() {
        for text in ["1970-01-01T00:00:00Z", "2026-12-25T14:30:05Z", "2028-02-29T23:59:59Z"] {
            assert_eq!(iso(parse_iso(text).unwrap()), text);
        }
        assert_eq!(parse_iso("2026-12-25 14:30"), parse_iso("2026-12-25T14:30:00Z"));
        for bad in ["", "2026-13-01 00:00", "2026-01-01", "25.12.2026 14:30", "2026-12-25 25:00"] {
            assert_eq!(parse_iso(bad), None, "{bad}");
        }
    }

    #[test]
    fn languages_and_countries() {
        assert!(!display_languages().is_empty());
        assert!(countries().iter().any(|(code, _)| code == "IQ"));
        assert!(!keyboards().is_empty());
    }
}
