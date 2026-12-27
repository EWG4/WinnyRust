//! Planets, moons and the Sun: one ray for each pixel, eight at a time.
//!
//! Everything is worked out in the directions of the globe itself, so that flat poles, rings and maps
//! cost nothing extra. Light is linear until the row is finished.

use crate::{
    air::{self, Air},
    draw::{Eye, Row},
    lanes::{F8, LANES, P8, f8, glow, p8, turn},
    math::{Axes, V3, log2, smooth, v3},
    texture::{Chart, Noise, Relief, Ring, Veil},
};

/// What a globe is made of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ground {
    /// How strongly its hills are lit. Without measured heights the light of the map stands in.
    Rock(f32),
    /// How far its winds carry the clouds, as a share of a turn.
    Clouds(f32),
    Earth,
    Sun,
}

/// Thin air around the others.
#[derive(Debug, Clone, Copy)]
pub struct Haze {
    pub color: V3,
    /// In radii.
    pub height: f32,
    pub strength: f32,
}

/// What only the Earth has.
#[derive(Clone, Copy)]
pub struct Living<'a> {
    pub air: &'a Air,
    pub night: Option<&'a Veil>,
    pub clouds: Option<&'a Veil>,
    /// How far the clouds have moved, as a share of a turn.
    pub drift: f32,
    /// Where lightning is right now, in the directions of the globe, and how bright.
    pub flashes: [(V3, f32); 3],
    /// Toward the Moon, as long as it is bright.
    pub moon: V3,
    /// How much the eye is used to the dark, from 0 to 1.
    pub dark: f32,
    /// How high the Sun stands below the eye, from 0 to 1.
    pub noon: f32,
}

impl Living<'_> {
    /// Like a camera: the less light there is, the more it lets in.
    #[inline(always)]
    fn exposure(&self) -> f32 {
        1.34 + 0.46 * self.dark - 0.46 * self.noon
    }
}

#[derive(Clone, Copy)]
pub struct Look<'a> {
    pub map: &'a Chart,
    pub relief: Option<&'a Relief>,
    pub noise: &'a Noise,
    pub ground: Ground,
    pub haze: Option<Haze>,
    pub earth: Option<Living<'a>>,
    pub ring: Option<&'a Ring>,
    /// By how much the poles are flattened.
    pub flat: f32,
    /// Light on the dark side, for small pictures.
    pub glimmer: f32,
    /// Seconds, for what moves.
    pub time: f32,
    /// Moons whose shadow may fall on it: direction and distance in radii, and size.
    pub shadows: [(V3, f32); 4],
}

/// How much of a close view a globe of this many pixels is.
pub fn closeness(radius: f32) -> f32 {
    smooth(70.0, 220.0, radius)
}

pub struct Globe<'a> {
    look: Look<'a>,
    /// The eye, and the first direction with its changes to the right and down, in radii and in the
    /// directions of the globe, stretched until it is a ball.
    eye: V3,
    start: V3,
    right: V3,
    down: V3,
    light: V3,
    stretch: f32,
    /// The size of a pixel on it, in radii: at the edge, and at the nearest point.
    pixel: f32,
    /// How many pixels of a map with one pixel for a turn lie in one of ours, as a power of two.
    fine: f32,
    bounds: [i32; 4],
    close: f32,
}

/// The pixels of one step.
const STEPS: [f32; LANES] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];

/// A place on a globe with all that is needed to light it.
struct Spot {
    ball: P8,
    /// From the eye, of length 1.
    ray: P8,
    /// The cosine between the ground and the eye.
    facing: F8,
    /// The same to the Sun.
    toward: F8,
    u: F8,
    v: F8,
    /// How much of the direction to the Sun lies to the east and to the north.
    east: F8,
    north: F8,
    /// The distance from the axis.
    across: F8,
    lod: f32,
}

impl<'a> Globe<'a> {
    /// `at` is its middle, `light` the direction to the Sun.
    pub fn new(
        eye: &Eye,
        look: Look<'a>,
        at: V3,
        radius: f32,
        axes: &Axes,
        light: V3,
    ) -> Option<Self> {
        let distance = at.length();
        let reach = match (&look.ring, &look.earth, &look.haze) {
            (Some(ring), ..) => ring.outer,
            (_, Some(earth), _) => 1.0 + earth.air.reach(),
            (_, _, Some(haze)) => 1.0 + 7.0 * haze.height,
            _ if look.ground == Ground::Sun => 1.24,
            _ => 1.0,
        };
        if distance <= radius * 1.0001 || at.dot(eye.ahead) < -radius * reach {
            return None;
        }
        let stretch = 1.0 / (1.0 - look.flat);
        let inward = |v: V3| {
            let v = axes.inward(v) * (1.0 / radius);
            v3(v.x, v.y, v.z * stretch)
        };
        let near = (distance - radius) / radius / eye.focal;
        let edge = (distance * distance - radius * radius).max(0.0).sqrt() / radius / eye.focal;
        Some(Self {
            look,
            eye: inward(-at),
            start: inward(eye.through(0.5, 0.5)),
            right: inward(eye.right * (1.0 / eye.focal)),
            down: inward(eye.down * (1.0 / eye.focal)),
            light: axes.inward(light).unit(),
            stretch,
            pixel: edge,
            fine: log2(near.max(edge * 0.25) / std::f32::consts::TAU),
            bounds: crate::draw::bounds(eye, at, radius * reach),
            close: closeness(1.0 / edge),
        })
    }

