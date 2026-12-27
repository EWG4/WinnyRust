//! Puts the solar system together: where everything is, how it is seen, and what is drawn.
//!
//! Distances are squeezed, or the planets would be dots with nothing between them. Directions,
//! phases, tilts and shadows are the real ones.

use std::sync::Arc;

use crate::{
    air::Air,
    bodies::{self, BODIES, Course, EARTH, MOON, SATURN, SUN, URANUS},
    draw::{Backdrop, Dots, Eye, Glare, Layer, Lines, Picture},
    globe::{self, Globe, Living, Look},
    math::{Axes, Place, V3, between, mix, moved, smooth, v3},
    sky::{self, Satellite},
    station::{self, Station},
    texture::{Chart, Noise, Relief, Ring, Veil},
};

/// Shown and real height of the space station, in radii of the Earth.
const STATION_HEIGHT: f32 = 1.16;
const STATION_REAL: f32 = 1.066;
/// The real air would be a line of one or two pixels.
const AIR_SHOWN: f32 = 1.7;
/// How wide it is shown.
pub const STATION_SPAN: f32 = 0.030;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// All of it.
    System,
    Body(usize),
    Station,
    /// Low above the Earth, along the blue line.
    Horizon,
}

/// Loaded once.
pub struct World {
    small: Vec<Chart>,
    small_night: Veil,
    noise: Noise,
    air: Air,
    stars: Vec<(V3, V3, f32)>,
    backdrop: Backdrop,
    /// Seen from far away.
    pub station: Station,
    rings: [Ring; 2],
    /// Directions of the asteroids: angle, distance, height and light.
    belt: Vec<[f32; 4]>,
}

/// The large maps of what is looked at.
#[derive(Default, Clone)]
pub struct Maps {
    pub owner: Option<usize>,
    pub chart: Option<Arc<Chart>>,
    pub relief: Option<Arc<Relief>>,
    pub clouds: Option<Arc<Veil>>,
    pub night: Option<Arc<Veil>>,
    pub station: Option<Arc<Station>>,
}

/// Where one body is.
#[derive(Clone, Copy)]
pub struct Spot {
    pub at: Place,
    pub radius: f32,
    pub axes: Axes,
    /// The direction to the Sun.
    pub light: V3,
}

/// The whole system at one time.
pub struct Moment {
    pub days: f64,
    /// Seconds since the page opened, for what only moves so that there is something to see.
    pub life: f64,
    pub spots: Vec<Spot>,
    pub station: Option<StationSpot>,
}

#[derive(Clone, Copy)]
pub struct StationSpot {
    pub at: Place,
    pub axes: Axes,
    /// 0 in the shadow of the Earth.
    pub day: f32,
    /// Kilometers above the ground.
    pub height: f64,
    /// What it flies over, in degrees.
    pub over: (f64, f64),
}

/// The distance from the Sun as it is shown.
fn squeezed(distance: f64) -> f64 {
    const STEPS: [(f64, f64); 12] = [
        (0.2, 4.2),
        (0.387, 6.0),
        (0.723, 9.0),
        (1.0, 12.5),
        (1.524, 16.6),
        (2.7, 21.5),
        (5.2, 29.0),
        (9.54, 41.0),
        (19.2, 53.0),
        (30.1, 64.0),
        (39.5, 74.0),
        (60.0, 90.0),
    ];
    let index = STEPS.iter().position(|(real, _)| distance < *real).unwrap_or(11).max(1);
    let ((from, low), (to, high)) = (STEPS[index - 1], STEPS[index]);
    low + (high - low) * (distance / from).ln() / (to / from).ln()
}

fn planet_place(index: usize, days: f64, ahead: f64) -> Place {
    let real = sky::planet(index, days, ahead);
    let distance = sky::length(real);
    real.map(|part| part / distance * squeezed(distance))
}

/// The size of a moon and its distance, both in radii of its planet.
fn moon_shown(of: usize, radius: f64, distance: f64) -> (f32, f32) {
    let size = (radius / BODIES[of].radius).powf(0.8).max(0.016) as f32;
    let real = distance / BODIES[of].radius;
    let away = if of == EARTH { 3.7 } else { 2.0 + 0.35 * (real - 2.0).max(0.4).powf(0.7) };
    (size, away as f32)
}

/// Around the equator of its planet. Direction only.
fn moon_direction(planet: &Axes, days: f64, course: &Course, ahead: f64) -> V3 {
    let Course::Moon { period, start, tilt, .. } = course else { return v3(1.0, 0.0, 0.0) };
    let angle = (start / 360.0 + days / period + ahead).fract() * std::f64::consts::TAU;
    let (sin, cos) = angle.sin_cos();
    let (rise, level) = tilt.to_radians().sin_cos();
    planet.outward(v3(cos as f32, (sin * level) as f32, (sin * rise) as f32)).unit()
}

