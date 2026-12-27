//! Maps of planets, in several sizes, so that a small globe does not shimmer.
//!
//! Large maps are kept like a film: light in full size, color in half of it, a byte and a half for
//! each pixel. The files are JPEG pictures of 512 rows each, read by several threads at once.

use rs_ui::image::{self, Image};

use crate::lanes::{F8, Four, LANES, P8, f8, p8};

/// One or two numbers for each pixel, a byte each, in several sizes. It goes around at the sides: every
/// map is a power of two wide, and each row ends with a copy of its first pixel.
struct Plane<const CHANNELS: usize> {
    levels: Vec<Level>,
}

struct Level {
    width: usize,
    height: usize,
    bytes: Vec<u8>,
}

/// Where eight points are on a level: the first byte of the pixel to the upper left, and the way from
/// there to the right and down.
struct Corners {
    first: [usize; LANES],
    across: F8,
    down: F8,
}

impl<const CHANNELS: usize> Plane<CHANNELS> {
    fn new(width: usize, bytes: Vec<u8>) -> Self {
        let mut levels = vec![(width, bytes)];
        while let Some((width, bytes)) = levels.last().filter(|(width, _)| *width >= 32) {
            let row = width * CHANNELS;
            let mut small = Vec::with_capacity(bytes.len() / 4);
            for rows in bytes.chunks_exact(2 * row) {
                let (upper, lower) = rows.split_at(row);
                let pairs = upper.chunks_exact(2 * CHANNELS).zip(lower.chunks_exact(2 * CHANNELS));
                for (upper, lower) in pairs {
                    for channel in 0..CHANNELS {
                        let sum = u32::from(upper[channel])
                            + u32::from(upper[channel + CHANNELS])
                            + u32::from(lower[channel])
                            + u32::from(lower[channel + CHANNELS]);
                        small.push(((sum + 2) / 4) as u8);
                    }
                }
            }
            let half = width / 2;
            levels.push((half, small));
        }
        let levels = levels.into_iter().map(|(width, bytes)| {
            let row = width * CHANNELS;
            let mut wide = Vec::with_capacity(bytes.len() + bytes.len() / width);
            for line in bytes.chunks_exact(row) {
                wide.extend_from_slice(line);
                wide.extend_from_slice(&line[..CHANNELS]);
            }
            Level { width, height: bytes.len() / row, bytes: wide }
        });
        Self { levels: levels.collect() }
    }

    fn width(&self) -> usize {
        self.levels[0].width
    }

    #[inline(always)]
    fn level(&self, lod: f32) -> &Level {
        // A size too large costs more than it shows: every pixel then waits for the memory.
        &self.levels[((lod + 0.45).max(0.0) as usize).min(self.levels.len() - 1)]
    }

    #[inline(always)]
    fn corners(level: &Level, u: F8, v: F8) -> Corners {
        // More than one turn ahead, so that nothing is below 0.
        let x = (u + 8.0) * level.width as f32 - 0.5;
        let y = (v * level.height as f32 - 0.5).clamp(0.0, level.height as f32 - 1.001);
        let (left, top) = (x.floor(), y.floor());
        let (columns, rows) = (left.whole(), top.whole());
        let mask = level.width as i32 - 1;
        let stride = level.width + 1;
        let first = std::array::from_fn(|lane| {
            (rows[lane] as usize * stride + (columns[lane] & mask) as usize) * CHANNELS
        });
        Corners { first, across: x - left, down: y - top }
    }

    /// The upper left, upper right, lower left and lower right value of one channel.
    #[inline(always)]
    fn around(level: &Level, at: &Corners, channel: usize) -> [F8; 4] {
        let stride = (level.width + 1) * CHANNELS;
        F8::bytes(std::array::from_fn(|lane| {
            let above = at.first[lane] + channel;
            let below = above + stride;
            // One check for all four.
            match level.bytes.get(above..=below + CHANNELS) {
                Some(part) => u32::from_le_bytes([
                    part[0],
                    part[CHANNELS],
                    part[stride],
                    part[stride + CHANNELS],
                ]),
                None => 0,
            }
        }))
    }

