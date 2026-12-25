use std::ffi::c_void;

use anyhow::Result;
use rs_ipc::config::{ColorFilter, Config};
use windows::{
    Win32::UI::{
        Accessibility::{
            FILTERKEYS, HCF_CONFIRMHOTKEY, HCF_HIGHCONTRASTON, HCF_HOTKEYACTIVE, HCF_HOTKEYSOUND,
            HIGHCONTRASTW, MOUSEKEYS, SKF_CONFIRMHOTKEY, SKF_HOTKEYACTIVE, SKF_HOTKEYSOUND,
            SKF_STICKYKEYSON, SOUNDSENTRYW, SSF_SOUNDSENTRYON, SSWF_DISPLAY, SSWF_NONE, SSWF_TITLE,
            SSWF_WINDOW, STICKYKEYS, TOGGLEKEYS,
        },
        WindowsAndMessaging::{
            GetCaretBlinkTime, SPI_GETACTIVEWINDOWTRACKING, SPI_GETACTIVEWNDTRKTIMEOUT,
            SPI_GETACTIVEWNDTRKZORDER, SPI_GETCARETWIDTH, SPI_GETCURSORSHADOW, SPI_GETFILTERKEYS,
            SPI_GETHIGHCONTRAST, SPI_GETKEYBOARDCUES, SPI_GETMESSAGEDURATION,
            SPI_GETMOUSECLICKLOCK, SPI_GETMOUSECLICKLOCKTIME, SPI_GETMOUSEKEYS, SPI_GETMOUSESONAR,
            SPI_GETMOUSETRAILS, SPI_GETMOUSEVANISH, SPI_GETSNAPTODEFBUTTON, SPI_GETSOUNDSENTRY,
            SPI_GETSTICKYKEYS, SPI_GETTOGGLEKEYS, SPI_SETACTIVEWINDOWTRACKING,
            SPI_SETACTIVEWNDTRKTIMEOUT, SPI_SETACTIVEWNDTRKZORDER, SPI_SETCARETWIDTH,
            SPI_SETCURSORSHADOW, SPI_SETFILTERKEYS, SPI_SETHIGHCONTRAST, SPI_SETKEYBOARDCUES,
            SPI_SETMESSAGEDURATION, SPI_SETMOUSECLICKLOCK, SPI_SETMOUSECLICKLOCKTIME,
            SPI_SETMOUSEKEYS, SPI_SETMOUSESONAR, SPI_SETMOUSETRAILS, SPI_SETMOUSEVANISH,
            SPI_SETSNAPTODEFBUTTON, SPI_SETSOUNDSENTRY, SPI_SETSTICKYKEYS, SPI_SETTOGGLEKEYS,
            SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetCaretBlinkTime,
            SystemParametersInfoW,
        },
    },
    core::{BOOL, PWSTR},
};

use super::{
    Flag, Hive, children,
    input::{double_click_row, number_as_pointer, repeat_rows},
    names, number_choice,
    personal::{animation_row, cursor_row, transparency_row},
};
use crate::{
    model::{After, Change, Control, Page, Row},
    sys,
};

// From winuser.h. The crate leaves them out.
const FKF_FILTERKEYSON: u32 = 0x01;
const TKF_TOGGLEKEYSON: u32 = 0x01;
const MKF_MOUSEKEYSON: u32 = 0x01;
const MKF_HOTKEYACTIVE: u32 = 0x04;
const MKF_CONFIRMHOTKEY: u32 = 0x08;
const MKF_INDICATOR: u32 = 0x20;
const MKF_MODIFIERS: u32 = 0x40;
const MKF_REPLACENUMBERS: u32 = 0x80;

pub fn rows() -> Vec<Row> {
    let mut rows = children(
        Page::Accessibility,
        &[
            (Page::TextSize, "Bigger text everywhere"),
            (Page::VisualEffects, "Scroll bars, transparency, animations"),
            (Page::PointerLook, "Color and size of the pointer"),
            (Page::TextCursor, "Color, size and blinking"),
            (Page::Magnifier, "Zoom in on the screen"),
            (Page::ColorFilters, "Grayscale, inverted, color blindness"),
            (Page::Contrast, "Few and strong colors"),
            (Page::Narrator, "Reads the screen aloud"),
            (Page::AudioHelp, "Mono, flashes instead of sounds"),
            (Page::Captions, "How subtitles look"),
            (Page::SpeechHelp, "Voice access, dictation"),
            (Page::KeyboardHelp, "Sticky, filter and toggle keys"),
            (Page::MouseKeys, "Keypad as a mouse, click lock"),
        ],
    );
    for (page, title) in [
        (Page::TextSize, "Vision"),
        (Page::AudioHelp, "Hearing"),
        (Page::SpeechHelp, "Interaction"),
    ] {
        let row = rows
            .iter_mut()
            .find(|row| matches!(&row.control, Control::Go(place) if place.page == page));
        if let Some(row) = row {
            row.group = Some(title);
        }
    }
    rows
}

