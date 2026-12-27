//! The body of the space station: the model of NASA, made small. See `assets/SOURCES.md`.
//!
//! The files come from a program that is not part of this one. It has left out what nobody can see from
//! outside, joined triangles whose shape differs by less than 5 centimeters, and worked out how open to
//! the sky each corner is. In meters: x to starboard, y the way it flies, z up and away from the Earth.

use std::ops::Range;

use rs_ui::image::{self, Image};

use crate::{
    math::{V3, log2, v3},
    texture::strips,
};

/// A square piece of the sheet with all textures.
#[derive(Debug, Clone, Copy)]
pub struct Tile {
    pub at: (u32, u32),
    pub size: u32,
    /// White fabric without a picture: only its folds, laid on from three sides.
    pub is_fabric: bool,
}

/// Something that turns.
#[derive(Debug, Clone, Copy, Default)]
pub struct Joint {
    pub at: V3,
    /// Of a wing: whether its cells look to starboard, 1 or -1.
    pub front: f32,
}

/// Triangles of one tile that move together.
#[derive(Debug, Clone)]
pub struct Run {
    pub joint: usize,
    pub tile: usize,
    /// Has holes.
    pub is_cut: bool,
    /// Can be seen from behind.
    pub is_open: bool,
    pub triangles: Range<usize>,
    pub corners: Range<usize>,
}

/// The station in one precision.
pub struct Mesh {
    pub places: Vec<V3>,
    /// Outward, times 127, and how open it is.
    pub normals: Vec<[i8; 4]>,
    /// Places in the tile, times 8192.
    pub maps: Vec<[i16; 2]>,
    pub triangles: Vec<[u32; 3]>,
    pub runs: Vec<Run>,
    /// For each triangle, which run it belongs to.
    pub run_of: Vec<u8>,
    /// The pixels of the texture for a meter, as a power of two times 16.
    pub fine: Vec<u8>,
    /// The mean color of each triangle, as it is stored. Only the smallest one has that.
    pub colors: Vec<[u8; 3]>,
}

pub struct Hull {
    pub tiles: Vec<Tile>,
    pub joints: Vec<Joint>,
    pub mesh: Mesh,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (own, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(own)
    }

    fn word(&mut self) -> Option<usize> {
        let part = self.take(4)?;
        Some(u32::from_le_bytes([part[0], part[1], part[2], part[3]]) as usize)
    }

    fn number(&mut self) -> Option<f32> {
        self.word().map(|bits| f32::from_bits(bits as u32))
    }

    /// Numbers of 16 bits: first all low bytes, then all high ones, each as the step from the last.
    fn steps<const PARTS: usize>(&mut self, count: usize) -> Option<Vec<[u16; PARTS]>> {
        let low = self.take(count * PARTS)?;
        let high = self.take(count * PARTS)?;
        let mut last = [0u16; PARTS];
        let numbers = (0..count).map(|index| {
            for (part, last) in last.iter_mut().enumerate() {
                let at = part * count + index;
                let step = u16::from_le_bytes([low[at], high[at]]);
                *last = last.wrapping_add((step >> 1) ^ (step & 1).wrapping_neg());
            }
            last
        });
        Some(numbers.collect())
    }

