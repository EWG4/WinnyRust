//! The design, the colors and the type sizes shared by every window.
//!
//! A palette gives a color to every part, and the user can replace each of them. What the colors
//! are depends on where something is drawn, because the taskbar, menus and windows can have
//! different backgrounds: [`within`] says so.

use std::{cell::Cell, sync::LazyLock};

use rs_ipc::config::{self, Config, Design, Palette, UiConfig};
use windows::{
    Win32::{
        Foundation::{LPARAM, WPARAM},
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::WindowsAndMessaging::{HWND_BROADCAST, PostMessageW, RegisterWindowMessageW},
    },
    core::{PCWSTR, w},
};

use crate::{geometry::Color, motion, text::Type};

// Heavier than usual, for letters that are easy to see and not sharp.
pub const SMALL: Type = Type::text(11.0, 590);
pub const CAPTION: Type = Type::text(12.0, 580);
pub const CAPTION_STRONG: Type = Type::text(12.0, 690);
pub const BODY: Type = Type::text(14.0, 560);
pub const STRONG: Type = Type::text(14.0, 680);
pub const SUBTITLE: Type = Type::display(18.0, 660);
pub const TITLE: Type = Type::display(28.0, 660);

pub const ROUND: f32 = 14.0;
pub const ROUND_SMALL: f32 = 11.0;

/// The accent color of Windows 11 before the user changes it, in its dark-theme shade.
const DEFAULT_ACCENT: Color = Color::rgb(0x4cc2ff);
/// Less contrast than this cannot be read.
const READABLE: f32 = 3.0;

/// Where something is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ground {
    Window,
    /// Menus, dialogs, and cards that open from the taskbar.
    Popup,
    Bar,
    /// Right on the wallpaper.
    Desktop,
}

/// One color for every part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    pub background: Color,
    pub popup: Color,
    pub bar: Color,
    pub surface: Color,
    pub field: Color,
    pub text: Color,
    pub highlight: Color,
    pub border: Color,
    pub accent: Color,
    pub danger: Color,
    pub attention: Color,
    pub good: Color,
}

#[derive(Debug, Clone, Copy)]
struct Look {
    design: Design,
    /// The wallpaper alone gives the glass its color.
    clear: bool,
    opacity: Option<f32>,
    roundness: f32,
    colors: Colors,
    ground: Ground,
}

thread_local! {
    static LOOK: Cell<Option<Look>> = const { Cell::new(None) };
}

/// The colors of a palette, before the user changed any.
pub fn palette(palette: Palette) -> Colors {
    let make = |[background, popup, bar, surface, field, text, highlight, border]: [u32; 8],
                accent: Option<u32>| Colors {
        background: Color::rgb(background),
        popup: Color::rgb(popup),
        bar: Color::rgb(bar),
        surface: Color::rgb(surface),
        field: Color::rgb(field),
        text: Color::rgb(text),
        highlight: Color::rgb(highlight),
        border: Color::rgb(border),
        accent: accent.map_or_else(windows_accent, Color::rgb),
        danger: Color::rgb(0xc42b1c),
        attention: Color::rgb(0xfcb040),
        good: Color::rgb(0x6ccb5f),
    };
    #[rustfmt::skip]
    let colors = match palette {
        Palette::Graphite => make(
            [0x0d0d0e, 0x161618, 0x101012, 0x1d1d20, 0x080809, 0xe9e9ec, 0xffffff, 0x303034],
            Some(0xb9bcc4),
        ),
        Palette::Steel => make(
            [0x4a4c51, 0x3d3f44, 0x43454a, 0x18191b, 0x2b2c30, 0xf4f4f6, 0xffffff, 0x5f6167],
            Some(0xd5d8df),
        ),
        Palette::Silver => make(
            [0xc4c6ca, 0xd2d4d8, 0xb9bbc0, 0xd6d8db, 0xe2e3e6, 0x0c0c0e, 0x000000, 0xa3a5ab],
            Some(0x26282c),
        ),
        Palette::Dark | Palette::Clear => make(
            [0x202020, 0x2b2b2b, 0x1c1c1c, 0x2d2d2d, 0x191919, 0xffffff, 0xffffff, 0x3d3d3d],
            None,
        ),
        Palette::Light => make(
            [0xf3f3f3, 0xf9f9f9, 0xeeeeee, 0xfcfcfc, 0xffffff, 0x1a1a1a, 0x000000, 0xd9d9d9],
            None,
        ),
        Palette::Windows => return self::palette(if windows_is_light() {
            Palette::Light
        } else {
            Palette::Dark
        }),
        Palette::Midnight => make(
            [0x0b1020, 0x141b31, 0x0e1428, 0x18213d, 0x080c19, 0xe6ebff, 0xa9bbff, 0x2a3560],
            Some(0x7aa2ff),
        ),
        Palette::Forest => make(
            [0x0c1511, 0x15211b, 0x0f1a15, 0x1a2a22, 0x08100c, 0xe6f3eb, 0xa8e0c0, 0x2a4438],
            Some(0x4fd1a0),
        ),
        Palette::Plum => make(
            [0x150e1a, 0x21172a, 0x1a1121, 0x2a1d36, 0x0f0a13, 0xf4eafa, 0xe0b8ff, 0x432f55],
            Some(0xc792ff),
        ),
        Palette::Sand => make(
            [0xece6dc, 0xf5f0e8, 0xe3dcd0, 0xf8f4ed, 0xfffdf9, 0x2a241c, 0x000000, 0xd0c6b6],
            Some(0xb0602a),
        ),
    };
    colors
}