    pub fn row(&self, y: i32, row: &mut Row) {
        let [left, top, right, bottom] = self.bounds;
        if y < top || y >= bottom {
            return;
        }
        let start = self.start + self.down * y as f32;
        let from_middle = self.eye.dot(self.eye);
        let sharp = 1.0 / self.pixel;
        let first = left.max(0) as usize & !(LANES - 1);
        for x in (first..right.clamp(0, row.width() as i32) as usize).step_by(LANES) {
            let along = F8::from(STEPS) + x as f32;
            let ray = P8::all(start)
                + p8(along * self.right.x, along * self.right.y, along * self.right.z);
            let share = f8(1.0) / ray.dot(ray);
            let b = ray.dot1(self.eye);
            let nearest = -(b * share);
            // How far the ray passes from the middle.
            let square = (f8(from_middle) - b * b * share).max(0.0);
            let miss = square.sqrt();
            let ahead = nearest.above(0.0);
            let cover = ((f8(1.0) - miss) * sharp + 0.5).unit() * ahead;
            let hit = nearest - ((f8(1.0) - square).max(0.0) * share).sqrt();
            let unit = ray * share.sqrt();
            let mut out = row.eight(x);
            let ring = self.look.ring.map(|ring| self.ring(ring, ray, unit));
            let front = ring.map(|(at, ..)| (hit - at).above(0.0) * cover.above(0.0));
            if let (Some((_, color, share)), Some(front)) = (&ring, front) {
                let behind = f8(1.0) - front;
                out = out * (f8(1.0) - *share * behind) + *color * behind;
            }
            if (f8(1.0) - cover).any() {
                out = self.beside(out, unit, nearest, miss, ray);
            }
            if cover.any() {
                let color = self.surface(P8::all(self.eye) + ray * hit, unit);
                out = out * (f8(1.0) - cover) + color * cover;
            }
            if let (Some((_, color, share)), Some(front)) = (&ring, front) {
                out = out * (f8(1.0) - *share * front) + *color * front;
            }
            row.set_eight(x, out);
        }
    }

    /// Air and flames next to the globe.
    #[inline(never)]
    fn beside(&self, out: P8, unit: P8, nearest: F8, miss: F8, ray: P8) -> P8 {
        let height = (miss - 1.0).max(0.0);
        // The globe itself covers its part later.
        let free = nearest.above(0.0);
        if let Some(earth) = &self.look.earth {
            if !(f8(earth.air.reach()) - height).any() {
                return out;
            }
            // Where the ray is lowest.
            let edge = P8::all(self.eye) + ray * nearest;
            let sun = edge.dot1(self.light) / miss.max(0.5);
            let (blue, haze) = earth.air.beside(height, sun);
            let cosine = unit.dot1(self.light);
            let light = blue * (cosine * cosine * 0.6 + 0.8)
                + glow(v3(1.0, 0.84, 0.66), haze * air::ahead(cosine) * 0.34);
            // The air itself glows a little at night, in a thin layer.
            let share = height * (1.0 / earth.air.reach());
            let layer = ((share - 0.72) * (share - 0.72) * -260.0).exp();
            let night = f8(1.0) - sun.smooth(-0.32, -0.12);
            let glimmer = 0.020 + 0.040 * earth.dark;
            let green = glow(v3(0.42, 0.75, 0.34), layer * night * glimmer);
            let light = light * earth.exposure();
            // Stars do not shine through the thick part.
            let thick = (light.y * 1.6).unit() * free;
            return out * (f8(1.0) - thick) + (light + green) * free;
        }
        if self.look.ground == Ground::Sun {
            return out + self.flames(ray, nearest, miss, height) * free;
        }
        let Some(haze) = &self.look.haze else { return out };
        let edge = P8::all(self.eye) + ray * nearest;
        let day = (edge.dot1(self.light) / miss.max(0.5)).smooth(-0.30, 0.45);
        let depth = (height * (-1.0 / haze.height)).exp();
        out + glow(haze.color, depth * day * haze.strength) * free
    }

