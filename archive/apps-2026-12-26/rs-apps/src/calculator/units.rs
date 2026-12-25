//! Units and what they are worth.

pub struct Kind {
    pub name: &'static str,
    pub glyph: char,
    /// Name, short name and worth in the first unit.
    pub units: &'static [(&'static str, &'static str, f64)],
}

pub const TEMPERATURE: &str = "Temperature";
pub const CURRENCY: &str = "Currency";

pub const KINDS: [Kind; 13] = [
    Kind {
        name: "Length",
        glyph: '\u{ED5E}',
        units: &[
            ("Meters", "m", 1.0),
            ("Kilometers", "km", 1000.0),
            ("Centimeters", "cm", 0.01),
            ("Millimeters", "mm", 0.001),
            ("Micrometers", "µm", 1e-6),
            ("Nanometers", "nm", 1e-9),
            ("Miles", "mi", 1609.344),
            ("Yards", "yd", 0.9144),
            ("Feet", "ft", 0.3048),
            ("Inches", "in", 0.0254),
            ("Nautical miles", "nmi", 1852.0),
        ],
    },
    Kind {
        name: "Weight",
        glyph: '\u{E9D9}',
        units: &[
            ("Kilograms", "kg", 1.0),
            ("Grams", "g", 0.001),
            ("Milligrams", "mg", 1e-6),
            ("Tonnes", "t", 1000.0),
            ("Pounds", "lb", 0.453_592_37),
            ("Ounces", "oz", 0.028_349_523_125),
            ("Stones", "st", 6.350_293_18),
            ("Carats", "ct", 0.0002),
            ("Mithqals", "mithqal", 0.005),
        ],
    },
    Kind {
        name: TEMPERATURE,
        glyph: '\u{E9CA}',
        units: &[("Celsius", "°C", 1.0), ("Fahrenheit", "°F", 1.0), ("Kelvin", "K", 1.0)],
    },
    Kind { name: CURRENCY, glyph: '\u{E8C7}', units: &[] },
    Kind {
        name: "Volume",
        glyph: '\u{E9F5}',
        units: &[
            ("Liters", "L", 1.0),
            ("Milliliters", "mL", 0.001),
            ("Cubic meters", "m³", 1000.0),
            ("Cubic centimeters", "cm³", 0.001),
            ("Gallons (US)", "gal", 3.785_411_784),
            ("Quarts (US)", "qt", 0.946_352_946),
            ("Pints (US)", "pt", 0.473_176_473),
            ("Cups (US)", "cup", 0.236_588_236_5),
            ("Fluid ounces (US)", "fl oz", 0.029_573_529_562_5),
            ("Tablespoons (US)", "tbsp", 0.014_786_764_781_25),
            ("Teaspoons (US)", "tsp", 0.004_928_921_593_75),
            ("Gallons (UK)", "gal", 4.546_09),
        ],
    },
    Kind {
        name: "Area",
        glyph: '\u{E809}',
        units: &[
            ("Square meters", "m²", 1.0),
            ("Square kilometers", "km²", 1e6),
            ("Hectares", "ha", 1e4),
            ("Dunams", "dunam", 1000.0),
            ("Iraqi dunams", "dunam", 2500.0),
            ("Square centimeters", "cm²", 1e-4),
            ("Acres", "ac", 4_046.856_422_4),
            ("Square miles", "mi²", 2_589_988.110_336),
            ("Square feet", "ft²", 0.092_903_04),
            ("Square inches", "in²", 0.000_645_16),
        ],
    },
    Kind {
        name: "Speed",
        glyph: '\u{EC4A}',
        units: &[
            ("Kilometers per hour", "km/h", 1.0 / 3.6),
            ("Meters per second", "m/s", 1.0),
            ("Miles per hour", "mph", 0.447_04),
            ("Knots", "kn", 1852.0 / 3600.0),
            ("Feet per second", "ft/s", 0.3048),
            ("Mach", "M", 340.3),
        ],
    },
    Kind {
        name: "Time",
        glyph: '\u{E823}',
        units: &[
            ("Seconds", "s", 1.0),
            ("Milliseconds", "ms", 0.001),
            ("Minutes", "min", 60.0),
            ("Hours", "h", 3600.0),
            ("Days", "d", 86_400.0),
            ("Weeks", "wk", 604_800.0),
            ("Years", "yr", 31_557_600.0),
        ],
    },
    Kind {
        name: "Data",
        glyph: '\u{EDA2}',
        units: &[
            ("Megabytes", "MB", 1e6),
            ("Bits", "bit", 0.125),
            ("Bytes", "B", 1.0),
            ("Kilobytes", "KB", 1e3),
            ("Gigabytes", "GB", 1e9),
            ("Terabytes", "TB", 1e12),
            ("Megabits", "Mbit", 125_000.0),
            ("Gigabits", "Gbit", 125_000_000.0),
            ("Mebibytes", "MiB", 1_048_576.0),
            ("Gibibytes", "GiB", 1_073_741_824.0),
            ("Tebibytes", "TiB", 1_099_511_627_776.0),
        ],
    },
    Kind {
        name: "Energy",
        glyph: '\u{E945}',
        units: &[
            ("Joules", "J", 1.0),
            ("Kilojoules", "kJ", 1000.0),
            ("Calories", "cal", 4.184),
            ("Food calories", "kcal", 4184.0),
            ("Watt hours", "Wh", 3600.0),
            ("Kilowatt hours", "kWh", 3.6e6),
            ("Electron volts", "eV", 1.602_176_634e-19),
            ("British thermal units", "BTU", 1055.056),
        ],
    },
    Kind {
        name: "Power",
        glyph: '\u{E83E}',
        units: &[
            ("Watts", "W", 1.0),
            ("Kilowatts", "kW", 1000.0),
            ("Megawatts", "MW", 1e6),
            ("Horsepower (US)", "hp", 745.699_871_582_270_2),
            ("BTU per minute", "BTU/min", 17.584_264),
        ],
    },
    Kind {
        name: "Pressure",
        glyph: '\u{EC48}',
        units: &[
            ("Bars", "bar", 100_000.0),
            ("Pascals", "Pa", 1.0),
            ("Kilopascals", "kPa", 1000.0),
            ("Atmospheres", "atm", 101_325.0),
            ("Pounds per square inch", "psi", 6_894.757_293_168),
            ("Millimeters of mercury", "mmHg", 133.322_387_415),
        ],
    },
    Kind {
        name: "Angle",
        glyph: '\u{E7AD}',
        units: &[
            ("Degrees", "°", 1.0),
            ("Radians", "rad", 57.295_779_513_082_32),
            ("Gradians", "grad", 0.9),
            ("Turns", "turn", 360.0),
            ("Arc minutes", "′", 1.0 / 60.0),
            ("Arc seconds", "″", 1.0 / 3600.0),
        ],
    },
];