impl Moment {
    /// Planets, the Earth and our Moon are where they are at `days`. The others turn faster than they
    /// do, and their moons fly faster, or nobody would see it.
    pub fn new(days: f64, life: f64, satellite: Option<&Satellite>) -> Self {
        /// Days of a moon in a second.
        const HURRY: f64 = 0.008;
        let mut spots: Vec<Spot> = Vec::with_capacity(BODIES.len());
        for (index, body) in BODIES.iter().enumerate() {
            let spot = match body.course {
                Course::Rests => ([0.0; 3], body.shown),
                Course::Planet(number) => (planet_place(number, days, 0.0), body.shown),
                Course::Moon { of, distance, .. } => {
                    let (size, away) = moon_shown(of, body.radius, distance);
                    let planet = &spots[of];
                    let direction = if of == EARTH {
                        sky::moon(days).0
                    } else {
                        moon_direction(&planet.axes, days + life * HURRY, &body.course, 0.0)
                    };
                    (moved(planet.at, direction * (away * planet.radius)), size * planet.radius)
                }
            };
            let axes = match (&body.spin, &body.course) {
                _ if index == EARTH => sky::earth_axes(days),
                (Some(spin), _) => {
                    let axes = sky::axes(spin, days);
                    let turned =
                        (f64::from(body.whirl) * life / 60.0).fract() * std::f64::consts::TAU;
                    Axes {
                        x: axes.x.turned(axes.z, turned as f32),
                        y: axes.y.turned(axes.z, turned as f32),
                        z: axes.z,
                    }
                }
                (None, Course::Moon { of, .. }) => {
                    // Always the same side to its planet.
                    let x = between(spot.0, spots[*of].at).unit();
                    let up = if *of == EARTH { v3(0.0, 0.0, 1.0) } else { spots[*of].axes.z };
                    let y = up.cross(x).unit();
                    Axes { x, y, z: x.cross(y) }
                }
                (None, _) => sky::earth_axes(0.0),
            };
            let light =
                if index == SUN { v3(0.0, 0.0, 1.0) } else { between(spot.0, [0.0; 3]).unit() };
            spots.push(Spot { at: spot.0, radius: spot.1, axes, light });
        }
        let station = satellite.map(|satellite| {
            let earth = &spots[EARTH];
            let (up, distance) = satellite.at(days, 0.0);
            let (later, _) = satellite.at(days, 0.001);
            let right = (later - up).cross(up).unit();
            let axes = Axes { x: right, y: up.cross(right), z: up };
            let along = up.dot(earth.light);
            let aside = (up - earth.light * along).length() * STATION_REAL;
            let day = if along < 0.0 { smooth(0.985, 1.01, aside) } else { 1.0 };
            StationSpot {
                at: moved(earth.at, up * (earth.radius * STATION_HEIGHT)),
                axes,
                day,
                height: distance - sky::EARTH,
                over: sky::place_of(earth.axes.inward(up)),
            }
        });
        Self { days, life, spots, station }
    }

    /// From a body, how far it is from the Sun and from the Earth, in kilometers.
    pub fn distances(&self, index: usize) -> (f64, f64) {
        let planet = |index: usize| match BODIES[index].course {
            Course::Planet(number) => sky::planet(number, self.days, 0.0),
            _ => [0.0; 3],
        };
        let own = match BODIES[index].course {
            Course::Moon { of, .. } => of,
            _ => index,
        };
        let (here, earth) = (planet(own), planet(EARTH));
        let away = std::array::from_fn(|part| here[part] - earth[part]);
        let from_earth = if index == bodies::MOON {
            sky::moon(self.days).1
        } else {
            sky::length(away) * sky::AU
        };
        (sky::length(here) * sky::AU, from_earth)
    }
}

/// How something is looked at.
#[derive(Debug, Clone, Copy)]
pub struct Shot {
    pub at: Place,
    /// From there to the eye.
    pub from: V3,
    pub distance: f32,
    pub up: V3,
    /// Where it is in the picture, as shares of its height from the middle.
    pub shift: (f32, f32),
}

/// Half of what is seen from top to bottom, at a distance of 1.
pub const VIEW: f32 = 0.325;

impl Shot {
    fn eye(&self, width: usize, height: usize) -> (Place, Eye) {
        let place = moved(self.at, self.from * self.distance);
        let ahead = -self.from;
        let right = ahead.cross(self.up).unit();
        let size = height as f32;
        let eye = Eye {
            right,
            down: ahead.cross(right),
            ahead,
            focal: size * 0.5 / VIEW,
            middle: (width as f32 * 0.5 + self.shift.0 * size, size * 0.5 + self.shift.1 * size),
        };
        (place, eye)
    }

    /// On the way to another one, `share` from 0 to 1. Far goals are first seen from far away.
    pub fn toward(&self, to: &Self, share: f32) -> Self {
        let share = share.clamp(0.0, 1.0);
        let ease = share * share * share * (share * (6.0 * share - 15.0) + 10.0);
        let way = between(self.at, to.at).length();
        let (near, far) = (self.distance.min(to.distance), self.distance.max(to.distance));
        // Between two planets the eye steps back until both fit.
        let hill = (way * 0.75 - far).max(0.0) * (ease * std::f32::consts::PI).sin().powi(2);
        let distance = mix(self.distance.ln(), to.distance.ln(), ease).exp() + hill;
        // Coming closer, the goal has to stay in the picture, and it is small at first.
        let closer = if hill == 0.0 && far > near * 1.5 {
            (distance - self.distance) / (to.distance - self.distance)
        } else {
            ease
        };
        let at = std::array::from_fn(|part| {
            self.at[part] + (to.at[part] - self.at[part]) * f64::from(closer)
        });
        Self {
            at,
            from: self.from.swing(to.from, ease),
            distance,
            up: self.up.swing(to.up, ease),
            shift: (mix(self.shift.0, to.shift.0, ease), mix(self.shift.1, to.shift.1, ease)),
        }
    }
}