    /// What stands above the edge of the Sun and moves slowly.
    #[inline(never)]
    fn flames(&self, ray: P8, nearest: F8, miss: F8, height: F8) -> P8 {
        let edge = P8::all(self.eye) + ray * nearest;
        let side = p8(f8(self.right.x), f8(self.right.y), f8(self.right.z)).unit();
        let under = p8(f8(self.down.x), f8(self.down.y), f8(self.down.z)).unit();
        let around = turn(edge.dot(under), edge.dot(side));
        let time = self.look.time;
        let noise = self.look.noise;
        // The outer air of the Sun: long rays, softer the farther they reach.
        let rays = noise.at(around * 7.0 + time * 0.0005, height * 0.10 + 0.21, 0.6);
        let wide = noise.at(around * 2.0 - time * 0.0003, f8(0.63), 1.0);
        let reach = (f8(1.24) - miss).unit() * 4.0;
        let crown = (height * -13.0).exp() * (rays * 0.55 + wide * 0.75 + 0.05) * reach.min(1.0);
        // Fire that stands above the edge here and there.
        let slow = noise.at(around * 3.0 + time * 0.0009, height * 0.4 + time * 0.0013, 0.0);
        let fast = noise.at(around * 34.0 - time * 0.0016, height * 2.2 - time * 0.0130, 0.4);
        let tall = (slow - 0.56).max(0.0) * 0.26 + 0.0045;
        let place = height / tall;
        let fire = (place * place * -1.0).exp() * (fast.smooth(0.25, 0.80) * 0.60 + 0.40);
        (glow(v3(1.0, 0.56, 0.22), crown * 0.46) + glow(v3(1.5, 0.40, 0.08), fire * 0.44))
            * self.close
    }

    /// Where a ray meets the rings, with their light times their cover, and the cover.
    #[inline(never)]
    fn ring(&self, ring: &Ring, ray: P8, unit: P8) -> (F8, P8, F8) {
        let steep = ray.z.abs().max(1e-7);
        let sign = ray.z.above(0.0) * 2.0 - 1.0;
        let at = f8(-self.eye.z) / (steep * sign);
        let place = P8::all(self.eye) + ray * at;
        let distance = (place.x * place.x + place.y * place.y).sqrt();
        let nearest = distance.array().into_iter().fold(f32::MAX, f32::min);
        if !at.above(0.0).any() || nearest > ring.outer * 1.02 {
            return (at, P8::nothing(), f8(0.0));
        }
        // Seen from the side, a pixel is longer.
        let slope = unit.z.abs().max(0.04);
        let level = (ray.x * ray.x + ray.y * ray.y).max(1e-12).sqrt();
        let outward = ((place.x * ray.x + place.y * ray.y) / (distance * level + 1e-6)).abs();
        let width = (f8(1.0) + (f8(1.0) / slope - 1.0) * outward) * self.pixel;
        let (color, cover) = ring.at(distance, width);
        let cover = cover * at.above(0.0);
        // The planet stands between it and the Sun.
        let along = place.dot1(self.light);
        let aside = place - P8::all(self.light) * along;
        let shadow = aside.dot(aside).sqrt().smooth(0.955, 1.03);
        let shadow = shadow.mix(f8(1.0), along.above(0.0));
        let same_side = (self.eye.z > 0.0) == (self.light.z > 0.0);
        // Lumps of ice throw light back to where it came from, and let some through.
        let cosine = unit.dot1(self.light);
        let light = if same_side {
            (cosine * -1.0).max(0.0).squared(2) * 0.35 + 1.05
        } else {
            (f8(1.12) - cover) * (cosine.max(0.0).squared(2) * 0.9 + 0.55)
        };
        let steep = (self.light.z.abs().sqrt() * 0.7 + 0.70).min(1.0);
        // Fine grooves that no picture has.
        let groove =
            self.look.noise.at(distance * 11.0, f8(0.37), log2(self.pixel * 11.0 * Noise::size()));
        let light = light * (groove * 0.34 + 0.83) * shadow * steep + 0.010;
        (at, color * light * at.above(0.0), cover * 0.985)
    }

    #[inline]
    fn surface(&self, ball: P8, ray: P8) -> P8 {
        let normal = if self.stretch > 1.004 {
            p8(ball.x, ball.y, ball.z * self.stretch).unit()
        } else {
            ball
        };
        let facing = (-(normal.dot(ray))).unit();
        let across = (ball.x * ball.x + ball.y * ball.y).max(1e-6).sqrt();
        let toward = normal.dot1(self.light);
        let over = f8(1.0) / across;
        // At the edge, more of the map lies in a pixel.
        let slant = log2(facing.mean().max(0.05));
        let spot = Spot {
            ball,
            ray,
            facing,
            toward,
            u: turn(ball.y, ball.x) + 0.5,
            v: f8(0.5) - turn(ball.z, across) * 2.0,
            east: (ball.x * self.light.y - ball.y * self.light.x) * over,
            north: (f8(self.light.z) - normal.z * toward) * over,
            across,
            lod: self.fine - 0.5 * slant,
        };
        match self.look.ground {
            Ground::Earth => match &self.look.earth {
                Some(earth) => self.earth(&spot, earth),
                None => self.rock(&spot, 1.0),
            },
            Ground::Rock(depth) => self.rock(&spot, depth),
            Ground::Clouds(wind) => self.clouds(&spot, wind),
            Ground::Sun => self.sun(&spot),
        }
    }

    /// Which size of a map is right.
    #[inline(always)]
    fn lod(spot: &Spot, width: usize) -> f32 {
        spot.lod + log2(width as f32)
    }

