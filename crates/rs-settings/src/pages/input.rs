use std::ffi::c_void;

use windows::{
    Win32::{
        System::Registry::HKEY_CURRENT_USER,
        UI::{
            Input::KeyboardAndMouse::{GetDoubleClickTime, SwapMouseButton},
            WindowsAndMessaging::{
                GetSystemMetrics, SM_SWAPBUTTON, SPI_GETKEYBOARDDELAY, SPI_GETKEYBOARDSPEED,
                SPI_GETMOUSE, SPI_GETMOUSESPEED, SPI_GETMOUSEWHEELROUTING,
                SPI_GETTHREADLOCALINPUTSETTINGS, SPI_GETWHEELSCROLLCHARS, SPI_GETWHEELSCROLLLINES,
                SPI_SETDOUBLECLICKTIME, SPI_SETKEYBOARDDELAY, SPI_SETKEYBOARDSPEED, SPI_SETMOUSE,
                SPI_SETMOUSEBUTTONSWAP, SPI_SETMOUSESPEED, SPI_SETMOUSEWHEELROUTING,
                SPI_SETTHREADLOCALINPUTSETTINGS, SPI_SETWHEELSCROLLCHARS, SPI_SETWHEELSCROLLLINES,
            },
        },
    },
    core::BOOL,
};

use super::{Flag, Hive, names};
use crate::{
    model::{Page, Row},
    sys,
};

pub fn number_as_pointer(value: u32) -> Option<*mut c_void> {
    Some(value as usize as *mut c_void)
}

/// Also on the page about mouse keys.
pub fn double_click_row() -> Row {
    // SAFETY: no arguments.
    let double = unsafe { GetDoubleClickTime() };
    Row::new('\u{E8B0}', "Time for a double click").slider(
        (double.clamp(200, 900) - 200) as f32 / 700.0,
        |level| format!("{} ms", ((level * 14.0).round() * 50.0) + 200.0),
        |level| {
            let time = (level * 14.0).round() as u32 * 50 + 200;
            sys::set_parameter(SPI_SETDOUBLECLICKTIME, time, None)
        },
    )
}

/// A whole page at a time, instead of lines.
const WHOLE_PAGE: u32 = u32::MAX;

pub fn mouse_rows() -> Vec<Row> {
    // 1 to 20
    let speed = sys::parameter::<i32>(SPI_GETMOUSESPEED);
    let precision = sys::parameter::<[i32; 3]>(SPI_GETMOUSE);
    let lines = sys::parameter::<u32>(SPI_GETWHEELSCROLLLINES);
    let sideways = sys::parameter::<u32>(SPI_GETWHEELSCROLLCHARS);
    let routing = sys::parameter::<u32>(SPI_GETMOUSEWHEELROUTING);
    // SAFETY: no pointers are passed.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 };
    let mut rows = vec![
        Row::new('\u{E8CB}', "Main button").group("Buttons and pointer").choice(
            names(&["Left", "Right"]),
            Some(usize::from(swapped)),
            |index| {
                // SAFETY: no pointers are passed.
                let _ = unsafe { SwapMouseButton(index == 1) };
                sys::set_parameter(SPI_SETMOUSEBUTTONSWAP, index as u32, None)
            },
        ),
        Row::new('\u{E962}', "Pointer speed").slider(
            (speed - 1) as f32 / 19.0,
            |level| format!("{}", (level * 19.0).round() + 1.0),
            |level| {
                let speed = (level * 19.0).round() as u32 + 1;
                sys::set_parameter(SPI_SETMOUSESPEED, 0, number_as_pointer(speed))
            },
        ),
        Row::new('\u{E945}', "Enhance pointer precision")
            .about("Fast movements go further. Many switch it off for games")
            .switch(precision[2] != 0, |on| {
                let mut values: [i32; 3] = if on { [6, 10, 1] } else { [0, 0, 0] };
                sys::set_parameter(SPI_SETMOUSE, 0, Some(values.as_mut_ptr().cast()))
            }),
        double_click_row(),
        Row::new('\u{EC8F}', "The wheel scrolls").group("Scrolling").choice(
            names(&["Several lines", "A whole page"]),
            Some(usize::from(lines == WHOLE_PAGE)),
            |index| {
                let lines = if index == 1 { WHOLE_PAGE } else { 3 };
                sys::set_parameter(SPI_SETWHEELSCROLLLINES, lines, None)
            },
        ),
    ];
    if lines != WHOLE_PAGE {
        rows.push(Row::new('\u{EC8F}', "Lines at a time").slider(
            (lines.clamp(1, 100) - 1) as f32 / 99.0,
            |level| format!("{}", (level * 99.0).round() + 1.0),
            |level| {
                let lines = (level * 99.0).round() as u32 + 1;
                sys::set_parameter(SPI_SETWHEELSCROLLLINES, lines, None)
            },
        ));
    }
    rows.extend([
        Row::new('\u{E8AB}', "Letters at a time, sideways").slider(
            (sideways.clamp(1, 50) - 1) as f32 / 49.0,
            |level| format!("{}", (level * 49.0).round() + 1.0),
            |level| {
                let letters = (level * 49.0).round() as u32 + 1;
                sys::set_parameter(SPI_SETWHEELSCROLLCHARS, letters, None)
            },
        ),
        Row::new('\u{E7C4}', "Scroll windows under the pointer")
            .about("Without clicking into them first")
            .switch(routing == 2, |on| {
                let routing = if on { 2 } else { 0 };
                sys::set_parameter(SPI_SETMOUSEWHEELROUTING, 0, number_as_pointer(routing))
            }),
        Row::new('\u{E8B0}', "Mouse pointer and touch")
            .group("Related")
            .about("Size, color, trail")
            .go(Page::PointerLook),
        Row::new('\u{E962}', "Click lock, hide while typing, mouse keys").go(Page::MouseKeys),
        Row::new('\u{E7F4}', "Several screens").go(Page::Display),
        Row::new('\u{E962}', "The control panel of Windows").open("main.cpl", ""),
    ]);
    rows
}

