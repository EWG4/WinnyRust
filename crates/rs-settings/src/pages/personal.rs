use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rs_ipc::config::Config;
use windows::{
    Storage::StorageFile,
    System::UserProfile::LockScreen,
    Win32::{
        Foundation::{COLORREF, LPARAM, WPARAM},
        Graphics::Gdi::{AddFontResourceW, COLOR_BACKGROUND, RemoveFontResourceW, SetSysColors},
        System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
        UI::WindowsAndMessaging::{
            HWND_BROADCAST, SPI_GETCLIENTAREAANIMATION, SPI_GETDESKWALLPAPER,
            SPI_SETCLIENTAREAANIMATION, SPI_SETCURSORS, SPI_SETDESKWALLPAPER,
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendNotifyMessageW, SystemParametersInfoW,
            WM_FONTCHANGE,
        },
    },
    core::{BOOL, HSTRING},
};

use super::{Flag, Hive, children};
use crate::{
    model::{After, Change, Control, Page, Row},
    sys,
};

const DESKTOP: &str = r"Control Panel\Desktop";
const THEMES: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const COLORS: [u32; 12] = [
    0x4cc2ff, 0x3b82f6, 0x8b5cf6, 0xd946ef, 0xf43f5e, 0xef4444, 0xf97316, 0xfacc15, 0x84cc16,
    0x22c55e, 0x14b8a6, 0x94a3b8,
];
const PICTURES: usize = 12;

fn wallpaper() -> Option<String> {
    let mut path = [0u16; 260];
    // SAFETY: the buffer comes with its length.
    unsafe {
        let out = Some(path.as_mut_ptr().cast());
        let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
        SystemParametersInfoW(SPI_GETDESKWALLPAPER, path.len() as u32, out, none).ok()?;
    }
    let end = path.iter().position(|unit| *unit == 0)?;
    (end > 0).then(|| String::from_utf16_lossy(&path[..end]))
}

fn set_wallpaper(path: &str) -> Result<()> {
    let mut units: Vec<u16> = path.encode_utf16().chain([0]).collect();
    sys::set_parameter(SPI_SETDESKWALLPAPER, 0, Some(units.as_mut_ptr().cast()))?;
    // A picture in our own settings would win over the one of Windows.
    if Config::load().is_ok_and(|config| config.desktop.wallpaper.is_some()) {
        sys::set_own("desktop", "wallpaper", path)?;
    }
    Ok(())
}

/// The pictures that come with Windows.
fn pictures(folder: &Path, depth: u32, found: &mut Vec<PathBuf>) {
    let Ok(items) = std::fs::read_dir(folder) else { return };
    for item in items.flatten() {
        let path = item.path();
        if path.is_dir() {
            if depth > 0 {
                pictures(&path, depth - 1, found);
            }
        } else if path.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("jpg")) {
            found.push(path);
        }
    }
}

const PICTURE_FILES: Option<(&str, &str)> =
    Some(("Pictures", "*.jpg;*.jpeg;*.png;*.bmp;*.webp;*.heic"));

fn theme_switch(row: Row, name: &'static str, dark: bool) -> Row {
    let on = sys::number(HKEY_CURRENT_USER, THEMES, name).unwrap_or(1) == 1;
    row.switch(on != dark, move |on| {
        sys::set_number(HKEY_CURRENT_USER, THEMES, name, (on != dark).into())?;
        sys::broadcast("ImmersiveColorSet");
        Ok(())
    })
}

/// The glass of all windows. Also on the page about visual effects.
pub fn transparency_row() -> Row {
    let row = Row::new('\u{E81E}', "Transparency effects")
        .about("Windows let the wallpaper shine through");
    theme_switch(row, "EnableTransparency", false)
}

