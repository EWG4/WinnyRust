//! Draws the picture, a row at a time on several threads.
//!
//! A row is made of numbers in linear light, so that glow, air and shadows add up as they do in
//! nature, and only the finished row becomes pixels. Nothing of the graphics card is used.

use std::sync::{Mutex, PoisonError};

use crate::{
    globe::Globe,
    lanes::{F8, LANES, P8, RoundToZero},
    math::{V3, length, v3},
};

/// How the scene is seen. Everything is counted from the eye.
#[derive(Debug, Clone, Copy)]
pub struct Eye {
    pub right: V3,
    pub down: V3,
    pub ahead: V3,
    /// Pixels at a distance of 1.
    pub focal: f32,
    pub middle: (f32, f32),
}

impl Eye {
    /// Where a point is in the picture, and how far ahead. Behind the eye there is nothing.
    pub fn project(&self, at: V3) -> Option<(f32, f32, f32)> {
        let depth = at.dot(self.ahead);
        if depth <= 1e-6 {
            return None;
        }
        let scale = self.focal / depth;
        let (x, y) = (at.dot(self.right) * scale, at.dot(self.down) * scale);
        Some((self.middle.0 + x, self.middle.1 + y, depth))
    }

    /// The direction to a pixel. Not of length 1.
    pub fn through(&self, x: f32, y: f32) -> V3 {
        self.ahead
            + self.right * ((x - self.middle.0) / self.focal)
            + self.down * ((y - self.middle.1) / self.focal)
    }
}

/// Red, green and blue of one row, in linear light.
pub struct Row {
    red: Vec<f32>,
    green: Vec<f32>,
    blue: Vec<f32>,
}

impl Row {
    /// Rounded up, so that eight numbers at a time always fit.
    pub fn new(width: usize) -> Self {
        let width = width.next_multiple_of(LANES);
        Self { red: vec![0.0; width], green: vec![0.0; width], blue: vec![0.0; width] }
    }

    pub fn width(&self) -> usize {
        self.red.len()
    }

    pub fn fill(&mut self, light: f32) {
        for part in [&mut self.red, &mut self.green, &mut self.blue] {
            part.fill(light);
        }
    }

    pub fn color(&self, x: usize) -> V3 {
        v3(self.red[x], self.green[x], self.blue[x])
    }

    /// The eight colors from `x` on.
    #[inline(always)]
    pub fn eight(&self, x: usize) -> P8 {
        let part = |channel: &[f32]| {
            let mut eight = [0.0f32; LANES];
            eight.copy_from_slice(&channel[x..x + LANES]);
            F8::from(eight)
        };
        P8 { x: part(&self.red), y: part(&self.green), z: part(&self.blue) }
    }

    #[inline(always)]
    pub fn set_eight(&mut self, x: usize, color: P8) {
        self.red[x..x + LANES].copy_from_slice(&color.x.array());
        self.green[x..x + LANES].copy_from_slice(&color.y.array());
        self.blue[x..x + LANES].copy_from_slice(&color.z.array());
    }

    #[inline(always)]
    fn add(&mut self, x: usize, color: V3) {
        self.red[x] += color.x;
        self.green[x] += color.y;
        self.blue[x] += color.z;
    }

    /// `color` already times `cover`.
    #[inline(always)]
    fn over(&mut self, x: usize, color: V3, cover: f32) {
        let rest = 1.0 - cover;
        self.red[x] = self.red[x] * rest + color.x;
        self.green[x] = self.green[x] * rest + color.y;
        self.blue[x] = self.blue[x] * rest + color.z;
    }
}

/// The rectangle a ball can touch. A ball beside the eye reaches further than its middle says, and one
/// that is partly behind the eye has no end on one side.
pub fn bounds(eye: &Eye, at: V3, radius: f32) -> [i32; 4] {
    const FAR: f32 = 1e6;
    let depth = at.dot(eye.ahead);
    let side = |across: f32, middle: f32| -> (i32, i32) {
        let distance = across.hypot(depth);
        if distance <= radius {
            return (-FAR as i32, FAR as i32);
        }
        let (angle, half) = (across.atan2(depth), (radius / distance).asin());
        let place = |angle: f32| {
            if angle.abs() >= std::f32::consts::FRAC_PI_2 {
                FAR.copysign(angle)
            } else {
                (middle + angle.tan() * eye.focal).clamp(-FAR, FAR)
            }
        };
        (place(angle - half) as i32 - 2, place(angle + half) as i32 + 3)
    };
    let (left, right) = side(at.dot(eye.right), eye.middle.0);
    let (top, bottom) = side(at.dot(eye.down), eye.middle.1);
    [left, top, right, bottom]
}