    /// How strongly the pixels of a map can be seen as such, from 0 to 1. There, chance has to fill in
    /// what the map does not know.
    #[inline(always)]
    fn blur(spot: &Spot, width: usize) -> f32 {
        (-Self::lod(spot, width) + 0.4).clamp(0.0, 1.6) * 0.625
    }

    /// Where to look into the chance map, if it is repeated so often. It is bent, or the eye would see
    /// that it is always the same one.
    #[inline(always)]
    fn astray(&self, spot: &Spot, across: f32, down: f32) -> (F8, F8) {
        let bend = self.look.noise.at(spot.u * 5.0 + 0.19, spot.v * 3.0 + 0.43, 2.0) - 0.5;
        (spot.u * across + bend * 2.6, spot.v * down - bend * 1.9)
    }

    #[inline(always)]
    fn moon_shadows(&self, spot: &Spot) -> F8 {
        let mut light = f8(1.0);
        for (at, size) in &self.look.shadows {
            if *size > 0.0 {
                let way = P8::all(*at) - spot.ball;
                let along = way.dot1(self.light);
                let aside = way - P8::all(self.light) * along;
                let edge = (aside.dot(aside).sqrt() * (1.0 / size)).smooth(0.72, 1.18);
                light = light * edge.mix(f8(1.0), f8(1.0) - along.above(0.0));
            }
        }
        light
    }

    #[inline(never)]
    fn rock(&self, spot: &Spot, depth: f32) -> P8 {
        let map = self.look.map;
        let lod = Self::lod(spot, map.width()) + 0.2;
        let stored = map.stored(spot.u, spot.v, lod);
        let mut ground = stored.times(stored);
        let noise = self.look.noise;
        let blur = Self::blur(spot, map.width());
        let (mut east, mut north) = if let Some(relief) = self.look.relief {
            relief.at(spot.u, spot.v, Self::lod(spot, relief.width()) + 0.2)
        } else {
            // Light is high.
            let (_, east, north) = map.slope(spot.u, spot.v, lod);
            let scale = map.width() as f32 / 4096.0;
            let stretch = f8(1.0) / spot.across.max(0.2);
            (east * stretch * (2.6 * scale), north * (2.6 * scale))
        };
        if blur > 0.0 {
            // Small stones and craters that no map shows.
            let fine = log2(96.0 * Noise::size() / map.width() as f32) + lod;
            let (u, v) = self.astray(spot, 96.0, 48.0);
            let here = noise.at(u, v, fine);
            let step = 0.7 / Noise::size();
            let beside = noise.at(u + step, v, fine);
            let above = noise.at(u, v - step, fine);
            east = east + (beside - here) * (1.5 * blur);
            north = north + (above - here) * (1.5 * blur);
            ground = ground * (f8(1.0) + (here - 0.5) * (0.55 * blur));
        }
        // At the very edge a pixel holds many hills, and their light would only flicker.
        let edge = (spot.facing * 5.0).unit();
        let (east, north) = (east * edge, north * edge);
        let length = (f8(1.0) + (east * east + north * north) * (depth * depth)).sqrt();
        let toward = (spot.toward - (east * spot.east + north * spot.north) * depth) / length;
        // Behind the horizon no hill is high enough.
        let lit = toward.max(0.0) * spot.toward.smooth(-0.035, 0.05);
        // Dust sends light back to where it came from, so the edge is as bright as the middle.
        let dust = lit / (lit + spot.facing + 0.04);
        let light = (dust * 1.22 + lit * 0.42) * self.moon_shadows(spot);
        // Close to the shadow, light comes from the side and is a little warmer.
        let warm = f8(1.0) - lit.smooth(0.0, 0.5);
        let color = p8(f8(1.0) + warm * 0.03, f8(1.0), f8(1.0) - warm * 0.05);
        let mut out = ground.times(color) * (light + 0.0016 + self.look.glimmer);
        if let Some(haze) = &self.look.haze {
            out = out + self.hazy(spot, haze);
        }
        out
    }

    /// Thin air between the ground and the eye.
    #[inline(always)]
    fn hazy(&self, spot: &Spot, haze: &Haze) -> P8 {
        let rim = f8(1.0) - spot.facing;
        let day = spot.toward.smooth(-0.20, 0.42);
        glow(haze.color, (rim * rim * rim * 0.85 + 0.035) * day * haze.strength)
    }

