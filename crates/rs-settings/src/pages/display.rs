use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
            DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
            DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
            DISPLAYCONFIG_TARGET_DEVICE_NAME, DISPLAYCONFIG_TOPOLOGY_ID, DestroyPhysicalMonitors,
            DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes,
            GetMonitorBrightness, GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR,
            QDC_DATABASE_CURRENT, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig, SDC_APPLY,
            SDC_TOPOLOGY_CLONE, SDC_TOPOLOGY_EXTEND, SDC_TOPOLOGY_EXTERNAL, SDC_TOPOLOGY_INTERNAL,
            SetDisplayConfig, SetMonitorBrightness,
        },
        Foundation::{ERROR_SUCCESS, LUID, POINT, POINTL},
        Graphics::Gdi::{
            CDS_NORESET, CDS_SET_PRIMARY, CDS_TEST, CDS_TYPE, CDS_UPDATEREGISTRY,
            ChangeDisplaySettingsExW, DEVMODE_DISPLAY_ORIENTATION, DEVMODEW, DISP_CHANGE,
            DISP_CHANGE_SUCCESSFUL, DM_DISPLAYORIENTATION, DM_PELSHEIGHT, DM_PELSWIDTH,
            DM_POSITION, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsW,
            MONITOR_DEFAULTTONEAREST, MonitorFromPoint,
        },
        System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
    },
    core::HSTRING,
};

use rs_ipc::config::Config;

use super::{Flag, Sheet, names, system::clock_choice};
use crate::{
    admin::{self, Task},
    model::{After, Change, Control, Page, Place, Question, Row, percent},
    sys,
};

/// What Windows offers for the size of text and apps.
const SCALES: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];
/// These two are not in the documentation, but Windows' own settings use them since version 8.1.
const GET_SCALE: i32 = -3;
const SET_SCALE: i32 = -4;
/// How long a new resolution may stay without an answer.
const SECONDS: u32 = 15;

#[repr(C)]
#[derive(Default)]
struct ScaleInfo {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    /// In steps from the recommended one.
    least: i32,
    current: i32,
    most: i32,
}

#[repr(C)]
struct NewScale {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    steps: i32,
}

#[derive(Clone)]
struct Screen {
    /// Such as `\\.\DISPLAY1`.
    device: String,
    name: String,
    adapter: LUID,
    source: u32,
    target: u32,
}

fn text(units: &[u16]) -> String {
    let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn header<T>(kind: i32, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(kind),
        size: size_of::<T>() as u32,
        adapterId: adapter,
        id,
    }
}

fn screens() -> Vec<Screen> {
    let (mut path_count, mut mode_count) = (0, 0);
    // SAFETY: the arrays have the sizes Windows asked for, which are passed along. The name
    // structures begin with the header that tells their type and size.
    unsafe {
        let flags = QDC_ONLY_ACTIVE_PATHS;
        if GetDisplayConfigBufferSizes(flags, &mut path_count, &mut mode_count) != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        let result = QueryDisplayConfig(
            flags,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        );
        if result != ERROR_SUCCESS {
            return Vec::new();
        }
        paths.truncate(path_count as usize);
        let mut screens: Vec<Screen> = Vec::new();
        for path in paths {
            let (source, target) = (path.sourceInfo, path.targetInfo);
            let mut device = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME.0,
                    source.adapterId,
                    source.id,
                ),
                ..Default::default()
            };
            let mut monitor = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME.0,
                    target.adapterId,
                    target.id,
                ),
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut device.header) != 0 {
                continue;
            }
            DisplayConfigGetDeviceInfo(&mut monitor.header);
            let name = text(&monitor.monitorFriendlyDeviceName);
            screens.push(Screen {
                device: text(&device.viewGdiDeviceName),
                name: if name.is_empty() { format!("Display {}", screens.len() + 1) } else { name },
                adapter: source.adapterId,
                source: source.id,
                target: target.id,
            });
        }
        screens
    }
}

fn mode(device: &str, number: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: the structure tells its own size; the string outlives the call.
    let known = unsafe { EnumDisplaySettingsW(&HSTRING::from(device), number, &mut mode) };
    known.as_bool().then_some(mode)
}

