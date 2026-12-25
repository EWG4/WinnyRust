//! Windows without a title bar of their own: the content reaches the top edge, but moving,
//! sizing and snapping work as usual.

use std::hash::Hash;

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT},
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        WindowsAndMessaging::{
            HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
            HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT, IsIconic, IsZoomed, SM_CXPADDEDBORDER,
            SM_CYSIZEFRAME, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, ShowWindow, WINDOW_STYLE,
            WS_CAPTION, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_THICKFRAME,
        },
    },
};

use crate::{
    geometry::{Rect, rect},
    motion::Feel,
    painter::Painter,
    theme,
    view::{content_rect, high_word, low_word},
};

/// A normal frame, but without WS_SYSMENU: DWM would draw its own buttons under ours.
pub const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0);
const BUTTON: f32 = 44.0;
/// All three window buttons.
pub const BUTTONS: f32 = 3.0 * BUTTON + 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    Minimize,
    Maximize,
    Close,
}

pub fn scale(hwnd: HWND) -> f32 {
    // SAFETY: the handle is passed by value; a stale one gives 0.
    (unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0).max(0.5)
}

pub fn is_maximized(hwnd: HWND) -> bool {
    // SAFETY: the handle is passed by value.
    unsafe { IsZoomed(hwnd) }.as_bool()
}

pub fn is_minimized(hwnd: HWND) -> bool {
    // SAFETY: the handle is passed by value.
    unsafe { IsIconic(hwnd) }.as_bool()
}

/// `WM_NCCALCSIZE`: the content fills the whole window. We draw the frame ourselves.
pub fn calculate() -> Option<LRESULT> {
    Some(LRESULT(0))
}

/// How far a maximized window reaches beyond each side of the screen.
pub fn overhang(hwnd: HWND) -> i32 {
    // SAFETY: only reads numbers.
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// `WM_NCHITTEST`: the edges resize, and the top `height` points move the window, except where
/// `controls` are.
pub fn hit_test(hwnd: HWND, l: LPARAM, height: f32, controls: &[Rect]) -> LRESULT {
    let content = content_rect(hwnd);
    let scale = scale(hwnd);
    let at = (
        (low_word(l.0) - content.left) as f32 / scale,
        (high_word(l.0) - content.top) as f32 / scale,
    );
    let size = (
        (content.right - content.left) as f32 / scale,
        (content.bottom - content.top) as f32 / scale,
    );
    let hit = if is_maximized(hwnd) { None } else { edge_at(at, size) };
    let on_control = || controls.iter().any(|zone| zone.contains(at));
    LRESULT(match hit {
        Some(code) => code,
        None if at.1 < height && !on_control() => HTCAPTION as isize,
        None => HTCLIENT as isize,
    })
}

/// The part of the frame at a point, for a window of this size.
fn edge_at((x, y): (f32, f32), (width, height): (f32, f32)) -> Option<isize> {
    const INSIDE: f32 = 4.0;
    const OUTSIDE: f32 = 8.0;
    const CORNER: f32 = 18.0;
    if x < -OUTSIDE || y < -OUTSIDE || x > width + OUTSIDE || y > height + OUTSIDE {
        // Only shadow.
        return Some(HTTRANSPARENT as isize);
    }
    let on_edge = x < INSIDE || y < INSIDE || x >= width - INSIDE || y >= height - INSIDE;
    if !on_edge {
        return None;
    }
    let (left, right) = (x < CORNER, x >= width - CORNER);
    let (top, bottom) = (y < CORNER, y >= height - CORNER);
    let code = match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, ..) => HTLEFT,
        (_, true, ..) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        _ => HTBOTTOM,
    };
    Some(code as isize)
}

/// Draws minimize, maximize and close at the top right, and tells where they are.
pub fn draw_controls<Id: Clone + PartialEq + Hash>(
    p: &mut Painter<'_, Id>,
    maximized: bool,
    id: impl Fn(Control) -> Id,
) -> [Rect; 3] {
    let width = p.area().w;
    let glyphs = [
        (Control::Minimize, '\u{E921}'),
        (Control::Maximize, if maximized { '\u{E923}' } else { '\u{E922}' }),
        (Control::Close, '\u{E8BB}'),
    ];
    let mut places = [Rect::default(); 3];
    for (index, (control, glyph)) in glyphs.into_iter().enumerate() {
        let left = width - 6.0 - (3 - index) as f32 * BUTTON;
        let place = rect(left, 5.0, BUTTON - 4.0, 30.0);
        let touch = p.zone(place, id(control));
        let light = f32::from(touch.hovered) - 0.4 * f32::from(touch.pressed);
        let light = p.spring(("control", index), light, Feel::SNAPPY);
        let piece =
            if control == Control::Close { theme::danger().alpha(0.9) } else { theme::piece() };
        p.tinted_glass(place, 15.0, piece, light);
        let share = if control == Control::Close { light } else { 0.0 };
        p.glyph(place, glyph, 10.0, theme::text_on(theme::danger(), share));
        places[index] = place;
    }
    places
}

/// Minimizes or maximizes. Closing is up to the window.
pub fn press(hwnd: HWND, control: Control) {
    let command = match control {
        Control::Minimize => SW_MINIMIZE,
        Control::Maximize if is_maximized(hwnd) => SW_RESTORE,
        Control::Maximize => SW_MAXIMIZE,
        Control::Close => return,
    };
    // SAFETY: our own live window.
    let _ = unsafe { ShowWindow(hwnd, command) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_and_corners_resize() {
        let at = |x, y| edge_at((x, y), (800.0, 600.0)).map(|code| code as u32);
        assert_eq!(at(400.0, 300.0), None);
        assert_eq!(at(400.0, 5.0), None, "the title moves the window");
        assert_eq!(at(400.0, 1.0), Some(HTTOP));
        assert_eq!(at(-6.0, 300.0), Some(HTLEFT));
        assert_eq!(at(799.0, 590.0), Some(HTBOTTOMRIGHT));
        assert_eq!(at(10.0, -3.0), Some(HTTOPLEFT));
        assert_eq!(at(400.0, 615.0).map(|code| code as i32), Some(HTTRANSPARENT));
    }
}
