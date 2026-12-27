//! Draws the International Space Station.
//!
//! First every triangle is put into rows of points finer than the picture, where the nearest one stays.
//! Then each pixel gets the light of the triangles that are left in it: sunlight with the shadows that
//! the parts throw on each other, the light of the Earth from below, and what shiny parts mirror. The
//! large wings and their joints turn until they face the Sun, as the real ones do.

use std::{
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use crate::{
    draw::{Eye, Sprite},
    hull::{FABRIC, Hull, Mesh, Skin},
    math::{Axes, V3, mix, smooth, v3},
};

/// How wide the whole thing is, in meters.
pub const SPAN: f32 = 109.0;

/// What is needed to draw it.
pub struct Station {
    hull: Hull,
    /// The one that is worth a closer look, and what it is covered with.
    large: Option<(Mesh, Skin)>,
    /// The shadows of the last time, which stay right for some seconds.
    shadows: Mutex<Option<Shadows>>,
}

/// Turns and moves.
#[derive(Debug, Clone, Copy)]
struct Motion {
    x: V3,
    y: V3,
    z: V3,
    by: V3,
}

impl Motion {
    const NONE: Self = Self {
        x: v3(1.0, 0.0, 0.0),
        y: v3(0.0, 1.0, 0.0),
        z: v3(0.0, 0.0, 1.0),
        by: v3(0.0, 0.0, 0.0),
    };

    /// Around an axis of length 1 through a point.
    fn around(at: V3, axis: V3, angle: f32) -> Self {
        let [x, y, z] = [Self::NONE.x, Self::NONE.y, Self::NONE.z].map(|v| v.turned(axis, angle));
        Self { x, y, z, by: at - (x * at.x + y * at.y + z * at.z) }
    }

    #[inline(always)]
    fn turn(&self, v: V3) -> V3 {
        self.x * v.x + self.y * v.y + self.z * v.z
    }

    #[inline(always)]
    fn of(&self, v: V3) -> V3 {
        self.turn(v) + self.by
    }

    /// First the other, then this.
    fn after(&self, other: &Self) -> Self {
        Self {
            x: self.turn(other.x),
            y: self.turn(other.y),
            z: self.turn(other.z),
            by: self.of(other.by),
        }
    }
}

/// Where each part of the station is when the Sun stands there.
fn motions(hull: &Hull, sun: V3) -> [Motion; 13] {
    const TRUSS: V3 = v3(1.0, 0.0, 0.0);
    const MAST: V3 = v3(0.0, 1.0, 0.0);
    let mut motions = [Motion::NONE; 13];
    // The truss turns until the masts are at a right angle to the Sun, and each mast does the rest.
    let level = TRUSS.cross(sun);
    if level.length() < 0.02 {
        return motions;
    }
    let level = level.unit();
    let tilt = level.z.atan2(level.y);
    let seen = sun.turned(TRUSS, -tilt);
    for (index, joint) in hull.joints.iter().enumerate().skip(1).take(10) {
        let side = if joint.at.x < 0.0 { 1 } else { 2 };
        let whole = Motion::around(hull.joints[side].at, TRUSS, tilt);
        motions[index] = if index <= 2 {
            whole
        } else {
            // From where its cells look to the Sun, around the mast.
            let front = if joint.front == 0.0 { 1.0 } else { joint.front };
            let angle = (-seen.z * front).atan2(seen.x * front);
            whole.after(&Motion::around(joint.at, MAST, angle))
        };
    }
    motions
}

/// How far everything is from the Sun, seen from there.
struct Shadows {
    sun: V3,
    /// From the station into the picture, and toward the Sun.
    across: V3,
    down: V3,
    /// In steps of `STEP`, so that they need half the memory.
    depths: Vec<u16>,
    made: Instant,
}

impl Shadows {
    const SIZE: usize = 2048;
    /// Meters for half of it.
    const HALF: f32 = 66.0;
    const FINE: f32 = Self::SIZE as f32 / (2.0 * Self::HALF);
    /// Two millimeters. Nothing is farther from the middle than the 65 meters that fit.
    const STEP: f32 = 65.0 / 32_767.0;

    fn new(mesh: &Mesh, motions: &[Motion; 13], sun: V3, threads: usize) -> Self {
        let across = sun.aside();
        let down = sun.cross(across);
        let mut points = vec![V3::default(); mesh.places.len()];
        for run in &mesh.runs {
            let motion = &motions[run.joint];
            let own = &mesh.places[run.corners.clone()];
            for (point, place) in points[run.corners.clone()].iter_mut().zip(own) {
                let at = motion.of(*place);
                let place = |v: V3| (at.dot(v) + Self::HALF) * Self::FINE;
                *point = v3(place(across), place(down), at.dot(sun) / Self::STEP + 32_768.0);
            }
        }
        const LINES: usize = 128;
        let mut depths = vec![0u16; Self::SIZE * Self::SIZE];
        let bands = Mutex::new(depths.chunks_mut(LINES * Self::SIZE).enumerate());
        let work = || {
            loop {
                let next = bands.lock().unwrap_or_else(PoisonError::into_inner).next();
                let Some((band, part)) = next else { return };
                let first = band * LINES;
                for run in &mesh.runs {
                    // Holes let the light through, and most of what has some is a net.
                    if run.is_cut {
                        continue;
                    }
                    for corners in &mesh.triangles[run.triangles.clone()] {
                        let [a, b, c] = corners.map(|at| points[at as usize]);
                        cover([a, b, c], first, LINES, Self::SIZE, |x, y, wa, wb, wc| {
                            let depth = (a.z * wa + b.z * wb + c.z * wc) as u16;
                            let old = &mut part[y * Self::SIZE + x];
                            *old = depth.max(*old);
                        });
                    }
                }
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..threads {
                scope.spawn(work);
            }
            work();
        });
        Self { sun, across, down, depths, made: Instant::now() }
    }

    /// How much of the Sun reaches a point, from 0 to 1.
    #[inline(always)]
    fn light(&self, at: V3) -> f32 {
        let place = |v: V3| (at.dot(v) + Self::HALF) * Self::FINE - 0.5;
        let (x, y) = (place(self.across), place(self.down));
        let depth = (at.dot(self.sun) / Self::STEP + 32_768.0) as u16;
        let (column, row) = (x as usize, y as usize);
        if x < 1.0 || y < 1.0 || column + 2 >= Self::SIZE || row + 2 >= Self::SIZE {
            return 1.0;
        }
        let (across, down) = (x - column as f32, y - row as f32);
        // Soft over three points each way.
        let mut sum = 0.0;
        for (line, high) in [(row - 1, 1.0 - down), (row, 1.0), (row + 1, down)] {
            let start = line * Self::SIZE + column - 1;
            if let Some([a, b, c]) = self.depths.get(start..start + 3) {
                let free = |other: u16| f32::from(u8::from(other <= depth));
                sum += (free(*a) * (1.0 - across) + free(*b) + free(*c) * across) * high;
            }
        }
        sum * 0.25
    }
}

/// Whether a triangle shows its back. Down is where y grows.
#[inline(always)]
fn is_behind(a: V3, b: V3, c: V3) -> bool {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x) >= 0.0
}