/// A star of a color index as light, from blue over white to orange.
fn star_color(index: f32) -> V3 {
    let warm = ((index + 0.1) / 1.7).clamp(0.0, 1.0);
    let cold = (0.25 - index).clamp(0.0, 0.6);
    v3(1.0 - cold * 0.6, 1.0 - warm * 0.34 - cold * 0.22, 1.0 - warm * 0.68)
}

impl World {
    /// Needs COM.
    pub fn load() -> windows::core::Result<Self> {
        const SIDE: usize = 256 * 128;
        let atlas = rs_ui::image::decode(include_bytes!("../assets/small.jpg"))?;
        let (tiles, _) = atlas.pixels.as_chunks::<SIDE>();
        let mut small: Vec<Chart> = tiles.iter().map(|map| Chart::new(256, map)).collect();
        small[BODIES[EARTH].map.tile] = Chart::decode(include_bytes!("../assets/earth-small.jpg"))?;
        let mut stars: Vec<(V3, V3, f32)> = include_bytes!("../assets/stars.bin")
            .chunks_exact(8)
            .map(|star| {
                let part =
                    |at: usize| f32::from(i16::from_le_bytes([star[at], star[at + 1]])) / 32_767.0;
                let magnitude = f32::from(star[6]) / 25.0 - 1.6;
                let light = 10f32.powf(-0.4 * (magnitude - 2.6));
                // The eye sees less of a difference than there is.
                let light = light.powf(0.72);
                (v3(part(0), part(2), part(4)), star_color(f32::from(star[7]) / 100.0 - 0.4), light)
            })
            .collect();
        let saturn = Ring::decode(1.11, 2.33, include_bytes!("../assets/ring.png"))?;
        // Thin and dark, the outermost is the brightest.
        let uranus = (0..240).map(|step| {
            let at = 1.60 + 0.42 * step as f32 / 240.0;
            let line = |place: f32, wide: f32, cover: f32| {
                if (at - place).abs() < wide { cover } else { 0.0 }
            };
            let cover = line(2.0, 0.0045, 0.75)
                + line(1.64, 0.002, 0.25)
                + line(1.75, 0.002, 0.3)
                + line(1.79, 0.002, 0.3)
                + line(1.87, 0.002, 0.3);
            [0.30, 0.32, 0.34, cover]
        });
        let mut seed = 0x9e37_79b9u32;
        let mut chance = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        let belt: Vec<[f32; 4]> = (0..2200)
            .map(|_| {
                let spread = (chance() + chance() + chance()) / 3.0;
                let height = (chance() + chance() - 1.0) * 0.5;
                [
                    chance() * std::f32::consts::TAU,
                    18.9 + 5.4 * spread,
                    height,
                    0.25 + 0.75 * chance().powi(3),
                ]
            })
            .collect();
        // Too faint for the eye and for the list, but there are more of them where the Milky Way is.
        let backdrop = Backdrop::decode(include_bytes!("../assets/sky.jpg"))?;
        for _ in 0..60_000 {
            let direction = v3(chance() - 0.5, chance() - 0.5, chance() - 0.5);
            if !(0.05..0.25).contains(&direction.dot(direction)) {
                continue;
            }
            let direction = direction.unit();
            if chance() < 0.10 + backdrop.light(direction) * 0.9 {
                let light = 0.07 + 0.20 * chance().powi(3);
                stars.push((direction, star_color(chance() * 1.2 - 0.2), light));
            }
        }
        Ok(Self {
            small,
            small_night: Veil::decode(include_bytes!("../assets/night-small.jpg"))?,
            noise: Noise::new(),
            air: Air::new(AIR_SHOWN),
            stars,
            backdrop,
            station: Station::small()?,
            rings: [saturn, Ring::new(1.60, 2.02, uranus)],
            belt,
        })
    }

    pub fn look<'a>(&'a self, index: usize, maps: &'a Maps, moment: &Moment) -> Look<'a> {
        let body = &BODIES[index];
        let earth = &moment.spots[EARTH];
        let moon = between(earth.at, moment.spots[MOON].at).unit();
        let own = maps.owner == Some(index);
        let chart = maps.chart.as_deref().filter(|_| own);
        Look {
            map: chart.unwrap_or(&self.small[body.map.tile]),
            relief: maps.relief.as_deref().filter(|_| own),
            noise: &self.noise,
            ground: body.ground,
            haze: body.haze,
            earth: (index == EARTH).then(|| Living {
                air: &self.air,
                night: Some(maps.night.as_deref().filter(|_| own).unwrap_or(&self.small_night)),
                clouds: maps.clouds.as_deref().filter(|_| own),
                // Slowly on, as the winds carry them.
                drift: ((moment.life * 0.000_006).fract()) as f32,
                flashes: Default::default(),
                // A thin crescent gives next to no light.
                moon: earth.axes.inward(moon)
                    * (0.5 - 0.5 * moon.dot(earth.light)).max(0.0).powf(1.5),
                dark: 0.0,
                noon: 0.0,
            }),
            ring: match index {
                SATURN => Some(&self.rings[0]),
                URANUS => Some(&self.rings[1]),
                _ => None,
            },
            flat: body.flat,
            glimmer: 0.0,
            // After an hour it starts again, or the numbers would get too coarse.
            time: (moment.life % 3600.0) as f32,
            shadows: Default::default(),
        }
    }