/// A switch behind `SystemParametersInfo` whose new value is passed as a pointer.
fn pointer_flag(
    row: Row,
    get: SYSTEM_PARAMETERS_INFO_ACTION,
    set: SYSTEM_PARAMETERS_INFO_ACTION,
) -> Row {
    row.switch(sys::parameter::<BOOL>(get).as_bool(), move |on| {
        sys::set_parameter(set, 0, number_as_pointer(on.into()))
    })
}

/// The same, but the new value is the number.
fn number_flag(
    row: Row,
    get: SYSTEM_PARAMETERS_INFO_ACTION,
    set: SYSTEM_PARAMETERS_INFO_ACTION,
) -> Row {
    row.switch(sys::parameter::<BOOL>(get).as_bool(), move |on| {
        sys::set_parameter(set, on.into(), None)
    })
}

/// Structures with their own size in front, as this group of settings uses them.
fn structure<T>(action: SYSTEM_PARAMETERS_INFO_ACTION, mut value: T) -> T {
    let size = size_of::<T>() as u32;
    let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    // SAFETY: the callers pass the structure that belongs to `action`, with its size set.
    let _ = unsafe { SystemParametersInfoW(action, size, Some((&raw mut value).cast()), none) };
    value
}

fn set_structure<T>(action: SYSTEM_PARAMETERS_INFO_ACTION, mut value: T) -> Result<()> {
    sys::set_parameter(action, size_of::<T>() as u32, Some((&raw mut value).cast::<c_void>()))
}

// Vision

pub fn text_rows() -> Vec<Row> {
    const KEY: &str = r"Software\Microsoft\Accessibility";
    const SIZES: [u32; 9] = [100, 110, 120, 130, 140, 150, 175, 200, 225];
    let now = Hive::User.number(KEY, "TextScaleFactor").unwrap_or(100);
    let at = SIZES.iter().position(|size| *size == now);
    vec![
        Row::new('\u{E8D2}', "Text size").about("In programs that follow Windows").choice(
            SIZES.iter().map(|size| format!("{size}%")).collect(),
            at,
            |index| {
                Hive::User.set_number(KEY, "TextScaleFactor", SIZES[index])?;
                sys::broadcast("TextScaleFactor");
                Ok(())
            },
        ),
        Row::new('\u{E8D3}', "Everything bigger")
            .group("Related")
            .about("The scale of the screen, also in rs-shell")
            .go(Page::Display),
        Row::new('\u{E71E}', "Magnifier").go(Page::Magnifier),
    ]
}

pub fn effect_rows() -> Vec<Row> {
    const SECONDS: [u32; 6] = [5, 7, 15, 30, 60, 300];
    let now = sys::parameter::<u32>(SPI_GETMESSAGEDURATION);
    vec![
        Flag::user(r"Control Panel\Accessibility", "DynamicScrollbars")
            .values(0, 1)
            .row(Row::new('\u{EC8F}', "Always show scroll bars").about("In apps from the Store")),
        transparency_row(),
        animation_row(),
        Row::new('\u{E823}', "Dismiss notifications after").choice(
            SECONDS
                .iter()
                .map(|time| match time {
                    60.. => format!("{} min", time / 60),
                    _ => format!("{time} seconds"),
                })
                .collect(),
            SECONDS.iter().position(|time| *time == now),
            |index| {
                sys::set_parameter(SPI_SETMESSAGEDURATION, 0, number_as_pointer(SECONDS[index]))?;
                sys::set_own("notifications", "seconds", i64::from(SECONDS[index]))
            },
        ),
        Row::new('\u{E7F4}', "Display").group("Related").go(Page::Display),
        Row::new('\u{EA8F}', "Notifications").go(Page::Notifications),
    ]
}

