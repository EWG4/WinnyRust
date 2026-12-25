//! Which kind of glass a window is made of.

use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::Dwm::{
            DWMNCRENDERINGPOLICY, DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY, DwmSetWindowAttribute,
        },
    },
    core::w,
};

use crate::{
    backdrop::Backdrop,
    geometry::Color,
    liquid::Glass,
    theme::{self, Ground},
};

/// Corners of ordinary windows, in points.
const WINDOW_ROUND: f32 = 26.0;
/// Around an island, in points.
pub const ISLAND_SHADOW: f32 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edge {
    /// Floats above everything, with this radius in points. Shows what was behind it when it
    /// opened.
    Card(f32),
    /// Invisible, except for the islands of glass it draws over the wallpaper.
    Dock,
    /// Nothing at all, but it feels the mouse everywhere: icons on the desktop.
    Clear,
    /// A bar from one side of the screen to the other.
    Flat,
    /// An ordinary window that can be moved, sized and maximized. The wallpaper shines through.
    Window,
}

impl Edge {
    /// Which colors belong on it.
    pub fn ground(self) -> Ground {
        match self {
            Self::Card(_) => Ground::Popup,
            Self::Dock | Self::Flat => Ground::Bar,
            Self::Clear => Ground::Desktop,
            Self::Window => Ground::Window,
        }
    }

    /// Room for the shadow, in points.
    pub fn margin(self) -> f32 {
        match self {
            Self::Card(_) => 26.0,
            Self::Window => 20.0,
            Self::Dock | Self::Flat | Self::Clear => 0.0,
        }
    }

    /// `area` is in pixels on the screen.
    pub fn glass(self, backdrop: &Backdrop, area: RECT, scale: f32) -> Glass {
        theme::within(self.ground(), || {
            if theme::is_soft() {
                self.soft(area, scale)
            } else {
                self.liquid(backdrop, area, scale)
            }
        })
    }

    fn shadow(self, scale: f32) -> f32 {
        if self == Self::Dock { ISLAND_SHADOW * scale } else { self.margin() * scale }
    }

    /// The radius of an island, half as wide as it is thin.
    fn end(area: RECT) -> f32 {
        (area.bottom - area.top).min(area.right - area.left) as f32 / 2.0
    }

    /// A calm surface of one color, with a fine line around it.
    fn soft(self, area: RECT, scale: f32) -> Glass {
        let (radius, least) = match self {
            Self::Card(radius) => (radius, 0.97),
            Self::Dock | Self::Clear => (Self::end(area) / scale, 0.94),
            Self::Flat => (0.0, 0.94),
            Self::Window => (WINDOW_ROUND, 1.0),
        };
        let least = if theme::is_clear() { 0.8 } else { least };
        let opacity = if transparency_enabled() { theme::opacity().unwrap_or(least) } else { 1.0 };
        Glass {
            radius: theme::round(radius) * scale,
            rim: 1.0,
            bend: 0.0,
            tint: theme::background().alpha(opacity),
            shadow: self.shadow(scale),
            line: scale.round().max(1.0),
            border: Some(theme::line()),
        }
    }

    fn liquid(self, backdrop: &Backdrop, area: RECT, scale: f32) -> Glass {
        // Light text needs more tint on a bright page than on a dark one.
        let bright = backdrop.brightness(area);
        let clear = transparency_enabled();
        let color = theme::background();
        // Dark text needs the opposite.
        let strain = if color.brightness() > 0.5 { 1.0 - bright } else { bright };
        let tint = |least: f32, most: f32| {
            let alpha = match theme::opacity() {
                _ if !clear => 1.0,
                Some(opacity) => opacity,
                None => least + (most - least) * strain,
            };
            if !theme::is_clear() {
                return color.alpha(if clear { alpha.max(0.3) } else { 1.0 });
            }
            // On a dark page it looks like frosted light, on a bright one like smoke.
            let shade = |light: f32, dark: f32| (light + (dark - light) * bright.min(1.0)) as u32;
            let color = shade(58.0, 18.0) << 16 | shade(61.0, 19.0) << 8 | shade(72.0, 26.0);
            Color::rgb(color).alpha(alpha)
        };
        let (radius, rim, bend, tint) = match self {
            Self::Card(radius) => (theme::round(radius) * scale, 18.0, 34.0, tint(0.34, 0.74)),
            Self::Dock | Self::Clear => {
                (theme::round(Self::end(area) / scale) * scale, 16.0, 30.0, tint(0.30, 0.62))
            }
            Self::Flat => (0.0, 9.0, 16.0, tint(0.34, 0.66)),
            Self::Window => (theme::round(WINDOW_ROUND) * scale, 12.0, 22.0, tint(0.58, 0.80)),
        };
        Glass {
            radius,
            rim: rim * scale,
            bend: bend * scale,
            tint,
            shadow: self.shadow(scale),
            line: 1.1 * scale,
            border: None,
        }
    }
}

/// Corners, rim and shadow are drawn with the glass, so DWM must not add its own frame.
pub fn dress_window(hwnd: HWND) {
    let policy: DWMNCRENDERINGPOLICY = DWMNCRP_DISABLED;
    // SAFETY: pointer and size describe `policy`, which outlives the call.
    let result = unsafe {
        let size = size_of::<DWMNCRENDERINGPOLICY>() as u32;
        DwmSetWindowAttribute(hwnd, DWMWA_NCRENDERING_POLICY, (&raw const policy).cast(), size)
    };
    if let Err(error) = result {
        tracing::debug!(%error, "Windows keeps its own frame");
    }
}

/// "Transparency effects" in the Windows settings.
fn transparency_enabled() -> bool {
    theme::read_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w!("EnableTransparency"),
    ) != Some(0)
}