    /// The same for the first two channels at once, already between the pixels.
    #[inline(always)]
    fn pair(level: &Level, at: &Corners) -> [F8; 2] {
        const { assert!(CHANNELS == 2) };
        let stride = (level.width + 1) * CHANNELS;
        let (mut upper, mut lower) = ([0u32; LANES], [0u32; LANES]);
        for lane in 0..LANES {
            let first = at.first[lane];
            if let Some(part) = level.bytes.get(first..first + stride + 4)
                && let (Some(above), Some(below)) = (part.first_chunk(), part.last_chunk())
            {
                upper[lane] = u32::from_le_bytes(*above);
                lower[lane] = u32::from_le_bytes(*below);
            }
        }
        let ([a, b, c, d], [e, f, g, h]) = (F8::bytes(upper), F8::bytes(lower));
        [middle([a, c, e, g], at), middle([b, d, f, h], at)]
    }

    /// Forgets the largest size, which needs three quarters of the memory.
    fn smaller(mut self) -> Self {
        if self.levels.len() > 1 {
            self.levels.remove(0);
        }
        self
    }
}

#[inline(always)]
fn middle([a, b, c, d]: [F8; 4], at: &Corners) -> F8 {
    a.mix(b, at.across).mix(c.mix(d, at.across), at.down)
}

/// A map with one number for each pixel, such as clouds or lights.
pub struct Veil(Plane<1>);

impl Veil {
    pub fn new(width: usize, pixels: Vec<u8>) -> Self {
        Self(Plane::new(width, pixels))
    }

    /// From a gray picture.
    pub fn decode(bytes: &[u8]) -> windows::core::Result<Self> {
        let image = image::decode(bytes)?;
        Ok(Self::new(image.width, gray(&image)))
    }

    pub fn read(bytes: &[u8]) -> windows::core::Result<Self> {
        let (width, parts) = strips(bytes, gray)?;
        Ok(Self::new(width, parts.concat()))
    }

    pub fn width(&self) -> usize {
        self.0.width()
    }

    /// From 0 to 1.
    #[inline(always)]
    pub fn at(&self, u: F8, v: F8, lod: f32) -> F8 {
        let level = self.0.level(lod);
        let at = Plane::<1>::corners(level, u, v);
        middle(Plane::<1>::around(level, &at, 0), &at) * (1.0 / 255.0)
    }

    /// The same, and by how much it grows to the east and to the north, for one pixel of the
    /// largest size.
    #[inline(always)]
    pub fn slope(&self, u: F8, v: F8, lod: f32) -> (F8, F8, F8) {
        let level = self.0.level(lod);
        let at = Plane::<1>::corners(level, u, v);
        let [a, b, c, d] = Plane::<1>::around(level, &at, 0);
        let step = (1.0 / 255.0) * level.width as f32 / self.width() as f32;
        (
            middle([a, b, c, d], &at) * (1.0 / 255.0),
            (b - a).mix(d - c, at.down) * step,
            (a - c).mix(b - d, at.across) * step,
        )
    }
}

/// How steep the ground is to the east and to the north, from measured heights.
pub struct Relief {
    slopes: Plane<2>,
    /// What the largest number in the file means.
    most: f32,
}

impl Relief {
    pub fn decode(bytes: &[u8], most: f32) -> windows::core::Result<Self> {
        let (width, parts) = strips(bytes, gray)?;
        let pixels = parts.concat();
        let (east, north) = pixels.split_at(pixels.len() / 2);
        let both = east.iter().zip(north).flat_map(|(east, north)| [*east, *north]).collect();
        Ok(Self { slopes: Plane::new(width, both), most })
    }

    pub fn smaller(self) -> Self {
        Self { slopes: self.slopes.smaller(), most: self.most }
    }

    pub fn width(&self) -> usize {
        self.slopes.width()
    }

    #[inline(always)]
    pub fn at(&self, u: F8, v: F8, lod: f32) -> (F8, F8) {
        let level = self.slopes.level(lod);
        let at = Plane::<2>::corners(level, u, v);
        let open = |value: F8| {
            let value = (value - 128.0) * (1.0 / 127.0);
            value * value.abs() * self.most
        };
        let [east, north] = Plane::<2>::pair(level, &at);
        (open(east), open(north))
    }
}

/// A map in color: light in full size, and what is more blue and more red than it in half of that.
pub struct Chart {
    light: Veil,
    tint: Plane<2>,
}

/// Light, and what is more blue and more red than it.
fn split([red, green, blue]: [f32; 3]) -> [f32; 3] {
    let light = 0.299 * red + 0.587 * green + 0.114 * blue;
    [light, 128.0 + (blue - light) * 0.564, 128.0 + (red - light) * 0.713]
}

fn channels(pixel: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| ((pixel >> shift) & 0xff) as f32)
}