fn listed(device: &str) -> impl Iterator<Item = DEVMODEW> {
    (0..)
        .map_while(move |number| mode(device, ENUM_DISPLAY_SETTINGS_MODE(number)))
        .filter(|mode| mode.dmBitsPerPel == 32)
}

fn modes(device: &str) -> Vec<(u32, u32, u32)> {
    listed(device)
        .map(|mode| (mode.dmPelsWidth, mode.dmPelsHeight, mode.dmDisplayFrequency))
        .collect()
}

/// What the driver itself lists for this size: at this rate, or the fastest.
fn find(device: &str, size: (u32, u32), rate: Option<u32>) -> Result<DEVMODEW> {
    listed(device)
        .filter(|mode| (mode.dmPelsWidth, mode.dmPelsHeight) == size)
        .filter(|mode| rate.is_none_or(|rate| mode.dmDisplayFrequency == rate))
        .max_by_key(|mode| mode.dmDisplayFrequency)
        .context("The screen does not have this any more")
}

fn test(device: &str, mode: &DEVMODEW) -> DISP_CHANGE {
    // SAFETY: the structure and the string outlive the call, which changes nothing.
    unsafe { ChangeDisplaySettingsExW(&HSTRING::from(device), Some(mode), None, CDS_TEST, None) }
}

fn change(device: &str, mode: &DEVMODEW, flags: CDS_TYPE) -> Result<()> {
    // SAFETY: the structure and the string outlive the call.
    let result =
        unsafe { ChangeDisplaySettingsExW(&HSTRING::from(device), Some(mode), None, flags, None) };
    if result != DISP_CHANGE_SUCCESSFUL {
        let size = (mode.dmPelsWidth, mode.dmPelsHeight, mode.dmDisplayFrequency);
        tracing::warn!(code = result.0, ?size, fields = mode.dmFields.0, device, "refused");
        bail!("The screen does not accept this (error {})", result.0);
    }
    Ok(())
}

/// Tries it, and goes back unless the user says that they can see it.
fn try_mode(device: String, new: DEVMODEW) -> Result<After> {
    let Some(old) = mode(&device, ENUM_CURRENT_SETTINGS) else { bail!("The screen is gone") };
    // Without a flag it is not written down: even a crash or a restart brings the old one back.
    change(&device, &new, CDS_TYPE(0))?;
    let again = device.clone();
    Ok(After::Confirm(Question {
        title: "Keep these display settings?".into(),
        text: "The screen goes back by itself if you do nothing.".into(),
        yes: "Keep changes".into(),
        no: "Go back".into(),
        on_yes: std::sync::Arc::new(move |_| {
            change(&device, &new, CDS_UPDATEREGISTRY)?;
            Ok(After::Reload)
        }),
        on_no: Some(std::sync::Arc::new(move |_| {
            change(&again, &old, CDS_TYPE(0))?;
            Ok(After::Reload)
        })),
        seconds: Some(SECONDS),
        danger: false,
    }))
}

/// Which of [`SCALES`] fit, and the current and the recommended one among them.
fn scales(screen: &Screen) -> Option<(Vec<u32>, usize, usize)> {
    let mut info = ScaleInfo {
        header: header::<ScaleInfo>(GET_SCALE, screen.adapter, screen.source),
        ..Default::default()
    };
    // SAFETY: the structure begins with the header that tells its size.
    if unsafe { DisplayConfigGetDeviceInfo(&mut info.header) } != 0 {
        return None;
    }
    let recommended = usize::try_from(-info.least).ok()?;
    let most = recommended.checked_add_signed(info.most as isize)?.min(SCALES.len() - 1);
    let current = recommended.checked_add_signed(info.current as isize)?.min(most);
    Some((SCALES[..=most].to_vec(), current, recommended.min(most)))
}

fn set_scale(screen: &Screen, steps: i32) -> Result<()> {
    let new =
        NewScale { header: header::<NewScale>(SET_SCALE, screen.adapter, screen.source), steps };
    // SAFETY: the structure begins with the header that tells its size.
    if unsafe { DisplayConfigSetDeviceInfo(&new.header) } != 0 {
        bail!("Windows did not accept this size");
    }
    Ok(())
}

