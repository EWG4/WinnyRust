//! The air of the Earth: why the sky is blue, the rim is a thin bright line, and dusk is red.
//!
//! Worked out once when the program starts. Sunlight is followed through the air to every place
//! along the way of the eye, and what the air throws aside there reaches the eye through the rest of
//! it (single scattering). What comes out are small tables, so a pixel only has to look it up.

use crate::lanes::{F8, Four, P8, p8};

/// Meters.
const RADIUS: f32 = 6_371_000.0;
const TOP: f32 = 84_000.0;
/// What air and haze throw aside in a meter at sea level, for red, green and blue.
const AIR: [f32; 3] = [5.8e-6, 13.5e-6, 33.1e-6];
const HAZE: f32 = 5.0e-6;
const AIR_HEIGHT: f32 = 8_000.0;
const HAZE_HEIGHT: f32 = 1_400.0;
/// Ozone takes green and red away. Without it, twilight would be yellow instead of blue.
const OZONE: [f32; 3] = [0.65e-6, 1.88e-6, 0.085e-6];

const HEIGHTS: usize = 32;
const SUNS: usize = 96;
const VIEWS: usize = 32;
/// The Sun is followed until it is this far below the horizon, as a sine.
const LOWEST: f32 = -0.34;

pub struct Air {
    /// How much thicker the air is drawn. As it is, it would be one or two pixels.
    pub thick: f32,
    /// By height of the Sun and by how steeply the eye looks down: what the air adds.
    ground: Vec<[f32; 4]>,
    /// By how steeply the eye looks down: what comes through.
    clear: Vec<[f32; 4]>,
    /// By height of the Sun at the lowest point of the way, and by the height of that point.
    rim: Vec<[f32; 4]>,
    /// Sunlight on the ground, and light from the sky.
    sun: Vec<[f32; 4]>,
    sky: Vec<[f32; 4]>,
}

/// How dense air and haze are at a height, and the ozone.
fn density(height: f32) -> [f32; 3] {
    let ozone = (1.0 - (height - 25_000.0).abs() / 15_000.0).max(0.0);
    [(-height / AIR_HEIGHT).exp(), (-height / HAZE_HEIGHT).exp(), ozone]
}

/// What is left of light after this much air, haze and ozone.
fn left(depth: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|color| {
        (-(AIR[color] * depth[0] + HAZE * 1.1 * depth[1] + OZONE[color] * depth[2])).exp()
    })
}

/// How far it is from a height to the top of the air, `up` being the cosine to straight up.
fn way_out(height: f32, up: f32, top: f32) -> f32 {
    let from = RADIUS + height;
    let middle = -from * up;
    middle + (middle * middle - from * from + top * top).max(0.0).sqrt()
}

/// All the air between a height and the Sun. `None` if the Earth is in between.
fn toward_sun(height: f32, up: f32) -> Option<[f32; 3]> {
    let from = RADIUS + height;
    if up < 0.0 && from * (1.0 - up * up).max(0.0).sqrt() < RADIUS {
        return None;
    }
    const STEPS: usize = 40;
    let step = way_out(height, up, RADIUS + TOP) / STEPS as f32;
    let mut sum = [0.0f32; 3];
    for index in 0..STEPS {
        let way = (index as f32 + 0.5) * step;
        let height = (from * from + way * way + 2.0 * from * way * up).sqrt() - RADIUS;
        let here = density(height.max(0.0));
        sum = std::array::from_fn(|part| sum[part] + here[part] * step);
    }
    Some(sum)
}

/// The same from a table, for speed.
struct Sunlight(Vec<Option<[f32; 3]>>);

impl Sunlight {
    fn new() -> Self {
        let table = (0..HEIGHTS * SUNS).map(|index| {
            let height = ((index / SUNS) as f32 / (HEIGHTS - 1) as f32).powi(2) * TOP;
            toward_sun(height, (index % SUNS) as f32 / (SUNS - 1) as f32 * 2.0 - 1.0)
        });
        Self(table.collect())
    }

    fn at(&self, height: f32, up: f32) -> [f32; 3] {
        let row = (height / TOP).clamp(0.0, 1.0).sqrt() * (HEIGHTS - 1) as f32;
        let column = (up * 0.5 + 0.5).clamp(0.0, 1.0) * (SUNS - 1) as f32;
        let (r, c) = ((row as usize).min(HEIGHTS - 2), (column as usize).min(SUNS - 2));
        let (down, across) = (row - r as f32, column - c as f32);
        let mut sum = [0.0f32; 3];
        for (index, share) in [
            (r * SUNS + c, (1.0 - down) * (1.0 - across)),
            (r * SUNS + c + 1, (1.0 - down) * across),
            ((r + 1) * SUNS + c, down * (1.0 - across)),
            ((r + 1) * SUNS + c + 1, down * across),
        ] {
            if let Some(depth) = self.0[index] {
                let light = left(depth);
                sum = std::array::from_fn(|color| sum[color] + light[color] * share);
            }
        }
        sum
    }
}