/// Calls `point` for every point of a triangle in some rows, with the share of each corner.
#[inline(always)]
fn cover(
    [a, b, c]: [V3; 3],
    first: usize,
    lines: usize,
    width: usize,
    mut point: impl FnMut(usize, usize, f32, f32, f32),
) {
    let least = |p: f32, q: f32, r: f32| p.min(q).min(r);
    let most = |p: f32, q: f32, r: f32| p.max(q).max(r);
    let top = (least(a.y, b.y, c.y) - 0.5).ceil().max(first as f32);
    let bottom = (most(a.y, b.y, c.y) - 0.5).floor().min((first + lines) as f32 - 1.0);
    let left = (least(a.x, b.x, c.x) - 0.5).ceil().max(0.0);
    let right = (most(a.x, b.x, c.x) - 0.5).floor().min(width as f32 - 1.0);
    // Most of the small ones lie between the points.
    if bottom < top || right < left {
        return;
    }
    let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    if area.abs() < 1e-6 {
        return;
    }
    let share = 1.0 / area;
    let (step_a, step_b) = ((b.y - c.y) * share, (c.y - a.y) * share);
    for y in top as usize..=bottom as usize {
        let py = y as f32 + 0.5;
        let first_a = ((b.x - 0.5) * (c.y - py) - (b.y - py) * (c.x - 0.5)) * share;
        let first_b = ((c.x - 0.5) * (a.y - py) - (c.y - py) * (a.x - 0.5)) * share;
        let (mut from, mut to) = (left, right);
        if right - left > 6.0 {
            // Each share changes evenly along the row, so its part of the row can be solved for.
            for (first, step) in
                [(first_a, step_a), (first_b, step_b), (1.0 - first_a - first_b, -step_a - step_b)]
            {
                if step > 1e-9 {
                    from = from.max((-first / step).floor());
                } else if step < -1e-9 {
                    to = to.min((-first / step).ceil());
                }
            }
        }
        let mut x = from;
        while x <= to {
            let (wa, wb) = (first_a + step_a * x, first_b + step_b * x);
            let wc = 1.0 - wa - wb;
            if wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
                point(x as usize, y - first, wa, wb, wc);
            }
            x += 1.0;
        }
    }
}