pub fn pointer_rows() -> Vec<Row> {
    const CURSORS: &str = r"Control Panel\Cursors";
    /// Not in the documentation: how large the pointer is, in pixels.
    const SET_CURSOR_SIZE: SYSTEM_PARAMETERS_INFO_ACTION = SYSTEM_PARAMETERS_INFO_ACTION(0x2029);
    let size = Hive::User.number(CURSORS, "CursorBaseSize").unwrap_or(32).clamp(32, 256);
    let trail = sys::parameter::<i32>(SPI_GETMOUSETRAILS);
    let mut rows = vec![
        cursor_row(),
        Row::new('\u{E8B0}', "Size").slider(
            (size - 32) as f32 / 224.0,
            |level| format!("{}", (level * 14.0).round() + 1.0),
            |level| {
                let size = (level * 14.0).round() as u32 * 16 + 32;
                Hive::User.set_number(CURSORS, "CursorBaseSize", size)?;
                sys::set_parameter(SET_CURSOR_SIZE, 0, number_as_pointer(size))
            },
        ),
        pointer_flag(
            Row::new('\u{E8B0}', "Ctrl shows where the pointer is").group("Finding it"),
            SPI_GETMOUSESONAR,
            SPI_SETMOUSESONAR,
        ),
        pointer_flag(Row::new('\u{E8B0}', "Shadow"), SPI_GETCURSORSHADOW, SPI_SETCURSORSHADOW),
        Row::new('\u{E8B0}', "Trail")
            .about("Shows where it was a moment ago")
            .switch(trail > 1, |on| {
                sys::set_parameter(SPI_SETMOUSETRAILS, if on { 7 } else { 0 }, None)
            }),
    ];
    if trail > 1 {
        rows.push(Row::new('\u{E8B0}', "Length of the trail").slider(
            (trail.clamp(2, 7) - 2) as f32 / 5.0,
            |level| format!("{}", (level * 5.0).round() + 2.0),
            |level| sys::set_parameter(SPI_SETMOUSETRAILS, (level * 5.0).round() as u32 + 2, None),
        ));
    }
    rows.push(
        Flag::user(CURSORS, "GestureVisualization")
            .values(31, 0)
            .on_by_default()
            .row(Row::new('\u{E815}', "A circle where I touch the screen").group("Touch")),
    );
    rows.push(
        Flag::user(CURSORS, "ContactVisualization")
            .values(2, 1)
            .row(Row::new('\u{E815}', "Make the circle darker and larger")),
    );
    rows.push(Row::new('\u{E962}', "Mouse").group("Related").go(Page::Mouse));
    rows.push(Row::new('\u{E8AC}', "Text cursor").go(Page::TextCursor));
    rows
}

pub fn cursor_rows() -> Vec<Row> {
    const INDICATOR: &str = r"Software\Microsoft\Accessibility\CursorIndicator";
    const COLORS: [u32; 7] = [0xb146c2, 0xbad80a, 0xfff100, 0xffb900, 0xff0097, 0x00b7c3, 0x10893e];
    let width = sys::parameter::<u32>(SPI_GETCARETWIDTH);
    // SAFETY: no arguments.
    let blink = unsafe { GetCaretBlinkTime() };
    // Windows keeps it as 0x00BBGGRR.
    let swap = |color: u32| {
        let [_, a, b, c] = color.to_be_bytes();
        u32::from_be_bytes([0, c, b, a])
    };
    let color = Hive::User.number(INDICATOR, "IndicatorColor").map(swap);
    let kinds = sys::text(
        Hive::User.root(),
        r"Software\Microsoft\Windows NT\CurrentVersion\Accessibility",
        "Configuration",
    )
    .unwrap_or_default();
    vec![
        Row::new('\u{E8AC}', "Text cursor indicator")
            .group("Indicator")
            .about("Two colored drops at the cursor")
            .switch(kinds.contains("cursorindicator"), |on| set_assistant("cursorindicator", on)),
        Row::new('\u{E740}', "Size of the indicator").slider(
            (Hive::User.number(INDICATOR, "IndicatorType").unwrap_or(1).clamp(1, 5) - 1) as f32
                / 4.0,
            |level| format!("{}", (level * 4.0).round() + 1.0),
            |level| {
                let size = (level * 4.0).round() as u32 + 1;
                Hive::User.set_number(INDICATOR, "IndicatorType", size)
            },
        ),
        Row::new('\u{E790}', "Color of the indicator").act(
            Control::Swatches(
                COLORS.to_vec(),
                color
                    .and_then(|color| COLORS.iter().position(|one| *one == color))
                    .unwrap_or(usize::MAX),
            ),
            move |change| {
                let Change::Pick(index) = change else { return Ok(After::Stay) };
                Hive::User.set_number(INDICATOR, "IndicatorColor", swap(COLORS[index]))?;
                Ok(After::Reload)
            },
        ),
        Row::new('\u{E8AC}', "Thickness").group("Cursor").slider(
            (width.clamp(1, 20) - 1) as f32 / 19.0,
            |level| format!("{}", (level * 19.0).round() + 1.0),
            |level| {
                let width = (level * 19.0).round() as u32 + 1;
                sys::set_parameter(SPI_SETCARETWIDTH, 0, number_as_pointer(width))
            },
        ),
        Row::new('\u{E8AC}', "Blinking").choice(
            names(&["Not at all", "Slow", "Normal", "Fast"]),
            match blink {
                u32::MAX => Some(0),
                800.. => Some(1),
                400..800 => Some(2),
                _ => Some(3),
            },
            |index| {
                let time = [u32::MAX, 1200, 530, 200][index];
                // SAFETY: no pointers are passed.
                unsafe { SetCaretBlinkTime(time)? };
                let text = if index == 0 { "-1".into() } else { time.to_string() };
                Hive::User.set_text(r"Control Panel\Desktop", "CursorBlinkRate", &text)
            },
        ),
    ]
}

