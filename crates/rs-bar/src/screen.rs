//! Night light, a tint, and filters for people who see colors differently: one color matrix
//! that Windows applies to the whole screen.

use std::cell::Cell;

use rs_ipc::config::{ColorFilter, ScreenConfig, is_between};
use windows::Win32::UI::Magnification::{
    MAGCOLOREFFECT, MagInitialize, MagSetFullscreenColorEffect, MagUninitialize,
};

/// A row for each of red, green, blue, alpha and 1; a column for each result.
type Matrix = [[f32; 5]; 5];

const NOTHING: Matrix = [
    [1.0, 0.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 0.0, 1.0],
];

/// First `a`, then `b`.
fn then(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|row| {
        std::array::from_fn(|column| (0..5).map(|at| a[row][at] * b[at][column]).sum())
    })
}

/// From a table where each row says how one result is mixed from red, green and blue.
fn mixed(rows: [[f32; 3]; 3], add: [f32; 3]) -> Matrix {
    let mut matrix = NOTHING;
    for (result, row) in rows.iter().enumerate() {
        for (source, &value) in row.iter().enumerate() {
            matrix[source][result] = value;
        }
        matrix[4][result] = add[result];
    }
    matrix
}

const GRAY: [f32; 3] = [0.299, 0.587, 0.114];

/// What people who lack one kind of cone see (Viénot, Brettel and Mollon, 1999; for the blue
/// ones the usual approximation).
const NO_GREEN: [[f32; 3]; 3] = [[0.625, 0.375, 0.0], [0.7, 0.3, 0.0], [0.0, 0.3, 0.7]];
const NO_RED: [[f32; 3]; 3] = [[0.567, 0.433, 0.0], [0.558, 0.442, 0.0], [0.0, 0.242, 0.758]];
const NO_BLUE: [[f32; 3]; 3] = [[0.95, 0.05, 0.0], [0.0, 0.433, 0.567], [0.0, 0.475, 0.525]];

/// Moves the difference that is lost into colors that are still seen.
fn corrected(seen: [[f32; 3]; 3], shift: [[f32; 3]; 3]) -> Matrix {
    let same = |row: usize, column: usize| f32::from(row == column);
    let rows = std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let lost = |at: usize| same(at, column) - seen[at][column];
            same(row, column) + (0..3).map(|at| shift[row][at] * lost(at)).sum::<f32>()
        })
    });
    mixed(rows, [0.0; 3])
}

fn filter(filter: ColorFilter) -> Matrix {
    // From red and green into blue and the other one, and from blue into red and green.
    const FROM_RED: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [0.7, 1.0, 0.0], [0.7, 0.0, 1.0]];
    const FROM_GREEN: [[f32; 3]; 3] = [[1.0, 0.7, 0.0], [0.0, 0.0, 0.0], [0.0, 0.7, 1.0]];
    const FROM_BLUE: [[f32; 3]; 3] = [[1.0, 0.0, 0.7], [0.0, 1.0, 0.7], [0.0, 0.0, 0.0]];
    let inverted = mixed([[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]], [1.0; 3]);
    match filter {
        ColorFilter::None => NOTHING,
        ColorFilter::Grayscale => mixed([GRAY; 3], [0.0; 3]),
        ColorFilter::Inverted => inverted,
        ColorFilter::Negative => then(mixed([GRAY; 3], [0.0; 3]), inverted),
        ColorFilter::Deuteranopia => corrected(NO_GREEN, FROM_GREEN),
        ColorFilter::Protanopia => corrected(NO_RED, FROM_RED),
        ColorFilter::Tritanopia => corrected(NO_BLUE, FROM_BLUE),
    }
}

/// Whether the night light shines at this minute of the day.
pub fn is_night(config: &ScreenConfig, minute: u32) -> bool {
    config.night_light
        && match (config.night_from, config.night_to) {
            (Some(from), Some(to)) if from != to => is_between(minute, from, to),
            _ => true,
        }
}