/// How the station is seen and lit.
#[derive(Clone, Copy)]
pub struct Sight<'a> {
    pub eye: &'a Eye,
    /// Of the picture, in pixels.
    pub size: (usize, usize),
    /// Its middle, seen from the eye, and how wide it is there.
    pub at: V3,
    pub span: f32,
    pub axes: &'a Axes,
    /// The direction to the Sun.
    pub sun: V3,
    /// 0 in the shadow of the Earth.
    pub day: f32,
    /// Toward the Moon, as long as it is bright.
    pub moon: V3,
    /// Points for a pixel each way.
    pub fine: usize,
}

/// What is the same for the whole picture.
struct Scene<'a> {
    mesh: &'a Mesh,
    hull: &'a Hull,
    skin: Option<&'a Skin>,
    motions: [Motion; 13],
    shadows: Option<&'a Shadows>,
    /// In the directions of the station.
    sun: V3,
    eye: V3,
    /// Of the Sun, and of the Earth below.
    sunlight: V3,
    earthlight: V3,
    /// 1 in the shadow of the Earth.
    night: f32,
    /// What is added to `Mesh::fine` for the size of the texture.
    lod: f32,
}

impl Station {
    /// Only what is needed from far away. Needs COM.
    pub fn small() -> windows::core::Result<Self> {
        Ok(Self { hull: Hull::small()?, large: None, shadows: Mutex::new(None) })
    }

    /// Needs COM.
    pub fn load() -> windows::core::Result<Self> {
        let hull = Hull::small()?;
        let (mesh, skin) = std::thread::scope(|scope| {
            let skin = scope.spawn(Skin::load);
            let mesh = hull.large();
            (mesh, skin.join().unwrap_or_else(|_| Err(windows::core::Error::empty())))
        });
        Ok(Self { large: Some((mesh?, skin?)), hull, shadows: Mutex::new(None) })
    }

