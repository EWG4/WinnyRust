//! Which picture or color the desktop shows.

use std::path::PathBuf;

use rs_ipc::{config::DesktopConfig, slideshow};
use rs_ui::{backdrop, geometry::Color};

/// The picture of the slideshow, the configured one, or the one the user chose in Windows.
pub fn path(config: &DesktopConfig) -> Option<PathBuf> {
    slideshow::current(config)
        .or_else(|| config.wallpaper.clone())
        .or_else(backdrop::wallpaper_path)
}

pub fn color(config: &DesktopConfig) -> Color {
    config.color.map_or_else(backdrop::desktop_color, |color| Color::rgb(color.0))
}