fn matrix(config: &ScreenConfig, minute: u32) -> Matrix {
    let mut result = filter(config.filter);
    if is_night(config, minute) {
        let strength = config.night_strength.min(100) as f32 / 100.0;
        let light = [1.0, 1.0 - 0.45 * strength, 1.0 - 0.85 * strength];
        let rows = std::array::from_fn(|row| {
            std::array::from_fn(|column| if row == column { light[row] } else { 0.0 })
        });
        result = then(result, mixed(rows, [0.0; 3]));
    }
    if let Some(tint) = config.tint {
        // Never so strong that nothing can be read.
        let strength = config.tint_strength.min(80) as f32 / 100.0;
        let [_, r, g, b] = tint.0.to_be_bytes().map(|channel| f32::from(channel) / 255.0);
        let rows = std::array::from_fn(|row| {
            std::array::from_fn(|column| if row == column { 1.0 - strength } else { 0.0 })
        });
        result = then(result, mixed(rows, [r, g, b].map(|channel| channel * strength)));
    }
    result
}

/// The screen goes back to normal when this is dropped, or when the process ends.
pub struct Colors {
    shown: Cell<Matrix>,
    started: Cell<bool>,
}

impl Default for Colors {
    fn default() -> Self {
        Self { shown: Cell::new(NOTHING), started: Cell::new(false) }
    }
}

impl Colors {
    pub fn apply(&self, config: &ScreenConfig, minute: u32) {
        let wanted = matrix(config, minute);
        if wanted == self.shown.get() {
            return;
        }
        // SAFETY: initialized once before use and ended once afterwards; `effect` outlives the
        // call.
        unsafe {
            if !self.started.get() {
                if !MagInitialize().as_bool() {
                    return tracing::warn!("Windows has no color effects");
                }
                self.started.set(true);
            }
            let mut effect = MAGCOLOREFFECT::default();
            effect.transform.copy_from_slice(wanted.as_flattened());
            if !MagSetFullscreenColorEffect(&effect).as_bool() {
                return tracing::warn!("Windows did not take the colors");
            }
            self.shown.set(wanted);
            if wanted == NOTHING {
                let _ = MagUninitialize();
                self.started.set(false);
            }
        }
    }
}

impl Drop for Colors {
    fn drop(&mut self) {
        self.apply(&ScreenConfig::default(), 0);
    }
}

#[cfg(test)]
mod tests {
    use rs_ipc::config::{Clock, Color};

    use super::*;

    fn through(matrix: Matrix, [r, g, b]: [f32; 3]) -> [f32; 3] {
        let source = [r, g, b, 1.0, 1.0];
        std::array::from_fn(|column| (0..5).map(|row| source[row] * matrix[row][column]).sum())
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
    }

    #[test]
    fn filters() {
        assert_eq!(matrix(&ScreenConfig::default(), 0), NOTHING);
        let look = |kind, color| through(filter(kind), color);
        assert!(close(look(ColorFilter::Inverted, [1.0, 0.0, 0.25]), [0.0, 1.0, 0.75]));
        assert!(close(look(ColorFilter::Negative, [1.0, 1.0, 1.0]), [0.0; 3]));
        for (kind, ..) in ColorFilter::ALL {
            let white = look(kind, [1.0; 3]);
            let gray = |c: [f32; 3]| (c[0] - c[1]).abs() < 0.01 && (c[1] - c[2]).abs() < 0.01;
            assert!(gray(white), "{kind:?} keeps white without a color: {white:?}");
        }
        // Red and green, the same to some, get different amounts of blue.
        let (red, green) = (
            look(ColorFilter::Deuteranopia, [0.8, 0.2, 0.2]),
            look(ColorFilter::Deuteranopia, [0.2, 0.8, 0.2]),
        );
        assert!((red[2] - green[2]).abs() > 0.2, "{red:?} {green:?}");
    }

    #[test]
    fn night_and_tint() {
        let config = ScreenConfig {
            night_light: true,
            night_from: Some(Clock(1260)),
            night_to: Some(Clock(360)),
            ..Default::default()
        };
        assert!(is_night(&config, 1300) && !is_night(&config, 700));
        let [r, g, b] = through(matrix(&config, 1300), [1.0; 3]);
        assert!(r > g && g > b && b > 0.3);
        assert_eq!(matrix(&config, 700), NOTHING);
        let tinted = ScreenConfig { tint: Some(Color(0xff0000)), ..Default::default() };
        assert!(close(through(matrix(&tinted, 0), [0.0; 3]), [0.2, 0.0, 0.0]));
    }
}