pub fn animation_row() -> Row {
    let on = sys::parameter::<BOOL>(SPI_GETCLIENTAREAANIMATION).as_bool();
    Row::new('\u{E805}', "Animation effects").about("Windows and buttons that move").switch(
        on,
        |on| {
            let value = usize::from(on) as *mut std::ffi::c_void;
            sys::set_parameter(SPI_SETCLIENTAREAANIMATION, 0, Some(value))
        },
    )
}

pub fn rows() -> Vec<Row> {
    children(
        Page::Personalization,
        &[
            (Page::Look, "Soft or Liquid Glass, palettes, every single color"),
            (Page::Background, "Picture, color, slideshow"),
            (Page::Colors, "Accent color, transparency, dark and light"),
            (Page::Themes, "Ready-made looks, pointers, desktop icons"),
            (Page::LockScreen, "Picture, screen saver, timeout"),
            (Page::Start, "Pinned and recent items, folders"),
            (Page::Taskbar, "Style, position, alignment, hiding, clock, tray icons"),
            (Page::Desktop, "App folders, shelf, icons"),
            (Page::Fonts, "Install and remove"),
        ],
    )
}

/// Windows' numbers for how a picture fills the screen.
const FITS: [(&str, &str, &str); 6] = [
    ("Fill", "10", "0"),
    ("Fit", "6", "0"),
    ("Stretch", "2", "0"),
    ("Tile", "0", "1"),
    ("Center", "0", "0"),
    ("Span", "22", "0"),
];

const PLAIN: [u32; 12] = [
    0x000000, 0x1c2b3a, 0x0b3d5c, 0x12403c, 0x23462b, 0x4a3b1c, 0x5a2d1f, 0x5b1f33, 0x44245c,
    0x2b2f6b, 0x4c5361, 0x8a919e,
];