/// Light that the air adds along a way, with the haze in the last place, and the air on that way.
/// `at` says for a distance how high it is there and how high the Sun stands.
fn along(
    length: f32,
    steps: usize,
    sunlight: &Sunlight,
    at: impl Fn(f32) -> (f32, f32),
) -> ([f32; 4], [f32; 3]) {
    let step = length / steps as f32;
    let (mut light, mut passed) = ([0.0f32; 4], [0.0f32; 3]);
    for index in 0..steps {
        let (height, sun) = at((index as f32 + 0.5) * step);
        let here = density(height.max(0.0)).map(|part| part * step);
        let middle = std::array::from_fn(|part| passed[part] + 0.5 * here[part]);
        let (back, from_sun) = (left(middle), sunlight.at(height.max(0.0), sun));
        for color in 0..3 {
            light[color] += here[0] * AIR[color] * back[color] * from_sun[color];
        }
        light[3] += here[1] * HAZE * back[1] * from_sun[1];
        passed = std::array::from_fn(|part| passed[part] + here[part]);
    }
    (light, passed)
}

fn sun_at(index: usize) -> f32 {
    LOWEST + (1.0 - LOWEST) * (index as f32 / (SUNS - 1) as f32).powi(2)
}

fn view_at(index: usize) -> f32 {
    ((index as f32 + 0.35) / (VIEWS as f32 - 0.65)).powi(2)
}

/// Light that is thrown aside more than once ends up blue: what the long way has taken away comes back
/// from all sides.
fn again(light: [f32; 4]) -> [f32; 4] {
    let mean = (light[0] + light[1] + light[2]) / 3.0;
    let share = mean / (mean + 0.10);
    let sky = [0.34, 0.92, 1.74];
    [0, 1, 2, 3].map(|part| {
        if part == 3 {
            light[3]
        } else {
            light[part] * (1.0 - 0.62 * share) + mean * sky[part] * 0.72 * share
        }
    })
}

impl Air {
    pub fn new(thick: f32) -> Self {
        /// Brings the Sun to the brightness of the maps.
        const BRIGHT: f32 = 3.2;
        let sunlight = Sunlight::new();
        let three = |color: [f32; 3]| [color[0], color[1], color[2], 0.0];
        let mut ground = Vec::with_capacity(SUNS * VIEWS);
        let mut clear = Vec::with_capacity(VIEWS);
        for view in (0..VIEWS).map(view_at) {
            let length = way_out(0.0, view, RADIUS + TOP);
            for sun in (0..SUNS).map(sun_at) {
                // From above down to the ground.
                let (mut light, passed) = along(length, 28, &sunlight, |way| {
                    let way = length - way;
                    let distance = (RADIUS * RADIUS + way * way + 2.0 * RADIUS * way * view).sqrt();
                    // The Sun stands nearly as high all along the way.
                    (distance - RADIUS, sun)
                });
                light = light.map(|part| part * BRIGHT * 0.32);
                ground.push(again(light));
                if clear.len() * SUNS < ground.len() {
                    clear.push(three(left(passed)));
                }
            }
        }
        let mut rim = Vec::with_capacity(SUNS * VIEWS);
        for index in 0..VIEWS {
            let lowest = RADIUS + (index as f32 / (VIEWS - 1) as f32).powi(2) * TOP;
            let half = ((RADIUS + TOP).powi(2) - lowest * lowest).max(0.0).sqrt();
            for sun in (0..SUNS).map(sun_at) {
                let (light, _) = along(2.0 * half, 40, &sunlight, |way| {
                    let way = way - half;
                    let distance = (lowest * lowest + way * way).sqrt();
                    (distance - RADIUS, sun * lowest / distance)
                });
                rim.push(again(light.map(|part| part * BRIGHT * 0.32)));
            }
        }
        // A camera takes the color of the light for white, so that much of it is left out.
        let sun: Vec<[f32; 4]> = (0..SUNS)
            .map(|index| three(sunlight.at(0.0, sun_at(index)).map(|part| part.powf(0.55))))
            .collect();
        let sky = (0..SUNS).map(|index| {
            // Straight up, and what comes from the sides is brighter and paler.
            let (light, _) = along(TOP, 24, &sunlight, |way| (way, sun_at(index)));
            let mean = (light[0] + light[1] + light[2]) / 3.0;
            [0, 1, 2, 3].map(|color| (light[color.min(2)] * 0.7 + mean * 0.5) * 2.4)
        });
        let sky = sky.collect();
        Self { thick, ground, clear, rim, sun, sky }
    }

    /// How high the air reaches, in radii of the Earth.
    pub fn reach(&self) -> f32 {
        TOP / RADIUS * self.thick
    }

    #[inline(always)]
    fn sun_place(sun: F8) -> F8 {
        ((sun - LOWEST) * (1.0 / (1.0 - LOWEST))).unit().sqrt() * (SUNS - 1) as f32
    }

