//! Pictures of the screen: the whole, a window, or a part (Win+Shift+S).

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

use rs_ui::{
    canvas::Canvas,
    clipboard,
    geometry::Color,
    image::{Icon, Image},
    surface::Surface,
    text::Text,
    theme,
    window::{Window, WindowHandler, WindowOptions},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{BitBlt, CAPTUREBLT, GetDC, ReleaseDC, SRCCOPY},
    System::SystemInformation::GetLocalTime,
    UI::{
        Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_ESCAPE, VK_RETURN},
        Shell::{FOLDERID_Screenshots, KF_FLAG_CREATE, SHGetKnownFolderPath},
        WindowsAndMessaging::{
            GetSystemMetrics, IDC_CROSS, LoadCursorW, PostMessageW, SM_CXVIRTUALSCREEN,
            SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, SetCursor,
            SetForegroundWindow, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONDOWN,
            WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR, WS_EX_LAYERED,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        },
    },
};

/// All screens together.
fn everything() -> RECT {
    // SAFETY: no pointers are passed.
    let metric = |index| unsafe { GetSystemMetrics(index) };
    let (left, top) = (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN));
    RECT {
        left,
        top,
        right: left + metric(SM_CXVIRTUALSCREEN),
        bottom: top + metric(SM_CYVIRTUALSCREEN),
    }
}

/// What this part of the screen shows now.
fn capture(area: RECT) -> windows::core::Result<Image> {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    let mut surface = Surface::new(width.max(1) as usize, height.max(1) as usize)?;
    // SAFETY: the screen DC is released after its only use, and the target has this size.
    unsafe {
        let screen = GetDC(None);
        let kind = SRCCOPY | CAPTUREBLT;
        let copied =
            BitBlt(surface.dc(), 0, 0, width, height, Some(screen), area.left, area.top, kind);
        ReleaseDC(None, screen);
        copied?;
    }
    let pixels = surface.pixels().iter().map(|pixel| pixel | 0xff00_0000).collect();
    Ok(Image::new(width.max(1) as usize, height.max(1) as usize, pixels))
}

pub fn whole_screen() -> windows::core::Result<Image> {
    capture(everything())
}

/// Saves it and puts it on the clipboard. Takes a moment, so not on the thread of the bar.
/// Needs COM. Returns the file and a small copy.
pub fn keep(image: &Image) -> anyhow::Result<(PathBuf, Icon)> {
    let png = image.to_png()?;
    clipboard::set_picture(image, &png)?;
    let file = folder()?.join(format!("Screenshot {}.png", stamp()));
    std::fs::write(&file, &png)?;
    let (width, height) = image.fitted(96);
    Ok((file, image.resize(width.min(image.width), height.min(image.height)).into()))
}

fn folder() -> windows::core::Result<PathBuf> {
    // SAFETY: the string is copied, then freed as documented.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Screenshots, KF_FLAG_CREATE, None)?;
        let text = String::from_utf16_lossy(path.as_wide());
        windows::Win32::System::Com::CoTaskMemFree(Some(path.0.cast()));
        Ok(text.into())
    }
}

fn stamp() -> String {
    // SAFETY: no arguments; always succeeds.
    let now = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}{:02}{:02}{:03}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds
    )
}

struct Overlay {
    app: HWND,
    message: u32,
    area: RECT,
    shot: Image,
    dim: Vec<u32>,
    surface: RefCell<Surface>,
    /// Places of the windows, the front one first.
    windows: Vec<RECT>,
    start: Cell<Option<POINT>>,
    pointer: Cell<POINT>,
    outcome: RefCell<Option<Option<Image>>>,
}

/// Covers all screens until something is chosen.
pub struct Snip {
    window: Window,
    overlay: Rc<Overlay>,
}