/// Between two units of a kind.
pub fn convert(kind: &Kind, value: f64, from: usize, to: usize) -> f64 {
    if kind.name == TEMPERATURE {
        let celsius = match from {
            1 => (value - 32.0) / 1.8,
            2 => value - 273.15,
            _ => value,
        };
        return match to {
            1 => celsius * 1.8 + 32.0,
            2 => celsius + 273.15,
            _ => celsius,
        };
    }
    let worth = |unit: usize| kind.units.get(unit).map_or(1.0, |unit| unit.2);
    value * worth(from) / worth(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_name(kind: &str, value: f64, from: &str, to: &str) -> f64 {
        let kind = KINDS.iter().find(|known| known.name == kind).unwrap();
        let at = |name| kind.units.iter().position(|unit| unit.0 == name).unwrap();
        convert(kind, value, at(from), at(to))
    }

    #[test]
    fn known_conversions() {
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-6 * b.abs().max(1.0), "{a} {b}");
        near(by_name("Length", 1.0, "Miles", "Kilometers"), 1.609344);
        near(by_name(TEMPERATURE, 100.0, "Celsius", "Fahrenheit"), 212.0);
        near(by_name(TEMPERATURE, -40.0, "Fahrenheit", "Celsius"), -40.0);
        near(by_name("Weight", 10.0, "Pounds", "Kilograms"), 4.5359237);
        near(by_name("Area", 1.0, "Iraqi dunams", "Square meters"), 2500.0);
        near(by_name("Angle", 1.0, "Radians", "Degrees"), 180.0 / std::f64::consts::PI);
        near(by_name("Data", 1.0, "Gibibytes", "Megabytes"), 1073.741824);
    }
}