    pub fn draw(&self, sight: &Sight<'_>, threads: usize) -> Option<Sprite> {
        let Sight { eye, size, at, span, axes, fine, .. } = *sight;
        let scale = span / SPAN;
        let (_, _, depth) = eye.project(at)?;
        if depth < span * 0.45 {
            return None;
        }
        let sun = axes.inward(sight.sun);
        let motions = motions(&self.hull, sun);
        let (mesh, skin) = match &self.large {
            Some((mesh, skin)) if eye.focal * span / depth > 260.0 => (mesh, Some(skin)),
            _ => (&self.hull.mesh, None),
        };
        // The box around it says which part of the picture it needs.
        let (mut low, mut high) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        let mut around = |place: V3| {
            if let Some((x, y, _)) = eye.project(at + axes.outward(place) * scale) {
                low = (low.0.min(x), low.1.min(y));
                high = (high.0.max(x), high.1.max(y));
            }
        };
        let small = &self.hull.mesh;
        for run in &small.runs {
            let own = small.places[run.corners.clone()].iter();
            own.for_each(|place| around(motions[run.joint].of(*place)));
        }
        let left = (low.0 - 3.0).floor().max(0.0) as i32;
        let top = (low.1 - 3.0).floor().max(0.0) as i32;
        let right = (high.0 + 3.0).ceil().min(size.0 as f32) as i32;
        let bottom = (high.1 + 3.0).ceil().min(size.1 as f32) as i32;
        if right <= left || bottom <= top {
            return None;
        }
        let (width, height) = ((right - left) as usize, (bottom - top) as usize);

        // Behind the Earth, the Moon is the brightest light, if it can be seen.
        let day = sight.day;
        let moon = axes.inward(sight.moon);
        let source = if day < 0.03 && moon.z > -0.3 { moon.unit() } else { sun };
        let by_moon = (1.0 - day / 0.03).max(0.0) * moon.length() * smooth(-0.3, -0.1, moon.z);
        let mut shadows = self.shadows.lock().unwrap_or_else(PoisonError::into_inner);
        // They take as long as the rest. When time runs quickly, nobody sees that they are a little late.
        let is_late = |old: &Shadows| {
            let same = old.sun.dot(source);
            same < 0.994 || same < 0.999_996 && old.made.elapsed() > Duration::from_millis(150)
        };
        if skin.is_some() && shadows.as_ref().is_none_or(is_late) {
            *shadows = Some(Shadows::new(mesh, &motions, source, threads));
        }
        let below = smooth(-0.12, 0.45, sun.z);
        let scene = Scene {
            mesh,
            hull: &self.hull,
            skin,
            motions,
            shadows: shadows.as_ref().filter(|_| skin.is_some()),
            sun: source,
            eye: axes.inward(-at) * (1.0 / scale),
            // Red while it goes through the air.
            sunlight: v3(1.0, mix(0.42, 0.97, day), mix(0.16, 0.92, day)) * (3.5 * day)
                + v3(0.50, 0.66, 1.0) * (0.42 * by_moon),
            earthlight: v3(0.44, 0.62, 0.92) * (0.020 + 0.62 * below),
            night: 1.0 - smooth(0.0, 0.5, day),
            lod: (depth / (eye.focal * scale)).log2(),
        };
        // From the station into the finer picture.
        let grid = fine as f32;
        let view = Motion {
            x: axes.inward(eye.right) * (eye.focal * grid * scale),
            y: axes.inward(eye.down) * (eye.focal * grid * scale),
            z: axes.inward(eye.ahead) * scale,
            by: v3(at.dot(eye.right), at.dot(eye.down), 0.0) * (eye.focal * grid)
                + v3(0.0, 0.0, depth),
        };
        let middle = ((eye.middle.0 - left as f32) * grid, (eye.middle.1 - top as f32) * grid);
        let project = |motion: &Motion, place: V3| {
            let v = motion.of(place);
            let near = 1.0 / (view.z.dot(v) + view.by.z).max(1e-6);
            v3(
                middle.0 + (view.x.dot(v) + view.by.x) * near,
                middle.1 + (view.y.dot(v) + view.by.y) * near,
                near,
            )
        };
        let mut pixels = vec![[0.0f32; 4]; width * height];
        let mut points = vec![V3::default(); mesh.places.len()];
        // Everything is done in pieces, and whoever has time takes the next one.
        const PIECE: usize = 4096;
        const LINES: usize = 16;
        let strips = height.div_ceil(LINES);
        let mut pieces = Vec::new();
        let mut rest = points.as_mut_slice();
        let mut start = 0;
        for run in &mesh.runs {
            while start < run.corners.end {
                let count = (run.corners.end - start).min(PIECE);
                let (own, more) = std::mem::take(&mut rest).split_at_mut(count);
                pieces.push((run.joint, start, own));
                (rest, start) = (more, start + count);
            }
        }
        let pieces = Mutex::new(pieces.into_iter());
        together(threads, || {
            while let Some((joint, start, points)) = taken(&pieces) {
                let motion = &scene.motions[joint];
                for (point, place) in points.iter_mut().zip(&mesh.places[start..]) {
                    *point = project(motion, *place);
                }
            }
        });
        // Which triangles touch which rows. Those between all points are gone after this.
        let next = AtomicUsize::new(0);
        let lists = together(threads, || {
            let mut lists = vec![Vec::new(); strips];
            loop {
                let first = next.fetch_add(PIECE, Relaxed);
                let Some(piece) = mesh.triangles.get(first..) else { return lists };
                if piece.is_empty() {
                    return lists;
                }
                for (index, corners) in piece.iter().take(PIECE).enumerate() {
                    let [a, b, c] = corners.map(|at| points[at as usize]);
                    let run = usize::from(mesh.run_of[first + index]);
                    if !mesh.runs[run].is_open && is_behind(a, b, c) {
                        continue;
                    }
                    let top = (a.y.min(b.y).min(c.y) - 0.5).ceil().max(0.0);
                    let bottom = (a.y.max(b.y).max(c.y) - 0.5).floor();
                    let left = (a.x.min(b.x).min(c.x) - 0.5).ceil().max(0.0);
                    let right = (a.x.max(b.x).max(c.x) - 0.5).floor();
                    if bottom < top || right < left {
                        continue;
                    }
                    let from = top as usize / (LINES * fine);
                    let to = bottom as usize / (LINES * fine);
                    for list in lists.iter_mut().take(to + 1).skip(from) {
                        list.push((first + index) as u32);
                    }
                }
            }
        });
        let parts = Mutex::new(pixels.chunks_mut(LINES * width).enumerate());
        together(threads, || {
            let mut rows = Rows::default();
            while let Some((strip, pixels)) = taken(&parts) {
                rows.clear(width * fine, pixels.len() / width * fine);
                for list in &lists {
                    rows.fill(&scene, &points, &list[strip], strip * LINES * fine);
                }
                rows.finish(&scene, &points, pixels, strip * LINES * fine, fine);
            }
        });
        Some(Sprite { left, top, width, pixels })
    }
}

