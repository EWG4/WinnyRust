//! Where everything is at a given time.
//!
//! Planets: the approximate elements of E. M. Standish (JPL, 1800 to 2050), good to a few minutes of
//! arc. The Moon: the largest terms of Meeus, Astronomical Algorithms. Rotation: the report of the
//! IAU working group from 2009. All directions are in the ecliptic, x to the spring equinox.

use crate::math::{Axes, V3, v3};

const TAU: f64 = std::f64::consts::TAU;
/// Of the axis of the Earth.
const TILT: f64 = 23.436_f64;
/// Kilometers.
pub const EARTH: f64 = 6371.0;
pub const AU: f64 = 149_597_870.7;

/// Days since noon of 1 January 2000, from seconds since 1970.
pub fn days(unix: f64) -> f64 {
    unix / 86_400.0 - 10_957.5
}

/// Semi-major axis, eccentricity, inclination, mean longitude, longitude of perihelion and of the
/// ascending node, each with its change in a century.
type Elements = [(f64, f64); 6];

#[rustfmt::skip]
const PLANETS: [Elements; 9] = [
    [(0.38709927, 0.00000037), (0.20563593, 0.00001906), (7.00497902, -0.00594749), (252.25032350, 149472.67411175), (77.45779628, 0.16047689), (48.33076593, -0.12534081)],
    [(0.72333566, 0.00000390), (0.00677672, -0.00004107), (3.39467605, -0.00078890), (181.97909950, 58517.81538729), (131.60246718, 0.00268329), (76.67984255, -0.27769418)],
    [(1.00000261, 0.00000562), (0.01671123, -0.00004392), (-0.00001531, -0.01294668), (100.46457166, 35999.37244981), (102.93768193, 0.32327364), (0.0, 0.0)],
    [(1.52371034, 0.00001847), (0.09339410, 0.00007882), (1.84969142, -0.00813131), (-4.55343205, 19140.30268499), (-23.94362959, 0.44441088), (49.55953891, -0.29257343)],
    [(5.20288700, -0.00011607), (0.04838624, -0.00013253), (1.30439695, -0.00183714), (34.39644051, 3034.74612775), (14.72847983, 0.21252668), (100.47390909, 0.20469106)],
    [(9.53667594, -0.00125060), (0.05386179, -0.00050991), (2.48599187, 0.00193609), (49.95424423, 1222.49362201), (92.59887831, -0.41897216), (113.66242448, -0.28867794)],
    [(19.18916464, -0.00196176), (0.04725744, -0.00004397), (0.77263783, -0.00242939), (313.23810451, 428.48202785), (170.95427630, 0.40805281), (74.01692503, 0.04240589)],
    [(30.06992276, 0.00026291), (0.00859048, 0.00005105), (1.77004347, 0.00035372), (-55.12002969, 218.45945325), (44.96476227, -0.32241464), (131.78422574, -0.00508664)],
    [(39.48211675, -0.00031596), (0.24882730, 0.00005170), (17.14001206, 0.00004818), (238.92903833, 145.20780515), (224.06891629, -0.04062942), (110.30393684, -0.01183482)],
];

fn anomaly(mean: f64, eccentricity: f64) -> f64 {
    let mut angle = mean + eccentricity * mean.sin();
    for _ in 0..6 {
        angle -= (angle - eccentricity * angle.sin() - mean) / (1.0 - eccentricity * angle.cos());
    }
    angle
}

/// The angles of an orbit in space.
fn into_space(x: f64, y: f64, perihelion: f64, tilt: f64, node: f64) -> [f64; 3] {
    let ((sw, cw), (si, ci), (sn, cn)) = (perihelion.sin_cos(), tilt.sin_cos(), node.sin_cos());
    [
        (cw * cn - sw * sn * ci) * x + (-sw * cn - cw * sn * ci) * y,
        (cw * sn + sw * cn * ci) * x + (-sw * sn + cw * cn * ci) * y,
        sw * si * x + cw * si * y,
    ]
}

/// Where a planet is, in distances of the Earth from the Sun. `ahead` goes around the orbit, by a
/// share of it, without moving time.
pub fn planet(index: usize, days: f64, ahead: f64) -> [f64; 3] {
    let centuries = days / 36_525.0;
    let [a, e, tilt, longitude, perihelion, node] =
        PLANETS[index].map(|(start, change)| start + change * centuries);
    // The equinox moves as well.
    let equinox = 1.396_971 * centuries;
    let mean = (longitude - perihelion).to_radians().rem_euclid(TAU) + ahead * TAU;
    let angle = anomaly(mean, e);
    let (x, y) = (a * (angle.cos() - e), a * (1.0 - e * e).sqrt() * angle.sin());
    let node = node + if index == 2 { 0.0 } else { equinox };
    let perihelion = perihelion + equinox;
    into_space(x, y, (perihelion - node).to_radians(), tilt.to_radians(), node.to_radians())
}