/// Points of light: stars and asteroids.
#[derive(Default)]
pub struct Dots {
    /// Sorted from top to bottom.
    list: Vec<Dot>,
}

struct Dot {
    x: f32,
    y: f32,
    color: V3,
    /// One over twice the square of its width.
    sharp: f32,
    reach: i32,
}

impl Dots {
    pub fn push(&mut self, x: f32, y: f32, color: V3, width: f32) {
        let reach = (width * 2.6).ceil() as i32;
        self.list.push(Dot { x, y, color, sharp: 0.5 / (width * width), reach });
    }

    pub fn finish(&mut self) {
        self.list.sort_unstable_by(|a, b| a.y.total_cmp(&b.y));
    }

    #[inline(always)]
    fn row(&self, y: i32, row: &mut Row) {
        const FAR: f32 = 12.0;
        let at = y as f32 + 0.5;
        let first = self.list.partition_point(|dot| dot.y < at - FAR);
        for dot in self.list[first..].iter().take_while(|dot| dot.y < at + FAR) {
            let down = at - dot.y;
            if down.abs() > dot.reach as f32 + 1.0 {
                continue;
            }
            let middle = dot.x.floor() as i32;
            let (from, to) = (middle - dot.reach, middle + dot.reach + 1);
            for x in from.max(0)..to.min(row.red.len() as i32) {
                let across = x as f32 + 0.5 - dot.x;
                let light = (-(across * across + down * down) * dot.sharp).exp();
                row.add(x as usize, dot.color * light);
            }
        }
    }
}

/// Thin lines of light.
#[derive(Default)]
pub struct Lines {
    list: Vec<Line>,
    /// For every row, which lines cross it.
    rows: Vec<Vec<u32>>,
}

struct Line {
    from: (f32, f32),
    along: (f32, f32),
    length: f32,
    color: V3,
    /// At its start and its end.
    light: (f32, f32),
}

const HALF: f32 = 0.62;