/// What the user has chosen, over the palette.
pub fn colors_of(ui: &UiConfig) -> Colors {
    let base = palette(ui.palette);
    let or = |own: Option<config::Color>, base: Color| own.map_or(base, |own| Color::rgb(own.0));
    Colors {
        background: or(ui.background, base.background),
        // Whoever changes the background means the menus too, unless they say otherwise.
        popup: or(ui.popup.or(ui.background), base.popup),
        bar: or(ui.bar, base.bar),
        surface: or(ui.surface, base.surface),
        field: or(ui.field, base.field),
        text: or(ui.text, base.text),
        highlight: or(ui.highlight, base.highlight),
        border: or(ui.border, base.border),
        accent: or(ui.accent, base.accent),
        danger: or(ui.danger, base.danger),
        attention: or(ui.attention, base.attention),
        good: or(ui.good, base.good),
    }
}

/// Applies to this thread.
pub fn apply(ui: &UiConfig) {
    motion::set_movement(ui.movement);
    let percent = |value: u32, least, most| value.clamp(least, most) as f32 / 100.0;
    LOOK.set(Some(Look {
        design: ui.design,
        clear: ui.palette == Palette::Clear && ui.background.is_none(),
        opacity: ui.opacity.map(|value| percent(value, 30, 100)),
        roundness: ui.roundness.map_or(1.0, |value| percent(value, 0, 200)),
        colors: colors_of(ui),
        ground: Ground::Window,
    }));
}

/// Reads the settings again.
pub fn reload() {
    match Config::load() {
        Ok(config) => apply_all(&config),
        Err(error) => tracing::warn!(%error, "keeping the colors"),
    }
}

/// The colors, and the wallpaper that shines through the glass: while rs-shell is the shell, that
/// is the one from our settings.
pub fn apply_all(config: &Config) {
    if !crate::shell::explorer_is_running() {
        let color = config.desktop.color.map(|color| Color::rgb(color.0));
        let picture = rs_ipc::slideshow::current(&config.desktop);
        let picture = picture.or_else(|| config.desktop.wallpaper.clone());
        crate::backdrop::choose_wallpaper(picture, color);
    }
    apply(&config.ui);
}

/// The message that tells every window of ours to look at the colors again.
pub fn changed_message() -> u32 {
    thread_local! {
        static MESSAGE: Cell<u32> = const { Cell::new(0) };
    }
    if MESSAGE.get() == 0 {
        // SAFETY: a static string.
        MESSAGE.set(unsafe { RegisterWindowMessageW(w!("rs-shell-look")) });
    }
    MESSAGE.get()
}

/// Tells all our programs that the look has changed.
pub fn announce() {
    // SAFETY: posting takes no pointers. Other programs do not know the message.
    let told =
        unsafe { PostMessageW(Some(HWND_BROADCAST), changed_message(), WPARAM(0), LPARAM(0)) };
    if let Err(error) = told {
        tracing::warn!(%error, "nobody heard of the new colors");
    }
}