    fn mesh(&mut self, tiles: &[Tile], has_colors: bool) -> Option<Mesh> {
        const LOW: V3 = v3(-56.0, -42.0, -26.0);
        const STEP: f32 = 112.0 / 65535.0;
        let (corners, count) = (self.word()?, self.word()?);
        let (parts, length) = (self.word()?, self.word()?);
        let mut runs = Vec::with_capacity(parts);
        let mut start = 0;
        for _ in 0..parts {
            let head = self.take(4)?;
            let end = start + self.word()?;
            runs.push(Run {
                joint: usize::from(head[0]).min(12),
                tile: usize::from(head[1]).min(tiles.len() - 1),
                is_cut: head[2] & 2 != 0,
                is_open: head[2] & 1 != 0,
                triangles: start..end,
                corners: 0..0,
            });
            start = end;
        }
        if start != count || parts > 255 {
            return None;
        }
        let place = |[x, y, z]: [u16; 3]| {
            LOW + v3(f32::from(x) * STEP, f32::from(y) * STEP, f32::from(z) * STEP)
        };
        let places: Vec<V3> = self.steps::<3>(corners)?.into_iter().map(place).collect();
        let sides = self.take(corners * 2)?;
        let maps = self.steps::<2>(corners)?;
        let open = self.take(corners)?;
        let normals = (0..corners).map(|index| {
            // Folded out of an octahedron.
            let part = |at: usize| (f32::from(sides[at]) - 128.0) / 127.0;
            let (x, y) = (part(index), part(corners + index));
            let z = 1.0 - x.abs() - y.abs();
            let fold = (-z).max(0.0);
            let n = v3(x - fold.copysign(x), y - fold.copysign(y), z).unit() * 127.0;
            [n.x as i8, n.y as i8, n.z as i8, (open[index] >> 1) as i8]
        });
        let normals = normals.collect();
        // Each number says how far a corner is behind the first one that was not used before.
        let mut bytes = self.take(length)?.iter();
        let mut next = 0u32;
        let mut corner = || -> Option<u32> {
            let (mut back, mut shift) = (0u32, 0);
            loop {
                let byte = *bytes.next()?;
                back |= u32::from(byte & 127) << shift;
                shift += 7;
                if byte < 128 {
                    break;
                }
                if shift > 28 {
                    return None;
                }
            }
            let index = next.checked_sub(back)?;
            next += u32::from(back == 0);
            Some(index).filter(|index| (*index as usize) < corners)
        };
        let triangles: Option<Vec<[u32; 3]>> =
            (0..count).map(|_| Some([corner()?, corner()?, corner()?])).collect();
        let triangles = triangles?;
        let mut run_of = Vec::with_capacity(count);
        for (index, run) in runs.iter_mut().enumerate() {
            let own = triangles[run.triangles.clone()].as_flattened();
            let (low, high) =
                own.iter().fold((u32::MAX, 0), |(low, high), at| (low.min(*at), high.max(*at + 1)));
            run.corners = low.min(high) as usize..high as usize;
            run_of.resize(run.triangles.end, index as u8);
        }
        let maps: Vec<[i16; 2]> =
            maps.into_iter().map(|pair| pair.map(|part| part as i16)).collect();
        let fine = triangles.iter().zip(&run_of).map(|(corners, run)| {
            let tile = tiles[runs[usize::from(*run)].tile];
            let [a, b, c] = corners.map(|at| places[at as usize]);
            let area = (b - a).cross(c - a).length().max(1e-6);
            let [ma, mb, mc] =
                corners.map(|at| maps[at as usize].map(|part| f32::from(part) / 8192.0));
            let (p, q) = ([mb[0] - ma[0], mb[1] - ma[1]], [mc[0] - ma[0], mc[1] - ma[1]]);
            let turns = if tile.is_fabric {
                FABRIC * FABRIC
            } else {
                (p[0] * q[1] - p[1] * q[0]).abs() / area
            };
            (log2((turns.sqrt() * tile.size as f32).max(1.0)) * 16.0) as u8
        });
        let fine = fine.collect();
        let colors = if has_colors {
            let bytes = self.take(count * 3)?;
            (0..count).map(|at| [bytes[at], bytes[count + at], bytes[2 * count + at]]).collect()
        } else {
            Vec::new()
        };
        Some(Mesh { places, normals, maps, triangles, runs, run_of, fine, colors })
    }
}

/// How often the folds of the fabric are repeated in a meter.
pub const FABRIC: f32 = 0.55;

fn broken() -> windows::core::Error {
    windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG)
}

/// The bytes that are kept as the pixels of a picture, because Windows can unpack those.
fn unpack(file: &[u8]) -> windows::core::Result<Vec<u8>> {
    let image = image::decode(file)?;
    let bytes = image.pixels.iter().flat_map(|pixel| {
        let [_, red, green, blue] = pixel.to_be_bytes();
        [red, green, blue]
    });
    let bytes: Vec<u8> = bytes.collect();
    let length = Reader(&bytes).word().ok_or_else(broken)?;
    bytes.get(4..4 + length).map(<[u8]>::to_vec).ok_or_else(broken)
}

impl Hull {
    /// A few triangles, each in one color, for when it is far away.
    pub fn small() -> windows::core::Result<Self> {
        let bytes = unpack(include_bytes!("../assets/station-small.png"))?;
        Self::parse(&bytes).ok_or_else(broken)
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader(bytes);
        let (count, joints) = (reader.word()?, reader.word()?);
        let tiles: Option<Vec<Tile>> = (0..count)
            .map(|_| {
                let part = reader.take(8)?;
                let word = |at: usize| u32::from(u16::from_le_bytes([part[at], part[at + 1]]));
                let tile = Tile { at: (word(0), word(2)), size: word(4), is_fabric: part[6] != 0 };
                Some(tile).filter(|tile| tile.size.is_power_of_two())
            })
            .collect();
        let joints: Option<Vec<Joint>> = (0..joints)
            .map(|_| {
                let at = v3(reader.number()?, reader.number()?, reader.number()?);
                let part = reader.take(4)?;
                Some(Joint { at, front: f32::from(part[0] as i8) })
            })
            .collect();
        let (tiles, joints) = (tiles?, joints.filter(|joints| joints.len() == 13)?);
        let mesh = reader.mesh(&tiles, true)?;
        Some(Self { tiles, joints, mesh })
    }