    /// Thunderstorms somewhere below the eye: where they flash right now, and how brightly.
    fn flashes(life: f64, below: V3) -> [(V3, f32); 3] {
        std::array::from_fn(|index| {
            let time = life / 1.7 + index as f64 * 0.37;
            let seed = (time.floor() as u32).wrapping_mul(0x9E37_79B1)
                ^ (index as u32).wrapping_mul(0x85EB_CA77);
            let chance = |shift: u32| {
                let mixed = (seed ^ (seed >> 13))
                    .wrapping_mul(0xC2B2_AE35 ^ shift.wrapping_mul(0x1234_5679));
                (mixed ^ (mixed >> 16)) as f32 / u32::MAX as f32
            };
            let side = below.aside();
            let away = side.turned(below, chance(1) * std::f32::consts::TAU);
            let at = below.swing(away, 0.10 + 0.42 * chance(2));
            // It flickers two or three times and is over.
            let part = time.fract() as f32;
            let flicker = (1.0 - part * 5.0).max(0.0) * (0.35 + 0.65 * (part * 70.0).sin().abs());
            (at, flicker * (0.6 + 1.6 * chance(3)))
        })
    }

    /// The moons that are large enough to throw a shadow on their planet.
    fn moon_shadows(moment: &Moment, index: usize) -> [(V3, f32); 4] {
        let spot = &moment.spots[index];
        let mut shadows = [(V3::default(), 0.0); 4];
        let moons = BODIES.iter().zip(&moment.spots).filter(|(body, moon)| {
            matches!(body.course, Course::Moon { of, .. } if of == index)
                && moon.radius > spot.radius * 0.03
        });
        for (shadow, (_, moon)) in shadows.iter_mut().zip(moons) {
            let way = between(spot.at, moon.at) * (1.0 / spot.radius);
            *shadow = (spot.axes.inward(way), moon.radius / spot.radius);
        }
        shadows
    }

