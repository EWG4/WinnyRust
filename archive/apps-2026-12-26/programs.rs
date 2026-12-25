//! Our own small programs, which all live in `rs-apps.exe`, and the apps of Windows they stand in
//! for: those that show no window without explorer.exe.

use std::cell::RefCell;

use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    UI::WindowsAndMessaging::{ICON_BIG, ICON_SMALL, SendMessageW, WM_SETICON},
};

use crate::{
    canvas::Canvas,
    geometry::Color,
    image::{self, Icon, Image},
    text::{Text, Type},
};

/// `rs-apps:calculator` is started, pinned and shown like the path of a program.
pub const SCHEME: &str = "rs-apps:";

pub struct Program {
    pub id: &'static str,
    pub name: &'static str,
    /// More words that find it.
    pub words: &'static str,
    glyph: char,
    colors: (u32, u32),
    /// The beginnings of package names, and address schemes that end with a colon.
    replaces: &'static [&'static str],
}

const fn program(
    id: &'static str,
    name: &'static str,
    words: &'static str,
    glyph: char,
    colors: (u32, u32),
    replaces: &'static [&'static str],
) -> Program {
    Program { id, name, words, glyph, colors, replaces }
}

pub const PROGRAMS: [Program; 12] = [
    program(
        "calculator",
        "Calculator",
        "calc convert units currency programmer graph حاسبة",
        '\u{E8EF}',
        (0x4a90ff, 0x1b4fd8),
        &["microsoft.windowscalculator", "calculator:", "ms-calculator:"],
    ),
    program(
        "clock",
        "Clock",
        "alarm timer stopwatch world time ساعة منبه مؤقت",
        '\u{E823}',
        (0x35c4d7, 0x0b6f9c),
        &["microsoft.windowsalarms", "ms-clock:"],
    ),
    program(
        "todo",
        "To Do",
        "tasks list reminders مهام",
        '\u{E73A}',
        (0x5b8def, 0x2f4bb8),
        &["microsoft.todos", "ms-todo:"],
    ),
    program(
        "recorder",
        "Sound Recorder",
        "voice microphone record تسجيل صوت",
        '\u{E720}',
        (0xff6b6b, 0xc42b3f),
        &["microsoft.windowssoundrecorder", "ms-callrecording:"],
    ),
    program(
        "camera",
        "Camera",
        "photo video webcam كاميرا",
        '\u{E722}',
        (0x7d8590, 0x3b4148),
        &["microsoft.windowscamera", "microsoft.windows.camera:"],
    ),
    program(
        "player",
        "Media Player",
        "music video audio songs film موسيقى فيديو",
        '\u{E768}',
        (0xff8a3d, 0xd8412f),
        &["microsoft.zunemusic", "microsoft.zunevideo", "mswindowsmusic:", "mswindowsvideo:"],
    ),
    program(
        "photos",
        "Photos",
        "pictures images viewer صور",
        '\u{E91B}',
        (0x59a7ff, 0x7a4be0),
        &["ms-photos:"],
    ),
    program(
        "weather",
        "Weather",
        "forecast rain temperature طقس",
        '\u{E706}',
        (0x5cc0ff, 0x2470d8),
        &["microsoft.bingweather", "bingweather:", "msnweather:"],
    ),
    program(
        "news",
        "News",
        "headlines rss feeds أخبار",
        '\u{E736}',
        (0xef5da8, 0xa3266f),
        &["microsoft.bingnews", "bingnews:"],
    ),
    program(
        "store",
        "Store",
        "install update apps programs winget متجر",
        '\u{E719}',
        (0x3cc8a0, 0x0f7f72),
        &["microsoft.windowsstore", "ms-windows-store:"],
    ),
    program(
        "voice",
        "Voice Typing",
        "dictation speech microphone إملاء",
        '\u{F12E}',
        (0x9a7bff, 0x5a35c9),
        &[],
    ),
    program(
        "widgets",
        "Widgets",
        "weather news calendar tasks board أدوات",
        '\u{E9F9}',
        (0x5bd0e8, 0x4663e6),
        &["microsoftwindows.client.webexperience", "ms-widgets:", "ms-actioncenter:widgets"],
    ),
];

/// By `rs-apps:id` or by the id alone.
pub fn find(name: &str) -> Option<&'static Program> {
    let id = name.strip_prefix(SCHEME).unwrap_or(name);
    let id = id.split([' ', '?']).next()?;
    PROGRAMS.iter().find(|program| program.id == id)
}

/// Ours for an app of Windows: by `shell:AppsFolder\<id>`, by its id, or by an address.
pub fn instead_of(what: &str) -> Option<&'static Program> {
    let name = what.to_lowercase();
    let id = name.strip_prefix(r"shell:appsfolder\").unwrap_or(&name);
    // The Microsoft Store itself can do more than ours, such as sign in and pay.
    let works = |program: &Program| program.id == "store" && crate::host::is_there();
    PROGRAMS
        .iter()
        .find(|program| program.replaces.iter().any(|replaced| id.starts_with(replaced)))
        .filter(|program| !works(program))
}

impl Program {
    pub fn launch(&self) -> String {
        format!("{SCHEME}{}", self.id)
    }

    /// Premultiplied. Needs COM.
    pub fn icon(&self, size: usize) -> Image {
        picture(self.id, size).unwrap_or_else(|| tile(self.glyph, self.colors, size))
    }
}