    #[inline(never)]
    fn clouds(&self, spot: &Spot, wind: f32) -> P8 {
        let map = self.look.map;
        let lod = Self::lod(spot, map.width()) + 0.1;
        let noise = self.look.noise;
        let time = self.look.time;
        let color = |u: F8, v: F8| {
            let stored = map.stored(u, v, lod);
            stored.times(stored)
        };
        let mut ground;
        if wind > 0.0 {
            // Bands that blow against each other. Two copies start again in turns, so that nothing is
            // drawn out forever, and each is seen while it is in the middle of its way.
            const TURN: f32 = 46.0;
            let bands = noise.at(spot.v * 0.9 + 0.13, f8(0.41), 0.0) - 0.5;
            let small = noise.at(spot.u * 6.0, spot.v * 9.0 + time * 0.0011, 1.0) - 0.5;
            let other = noise.at(spot.u * 6.0 + 0.37, spot.v * 9.0 - time * 0.0009, 1.0) - 0.5;
            let phase = |shift: f32| (time / TURN + shift).fract();
            let copy = |phase: f32| {
                let way = (phase - 0.5) * wind;
                let u = spot.u + bands * (way * 5.0) + small * (way * 0.9);
                color(u, spot.v + other * (way * 1.0))
            };
            let (one, two) = (phase(0.0), phase(0.5));
            let share = (1.0 - (2.0 * one - 1.0).abs()).clamp(0.0, 1.0);
            ground = copy(two).mix(copy(one), f8(share * share * (3.0 - 2.0 * share)));
        } else {
            ground = color(spot.u, spot.v);
        }
        let blur = Self::blur(spot, map.width());
        if blur > 0.0 {
            // Streaks along the winds.
            let (u, v) = self.astray(spot, 24.0, 60.0);
            let streak = noise.at(u, v, lod + 1.0) - 0.5;
            ground = ground * (f8(1.0) + streak * (0.34 * blur));
        }
        // Bright clouds stand higher.
        let (_, east, north) = map.slope(spot.u, spot.v, lod);
        let raised = (east * spot.east + north * spot.north) * (0.9 * map.width() as f32 / 4096.0);
        let toward = spot.toward - raised * self.close;
        let mut lit = toward.max(0.0) * 0.86 + toward.max(0.0).sqrt() * 0.14;
        lit = lit * spot.toward.smooth(-0.04, 0.10);
        if let Some(ring) = self.look.ring
            && self.light.z.abs() > 1e-4
        {
            // The way to the Sun may lead through the rings.
            let way = spot.ball.z * (-1.0 / self.light.z);
            let at = spot.ball + P8::all(self.light) * way;
            let distance = (at.x * at.x + at.y * at.y).sqrt();
            let (_, cover) = ring.at(distance, f8(0.012));
            lit = lit * (f8(1.0) - cover * way.above(0.0) * 0.84);
        }
        lit = lit * self.moon_shadows(spot);
        // The edge is darker, because there only the high and thin clouds are seen.
        let edge = spot.facing.sqrt() * 0.60 + spot.facing * 0.10 + 0.30;
        let low = f8(1.0) - spot.toward.smooth(0.0, 0.34);
        let dusk = p8(f8(1.0) + low * 0.10, f8(1.0) - low * 0.08, f8(1.0) - low * 0.22);
        let mut out = ground.times(dusk) * (lit * edge * 1.34 + 0.0022 + self.look.glimmer);
        if self.look.ring.is_some() {
            // The rings shine on the dark side.
            let shine = (f8(1.0) - spot.toward.smooth(-0.1, 0.2)) * (f8(1.0) - spot.ball.z.abs());
            out = out + ground * (shine * 0.010);
        }
        if let Some(haze) = &self.look.haze {
            out = out + self.hazy(spot, haze);
        }
        out
    }

    #[inline(never)]
    fn sun(&self, spot: &Spot) -> P8 {
        let map = self.look.map;
        let time = self.look.time;
        let noise = self.look.noise;
        let lod = Self::lod(spot, map.width());
        // Hot gas rises, spreads and sinks everywhere.
        let boil = noise.at(spot.u * 10.0 + time * 0.0020, spot.v * 5.0 - time * 0.0013, lod - 1.0);
        let small =
            noise.at(spot.u * 34.0 - time * 0.0060, spot.v * 17.0 + time * 0.0050, lod + 1.2);
        let push = (boil - 0.5) * 0.010;
        let stored = map.stored(spot.u + push, spot.v - push * 0.7, lod);
        let edge = spot.facing.sqrt() * 0.58 + 0.42;
        let light = (stored.y * 1.5 + 0.5) * edge * 1.25;
        let hot = spot.facing * 0.75;
        let far = p8(light * 1.55, light * (hot * 0.55 + 0.78), light * (hot * 0.85 + 0.22));
        if self.close <= 0.0 {
            return far;
        }
        // From nearby the eye gets used to it, and the surface can be seen.
        let grain = small * 0.85 + boil * 0.45 + 0.30;
        let color = stored.times(stored);
        let near = p8(
            color.x * grain * 1.70 + 0.26,
            color.y * grain * 1.42 + grain * 0.050,
            color.z * grain * 1.30,
        );
        let rim = (f8(1.0) - spot.facing).squared(1);
        let near = near * (edge * 0.72 + 0.28) + glow(v3(0.9, 0.26, 0.04), rim * 0.42);
        far.mix(near, f8(self.close))
    }