    /// Everything as seen in `shot`. `detail` is 1 for a screen of 1080 lines.
    #[expect(clippy::too_many_arguments)]
    pub fn compose<'a>(
        &'a self,
        moment: &Moment,
        maps: &'a Maps,
        shot: &Shot,
        size: (usize, usize),
        focus: Target,
        light: f32,
        threads: usize,
    ) -> (Picture<'a>, Vec<Sight>) {
        let (width, height) = size;
        let (place, eye) = shot.eye(width, height);
        let fine = height as f32 / 1080.0;
        // Above the night side, the eye gets used to it.
        let (dark, noon) = if matches!(focus, Target::Horizon | Target::Station) {
            let earth = &moment.spots[EARTH];
            let above = between(earth.at, place).unit();
            let sun = (above + eye.ahead * 0.35).unit().dot(earth.light);
            (smooth(0.30, -0.25, sun), smooth(0.40, 0.95, sun))
        } else {
            (0.0, 0.0)
        };
        let mut dots = Dots::default();
        let seen = |x: f32, y: f32| {
            x > -8.0 && y > -8.0 && x < width as f32 + 8.0 && y < height as f32 + 8.0
        };
        for (direction, color, light) in &self.stars {
            if let Some((x, y, _)) = eye.project(*direction).filter(|(x, y, _)| seen(*x, *y)) {
                let bright = light.min(2.6);
                dots.push(
                    x,
                    y,
                    *color * ((0.74 + 0.30 * dark) * bright),
                    (0.66 + 0.15 * bright) * fine.max(0.7),
                );
                if *light > 1.6 {
                    dots.push(x, y, *color * (0.022 * light), 3.4 * fine);
                }
            }
        }
        // The Sun is in the middle, so its distance says how much of the system is seen.
        let whole = smooth(24.0, 60.0, shot.distance);
        let mut layers = Vec::new();
        let mut behind = Lines::default();
        let mut front: Vec<(usize, Lines)> = Vec::new();
        if whole > 0.0 {
            for [angle, distance, up, strength] in &self.belt {
                // Kepler: those farther away are slower.
                let years =
                    (moment.days / 365.25) as f32 / (2.7 + (distance - 21.5) * 0.12).powf(1.5);
                let (sin, cos) = (angle + years.fract() * std::f32::consts::TAU).sin_cos();
                let at = between(
                    place,
                    [f64::from(cos * distance), f64::from(sin * distance), f64::from(*up)],
                );
                if let Some((x, y, _)) = eye.project(at).filter(|(x, y, _)| seen(*x, *y)) {
                    dots.push(
                        x,
                        y,
                        v3(0.60, 0.52, 0.44) * (strength * whole * 0.42),
                        0.6 * fine.max(0.8),
                    );
                }
            }
            for body in &BODIES {
                let Course::Planet(number) = body.course else { continue };
                let strength = whole * if number == 8 { 0.16 } else { 0.34 };
                self.orbit(&eye, place, &mut behind, None, body.color, strength, 200, |ahead| {
                    planet_place(number, moment.days, ahead)
                });
            }
        }
        // The paths of the moons that belong to what is looked at.
        let owner = match focus {
            Target::Horizon => Some(EARTH),
            Target::Body(index) => match BODIES[index].course {
                Course::Moon { of, .. } => Some(of),
                Course::Planet(_) => Some(index),
                Course::Rests => None,
            },
            _ => None,
        };
        let close = 1.0 - smooth(8.0, 30.0, shot.distance);
        if let Some(owner) = owner
            && close > 0.0
        {
            let planet = &moment.spots[owner];
            let depth = between(place, planet.at).dot(eye.ahead);
            let mut near = Lines::default();
            for body in &BODIES {
                let Course::Moon { of, distance, .. } = body.course else { continue };
                if of != owner {
                    continue;
                }
                let (_, away) = moon_shown(of, body.radius, distance);
                let now = moment.days;
                self.orbit(
                    &eye,
                    place,
                    &mut behind,
                    Some((&mut near, depth)),
                    body.color,
                    close * 0.20,
                    128,
                    |ahead| {
                        let direction = if of == EARTH {
                            sky::moon(now + ahead * 27.321_66).0
                        } else {
                            moon_direction(
                                &planet.axes,
                                now + moment.life * 0.008,
                                &body.course,
                                ahead,
                            )
                        };
                        moved(planet.at, direction * (away * planet.radius))
                    },
                );
            }
            near.finish(height);
            front.push((owner, near));
        }
        dots.finish();
        layers.push(Layer::Dots(dots));
        behind.finish(height);
        if !behind.is_empty() {
            layers.push(Layer::Lines(behind));
        }
        let mut order: Vec<(f32, Target, V3)> = moment
            .spots
            .iter()
            .enumerate()
            .map(|(index, spot)| (Target::Body(index), between(place, spot.at)))
            .chain(moment.station.map(|station| (Target::Station, between(place, station.at))))
            .map(|(target, at)| (at.length(), target, at))
            .collect();
        order.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let mut sights = Vec::new();
        let mut sun = None;
        for (distance, target, at) in order {
            let Target::Body(index) = target else {
                if let Some(station) = &moment.station
                    && STATION_SPAN / distance * eye.focal > 5.0
                {
                    // Small ones need more points for a pixel, and have the time for it.
                    let fine = if STATION_SPAN / distance * eye.focal > 400.0 { 2 } else { 3 };
                    let light = moment.spots[EARTH].light;
                    let earth = &moment.spots[EARTH];
                    let moon = between(earth.at, moment.spots[MOON].at).unit();
                    let moon = moon * (0.5 - 0.5 * moon.dot(earth.light)).max(0.0).powf(1.5);
                    let sight = station::Sight {
                        eye: &eye,
                        size,
                        at,
                        span: STATION_SPAN,
                        axes: &station.axes,
                        sun: light,
                        day: station.day,
                        moon,
                        fine,
                    };
                    let own = maps.station.as_deref().unwrap_or(&self.station);
                    let sprite = own.draw(&sight, threads);
                    layers.extend(sprite.map(Layer::Sprite));
                }
                sights.extend(Sight::new(&eye, Target::Station, at, STATION_SPAN * 0.4));
                continue;
            };
            let spot = &moment.spots[index];
            // Next to a planet, the others are as far away as they really look.
            let own = match (focus, &BODIES[index].course) {
                (Target::System, _) => true,
                (Target::Station | Target::Horizon, course) => {
                    index == EARTH || matches!(course, Course::Moon { of, .. } if *of == EARTH)
                }
                (_, Course::Moon { of, .. }) => owner == Some(*of),
                (_, Course::Rests) => true,
                (_, Course::Planet(_)) => owner == Some(index),
            };
            let size = spot.radius * if own { 1.0 } else { mix(0.10, 1.0, whole) };
            let radius = size / distance * eye.focal;
            if index == SUN {
                sun = eye.project(at).map(|(x, y, _)| (x, y, radius));
            } else if let Some((x, y, wide)) = &mut sun {
                // How much of the Sun it covers.
                if let Some((px, py, _)) = eye.project(at) {
                    let away = (px - *x).hypot(py - *y);
                    let free = smooth(radius - *wide * 0.6, radius + *wide * 0.6, away);
                    if free < 1.0 {
                        *wide *= free.max(0.02);
                    }
                }
            }
            if radius > 0.25 {
                let mut look = self.look(index, maps, moment);
                if let Some(earth) = &mut look.earth
                    && radius > 60.0
                {
                    let below = spot.axes.inward(-at).unit();
                    earth.flashes = Self::flashes(moment.life, below);
                    (earth.dark, earth.noon) = (dark, noon);
                }
                if owner == Some(index) && index != EARTH {
                    look.shadows = Self::moon_shadows(moment, index);
                }
                // From far away the dark sides would be holes.
                look.glimmer = 0.05 * whole;
                let globe = Globe::new(&eye, look, at, size, &spot.axes, spot.light);
                layers.extend(globe.map(|globe| Layer::Globe(Box::new(globe))));
                sights.extend(Sight::new(&eye, target, at, size));
            }
            if let Some(found) = front.iter().position(|(owner, _)| *owner == index) {
                layers.push(Layer::Lines(front.swap_remove(found).1));
            }
        }
        // They are sorted from far to near.
        for index in 0..sights.len() {
            let Sight { at, .. } = sights[index];
            sights[index].is_hidden = sights[index + 1..].iter().any(|near: &Sight| {
                (at.0 - near.at.0).hypot(at.1 - near.at.1) < near.radius * 0.97
            });
        }
        let glare = sun.map(|(x, y, radius)| Glare {
            at: (x, y),
            radius,
            strength: mix(0.85, 0.24, globe::closeness(radius)),
        });
        let picture =
            Picture { width, height, eye, backdrop: Some(&self.backdrop), layers, glare, light };
        (picture, sights)
    }

    /// A point on a globe, given as a direction from its middle, as it was seen, and how clearly.
    pub fn where_is(&self, globe: &Sight, up: V3) -> Option<((f32, f32), f32)> {
        let at = globe.place + up * globe.size;
        let facing = -at.unit().dot(up);
        let (x, y, _) = globe.eye.project(at)?;
        // The picture may have been enlarged since.
        let (middle, ..) = globe.eye.project(globe.place)?;
        let by = if middle.abs() > 1.0 { globe.at.0 / middle } else { 1.0 };
        (facing > 0.02).then_some(((x * by, y * by), smooth(0.02, 0.25, facing)))
    }

    /// One closed path, brighter right behind what flies there. `ahead` is a share of the way.
    #[expect(clippy::too_many_arguments)]
    fn orbit(
        &self,
        eye: &Eye,
        place: Place,
        behind: &mut Lines,
        mut near: Option<(&mut Lines, f32)>,
        color: V3,
        strength: f32,
        steps: usize,
        at: impl Fn(f64) -> Place,
    ) {
        let light = |step: usize| {
            let share = step as f32 / steps as f32;
            strength * (0.22 + 0.78 * share * share * share)
        };
        let mut before = None;
        for step in 0..=steps {
            let point = between(place, at(step as f64 / steps as f64));
            let now = eye.project(point);
            if let (Some(from), Some(to)) = (before, now) {
                let (from, to): ((f32, f32, f32), (f32, f32, f32)) = (from, to);
                let light = (light(step - 1), light(step));
                let lines = match &mut near {
                    Some((near, depth)) if to.2 < *depth => &mut **near,
                    _ => &mut *behind,
                };
                lines.push((from.0, from.1), (to.0, to.1), color, light);
            }
            before = now;
        }
    }
}