/// `None` if the screen cannot do it, otherwise whether it is on.
fn hdr(screen: &Screen) -> Option<bool> {
    let mut info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
        header: header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO.0,
            screen.adapter,
            screen.target,
        ),
        ..Default::default()
    };
    // SAFETY: the structure begins with the header that tells its size; both views of the union
    // are plain numbers.
    unsafe {
        let bits =
            (DisplayConfigGetDeviceInfo(&mut info.header) == 0).then_some(info.Anonymous.value)?;
        (bits & 1 != 0).then_some(bits & 2 != 0)
    }
}

fn set_hdr(screen: &Screen, on: bool) -> Result<()> {
    let mut new = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE {
        header: header::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>(
            DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE.0,
            screen.adapter,
            screen.target,
        ),
        ..Default::default()
    };
    new.Anonymous.value = on.into();
    // SAFETY: the structure begins with the header that tells its size.
    if unsafe { DisplayConfigSetDeviceInfo(&new.header) } != 0 {
        bail!("The screen did not switch HDR");
    }
    Ok(())
}

/// Calls `body` with the monitor behind a device, for what goes through its cable.
fn with_monitor<R>(device: &str, body: impl FnOnce(&PHYSICAL_MONITOR) -> Option<R>) -> Option<R> {
    let place = mode(device, ENUM_CURRENT_SETTINGS)?;
    let mut monitors = [PHYSICAL_MONITOR::default()];
    // SAFETY: for a screen the union holds its position. The monitor is released again.
    unsafe {
        let corner = place.Anonymous1.Anonymous2.dmPosition;
        let point = POINT { x: corner.x + 1, y: corner.y + 1 };
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        GetPhysicalMonitorsFromHMONITOR(monitor, &mut monitors).ok()?;
        let result = body(&monitors[0]);
        let _ = DestroyPhysicalMonitors(&monitors);
        result
    }
}

fn brightness(device: &str) -> Option<(u32, u32, u32)> {
    with_monitor(device, |monitor| {
        let (mut least, mut now, mut most) = (0, 0, 0);
        // SAFETY: valid out-pointers and a live monitor. The field is copied: the structure is
        // packed.
        let known = unsafe {
            let handle = monitor.hPhysicalMonitor;
            GetMonitorBrightness(handle, &mut least, &mut now, &mut most)
        };
        (known != 0 && most > least).then_some((least, now, most))
    })
}

fn topology() -> Option<usize> {
    let (mut paths, mut modes) = (0, 0);
    let mut topology = DISPLAYCONFIG_TOPOLOGY_ID::default();
    // SAFETY: as in `screens`.
    unsafe {
        let flags = QDC_DATABASE_CURRENT;
        GetDisplayConfigBufferSizes(flags, &mut paths, &mut modes).ok().ok()?;
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        let out = Some(&raw mut topology);
        QueryDisplayConfig(
            flags,
            &mut paths,
            path.as_mut_ptr(),
            &mut modes,
            mode.as_mut_ptr(),
            out,
        )
        .ok()
        .ok()?;
    }
    // Internal, clone, extend, external
    [4, 2, 1, 8].iter().position(|known| *known == topology.0)
}

const DESKTOP: &str = r"Control Panel\Desktop";
const DIRECTX: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
/// The value there that is about all programs.
const GLOBAL: &str = "DirectXUserGlobalSettings";
const DRIVERS: &str = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";

fn own(section: &'static str, row: Row, on: bool, key: &'static str) -> Row {
    row.switch(on, move |on| sys::set_own(section, key, on))
}