pub fn background_rows() -> Vec<Row> {
    let config = Config::load().unwrap_or_default().desktop;
    let current = wallpaper();
    let mut found = Vec::new();
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    pictures(&Path::new(&windows).join(r"Web\Wallpaper"), 2, &mut found);
    found.sort();
    let mut list: Vec<String> = found.iter().map(|path| path.display().to_string()).collect();
    if let Some(current) = &current
        && let Some(at) = list.iter().position(|path| path.eq_ignore_ascii_case(current))
    {
        list.remove(at);
    }
    list.splice(0..0, current.clone().filter(|path| Path::new(path).is_file()));
    list.truncate(PICTURES);
    let marked = (!list.is_empty() && current.is_some()).then_some(0);
    let mut rows = vec![
        Row::new('\u{E8B9}', "Picture")
            .group("Picture")
            .about(current.clone().unwrap_or_else(|| "A plain color".into()))
            .button("Choose a picture", || {
                Ok(match sys::choose("Choose a wallpaper", PICTURE_FILES)? {
                    Some(path) => {
                        set_wallpaper(&path)?;
                        After::Reload
                    }
                    None => After::Stay,
                })
            }),
    ];
    if !list.is_empty() {
        let own = list.clone();
        rows.push(Row::new('\u{E8B9}', "Pictures").act(
            Control::Gallery(list, marked),
            move |change| {
                let Change::Pick(index) = change else { return Ok(After::Stay) };
                set_wallpaper(&own[index])?;
                Ok(After::Reload)
            },
        ));
    }
    let style = Hive::User.text(DESKTOP, "WallpaperStyle").unwrap_or_else(|| "10".into());
    let tile = Hive::User.text(DESKTOP, "TileWallpaper").unwrap_or_else(|| "0".into());
    let at = FITS.iter().position(|(_, number, tiles)| *number == style && *tiles == tile);
    rows.push(Row::new('\u{E740}', "How it fills the screen").choice(
        FITS.iter().map(|(name, ..)| (*name).to_owned()).collect(),
        at,
        |index| {
            let (_, style, tile) = FITS[index];
            Hive::User.set_text(DESKTOP, "WallpaperStyle", style)?;
            Hive::User.set_text(DESKTOP, "TileWallpaper", tile)?;
            // The same picture again, so that everybody draws it anew.
            set_wallpaper(&wallpaper().unwrap_or_default())
        },
    ));
    let plain = current.is_none();
    let color = Hive::User.text(r"Control Panel\Colors", "Background").and_then(|text| {
        let parts: Vec<u32> = text.split(' ').filter_map(|part| part.parse().ok()).collect();
        let [r, g, b] = parts[..] else { return None };
        Some(r << 16 | g << 8 | b)
    });
    let at = color.filter(|_| plain).and_then(|color| PLAIN.iter().position(|one| *one == color));
    rows.push(Row::new('\u{E790}', "A plain color").group("Color").act(
        Control::Swatches(PLAIN.to_vec(), at.unwrap_or(usize::MAX)),
        |change| {
            let Change::Pick(index) = change else { return Ok(After::Stay) };
            set_plain(PLAIN[index])?;
            Ok(After::Reload)
        },
    ));
    rows.push(match &config.slideshow {
        Some(folder) => Row::new('\u{E768}', "Slideshow")
            .group("Slideshow")
            .about(folder.display().to_string())
            .button("Stop", || {
                rs_ipc::config::remove("desktop", "slideshow")?;
                sys::reload_shell();
                Ok(After::Reload)
            }),
        None => Row::new('\u{E768}', "Slideshow")
            .group("Slideshow")
            .about("One picture of a folder after the other. While rs-shell is the shell")
            .button("Choose a folder", || {
                let Some(folder) = sys::choose("Pictures to show", None)? else {
                    return Ok(After::Stay);
                };
                sys::set_own("desktop", "slideshow", folder)?;
                Ok(After::Reload)
            }),
    });
    if config.slideshow.is_some() {
        const MINUTES: [u32; 6] = [1, 10, 30, 60, 360, 1440];
        let names = ["1 minute", "10 minutes", "30 minutes", "1 hour", "6 hours", "1 day"];
        let at = MINUTES.iter().position(|time| *time == config.slideshow_minutes);
        rows.push(Row::new('\u{E823}', "Another picture every").choice(
            super::names(&names),
            at,
            |index| sys::set_own("desktop", "slideshow_minutes", i64::from(MINUTES[index])),
        ));
        rows.push(Row::new('\u{E8B1}', "In any order").switch(config.slideshow_shuffle, |on| {
            sys::set_own("desktop", "slideshow_shuffle", on)
        }));
    }
    rows.push(Row::new('\u{E793}', "Contrast themes").group("Related").go(Page::Contrast));
    rows
}

fn set_plain(color: u32) -> Result<()> {
    let [_, r, g, b] = color.to_be_bytes();
    let native = COLORREF(u32::from_be_bytes([0, b, g, r]));
    // SAFETY: both arrays have one element, as the first argument says.
    unsafe { SetSysColors(1, &COLOR_BACKGROUND.0, &native)? };
    Hive::User.set_text(r"Control Panel\Colors", "Background", &format!("{r} {g} {b}"))?;
    set_wallpaper("")
}

/// For our windows, and for those programs that ask Windows.
fn set_accent(color: Option<u32>) -> Result<()> {
    let Some(color) = color else {
        rs_ipc::config::remove("ui", "accent")?;
        rs_ui::theme::announce();
        return Ok(());
    };
    let [_, r, g, b] = color.to_be_bytes();
    let native = u32::from_be_bytes([255, b, g, r]);
    let dwm = r"Software\Microsoft\Windows\DWM";
    Hive::User.set_number(dwm, "AccentColor", native)?;
    Hive::User.set_number(dwm, "ColorizationColor", 0xc400_0000 | color)?;
    let menu = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";
    Hive::User.set_number(menu, "AccentColorMenu", native)?;
    sys::broadcast("ImmersiveColorSet");
    rs_ipc::config::set("ui", "accent", format!("#{color:06X}"))?;
    rs_ui::theme::announce();
    Ok(())
}