/// The opposite of `strips`: one file from pictures that lie below each other.
pub fn pack(width: usize, height: usize, parts: &[Vec<u8>]) -> Vec<u8> {
    let numbers = [parts.len(), width, height].into_iter().chain(parts.iter().map(Vec::len));
    let mut bytes: Vec<u8> = numbers.flat_map(|number| (number as u32).to_le_bytes()).collect();
    bytes.extend(parts.iter().flatten());
    bytes
}

/// Reads the pieces of a file, a few at a time, and makes something of each. Returns the width of the
/// whole picture and the results in their order.
pub fn strips<T: Send>(
    bytes: &[u8],
    change: impl Fn(&Image) -> T + Sync,
) -> windows::core::Result<(usize, Vec<T>)> {
    /// More would be faster, but each needs 16 MB for a moment.
    const THREADS: usize = 4;
    let broken = || windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG);
    let word = |at: usize| -> windows::core::Result<usize> {
        let part = bytes.get(at * 4..at * 4 + 4).ok_or_else(broken)?;
        Ok(u32::from_le_bytes([part[0], part[1], part[2], part[3]]) as usize)
    };
    let (count, width, height) = (word(0)?, word(1)?, word(2)?);
    if !(1..=64).contains(&count) || !width.is_power_of_two() || height % count != 0 {
        return Err(broken());
    }
    let mut start = 12 + 4 * count;
    let mut parts = Vec::with_capacity(count);
    for index in 0..count {
        let length = word(3 + index)?;
        parts.push(bytes.get(start..start + length).ok_or_else(broken)?);
        start += length;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        // SAFETY: COM for this thread. If it has it already, nothing changes.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some(part) = parts.get(index) else { return done };
            done.push((
                index,
                image::decode(part).and_then(|image| {
                    let fits = image.width == width && image.height == height / count;
                    if fits { Ok(change(&image)) } else { Err(broken()) }
                }),
            ));
        }
    };
    let mut done = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS.min(count)).map(|_| scope.spawn(work)).collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap_or_default()).collect::<Vec<_>>()
    });
    done.sort_by_key(|(index, _)| *index);
    if done.len() != count {
        return Err(broken());
    }
    let results: windows::core::Result<Vec<T>> =
        done.into_iter().map(|(_, result)| result).collect();
    Ok((width, results?))
}

fn gray(image: &Image) -> Vec<u8> {
    image.pixels.iter().map(|pixel| (pixel >> 8) as u8).collect()
}

/// The light of some rows in full size, and both tints in half of it.
fn planes(image: &Image) -> [Vec<u8>; 2] {
    let light = image.pixels.iter().map(|pixel| (split(channels(*pixel))[0] + 0.5) as u8);
    let mut tint = Vec::with_capacity(image.pixels.len() / 2);
    for rows in image.pixels.chunks_exact(2 * image.width) {
        let (upper, lower) = rows.split_at(image.width);
        let pairs = upper.as_chunks::<2>().0.iter().zip(lower.as_chunks::<2>().0);
        for (upper, lower) in pairs {
            let mut sum = [0.0f32; 3];
            for pixel in upper.iter().chain(lower) {
                let color = channels(*pixel);
                sum = std::array::from_fn(|part| sum[part] + color[part] * 0.25);
            }
            let [_, blue, red] = split(sum);
            tint.extend([(blue + 0.5) as u8, (red + 0.5) as u8]);
        }
    }
    [light.collect(), tint]
}

impl Chart {
    fn join(width: usize, parts: Vec<[Vec<u8>; 2]>) -> Self {
        let (mut light, mut tint) = (Vec::new(), Vec::new());
        for [mut more, mut colors] in parts {
            light.append(&mut more);
            tint.append(&mut colors);
        }
        Self { light: Veil::new(width, light), tint: Plane::new(width / 2, tint) }
    }

    /// From pixels as `0xRRGGBB`.
    pub fn new(width: usize, pixels: &[u32]) -> Self {
        let image = Image::new(width, pixels.len() / width, pixels.to_vec());
        Self::join(width, vec![planes(&image)])
    }

    pub fn read(bytes: &[u8]) -> windows::core::Result<Self> {
        let (width, parts) = strips(bytes, planes)?;
        Ok(Self::join(width, parts))
    }

    pub fn decode(bytes: &[u8]) -> windows::core::Result<Self> {
        let image = image::decode(bytes)?;
        Ok(Self::join(image.width, vec![planes(&image)]))
    }