pub fn rows() -> Vec<Row> {
    let mut rows = Vec::new();
    let screens = screens();
    let several = screens.len() > 1;
    for screen in &screens {
        let first = rows.len();
        rows.extend(rows_of(screen));
        if let Some(row) = rows.get_mut(first) {
            let device = screen.device.trim_start_matches(r"\\.\");
            let place = if several { format!("{device}: ") } else { String::new() };
            row.about = format!("{place}{}", screen.name);
        }
    }
    rows.push(
        Row::new('\u{F08C}', "Night light")
            .group("Color")
            .about("Warmer colors in the evening")
            .go(Page::NightLight),
    );
    rows.push(
        Row::new('\u{E790}', "Color filters")
            .about("Grayscale, inverted, color blindness")
            .go(Page::ColorFilters),
    );
    rows.push(Row::new('\u{E790}', "Color profile").open("colorcpl.exe", ""));
    rows.push(
        Row::new('\u{E790}', "Color calibration")
            .about("Gamma, brightness and contrast, step by step")
            .open("dccw.exe", ""),
    );
    // One screen on a cable has nothing to choose from, but a second may be switched off.
    let options = names(&["Extend", "Duplicate", "First screen only", "Second screen only"]);
    let current = topology().map(|index| [2, 1, 0, 3][index]);
    rows.push(
        Row::new('\u{E7F4}', "Several screens")
            .group("Several screens")
            .about("How a second screen is used")
            .choice(options, current, |index| {
                let kinds = [
                    SDC_TOPOLOGY_EXTEND,
                    SDC_TOPOLOGY_CLONE,
                    SDC_TOPOLOGY_INTERNAL,
                    SDC_TOPOLOGY_EXTERNAL,
                ];
                // SAFETY: a topology alone needs no arrays.
                if unsafe { SetDisplayConfig(None, None, SDC_APPLY | kinds[index]) } != 0 {
                    bail!("There is no second screen for this");
                }
                Ok(())
            }),
    );
    if several {
        for screen in &screens {
            let Some(now) = mode(&screen.device, ENUM_CURRENT_SETTINGS) else { continue };
            // SAFETY: for a screen the union holds its position.
            let place = unsafe { now.Anonymous1.Anonymous2.dmPosition };
            if (place.x, place.y) != (0, 0) {
                let device = screen.device.clone();
                rows.push(
                    Row::new('\u{E7F4}', format!("Make {} the main screen", screen.name)).button(
                        "Main screen",
                        move || {
                            make_main(&device)?;
                            Ok(After::Reload)
                        },
                    ),
                );
            }
        }
    }
    rows.push(
        Flag::user(DESKTOP, "RestorePreviousStateRecalcBehavior").values(0, 1).on_by_default().row(
            Row::new('\u{E7C4}', "Remember where windows were").about("When a screen comes back"),
        ),
    );
    rows.push(
        Flag::user(DESKTOP, "MonitorRemovalRecalcBehavior")
            .values(0, 1)
            .on_by_default()
            .row(Row::new('\u{E921}', "Minimize windows when a screen is disconnected")),
    );
    rows.push(
        Flag::user(r"Control Panel\Cursors", "CursorDeadzoneJumpingSetting")
            .on_by_default()
            .row(Row::new('\u{E8B0}', "Ease the pointer over borders between screens")),
    );
    rows.push(Row::new('\u{E72C}', "Detect another screen").button("Detect", || {
        // SAFETY: without a mode Windows looks at everything again.
        unsafe { ChangeDisplaySettingsExW(None, None, None, CDS_TYPE(0), None) };
        Ok(After::Reload)
    }));
    rows.push(
        Row::new('\u{E7F4}', "Advanced display")
            .group("Related")
            .about("Refresh rate, signal, colors of each screen")
            .go(Page::AdvancedDisplay),
    );
    rows.push(
        Row::new('\u{F211}', "Graphics")
            .about("Which graphics card an app uses")
            .go(Page::Graphics),
    );
    rows.push(Row::new('\u{E8D2}', "Text size").go(Page::TextSize));
    let custom = sys::number(HKEY_CURRENT_USER, DESKTOP, "Win8DpiScaling") == Some(1);
    let percent = sys::number(HKEY_CURRENT_USER, DESKTOP, "LogPixels").unwrap_or(96) * 100 / 96;
    let row = Row::new('\u{E8D3}', "Custom scale");
    rows.push(if custom {
        row.about(format!("{percent}% on every screen")).button("Remove", || {
            sys::set_number(HKEY_CURRENT_USER, DESKTOP, "Win8DpiScaling", 0)?;
            sys::delete_value(HKEY_CURRENT_USER, DESKTOP, "LogPixels")?;
            Ok(After::Tell("Sign out and in again to see it".into()))
        })
    } else {
        row.about("One size for every screen. Some apps get hard to read").ask(
            "Set",
            "Custom scale",
            "100 to 500 percent",
            |text| {
                let percent: u32 = text.trim().trim_end_matches('%').parse().unwrap_or(0);
                if !(100..=500).contains(&percent) {
                    bail!("A number from 100 to 500");
                }
                sys::set_number(HKEY_CURRENT_USER, DESKTOP, "LogPixels", 96 * percent / 100)?;
                sys::set_number(HKEY_CURRENT_USER, DESKTOP, "Win8DpiScaling", 1)?;
                Ok(After::Tell("Sign out and in again to see it".into()))
            },
        )
    });
    rows
}

/// Moves all screens so that this one is at the origin, which makes it the main one.
fn make_main(device: &str) -> Result<()> {
    let list = screens();
    let Some(main) = mode(device, ENUM_CURRENT_SETTINGS) else { bail!("The screen is gone") };
    // SAFETY: for a screen the union holds its position.
    let origin = unsafe { main.Anonymous1.Anonymous2.dmPosition };
    for screen in list {
        let Some(mut place) = mode(&screen.device, ENUM_CURRENT_SETTINGS) else { continue };
        // SAFETY: as above.
        let old = unsafe { place.Anonymous1.Anonymous2.dmPosition };
        place.Anonymous1.Anonymous2.dmPosition =
            POINTL { x: old.x - origin.x, y: old.y - origin.y };
        place.dmFields = DM_POSITION;
        let mut flags = CDS_UPDATEREGISTRY | CDS_NORESET;
        if screen.device == device {
            flags |= CDS_SET_PRIMARY;
        }
        change(&screen.device, &place, flags)?;
    }
    // SAFETY: carries out what was written down before.
    unsafe { ChangeDisplaySettingsExW(None, None, None, CDS_TYPE(0), None) };
    Ok(())
}

pub fn night_rows() -> Vec<Row> {
    let screen = Config::load().unwrap_or_default().screen;
    const TINTS: [u32; 8] =
        [0xffe0b0, 0xffd0c0, 0xffc8dc, 0xd8c8ff, 0xc0d8ff, 0xc0f0e0, 0xd8f0c0, 0xe0e0e0];
    let tint = screen.tint.and_then(|tint| TINTS.iter().position(|color| *color == tint.0));
    vec![
        own(
            "screen",
            Row::new('\u{F08C}', "Night light").about("Less blue light, which keeps people awake"),
            screen.night_light,
            "night_light",
        ),
        Row::new('\u{E706}', "Strength").slider(
            screen.night_strength as f32 / 100.0,
            percent,
            |level| sys::set_own("screen", "night_strength", (level * 100.0).round() as i64),
        ),
        clock_choice(
            Row::new('\u{E823}', "Only from").group("Schedule").about("Off means all day"),
            screen.night_from,
            "screen",
            "night_from",
        ),
        clock_choice(Row::new('\u{E823}', "Until"), screen.night_to, "screen", "night_to"),
        Row::new('\u{E790}', "Screen tint")
            .group("Screen tint")
            .about("A light color over everything")
            .switch(screen.tint.is_some(), |on| {
                if on {
                    return sys::set_own("screen", "tint", format!("#{:06X}", TINTS[0]));
                }
                rs_ipc::config::remove("screen", "tint")?;
                sys::reload_shell();
                Ok(())
            }),
        Row::new('\u{E790}', "Color").act(
            Control::Swatches(TINTS.to_vec(), tint.unwrap_or(usize::MAX)),
            |change| {
                let Change::Pick(index) = change else { return Ok(After::Stay) };
                sys::set_own("screen", "tint", format!("#{:06X}", TINTS[index]))?;
                Ok(After::Reload)
            },
        ),
        Row::new('\u{E706}', "Strength of the tint").slider(
            screen.tint_strength as f32 / 100.0,
            percent,
            |level| sys::set_own("screen", "tint_strength", (level * 100.0).round() as i64),
        ),
    ]
}

fn color_info(screen: &Screen) -> Option<(u32, &'static str)> {
    let mut info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
        header: header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO.0,
            screen.adapter,
            screen.target,
        ),
        ..Default::default()
    };
    // SAFETY: the structure begins with the header that tells its size.
    (unsafe { DisplayConfigGetDeviceInfo(&mut info.header) } == 0).then(|| {
        let encoding = match info.colorEncoding.0 {
            1 => "YCbCr 4:4:4",
            2 => "YCbCr 4:2:2",
            3 => "YCbCr 4:2:0",
            4 => "Intensity",
            _ => "RGB",
        };
        (info.bitsPerColorChannel, encoding)
    })
}