impl Snip {
    /// `message` is posted to `app` at the end.
    pub fn start(app: HWND, message: u32, windows: Vec<RECT>) -> windows::core::Result<Self> {
        let area = everything();
        let shot = capture(area)?;
        let dim = shot.pixels.iter().map(|&pixel| darker(pixel)).collect();
        let surface = RefCell::new(Surface::new(shot.width, shot.height)?);
        let overlay = Rc::new(Overlay {
            app,
            message,
            area,
            shot,
            dim,
            surface,
            windows: windows.into_iter().map(|window| shift(window, area)).collect(),
            start: Cell::new(None),
            pointer: Cell::new(POINT { x: -1, y: -1 }),
            outcome: RefCell::default(),
        });
        let window = Window::create(
            &WindowOptions {
                class: "rs-bar-snip",
                title: "",
                style: WS_POPUP,
                ex_style: WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                rect: area,
            },
            overlay.clone(),
        )?;
        overlay.paint(window.hwnd());
        // SAFETY: our own live window.
        unsafe {
            let _ = ShowWindow(window.hwnd(), SW_SHOW);
            let _ = SetForegroundWindow(window.hwnd());
        }
        Ok(Self { window, overlay })
    }

    /// The part that was chosen, or `None` if the user changed their mind.
    pub fn finish(self) -> Option<Image> {
        drop(self.window);
        self.overlay.outcome.take().flatten()
    }
}

fn shift(window: RECT, area: RECT) -> RECT {
    RECT {
        left: window.left.max(area.left) - area.left,
        top: window.top.max(area.top) - area.top,
        right: window.right.min(area.right) - area.left,
        bottom: window.bottom.min(area.bottom) - area.top,
    }
}

fn darker(pixel: u32) -> u32 {
    let [_, r, g, b] = pixel.to_be_bytes();
    let part = |channel: u8| (u16::from(channel) * 115 / 256) as u8;
    u32::from_be_bytes([255, part(r), part(g), part(b)])
}

/// Both corners belong to it.
fn between(a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x) + 1,
        bottom: a.y.max(b.y) + 1,
    }
}

fn cut(image: &Image, part: RECT) -> Option<Image> {
    let left = part.left.clamp(0, image.width as i32) as usize;
    let right = part.right.clamp(0, image.width as i32) as usize;
    let top = part.top.clamp(0, image.height as i32) as usize;
    let bottom = part.bottom.clamp(0, image.height as i32) as usize;
    if left >= right || top >= bottom {
        return None;
    }
    let rows = image.pixels.chunks_exact(image.width).skip(top).take(bottom - top);
    let pixels = rows.flat_map(|row| &row[left..right]).copied().collect();
    Some(Image::new(right - left, bottom - top, pixels))
}

impl Overlay {
    /// What would be taken right now: what was drawn, or the window under the pointer.
    fn chosen(&self) -> Option<RECT> {
        let at = self.pointer.get();
        if let Some(start) = self.start.get() {
            let part = between(start, at);
            if part.right - part.left > 6 || part.bottom - part.top > 6 {
                return Some(part);
            }
        }
        let inside = |window: &&RECT| {
            (window.left..window.right).contains(&at.x)
                && (window.top..window.bottom).contains(&at.y)
        };
        self.windows.iter().find(inside).copied()
    }

    fn paint(&self, hwnd: HWND) {
        let mut surface = self.surface.borrow_mut();
        let width = self.shot.width;
        let pixels = surface.pixels();
        pixels.copy_from_slice(&self.dim);
        let chosen = self.chosen();
        if let Some(part) = chosen {
            let columns = part.left.max(0) as usize..(part.right.max(0) as usize).min(width);
            for y in part.top.max(0) as usize..(part.bottom.max(0) as usize).min(self.shot.height) {
                let row = y * width + columns.start..y * width + columns.end;
                pixels[row.clone()].copy_from_slice(&self.shot.pixels[row]);
            }
        }
        let mut canvas = Canvas::new(pixels, width, self.shot.height);
        if let Some(part) = chosen {
            canvas.stroke(part, 0.0, 2.0, theme::accent());
            let size = format!("{} x {}", part.right - part.left, part.bottom - part.top);
            let at = POINT { x: part.left + 6, y: (part.top - 30).max(4) };
            write(&mut canvas, &size, at);
        } else if self.start.get().is_none() {
            let middle = POINT { x: width as i32 / 2 - 230, y: 24 };
            let hint = "Drag over a part, click a window, or press Enter for everything";
            write(&mut canvas, hint, middle);
        }
        let at = POINT { x: self.area.left, y: self.area.top };
        if let Err(error) = surface.show(hwnd, at, 255) {
            tracing::warn!(%error, "could not draw the screenshot overlay");
        }
    }