    /// The precise one, for the same tiles and joints.
    pub fn large(&self) -> windows::core::Result<Mesh> {
        let bytes = unpack(include_bytes!("../assets/station.png"))?;
        Reader(&bytes).mesh(&self.tiles, false).ok_or_else(broken)
    }
}

/// Three numbers in 16 bits, in all sizes.
struct Layer {
    width: usize,
    levels: Vec<Vec<u16>>,
}

/// Spreads the three numbers, so that all of them can be multiplied at once.
#[inline(always)]
fn spread(packed: u16, bits: (u32, u32)) -> u64 {
    let packed = u64::from(packed);
    let (low, middle) = bits;
    (packed >> (low + middle)) << 42
        | (packed >> low & ((1 << middle) - 1)) << 21
        | packed & ((1 << low) - 1)
}

impl Layer {
    fn new(width: usize, first: Vec<u16>, bits: (u32, u32)) -> Self {
        let mut levels = vec![first];
        // Tiles are at least 64 pixels wide.
        for level in 0..5 {
            let wide = width >> level;
            let small = levels[level]
                .chunks_exact(2 * wide)
                .flat_map(|rows| {
                    let (upper, lower) = rows.split_at(wide);
                    upper.as_chunks::<2>().0.iter().zip(lower.as_chunks::<2>().0).map(
                        move |([a, b], [c, d])| {
                            let sum =
                                [a, b, c, d].map(|part| spread(*part, bits)).iter().sum::<u64>()
                                    + (2 << 42 | 2 << 21 | 2);
                            let part = |shift: u32| (sum >> (shift + 2)) & 0x3f;
                            (part(42) << (bits.0 + bits.1) | part(21) << bits.0 | part(0)) as u16
                        },
                    )
                })
                .collect();
            levels.push(small);
        }
        Self { width, levels }
    }

    /// Between four pixels of a tile, times 256.
    #[inline(always)]
    fn at(
        &self,
        tile: (usize, usize, usize),
        level: usize,
        u: f32,
        v: f32,
        bits: (u32, u32),
    ) -> [f32; 3] {
        let (left, top, size) = (tile.0 >> level, tile.1 >> level, tile.2 >> level);
        let wide = self.width >> level;
        // More than any tile is repeated, so that nothing is below 0.
        let (x, y) = ((u + 8.0) * size as f32 - 0.5, (v + 8.0) * size as f32 - 0.5);
        let (column, row) = (x as usize, y as usize);
        let across = ((x - column as f32) * 16.0) as u64;
        let down = ((y - row as f32) * 16.0) as u64;
        let mask = size - 1;
        let (x0, x1) = (left + (column & mask), left + ((column + 1) & mask));
        let (y0, y1) = ((top + (row & mask)) * wide, (top + ((row + 1) & mask)) * wide);
        let pixels = &self.levels[level];
        let pixel = |at: usize| spread(pixels.get(at).copied().unwrap_or_default(), bits);
        let sum = (pixel(y0 + x0) * (16 - across) + pixel(y0 + x1) * across) * (16 - down)
            + (pixel(y1 + x0) * (16 - across) + pixel(y1 + x1) * across) * down;
        [(sum >> 42) as f32, (sum >> 21 & 0x1f_ffff) as f32, (sum & 0x1f_ffff) as f32]
    }
}

/// What the station is covered with.
pub struct Skin {
    /// Red, green and blue.
    colors: Layer,
    /// Where the surface leans, and how much of a metal it is. Half as fine.
    surface: Layer,
    /// Where there are holes. Half as fine.
    cover: Vec<Vec<u8>>,
}

const COLOR: (u32, u32) = (5, 6);
const SURFACE: (u32, u32) = (4, 6);

/// Uneven by less than one step, or 32 steps of a color would be seen.
fn uneven(index: usize, width: usize) -> f32 {
    const ORDER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
    let (x, y) = (index % width, index / width);
    (f32::from(ORDER[(y % 4) * 4 + x % 4]) + 0.5) / 16.0
}