pub fn advanced_rows() -> Vec<Row> {
    let mut rows = Vec::new();
    for screen in screens() {
        let Some(now) = mode(&screen.device, ENUM_CURRENT_SETTINGS) else { continue };
        let size = (now.dmPelsWidth, now.dmPelsHeight);
        let desktop = format!("{} x {}, {} Hz", size.0, size.1, now.dmDisplayFrequency);
        rows.push(Row::new('\u{E7F4}', screen.name.clone()).about(desktop));
        if let Some((bits, encoding)) = color_info(&screen) {
            rows.push(Row::new('\u{E790}', "Bit depth").text(format!("{bits} bits")));
            rows.push(Row::new('\u{E790}', "Color format").text(encoding));
            let space = match hdr(&screen) {
                Some(true) => "High dynamic range (HDR)",
                _ => "Standard dynamic range (SDR)",
            };
            rows.push(Row::new('\u{E7F7}', "Color space").text(space));
        }
        rows.extend(rate_row(&screen.device, size, now.dmDisplayFrequency));
        let index = screen.device.trim_start_matches(|sign: char| !sign.is_ascii_digit());
        let index = index.parse::<u32>().unwrap_or(1).saturating_sub(1);
        rows.push(
            Row::new('\u{E950}', "Properties of the graphics card")
                .open("rundll32.exe", &format!("display.dll,ShowAdapterSettings {index}")),
        );
    }
    if let Some(first) = rows.first_mut() {
        first.group = Some("Screens");
    }
    if rows.is_empty() {
        rows.push(Row::new('\u{E7F4}', "Windows knows no screen"));
    }
    rows
}