fn taken<T>(pieces: &Mutex<impl Iterator<Item = T>>) -> Option<T> {
    pieces.lock().unwrap_or_else(PoisonError::into_inner).next()
}

/// The same work on several threads, which share it among themselves.
fn together<T: Send>(threads: usize, work: impl Fn() -> T + Sync) -> Vec<T> {
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|_| scope.spawn(&work)).collect();
        let mut done = vec![work()];
        done.extend(others.into_iter().filter_map(|other| other.join().ok()));
        done
    })
}

/// Some rows of points, each with the triangle that is nearest there.
#[derive(Default)]
struct Rows {
    width: usize,
    /// One over the distance, which is even across the picture.
    depths: Vec<f32>,
    /// The number of the triangle and 1, or 0.
    nearest: Vec<u32>,
}

impl Rows {
    fn clear(&mut self, width: usize, height: usize) {
        self.width = width;
        self.depths.clear();
        self.depths.resize(width * height, 0.0);
        self.nearest.clear();
        self.nearest.resize(width * height, 0);
    }

    fn fill(&mut self, scene: &Scene<'_>, points: &[V3], list: &[u32], first: usize) {
        let width = self.width;
        let lines = self.depths.len() / width;
        for index in list {
            let corners = scene.mesh.triangles[*index as usize];
            let [a, b, c] = corners.map(|at| points[at as usize]);
            let run = &scene.mesh.runs[usize::from(scene.mesh.run_of[*index as usize])];
            let holes = scene.skin.filter(|_| run.is_cut);
            let Some(skin) = holes else {
                cover([a, b, c], first, lines, width, |x, y, wa, wb, wc| {
                    let near = a.z * wa + b.z * wb + c.z * wc;
                    let at = y * width + x;
                    if near > self.depths[at] {
                        self.depths[at] = near;
                        self.nearest[at] = index + 1;
                    }
                });
                continue;
            };
            let tile = &scene.hull.tiles[run.tile];
            let maps =
                corners.map(|at| scene.mesh.maps[at as usize].map(|part| f32::from(part) / 8192.0));
            let lod = f32::from(scene.mesh.fine[*index as usize]) / 16.0 + scene.lod - 1.0;
            cover([a, b, c], first, lines, width, |x, y, wa, wb, wc| {
                let (na, nb, nc) = (a.z * wa, b.z * wb, c.z * wc);
                let near = na + nb + nc;
                let at = y * width + x;
                if near <= self.depths[at] {
                    return;
                }
                let part = |k: usize| (maps[0][k] * na + maps[1][k] * nb + maps[2][k] * nc) / near;
                // Nets that are finer than a pixel hide a share of the points.
                const ORDER: [u8; 16] =
                    [8, 136, 40, 168, 200, 72, 232, 104, 56, 184, 24, 152, 248, 120, 216, 88];
                if skin.cover(tile, part(0), part(1), lod) > ORDER[(y % 4) * 4 + x % 4] {
                    self.depths[at] = near;
                    self.nearest[at] = index + 1;
                }
            });
        }
    }