pub fn length(v: [f64; 3]) -> f64 {
    v.iter().map(|part| part * part).sum::<f64>().sqrt()
}

pub fn direction(v: [f64; 3]) -> V3 {
    let length = length(v).max(1e-30);
    v3((v[0] / length) as f32, (v[1] / length) as f32, (v[2] / length) as f32)
}

/// The Moon from the Earth: direction, and distance in kilometers.
pub fn moon(days: f64) -> (V3, f64) {
    let t = days / 36_525.0;
    let angle = |start: f64, change: f64| (start + change * t).to_radians().rem_euclid(TAU);
    let mean = angle(218.316_447_7, 481_267.881_234_21);
    let d = angle(297.850_192_1, 445_267.111_403_4);
    let sun = angle(357.529_109_2, 35_999.050_290_9);
    let m = angle(134.963_396_4, 477_198.867_505_5);
    let f = angle(93.272_095_0, 483_202.017_523_3);
    let longitude = mean
        + (6.288_774 * m.sin()
            + 1.274_027 * (2.0 * d - m).sin()
            + 0.658_314 * (2.0 * d).sin()
            + 0.213_618 * (2.0 * m).sin()
            - 0.185_116 * sun.sin()
            - 0.114_332 * (2.0 * f).sin()
            + 0.058_793 * (2.0 * d - 2.0 * m).sin()
            + 0.057_066 * (2.0 * d - sun - m).sin()
            + 0.053_322 * (2.0 * d + m).sin()
            + 0.045_758 * (2.0 * d - sun).sin())
        .to_radians();
    let latitude = (5.128_122 * f.sin()
        + 0.280_602 * (m + f).sin()
        + 0.277_693 * (m - f).sin()
        + 0.173_237 * (2.0 * d - f).sin()
        + 0.055_413 * (2.0 * d - m + f).sin()
        + 0.046_271 * (2.0 * d - m - f).sin())
    .to_radians();
    let distance = 385_000.56
        - 20_905.355 * m.cos()
        - 3_699.111 * (2.0 * d - m).cos()
        - 2_955.968 * (2.0 * d).cos()
        - 569.925 * (2.0 * m).cos();
    let ((slon, clon), (slat, clat)) = (longitude.sin_cos(), latitude.sin_cos());
    (direction([clat * clon, clat * slon, slat]), distance)
}

/// From the equator to the ecliptic.
fn tilted(v: [f64; 3]) -> V3 {
    let (sin, cos) = TILT.to_radians().sin_cos();
    v3(v[0] as f32, (v[1] * cos + v[2] * sin) as f32, (v[2] * cos - v[1] * sin) as f32)
}

/// How far the Earth has turned, in radians.
fn sidereal(days: f64) -> f64 {
    (280.460_618_37 + 360.985_647_366_29 * days).to_radians().rem_euclid(TAU)
}

pub fn earth_axes(days: f64) -> Axes {
    let (sin, cos) = sidereal(days).sin_cos();
    Axes { x: tilted([cos, sin, 0.0]), y: tilted([-sin, cos, 0.0]), z: tilted([0.0, 0.0, 1.0]) }
}

/// Right ascension and declination of the north pole, the place of the first meridian, and by how
/// much it turns in a day.
pub struct Spin(pub f64, pub f64, pub f64, pub f64);

pub fn axes(spin: &Spin, days: f64) -> Axes {
    let (ra, dec) = (spin.0.to_radians(), spin.1.to_radians());
    let turned = (spin.2 + (spin.3 * days).rem_euclid(360.0)).to_radians();
    let ((sr, cr), (sd, cd)) = (ra.sin_cos(), dec.sin_cos());
    let pole = [cd * cr, cd * sr, sd];
    // Where its equator crosses ours.
    let node = [-sr, cr, 0.0];
    let beside = [-sd * cr, -sd * sr, cd];
    let (sin, cos) = turned.sin_cos();
    let along = |a: f64, b: f64| -> [f64; 3] {
        std::array::from_fn(|index| node[index] * a + beside[index] * b)
    };
    Axes { x: tilted(along(cos, sin)), y: tilted(along(-sin, cos)), z: tilted(pole) }
}