    #[inline(never)]
    fn earth(&self, spot: &Spot, earth: &Living<'_>) -> P8 {
        let map = self.look.map;
        let noise = self.look.noise;
        let time = self.look.time;
        let one = f8(1.0);
        let lod = Self::lod(spot, map.width());
        let day = (spot.toward + 0.10).any();
        let night = one - spot.toward.smooth(-0.13, 0.035);
        let is_night = night.any();
        let (sunlight, skylight) = earth.air.light(spot.toward);
        let stored = map.stored(spot.u, spot.v, lod);
        let mut ground = stored.times(stored);
        // The air has made the colors of the map paler than they are.
        let gray = ground.x * 0.3 + ground.y * 0.6 + ground.z * 0.1;
        let rich = |part: F8| (gray + (part - gray) * 1.24).max(0.0);
        ground = p8(rich(ground.x), rich(ground.y), rich(ground.z));
        // In the map, only water is more blue than red.
        let water = ((stored.z - stored.x - 0.03) * 8.0).unit();
        // Something finer than every map, for close looks.
        let fine = own_lod(lod, map.width(), 64.0);
        let blur = Self::blur(spot, map.width());
        let chance = if blur > 0.0 {
            let (u, v) = self.astray(spot, 64.0, 32.0);
            noise.at(u, v, fine)
        } else {
            f8(0.5)
        };
        if blur > 0.0 {
            ground = ground * (one + (chance - 0.5) * (0.42 * blur));
        }

        // Clouds, and where they are in the way of the light.
        let mut thick = f8(0.0);
        let mut shade = f8(0.0);
        let mut cloud = P8::nothing();
        if let Some(veil) = earth.clouds {
            let own = Self::lod(spot, veil.width());
            let blur = Self::blur(spot, veil.width());
            let (mut u, mut v) = (spot.u + earth.drift, spot.v);
            let mut other = f8(0.5);
            if blur > 0.0 {
                // Their edges are finer than the map: frayed by chance, or its pixels would be seen.
                other = noise.at(spot.v * 53.0 + 0.37, spot.u * 106.0, fine + 0.7);
                let bend = 2.3 * blur / veil.width() as f32;
                u = u + (other - 0.5) * bend;
                v = v + (chance - 0.5) * (bend * 2.0);
            }
            let (here, east, north) = veil.slope(u, v, own);
            let edge = here * (one - here) * 4.0;
            let here = (here + (chance + other - 1.0) * edge * (0.55 * blur)).unit();
            // Thin ones let the ground through.
            thick = one - ((here * here * 2.4 + here * 0.9) * -1.0).exp();
            if day {
                // They are drawn higher than they are.
                let way = f8(0.0026) / spot.toward.max(0.13);
                let du =
                    spot.east * way * (0.5 * std::f32::consts::FRAC_1_PI) / spot.across.max(0.12);
                let dv = spot.north * way * std::f32::consts::FRAC_1_PI;
                let sunward = veil.at(u + du, v - dv, own + 0.3);
                shade = sunward.smooth(0.12, 0.95) * spot.toward.smooth(-0.02, 0.10);
                let size = veil.width() as f32 / 4096.0;
                let raised = (east / spot.across.max(0.2) * spot.east + north * spot.north) * size;
                let face = (spot.toward - raised * 1.7).max(0.0);
                // What is thicker toward the Sun takes the light away.
                let dark = one - (sunward - here).max(0.0) * 0.55;
                let high = earth.air.sunlight(spot.toward + 0.022);
                let open = spot.toward.max(0.0).sqrt() * 0.30 + face * 0.56;
                // The thickest are the whitest.
                cloud = high * (open * dark * (here * 0.62 + 0.44)) + skylight * 0.74;
            }
        }

        let mut out = P8::nothing();
        if day {
            let open = (f8(0.985) - thick).any();
            if open {
                // Mountains.
                let mut toward = spot.toward;
                if let Some(relief) = self.look.relief
                    && (one - water).any()
                {
                    let (east, north) =
                        relief.at(spot.u, spot.v, Self::lod(spot, relief.width()) + 0.1);
                    let (east, north) = (east * 8.0, north * 8.0);
                    let length = (one + east * east + north * north).sqrt();
                    toward = (toward - east * spot.east - north * spot.north) / length;
                }
                let shadow = one - shade * 0.66;
                let land = ground.times(sunlight) * (toward.max(0.0) * shadow * 1.42)
                    + ground.times(skylight) * 0.62;
                out = land.mix(self.sea(spot, ground, sunlight, skylight, shadow, lod), water);
            }
            out = out.mix(cloud, thick);
        }

        // The dark side.
        if is_night {
            if let Some(lights) = earth.night {
                let own = Self::lod(spot, lights.width());
                let near = lights.at(spot.u, spot.v, own);
                let wide = lights.at(spot.u, spot.v, own.max(0.0) + 3.0);
                let blur = Self::blur(spot, lights.width());
                // Streets instead of a stain.
                let street = one + (chance * 2.6 - 1.2) * (0.85 * blur);
                let lamps = near.squared(1) * street.max(0.05) * 2.6 * (one - thick * 0.90)
                    + wide.squared(1) * (thick * 0.50 + 0.18);
                let kind = noise.at(spot.u * 70.0, spot.v * 35.0, 0.0).smooth(0.35, 0.65);
                let color = P8::all(v3(1.0, 0.56, 0.22)).mix(P8::all(v3(1.0, 0.82, 0.60)), kind);
                out = out + color * (lamps * night * (1.0 - 0.22 * earth.dark));
            }
            // The Moon and the stars, a little.
            let moon = spot.ball.dot1(earth.moon).max(0.0) * (0.010 + 0.050 * earth.dark);
            let faint = night * (moon + 0.0022 + 0.0030 * earth.dark + self.look.glimmer);
            let gray = glow(v3(0.56, 0.72, 1.0), thick * 1.1 + 0.05);
            out = out + (gray + ground * (one - thick) * 1.5) * faint;
            for (at, strength) in earth.flashes {
                if strength > 0.0 {
                    let away = spot.ball - P8::all(at);
                    let light = (away.dot(away) * -5200.0).exp() * thick * night;
                    out = out + glow(v3(0.72, 0.80, 1.0), light * strength);
                }
            }
        }

        // The air in front of it.
        let (blue, haze, clear) = earth.air.before(spot.facing, spot.toward);
        let cosine = spot.ray.dot1(self.light);
        // Straight down there is less of it than the eye expects of a picture.
        let far = (one - spot.facing) * 0.70 + 0.30;
        out = out.mix(out.times(clear), far)
            + blue * ((cosine * cosine * 0.6 + 0.8) * far)
            + glow(v3(1.0, 0.84, 0.66), haze * air::ahead(cosine) * 0.17);
        out = out * earth.exposure();
        if is_night {
            out = out + self.northern_lights(spot, night, time) * (1.0 + 0.8 * earth.dark);
        }
        out
    }

