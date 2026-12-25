//! The symbol of a service: three sheets on top of each other, drawn here since the one of the
//! symbol font is only an outline.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use rs_ui::{
    geometry::{Color, Rect},
    image::Image,
    painter::Painter,
};

use super::Id;

/// The outline, for menus.
pub const SERVICE: char = '\u{E81E}';

/// Different sizes and colors at a time are few.
const MOST: usize = 24;

thread_local! {
    static KNOWN: RefCell<HashMap<(usize, u32), Rc<Image>>> = RefCell::default();
}

/// Any symbol, and the sheets for a service.
pub fn draw(p: &mut Painter<'_, Id>, area: Rect, glyph: char, size: f32, color: Color) {
    if glyph != SERVICE {
        return p.glyph(area, glyph, size, color);
    }
    let pixels = (size * 1.2 * p.scale()).round().max(1.0) as usize;
    let image = KNOWN.with_borrow_mut(|known| {
        if known.len() >= MOST {
            known.clear();
        }
        Rc::clone(known.entry((pixels, color.0)).or_insert_with(|| Rc::new(sheets(pixels, color))))
    });
    p.picture(area, &image, 1.0);
}

/// How much one sees of the sheets at a place, both from 0 to 1.
fn cover(x: f32, y: f32) -> f32 {
    // Half the height of a sheet, the way down to the next, and the gap between them.
    const HALF: f32 = 0.235;
    const STEP: f32 = 0.21;
    const GAP: f32 = 0.065;
    let inside = |middle: f32| (x - 0.5).abs() / 0.47 + (y - middle).abs() / HALF <= 1.0;
    for (index, light) in [1.0, 0.6, 0.35].into_iter().enumerate() {
        let middle = 0.29 + STEP * index as f32;
        if inside(middle) {
            return light;
        }
        if inside(middle + GAP) {
            return 0.0;
        }
    }
    0.0
}

fn sheets(size: usize, color: Color) -> Image {
    // Each pixel is the middle of this many places in both directions.
    const FINE: usize = 6;
    let [alpha, rgb @ ..] = color.0.to_be_bytes();
    let pixels = (0..size * size)
        .map(|at| {
            let place = |pixel: usize, part: usize| {
                (pixel as f32 + (part as f32 + 0.5) / FINE as f32) / size as f32
            };
            let sum: f32 = (0..FINE * FINE)
                .map(|part| cover(place(at % size, part % FINE), place(at / size, part / FINE)))
                .sum();
            let alpha = f32::from(alpha) * sum / (FINE * FINE) as f32;
            let [r, g, b] = rgb.map(|part| (f32::from(part) * alpha / 255.0).round() as u8);
            u32::from_be_bytes([alpha.round() as u8, r, g, b])
        })
        .collect();
    Image::new(size, size, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sheets_are_in_the_middle() {
        let image = sheets(40, Color::rgb(0xff8000));
        let rows: Vec<usize> =
            (0..40).filter(|y| image.pixels[y * 40..][..40].iter().any(|p| *p != 0)).collect();
        assert!((rows[0] + rows[rows.len() - 1]).abs_diff(39) <= 1, "{rows:?}");
        // The color is there, and the lower sheets are weaker.
        assert_eq!(image.pixels[11 * 40 + 20], 0xffff_8000);
        assert!(image.pixels.iter().all(|pixel| pixel >> 24 >= (pixel >> 16 & 0xff)));
    }
}
