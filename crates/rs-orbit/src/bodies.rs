//! What there is in the solar system, and what is worth knowing about it.

use crate::{
    globe::{Ground, Haze},
    math::{V3, v3},
    sky::Spin,
};

/// Where in its picture file each small map is, and the file with the large one.
pub struct Map {
    pub tile: usize,
    pub large: &'static [u8],
    /// Measured heights, and what the largest number in them means.
    pub relief: Option<(&'static [u8], f32)>,
}

pub enum Course {
    /// The Sun.
    Rests,
    /// The number of the planet from the Sun.
    Planet(usize),
    Moon {
        of: usize,
        /// Kilometers.
        distance: f64,
        /// Days, negative if it goes the other way.
        period: f64,
        /// Degrees at the start of 2000, roughly.
        start: f64,
        /// To the equator of its planet, in degrees.
        tilt: f64,
    },
}

pub struct Body {
    pub name: &'static str,
    pub kind: &'static str,
    pub about: &'static str,
    pub facts: &'static [(&'static str, &'static str)],
    pub map: Map,
    pub course: Course,
    /// Kilometers.
    pub radius: f64,
    /// Its size here.
    pub shown: f32,
    pub spin: Option<Spin>,
    pub ground: Ground,
    pub haze: Option<Haze>,
    pub flat: f32,
    /// How often it turns in a minute here, so that there is something to see.
    pub whirl: f32,
    /// Of its line and its name.
    pub color: V3,
}

macro_rules! map {
    ($tile:literal, $name:literal) => {
        Map {
            tile: $tile,
            large: include_bytes!(concat!("../assets/", $name, ".map")),
            relief: None,
        }
    };
    ($tile:literal, $name:literal, $most:literal) => {
        Map {
            tile: $tile,
            large: include_bytes!(concat!("../assets/", $name, ".map")),
            relief: Some((include_bytes!(concat!("../assets/", $name, "-relief.map")), $most)),
        }
    };
}

const fn haze(red: f32, green: f32, blue: f32, height: f32, strength: f32) -> Option<Haze> {
    Some(Haze { color: v3(red, green, blue), height, strength })
}

/// Moons are shown larger than they are, or nobody would find them.
const fn moon(
    name: &'static str,
    kind: &'static str,
    about: &'static str,
    facts: &'static [(&'static str, &'static str)],
    map: Map,
    course: Course,
    radius: f64,
) -> Body {
    Body {
        name,
        kind,
        about,
        facts,
        map,
        course,
        radius,
        shown: 0.0,
        spin: None,
        ground: Ground::Rock(1.6),
        haze: None,
        flat: 0.0,
        whirl: 0.0,
        color: v3(0.55, 0.60, 0.70),
    }
}

const fn around(of: usize, distance: f64, period: f64, start: f64, tilt: f64) -> Course {
    Course::Moon { of, distance, period, start, tilt }
}

pub const SUN: usize = 0;
pub const EARTH: usize = 3;
pub const MARS: usize = 4;
pub const JUPITER: usize = 5;
pub const SATURN: usize = 6;
pub const URANUS: usize = 7;
pub const NEPTUNE: usize = 8;
pub const PLUTO: usize = 9;
pub const MOON: usize = 10;

pub const BODIES: [Body; 31] = [
    Body {
        name: "Sun",
        kind: "The star in the middle",
        about: "Holds 99.8% of everything there is in the solar system. Every second it turns four million \
                tons of itself into light.",
        facts: &[
            ("Diameter", "1,391,000 km"),
            ("Surface", "5,500 °C"),
            ("Core", "15 million °C"),
            ("One turn", "25 days at its equator"),
            ("Gravity", "28 g"),
            ("Age", "4.6 billion years"),
        ],
        map: map!(9, "sun"),
        course: Course::Rests,
        radius: 695_700.0,
        shown: 2.4,
        spin: Some(Spin(286.13, 63.87, 84.176, 14.184_4)),
        ground: Ground::Sun,
        haze: None,
        flat: 0.0,
        whirl: 0.10,
        color: v3(1.0, 0.8, 0.45),
    },
    Body {
        name: "Mercury",
        kind: "The smallest planet",
        about: "A year there is shorter than a day. It has almost no air, so nights are as cold as the days \
                are hot.",
        facts: &[
            ("Diameter", "4,879 km"),
            ("Temperature", "-180 to 430 °C"),
            ("Day", "176 Earth days"),
            ("Year", "88 days"),
            ("Gravity", "0.38 g"),
            ("Moons", "None"),
        ],
        map: map!(3, "mercury"),
        course: Course::Planet(0),
        radius: 2_439.7,
        shown: 0.36,
        spin: Some(Spin(281.009_7, 61.414_3, 329.546_9, 6.138_502_5)),
        ground: Ground::Rock(1.6),
        haze: None,
        flat: 0.0,
        whirl: 0.10,
        color: v3(0.62, 0.56, 0.50),
    },
    Body {
        name: "Venus",
        kind: "The hottest planet",
        about: "Thick clouds of acid keep the heat in. It turns backwards, so the Sun rises in the west.",
        facts: &[
            ("Diameter", "12,104 km"),
            ("Temperature", "465 °C"),
            ("Day", "117 Earth days"),
            ("Year", "225 days"),
            ("Gravity", "0.91 g"),
            ("Moons", "None"),
        ],
        map: map!(6, "venus"),
        course: Course::Planet(1),
        radius: 6_051.8,
        shown: 0.60,
        spin: Some(Spin(272.76, 67.16, 160.20, -1.481_368_8)),
        ground: Ground::Clouds(0.010),
        haze: haze(1.0, 0.80, 0.48, 0.016, 0.55),
        flat: 0.0,
        whirl: -0.12,
        color: v3(0.95, 0.76, 0.45),
    },
    Body {
        name: "Earth",
        kind: "Home",
        about: "Day and night are where they are right now. The lights on the dark side are cities.",
        facts: &[
            ("Diameter", "12,742 km"),
            ("Temperature", "-89 to 57 °C"),
            ("Day", "24 hours"),
            ("Year", "365.25 days"),
            ("Gravity", "1 g"),
            ("Moons", "1"),
        ],
        map: map!(0, "earth", 0.06),
        course: Course::Planet(2),
        radius: 6_371.0,
        shown: 0.65,
        spin: None,
        ground: Ground::Earth,
        haze: None,
        flat: 0.003_35,
        whirl: 0.0,
        color: v3(0.35, 0.60, 1.0),
    },
    Body {
        name: "Mars",
        kind: "The red planet",
        about: "Rust gives it its color. Olympus Mons is the highest volcano known, about two and a half \
                times as high as Everest.",
        facts: &[
            ("Diameter", "6,779 km"),
            ("Temperature", "-125 to 20 °C"),
            ("Day", "24 h 39 min"),
            ("Year", "687 days"),
            ("Gravity", "0.38 g"),
            ("Moons", "2"),
        ],
        map: map!(2, "mars", 0.16),
        course: Course::Planet(3),
        radius: 3_389.5,
        shown: 0.46,
        spin: Some(Spin(317.681_43, 52.886_50, 176.630, 350.891_982_26)),
        ground: Ground::Rock(3.4),
        haze: haze(0.80, 0.58, 0.44, 0.009, 0.16),
        flat: 0.005_9,
        whirl: 0.14,
        color: v3(1.0, 0.45, 0.28),
    },
    Body {
        name: "Jupiter",
        kind: "The largest planet",
        about: "Two and a half times as heavy as all other planets together. The Great Red Spot is a storm wider than the \
                Earth.",
        facts: &[
            ("Diameter", "139,820 km"),
            ("Temperature", "-110 °C at the clouds"),
            ("Day", "9 h 56 min"),
            ("Year", "11.9 years"),
            ("Gravity", "2.5 g"),
            ("Moons", "More than 90"),
        ],
        map: map!(4, "jupiter"),
        course: Course::Planet(4),
        radius: 69_911.0,
        shown: 2.0,
        spin: Some(Spin(268.056_595, 64.495_303, 284.95, 870.536)),
        ground: Ground::Clouds(0.016),
        haze: haze(0.75, 0.62, 0.48, 0.005, 0.12),
        flat: 0.064_9,
        whirl: 0.22,
        color: v3(0.90, 0.68, 0.48),
    },
    Body {
        name: "Saturn",
        kind: "The one with the rings",
        about: "The rings are ice, from dust to pieces as large as a house. They are 280,000 km wide and in \
                most places only some ten meters thick.",
        facts: &[
            ("Diameter", "116,460 km"),
            ("Temperature", "-140 °C at the clouds"),
            ("Day", "10 h 34 min"),
            ("Year", "29.4 years"),
            ("Gravity", "1.07 g"),
            ("Moons", "More than 270"),
        ],
        map: map!(5, "saturn"),
        course: Course::Planet(5),
        radius: 58_232.0,
        shown: 1.65,
        spin: Some(Spin(40.589, 83.537, 38.90, 810.793_902_4)),
        ground: Ground::Clouds(0.010),
        haze: haze(0.85, 0.72, 0.48, 0.005, 0.12),
        flat: 0.098,
        whirl: 0.20,
        color: v3(0.95, 0.80, 0.52),
    },
    Body {
        name: "Uranus",
        kind: "The planet on its side",
        about: "Something large probably hit it long ago. Since then it rolls around the Sun, and each pole \
                has 42 years of light.",
        facts: &[
            ("Diameter", "50,724 km"),
            ("Temperature", "-195 °C at the clouds"),
            ("Day", "17 h 14 min"),
            ("Year", "84 years"),
            ("Gravity", "0.89 g"),
            ("Moons", "More than 25"),
        ],
        map: map!(7, "uranus"),
        course: Course::Planet(6),
        radius: 25_362.0,
        shown: 1.1,
        spin: Some(Spin(257.311, -15.175, 203.81, -501.160_092_8)),
        ground: Ground::Clouds(0.0),
        haze: haze(0.45, 0.85, 0.95, 0.010, 0.30),
        flat: 0.022_9,
        whirl: -0.16,
        color: v3(0.55, 0.90, 0.95),
    },
    Body {
        name: "Neptune",
        kind: "The windiest planet",
        about: "Winds blow at 2,000 km/h. It was found with a pencil: the path of Uranus said where to look.",
        facts: &[
            ("Diameter", "49,244 km"),
            ("Temperature", "-200 °C at the clouds"),
            ("Day", "16 h 6 min"),
            ("Year", "165 years"),
            ("Gravity", "1.14 g"),
            ("Moons", "16"),
        ],
        map: map!(8, "neptune"),
        course: Course::Planet(7),
        radius: 24_622.0,
        shown: 1.05,
        spin: Some(Spin(299.36, 43.46, 253.18, 536.312_849_2)),
        ground: Ground::Clouds(0.014),
        haze: haze(0.28, 0.50, 1.0, 0.010, 0.34),
        flat: 0.017_1,
        whirl: 0.17,
        color: v3(0.40, 0.58, 1.0),
    },
    Body {
        name: "Pluto",
        kind: "A dwarf planet",
        about: "Smaller than our Moon. The bright heart on it is a plain of frozen nitrogen, seen up close \
                by New Horizons in 2015.",
        facts: &[
            ("Diameter", "2,377 km"),
            ("Temperature", "-230 °C"),
            ("Day", "6.4 Earth days"),
            ("Year", "248 years"),
            ("Gravity", "0.06 g"),
            ("Moons", "5"),
        ],
        map: map!(10, "pluto"),
        course: Course::Planet(8),
        radius: 1_188.3,
        shown: 0.34,
        spin: Some(Spin(132.993, -6.163, 302.695, 56.362_522_5)),
        ground: Ground::Rock(1.4),
        haze: haze(0.45, 0.60, 0.90, 0.020, 0.10),
        flat: 0.0,
        whirl: -0.10,
        color: v3(0.80, 0.68, 0.58),
    },
    moon(
        "Moon",
        "Moon of the Earth",
        "Always shows us the same side. Twelve people have walked on it, between 1969 and 1972.",
        &[
            ("Diameter", "3,475 km"),
            ("Temperature", "-173 to 127 °C"),
            ("Around the Earth", "27.3 days"),
            ("Full Moon to full Moon", "29.5 days"),
            ("Gravity", "0.17 g"),
        ],
        map!(1, "moon", 0.5),
        around(EARTH, 384_400.0, 27.321_66, 0.0, 0.0),
        1_737.4,
    ),
    moon(
        "Io",
        "Moon of Jupiter",
        "The most volcanoes anywhere: more than 400 are active. Jupiter kneads it, which keeps it hot.",
        &[
            ("Diameter", "3,643 km"),
            ("Temperature", "-130 °C, lava 1,600 °C"),
            ("Around Jupiter", "42.5 hours"),
            ("Gravity", "0.18 g"),
        ],
        map!(11, "io"),
        around(JUPITER, 421_800.0, 1.769_138, 110.0, 0.0),
        1_821.6,
    ),
    moon(
        "Europa",
        "Moon of Jupiter",
        "Under its ice there is probably an ocean with more water than all of ours.",
        &[
            ("Diameter", "3,122 km"),
            ("Temperature", "-160 °C"),
            ("Around Jupiter", "3.6 days"),
            ("Gravity", "0.13 g"),
        ],
        map!(12, "europa"),
        around(JUPITER, 671_100.0, 3.551_181, 119.0, 0.5),
        1_560.8,
    ),
    moon(
        "Ganymede",
        "Moon of Jupiter",
        "The largest moon of all, larger than Mercury, and the only one with a magnetic field of its own.",
        &[
            ("Diameter", "5,268 km"),
            ("Temperature", "-160 °C"),
            ("Around Jupiter", "7.2 days"),
            ("Gravity", "0.15 g"),
        ],
        map!(13, "ganymede"),
        around(JUPITER, 1_070_400.0, 7.154_553, 213.0, 0.2),
        2_634.1,
    ),
    moon(
        "Callisto",
        "Moon of Jupiter",
        "More craters than anything else. Its surface has hardly changed in four billion years.",
        &[
            ("Diameter", "4,821 km"),
            ("Temperature", "-140 °C"),
            ("Around Jupiter", "16.7 days"),
            ("Gravity", "0.13 g"),
        ],
        map!(14, "callisto"),
        around(JUPITER, 1_882_700.0, 16.689_018, 172.0, 0.2),
        2_410.3,
    ),
    Body {
        haze: haze(1.0, 0.62, 0.25, 0.045, 0.55),
        ground: Ground::Clouds(0.0),
        ..moon(
            "Titan",
            "Moon of Saturn",
            "The only moon with thick air. It rains there, but methane, which fills rivers and lakes.",
            &[
                ("Diameter", "5,149 km"),
                ("Temperature", "-179 °C"),
                ("Around Saturn", "15.9 days"),
                ("Gravity", "0.14 g"),
            ],
            map!(15, "titan"),
            around(SATURN, 1_221_870.0, 15.945_421, 120.0, 0.3),
            2_574.7,
        )
    },
    moon(
        "Phobos",
        "Moon of Mars",
        "So close to Mars that it rises in the west and sets in the east, twice a day. In 50 million years \
         it will break apart.",
        &[
            ("Size", "27 x 22 x 18 km"),
            ("Around Mars", "7.7 hours"),
            ("Height", "6,000 km above Mars"),
        ],
        map!(16, "phobos"),
        around(MARS, 9_376.0, 0.318_91, 90.0, 1.1),
        11.3,
    ),
    moon(
        "Deimos",
        "Moon of Mars",
        "You could jump off it: a good run is enough to fly away.",
        &[("Size", "15 x 12 x 11 km"), ("Around Mars", "30.3 hours")],
        map!(17, "deimos"),
        around(MARS, 23_463.0, 1.262_44, 250.0, 1.8),
        6.2,
    ),
    moon(
        "Mimas",
        "Moon of Saturn",
        "One crater is a third as wide as the whole moon, and makes it look like the Death Star.",
        &[("Diameter", "396 km"), ("Around Saturn", "22.6 hours")],
        map!(18, "mimas"),
        around(SATURN, 185_540.0, 0.942_422, 20.0, 1.6),
        198.2,
    ),
    moon(
        "Enceladus",
        "Moon of Saturn",
        "Shoots water from an ocean under its ice into space, where it becomes a ring of Saturn.",
        &[("Diameter", "504 km"), ("Temperature", "-200 °C"), ("Around Saturn", "32.9 hours")],
        map!(19, "enceladus"),
        around(SATURN, 238_040.0, 1.370_218, 200.0, 0.0),
        252.1,
    ),
    moon(
        "Tethys",
        "Moon of Saturn",
        "Almost pure ice, with a canyon that runs over three quarters of it.",
        &[("Diameter", "1,062 km"), ("Around Saturn", "1.9 days")],
        map!(20, "tethys"),
        around(SATURN, 294_670.0, 1.887_802, 310.0, 1.1),
        531.1,
    ),
    moon(
        "Dione",
        "Moon of Saturn",
        "Bright cliffs of ice cross one side of it, hundreds of meters high.",
        &[("Diameter", "1,123 km"), ("Around Saturn", "2.7 days")],
        map!(21, "dione"),
        around(SATURN, 377_420.0, 2.736_916, 60.0, 0.0),
        561.4,
    ),
    moon(
        "Rhea",
        "Moon of Saturn",
        "The second largest moon of Saturn, a dirty snowball with very thin air of oxygen.",
        &[("Diameter", "1,528 km"), ("Around Saturn", "4.5 days")],
        map!(22, "rhea"),
        around(SATURN, 527_070.0, 4.517_503, 240.0, 0.3),
        763.8,
    ),
    moon(
        "Iapetus",
        "Moon of Saturn",
        "One half is as dark as coal, the other as bright as snow.",
        &[("Diameter", "1,469 km"), ("Around Saturn", "79 days")],
        map!(23, "iapetus"),
        around(SATURN, 3_560_840.0, 79.330_183, 10.0, 15.5),
        734.5,
    ),
    moon(
        "Miranda",
        "Moon of Uranus",
        "Has the highest cliff known, about 20 km. A stone would fall for more than ten minutes.",
        &[("Diameter", "472 km"), ("Around Uranus", "1.4 days")],
        map!(24, "miranda"),
        around(URANUS, 129_390.0, 1.413_479, 30.0, 4.3),
        235.8,
    ),
    moon(
        "Ariel",
        "Moon of Uranus",
        "The brightest moon of Uranus. Only its southern half has been photographed.",
        &[("Diameter", "1,158 km"), ("Around Uranus", "2.5 days")],
        map!(25, "ariel"),
        around(URANUS, 191_020.0, 2.520_379, 150.0, 0.0),
        578.9,
    ),
    moon(
        "Umbriel",
        "Moon of Uranus",
        "The darkest moon of Uranus, and nobody knows why.",
        &[("Diameter", "1,169 km"), ("Around Uranus", "4.1 days")],
        map!(26, "umbriel"),
        around(URANUS, 266_300.0, 4.144_177, 270.0, 0.1),
        584.7,
    ),
    moon(
        "Titania",
        "Moon of Uranus",
        "The largest moon of Uranus, with a canyon almost as long as the moon is wide.",
        &[("Diameter", "1,577 km"), ("Around Uranus", "8.7 days")],
        map!(27, "titania"),
        around(URANUS, 435_910.0, 8.705_872, 340.0, 0.1),
        788.4,
    ),
    moon(
        "Oberon",
        "Moon of Uranus",
        "The farthest large moon of Uranus, with a mountain about 11 km high.",
        &[("Diameter", "1,523 km"), ("Around Uranus", "13.5 days")],
        map!(28, "oberon"),
        around(URANUS, 583_520.0, 13.463_239, 80.0, 0.1),
        761.4,
    ),
    moon(
        "Triton",
        "Moon of Neptune",
        "The only large moon that goes backwards. Neptune probably caught it. Its geysers blow nitrogen.",
        &[
            ("Diameter", "2,707 km"),
            ("Temperature", "-235 °C"),
            ("Around Neptune", "5.9 days"),
            ("Gravity", "0.08 g"),
        ],
        map!(29, "triton"),
        around(NEPTUNE, 354_760.0, -5.876_854, 50.0, 23.0),
        1_353.4,
    ),
    moon(
        "Charon",
        "Moon of Pluto",
        "Half as wide as Pluto. Both always show each other the same side.",
        &[("Diameter", "1,212 km"), ("Around Pluto", "6.4 days")],
        map!(30, "charon"),
        around(PLUTO, 19_591.0, 6.387_23, 0.0, 0.0),
        606.0,
    ),
];

/// The station has no map.
pub const STATION: (&str, &str, &str) = (
    "Space Station",
    "Never empty since November 2000",
    "As wide as a football field and as heavy as 300 cars. It goes around the Earth every 93 \
     minutes, so the crew sees 15 or 16 sunrises a day.",
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_in_its_place() {
        for (index, name) in [
            (SUN, "Sun"),
            (EARTH, "Earth"),
            (MARS, "Mars"),
            (JUPITER, "Jupiter"),
            (SATURN, "Saturn"),
            (URANUS, "Uranus"),
            (NEPTUNE, "Neptune"),
            (PLUTO, "Pluto"),
            (MOON, "Moon"),
        ] {
            assert_eq!(BODIES[index].name, name);
        }
        let mut tiles: Vec<usize> = BODIES.iter().map(|body| body.map.tile).collect();
        tiles.sort_unstable();
        assert!(tiles.into_iter().eq(0..31));
        for body in &BODIES {
            match body.course {
                Course::Moon { of, .. } => assert!(body.kind.ends_with(BODIES[of].name)),
                Course::Planet(_) | Course::Rests => assert!(body.shown > 0.0),
            }
        }
    }
}