/// One word of the text DirectX keeps for a program, such as `GpuPreference=2;`.
fn word(text: &str, name: &str) -> Option<u32> {
    let mut parts = text.split(';').filter_map(|part| part.split_once('='));
    parts.find(|(known, _)| *known == name).and_then(|(_, value)| value.parse().ok())
}

/// The same text with another value for one word.
fn with_word(text: &str, name: &str, value: u32) -> String {
    let others = text.split(';').filter(|part| {
        !part.is_empty() && part.split('=').next().is_some_and(|known| known != name)
    });
    let mut result: String = others.map(|part| format!("{part};")).collect();
    result += &format!("{name}={value};");
    result
}

fn global_flag(row: Row, name: &'static str) -> Row {
    let text = sys::text(HKEY_CURRENT_USER, DIRECTX, GLOBAL).unwrap_or_default();
    row.switch(word(&text, name) == Some(1), move |on| {
        let text = sys::text(HKEY_CURRENT_USER, DIRECTX, GLOBAL).unwrap_or_default();
        sys::set_text(HKEY_CURRENT_USER, DIRECTX, GLOBAL, &with_word(&text, name, on.into()))
    })
}

const PREFERENCES: [&str; 3] = ["Let Windows decide", "Power saving", "High performance"];

pub fn graphics_rows() -> Vec<Row> {
    let mut rows = vec![
        global_flag(
            Row::new('\u{E7FC}', "Optimizations for windowed games")
                .group("For all apps")
                .about("Less delay, and new features for older games"),
            "SwapEffectUpgradeEnable",
        ),
        global_flag(
            Row::new('\u{E916}', "Variable refresh rate")
                .about("For games that do not know about it. Needs a screen that can"),
            "VRROptimizeEnable",
        ),
        global_flag(
            Row::new('\u{E7F7}', "Auto HDR").about("More colors in games made without HDR"),
            "AutoHDREnable",
        ),
    ];
    if let Some(mode) = sys::number(HKEY_LOCAL_MACHINE, DRIVERS, "HwSchMode") {
        rows.push(
            Row::new('\u{EEA1}', "Hardware-accelerated GPU scheduling")
                .about("Counts after a restart")
                .admin()
                .switch(mode == 2, |on| {
                    let value = if on { 2 } else { 1 };
                    admin::ask(&[Task::number(DRIVERS, "HwSchMode", value)])
                }),
        );
    }
    rows.push(
        Row::new('\u{E710}', "Add an app")
            .group("For one app")
            .about("Choose its program file")
            .button("Browse", || {
                let kinds = Some(("Programs", "*.exe"));
                let Some(path) = sys::choose("Choose a program", kinds)? else {
                    return Ok(After::Stay);
                };
                sys::set_text(HKEY_CURRENT_USER, DIRECTX, &path, "GpuPreference=0;")?;
                Ok(After::Go(Place { page: Page::GraphicsApp, item: path }))
            }),
    );
    for path in sys::values(HKEY_CURRENT_USER, DIRECTX) {
        if path == GLOBAL {
            continue;
        }
        let text = sys::text(HKEY_CURRENT_USER, DIRECTX, &path).unwrap_or_default();
        let choice = word(&text, "GpuPreference").unwrap_or(0).min(2) as usize;
        let is_file = std::path::Path::new(&path).is_file();
        let title = if path.contains('\\') { super::stem(&path) } else { path.clone() };
        rows.push(
            Row::new('\u{ECAA}', title)
                .icon(is_file.then(|| path.clone()))
                .about(PREFERENCES[choice])
                .go_to(Page::GraphicsApp, &path),
        );
    }
    rows
}