/// Something that can be pointed at.
#[derive(Debug, Clone, Copy)]
pub struct Sight {
    pub target: Target,
    pub at: (f32, f32),
    /// In pixels.
    pub radius: f32,
    /// Something nearer is in front of it.
    pub is_hidden: bool,
    /// How it was seen.
    eye: Eye,
    place: V3,
    size: f32,
}

impl Sight {
    fn new(eye: &Eye, target: Target, at: V3, radius: f32) -> Option<Self> {
        let (x, y, depth) = eye.project(at)?;
        Some(Self {
            target,
            at: (x, y),
            radius: radius / depth * eye.focal,
            is_hidden: false,
            eye: *eye,
            place: at,
            size: radius,
        })
    }
}

/// The usual look at something. `home` is the place of the user on the Earth.
pub fn shot(moment: &Moment, target: Target, home: Option<(f64, f64)>) -> Shot {
    let north = v3(0.0, 0.0, 1.0);
    match target {
        Target::System => {
            // From the side where most planets are in the picture and none is behind the clock.
            let look = |around: f32| Shot {
                at: [0.0; 3],
                from: seen_from(around, 0.40),
                distance: 104.0,
                up: north,
                shift: (0.0, 0.10),
            };
            let good = |around: f32| -> f32 {
                let shot = look(around);
                let (place, eye) = shot.eye(1920, 1080);
                (1..=8usize)
                    .filter_map(|index| {
                        let spot = &moment.spots[index];
                        let at = between(place, spot.at);
                        let (x, y, _) = eye.project(at)?;
                        let edge = (x - 60.0).min(1860.0 - x).min(y - 30.0).min(940.0 - y);
                        let clock = (y - 400.0).max((x - 960.0).abs() - 260.0);
                        let free = (edge.min(clock) / 60.0).clamp(-1.0, 1.0);
                        // Large ones look best when their bright side is seen.
                        let bright = -at.unit().dot(spot.light) * spot.radius.min(1.5);
                        Some(free * 1.4 + bright)
                    })
                    .sum()
            };
            let best = (0..72).map(|step| step as f32 / 72.0 * std::f32::consts::TAU);
            look(best.max_by(|a, b| good(*a).total_cmp(&good(*b))).unwrap_or(0.6))
        }
        // The page keeps the way of this one.
        Target::Horizon => horizon(moment, &Path::new(moment, home), 0.0, (0.0, 0.0), 1.0),
        Target::Station => {
            let Some(station) = &moment.station else {
                return shot(moment, Target::Body(EARTH), home);
            };
            let up = station.axes.z;
            // From behind and above, on the side of the Sun.
            let sun = moment.spots[EARTH].light;
            let side = if sun.dot(station.axes.x) < 0.0 { -1.0 } else { 1.0 };
            let level = (station.axes.x * (0.75 * side) - station.axes.y * 0.66).unit();
            Shot {
                at: station.at,
                from: (level * 0.90 + up * 0.44).unit(),
                distance: STATION_SPAN * 2.15,
                up,
                shift: (-0.21, 0.10),
            }
        }
        Target::Body(SUN) => Shot {
            at: [0.0; 3],
            from: seen_from(0.6, 0.12),
            distance: 14.0,
            up: north,
            shift: (-0.27, 0.11),
        },
        Target::Body(index) => {
            let spot = &moment.spots[index];
            let reach = match index {
                SATURN => 8.2,
                URANUS => 7.2,
                _ => 5.8,
            };
            let (from, up) = if index == EARTH {
                let axis = spot.axes.z;
                let place = home.unwrap_or((25.0, 20.0));
                let over = spot.axes.outward(sky::on_globe(place.0 * 0.8, place.1));
                // At night, turned until some day is seen.
                let angle = over.dot(spot.light).clamp(-1.0, 1.0).acos();
                let most = 1.35f32;
                let share = ((angle - most) / angle.max(0.01)).clamp(0.0, 0.42);
                (over.swing(spot.light, share), axis)
            } else {
                // Lit from the side, so that it looks round.
                let beside = spot.light.turned(north, -0.95);
                let from = if index == SATURN {
                    // From the side of the rings that has light, and high enough to see them.
                    let axis = spot.axes.z;
                    let side = if axis.dot(spot.light) < 0.0 { -1.0 } else { 1.0 };
                    let level = (beside - axis * axis.dot(beside)).unit();
                    level * 0.92 + axis * (0.39 * side)
                } else {
                    beside.mix(north, 0.20)
                };
                (from.unit(), north)
            };
            Shot { at: spot.at, from, distance: spot.radius * reach, up, shift: (-0.27, 0.11) }
        }
    }
}