pub fn color_rows() -> Vec<Row> {
    let accent = Config::load().ok().and_then(|config| config.ui.accent).map(|color| color.0);
    let mut colors = vec![rs_ui::theme::windows_accent().0 & 0xff_ffff];
    colors.extend(COLORS);
    let marked = accent.map_or(0, |accent| {
        colors.iter().skip(1).position(|color| *color == accent).map_or(usize::MAX, |at| at + 1)
    });
    let own = colors.clone();
    vec![
        Row::new('\u{E771}', "Design and colors of rs-shell")
            .about("Soft or Liquid Glass, palettes, and every single color")
            .go(Page::Look),
        theme_switch(
            Row::new('\u{E708}', "Dark mode for apps")
                .group("Mode")
                .about("Programs that follow Windows"),
            "AppsUseLightTheme",
            true,
        ),
        theme_switch(
            Row::new('\u{E708}', "Dark mode for Windows")
                .about("Menus and surfaces of Windows itself"),
            "SystemUsesLightTheme",
            true,
        ),
        transparency_row(),
        Row::new('\u{E790}', "Accent color")
            .group("Accent color")
            .about("The first one is the color of Windows")
            .act(Control::Swatches(colors, marked), move |change| {
                let Change::Pick(index) = change else { return Ok(After::Stay) };
                set_accent((index > 0).then(|| own[index]))?;
                Ok(After::Reload)
            }),
        Row::new('\u{E790}', "Another color")
            .about(accent.map_or(String::new(), |color| format!("Now #{color:06X}")))
            .ask("Enter", "Accent color", "#4CC2FF", |text| {
                let digits = text.trim().trim_start_matches('#');
                let color = u32::from_str_radix(digits, 16).ok().filter(|_| digits.len() == 6);
                set_accent(Some(color.context("Six digits, such as #4CC2FF")?))?;
                Ok(After::Reload)
            }),
        Flag::user(r"Software\Microsoft\Windows\DWM", "ColorPrevalence").row_then(
            Row::new('\u{E737}', "On title bars and window borders")
                .about("Of programs with the frame of Windows"),
            || {
                sys::broadcast("ImmersiveColorSet");
                Ok(())
            },
        ),
        Row::new('\u{E793}', "Contrast themes").group("Related").go(Page::Contrast),
        Row::new('\u{F08C}', "Night light").go(Page::NightLight),
    ]
}

/// What we need from a `.theme` file, which is an ordinary INI file.
#[derive(Debug, Default, PartialEq)]
struct Theme {
    wallpaper: Option<String>,
    dark: Option<bool>,
    accent: Option<u32>,
}

fn read_theme(text: &str) -> Theme {
    let mut theme = Theme::default();
    for line in text.lines() {
        let Some((name, value)) = line.split_once('=') else { continue };
        let value = value.trim();
        match name.trim().to_lowercase().as_str() {
            "wallpaper" if !value.is_empty() => {
                theme.wallpaper = Some(rs_ui::shell::expand(value));
            }
            "appmode" => theme.dark = Some(value.eq_ignore_ascii_case("dark")),
            "colorizationcolor" => {
                let digits = value.trim_start_matches("0X").trim_start_matches("0x");
                theme.accent = u32::from_str_radix(digits, 16).ok().map(|c| c & 0xff_ffff);
            }
            _ => {}
        }
    }
    theme
}