impl Lines {
    pub fn push(&mut self, from: (f32, f32), to: (f32, f32), color: V3, light: (f32, f32)) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = dx.hypot(dy);
        if length > 0.01 && length < 1e5 {
            let along = (dx / length, dy / length);
            self.list.push(Line { from, along, length, color, light });
        }
    }

    pub fn finish(&mut self, height: usize) {
        self.rows = vec![Vec::new(); height];
        for (index, line) in self.list.iter().enumerate() {
            let end = line.from.1 + line.along.1 * line.length;
            let (top, bottom) = (line.from.1.min(end) - 2.0, line.from.1.max(end) + 2.0);
            let last = (bottom.max(0.0) as usize).min(height);
            for row in self.rows.iter_mut().take(last).skip(top.max(0.0) as usize) {
                row.push(index as u32);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    #[inline(always)]
    fn row(&self, y: i32, row: &mut Row) {
        let Some(lines) = self.rows.get(y as usize) else { return };
        let at = y as f32 + 0.5;
        for line in lines.iter().map(|index| &self.list[*index as usize]) {
            let (ax, ay) = line.along;
            let down = at - line.from.1;
            // Where the row comes near the line.
            let (low, high) = if ay.abs() > 0.02 {
                let middle = down * ax / ay;
                let half = (HALF + 1.0) / ay.abs();
                (middle - half, middle + half)
            } else {
                (-1e6, 1e6)
            };
            let ends = (ax * line.length).min(0.0) - 1.0;
            let far = (ax * line.length).max(0.0) + 1.0;
            let from = (line.from.0 + low.max(ends)).max(0.0) as usize;
            let to = ((line.from.0 + high.min(far)).max(0.0).ceil() as usize).min(row.red.len());
            for x in from..to {
                let across = x as f32 + 0.5 - line.from.0;
                let along = across * ax + down * ay;
                // Pieces of one curve share their ends, so each stops where the next begins.
                let inside = (along + 0.5).min(line.length - along + 0.5).clamp(0.0, 1.0);
                let beside = (across * ay - down * ax).abs();
                let cover = (HALF + 0.5 - beside).clamp(0.0, 1.0) * inside;
                if cover > 0.0 {
                    let share = (along / line.length).clamp(0.0, 1.0);
                    let light = line.light.0 + (line.light.1 - line.light.0) * share;
                    row.add(x, line.color * (light * cover));
                }
            }
        }
    }
}

/// A small finished picture, such as the space station.
pub struct Sprite {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    /// Color in linear light times cover, and cover.
    pub pixels: Vec<[f32; 4]>,
}

impl Sprite {
    #[inline(always)]
    fn row(&self, y: i32, row: &mut Row) {
        let height = self.pixels.len() / self.width.max(1);
        let line = y - self.top;
        if line < 0 || line >= height as i32 {
            return;
        }
        let pixels = &self.pixels[line as usize * self.width..][..self.width];
        for (offset, [red, green, blue, cover]) in pixels.iter().enumerate() {
            let x = self.left + offset as i32;
            if *cover > 0.0 && x >= 0 && (x as usize) < row.red.len() {
                row.over(x as usize, v3(*red, *green, *blue), *cover);
            }
        }
    }
}

pub enum Layer<'a> {
    Dots(Dots),
    Lines(Lines),
    Globe(Box<Globe<'a>>),
    Sprite(Sprite),
}

/// Light that spreads in the eye, around the Sun.
#[derive(Debug, Clone, Copy)]
pub struct Glare {
    pub at: (f32, f32),
    /// Of the Sun, in pixels.
    pub radius: f32,
    pub strength: f32,
}

/// The Milky Way on the six sides of a cube.
pub struct Backdrop {
    size: usize,
    pixels: Vec<u32>,
}

impl Backdrop {
    pub fn decode(bytes: &[u8]) -> windows::core::Result<Self> {
        let image = rs_ui::image::decode(bytes)?;
        Ok(Self { size: image.width, pixels: image.pixels })
    }

    /// How bright the Milky Way is there.
    pub fn light(&self, v: V3) -> f32 {
        self.at(v).y
    }

    fn at(&self, v: V3) -> V3 {
        let (x, y, z) = (v.x.abs(), v.y.abs(), v.z.abs());
        let (side, a, b, depth) = if x >= y && x >= z {
            (usize::from(v.x < 0.0), v.y, v.z, x)
        } else if y >= z {
            (2 + usize::from(v.y < 0.0), v.x, v.z, y)
        } else {
            (4 + usize::from(v.z < 0.0), v.x, v.y, z)
        };
        let size = self.size as f32;
        let place = |at: f32| ((at / depth * 0.5 + 0.5) * size - 0.5).clamp(0.0, size - 1.001);
        let (a, b) = (place(a), place(b));
        let (left, top) = (a as usize, b as usize);
        let start = (side * self.size + top) * self.size + left;
        let (across, down) = (a - left as f32, b - top as f32);
        let below = start + self.size;
        let pixel = |at: usize| {
            let pixel = self.pixels[at];
            let part = |shift: u32| ((pixel >> shift) & 0xff) as f32;
            v3(part(16), part(8), part(0))
        };
        let upper = pixel(start).mix(pixel(start + 1), across);
        let light = upper.mix(pixel(below).mix(pixel(below + 1), across), down) * (1.0 / 255.0);
        let part = |light: f32| {
            // The darkest parts have no detail, only the noise of the picture.
            let light = (light - 0.06).max(0.0) * 1.064;
            light * light * (0.16 + light)
        };
        v3(part(light.x), part(light.y), part(light.z))
    }
}

/// Soft parts of a picture need fewer points: one in every `STEP` pixels each way.
struct Soft<const STEP: usize> {
    width: usize,
    light: [Vec<f32>; 3],
}

impl<const STEP: usize> Soft<STEP> {
    fn new(width: usize, height: usize, at: impl Fn(f32, f32) -> V3) -> Self {
        let (columns, rows) = (width / STEP + 2, height / STEP + 2);
        let mut light = [(); 3].map(|()| Vec::with_capacity(columns * rows));
        for y in 0..rows {
            for x in 0..columns {
                let color = at((x * STEP) as f32, (y * STEP) as f32);
                light[0].push(color.x);
                light[1].push(color.y);
                light[2].push(color.z);
            }
        }
        Self { width: columns, light }
    }

    #[inline(always)]
    fn row(&self, y: i32, row: &mut Row) {
        let start = y as usize / STEP * self.width;
        let down = (y as usize % STEP) as f32 / STEP as f32;
        for (light, target) in self.light.iter().zip([&mut row.red, &mut row.green, &mut row.blue])
        {
            let (upper, lower) = light[start..start + 2 * self.width].split_at(self.width);
            let mut left = upper[0] + (lower[0] - upper[0]) * down;
            let (cells, rest) = target.as_chunks_mut::<STEP>();
            for ((cell, upper), lower) in cells.iter_mut().zip(&upper[1..]).zip(&lower[1..]) {
                let right = upper + (lower - upper) * down;
                let step = (right - left) * (1.0 / STEP as f32);
                for (offset, pixel) in cell.iter_mut().enumerate() {
                    *pixel += left + step * offset as f32;
                }
                left = right;
            }
            rest.iter_mut().for_each(|pixel| *pixel += left);
        }
    }
}

type Back = Soft<8>;
type Shine = Soft<8>;

pub struct Picture<'a> {
    pub width: usize,
    pub height: usize,
    pub eye: Eye,
    pub backdrop: Option<&'a Backdrop>,
    /// From far to near.
    pub layers: Vec<Layer<'a>>,
    pub glare: Option<Glare>,
    /// 1 shows everything, 0 nothing.
    pub light: f32,
}

/// Bright light runs out slowly instead of ending at white.
#[inline(always)]
pub fn calm(light: f32) -> f32 {
    const FREE: f32 = 0.62;
    let more = (light - FREE).max(0.0) * (1.0 / (1.0 - FREE));
    light.min(FREE) + (1.0 - FREE) * more / (1.0 + more)
}

/// Uneven by less than one step, so that dark areas have no visible edges.
fn grain() -> [f32; 64 * 64] {
    std::array::from_fn(|index| {
        let (x, y) = ((index % 64) as f32, (index / 64) as f32);
        let wave = 0.067_110_56 * x + 0.005_837_15 * y;
        (52.982_918 * wave.fract()).fract()
    })
}

impl Picture<'_> {
    /// Fills `pixels`, which has `width * height` of them, with opaque colors.
    pub fn draw(&self, pixels: &mut [u32], threads: usize) {
        const BAND: usize = 12;
        let eye = &self.eye;
        let back = self.backdrop.map(|backdrop| {
            Back::new(self.width, self.height, |x, y| backdrop.at(eye.through(x, y)) * 0.095)
        });
        let glare = self.glare.map(|glare| {
            Shine::new(self.width, self.height, |x, y| {
                let away = length(x - glare.at.0, y - glare.at.1) / glare.radius.max(1.0);
                let near = (-(away - 0.6).max(0.0) * 1.15).exp() * 0.75;
                let far = 0.30 / (1.0 + away * away * 0.5);
                v3(1.0, 0.66, 0.34) * (near * glare.strength)
                    + v3(1.0, 0.70, 0.42) * (far * glare.strength)
            })
        });
        let grain = grain();
        let bands = Mutex::new(pixels.chunks_mut(BAND * self.width).enumerate());
        let fast = is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
        let soft = (back.as_ref(), glare.as_ref());
        let work = || {
            let _quick = RoundToZero::new();
            let mut row = Row::new(self.width);
            loop {
                let next = bands.lock().unwrap_or_else(PoisonError::into_inner).next();
                let Some((band, part)) = next else { return };
                let first = (band * BAND) as i32;
                if fast {
                    // SAFETY: the processor has just said that it knows these instructions.
                    unsafe { self.band_fast(first, part, &mut row, soft, &grain) }
                } else {
                    self.band::<false>(first, part, &mut row, soft, &grain);
                }
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..threads {
                scope.spawn(work);
            }
            work();
        });
    }

    /// The same, for processors since 2013. Rounding alone is several times faster there.
    #[target_feature(enable = "avx2,fma")]
    fn band_fast(
        &self,
        first: i32,
        part: &mut [u32],
        row: &mut Row,
        soft: (Option<&Back>, Option<&Shine>),
        grain: &[f32],
    ) {
        self.band::<true>(first, part, row, soft, grain);
    }

    #[inline(always)]
    fn band<const FAST: bool>(
        &self,
        first: i32,
        part: &mut [u32],
        row: &mut Row,
        (back, glare): (Option<&Back>, Option<&Shine>),
        grain: &[f32],
    ) {
        for (offset, line) in part.chunks_exact_mut(self.width).enumerate() {
            let y = first + offset as i32;
            row.fill(0.0);
            if let Some(back) = back {
                back.row(y, row);
            }
            for layer in &self.layers {
                match layer {
                    Layer::Dots(dots) => dots.row(y, row),
                    Layer::Lines(lines) => lines.row(y, row),
                    Layer::Globe(globe) => globe.row(y, row),
                    Layer::Sprite(sprite) => sprite.row(y, row),
                }
            }
            if let Some(glare) = glare {
                glare.row(y, row);
            }
            let grain = &grain[(y as usize % 64) * 64..][..64];
            if FAST {
                // SAFETY: only `band_fast` asks for it, which needs the same instructions.
                unsafe { finish_fast(row, line, grain, self.light) }
            } else {
                finish(row, line, grain, self.light);
            }
        }
    }
}