    /// Water: dark, a mirror for the sky at the edge, and for the Sun where the waves are right.
    #[inline(never)]
    fn sea(&self, spot: &Spot, ground: P8, sunlight: P8, skylight: P8, shadow: F8, lod: f32) -> P8 {
        let one = f8(1.0);
        let noise = self.look.noise;
        let time = self.look.time;
        let slant = one - spot.facing;
        let mirror = slant.squared(2) * slant * 0.60 + 0.02;
        // Shallow water is lighter, which the map knows.
        let deep = p8(ground.x * 0.22, ground.y * 0.30 + 0.004, ground.z * 0.34 + 0.012);
        let sea = deep.times(sunlight) * (spot.toward.max(0.0) * shadow * 1.05)
            + skylight.times(P8::all(v3(0.75, 0.95, 1.15))) * mirror;
        let half = (f8(2.0) - spot.ray.dot1(self.light) * 2.0).max(1e-3);
        let sum = (spot.toward + spot.facing).max(0.0);
        let cosine = (sum * sum / half).min(1.0).max(0.02);
        // Far from the mirror image of the Sun, no wave is steep enough.
        if !(cosine - 0.78).any() {
            return sea;
        }
        // Wind makes some parts rough and leaves others smooth.
        let width = self.look.map.width();
        let wind = noise.at(spot.u * 9.0 + 0.2, spot.v * 6.0, own_lod(lod, width, 9.0));
        let sparkle = noise.at(
            spot.u * 180.0 + time * 0.021,
            spot.v * 90.0 - time * 0.017,
            own_lod(lod, width, 180.0),
        );
        let rough = wind * 0.036 + 0.010;
        let slope = (one - cosine) / cosine;
        let glint = (slope / rough * -1.0).exp() / (rough * cosine * cosine);
        let glint = glint * (sparkle * 0.9 + 0.55) * 0.0125 / (spot.facing + 0.10);
        sea + sunlight * (glint.min(6.0) * shadow * spot.toward.smooth(-0.02, 0.05))
    }

    /// Curtains of light in a ring around the magnetic poles.
    #[inline(never)]
    fn northern_lights(&self, spot: &Spot, night: F8, time: f32) -> P8 {
        /// 80.7 degrees north, 72.7 degrees west.
        const POLE: V3 = v3(0.048, -0.154, 0.987);
        let away = spot.ball.dot1(POLE).abs();
        if !(away - 0.86).any() {
            return P8::nothing();
        }
        // In space, not on the map, which has all its lines meet at the pole.
        let noise = self.look.noise;
        let (x, y) = (spot.ball.x, spot.ball.y);
        let wave = noise.at(x * 0.9 + time * 0.0012, y * 0.9 + 0.3, 1.0) - 0.5;
        let place = (away - 0.918 + wave * 0.050) * (1.0 / 0.011);
        let band = (place * place * -1.0).exp();
        let folds = noise.at(x * 3.7 - time * 0.0030, y * 3.7 + time * 0.0016, 0.6);
        let light = band * night * folds.smooth(0.30, 0.86);
        glow(v3(0.08, 0.50, 0.25), light * 0.24) + glow(v3(0.26, 0.06, 0.34), light * light * 0.12)
    }
}

/// The size of the chance map that fits, if it is repeated so often around the globe.
#[inline(always)]
fn own_lod(lod: f32, width: usize, often: f32) -> f32 {
    lod + log2(often * Noise::size() / width as f32)
}