fn apply_theme(file: &Path) -> Result<()> {
    let bytes = std::fs::read(file)?;
    // Some are UTF-16, the others plain.
    let text = match bytes.strip_prefix(&[0xff, 0xfe]) {
        Some(rest) => {
            let units: Vec<u16> =
                rest.as_chunks::<2>().0.iter().map(|two| u16::from_le_bytes(*two)).collect();
            String::from_utf16_lossy(&units)
        }
        None => String::from_utf8_lossy(&bytes).into_owned(),
    };
    let theme = read_theme(&text);
    if let Some(dark) = theme.dark {
        for name in ["AppsUseLightTheme", "SystemUsesLightTheme"] {
            Hive::User.set_number(THEMES, name, (!dark).into())?;
        }
        sys::broadcast("ImmersiveColorSet");
    }
    if let Some(accent) = theme.accent {
        set_accent(Some(accent))?;
    }
    if let Some(picture) = theme.wallpaper.filter(|path| Path::new(path).is_file()) {
        set_wallpaper(&picture)?;
    }
    Ok(())
}

const CURSORS: &str = r"Control Panel\Cursors";
const SCHEMES: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Control Panel\Cursors\Schemes";
/// In the order the schemes list their files.
const CURSOR_NAMES: [&str; 17] = [
    "Arrow",
    "Help",
    "AppStarting",
    "Wait",
    "Crosshair",
    "IBeam",
    "NWPen",
    "No",
    "SizeNS",
    "SizeWE",
    "SizeNWSE",
    "SizeNESW",
    "SizeAll",
    "UpArrow",
    "Hand",
    "Pin",
    "Person",
];

/// Pointers in the look of a scheme, by its name.
pub fn cursor_row() -> Row {
    let mut schemes = sys::values(HKEY_LOCAL_MACHINE, SCHEMES);
    schemes.retain(|name| !name.is_empty());
    schemes.sort();
    let now = Hive::User.text(CURSORS, "");
    let at = schemes.iter().position(|name| Some(name) == now.as_ref());
    if schemes.is_empty() {
        return Row::new('\u{E8B0}', "Pointers").open("main.cpl", ",1");
    }
    Row::new('\u{E8B0}', "Pointer style").choice(schemes.clone(), at, move |index| {
        let list = Hive::Machine.text(SCHEMES, &schemes[index]).unwrap_or_default();
        let files: Vec<&str> = list.split(',').collect();
        for (at, name) in CURSOR_NAMES.into_iter().enumerate() {
            let file = files.get(at).map(|file| rs_ui::shell::expand(file.trim()));
            Hive::User.set_text(CURSORS, name, &file.unwrap_or_default())?;
        }
        Hive::User.set_text(CURSORS, "", &schemes[index])?;
        sys::set_parameter(SPI_SETCURSORS, 0, None)
    })
}

pub fn theme_rows() -> Vec<Row> {
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let own = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let mut files: Vec<PathBuf> =
        [format!(r"{windows}\Resources\Themes"), format!(r"{own}\Microsoft\Windows\Themes")]
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flat_map(|items| items.flatten().map(|item| item.path()))
            .filter(|path| path.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("theme")))
            .collect();
    files.sort();
    let mut rows = Vec::new();
    for file in files {
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let title = match name.as_str() {
            "aero" => "Windows (light)".to_owned(),
            "dark" => "Windows (dark)".to_owned(),
            "spotlight" | "Custom" => continue,
            // "themeA" and so on. The pictures tell more than these names.
            other => other.replace("theme", "Theme "),
        };
        rows.push(Row::new('\u{E771}', title).button("Apply", move || {
            apply_theme(&file)?;
            Ok(After::Tell("Picture, mode and color are set".into()))
        }));
    }
    if let Some(first) = rows.first_mut() {
        first.group = Some("Themes");
    }
    rows.push(cursor_row().group("Parts"));
    rows.push(Row::new('\u{E8B9}', "Background").go(Page::Background));
    rows.push(Row::new('\u{E790}', "Colors").go(Page::Colors));
    rows.push(
        Row::new('\u{E8D6}', "Sounds")
            .open("rundll32.exe", "shell32.dll,Control_RunDLL mmsys.cpl,,2"),
    );
    rows.push(
        Row::new('\u{E8FC}', "Desktop icons")
            .group("Related")
            .about("This PC, Recycle Bin and others")
            .go(Page::DesktopIcons),
    );
    rows.push(Row::new('\u{E793}', "Contrast themes").go(Page::Contrast));
    rows
}

