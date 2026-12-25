//! Rectangles and colors. Everything the views use is in points: pixels at 100% scaling.

use windows::Win32::Foundation::{COLORREF, RECT};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        rect(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }

    pub fn offset(&self, dx: f32, dy: f32) -> Self {
        Self { x: self.x + dx, y: self.y + dy, ..*self }
    }

    /// Without `amount` at the left.
    pub fn skip_left(&self, amount: f32) -> Self {
        Self { x: self.x + amount, w: (self.w - amount).max(0.0), ..*self }
    }

    pub fn skip_right(&self, amount: f32) -> Self {
        Self { w: (self.w - amount).max(0.0), ..*self }
    }

    /// `w` x `h` in the middle.
    pub fn middle(&self, w: f32, h: f32) -> Self {
        let (x, y) = self.center();
        rect(x - w / 2.0, y - h / 2.0, w, h)
    }

    pub fn intersect(&self, other: &Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        rect(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    /// Edges on whole pixels.
    pub fn to_pixels(&self, scale: f32) -> RECT {
        RECT {
            left: (self.x * scale).round() as i32,
            top: (self.y * scale).round() as i32,
            right: (self.right() * scale).round() as i32,
            bottom: (self.bottom() * scale).round() as i32,
        }
    }
}

/// `0xAARRGGBB`, not premultiplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color(pub u32);

impl Color {
    pub const WHITE: Self = Self(0xffff_ffff);
    pub const TRANSPARENT: Self = Self(0);

    pub const fn rgb(rgb: u32) -> Self {
        Self(0xff00_0000 | rgb)
    }

    /// The same color with this opacity.
    pub fn alpha(self, opacity: f32) -> Self {
        Self((self.0 & 0x00ff_ffff) | ((opacity.clamp(0.0, 1.0) * 255.0).round() as u32) << 24)
    }

    pub fn premultiplied(self) -> u32 {
        let [a, r, g, b] = self.0.to_be_bytes();
        let channel = |value: u8| mul(value.into(), a.into()) as u8;
        u32::from_be_bytes([a, channel(r), channel(g), channel(b)])
    }

    /// Halfway to white by `amount`.
    pub fn lighten(self, amount: f32) -> Self {
        let [a, r, g, b] = self.0.to_be_bytes();
        let channel = |value: u8| (f32::from(value) + (255.0 - f32::from(value)) * amount) as u8;
        Self(u32::from_be_bytes([a, channel(r), channel(g), channel(b)]))
    }

    /// Halfway to black by `amount`.
    pub fn darken(self, amount: f32) -> Self {
        let [a, r, g, b] = self.0.to_be_bytes();
        let channel = |value: u8| (f32::from(value) * (1.0 - amount)) as u8;
        Self(u32::from_be_bytes([a, channel(r), channel(g), channel(b)]))
    }

    pub fn opacity(self) -> f32 {
        (self.0 >> 24) as f32 / 255.0
    }

    /// Perceived brightness, 0 to 1.
    pub fn brightness(self) -> f32 {
        let [_, r, g, b] = self.0.to_be_bytes();
        (0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)) / 255.0
    }
}

impl From<Color> for COLORREF {
    fn from(color: Color) -> Self {
        let [_, r, g, b] = color.0.to_be_bytes();
        Self(u32::from_be_bytes([0, b, g, r]))
    }
}

/// `a * b / 255`, correctly rounded.
pub fn mul(a: u32, b: u32) -> u32 {
    let product = a * b + 128;
    (product + (product >> 8)) >> 8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mul_is_correctly_rounded() {
        for a in 0..=255u32 {
            for b in 0..=255u32 {
                assert_eq!(mul(a, b), (f64::from(a * b) / 255.0).round() as u32);
            }
        }
    }

    #[test]
    fn colors() {
        assert_eq!(Color::rgb(0xff8000).alpha(0.5).premultiplied(), 0x8080_4000);
        assert_eq!(COLORREF::from(Color::rgb(0x11_22_33)).0, 0x0033_2211);
    }
}