/// Starts or ends one of the helpers of Windows, and remembers it for the next sign-in.
fn set_assistant(name: &str, on: bool) -> Result<()> {
    const KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Accessibility";
    let list = Hive::User.text(KEY, "Configuration").unwrap_or_default();
    let mut parts: Vec<&str> =
        list.split(',').filter(|part| !part.is_empty() && *part != name).collect();
    if on {
        parts.push(name);
    }
    Hive::User.set_text(KEY, "Configuration", &parts.join(","))?;
    let program = match name {
        "narrator" => "Narrator.exe",
        "magnifierpane" => "Magnify.exe",
        "osk" => "osk.exe",
        // The keeper of these helpers looks at the list and starts what is missing.
        _ => return Ok(rs_ui::shell::launch("AtBroker.exe")?),
    };
    if on {
        rs_ui::shell::launch(program)?;
    } else {
        // Fails if it does not run, which is what is wanted.
        let _ = sys::run("taskkill.exe", &["/im", program]);
    }
    Ok(())
}

/// Two switches: before anybody has signed in, for all users, and after signing in.
fn start_rows(name: &'static str) -> [Row; 2] {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Accessibility";
    let listed = |hive: Hive| {
        let list = hive.text(KEY, "Configuration").unwrap_or_default();
        list.split(',').any(|part| part == name)
    };
    let change = move |hive: Hive, on: bool| -> Result<()> {
        let list = hive.text(KEY, "Configuration").unwrap_or_default();
        let mut parts: Vec<&str> =
            list.split(',').filter(|part| !part.is_empty() && *part != name).collect();
        if on {
            parts.push(name);
        }
        let list = parts.join(",");
        match hive {
            Hive::User => hive.set_text(KEY, "Configuration", &list),
            Hive::Machine => {
                crate::admin::ask(&[crate::admin::Task::text(KEY, "Configuration", &list)])
            }
        }
    };
    [
        Row::new('\u{E72E}', "Start before signing in")
            .group("Start")
            .admin()
            .switch(listed(Hive::Machine), move |on| change(Hive::Machine, on)),
        Row::new('\u{E77B}', "Start after signing in")
            .switch(listed(Hive::User), move |on| change(Hive::User, on)),
    ]
}

fn is_assistant_on(name: &str) -> bool {
    let key = r"Software\Microsoft\Windows NT\CurrentVersion\Accessibility";
    let list = Hive::User.text(key, "Configuration").unwrap_or_default();
    list.split(',').any(|part| part == name)
}

pub fn magnifier_rows() -> Vec<Row> {
    const KEY: &str = r"Software\Microsoft\ScreenMagnifier";
    let flag = |name: &str| Flag::user(KEY, name);
    let mut rows = vec![
        Row::new('\u{E71E}', "Magnifier")
            .about("Win and + zooms in, Win and - out, Win+Esc ends it")
            .switch(is_assistant_on("magnifierpane"), |on| set_assistant("magnifierpane", on)),
        number_choice(
            Row::new('\u{E71E}', "Zoom").group("Zoom"),
            Hive::User,
            KEY,
            "Magnification",
            &[
                (100, "100%"),
                (150, "150%"),
                (200, "200%"),
                (300, "300%"),
                (400, "400%"),
                (800, "800%"),
            ],
            200,
        ),
        number_choice(
            Row::new('\u{E71E}', "Each step"),
            Hive::User,
            KEY,
            "ZoomIncrement",
            &[(5, "5%"), (10, "10%"), (25, "25%"), (50, "50%"), (100, "100%"), (200, "200%")],
            100,
        ),
        number_choice(
            Row::new('\u{E7F4}', "View"),
            Hive::User,
            KEY,
            "MagnificationMode",
            &[(1, "At the edge of the screen"), (2, "The whole screen"), (3, "A lens")],
            2,
        ),
        flag("FollowMouse")
            .on_by_default()
            .row(Row::new('\u{E8B0}', "Follow the pointer").group("What it follows")),
        flag("FollowFocus").row(Row::new('\u{E765}', "Follow the keyboard")),
        flag("FollowCaret").row(Row::new('\u{E8AC}', "Follow the text cursor")),
        flag("FollowNarrator").row(Row::new('\u{F0B2}', "Follow Narrator")),
        flag("Invert").row(Row::new('\u{E793}', "Invert colors").group("Look")),
        flag("UseBitmapSmoothing").on_by_default().row(Row::new('\u{E8D2}', "Smooth edges")),
        Row::new('\u{E8D2}', "Text size").group("Related").go(Page::TextSize),
    ];
    rows.splice(1..1, start_rows("magnifierpane"));
    rows
}