const PAD: &str = r"Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad";

pub fn touchpad_rows() -> Vec<Row> {
    let on = Hive::User.number(&format!(r"{PAD}\Status"), "Enabled");
    let mut rows = Vec::new();
    if on.is_none() {
        rows.push(
            Row::new('\u{EFA5}', "No precision touchpad was ever connected")
                .about("The settings below wait for one"),
        );
    }
    let flag = |name: &str| Flag::user(PAD, name).values(u32::MAX, 0).on_by_default();
    let number = |row, name, options: &[(u32, &str)], default| {
        super::number_choice(row, Hive::User, PAD, name, options, default)
    };
    let slide: [(u32, &str); 4] = [
        (0, "Nothing"),
        (1, "Switch apps and show the desktop"),
        (2, "Switch desktops and show the desktop"),
        (3, "Volume"),
    ];
    let tap: [(u32, &str); 5] = [
        (0, "Nothing"),
        (1, "Search"),
        (2, "Notifications"),
        (3, "Play and pause"),
        (4, "Middle button"),
    ];
    rows.extend([
        Flag::user(&format!(r"{PAD}\Status"), "Enabled")
            .on_by_default()
            .row(Row::new('\u{EFA5}', "Touchpad")),
        flag("LeaveOnWithMouse").row(Row::new('\u{E962}', "Stay on when a mouse is connected")),
        Row::new('\u{E945}', "Pointer speed").slider(
            Hive::User.number(PAD, "CursorSpeed").unwrap_or(10).min(20) as f32 / 20.0,
            |level| format!("{}", (level * 20.0).round()),
            |level| Hive::User.set_number(PAD, "CursorSpeed", (level * 20.0).round() as u32),
        ),
        number(
            Row::new('\u{E815}', "Sensitivity").group("Taps"),
            "AAPThreshold",
            &[(0, "Highest"), (1, "High"), (2, "Medium"), (3, "Low")],
            2,
        ),
        flag("TapsEnabled").row(Row::new('\u{E815}', "Tap to click")),
        flag("TwoFingerTapEnabled").row(Row::new('\u{E815}', "Two fingers: right click")),
        flag("TapAndDrag").row(Row::new('\u{E815}', "Tap twice and drag to select")),
        flag("RightClickZoneEnabled")
            .row(Row::new('\u{E815}', "The lower right corner is the right button")),
        flag("PanEnabled").row(Row::new('\u{EC8F}', "Two fingers scroll").group("Scroll and zoom")),
        Flag::user(PAD, "ScrollDirection").values(u32::MAX, 0).row(
            Row::new('\u{EC8F}', "Moving down scrolls down")
                .about("Otherwise the page follows the fingers"),
        ),
        flag("ZoomEnabled").row(Row::new('\u{E71E}', "Pinch to zoom")),
        number(
            Row::new('\u{E7C4}', "Swipe").group("Three fingers"),
            "ThreeFingerSlideEnabled",
            &slide,
            1,
        ),
        number(Row::new('\u{E815}', "Tap"), "ThreeFingerTapEnabled", &tap, 1),
        number(
            Row::new('\u{E7C4}', "Swipe").group("Four fingers"),
            "FourFingerSlideEnabled",
            &slide,
            2,
        ),
        number(Row::new('\u{E815}', "Tap"), "FourFingerTapEnabled", &tap, 2),
    ]);
    rows
}