    /// Sunlight on the ground and light from the sky, for the sine of the height of the Sun.
    #[inline(always)]
    pub fn light(&self, sun: F8) -> (P8, P8) {
        let place = Self::sun_place(sun);
        let row = |table: &[[f32; 4]]| color(line(table, place));
        (row(&self.sun), row(&self.sky))
    }

    /// Only the sunlight.
    #[inline(always)]
    pub fn sunlight(&self, sun: F8) -> P8 {
        color(line(&self.sun, Self::sun_place(sun)))
    }

    /// What the air adds in front of the ground, the haze in it, and what comes through. `view` is
    /// the cosine between the eye and straight up.
    #[inline(always)]
    pub fn before(&self, view: F8, sun: F8) -> (P8, F8, P8) {
        let row = view.unit().sqrt() * (VIEWS as f32 - 0.65) - 0.35;
        let light = table(&self.ground, SUNS, row, Self::sun_place(sun));
        (color(light), light[3], color(line(&self.clear, row)))
    }

    /// Beside the Earth: what the air adds at a height above the ground, in radii.
    #[inline(always)]
    pub fn beside(&self, height: F8, sun: F8) -> (P8, F8) {
        let share = height * (1.0 / self.reach());
        let row = share.unit().sqrt() * (VIEWS - 1) as f32;
        let light = table(&self.rim, SUNS, row, Self::sun_place(sun));
        // It ends softly.
        let edge = (crate::lanes::f8(1.0) - share).unit().min(0.2) * 5.0;
        (color(light) * edge, light[3] * edge)
    }
}

#[inline(always)]
fn color([red, green, blue, _]: [F8; 4]) -> P8 {
    p8(red, green, blue)
}

/// Between two entries of a list.
#[inline(always)]
fn line(list: &[[f32; 4]], place: F8) -> [F8; 4] {
    let place = place.max(0.0);
    let (index, place) = (place.whole(), place.array());
    Four::turned(std::array::from_fn(|lane| {
        let index = (index[lane] as usize).min(list.len() - 2);
        let share = (place[lane] - index as f32).min(1.0);
        Four::between(&list[index], &list[index + 1], share)
    }))
}

/// Between four entries of a table.
#[inline(always)]
fn table(list: &[[f32; 4]], width: usize, row: F8, column: F8) -> [F8; 4] {
    let rows = list.len() / width;
    let (row, column) = (row.max(0.0), column.max(0.0));
    let (r, c) = (row.whole(), column.whole());
    let (row, column) = (row.array(), column.array());
    Four::turned(std::array::from_fn(|lane| {
        let (r, c) = ((r[lane] as usize).min(rows - 2), (c[lane] as usize).min(width - 2));
        let (down, across) = ((row[lane] - r as f32).min(1.0), (column[lane] - c as f32).min(1.0));
        let start = r * width + c;
        let upper = Four::between(&list[start], &list[start + 1], across);
        let lower = Four::between(&list[start + width], &list[start + width + 1], across);
        upper.mix(lower, down)
    }))
}

/// How much of the light goes on nearly straight, for the cosine between its way and that of the eye.
/// Haze does that, so the air shines around the Sun.
#[inline(always)]
pub fn ahead(cosine: F8) -> F8 {
    const G: f32 = 0.78;
    let base = (crate::lanes::f8(1.0 + G * G) - cosine * (2.0 * G)).max(0.01);
    crate::lanes::f8((1.0 - G * G) * 1.6) / (base * base.sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lanes::f8;

    #[test]
    fn the_sky_has_its_colors() {
        let air = Air::new(1.0);
        let at = |sun: f32| {
            let (sun, sky) = air.light(f8(sun));
            (
                [sun.x.array()[0], sun.y.array()[0], sun.z.array()[0]],
                [sky.x.array()[0], sky.y.array()[0], sky.z.array()[0]],
            )
        };
        let (noon, sky) = at(1.0);
        assert!(noon[0] > 0.85 && noon[2] > 0.7, "{noon:?}");
        assert!(sky[2] > sky[0] * 1.3, "blue: {sky:?}");
        let (evening, _) = at(0.02);
        assert!(evening[0] > 4.0 * evening[2] && evening[0] < noon[0], "red: {evening:?}");
        let (night, _) = at(-0.2);
        assert_eq!(night, [0.0; 3]);
    }

    #[test]
    fn the_rim_is_a_thin_blue_line() {
        let air = Air::new(1.0);
        let at = |height: f32, sun: f32| {
            let (light, _) = air.beside(f8(height * air.reach()), f8(sun));
            [light.x.array()[0], light.y.array()[0], light.z.array()[0]]
        };
        let (low, high) = (at(0.15, 0.6), at(0.6, 0.6));
        assert!(low[2] > 6.0 * high[2] && high[2] > 2.0 * high[0], "{low:?} {high:?}");
        assert!(at(1.0, 0.6)[2] < 1e-4);
        assert!(at(0.1, -0.33)[2] < 0.01);
    }
}