pub fn filter_rows() -> Vec<Row> {
    let now = Config::load().unwrap_or_default().screen.filter;
    let mut rows: Vec<Row> = ColorFilter::ALL
        .into_iter()
        .map(|(filter, key, title)| {
            Row::new('\u{E790}', title).switch(now == filter, move |on| {
                let key = if on { key } else { "none" };
                sys::set_own("screen", "filter", key)
            })
        })
        .collect();
    rows[0].about = "Colors as they are".into();
    rows[0].group = Some("Filter for the whole screen");
    rows.push(Row::new('\u{F08C}', "Night light and tint").group("Related").go(Page::NightLight));
    rows.push(Row::new('\u{E793}', "Contrast themes").go(Page::Contrast));
    rows
}

pub fn contrast_rows() -> Vec<Row> {
    let empty =
        || HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    let now = structure(SPI_GETHIGHCONTRAST, empty());
    let on = now.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0;
    let set = |on: bool, scheme: Option<&str>| -> Result<()> {
        let mut new = structure(
            SPI_GETHIGHCONTRAST,
            HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() },
        );
        if on {
            new.dwFlags |= HCF_HIGHCONTRASTON;
        } else {
            new.dwFlags.0 &= !HCF_HIGHCONTRASTON.0;
        }
        let mut name: Vec<u16> = scheme.unwrap_or_default().encode_utf16().chain([0]).collect();
        if scheme.is_some() {
            new.lpszDefaultScheme = PWSTR(name.as_mut_ptr());
        }
        set_structure(SPI_SETHIGHCONTRAST, new)
    };
    // What Windows calls them, and what it shows.
    let themes = [
        ("High Contrast Black", "Aquatic"),
        ("High Contrast White", "Desert"),
        ("High Contrast #1", "Dusk"),
        ("High Contrast #2", "Night sky"),
    ];
    let mut rows = vec![
        Row::new('\u{E793}', "Contrast theme")
            .about("Few and strong colors. The screen flickers for a moment")
            .switch(on, move |on| set(on, None)),
    ];
    for (index, (scheme, title)) in themes.into_iter().enumerate() {
        let mut row = Row::new('\u{E790}', title).button("Apply", move || {
            set(true, Some(scheme))?;
            Ok(After::Reload)
        });
        if index == 0 {
            row = row.group("Themes");
        }
        rows.push(row);
    }
    // One switch for each of the flags about the keys.
    let flags = [
        ("Left Alt + left Shift + Print switches it", '\u{E765}', HCF_HOTKEYACTIVE.0),
        ("Tell me when the keys were pressed", '\u{EA8F}', HCF_CONFIRMHOTKEY.0),
        ("Play a sound then", '\u{E767}', HCF_HOTKEYSOUND.0),
    ];
    for (index, (title, glyph, bit)) in flags.into_iter().enumerate() {
        let mut row = Row::new(glyph, title).switch(now.dwFlags.0 & bit != 0, move |on| {
            let mut new = structure(
                SPI_GETHIGHCONTRAST,
                HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() },
            );
            new.dwFlags.0 = if on { new.dwFlags.0 | bit } else { new.dwFlags.0 & !bit };
            set_structure(SPI_SETHIGHCONTRAST, new)
        });
        if index == 0 {
            row = row.group("Keyboard");
        }
        rows.push(row);
    }
    rows
}

pub fn narrator_rows() -> Vec<Row> {
    const KEY: &str = r"Software\Microsoft\Narrator";
    const ROAM: &str = r"Software\Microsoft\Narrator\NoRoam";
    let flag = |name: &str| Flag::user(KEY, name).on_by_default();
    let mut rows = vec![
        Row::new('\u{F0B2}', "Narrator")
            .about("Reads the screen aloud. Win+Ctrl+Enter")
            .switch(is_assistant_on("narrator"), |on| set_assistant("narrator", on)),
        Flag::user(ROAM, "WinEnterLaunchEnabled")
            .on_by_default()
            .row(Row::new('\u{E765}', "The keys start it")),
        Row::new('\u{E767}', "Speed").group("Voice").slider(
            Hive::User.number(KEY, "SpeechSpeed").unwrap_or(10).min(20) as f32 / 20.0,
            |level| format!("{}", (level * 20.0).round()),
            |level| Hive::User.set_number(KEY, "SpeechSpeed", (level * 20.0).round() as u32),
        ),
        Row::new('\u{E767}', "Pitch").slider(
            Hive::User.number(KEY, "SpeechPitch").unwrap_or(10).min(20) as f32 / 20.0,
            |level| format!("{}", (level * 20.0).round()),
            |level| Hive::User.set_number(KEY, "SpeechPitch", (level * 20.0).round() as u32),
        ),
        Flag::user(ROAM, "DuckAudio")
            .on_by_default()
            .row(Row::new('\u{E74F}', "Other apps get quieter while it speaks")),
        number_choice(
            Row::new('\u{E8D3}', "How much it tells").group("What it reads"),
            Hive::User,
            ROAM,
            "UserVerbosityLevel",
            &[
                (1, "Text only"),
                (2, "Some details of controls"),
                (3, "All details of controls"),
                (4, "Some details of text"),
                (5, "All details of text"),
            ],
            3,
        ),
        flag("IntonationPause").row(Row::new('\u{E8D3}', "Pause at punctuation")),
        flag("ReadHints").row(Row::new('\u{E82F}', "Tell how controls are used")),
        flag("PlayAudioCues").row(Row::new('\u{E767}', "Sounds for common actions")),
        Flag::user(KEY, "EchoChars")
            .on_by_default()
            .row(Row::new('\u{E765}', "Letters, numbers and punctuation").group("While I type")),
        Flag::user(KEY, "EchoWords").on_by_default().row(Row::new('\u{E765}', "Words")),
        Flag::user(ROAM, "EchoToggleKeys")
            .on_by_default()
            .row(Row::new('\u{E765}', "Caps Lock and Num Lock")),
        Flag::user(KEY, "InteractionMouse")
            .row(Row::new('\u{E8B0}', "Read what is under the pointer").group("Mouse and cursor")),
        flag("NarratorCursorHighlight").row(Row::new('\u{E8AC}', "Show the Narrator cursor")),
        flag("CoupleNarratorCursorKeyboard")
            .row(Row::new('\u{E8AC}', "The keyboard focus follows it")),
    ];
    rows.splice(1..1, start_rows("narrator"));
    rows
}