/// A flight around the Earth, in the directions of the globe, so that it goes on over the same land
/// however the Earth turns.
#[derive(Debug, Clone, Copy)]
pub struct Path {
    start: V3,
    /// It goes around this.
    axis: V3,
}

impl Path {
    /// Over the home of the user, with the light from the side, or toward the first light at night.
    pub fn new(moment: &Moment, home: Option<(f64, f64)>) -> Self {
        let earth = &moment.spots[EARTH];
        let (latitude, longitude) = home.unwrap_or((25.0, 20.0));
        let home = sky::on_globe(latitude, longitude);
        let sun = earth.axes.inward(earth.light);
        let toward = (sun - home * sun.dot(home)).unit();
        let height = sun.dot(home);
        // By day the light comes from the side. At night, morning is ahead, but not in the middle: that
        // is where the clock is.
        let turn = if height > 0.12 { 1.75 } else { 0.62 };
        let (left, right) = (toward.turned(home, turn), toward.turned(home, -turn));
        // Away from the poles, where there is more to see than ice.
        let ahead = if (left.z + home.z).abs() < (right.z + home.z).abs() { left } else { right };
        let axis = home.cross(ahead).unit();
        // It begins a little behind, so that home lies ahead and below.
        Self { start: home.turned(axis, -0.44), axis }
    }
}

/// The view from there after a part of the way, in radians. `turned` is by how much the user looks
/// aside, and further down or up.
pub fn horizon(moment: &Moment, path: &Path, way: f32, turned: (f32, f32), zoom: f32) -> Shot {
    let earth = &moment.spots[EARTH];
    let up = path.start.turned(path.axis, way);
    let ahead = path.axis.cross(up).turned(up, -turned.0);
    let (up, ahead) = (earth.axes.outward(up), earth.axes.outward(ahead));
    let height = (0.56 * zoom).clamp(0.20, 2.2);
    // The point of the blue line straight ahead.
    let down = (1.0 / (1.0 + height)).acos();
    let edge = up * down.cos() + ahead * down.sin();
    let eye = up * (1.0 + height) - edge;
    Shot {
        at: moved(earth.at, edge * earth.radius),
        from: eye.unit(),
        distance: eye.length() * earth.radius,
        up,
        shift: (0.0, (0.105 + turned.1 * 0.35).clamp(-0.40, 0.45)),
    }
}

