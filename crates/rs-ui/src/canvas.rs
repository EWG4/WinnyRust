//! Shapes and pictures on 32-bit pixels with premultiplied alpha.
//!
//! The alpha channel is kept correct throughout: behind every translucent pixel DWM shows the
//! blurred desktop.

use windows::Win32::Foundation::RECT;

#[cfg(feature = "kit")]
use crate::packed::Packed;
use crate::{geometry::Color, image::Image, liquid};

pub struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: i32,
    height: i32,
    clip: RECT,
    /// Where the point 0, 0 of everything drawn is.
    origin: (i32, i32),
    opacity: u32,
}

/// Source over destination, both premultiplied `0xAARRGGBB`.
fn over(target: &mut u32, source: u32) {
    let alpha = source >> 24;
    if alpha == 255 {
        *target = source;
    } else if source != 0 {
        *target = source + scale(*target, 255 - alpha);
    }
}

/// The same source over a whole row. Without a branch per pixel the compiler uses vectors.
fn over_all(row: &mut [u32], source: u32) {
    let rest = 255 - (source >> 24);
    match rest {
        0 => row.fill(source),
        255 => {}
        _ => row.iter_mut().for_each(|pixel| *pixel = source + scale(*pixel, rest)),
    }
}

/// Every channel times `factor / 255`, two channels at a time.
fn scale(pixel: u32, factor: u32) -> u32 {
    let half = |pair: u32| {
        let product = pair * factor + 0x0080_0080;
        ((product + ((product >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
    };
    half(pixel & 0x00ff_00ff) | half((pixel >> 8) & 0x00ff_00ff) << 8
}

/// Distance from a point to the edge of a rounded rectangle; negative inside.
fn distance(x: f32, y: f32, center: (f32, f32), half: (f32, f32), radius: f32) -> f32 {
    let (qx, qy) = ((x - center.0).abs() - half.0 + radius, (y - center.1).abs() - half.1 + radius);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

impl<'a> Canvas<'a> {
    /// # Panics
    /// If `pixels` is not exactly `width * height` long.
    pub fn new(pixels: &'a mut [u32], width: usize, height: usize) -> Self {
        assert_eq!(pixels.len(), width * height);
        let clip = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
        let (width, height) = (width as i32, height as i32);
        Self { pixels, width, height, clip, origin: (0, 0), opacity: 255 }
    }

    /// Leaves room at the top left, for a shadow.
    pub fn set_origin(&mut self, x: i32, y: i32) {
        self.origin = (x, y);
    }

    fn placed(&self, area: RECT) -> RECT {
        let (x, y) = self.origin;
        RECT {
            left: area.left + x,
            top: area.top + y,
            right: area.right + x,
            bottom: area.bottom + y,
        }
    }

    pub fn opacity(&self) -> f32 {
        self.opacity as f32 / 255.0
    }

    /// For everything drawn from now on.
    pub fn set_opacity(&mut self, opacity: f32) {
        self.opacity = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    }

    fn ink(&self, color: Color) -> u32 {
        let ink = color.premultiplied();
        if self.opacity == 255 { ink } else { scale(ink, self.opacity) }
    }

    pub fn clip(&self) -> RECT {
        let (x, y) = self.origin;
        let RECT { left, top, right, bottom } = self.clip;
        RECT { left: left - x, top: top - y, right: right - x, bottom: bottom - y }
    }

    pub fn set_clip(&mut self, clip: RECT) {
        let clip = self.placed(clip);
        self.clip = RECT {
            left: clip.left.clamp(0, self.width),
            top: clip.top.clamp(0, self.height),
            right: clip.right.clamp(0, self.width),
            bottom: clip.bottom.clamp(0, self.height),
        };
    }

    /// The same, wherever the origin is.
    pub(crate) fn set_clip_in_pixels(&mut self, clip: RECT) {
        self.clip = RECT {
            left: clip.left.clamp(0, self.width),
            top: clip.top.clamp(0, self.height),
            right: clip.right.clamp(0, self.width),
            bottom: clip.bottom.clamp(0, self.height),
        };
    }

    fn is_clipped(&self) -> bool {
        self.clip != RECT { left: 0, top: 0, right: self.width, bottom: self.height }
    }

    /// Starts a frame with a finished picture.
    #[cfg(feature = "kit")]
    pub(crate) fn paste(&mut self, packed: &Packed) {
        if !self.is_clipped() {
            return packed.copy_to(self.pixels);
        }
        let RECT { left, top, right, bottom } = self.clip;
        for y in top..bottom {
            let start = (y * self.width + left) as usize;
            packed.copy_part(start, self.row(y, left, right));
        }
    }

    /// Starts a frame with the same pixel everywhere.
    pub fn wipe(&mut self, pixel: u32) {
        if !self.is_clipped() {
            return self.pixels.fill(pixel);
        }
        let RECT { left, top, right, bottom } = self.clip;
        for y in top..bottom {
            self.row(y, left, right).fill(pixel);
        }
    }

    #[cfg(test)]
    fn clear(&mut self, color: Color) {
        self.pixels.fill(color.premultiplied());
    }

    fn row(&mut self, y: i32, left: i32, right: i32) -> &mut [u32] {
        let start = (y * self.width) as usize;
        &mut self.pixels[start + left as usize..start + right.max(left) as usize]
    }

    /// Runs `coverage` for the pixels near the edge and fills the inside at once.
    fn shape(
        &mut self,
        area: RECT,
        inner: impl Fn(i32) -> Option<(i32, i32)>,
        fill_inner: bool,
        source: u32,
        coverage: impl Fn(f32, f32) -> f32,
    ) {
        let clip = self.clip;
        let (left, right) = (area.left.max(clip.left), area.right.min(clip.right));
        if left >= right || source == 0 {
            return;
        }
        for y in area.top.max(clip.top)..area.bottom.min(clip.bottom) {
            let (from, to) = inner(y).map_or((right, right), |(from, to)| {
                let from = from.clamp(left, right);
                (from, to.clamp(from, right))
            });
            let edge = |pixels: &mut [u32], start: i32| {
                for (index, pixel) in pixels.iter_mut().enumerate() {
                    let cover = coverage((start + index as i32) as f32 + 0.5, y as f32 + 0.5);
                    if cover > 0.0 {
                        over(pixel, scale(source, (cover.min(1.0) * 255.0 + 0.5) as u32));
                    }
                }
            };
            edge(self.row(y, left, from), left);
            if fill_inner {
                over_all(self.row(y, from, to), source);
            }
            edge(self.row(y, to, right), to);
        }
    }

    /// `radius` in pixels.
    pub fn fill(&mut self, area: RECT, radius: f32, color: Color) {
        let (area, ink) = (self.placed(area), self.ink(color));
        let (center, half, radius) = frame(area, radius);
        let reach = radius.ceil() as i32;
        self.shape(
            area,
            |y| {
                let corner = y < area.top + reach || y >= area.bottom - reach;
                let inset = if corner { reach } else { 0 };
                Some((area.left + inset, area.right - inset))
            },
            true,
            ink,
            |x, y| 0.5 - distance(x, y, center, half, radius),
        );
    }

    /// An outline of `width` pixels along the inside of the edge.
    pub fn stroke(&mut self, area: RECT, radius: f32, width: f32, color: Color) {
        let (area, ink) = (self.placed(area), self.ink(color));
        let (center, half, radius) = frame(area, radius);
        let reach = (radius.max(width) + 1.0).ceil() as i32;
        self.shape(
            area,
            |y| {
                let corner = y < area.top + reach || y >= area.bottom - reach;
                (!corner).then_some((area.left + reach, area.right - reach))
            },
            false,
            ink,
            |x, y| {
                let depth = -distance(x, y, center, half, radius);
                (depth + 0.5).min(width - depth + 0.5).min(1.0)
            },
        );
    }

    pub fn image(&mut self, x: i32, y: i32, image: &Image, opacity: f32) {
        let opacity = (opacity.clamp(0.0, 1.0) * self.opacity as f32).round() as u32;
        self.blit(x, y, image.width, image.height, |canvas, index| {
            let source = image.pixels[index];
            over(canvas, if opacity == 255 { source } else { scale(source, opacity) });
        });
    }

    /// Draws `color` through a mask of coverage values.
    pub fn mask(&mut self, x: i32, y: i32, width: usize, height: usize, mask: &[u8], color: Color) {
        let source = self.ink(color);
        self.blit(x, y, width, height, |canvas, index| match mask[index] {
            0 => {}
            255 => over(canvas, source),
            cover => over(canvas, scale(source, cover.into())),
        });
    }

    fn blit(
        &mut self,
        x: i32,
        y: i32,
        width: usize,
        height: usize,
        mut pixel: impl FnMut(&mut u32, usize),
    ) {
        let (x, y) = (x + self.origin.0, y + self.origin.1);
        let clip = self.clip;
        let (left, right) = (x.max(clip.left), (x + width as i32).min(clip.right));
        if left >= right {
            return;
        }
        for row in y.max(clip.top)..(y + height as i32).min(clip.bottom) {
            let start = (row - y) as usize * width + (left - x) as usize;
            for (offset, target) in self.row(row, left, right).iter_mut().enumerate() {
                pixel(target, start + offset);
            }
        }
    }

    /// A thin piece of glass lying on the big one: lighter at the top, with a bright rim.
    /// `strength` fades it in.
    pub fn pill(&mut self, area: RECT, radius: f32, color: Color, strength: f32) {
        let strength = strength * self.opacity();
        let area = self.placed(area);
        let (center, half, radius) = frame(area, radius);
        let clip = self.clip;
        let (left, right) = (area.left.max(clip.left), area.right.min(clip.right));
        if strength <= 0.004 || left >= right {
            return;
        }
        let [body_alpha, r, g, b] = color.0.to_be_bytes().map(f32::from);
        let body_alpha = body_alpha / 255.0 * strength;
        let paint = |alpha: f32, white: f32| {
            // White light on top of the color.
            let total = alpha + white * (1.0 - alpha);
            let channel = |c: f32| {
                ((c * alpha * (1.0 - white) + 255.0 * white).min(total * 255.0) + 0.5) as u32
            };
            ((total * 255.0 + 0.5) as u32) << 24 | channel(r) << 16 | channel(g) << 8 | channel(b)
        };
        let ink_at = |x: f32, y: f32, alpha: f32| {
            let (distance, nx, ny) = liquid::edge(x, y, center, half, radius);
            let cover = (0.5 - distance).clamp(0.0, 1.0);
            // Beyond this depth only the row matters.
            if distance < -RIM {
                return paint(alpha, 0.0);
            }
            if cover <= 0.0 {
                return 0;
            }
            let facing = nx * liquid::LIGHT.0 + ny * liquid::LIGHT.1;
            let line = (-(-distance - 0.5).max(0.0) / 0.8).exp();
            let shine = 0.07 + 0.42 * facing.max(0.0).powf(1.5) + 0.17 * (-facing).max(0.0).powi(2);
            let ink = paint(alpha, line * shine * strength);
            if cover < 1.0 { scale(ink, (cover * 255.0) as u32) } else { ink }
        };
        const RIM: f32 = 5.0;
        let corner = (radius.max(RIM) + 1.0).ceil() as i32;
        for y in area.top.max(clip.top)..area.bottom.min(clip.bottom) {
            let down = (y - area.top) as f32 / (area.bottom - area.top).max(1) as f32;
            let alpha = (body_alpha * (1.25 - 0.62 * down)).min(1.0);
            let bent = y < area.top + corner || y >= area.bottom - corner;
            let inset = if bent { corner } else { RIM as i32 + 1 };
            let from = (area.left + inset).clamp(left, right);
            let to = (area.right - inset).clamp(from, right);
            let row = y as f32 + 0.5;
            for (start, end) in [(left, from), (to, right)] {
                for (index, pixel) in self.row(y, start, end).iter_mut().enumerate() {
                    over(pixel, ink_at((start + index as i32) as f32 + 0.5, row, alpha));
                }
            }
            // Between the corners the whole row looks the same.
            over_all(self.row(y, from, to), ink_at(center.0, row, alpha));
        }
    }

    /// One pixel column of a curve that covers `top` to `bottom`.
    pub fn trace(&mut self, x: i32, top: f32, bottom: f32, color: Color) {
        let (x, source) = (x + self.origin.0, self.ink(color));
        let shift = self.origin.1 as f32;
        let (top, bottom) = (top + shift, bottom + shift);
        let clip = self.clip;
        if x < clip.left || x >= clip.right {
            return;
        }
        for y in (top.floor() as i32).max(clip.top)..(bottom.ceil() as i32).min(clip.bottom) {
            let cover = (bottom.min(y as f32 + 1.0) - top.max(y as f32)).clamp(0.0, 1.0);
            let pixel = &mut self.pixels[(y * self.width + x) as usize];
            over(pixel, scale(source, (cover * 255.0 + 0.5) as u32));
        }
    }

    /// An anti-aliased line, for small drawings.
    pub fn line(&mut self, from: (f32, f32), to: (f32, f32), width: f32, color: Color) {
        let ink = self.ink(color);
        let shift = |(x, y): (f32, f32)| (x + self.origin.0 as f32, y + self.origin.1 as f32);
        let (from, to) = (shift(from), shift(to));
        let margin = width / 2.0 + 1.0;
        let area = RECT {
            left: (from.0.min(to.0) - margin).floor() as i32,
            top: (from.1.min(to.1) - margin).floor() as i32,
            right: (from.0.max(to.0) + margin).ceil() as i32,
            bottom: (from.1.max(to.1) + margin).ceil() as i32,
        };
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = (dx * dx + dy * dy).max(f32::EPSILON);
        self.shape(
            area,
            |_| None,
            false,
            ink,
            |x, y| {
                let along = (((x - from.0) * dx + (y - from.1) * dy) / length).clamp(0.0, 1.0);
                let away = (x - from.0 - along * dx).hypot(y - from.1 - along * dy);
                width / 2.0 + 0.5 - away
            },
        );
    }
}

fn frame(area: RECT, radius: f32) -> ((f32, f32), (f32, f32), f32) {
    let (width, height) = ((area.right - area.left) as f32, (area.bottom - area.top) as f32);
    let half = (width / 2.0, height / 2.0);
    let center = (area.left as f32 + half.0, area.top as f32 + half.1);
    (center, half, radius.clamp(0.0, half.0.min(half.1).max(0.0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::mul;

    const SIZE: usize = 20;

    fn draw(background: Color, paint: impl Fn(&mut Canvas<'_>)) -> Vec<u32> {
        let mut pixels = vec![0; SIZE * SIZE];
        let mut canvas = Canvas::new(&mut pixels, SIZE, SIZE);
        canvas.clear(background);
        paint(&mut canvas);
        pixels
    }

    fn at(pixels: &[u32], x: usize, y: usize) -> u32 {
        pixels[y * SIZE + x]
    }

    const AREA: RECT = RECT { left: 2, top: 2, right: 18, bottom: 18 };

    #[test]
    fn square_corners_are_filled_and_nothing_leaks() {
        let pixels = draw(Color::TRANSPARENT, |canvas| canvas.fill(AREA, 0.0, Color::WHITE));
        for y in 0..SIZE {
            for x in 0..SIZE {
                let inside = (2..18).contains(&x) && (2..18).contains(&y);
                assert_eq!(at(&pixels, x, y), if inside { u32::MAX } else { 0 }, "{x},{y}");
            }
        }
    }

    #[test]
    fn rounded_corners_are_symmetric_and_smooth() {
        let pixels = draw(Color::TRANSPARENT, |canvas| canvas.fill(AREA, 6.0, Color::WHITE));
        assert_eq!(at(&pixels, 2, 2), 0);
        assert_eq!(at(&pixels, 10, 2), u32::MAX);
        assert!((0..SIZE).any(|x| (1..255).contains(&(at(&pixels, x, 2) >> 24))), "no soft edge");
        for y in 0..SIZE {
            for x in 0..SIZE {
                assert_eq!(at(&pixels, x, y), at(&pixels, SIZE - 1 - x, y));
                assert_eq!(at(&pixels, x, y), at(&pixels, y, x));
            }
        }
    }

    #[test]
    fn outlines_are_hollow() {
        let pixels = draw(Color::TRANSPARENT, |canvas| canvas.stroke(AREA, 0.0, 1.0, Color::WHITE));
        assert_eq!(at(&pixels, 10, 2), u32::MAX);
        assert_eq!(at(&pixels, 2, 10), u32::MAX);
        assert_eq!(at(&pixels, 10, 10), 0);
        assert_eq!(at(&pixels, 10, 4), 0);
    }

    #[test]
    fn alpha_accumulates() {
        // Half white over half white: 75% opaque, still premultiplied.
        let half = Color::WHITE.alpha(0.5);
        let pixels = draw(half, |canvas| canvas.fill(AREA, 0.0, half));
        let alpha = at(&pixels, 10, 10) >> 24;
        assert!(alpha.abs_diff(192) <= 1, "{alpha}");
        assert_eq!(at(&pixels, 10, 10) & 0xff, alpha);
    }

    #[test]
    fn scaling_matches_single_channels() {
        for factor in [0, 1, 77, 128, 254, 255] {
            let pixel = 0xff_80_33_01_u32;
            let expected = pixel.to_be_bytes().map(|channel| mul(channel.into(), factor) as u8);
            assert_eq!(scale(pixel, factor), u32::from_be_bytes(expected));
        }
    }

    #[test]
    fn drawing_outside_is_safe() {
        let far = RECT { left: -500, top: -500, right: 900, bottom: 900 };
        let gone = RECT { left: 50, top: 50, right: 10, bottom: 10 };
        let image = Image::new(4, 4, vec![u32::MAX; 16]);
        draw(Color::TRANSPARENT, |canvas| {
            for area in [far, gone] {
                canvas.fill(area, 8.0, Color::WHITE);
                canvas.stroke(area, 8.0, 1.0, Color::WHITE);
            }
            canvas.image(-2, 18, &image, 1.0);
            canvas.line((-50.0, 3.0), (70.0, 90.0), 2.0, Color::WHITE);
        });
    }
}
