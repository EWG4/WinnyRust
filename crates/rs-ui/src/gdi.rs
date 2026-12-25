//! What the desktop needs: a brush and a picture as large as a monitor.

use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, HBRUSH, HDC};

use crate::{geometry::Color, surface::Surface};

pub struct Brush(HBRUSH);

impl Brush {
    pub fn new(color: Color) -> Self {
        // SAFETY: no pointers are passed.
        Self(unsafe { CreateSolidBrush(color.into()) })
    }

    pub fn raw(&self) -> HBRUSH {
        self.0
    }
}

impl Drop for Brush {
    fn drop(&mut self) {
        // SAFETY: ours, and never selected into a DC.
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

/// An off-screen picture that is shown in one step.
pub struct Canvas(Surface);

impl Canvas {
    pub fn new(width: i32, height: i32) -> windows::core::Result<Self> {
        Ok(Self(Surface::new(width.max(1) as usize, height.max(1) as usize)?))
    }

    pub fn present(&self, target: HDC) -> windows::core::Result<()> {
        self.0.present(target)
    }

    /// The pixels as `0x00RRGGBB`.
    pub fn pixels(&mut self) -> &mut [u32] {
        self.0.pixels()
    }
}