/// Around, and above the plane of the planets, in radians.
pub fn seen_from(around: f32, above: f32) -> V3 {
    let ((sin, cos), (up, level)) = (around.sin_cos(), above.sin_cos());
    v3(cos * level, sin * level, up)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: &str = "1 25544U 98067A   26360.66968306  .00005637  00000+0  10664-3 0  9991\n\
        2 25544  51.6322  67.3895 0006566 170.3643 189.7473 15.50007816601599";

    fn moment() -> Moment {
        Moment::new(9_857.0, 20.0, Satellite::parse(LINES).as_ref())
    }

    #[test]
    fn nothing_touches() {
        let moment = moment();
        for (index, one) in moment.spots.iter().enumerate() {
            for (other, two) in moment.spots.iter().enumerate().skip(index + 1) {
                let away = between(one.at, two.at).length();
                let (a, b) = (BODIES[index].name, BODIES[other].name);
                assert!(away > one.radius + two.radius, "{a} and {b}: {away}");
            }
        }
    }

    #[test]
    fn a_flight_begins_and_ends_right() {
        let moment = moment();
        let from = shot(&moment, Target::System, None);
        for target in [Target::Body(EARTH), Target::Body(SATURN), Target::Station] {
            let to = shot(&moment, target, Some((33.0, 44.0)));
            let (start, end) = (from.toward(&to, 0.0), from.toward(&to, 1.0));
            assert!((start.distance - from.distance).abs() < 0.01);
            assert!((end.distance / to.distance - 1.0).abs() < 1e-3);
            assert!(between(end.at, to.at).length() < to.distance * 1e-3);
            for step in 0..20 {
                let shot = from.toward(&to, step as f32 / 20.0);
                assert!(shot.distance.is_finite() && (shot.from.length() - 1.0).abs() < 1e-3);
            }
        }
    }

    /// `cargo test -p rs-orbit --release -- --ignored --nocapture where_the_time_goes`
    #[test]
    #[ignore = "measures"]
    fn where_the_time_goes() {
        // SAFETY: for this thread, until it ends.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let world = World::load().unwrap();
        let moment = moment();
        let mut pixels = vec![0u32; 1920 * 1080];
        for target in [
            Target::System,
            Target::Body(EARTH),
            Target::Body(SATURN),
            Target::Body(5),
            Target::Station,
            Target::Horizon,
        ] {
            let maps = crate::maps::load(target, crate::maps::Detail::Near, false);
            let shot = shot(&moment, target, Some((48.9, 2.4)));
            let mut measure = |name: &str, change: &dyn Fn(&mut Picture<'_>)| {
                let mut best = f64::MAX;
                for _ in 0..6 {
                    let (mut picture, _) =
                        world.compose(&moment, &maps, &shot, (1920, 1080), target, 1.0, 1);
                    change(&mut picture);
                    let started = std::time::Instant::now();
                    picture.draw(&mut pixels, 1);
                    best = best.min(started.elapsed().as_secs_f64() * 1000.0);
                }
                print!("  {name} {best:.1}");
            };
            print!("{target:?}:");
            let bare = |picture: &mut Picture<'_>| {
                picture.layers.clear();
                picture.glare = None;
                picture.backdrop = None;
            };
            measure("all", &|_| {});
            measure("bare", &bare);
            measure("backdrop", &|picture| {
                picture.layers.clear();
                picture.glare = None;
            });
            measure("glare", &|picture| {
                picture.layers.clear();
                picture.backdrop = None;
            });
            for (kind, name) in ["dots", "lines", "globes", "sprite"].into_iter().enumerate() {
                measure(name, &|picture| {
                    picture.glare = None;
                    picture.backdrop = None;
                    picture.layers.retain(|layer| {
                        kind == match layer {
                            Layer::Dots(_) => 0,
                            Layer::Lines(_) => 1,
                            Layer::Globe(_) => 2,
                            Layer::Sprite(_) => 3,
                        }
                    });
                });
            }
            let started = std::time::Instant::now();
            for _ in 0..10 {
                let _ = world.compose(&moment, &maps, &shot, (1920, 1080), target, 1.0, 1);
            }
            println!("  compose {:.1} ms", started.elapsed().as_secs_f64() * 100.0);
        }
    }

    /// `RS_PICTURES=folder cargo test -p rs-orbit --release -- --ignored pictures`
    #[test]
    #[ignore = "writes pictures to look at"]
    fn pictures() {
        let folder = std::env::var("RS_PICTURES").unwrap();
        // SAFETY: for this thread, until it ends.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let started = std::time::Instant::now();
        let world = World::load().unwrap();
        println!("world {:?}", started.elapsed());
        let only = std::env::var("RS_ONLY").unwrap_or_default();
        for (name, target) in [
            ("system", Target::System),
            ("sun", Target::Body(SUN)),
            ("mercury", Target::Body(1)),
            ("venus", Target::Body(2)),
            ("earth", Target::Body(EARTH)),
            ("mars", Target::Body(4)),
            ("jupiter", Target::Body(5)),
            ("saturn", Target::Body(SATURN)),
            ("uranus", Target::Body(URANUS)),
            ("neptune", Target::Body(8)),
            ("pluto", Target::Body(9)),
            ("moon", Target::Body(10)),
            ("io", Target::Body(11)),
            ("station", Target::Station),
            ("horizon", Target::Horizon),
            ("way0.8", Target::Horizon),
            ("way1.7", Target::Horizon),
            ("way2.6", Target::Horizon),
            ("way3.6", Target::Horizon),
            ("way4.4", Target::Horizon),
            ("way5.4", Target::Horizon),
        ]
        // Of the station, as minutes later, turned to the side, up, and how near.
        .into_iter()
        .chain(
            only.split(',')
                .filter(|name| name.starts_with("st_"))
                .map(|name| (name, Target::Station)),
        ) {
            if !only.is_empty() && !only.split(',').any(|one| one == name) {
                continue;
            }
            let turned: Vec<f32> = name
                .strip_prefix("st_")
                .map(|rest| rest.split('_').map(|part| part.parse().unwrap()).collect())
                .unwrap_or_default();
            let moment = match turned.first() {
                Some(minutes) => Moment::new(
                    9_857.0 + f64::from(*minutes) / 1440.0,
                    20.0,
                    Satellite::parse(LINES).as_ref(),
                ),
                None => moment(),
            };
            let started = std::time::Instant::now();
            let maps = crate::maps::load(
                target,
                crate::maps::Detail::Near,
                std::env::var("RS_ONLINE").is_ok(),
            );
            let loaded = started.elapsed();
            let home = Some((48.9, 2.4));
            let shot = match name.strip_prefix("way") {
                Some(way) => {
                    let path = Path::new(&moment, home);
                    horizon(&moment, &path, way.parse().unwrap(), (0.0, 0.0), 1.0)
                }
                None => shot(&moment, target, home),
            };
            let mut shot = shot;
            if let [_, around, above, zoom] = turned[..] {
                let from = shot.from.turned(shot.up, around);
                shot.from = from.turned(from.cross(shot.up).unit(), above).unit();
                shot.distance *= zoom;
            }
            let (width, height) = (1920, 1080);
            let mut pixels = vec![0u32; width * height];
            let mut times = Vec::new();
            for threads in [1, 4, 8] {
                let started = std::time::Instant::now();
                for _ in 0..5 {
                    let (picture, _) =
                        world.compose(&moment, &maps, &shot, (width, height), target, 1.0, threads);
                    picture.draw(&mut pixels, threads);
                }
                times.push(format!("{threads}: {:.1} ms", started.elapsed().as_secs_f64() * 200.0));
            }
            println!("{name:8} maps {loaded:.0?}, {}", times.join(", "));
            let png = rs_ui::image::Image::new(width, height, pixels).to_png().unwrap();
            std::fs::write(format!("{folder}/{name}.png"), png).unwrap();
        }
    }
}