const ICONS: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel";

pub fn icon_rows() -> Vec<Row> {
    let icon = |glyph, title: &str, id: &str, shown: bool| {
        // The value says whether it is hidden.
        let mut flag = Flag::user(ICONS, id).values(0, 1);
        if shown {
            flag = flag.on_by_default();
        }
        flag.row_then(Row::new(glyph, title), || {
            sys::reload_shell();
            Ok(())
        })
    };
    vec![
        icon('\u{E7F8}', "This PC", "{20D04FE0-3AEA-1069-A2D8-08002B30309D}", false),
        icon('\u{E74D}', "Recycle Bin", "{645FF040-5081-101B-9F08-00AA002F954E}", true),
        icon('\u{E77B}', "Your files", "{59031A47-3F72-44A7-89C5-5595FE6B30EE}", false),
        icon('\u{E968}', "Network", "{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}", false),
        icon('\u{E713}', "Control Panel", "{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}", false),
        Row::new('\u{F168}', "App folders and the shelf")
            .group("Related")
            .about("Icons in folders, and a place for files at the side")
            .go(Page::Desktop),
    ]
}

pub fn lock_rows() -> Vec<Row> {
    let picture = LockScreen::OriginalImageFile()
        .and_then(|address| address.DisplayUri())
        .map(|text| text.to_string_lossy().replace("file:///", "").replace("%20", " "));
    let saver = Hive::User.text(DESKTOP, "SCRNSAVE.EXE");
    let minutes = Hive::User.text(DESKTOP, "ScreenSaveTimeOut").and_then(|t| t.parse::<u32>().ok());
    vec![
        Row::new('\u{E8B9}', "Picture")
            .group("Lock screen")
            .about(picture.unwrap_or_else(|_| "The one of Windows".into()))
            .button("Choose a picture", || {
                let Some(path) = sys::choose("Picture for the lock screen", PICTURE_FILES)? else {
                    return Ok(After::Stay);
                };
                let set = || -> windows::core::Result<()> {
                    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
                    LockScreen::SetImageFileAsync(&file)?.join()
                };
                rs_system::com::apart(set).context("no thread")??;
                Ok(After::Tell("The lock screen has a new picture".into()))
            }),
        Flag::machine(r"SOFTWARE\Policies\Microsoft\Windows\System", "DisableLogonBackgroundImage")
            .values(0, 1)
            .on_by_default()
            .row(Row::new('\u{E8B9}', "Also behind the sign-in")),
        Flag::machine(
            r"SOFTWARE\Policies\Microsoft\Windows\System",
            "DisableAcrylicBackgroundOnLogon",
        )
        .values(0, 1)
        .on_by_default()
        .row(Row::new('\u{E81E}', "Blur it behind the sign-in")),
        Row::new('\u{E72E}', "Lock now").button("Lock", || {
            // SAFETY: no arguments.
            unsafe { windows::Win32::System::Shutdown::LockWorkStation()? };
            Ok(After::Stay)
        }),
        Row::new('\u{E7F4}', "Screen saver")
            .group("Related")
            .about(match (saver, minutes) {
                (Some(saver), Some(seconds)) => {
                    format!("{}, after {} minutes", super::stem(&saver), seconds / 60)
                }
                _ => "None".into(),
            })
            .open("rundll32.exe", "shell32.dll,Control_RunDLL desk.cpl,,1"),
        Row::new('\u{E945}', "When the screen goes off").go(Page::Power),
        Row::new('\u{E8D7}', "Sign-in options").go(Page::SignIn),
    ]
}

const FONTS: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Fonts";

