//! A DIB section in a memory DC: pixels the CPU writes and GDI blits.

use std::ffi::c_void;

use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, RECT, SIZE},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BitBlt,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush,
        HBITMAP, HDC, HGDIOBJ, SRCCOPY, SelectObject,
    },
    UI::WindowsAndMessaging::{
        ULW_ALPHA, UPDATELAYEREDWINDOWINFO, UpdateLayeredWindow, UpdateLayeredWindowIndirect,
    },
};

struct MemoryDc(HDC);

impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: created by CreateCompatibleDC and owned by this value alone.
        let _ = unsafe { DeleteDC(self.0) };
    }
}

struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: created by CreateDIBSection. `Surface` deselects it before it is dropped.
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

pub struct Surface {
    dc: MemoryDc,
    _bitmap: Bitmap,
    previous: HGDIOBJ,
    bits: *mut u32,
    width: usize,
    height: usize,
}

impl Surface {
    pub fn new(width: usize, height: usize) -> windows::core::Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative height means the first row in memory is the top row.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: `info` and `bits` are valid for the calls. On success GDI hands us the DC, the
        // bitmap and `width * height` u32 pixels that live as long as the bitmap.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(windows::core::Error::from_thread());
            }
            let dc = MemoryDc(dc);
            let bitmap =
                Bitmap(CreateDIBSection(Some(dc.0), &info, DIB_RGB_COLORS, &mut bits, None, 0)?);
            let previous = SelectObject(dc.0, bitmap.0.into());
            Ok(Self { dc, _bitmap: bitmap, previous, bits: bits.cast(), width, height })
        }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn dc(&self) -> HDC {
        self.dc.0
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: GdiFlush finishes any batched blit that still reads the bitmap. The pixels are
        // initialized (zeroed) by GDI and borrowed through `&mut self`, so access is exclusive.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.width * self.height)
        }
    }

    /// Puts the pixels with their alpha on the screen, as the whole content of a layered window.
    pub fn show(&self, hwnd: HWND, at: POINT, alpha: u8) -> windows::core::Result<()> {
        let size = SIZE { cx: self.width as i32, cy: self.height as i32 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let start = POINT::default();
        // SAFETY: the DC is alive and every pointer outlives the call.
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&at),
                Some(&size),
                Some(self.dc.0),
                Some(&start),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    /// Replaces only `part` of what [`Self::show`] has put there. Nothing else is looked at, so the
    /// other pixels may be anything.
    pub fn show_part(&self, hwnd: HWND, at: POINT, part: RECT) -> windows::core::Result<()> {
        let size = SIZE { cx: self.width as i32, cy: self.height as i32 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let start = POINT::default();
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: HDC::default(),
            pptDst: &at,
            psize: &size,
            hdcSrc: self.dc.0,
            pptSrc: &start,
            crKey: COLORREF(0),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: &part,
        };
        // SAFETY: the DC is alive, and everything `info` points to outlives the call.
        unsafe { UpdateLayeredWindowIndirect(hwnd, &info) }.ok()
    }

    pub fn present(&self, target: HDC) -> windows::core::Result<()> {
        let (width, height) = (self.width as i32, self.height as i32);
        // SAFETY: both DCs are valid for the duration of the call.
        unsafe { BitBlt(target, 0, 0, width, height, Some(self.dc.0), 0, 0, SRCCOPY) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: a bitmap cannot be deleted while selected, so the original goes back first.
        unsafe { SelectObject(self.dc.0, self.previous) };
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use windows::Win32::{
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{GetDC, ReleaseDC},
        },
        UI::WindowsAndMessaging::{
            SW_SHOWNOACTIVATE, ShowWindow, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_POPUP,
        },
    };

    use super::*;
    use crate::window::{Window, WindowHandler, WindowOptions};

    struct Nothing;

    impl WindowHandler for Nothing {
        fn message(
            &self,
            _: HWND,
            _: u32,
            _: windows::Win32::Foundation::WPARAM,
            _: windows::Win32::Foundation::LPARAM,
        ) -> Option<windows::Win32::Foundation::LRESULT> {
            None
        }
    }

    /// `cargo test -p rs-ui -- --ignored only_the_part`
    #[test]
    #[ignore = "shows a small square in the corner of the screen for a moment"]
    fn only_the_part_is_replaced() {
        const SIDE: usize = 64;
        let side = SIDE as i32;
        let options = WindowOptions {
            class: "rs-ui-test-part",
            title: "",
            style: WS_POPUP,
            ex_style: WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            rect: RECT { left: 0, top: 0, right: side, bottom: side },
        };
        let window = Window::create(&options, Rc::new(Nothing)).unwrap();
        let filled = |pixel| {
            let mut surface = Surface::new(SIDE, SIDE).unwrap();
            surface.pixels().fill(pixel);
            surface
        };
        let (red, green) = (0xffff_0000, 0xff00_ff00);
        filled(red).show(window.hwnd(), POINT::default(), 255).unwrap();
        // SAFETY: our own live window.
        let _ = unsafe { ShowWindow(window.hwnd(), SW_SHOWNOACTIVATE) };
        let part = RECT { left: 8, top: 16, right: 24, bottom: 40 };
        filled(green).show_part(window.hwnd(), POINT::default(), part).unwrap();
        let mut seen = Surface::new(SIDE, SIDE).unwrap();
        // SAFETY: the DC of the screen is given back, and the other one lives as long as `seen`.
        unsafe {
            (0..4).for_each(|_| DwmFlush().unwrap());
            let screen = GetDC(None);
            BitBlt(seen.dc(), 0, 0, side, side, Some(screen), 0, 0, SRCCOPY).unwrap();
            ReleaseDC(None, screen);
        }
        let pixels = seen.pixels();
        for (index, pixel) in pixels.iter().enumerate() {
            let (x, y) = ((index % SIDE) as i32, (index / SIDE) as i32);
            let inside = (8..24).contains(&x) && (16..40).contains(&y);
            let wanted = if inside { green } else { red };
            assert_eq!(pixel | 0xff00_0000, wanted, "{x},{y}");
        }
    }
}