    fn finish(
        &self,
        scene: &Scene<'_>,
        points: &[V3],
        pixels: &mut [[f32; 4]],
        first: usize,
        fine: usize,
    ) {
        /// A triangle in a pixel: its number, its points, and the sum of their places.
        #[derive(Clone, Copy, Default)]
        struct Part {
            index: u32,
            count: f32,
            x: f32,
            y: f32,
        }
        let width = self.width / fine;
        let share = 1.0 / (fine * fine) as f32;
        for (row, line) in pixels.chunks_exact_mut(width).enumerate() {
            let own = &self.nearest[row * fine * self.width..][..fine * self.width];
            for (column, pixel) in line.iter_mut().enumerate() {
                let mut parts = [Part::default(); 9];
                let mut count = 0;
                for y in 0..fine {
                    let start = y * self.width + column * fine;
                    for (x, nearest) in own[start..start + fine].iter().enumerate() {
                        if *nearest == 0 {
                            continue;
                        }
                        let known = parts[..count].iter().position(|part| {
                            part.index == *nearest || scene.is_one(part.index, *nearest)
                        });
                        let at = known.unwrap_or(count);
                        if at == count {
                            count += 1;
                            parts[at].index = *nearest;
                        }
                        let part = &mut parts[at];
                        part.count += 1.0;
                        part.x += x as f32;
                        part.y += y as f32;
                    }
                }
                let mut sum = V3::default();
                let mut covered = 0.0;
                for part in &parts[..count] {
                    let middle = (
                        (column * fine) as f32 + part.x / part.count + 0.5,
                        (first + row * fine) as f32 + part.y / part.count + 0.5,
                    );
                    sum = sum + scene.light(part.index as usize - 1, points, middle) * part.count;
                    covered += part.count;
                }
                *pixel = [sum.x * share, sum.y * share, sum.z * share, covered * share];
            }
        }
    }
}