/// Tells all programs that there is a new font, or one less.
fn fonts_changed() {
    // SAFETY: no pointers are passed; nobody is waited for.
    let _ = unsafe { SendNotifyMessageW(HWND_BROADCAST, WM_FONTCHANGE, WPARAM(0), LPARAM(0)) };
}

/// For this user only, which needs no administrator.
fn install_font(file: &Path) -> Result<String> {
    let folder = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("no folder for fonts")?)
        .join(r"Microsoft\Windows\Fonts");
    std::fs::create_dir_all(&folder)?;
    let target = folder.join(file.file_name().context("this is not a file")?);
    if target.exists() {
        bail!("This font is already installed");
    }
    std::fs::copy(file, &target)?;
    let path = target.display().to_string();
    // SAFETY: the string outlives the call.
    if unsafe { AddFontResourceW(&HSTRING::from(&path)) } == 0 {
        let _ = std::fs::remove_file(&target);
        bail!("Windows does not know this kind of font");
    }
    let name = format!("{} (TrueType)", super::stem(&path));
    Hive::User.set_text(FONTS, &name, &path)?;
    fonts_changed();
    Ok(name)
}

pub fn font_rows() -> Vec<Row> {
    let mut rows = vec![
        Row::new('\u{E710}', "Install a font").group("Fonts").about("For your account").button(
            "Browse",
            || {
                let kinds = Some(("Fonts", "*.ttf;*.otf;*.ttc"));
                let Some(file) = sys::choose("Choose a font", kinds)? else {
                    return Ok(After::Stay);
                };
                let name = install_font(Path::new(&file))?;
                Ok(After::Tell(format!("{name} is installed")))
            },
        ),
        Row::new('\u{E8D2}', "Clear text").about("Fonts on this screen").open("cttune.exe", ""),
        Row::new('\u{E8C1}', "Find a character").open("charmap.exe", ""),
    ];
    let mut own = sys::values(HKEY_CURRENT_USER, FONTS);
    own.sort();
    for (index, name) in own.into_iter().enumerate() {
        let file = Hive::User.text(FONTS, &name).unwrap_or_default();
        let (title, value) = (name.replace(" (TrueType)", ""), name.clone());
        let mut row = Row::new('\u{E8D2}', title.clone()).about(file.clone()).confirm(
            "Remove",
            &format!("Remove {title}?"),
            "Programs that use it show another font.",
            move || {
                // SAFETY: the string outlives the call. It fails if nobody has it loaded.
                let _ = unsafe { RemoveFontResourceW(&HSTRING::from(&file)) };
                sys::delete_value(HKEY_CURRENT_USER, FONTS, &value)?;
                fonts_changed();
                if let Err(error) = std::fs::remove_file(&file) {
                    tracing::info!(%error, "the font file is still in use");
                }
                Ok(After::Reload)
            },
        );
        if index == 0 {
            row = row.group("Installed by you");
        }
        rows.push(row);
    }
    let mut all = sys::values(HKEY_LOCAL_MACHINE, FONTS);
    all.sort();
    for (index, name) in all.into_iter().enumerate() {
        let mut row = Row::new('\u{E8D2}', name.replace(" (TrueType)", ""))
            .text(Hive::Machine.text(FONTS, &name).unwrap_or_default());
        if index == 0 {
            row = row.group("For everybody");
        }
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_files() {
        let text = "[Theme]\r\nDisplayName=x\r\n[Control Panel\\Desktop]\r\nWallpaper=%SystemRoot%\\a.jpg\r\n\
                    [VisualStyles]\r\nColorizationColor=0XC40078D4\r\nAppMode=Dark\r\n";
        let theme = read_theme(text);
        assert_eq!((theme.dark, theme.accent), (Some(true), Some(0x0078d4)));
        let windows = std::env::var("SystemRoot").unwrap();
        assert_eq!(theme.wallpaper, Some(format!(r"{windows}\a.jpg")));
        assert_eq!(read_theme("Wallpaper=\nx"), Theme::default());
    }
}