    pub fn smaller(self) -> Self {
        Self { light: Veil(self.light.0.smaller()), tint: self.tint.smaller() }
    }

    pub fn width(&self) -> usize {
        self.light.width()
    }

    /// The color as it is stored, from 0 to 1.
    #[inline(always)]
    pub fn stored(&self, u: F8, v: F8, lod: f32) -> P8 {
        let light = self.light.at(u, v, lod) * 255.0;
        let level = self.tint.level(lod - 1.0);
        let at = Plane::<2>::corners(level, u, v);
        let [blue, red] = Plane::<2>::pair(level, &at).map(|part| part - 128.0);
        let share = 1.0 / 255.0;
        p8(
            ((light + red * 1.402) * share).unit(),
            ((light - blue * 0.344 - red * 0.714) * share).unit(),
            ((light + blue * 1.772) * share).unit(),
        )
    }

    /// Only the light, and how it grows to the east and to the north.
    #[inline(always)]
    pub fn slope(&self, u: F8, v: F8, lod: f32) -> (F8, F8, F8) {
        self.light.slope(u, v, lod)
    }
}

/// Clouds, waves and dust: a piece of chance that fits to itself on all sides, from 0 to 1.
pub struct Noise(Veil);

impl Noise {
    const SIZE: usize = 512;

    pub fn new() -> Self {
        let mut pixels = vec![0.0f32; Self::SIZE * Self::SIZE];
        let mut strength = 0.5;
        for octave in 0..7 {
            let cells = 8usize << octave;
            let step = Self::SIZE / cells;
            let corner = |x: usize, y: usize| {
                let mut value = ((x % cells) as u32)
                    .wrapping_mul(0x9E37_79B1)
                    .wrapping_add(((y % cells) as u32).wrapping_mul(0x85EB_CA77))
                    .wrapping_add(octave * 0x27D4_EB2F);
                value = (value ^ (value >> 15)).wrapping_mul(0x2C1B_3C6D);
                value = (value ^ (value >> 12)).wrapping_mul(0x297A_2D39);
                (value ^ (value >> 15)) as f32 / u32::MAX as f32
            };
            let ease = |at: f32| at * at * (3.0 - 2.0 * at);
            let grid: Vec<f32> =
                (0..cells * cells).map(|index| corner(index % cells, index / cells)).collect();
            for (index, pixel) in pixels.iter_mut().enumerate() {
                let (x, y) = (index % Self::SIZE, index / Self::SIZE);
                let (left, top) = (x / step, y / step);
                let (right, below) = ((left + 1) % cells, (top + 1) % cells);
                let across = ease((x % step) as f32 / step as f32);
                let down = ease((y % step) as f32 / step as f32);
                let line = |row: usize| {
                    let (a, b) = (grid[row * cells + left], grid[row * cells + right]);
                    a + (b - a) * across
                };
                *pixel += (line(top) + (line(below) - line(top)) * down) * strength;
            }
            strength *= 0.56;
        }
        let (low, high) =
            pixels.iter().fold((f32::MAX, f32::MIN), |(low, high), p| (low.min(*p), high.max(*p)));
        let pixels = pixels.iter().map(|p| ((p - low) / (high - low) * 255.0) as u8).collect();
        Self(Veil::new(Self::SIZE, pixels))
    }

    /// Repeats after 1 in both directions.
    #[inline(always)]
    pub fn at(&self, x: F8, y: F8, lod: f32) -> F8 {
        let y = y - y.floor();
        self.0.at(x - x.floor(), y, lod)
    }

    /// How many of its pixels there are for a length of 1.
    pub const fn size() -> f32 {
        Self::SIZE as f32
    }
}

/// The rings of a planet from the inside to the outside. Sums make the mean over any width cheap.
pub struct Ring {
    /// In radii of the planet.
    pub inner: f32,
    pub outer: f32,
    /// Color times cover, and cover.
    sums: Vec<[f32; 4]>,
}

impl Ring {
    pub fn new(inner: f32, outer: f32, steps: impl Iterator<Item = [f32; 4]>) -> Self {
        let mut sums = vec![[0.0f32; 4]];
        let mut sum = [0.0f32; 4];
        for [red, green, blue, cover] in steps {
            let more = [red * cover, green * cover, blue * cover, cover];
            sum = std::array::from_fn(|index| sum[index] + more[index]);
            sums.push(sum);
        }
        Self { inner, outer, sums }
    }