/// A place on a globe, in its own directions.
pub fn on_globe(latitude: f64, longitude: f64) -> V3 {
    let ((slat, clat), (slon, clon)) =
        (latitude.to_radians().sin_cos(), longitude.to_radians().sin_cos());
    v3((clat * clon) as f32, (clat * slon) as f32, slat as f32)
}

/// Latitude and longitude in degrees.
pub fn place_of(v: V3) -> (f64, f64) {
    let v = v.unit();
    (f64::from(v.z).asin().to_degrees(), f64::from(v.y).atan2(f64::from(v.x)).to_degrees())
}

/// The orbit of a satellite, as published for the space station several times a day.
#[derive(Debug, Clone, PartialEq)]
pub struct Satellite {
    /// Days since 2000.
    epoch: f64,
    tilt: f64,
    node: f64,
    eccentricity: f64,
    perigee: f64,
    mean: f64,
    /// Turns in a day, and half of how much that changes.
    motion: f64,
    drag: f64,
}

impl Satellite {
    /// Reads two lines of 69 letters each. Both end with a check sum.
    pub fn parse(text: &str) -> Option<Self> {
        let line = |number: &str| {
            text.lines().map(str::trim_end).find(|line| {
                let sum: u32 = line
                    .chars()
                    .take(68)
                    .map(|c| c.to_digit(10).unwrap_or(u32::from(c == '-')))
                    .sum();
                line.is_ascii()
                    && line.len() == 69
                    && line.starts_with(number)
                    && line.ends_with(&(sum % 10).to_string())
            })
        };
        let (one, two) = (line("1 ")?, line("2 ")?);
        let number = |line: &str, from: usize, to: usize| line[from..to].trim().parse::<f64>().ok();
        let year = number(one, 18, 20)?;
        let year = if year < 57.0 { year } else { return None };
        // 2000 was a leap year, and every fourth since.
        let first = year * 365.0 + ((year + 3.0) / 4.0).floor() - 1.5;
        Some(Self {
            epoch: first + number(one, 20, 32)?,
            tilt: number(two, 8, 16)?.to_radians(),
            node: number(two, 17, 25)?.to_radians(),
            eccentricity: format!("0.{}", two[26..33].trim()).parse().ok()?,
            perigee: number(two, 34, 42)?.to_radians(),
            mean: number(two, 43, 51)?.to_radians(),
            motion: number(two, 52, 63)?,
            drag: number(one, 33, 43)?,
        })
    }

    /// Days since these numbers were measured. After some weeks they say little.
    pub fn age(&self, days: f64) -> f64 {
        days - self.epoch
    }

    /// From the middle of the Earth, in kilometers, in the ecliptic.
    pub fn at(&self, days: f64, ahead: f64) -> (V3, f64) {
        const GRAVITY: f64 = 398_600.441_8;
        const EQUATOR: f64 = 6378.137;
        const J2: f64 = 0.001_082_63;
        let passed = self.age(days);
        let speed = self.motion * TAU / 86_400.0;
        let a = (GRAVITY / (speed * speed)).cbrt();
        // The Earth is thicker at the equator, which turns the orbit.
        let pull = 1.5 * J2 * (EQUATOR / a).powi(2) * self.motion * TAU;
        let node = self.node - pull * self.tilt.cos() * passed;
        let perigee = self.perigee + pull * (2.0 - 2.5 * self.tilt.sin().powi(2)) * passed;
        let turns = self.motion * passed + self.drag * passed * passed + ahead;
        let mean = (self.mean + turns.fract() * TAU).rem_euclid(TAU);
        let angle = anomaly(mean, self.eccentricity);
        let e = self.eccentricity;
        let (x, y) = (a * (angle.cos() - e), a * (1.0 - e * e).sqrt() * angle.sin());
        let place = into_space(x, y, perigee, self.tilt, node);
        (tilted(place).unit(), length(place))
    }

    /// Kilometers in a second, at this height.
    pub fn speed(&self) -> f64 {
        (398_600.441_8 * self.motion * TAU / 86_400.0).cbrt()
    }
}