impl Skin {
    /// Needs COM.
    pub fn load() -> windows::core::Result<Self> {
        let colors = |image: &Image| -> Vec<u16> {
            let pixel = |(index, pixel): (usize, &u32)| {
                let more = uneven(index, image.width);
                let part = |shift: u32, most: f32| {
                    ((pixel >> shift & 0xff) as f32 * (most / 255.0) + more).min(most) as u16
                };
                part(16, 31.0) << 11 | part(8, 63.0) << 5 | part(0, 31.0)
            };
            image.pixels.iter().enumerate().map(pixel).collect()
        };
        let gray = |image: &Image| -> Vec<u8> {
            image.pixels.iter().map(|pixel| (pixel >> 8) as u8).collect()
        };
        let (width, parts) = strips(include_bytes!("../assets/station-color.map"), colors)?;
        let colors = Layer::new(width, parts.concat(), COLOR);
        let (half, parts) = strips(include_bytes!("../assets/station-surface.map"), gray)?;
        let planes = parts.concat();
        let (across, rest) = planes.split_at(planes.len() / 3);
        let (down, metal) = rest.split_at(rest.len() / 2);
        let surface = across.iter().zip(down).zip(metal).enumerate();
        let surface = surface.map(|(index, ((across, down), metal))| {
            let more = uneven(index, half);
            let part =
                |value: u8, most: f32| (f32::from(value) * (most / 255.0) + more).min(most) as u16;
            part(*across, 63.0) << 10 | part(*down, 63.0) << 4 | part(*metal, 15.0)
        });
        let surface = Layer::new(half, surface.collect(), SURFACE);
        let half = |fine: &[u8], wide: usize| -> Vec<u8> {
            let small = fine.chunks_exact(2 * wide).flat_map(|rows| {
                let (upper, lower) = rows.split_at(wide);
                upper.as_chunks::<2>().0.iter().zip(lower.as_chunks::<2>().0).map(|(a, b)| {
                    let sum = a.iter().chain(b).map(|part| u32::from(*part)).sum::<u32>();
                    ((sum + 2) / 4) as u8
                })
            });
            small.collect()
        };
        let smaller = |image: &Image| half(&gray(image), image.width);
        let (_, parts) = strips(include_bytes!("../assets/station-alpha.map"), smaller)?;
        let mut cover = vec![parts.concat()];
        for level in 1..5 {
            cover.push(half(&cover[level - 1], width >> level));
        }
        Ok(Self { colors, surface, cover })
    }

    fn tile(tile: &Tile, half: usize) -> (usize, usize, usize) {
        (tile.at.0 as usize / half, tile.at.1 as usize / half, tile.size as usize / half)
    }

    /// The color in linear light.
    #[inline(always)]
    pub fn color(&self, tile: &Tile, u: f32, v: f32, lod: f32) -> V3 {
        let level = (lod.max(0.0) as usize).min(5);
        let [red, green, blue] = self.colors.at(Self::tile(tile, 1), level, u, v, COLOR);
        let (red, green, blue) =
            (red / (31.0 * 256.0), green / (63.0 * 256.0), blue / (31.0 * 256.0));
        v3(red * red, green * green, blue * blue)
    }

    /// How far it leans along the texture, and how much of a metal it is.
    #[inline(always)]
    pub fn surface(&self, tile: &Tile, u: f32, v: f32, lod: f32) -> (f32, f32, f32) {
        let level = ((lod - 1.0).max(0.0) as usize).min(5);
        let [across, down, metal] = self.surface.at(Self::tile(tile, 2), level, u, v, SURFACE);
        let lean = |value: f32| value / (31.5 * 256.0) - 1.0;
        (lean(across), lean(down), metal / (15.0 * 256.0))
    }

    /// From 0 for a hole to 255.
    #[inline(always)]
    pub fn cover(&self, tile: &Tile, u: f32, v: f32, lod: f32) -> u8 {
        let level = (lod.max(1.0) as usize).min(5);
        let (left, top, size) = Self::tile(tile, 1 << level);
        let mask = size - 1;
        let x = left + (((u + 8.0) * size as f32) as usize & mask);
        let y = top + (((v + 8.0) * size as f32) as usize & mask);
        let row = y * (self.colors.width >> level);
        self.cover[level - 1].get(row + x).copied().unwrap_or(255)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_stay_apart() {
        for packed in [0u16, 0xffff, 0x1234, 0x07e0] {
            let wide = spread(packed, COLOR);
            let back = (wide >> 42) << 11 | (wide >> 21 & 0x3f) << 5 | wide & 0x1f;
            assert_eq!(back as u16, packed);
        }
        let layer = Layer::new(64, vec![0x07e0; 64 * 64], COLOR);
        assert_eq!(layer.levels.len(), 6);
        assert_eq!(layer.at((0, 0, 64), 2, 0.3, -0.9, COLOR), [0.0, 63.0 * 256.0, 0.0]);
    }

    #[test]
    fn a_broken_file_is_refused() {
        assert!(Hull::parse(&[]).is_none());
        assert!(Hull::parse(&[255; 64]).is_none());
        assert!(unpack(&[1, 2, 3]).is_err());
    }
}