// Hearing

pub fn audio_rows() -> Vec<Row> {
    let empty = || SOUNDSENTRYW { cbSize: size_of::<SOUNDSENTRYW>() as u32, ..Default::default() };
    let now = structure(SPI_GETSOUNDSENTRY, empty());
    let on = now.dwFlags.0 & SSF_SOUNDSENTRYON.0 != 0;
    let kinds = [SSWF_NONE, SSWF_TITLE, SSWF_WINDOW, SSWF_DISPLAY];
    let at = if on { kinds.iter().position(|kind| *kind == now.iWindowsEffect) } else { Some(0) };
    vec![
        super::sound::mono_row(),
        Row::new('\u{E7F4}', "Flash when Windows makes a sound").choice(
            names(&["Never", "The title bar", "The window in front", "The whole screen"]),
            at,
            move |index| {
                let mut new = structure(
                    SPI_GETSOUNDSENTRY,
                    SOUNDSENTRYW { cbSize: size_of::<SOUNDSENTRYW>() as u32, ..Default::default() },
                );
                new.iWindowsEffect = kinds[index];
                if index > 0 {
                    new.dwFlags |= SSF_SOUNDSENTRYON;
                } else {
                    new.dwFlags.0 &= !SSF_SOUNDSENTRYON.0;
                }
                set_structure(SPI_SETSOUNDSENTRY, new)
            },
        ),
        Row::new('\u{E767}', "Sound").group("Related").go(Page::Sound),
        Row::new('\u{E9E9}', "Volume mixer").go(Page::Mixer),
    ]
}

pub fn caption_rows() -> Vec<Row> {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\ClosedCaptioning";
    let choice =
        |row, name, options: &[(u32, &str)]| number_choice(row, Hive::User, KEY, name, options, 0);
    let colors: [(u32, &str); 9] = [
        (0, "As in the video"),
        (1, "White"),
        (2, "Black"),
        (3, "Red"),
        (4, "Green"),
        (5, "Blue"),
        (6, "Yellow"),
        (7, "Magenta"),
        (8, "Cyan"),
    ];
    let opacity: [(u32, &str); 5] = [
        (0, "As in the video"),
        (1, "Solid"),
        (2, "Translucent"),
        (3, "More translucent"),
        (4, "Invisible"),
    ];
    vec![
        Row::new('\u{E7F0}', "Live captions")
            .about("Writes down what is said. Win+Ctrl+L")
            .open("LiveCaptions.exe", ""),
        choice(Row::new('\u{E790}', "Color").group("Text"), "CaptionColor", &colors),
        choice(Row::new('\u{E81E}', "Opacity"), "CaptionOpacity", &opacity),
        choice(
            Row::new('\u{E8D2}', "Size"),
            "CaptionSize",
            &[(0, "As in the video"), (1, "50%"), (2, "100%"), (3, "150%"), (4, "200%")],
        ),
        choice(
            Row::new('\u{E8D2}', "Font"),
            "CaptionFontStyle",
            &[
                (0, "As in the video"),
                (1, "Mono serif"),
                (2, "Serif"),
                (3, "Mono sans serif"),
                (4, "Sans serif"),
                (5, "Casual"),
                (6, "Cursive"),
                (7, "Small capitals"),
            ],
        ),
        choice(
            Row::new('\u{E8D2}', "Effect"),
            "CaptionEdgeEffect",
            &[
                (0, "As in the video"),
                (1, "None"),
                (2, "Raised"),
                (3, "Pressed"),
                (4, "Uniform"),
                (5, "Shadow"),
            ],
        ),
        choice(
            Row::new('\u{E790}', "Background color").group("Behind the text"),
            "BackgroundColor",
            &colors,
        ),
        choice(Row::new('\u{E81E}', "Background opacity"), "BackgroundOpacity", &opacity),
        choice(Row::new('\u{E790}', "Window color"), "RegionColor", &colors),
        choice(Row::new('\u{E81E}', "Window opacity"), "RegionOpacity", &opacity),
    ]
}