    /// Colors in linear light.
    pub fn decode(inner: f32, outer: f32, bytes: &[u8]) -> windows::core::Result<Self> {
        let image = image::decode(bytes)?;
        let steps = image.pixels[..image.width].iter().map(|pixel| {
            let cover = (pixel >> 24) as f32 / 255.0;
            // The picture has its cover in the colors already.
            let [red, green, blue] =
                channels(*pixel).map(|value| (value / 255.0 / cover.max(0.02)).min(1.0).powi(2));
            [red, green, blue, cover]
        });
        Ok(Self::new(inner, outer, steps))
    }

    /// Color times cover, and cover, around distances from the middle.
    #[inline(always)]
    pub fn at(&self, distance: F8, width: F8) -> (P8, F8) {
        let count = (self.sums.len() - 1) as f32;
        let scale = count / (self.outer - self.inner);
        let half = (width * (0.5 * scale)).max(0.5);
        let middle = (distance - self.inner) * scale;
        let (from, to) = ((middle - half).clamp(0.0, count), (middle + half).clamp(0.0, count));
        let (from, to) = (from.array(), to.array());
        let sum = |at: f32| {
            let index = (at as usize).min(self.sums.len() - 2);
            Four::between(&self.sums[index], &self.sums[index + 1], at - index as f32)
        };
        let sums = Four::turned(std::array::from_fn(|lane| sum(to[lane]).less(sum(from[lane]))));
        let share = f8(0.5) / half;
        let [red, green, blue, cover] = sums.map(|sum| sum * share);
        (p8(red, green, blue), cover)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_go_around() {
        let pixels = (0..64 * 32).map(|index| (index % 64) * 4).collect::<Vec<u32>>();
        let map = Veil::new(64, pixels.iter().map(|value| *value as u8).collect());
        assert_eq!(map.0.levels.len(), 3);
        let at = |u: f32, v: f32, lod: f32| map.at(f8(u), f8(v), lod).array()[0];
        // Between the last and the first column.
        assert!((at(0.0, 0.5, 0.0) - 31.5 * 4.0 / 255.0).abs() < 0.02);
        assert!((at(1.25, 0.5, 0.0) - at(0.25, 0.5, 0.0)).abs() < 1e-3);
        assert!((at(-0.75, 0.5, 0.0) - at(0.25, 0.5, 0.0)).abs() < 1e-3);
        let _ = (at(0.999_999_94, 1.0, 9.0), at(-1e-9, 0.0, 0.0));
        let (_, east, north) = map.slope(f8(0.4), f8(0.5), 0.0);
        assert!((east.array()[0] - 4.0 / 255.0).abs() < 1e-4 && north.array()[0].abs() < 1e-6);
    }

    #[test]
    fn colors_survive() {
        let map = Chart::new(32, &[0x00c8_7832; 32 * 16]);
        let color = map.stored(f8(0.3), f8(0.6), 0.0);
        for (part, wanted) in [(color.x, 200.0), (color.y, 120.0), (color.z, 50.0)] {
            assert!(
                (part.array()[2] * 255.0 - wanted).abs() < 2.5,
                "{} {wanted}",
                part.array()[2] * 255.0
            );
        }
    }

    #[test]
    fn rings_have_an_even_mean() {
        let ring = Ring::new(1.0, 2.0, (0..100).map(|step| [1.0, 0.5, 0.0, f32::from(step >= 50)]));
        let cover = |distance: f32, width: f32| ring.at(f8(distance), f8(width)).1.array()[1];
        assert_eq!(cover(1.2, 0.0), 0.0);
        assert!((cover(1.8, 0.1) - 1.0).abs() < 1e-3);
        assert!((cover(1.5, 0.8) - 0.5).abs() < 1e-3);
        assert_eq!(cover(3.0, 0.1), 0.0);
    }

    #[test]
    fn chance_fits_to_itself() {
        let noise = Noise::new();
        let at = |x: f32, y: f32| noise.at(f8(x), f8(y), 0.0).array()[0];
        for step in 0..50 {
            let along = step as f32 / 50.0;
            assert!((at(0.999_5, along) - at(0.000_5, along)).abs() < 0.08);
            assert!((at(along, 1.3) - at(along, 0.3)).abs() < 1e-2);
        }
    }

    #[test]
    fn broken_files_are_errors() {
        assert!(Chart::read(&[]).is_err());
        assert!(Chart::read(&[1, 0, 0, 0, 64, 0, 0, 0, 32, 0, 0, 0, 255, 0, 0, 0, 1]).is_err());
    }
}