impl Scene<'_> {
    /// Whether two triangles look so much alike that one of them can stand for both.
    #[inline(always)]
    fn is_one(&self, a: u32, b: u32) -> bool {
        let (a, b) = (a as usize - 1, b as usize - 1);
        if self.mesh.run_of[a] != self.mesh.run_of[b] {
            return false;
        }
        let normal = |triangle: usize| {
            let [x, y, z, _] = self.mesh.normals[self.mesh.triangles[triangle][0] as usize];
            [x, y, z].map(i32::from)
        };
        let ([ax, ay, az], [bx, by, bz]) = (normal(a), normal(b));
        ax * bx + ay * by + az * bz > 15_300
    }

    /// The light that comes from a triangle at a place of the picture.
    fn light(&self, index: usize, points: &[V3], (x, y): (f32, f32)) -> V3 {
        let mesh = self.mesh;
        let corners = mesh.triangles[index].map(|at| at as usize);
        let run = &mesh.runs[usize::from(mesh.run_of[index])];
        let [a, b, c] = corners.map(|at| points[at]);
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        let share = 1.0 / area;
        let wa = ((b.x - x) * (c.y - y) - (b.y - y) * (c.x - x)) * share * a.z;
        let wb = ((c.x - x) * (a.y - y) - (c.y - y) * (a.x - x)) * share * b.z;
        let wc = (1.0 - wa / a.z - wb / b.z) * c.z;
        let all = 1.0 / (wa + wb + wc);
        let (wa, wb, wc) = (wa * all, wb * all, wc * all);
        let normals = corners.map(|at| mesh.normals[at].map(f32::from));
        let part = |k: usize| normals[0][k] * wa + normals[1][k] * wb + normals[2][k] * wc;
        let own = v3(part(0), part(1), part(2)).unit();
        let open = (part(3) * (1.0 / 127.0)).clamp(0.0, 1.0);
        let open = open * open;
        let places = corners.map(|at| mesh.places[at]);
        let place = places[0] * wa + places[1] * wb + places[2] * wc;
        let motion = &self.motions[run.joint];
        let at = motion.of(place);
        let view = (self.eye - at).unit();
        let mut normal = motion.turn(own);
        // Thin things are seen from both sides.
        let back = normal.dot(view) < 0.0;
        if back {
            normal = -normal;
        }
        let flat = normal;

        let (color, metal) = if let Some(skin) = self.skin {
            let tile = &self.hull.tiles[run.tile];
            let lod = f32::from(mesh.fine[index]) / 16.0 + self.lod + 0.15;
            let (u, v, mut east, mut south);
            let maps = corners.map(|at| mesh.maps[at].map(|part| f32::from(part) / 8192.0));
            if tile.is_fabric {
                let (nx, ny, nz) = (own.x.abs(), own.y.abs(), own.z.abs());
                let p = place * FABRIC;
                (u, v, east, south) = if nx >= ny && nx >= nz {
                    (p.y, p.z, v3(0.0, 1.0, 0.0), v3(0.0, 0.0, 1.0))
                } else if ny >= nz {
                    (p.x, p.z, v3(1.0, 0.0, 0.0), v3(0.0, 0.0, 1.0))
                } else {
                    (p.x, p.y, v3(1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0))
                };
            } else {
                let part = |k: usize| maps[0][k] * wa + maps[1][k] * wb + maps[2][k] * wc;
                (u, v) = (part(0), part(1));
                (east, south) = (V3::default(), V3::default());
            }
            let (across, down, metal) = skin.surface(tile, u, v, lod);
            // Seen from far away, all the folds in a pixel together lean nowhere.
            if across.abs() + down.abs() > 0.04 {
                if !tile.is_fabric {
                    // The directions on the ground in which the texture runs.
                    let (p, q) = (places[1] - places[0], places[2] - places[0]);
                    let (du, dv) = (maps[1][0] - maps[0][0], maps[1][1] - maps[0][1]);
                    let (eu, ev) = (maps[2][0] - maps[0][0], maps[2][1] - maps[0][1]);
                    let turn = if du * ev - dv * eu < 0.0 { -1.0 } else { 1.0 };
                    (east, south) =
                        (((p * ev - q * dv) * turn).unit(), ((q * du - p * eu) * turn).unit());
                }
                // Green is up in the picture, and down is where the numbers grow.
                let lean = east * across - south * down;
                normal = (normal + motion.turn(lean) * if back { -1.0 } else { 1.0 }).unit();
            }
            let color =
                if tile.is_fabric { v3(0.74, 0.74, 0.72) } else { skin.color(tile, u, v, lod) };
            (color, metal * 0.62)
        } else {
            let part = |at: usize| {
                let light =
                    f32::from(mesh.colors.get(index).map_or(200, |color| color[at])) / 255.0;
                light * light
            };
            (v3(part(0), part(1), part(2)), 0.2)
        };

        // The Sun, or the Moon.
        let toward = normal.dot(self.sun);
        let faces = flat.dot(self.sun);
        let facing = normal.dot(view).clamp(0.02, 1.0);
        let dull = 1.0 - metal;
        let mut out = V3::default();
        if faces > 0.0 && toward > 0.0 {
            let free = self
                .shadows
                .map_or(1.0, |shadows| shadows.light(at + flat * 0.11 + self.sun * 0.05));
            if free > 0.0 {
                let half = (self.sun + view).unit();
                // Paint is dull, metal is not quite a mirror.
                let rough = 0.30 - 0.10 * metal;
                let square = rough * rough;
                let straight = normal.dot(half).max(0.0);
                let spread = straight * straight * (square - 1.0) + 1.0;
                let shine =
                    square / (4.0 * spread * spread * (0.35 + 0.65 * facing * toward.max(0.1)));
                let edge = 1.0 - view.dot(half).clamp(0.0, 1.0);
                let edge = edge * edge * edge * edge * edge;
                let part = |color: f32, light: f32| {
                    let base = 0.04 + (color - 0.04) * metal;
                    (color * dull + (base + (1.0 - base) * edge) * shine) * light
                };
                out = v3(
                    part(color.x, self.sunlight.x),
                    part(color.y, self.sunlight.y),
                    part(color.z, self.sunlight.z),
                ) * (toward * free * 0.36);
            }
        }

        // The Earth fills most of the sky below, up to 20 degrees under the horizon.
        let below = (0.42 - 0.58 * normal.z).clamp(0.0, 1.0) * open;
        let mirrored = normal * (2.0 * normal.dot(view)) - view;
        let glow = smooth(-0.26, -0.40, mirrored.z) * (0.45 + 0.55 * open);
        let rim = 1.0 - facing;
        let rim = rim * rim * rim * rim * rim;
        let mirror = |color: f32| {
            let base = 0.04 + (color - 0.04) * metal;
            (base + (1.0 - base) * rim * 0.6) * glow
        };
        // Light that other parts throw back, and that of the stars.
        let around = (0.012 + 0.030 * self.sunlight.y + 0.036 * self.night) * open;
        out = out
            + v3(
                color.x * (below * self.earthlight.x + around)
                    + mirror(color.x) * self.earthlight.x,
                color.y * (below * self.earthlight.y + around)
                    + mirror(color.y) * self.earthlight.y,
                color.z * (below * self.earthlight.z + around)
                    + mirror(color.z) * self.earthlight.z,
            );
        // The wings are so thin that the Sun shines through them, gold and brown.
        if (3..11).contains(&run.joint) && faces < -0.2 && run.is_open {
            let free = self.shadows.map_or(1.0, |shadows| shadows.light(at + self.sun * 0.4));
            let light = -faces * free * 0.42;
            out = out
                + v3(
                    color.x * self.sunlight.x * light,
                    color.y * self.sunlight.y * light * 0.80,
                    color.z * self.sunlight.z * light * 0.55,
                );
        }
        if self.night > 0.0 {
            for lamp in LAMPS {
                let way = lamp - at;
                let square = way.dot(way) + 4.0;
                let light = normal.dot(way).max(0.0) / (square * square.sqrt());
                let light = light * self.night * (0.3 + 0.7 * open) * 24.0;
                out = out + v3(color.x * light, color.y * light * 0.80, color.z * light * 0.55);
            }
        }
        out
    }
}