// Interaction

pub fn speech_rows() -> Vec<Row> {
    let mut rows = vec![
        Row::new('\u{E720}', "Voice access")
            .about("Controls the computer with words")
            .open("VoiceAccess.exe", ""),
        Row::new('\u{E720}', "Speech Recognition")
            .about("The older one, for more languages")
            .open("control.exe", "/name Microsoft.SpeechRecognition"),
        Row::new('\u{E720}', "Speech and voices").group("Related").go(Page::Speech),
        Row::new('\u{E8D7}', "Privacy of speech").go(Page::SpeechPrivacy),
    ];
    rows.splice(1..1, start_rows("voiceaccess"));
    rows
}

fn sticky() -> STICKYKEYS {
    let empty = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, ..Default::default() };
    structure(SPI_GETSTICKYKEYS, empty)
}

fn filter() -> FILTERKEYS {
    let empty = FILTERKEYS { cbSize: size_of::<FILTERKEYS>() as u32, ..Default::default() };
    structure(SPI_GETFILTERKEYS, empty)
}

fn toggle() -> TOGGLEKEYS {
    let empty = TOGGLEKEYS { cbSize: size_of::<TOGGLEKEYS>() as u32, ..Default::default() };
    structure(SPI_GETTOGGLEKEYS, empty)
}

/// One bit of the flags of the sticky keys.
fn sticky_flag(row: Row, bit: u32) -> Row {
    row.switch(sticky().dwFlags.0 & bit != 0, move |on| {
        let mut keys = sticky();
        if on {
            keys.dwFlags.0 |= bit;
        } else {
            keys.dwFlags.0 &= !bit;
        }
        set_structure(SPI_SETSTICKYKEYS, keys)
    })
}

pub fn keyboard_rows() -> Vec<Row> {
    let mut rows = vec![
        sticky_flag(
            Row::new('\u{E752}', "Sticky keys")
                .group("Sticky keys")
                .about("Ctrl, Shift and Alt can be pressed one after the other"),
            SKF_STICKYKEYSON.0,
        ),
        sticky_flag(
            Row::new('\u{E752}', "Shift five times starts them").about("Gets in the way of games"),
            SKF_HOTKEYACTIVE.0,
        ),
        sticky_flag(
            Row::new('\u{EA8F}', "Ask when they are started that way"),
            SKF_CONFIRMHOTKEY.0,
        ),
        sticky_flag(Row::new('\u{E767}', "Play a sound then"), SKF_HOTKEYSOUND.0),
        Row::new('\u{E765}', "Filter keys")
            .group("Filter and toggle keys")
            .about("Ignores short and repeated presses")
            .switch(filter().dwFlags & FKF_FILTERKEYSON != 0, |on| {
                let mut keys = filter();
                if on {
                    keys.dwFlags |= FKF_FILTERKEYSON;
                } else {
                    keys.dwFlags &= !FKF_FILTERKEYSON;
                }
                set_structure(SPI_SETFILTERKEYS, keys)
            }),
        Row::new('\u{E767}', "Toggle keys")
            .about("A sound for Caps Lock, Num Lock and Scroll Lock")
            .switch(toggle().dwFlags & TKF_TOGGLEKEYSON != 0, |on| {
                let mut keys = toggle();
                if on {
                    keys.dwFlags |= TKF_TOGGLEKEYSON;
                } else {
                    keys.dwFlags &= !TKF_TOGGLEKEYSON;
                }
                set_structure(SPI_SETTOGGLEKEYS, keys)
            }),
        pointer_flag(
            Row::new('\u{E8D2}', "Always underline the letters of Alt").group("Screen"),
            SPI_GETKEYBOARDCUES,
            SPI_SETKEYBOARDCUES,
        ),
        Row::new('\u{E92E}', "Keyboard on the screen")
            .about("Win+Ctrl+O")
            .switch(is_assistant_on("osk"), |on| set_assistant("osk", on)),
    ];
    let mut repeat = repeat_rows();
    repeat[0].group = Some("Repeat");
    rows.extend(repeat);
    rows
}

fn mouse_keys() -> MOUSEKEYS {
    let empty = MOUSEKEYS { cbSize: size_of::<MOUSEKEYS>() as u32, ..Default::default() };
    structure(SPI_GETMOUSEKEYS, empty)
}