/// A globe on its own, with nothing behind it, for the clock and the buttons. Premultiplied.
pub fn portrait(globe: &Globe<'_>, size: usize) -> Vec<u32> {
    let mut pixels = Vec::with_capacity(size * size);
    for y in 0..size {
        // On black and on white: what differs is seen through.
        let (mut dark, mut bright) = (Row::new(size), Row::new(size));
        bright.fill(1.0);
        globe.row(y as i32, &mut dark);
        globe.row(y as i32, &mut bright);
        for x in 0..size {
            let part = |value: f32| crate::draw::calm(value).sqrt();
            let (own, over_white) = (dark.color(x), bright.color(x));
            let clear = (over_white.y - own.y).clamp(0.0, 1.0);
            let colors = [own.x, own.y, own.z].map(part);
            let cover = (1.0 - clear).max(colors.into_iter().fold(0.0, f32::max));
            let [red, green, blue] = colors.map(|value| (value * 255.0 + 0.5) as u32);
            pixels.push((((cover * 255.0 + 0.5) as u32) << 24) | (red << 16) | (green << 8) | blue);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    const AXES: Axes = Axes { x: v3(1.0, 0.0, 0.0), y: v3(0.0, 1.0, 0.0), z: v3(0.0, 0.0, 1.0) };

    pub fn eye() -> Eye {
        Eye {
            right: v3(0.0, 1.0, 0.0),
            down: v3(0.0, 0.0, -1.0),
            ahead: v3(-1.0, 0.0, 0.0),
            focal: 200.0,
            middle: (50.0, 50.0),
        }
    }

    fn look<'a>(map: &'a Chart, noise: &'a Noise, ground: Ground) -> Look<'a> {
        Look {
            map,
            relief: None,
            noise,
            ground,
            haze: None,
            earth: None,
            ring: None,
            flat: 0.0,
            glimmer: 0.0,
            time: 12.0,
            shadows: Default::default(),
        }
    }

    #[test]
    fn a_globe_is_lit_from_one_side() {
        let map = Chart::new(64, &[0x00ff_ffff; 64 * 32]);
        let noise = Noise::new();
        for ground in [Ground::Rock(1.0), Ground::Clouds(0.0)] {
            let look = look(&map, &noise, ground);
            let at = v3(-10.0, 0.0, 0.0);
            let globe = Globe::new(&eye(), look, at, 1.0, &AXES, v3(0.0, 1.0, 0.0)).unwrap();
            let pixels = portrait(&globe, 100);
            let at = |x: usize, y: usize| pixels[y * 100 + x];
            assert_eq!(at(5, 5), 0);
            assert!(at(65, 50) & 0xff > 130, "day at the right: {:x}", at(65, 50));
            assert!(at(35, 50) & 0xff < 30 && at(35, 50) >> 24 == 255, "night: {:x}", at(35, 50));
            assert_eq!(at(28, 50), 0);
        }
    }

    #[test]
    fn a_moon_throws_its_shadow() {
        let map = Chart::new(64, &[0x00ff_ffff; 64 * 32]);
        let noise = Noise::new();
        let mut look = look(&map, &noise, Ground::Rock(1.0));
        let light = v3(1.0, 0.0, 0.0);
        look.shadows[0] = (v3(3.0, 0.0, 0.0), 0.3);
        let globe = Globe::new(&eye(), look, v3(-10.0, 0.0, 0.0), 1.0, &AXES, light).unwrap();
        let pixels = portrait(&globe, 100);
        assert!(pixels[50 * 100 + 50] & 0xff < 30);
        assert!(pixels[50 * 100 + 60] & 0xff > 130);
    }

    #[test]
    fn nothing_is_drawn_that_is_no_number() {
        let map = Chart::new(64, &[0x0040_6080; 64 * 32]);
        let (noise, air) = (Noise::new(), Air::new(1.5));
        let veil = Veil::new(64, (0..64 * 32).map(|index| (index * 37 % 256) as u8).collect());
        let mut look = look(&map, &noise, Ground::Earth);
        look.earth = Some(Living {
            air: &air,
            night: Some(&veil),
            clouds: Some(&veil),
            drift: 0.1,
            flashes: [(v3(1.0, 0.0, 0.0), 1.0); 3],
            moon: v3(0.0, 1.0, 0.0),
            dark: 1.0,
            noon: 0.0,
        });
        for (at, light) in [
            (v3(-10.0, 0.0, 0.0), v3(0.0, 1.0, 0.0)),
            (v3(-1.4, 0.2, -0.9), v3(0.0, 0.0, 1.0)),
            (v3(-1.4, 0.2, -0.9), v3(-1.0, 0.0, 0.0)),
        ] {
            let globe = Globe::new(&eye(), look, at, 1.0, &AXES, light.unit()).unwrap();
            for y in 0..100 {
                let mut row = Row::new(100);
                globe.row(y, &mut row);
                for x in 0..100 {
                    let color = row.color(x);
                    for part in [color.x, color.y, color.z] {
                        assert!(part.is_finite() && part >= -1e-3, "{x} {y}: {color:?}");
                    }
                }
            }
        }
    }
}