pub fn graphics_app(path: &str) -> Sheet {
    let text = sys::text(HKEY_CURRENT_USER, DIRECTX, path).unwrap_or_default();
    let set = |path: &str, name: &'static str| {
        let path = path.to_owned();
        move |value: u32| {
            let text = sys::text(HKEY_CURRENT_USER, DIRECTX, &path).unwrap_or_default();
            sys::set_text(HKEY_CURRENT_USER, DIRECTX, &path, &with_word(&text, name, value))
        }
    };
    let (preference, windowed) = (set(path, "GpuPreference"), set(path, "SwapEffectUpgradeEnable"));
    let own = path.to_owned();
    let rows = vec![
        Row::new('\u{E8B7}', "Program").about(path),
        Row::new('\u{F211}', "Graphics card").choice(
            names(&PREFERENCES),
            Some(word(&text, "GpuPreference").unwrap_or(0).min(2) as usize),
            move |index| preference(index as u32),
        ),
        Row::new('\u{E7FC}', "Optimizations for windowed games")
            .switch(word(&text, "SwapEffectUpgradeEnable") != Some(0), move |on| {
                windowed(on.into())
            }),
        Row::new('\u{E74D}', "Back to the usual settings").button("Reset", move || {
            sys::delete_value(HKEY_CURRENT_USER, DIRECTX, &own)?;
            Ok(After::Go(Page::Graphics.into()))
        }),
    ];
    Sheet { rows, title: Some(super::stem(path)) }
}

fn rate_row(device: &str, size: (u32, u32), now: u32) -> Option<Row> {
    let mut rates: Vec<u32> = modes(device)
        .into_iter()
        .filter(|(w, h, _)| (*w, *h) == size)
        .map(|(_, _, rate)| rate)
        .collect();
    rates.sort_unstable_by_key(|rate| std::cmp::Reverse(*rate));
    rates.dedup();
    if rates.is_empty() {
        return None;
    }
    let at = rates.iter().position(|rate| *rate == now);
    let options = rates.iter().map(|rate| format!("{rate} Hz")).collect();
    let target = device.to_owned();
    let control = Control::Choice(options, at.unwrap_or(usize::MAX));
    Some(
        Row::new('\u{E916}', "Refresh rate")
            .about("How often the picture changes in a second")
            .act(control, move |change| {
                let Change::Pick(index) = change else { return Ok(After::Stay) };
                try_mode(target.clone(), find(&target, size, Some(rates[index]))?)
            }),
    )
}