/// Lamps for work outside, which are on at night: on the truss, and at both ends of the rooms.
const LAMPS: [V3; 5] = [
    v3(-9.0, -4.5, 4.5),
    v3(9.0, 4.5, 4.5),
    v3(0.0, 17.0, -1.0),
    v3(4.5, -19.0, 1.0),
    v3(-4.0, -36.0, 1.5),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn com() {
        // SAFETY: for this thread, until it ends.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
    }

    const AXES: Axes = Axes { x: v3(1.0, 0.0, 0.0), y: v3(0.0, 1.0, 0.0), z: v3(0.0, 0.0, 1.0) };

    fn eye() -> Eye {
        Eye {
            right: v3(1.0, 0.0, 0.0),
            down: v3(0.0, -1.0, 0.0),
            ahead: v3(0.0, 0.0, -1.0),
            focal: 300.0,
            middle: (100.0, 100.0),
        }
    }

    fn sight(eye: &Eye, at: V3) -> Sight<'_> {
        let sun = v3(0.2, 0.3, 0.9).unit();
        Sight {
            eye,
            size: (200, 200),
            at,
            span: SPAN,
            axes: &AXES,
            sun,
            day: 1.0,
            moon: -sun,
            fine: 2,
        }
    }

    #[test]
    fn it_fills_its_place() {
        com();
        let station = Station::small().unwrap();
        let eye = eye();
        let at = v3(0.0, 0.0, -200.0);
        let sprite = station.draw(&sight(&eye, at), 3).unwrap();
        let covered = sprite.pixels.iter().filter(|pixel| pixel[3] > 0.5).count();
        assert!(covered > 1500, "{covered}");
        assert!(sprite.pixels.iter().flatten().all(|part| part.is_finite() && *part >= 0.0));
        // Next to the picture there is nothing to draw.
        assert!(station.draw(&sight(&eye, v3(500.0, 0.0, -200.0)), 3).is_none());
        assert!(station.draw(&sight(&eye, -at), 3).is_none());
    }

    #[test]
    fn the_precise_one_can_be_read() {
        com();
        let station = Station::load().unwrap();
        let (mesh, _) = station.large.as_ref().unwrap();
        assert!(mesh.triangles.len() > 100_000, "{}", mesh.triangles.len());
        assert!(mesh.places.iter().all(|at| at.length() < 80.0));
        // Every corner belongs to the part that moves it.
        for run in &mesh.runs {
            for other in mesh.runs.iter().filter(|other| other.joint != run.joint) {
                let (a, b) = (&run.corners, &other.corners);
                assert!(a.end <= b.start || b.end <= a.start, "{run:?} {other:?}");
            }
        }
    }

    #[test]
    fn the_wings_face_the_sun() {
        com();
        let hull = Hull::small().unwrap();
        for sun in [v3(0.3, 0.5, 0.8), v3(-0.6, -0.2, 0.4), v3(0.1, 0.9, -0.5), v3(0.7, 0.0, -0.7)]
        {
            let sun = sun.unit();
            let motions = motions(&hull, sun);
            for joint in 3..11 {
                let front = v3(hull.joints[joint].front, 0.0, 0.0);
                let seen = motions[joint].turn(front).dot(sun);
                assert!(seen > 0.999, "{joint}: {seen}");
            }
        }
    }

    #[test]
    fn what_is_behind_is_in_the_shadow() {
        com();
        let hull = Hull::small().unwrap();
        let sun = v3(0.0, 0.0, 1.0);
        let shadows = Shadows::new(&hull.mesh, &[Motion::NONE; 13], sun, 4);
        // Below the truss and above it.
        assert!(shadows.light(v3(8.0, 0.0, -9.0)) < 0.5);
        assert!(shadows.light(v3(8.0, 0.0, 20.0)) > 0.99);
        assert!(shadows.light(v3(500.0, 0.0, 0.0)) > 0.99);
    }
}