fn look() -> Look {
    LOOK.get().unwrap_or_else(|| {
        // For pictures of every design: `RS_LOOK='palette = "light"'`.
        let own = std::env::var("RS_LOOK").ok().filter(|_| cfg!(debug_assertions));
        let own = own.and_then(|text| UiConfig::parse(&text).ok());
        apply(&own.unwrap_or_default());
        // Just set.
        LOOK.get().unwrap_or(Look {
            design: Design::Soft,
            clear: false,
            opacity: None,
            roundness: 1.0,
            colors: palette(Palette::Dark),
            ground: Ground::Window,
        })
    })
}

/// Draws `body` with colors that can be read on `ground`.
pub fn within<R>(ground: Ground, body: impl FnOnce() -> R) -> R {
    let before = look();
    LOOK.set(Some(Look { ground, ..before }));
    let result = body();
    LOOK.set(Some(before));
    result
}

pub fn is_soft() -> bool {
    look().design == Design::Soft
}

/// The wallpaper alone colors the glass.
pub fn is_clear() -> bool {
    look().clear
}

/// How opaque windows are, if the user wants it differently.
pub fn opacity() -> Option<f32> {
    look().opacity
}

/// Corners as the design wants them. The windows were drawn for glass, which is very round.
pub fn round(radius: f32) -> f32 {
    let look = look();
    let radius = match look.design {
        Design::Glass => radius,
        Design::Soft if radius <= 6.0 => radius,
        Design::Soft => 6.0 + (radius - 6.0) * 0.25,
    };
    radius * look.roundness
}

/// What lies behind everything that is drawn now.
pub fn background() -> Color {
    let look = look();
    match look.ground {
        Ground::Window => look.colors.background,
        Ground::Popup => look.colors.popup,
        Ground::Bar => look.colors.bar,
        Ground::Desktop => Color::rgb(0x202024),
    }
}

fn luminance(color: Color) -> f32 {
    // Asked for many times in every frame.
    static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
        std::array::from_fn(|channel| {
            let value = channel as f32 / 255.0;
            if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
        })
    });
    let [_, r, g, b] = color.0.to_be_bytes().map(|channel| LINEAR[usize::from(channel)]);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// 1 for the same color, 21 for black and white.
pub fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Black or white, whichever can be read better on `color`.
pub fn on(color: Color) -> Color {
    let (black, white) = (Color::rgb(0x101014), Color::WHITE);
    // White looks right on strong colors long before the numbers say so.
    if contrast(white, color) >= 2.6 { white } else { black }
}

pub fn text() -> Color {
    let look = look();
    if look.ground == Ground::Desktop {
        return Color::WHITE;
    }
    let behind = background();
    if contrast(look.colors.text, behind) >= READABLE { look.colors.text } else { on(behind) }
}

fn is_light() -> bool {
    luminance(background()) > 0.3
}

pub fn muted() -> Color {
    text().alpha(0.84)
}

pub fn faint() -> Color {
    text().alpha(if is_light() { 0.70 } else { 0.66 })
}

pub fn disabled() -> Color {
    text().alpha(0.38)
}

/// Over what is selected or under the pointer.
pub fn highlight() -> Color {
    let look = look();
    match look.ground {
        Ground::Desktop => Color::WHITE,
        _ if contrast(look.colors.highlight, background()) >= 1.5 => look.colors.highlight,
        _ => on(background()),
    }
}

/// Glass on glass, and the empty part of sliders.
pub fn piece() -> Color {
    if !is_soft() && is_light() { Color::WHITE.alpha(0.42) } else { highlight().alpha(0.14) }
}

/// Cards and buttons.
pub fn surface() -> Color {
    let look = look();
    // On a bar or a menu of another color a card keeps its distance from what is behind it.
    if contrast(look.colors.surface, text()) >= READABLE {
        look.colors.surface
    } else {
        highlight().alpha(0.08)
    }
}

/// Where lists lie, and where one types. `depth` is how dark it was meant on glass.
pub fn well(depth: f32) -> Color {
    let look = look();
    if look.clear && look.design == Design::Glass {
        return Color::rgb(0).alpha(depth);
    }
    if contrast(look.colors.field, text()) < READABLE {
        return highlight().alpha(depth * 0.3);
    }
    look.colors.field.alpha(depth * if look.design == Design::Soft { 3.0 } else { 2.0 })
}

/// Something opaque that lies over a page: a question, a notice.
pub fn sheet() -> Color {
    let popup = look().colors.popup;
    // The text on it is that of the window.
    if contrast(popup, text()) >= 4.5 { popup } else { background() }
}