#[inline(always)]
fn finish(row: &Row, line: &mut [u32], grain: &[f32], light: f32) {
    let channels = [&row.red, &row.green, &row.blue];
    let mut parts = [[0i32; 64]; 3];
    for (start, pixels) in line.chunks_mut(64).enumerate() {
        let from = start * 64;
        for ((part, channel), shift) in parts.iter_mut().zip(channels).zip([0, 24, 40]) {
            let grain = grain[shift..].iter().chain(&grain[..shift]);
            for (part, (value, grain)) in part.iter_mut().zip(channel[from..].iter().zip(grain)) {
                *part = (calm(value * light).sqrt() * 255.0 + grain) as i32;
            }
        }
        let [red, green, blue] = &parts;
        for (((pixel, red), green), blue) in pixels.iter_mut().zip(red).zip(green).zip(blue) {
            *pixel = 0xff00_0000 | (*red as u32) << 16 | (*green as u32) << 8 | *blue as u32;
        }
    }
}

/// The same for eight pixels at once. Roots and quotients are good to a thousandth, which is less
/// than a step of a color.
#[target_feature(enable = "avx2,fma")]
fn finish_fast(row: &Row, line: &mut [u32], grain: &[f32], light: f32) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_cvttps_epi32, _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_max_ps,
        _mm256_min_ps, _mm256_mul_ps, _mm256_or_si256, _mm256_rcp_ps, _mm256_rsqrt_ps,
        _mm256_set1_epi32, _mm256_set1_ps, _mm256_slli_epi32, _mm256_storeu_si256, _mm256_sub_ps,
    };
    let whole = line.len() / 8 * 8;
    let (free, rest) = (_mm256_set1_ps(0.62), _mm256_set1_ps(0.38));
    let (one, tiny) = (_mm256_set1_ps(1.0), _mm256_set1_ps(1e-9));
    let (light_all, full) = (_mm256_set1_ps(light), _mm256_set1_ps(255.0));
    for start in (0..whole).step_by(8) {
        // Each color has another grain, or dark areas would get edges in turns of color.
        let part = |channel: &[f32], shift: usize| {
            let grain = &grain[(start + shift) % 64..][..8];
            let channel = &channel[start..start + 8];
            // SAFETY: both slices have eight numbers.
            let (value, grain) =
                unsafe { (_mm256_loadu_ps(channel.as_ptr()), _mm256_loadu_ps(grain.as_ptr())) };
            let value = _mm256_mul_ps(value, light_all);
            // As in `calm`.
            let more = _mm256_max_ps(_mm256_sub_ps(value, free), _mm256_set1_ps(0.0));
            let bent =
                _mm256_mul_ps(_mm256_mul_ps(rest, more), _mm256_rcp_ps(_mm256_add_ps(rest, more)));
            let value = _mm256_add_ps(_mm256_min_ps(value, free), bent);
            let value = _mm256_max_ps(value, tiny);
            let root = _mm256_min_ps(_mm256_mul_ps(value, _mm256_rsqrt_ps(value)), one);
            _mm256_cvttps_epi32(_mm256_fmadd_ps(
                root,
                full,
                _mm256_mul_ps(grain, _mm256_set1_ps(0.98)),
            ))
        };
        let (red, green, blue) = (part(&row.red, 0), part(&row.green, 24), part(&row.blue, 40));
        let pixels = _mm256_or_si256(
            _mm256_or_si256(_mm256_set1_epi32(0xff00_0000u32 as i32), _mm256_slli_epi32::<16>(red)),
            _mm256_or_si256(_mm256_slli_epi32::<8>(green), blue),
        );
        let target = &mut line[start..start + 8];
        // SAFETY: the slice has eight pixels.
        unsafe { _mm256_storeu_si256(target.as_mut_ptr().cast(), pixels) };
    }
    for x in whole..line.len() {
        let part = |channel: &[f32], shift: usize| {
            (calm(channel[x] * light).sqrt() * 255.0 + grain[(x + shift) % 64] * 0.98) as u32
        };
        line[x] =
            0xff00_0000 | part(&row.red, 0) << 16 | part(&row.green, 24) << 8 | part(&row.blue, 40);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        globe::{Ground, Look},
        math::Axes,
        texture::{Chart, Noise},
    };

    #[test]
    fn a_ball_beside_the_eye_is_not_everywhere() {
        let eye = Eye {
            right: v3(1.0, 0.0, 0.0),
            down: v3(0.0, 1.0, 0.0),
            ahead: v3(0.0, 0.0, 1.0),
            focal: 100.0,
            middle: (50.0, 50.0),
        };
        let [left, top, right, bottom] = bounds(&eye, v3(0.0, 0.0, 10.0), 1.0);
        assert_eq!((left, top, right, bottom), (37, 37, 63, 63));
        // To the right and a little behind: it can only be seen at the far right.
        let [left, _, right, _] = bounds(&eye, v3(10.0, 0.0, -0.5), 1.0);
        assert!(left > 1000 && right > left, "{left} {right}");
        let [left, _, right, _] = bounds(&eye, v3(-10.0, 0.0, -0.5), 1.0);
        assert!(right < -1000 && right > left, "{left} {right}");
        assert_eq!(
            bounds(&eye, v3(0.1, 0.0, 0.2), 1.0),
            [-1_000_000, -1_000_000, 1_000_000, 1_000_000]
        );
    }

    #[test]
    fn threads_change_nothing() {
        let axes = Axes { x: v3(1.0, 0.0, 0.0), y: v3(0.0, 1.0, 0.0), z: v3(0.0, 0.0, 1.0) };
        let eye = Eye {
            right: v3(0.0, 1.0, 0.0),
            down: v3(0.0, 0.0, -1.0),
            ahead: v3(-1.0, 0.0, 0.0),
            focal: 200.0,
            middle: (50.0, 50.0),
        };
        let map = Chart::new(64, &(0..64 * 32).map(|i| i * 77).collect::<Vec<u32>>());
        let noise = Noise::new();
        let look = Look {
            map: &map,
            relief: None,
            noise: &noise,
            ground: Ground::Clouds(0.01),
            haze: None,
            earth: None,
            ring: None,
            flat: 0.1,
            glimmer: 0.0,
            time: 3.0,
            shadows: Default::default(),
        };
        let light = v3(0.6, 0.8, 0.0);
        let globe = Globe::new(&eye, look, v3(-9.0, 0.3, 0.1), 1.0, &axes, light).unwrap();
        let mut dots = Dots::default();
        dots.push(12.3, 30.7, v3(1.0, 1.0, 1.0), 0.7);
        dots.finish();
        let mut lines = Lines::default();
        lines.push((-5.0, 90.0), (120.0, 40.0), v3(0.5, 0.6, 1.0), (0.1, 1.0));
        lines.finish(100);
        let picture = Picture {
            width: 100,
            height: 100,
            eye,
            backdrop: None,
            layers: vec![Layer::Dots(dots), Layer::Lines(lines), Layer::Globe(Box::new(globe))],
            glare: Some(Glare { at: (80.0, 20.0), radius: 5.0, strength: 1.0 }),
            light: 1.0,
        };
        let (mut one, mut many) = (vec![0; 10_000], vec![0; 10_000]);
        picture.draw(&mut one, 1);
        picture.draw(&mut many, 5);
        assert!(one == many);
        assert!(one[30 * 100 + 12] & 0xff > 200, "the star");
    }
}