/// Of our small programs, and also of `files`, `tasks`, `settings` and the `shell` itself. Made by
/// `examples/icons.rs`. Needs COM.
pub fn picture(id: &str, size: usize) -> Option<Image> {
    macro_rules! pictures {
        ($($name:literal),*) => {
            match id {
                $($name => include_bytes!(concat!("../icons/", $name, ".png")).as_slice(),)*
                _ => return None,
            }
        };
    }
    let bytes = pictures!(
        "calculator",
        "clock",
        "todo",
        "recorder",
        "camera",
        "player",
        "photos",
        "weather",
        "news",
        "store",
        "voice",
        "widgets",
        "files",
        "tasks",
        "settings",
        "shell"
    );
    let image = image::decode(bytes)
        .inspect_err(|error| tracing::warn!(%error, id, "could not read the icon"))
        .ok()?;
    let size = size.clamp(8, 512);
    // Larger ones are scaled where they are drawn.
    Some(if size < image.width { image.resize(size, size) } else { image })
}

/// The same for drawing, read once.
pub fn drawn(id: &'static str) -> Option<Icon> {
    thread_local! {
        static KNOWN: RefCell<Vec<(&'static str, Option<Icon>)>> = const { RefCell::new(Vec::new()) };
    }
    KNOWN.with_borrow_mut(|known| {
        if let Some((_, icon)) = known.iter().find(|(name, _)| *name == id) {
            return icon.clone();
        }
        let icon = picture(id, 64).map(Icon::from);
        known.push((id, icon.clone()));
        icon
    })
}

/// Puts the icon on a window, for the taskbar and Alt+Tab. Needs COM.
pub fn dress(hwnd: HWND, id: &str) {
    for (kind, size) in [(ICON_BIG, 48), (ICON_SMALL, 20)] {
        if let Some(Ok(icon)) = picture(id, size).map(|image| image::to_hicon(&image)) {
            // The icon stays in use until the process ends.
            let icon = LPARAM(icon.0 as isize);
            // SAFETY: our own live window.
            unsafe { SendMessageW(hwnd, WM_SETICON, Some(WPARAM(kind as usize)), Some(icon)) };
        }
    }
}

/// Only if the picture cannot be read: a sign on a colored tile.
fn tile(glyph: char, (top, bottom): (u32, u32), size: usize) -> Image {
    let size = size.clamp(8, 512);
    let mut pixels = vec![0u32; size * size];
    let edge = (size as f32 / 16.0).round() as i32;
    let side = size as i32;
    let area = RECT { left: edge, top: edge, right: side - edge, bottom: side - edge };
    let radius = size as f32 * 0.2;
    let mut canvas = Canvas::new(&mut pixels, size, size);
    canvas.fill(area, radius, Color::WHITE);
    let mix = |from: u32, to: u32, share: f32| {
        let part = |shift: u32| {
            let (from, to) = ((from >> shift & 255) as f32, (to >> shift & 255) as f32);
            from + (to - from) * share
        };
        [part(16), part(8), part(0)]
    };
    for (y, row) in pixels.chunks_exact_mut(size).enumerate() {
        for (x, pixel) in row.iter_mut().enumerate() {
            let share = (y as f32 * 0.8 + x as f32 * 0.2) / size as f32;
            let alpha = (*pixel >> 24) as f32 / 255.0;
            // A little light on the upper edge.
            let light = (1.0 - (y as f32 - edge as f32) / (size as f32 * 0.06)).clamp(0.0, 1.0);
            let color = mix(top, bottom, share).map(|c| c + (255.0 - c) * 0.35 * light);
            let [r, g, b] = color.map(|c| (c * alpha) as u8);
            *pixel = u32::from_be_bytes([(alpha * 255.0) as u8, r, g, b]);
        }
    }
    let text = glyph.to_string();
    let kind = Type::icons(size as f32 * 0.5);
    if let Ok(mask) =
        Text::get().and_then(|t| t.render(&text, kind, 1.0, size as f32 * 2.0, 1, false))
    {
        let mut canvas = Canvas::new(&mut pixels, size, size);
        let x = ((size as f32 - mask.text_width) / 2.0).round() as i32 + mask.left;
        let y = ((size as f32 - mask.text_height) / 2.0).round() as i32 + mask.top;
        canvas.mask(x, y, mask.width, mask.height, &mask.coverage, Color::WHITE);
    }
    Image::new(size, size, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_found_by_every_name() {
        for name in ["rs-apps:clock", "clock", "rs-apps:clock --new"] {
            assert_eq!(find(name).unwrap().id, "clock");
        }
        assert!(find("rs-apps:nothing").is_none() && find("").is_none());
        let app = r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App";
        assert_eq!(instead_of(app).unwrap().id, "calculator");
        let store = instead_of("ms-windows-store://pdp/?x").map(|program| program.id);
        assert_eq!(store, (!crate::host::is_there()).then_some("store"));
        assert!(instead_of("notepad.exe").is_none());
        assert!(instead_of(r"shell:AppsFolder\Microsoft.Paint_8wekyb3d8bbwe!App").is_none());
    }

    #[test]
    fn every_program_has_a_picture() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        for id in
            PROGRAMS.iter().map(|program| program.id).chain(["files", "tasks", "settings", "shell"])
        {
            let image = picture(id, 48).unwrap();
            assert_eq!((image.width, image.pixels[0] >> 24), (48, 0), "{id}");
            let solid = image.pixels.iter().filter(|pixel| **pixel >> 24 == 255).count();
            assert!(solid > 300, "{id} is mostly empty");
        }
        assert!(picture("nothing", 48).is_none());
    }

    #[test]
    fn signs_stand_in_for_pictures() {
        let image = tile('\u{E8EF}', (0x4a90ff, 0x1b4fd8), 48);
        assert_eq!(image.pixels[0], 0);
        assert_eq!(image.pixels[24 * 48 + 24] >> 24, 255);
        assert!(image.pixels.iter().filter(|pixel| **pixel == 0xffff_ffff).count() > 5);
    }
}