fn rows_of(screen: &Screen) -> Vec<Row> {
    let device = screen.device.clone();
    let Some(current) = mode(&device, ENUM_CURRENT_SETTINGS) else { return Vec::new() };
    let all = modes(&device);
    let size = (current.dmPelsWidth, current.dmPelsHeight);
    let mut sizes: Vec<(u32, u32)> = all.iter().map(|(w, h, _)| (*w, *h)).collect();
    sizes.sort_by_key(|(w, h)| std::cmp::Reverse((u64::from(*w) * u64::from(*h), *w)));
    sizes.dedup();
    // Some drivers list what they refuse. This only asks.
    sizes.retain(|size| {
        find(&device, *size, None).is_ok_and(|mode| test(&device, &mode) == DISP_CHANGE_SUCCESSFUL)
    });
    if !sizes.contains(&size) {
        sizes.insert(0, size);
    }
    let mut rows = Vec::new();

    let names_of_sizes = sizes.iter().map(|(w, h)| format!("{w} x {h}")).collect();
    let at = sizes.iter().position(|known| *known == size);
    let target = device.clone();
    let control = Control::Choice(names_of_sizes, at.unwrap_or(usize::MAX));
    rows.push(Row::new('\u{E7F4}', "Resolution").group("Screen").act(control, move |change| {
        let Change::Pick(index) = change else { return Ok(After::Stay) };
        try_mode(target.clone(), find(&target, sizes[index], None)?)
    }));

    if let Some((scales, now, recommended)) = scales(screen) {
        let options = scales.iter().enumerate().map(|(index, scale)| {
            format!("{scale}%{}", if index == recommended { " (recommended)" } else { "" })
        });
        let own = screen.clone();
        rows.push(Row::new('\u{E8D3}', "Scale").about("The size of text, apps and icons").choice(
            options.collect(),
            Some(now),
            move |index| set_scale(&own, index as i32 - recommended as i32),
        ));
    }

    rows.extend(rate_row(&device, size, current.dmDisplayFrequency));

    // SAFETY: for a screen the union holds position and orientation.
    let turned = unsafe { current.Anonymous1.Anonymous2.dmDisplayOrientation };
    let options =
        names(&["Landscape", "Portrait", "Landscape (upside down)", "Portrait (other side)"]);
    let target = device.clone();
    let control = Control::Choice(options, turned.0 as usize);
    rows.push(Row::new('\u{E7AD}', "Orientation").act(control, move |change| {
        let Change::Pick(index) = change else { return Ok(After::Stay) };
        let Some(mut new) = mode(&target, ENUM_CURRENT_SETTINGS) else {
            bail!("The screen is gone")
        };
        // SAFETY: as above.
        let before = unsafe { new.Anonymous1.Anonymous2.dmDisplayOrientation.0 } as usize;
        if before % 2 != index % 2 {
            (new.dmPelsWidth, new.dmPelsHeight) = (new.dmPelsHeight, new.dmPelsWidth);
        }
        new.Anonymous1.Anonymous2.dmDisplayOrientation = DEVMODE_DISPLAY_ORIENTATION(index as _);
        new.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYORIENTATION;
        try_mode(target.clone(), new)
    }));

    if let Some((least, now, most)) = brightness(&device) {
        let target = device.clone();
        let level = (now.max(least) - least) as f32 / (most - least) as f32;
        rows.push(Row::new('\u{E706}', "Brightness").about("Of the monitor itself").slider(
            level,
            percent,
            move |level| {
                let value = least + ((most - least) as f32 * level).round() as u32;
                with_monitor(&target, |monitor| {
                    // SAFETY: a live monitor, passed by value.
                    let done = unsafe {
                        let handle = monitor.hPhysicalMonitor;
                        SetMonitorBrightness(handle, value)
                    };
                    (done != 0).then_some(())
                });
                Ok(())
            },
        ));
    }
    if let Some(on) = hdr(screen) {
        let own = screen.clone();
        rows.push(
            Row::new('\u{E7F7}', "HDR")
                .about("Brighter lights and more colors in films and games")
                .switch(on, move |on| set_hdr(&own, on)),
        );
    }
    rows
}

#[cfg(test)]
mod tests {
    #[test]
    fn words_of_directx() {
        let text = "SwapEffectUpgradeEnable=1;GpuPreference=2;";
        assert_eq!(super::word(text, "GpuPreference"), Some(2));
        assert_eq!(super::word(text, "Gpu"), None);
        let new = super::with_word(text, "GpuPreference", 1);
        assert_eq!(new, "SwapEffectUpgradeEnable=1;GpuPreference=1;");
        assert_eq!(super::with_word("", "A", 0), "A=0;");
    }

    use super::*;

    /// Only asks. The screen stays as it is.
    #[test]
    fn listed_modes_are_accepted() {
        for screen in screens() {
            let Some(now) = mode(&screen.device, ENUM_CURRENT_SETTINGS) else { continue };
            let size = (now.dmPelsWidth, now.dmPelsHeight);
            if let Ok(same) = find(&screen.device, size, None) {
                assert_eq!(test(&screen.device, &same), DISP_CHANGE_SUCCESSFUL);
            }
            assert!(find(&screen.device, (1, 1), None).is_err());
        }
    }
}