pub fn pen_rows() -> Vec<Row> {
    const WINDOWS: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Windows";
    let left = Hive::User.text(WINDOWS, "MenuDropAlignment").as_deref() == Some("0");
    vec![
        Row::new('\u{EC87}', "I write with").choice(
            names(&["The right hand", "The left hand"]),
            Some(usize::from(left)),
            |index| {
                Hive::User.set_text(WINDOWS, "MenuDropAlignment", ["1", "0"][index])?;
                sys::broadcast("windows");
                Ok(())
            },
        ),
        Flag::user(r"Software\Microsoft\TabletTip\EmbeddedInkControl", "EnableInkingWithTouch")
            .on_by_default()
            .row(Row::new('\u{EDC6}', "Write with a fingertip")),
        Row::new('\u{EC87}', "Tablet settings").group("More").open("tabletpc.cpl", ""),
    ]
}

/// How keys repeat.
pub fn repeat_rows() -> Vec<Row> {
    let delay = sys::parameter::<i32>(SPI_GETKEYBOARDDELAY);
    let repeat = sys::parameter::<u32>(SPI_GETKEYBOARDSPEED);
    vec![
        Row::new('\u{E765}', "Wait before a key repeats").choice(
            names(&["Short", "Medium", "Long", "Very long"]),
            usize::try_from(delay).ok().filter(|delay| *delay < 4),
            |index| sys::set_parameter(SPI_SETKEYBOARDDELAY, index as u32, None),
        ),
        Row::new('\u{E765}', "Speed of repeating").slider(
            repeat.min(31) as f32 / 31.0,
            |level| format!("{}", (level * 31.0).round() + 1.0),
            |level| sys::set_parameter(SPI_SETKEYBOARDSPEED, (level * 31.0).round() as u32, None),
        ),
        num_lock(),
    ]
}

pub fn typing_rows() -> Vec<Row> {
    const TIP: &str = r"Software\Microsoft\TabletTip\1.7";
    const INPUT: &str = r"Software\Microsoft\Input\Settings";
    let tip = |name: &str| Flag::user(TIP, name).on_by_default();
    let mut rows = repeat_rows();
    rows[0].group = Some("Keyboard");
    rows.extend([
        Flag::user(INPUT, "EnableHwkbTextPrediction")
            .row(Row::new('\u{E8D3}', "Suggestions while typing").group("Help with writing")),
        Flag::user(INPUT, "MultilingualEnabled")
            .row(Row::new('\u{F2B7}', "Suggestions in several languages")),
        tip("EnableAutocorrection").row(Row::new('\u{E8E5}', "Correct misspelled words")),
        tip("EnableSpellchecking").row(Row::new('\u{E8E5}', "Underline misspelled words")),
        Flag::user(INPUT, "InsightsEnabled")
            .on_by_default()
            .row(Row::new('\u{E9D9}', "Typing insights").about("Counts what was corrected")),
        super::number_choice(
            Row::new('\u{E765}', "Show the touch keyboard").group("Touch keyboard"),
            Hive::User,
            TIP,
            "TouchKeyboardTapInvoke",
            &[(0, "Never"), (1, "When no keyboard is attached"), (2, "Always")],
            1,
        ),
        tip("EnableKeyAudioFeedback").row(Row::new('\u{E767}', "Sounds of the keys")),
        tip("EnableAutoShiftEngage")
            .row(Row::new('\u{E8D2}', "Capital letter at the start of a sentence")),
        tip("EnableDoubleTapSpace").row(Row::new('\u{E8D2}', "Two spaces make a period")),
        tip("IsVoiceTypingKeyEnabled").row(Row::new('\u{E720}', "Button for voice typing")),
        {
            let on = sys::parameter::<BOOL>(SPI_GETTHREADLOCALINPUTSETTINGS).as_bool();
            Row::new('\u{F2B7}', "Another language for each window").group("Advanced").switch(
                on,
                |on| {
                    let value = number_as_pointer(on.into());
                    sys::set_parameter(SPI_SETTHREADLOCALINPUTSETTINGS, 0, value)
                },
            )
        },
        Row::new('\u{E765}', "Keys that change the language").open(
            "rundll32.exe",
            "shell32.dll,Control_RunDLL input.dll,,{C07337D3-DB2C-4D0B-9A93-B722A6C106E2}",
        ),
        Row::new('\u{E92E}', "Keyboard on the screen").open("osk.exe", ""),
        Row::new('\u{F2B7}', "Language & region").group("Related").go(Page::Language),
        Row::new('\u{E8AC}', "Text cursor").go(Page::TextCursor),
        Row::new('\u{E765}', "Sticky, filter and toggle keys").go(Page::KeyboardHelp),
    ]);
    rows
}

fn num_lock() -> Row {
    const KEYBOARD: &str = r"Control Panel\Keyboard";
    let value = sys::text(HKEY_CURRENT_USER, KEYBOARD, "InitialKeyboardIndicators");
    let on = value.and_then(|text| text.parse::<u32>().ok()).unwrap_or(0) & 2 != 0;
    Row::new('\u{E75F}', "Num Lock after signing in").switch(on, |on| {
        let value = if on { "2" } else { "0" };
        sys::set_text(HKEY_CURRENT_USER, KEYBOARD, "InitialKeyboardIndicators", value)
    })
}