fn mouse_flag(row: Row, bit: u32) -> Row {
    row.switch(mouse_keys().dwFlags & bit != 0, move |on| {
        let mut keys = mouse_keys();
        if on {
            keys.dwFlags |= bit;
        } else {
            keys.dwFlags &= !bit;
        }
        set_structure(SPI_SETMOUSEKEYS, keys)
    })
}

pub fn mouse_rows() -> Vec<Row> {
    let lock = sys::parameter::<u32>(SPI_GETMOUSECLICKLOCKTIME);
    let hover = sys::parameter::<u32>(SPI_GETACTIVEWNDTRKTIMEOUT);
    let keys = mouse_keys();
    vec![
        number_flag(
            Row::new('\u{E8B0}', "Jump to the default button")
                .group("Pointer")
                .about("When a dialog opens"),
            SPI_GETSNAPTODEFBUTTON,
            SPI_SETSNAPTODEFBUTTON,
        ),
        pointer_flag(
            Row::new('\u{E8B0}', "Hide while typing"),
            SPI_GETMOUSEVANISH,
            SPI_SETMOUSEVANISH,
        ),
        double_click_row(),
        pointer_flag(
            Row::new('\u{E72E}', "Click lock")
                .group("Click lock")
                .about("Drag and select without holding the button"),
            SPI_GETMOUSECLICKLOCK,
            SPI_SETMOUSECLICKLOCK,
        ),
        Row::new('\u{E823}', "Hold the button this long").slider(
            (lock.clamp(200, 2200) - 200) as f32 / 2000.0,
            |level| format!("{} ms", (level * 20.0).round() * 100.0 + 200.0),
            |level| {
                let time = (level * 20.0).round() as u32 * 100 + 200;
                sys::set_parameter(SPI_SETMOUSECLICKLOCKTIME, time, None)
            },
        ),
        pointer_flag(
            Row::new('\u{E7C4}', "Activate windows under the pointer")
                .group("Hover")
                .about("Without a click"),
            SPI_GETACTIVEWINDOWTRACKING,
            SPI_SETACTIVEWINDOWTRACKING,
        ),
        pointer_flag(
            Row::new('\u{E7C4}', "Bring them to the front"),
            SPI_GETACTIVEWNDTRKZORDER,
            SPI_SETACTIVEWNDTRKZORDER,
        ),
        Row::new('\u{E823}', "After").slider(
            hover.min(2000) as f32 / 2000.0,
            |level| format!("{} ms", (level * 20.0).round() * 100.0),
            |level| {
                let time = (level * 20.0).round() as u32 * 100;
                sys::set_parameter(SPI_SETACTIVEWNDTRKTIMEOUT, 0, number_as_pointer(time))
            },
        ),
        mouse_flag(
            Row::new('\u{E962}', "Mouse keys")
                .group("Mouse keys")
                .about("The number pad moves the pointer"),
            MKF_MOUSEKEYSON,
        ),
        // The flag means the opposite: numbers stay numbers while Num Lock is on.
        mouse_flag(Row::new('\u{E75F}', "Only while Num Lock is on"), MKF_REPLACENUMBERS),
        mouse_flag(Row::new('\u{E765}', "Ctrl is faster, Shift is slower"), MKF_MODIFIERS),
        mouse_flag(
            Row::new('\u{E765}', "Left Alt, left Shift and Num Lock start them"),
            MKF_HOTKEYACTIVE,
        ),
        mouse_flag(Row::new('\u{EA8F}', "Ask then"), MKF_CONFIRMHOTKEY),
        mouse_flag(Row::new('\u{E90E}', "Show a sign on the taskbar"), MKF_INDICATOR),
        Row::new('\u{E945}', "Highest speed").slider(
            (keys.iMaxSpeed.clamp(10, 360) - 10) as f32 / 350.0,
            |level| format!("{}", (level * 35.0).round() * 10.0 + 10.0),
            |level| {
                let mut keys = mouse_keys();
                keys.iMaxSpeed = (level * 35.0).round() as u32 * 10 + 10;
                set_structure(SPI_SETMOUSEKEYS, keys)
            },
        ),
        Row::new('\u{E945}', "Time until then").slider(
            (keys.iTimeToMaxSpeed.clamp(1000, 5000) - 1000) as f32 / 4000.0,
            |level| format!("{:.1} s", (level * 40.0).round() / 10.0 + 1.0),
            |level| {
                let mut keys = mouse_keys();
                keys.iTimeToMaxSpeed = (level * 40.0).round() as u32 * 100 + 1000;
                set_structure(SPI_SETMOUSEKEYS, keys)
            },
        ),
        Row::new('\u{E8B0}', "Mouse").group("Related").go(Page::Mouse),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structures_know_their_size() {
        // Reads only. Windows fills them in only if the size is right.
        assert_eq!(sticky().cbSize as usize, size_of::<STICKYKEYS>());
        assert!(mouse_keys().iMaxSpeed > 0);
    }
}