/// Sunrise and sunset at a place, in seconds since 1970, on the day around `unix`. `None` where
/// the Sun stays up or down.
pub fn daylight(unix: f64, latitude: f64, longitude: f64) -> Option<(f64, f64)> {
    let up = on_globe(latitude, longitude);
    let height = |at: f64| {
        let days = days(at);
        let sun = -direction(planet(2, days, 0.0));
        f64::from(earth_axes(days).inward(sun).dot(up)).asin().to_degrees()
    };
    // Noon there, from its longitude, and then the real one nearby.
    let noon = ((unix / 86_400.0 + longitude / 360.0).floor() + 0.5 - longitude / 360.0) * 86_400.0;
    let edge = |mut low: f64, mut high: f64| {
        // The Sun is wide, and the air bends its light.
        const EDGE: f64 = -0.833;
        if (height(low) > EDGE) == (height(high) > EDGE) {
            return None;
        }
        let rises = height(high) > EDGE;
        for _ in 0..24 {
            let middle = (low + high) / 2.0;
            if (height(middle) > EDGE) == rises { high = middle } else { low = middle }
        }
        Some(high)
    };
    Some((edge(noon - 43_200.0, noon)?, edge(noon, noon + 43_200.0)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 27 December 2026, 12:00 UTC.
    const NOW: f64 = 1_798_372_800.0;

    #[test]
    fn days_are_counted_from_2000() {
        assert_eq!(days(946_728_000.0), 0.0);
        assert_eq!(days(NOW), 9_857.0);
    }

    #[test]
    fn the_earth_is_where_the_sun_says() {
        // Around the solstice of 21 December 2026, 20:50 UTC, the Sun is at 270 degrees.
        let solstice = days(1_797_886_200.0);
        let sun = -direction(planet(2, solstice, 0.0));
        let longitude = f64::from(sun.y).atan2(f64::from(sun.x)).to_degrees().rem_euclid(360.0);
        assert!((longitude - 270.0).abs() < 0.03, "{longitude}");
        // Closest to the Sun at the start of January.
        assert!((length(planet(2, days(1_798_934_400.0), 0.0)) - 0.9833).abs() < 0.0005);
    }

    #[test]
    fn noon_and_midnight() {
        let days = days(NOW);
        let sun = -direction(planet(2, days, 0.0));
        let (latitude, longitude) = place_of(earth_axes(days).inward(sun));
        assert!((latitude + 23.3).abs() < 0.2, "{latitude}");
        // Twelve o'clock in Greenwich, about a minute off because the Earth is not even.
        assert!(longitude.abs() < 1.0, "{longitude}");
    }

    #[test]
    fn the_moon_was_full() {
        // 24 December 2026, 01:28 UTC.
        let days = days(1_798_075_680.0);
        let sun = -direction(planet(2, days, 0.0));
        let (moon, distance) = moon(days);
        assert!(moon.dot(sun) < -0.995, "{}", moon.dot(sun));
        assert!((350_000.0..410_000.0).contains(&distance));
    }

    #[test]
    fn saturn_shows_its_tilt() {
        let saturn = axes(&Spin(40.589, 83.537, 38.90, 810.793_902_4), 0.0);
        // 26.7 degrees to its orbit.
        let tilt = f64::from(saturn.z.z).acos().to_degrees();
        assert!((tilt - 28.05).abs() < 0.3, "{tilt}");
        assert!((saturn.x.cross(saturn.y) - saturn.z).length() < 1e-5);
    }

    const LINES: &str = "ISS (ZARYA)\r\n\
        1 25544U 98067A   26360.66968306  .00005637  00000+0  10664-3 0  9991\r\n\
        2 25544  51.6322  67.3895 0006566 170.3643 189.7473 15.50007816601599\r\n";

    #[test]
    fn the_station_flies_low() {
        let station = Satellite::parse(LINES).unwrap();
        assert!((station.epoch - 9_856.169_683).abs() < 0.001, "{}", station.epoch);
        for step in 0..50 {
            let days = station.epoch + f64::from(step) * 0.03;
            let (direction, distance) = station.at(days, 0.0);
            assert!((6_770.0..6_820.0).contains(&distance), "{distance}");
            assert!(place_of(earth_axes(days).inward(direction)).0.abs() < 51.9);
        }
        assert!((station.speed() - 7.66).abs() < 0.02);
        assert_eq!(Satellite::parse(&LINES.replace("51.6322", "51.6323")), None);
        assert_eq!(Satellite::parse("nothing"), None);
    }

    #[test]
    fn days_begin_and_end() {
        // London on that day: 08:06 to 15:58.
        let (rise, set) = daylight(NOW, 51.5, -0.12).unwrap();
        assert!((rise - (NOW - 3.9 * 3600.0)).abs() < 180.0, "{}", (rise - NOW) / 3600.0);
        assert!((set - (NOW + 3.97 * 3600.0)).abs() < 180.0, "{}", (set - NOW) / 3600.0);
        assert_eq!(daylight(NOW, 80.0, 0.0), None);
    }
}