pub fn line() -> Color {
    let look = look();
    match look.design {
        Design::Glass => highlight().alpha(0.09),
        Design::Soft if look.ground == Ground::Desktop => Color::WHITE.alpha(0.2),
        Design::Soft => look.colors.border,
    }
}

/// The accent color, light or dark enough for what is behind it.
pub fn accent() -> Color {
    let behind = background();
    // On glass it stands before a picture, not before one color.
    let least = match look().design {
        Design::Glass if luminance(behind) <= 0.3 => 6.0,
        Design::Soft if luminance(behind) <= 0.3 => 4.5,
        _ => READABLE,
    };
    readable_by(look().colors.accent, behind, least)
}

fn readable(color: Color, behind: Color) -> Color {
    readable_by(color, behind, READABLE)
}

fn readable_by(mut color: Color, behind: Color, least: f32) -> Color {
    let light = luminance(behind) > 0.3;
    for _ in 0..10 {
        if contrast(color, behind) >= least {
            break;
        }
        color = if light { color.darken(0.12) } else { color.lighten(0.12) };
    }
    color
}

/// Halfway from one color to another by `share`.
pub fn blend(from: Color, to: Color, share: f32) -> Color {
    let (from, to) = (from.0.to_be_bytes(), to.0.to_be_bytes());
    let share = share.clamp(0.0, 1.0);
    Color(u32::from_be_bytes(std::array::from_fn(|i| {
        (f32::from(from[i]) + (f32::from(to[i]) - f32::from(from[i])) * share).round() as u8
    })))
}

/// Text on something that fills up with `color`.
pub fn text_on(color: Color, share: f32) -> Color {
    if share > 0.5 { on(color) } else { text() }
}

/// Text on the accent color.
pub fn on_accent() -> Color {
    on(accent())
}

pub fn danger() -> Color {
    look().colors.danger
}

/// The same for words.
pub fn danger_text() -> Color {
    readable(danger(), background())
}

pub fn attention() -> Color {
    readable(look().colors.attention, background())
}

pub fn good() -> Color {
    readable(look().colors.good, background())
}

/// What the user chose in Windows, without changing it for our background.
pub fn windows_accent() -> Color {
    let value = read_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"));
    value.map_or(DEFAULT_ACCENT, |value| {
        let [_, b, g, r] = value.to_be_bytes();
        Color(u32::from_be_bytes([255, r, g, b]))
    })
}

fn windows_is_light() -> bool {
    read_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w!("AppsUseLightTheme"),
    ) == Some(1)
}

pub fn read_dword(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: both strings are NUL-terminated; pointer and size describe `value`.
    let result = unsafe {
        let data = Some((&raw mut value).cast());
        RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, data, Some(&mut size))
    };
    result.is_ok().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_palette_can_be_read_everywhere() {
        for name in Palette::ALL {
            for design in [Design::Soft, Design::Glass] {
                apply(&UiConfig { palette: name, design, ..Default::default() });
                for ground in [Ground::Window, Ground::Popup, Ground::Bar] {
                    within(ground, || {
                        assert!(contrast(text(), background()) >= 7.0, "{name:?} {ground:?}");
                        assert!(contrast(text(), surface()) >= 7.0, "{name:?} {ground:?} card");
                        assert!(contrast(accent(), background()) >= READABLE, "{name:?}");
                    });
                }
            }
        }
    }

    #[test]
    fn own_colors_win_but_stay_readable() {
        let own = |color| Some(config::Color(color));
        apply(&UiConfig { background: own(0x336699), text: own(0xffee00), ..Default::default() });
        assert_eq!(background(), Color::rgb(0x336699));
        assert_eq!(text(), Color::rgb(0xffee00));
        within(Ground::Popup, || assert_eq!(background(), Color::rgb(0x336699)));
        // Black on black is a mistake nobody could take back.
        apply(&UiConfig { background: own(0), text: own(0x050505), ..Default::default() });
        assert_eq!(text(), Color::WHITE);
    }

    #[test]
    fn soft_corners_are_smaller_and_can_be_changed() {
        apply(&UiConfig::default());
        assert_eq!(round(26.0), 11.0);
        assert_eq!(round(4.0), 4.0);
        apply(&UiConfig { roundness: Some(0), ..Default::default() });
        assert_eq!(round(26.0), 0.0);
        apply(&UiConfig { design: Design::Glass, ..Default::default() });
        assert_eq!(round(26.0), 26.0);
    }
}