    fn end(&self, outcome: Option<Image>) {
        if self.outcome.borrow().is_some() {
            return;
        }
        self.outcome.replace(Some(outcome));
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(self.app), self.message, WPARAM(0), LPARAM(0)) };
    }
}

/// A line of text on a dark plate.
fn write(canvas: &mut Canvas<'_>, text: &str, at: POINT) {
    let Ok(mask) = Text::get().and_then(|t| t.render(text, theme::BODY, 1.0, 900.0, 1, false))
    else {
        return;
    };
    let (width, height) = (mask.text_width as i32, mask.text_height as i32);
    let plate = RECT { left: at.x, top: at.y, right: at.x + width + 20, bottom: at.y + height + 6 };
    canvas.fill(plate, 12.0, Color(0xd01c_1c20));
    let place = (at.x + 10 + mask.left, at.y + 3 + mask.top);
    canvas.mask(place.0, place.1, mask.width, mask.height, &mask.coverage, theme::text());
}

impl WindowHandler for Overlay {
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let point =
            || POINT { x: i32::from(l.0 as u16 as i16), y: i32::from((l.0 >> 16) as u16 as i16) };
        match msg {
            WM_SETCURSOR => {
                // SAFETY: a system cursor that needs no cleanup.
                unsafe { SetCursor(LoadCursorW(None, IDC_CROSS).ok()) };
                return Some(LRESULT(1));
            }
            WM_LBUTTONDOWN => {
                self.start.set(Some(point()));
                self.pointer.set(point());
                // SAFETY: our own live window.
                unsafe { SetCapture(hwnd) };
            }
            WM_MOUSEMOVE => {
                if self.pointer.replace(point()) != point() {
                    self.paint(hwnd);
                }
            }
            WM_LBUTTONUP if self.start.get().is_some() => {
                self.pointer.set(point());
                // SAFETY: no pointers are passed.
                let _ = unsafe { ReleaseCapture() };
                self.end(self.chosen().and_then(|part| cut(&self.shot, part)));
            }
            WM_RBUTTONUP => self.end(None),
            WM_KEYDOWN => match VIRTUAL_KEY(w.0 as u16) {
                VK_ESCAPE => self.end(None),
                VK_RETURN => self.end(Some(self.shot.clone())),
                _ => return None,
            },
            WM_ACTIVATE if (w.0 & 0xffff) as u32 == WA_INACTIVE => self.end(None),
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_cut_out_exactly() {
        let image = Image::new(4, 3, (0..12).collect());
        let part = cut(&image, RECT { left: 1, top: 1, right: 3, bottom: 9 }).unwrap();
        assert_eq!((part.width, part.height, part.pixels), (2, 2, vec![5, 6, 9, 10]));
        assert!(cut(&image, RECT { left: 3, top: 0, right: 3, bottom: 3 }).is_none());
        let drawn = between(POINT { x: 5, y: 2 }, POINT { x: 1, y: 8 });
        assert_eq!(drawn, RECT { left: 1, top: 2, right: 6, bottom: 9 });
    }

    #[test]
    fn darker_keeps_the_picture_solid() {
        assert_eq!(darker(0xff00_ff80) >> 24, 255);
        assert!(darker(0xffff_ffff) & 0xff < 0x80);
    }
}
