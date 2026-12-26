//! Liquid glass: a clear, thick piece of glass over whatever is behind the window.
//!
//! Near the edge the surface curves, so what is behind appears bent towards the middle, and the
//! colors part a little. Light from the top left draws a bright line along the rim and a weaker
//! one opposite. Computed once per window position; every frame then only copies it.

use windows::Win32::Foundation::RECT;

use crate::{backdrop::Backdrop, geometry::Color};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glass {
    /// In pixels.
    pub radius: f32,
    /// How far from the edge the surface curves.
    pub rim: f32,
    /// How far the curve moves what is behind it.
    pub bend: f32,
    pub tint: Color,
    /// Around the glass, in pixels. 0 for none.
    pub shadow: f32,
    /// Thickness of the bright line.
    pub line: f32,
    /// A calm surface with a line of this color around it, without any light on it.
    pub border: Option<Color>,
}

/// Where the light comes from.
pub const LIGHT: (f32, f32) = (-0.45, -0.89);
const SATURATION: f32 = 1.45;

/// Distance to the edge, negative inside, and the direction towards it.
pub fn edge(x: f32, y: f32, center: (f32, f32), half: (f32, f32), radius: f32) -> (f32, f32, f32) {
    let (dx, dy) = (x - center.0, y - center.1);
    let (qx, qy) = (dx.abs() - half.0 + radius, dy.abs() - half.1 + radius);
    if qx > 0.0 && qy > 0.0 {
        let length = qx.hypot(qy);
        (length - radius, dx.signum() * qx / length, dy.signum() * qy / length)
    } else if qx > qy {
        (qx - radius, dx.signum(), 0.0)
    } else {
        (qy - radius, 0.0, dy.signum())
    }
}

fn pack(color: [f32; 3], alpha: f32) -> u32 {
    let channel = |value: f32| (value.clamp(0.0, 255.0) * alpha + 0.5) as u32;
    ((alpha * 255.0 + 0.5) as u32) << 24
        | channel(color[0]) << 16
        | channel(color[1]) << 8
        | channel(color[2])
}

/// Fills `out`, a surface whose top left corner is at `origin` on the screen, with a piece of
/// glass covering `area` and its shadow.
pub fn render(
    out: &mut [u32],
    width: usize,
    area: RECT,
    origin: (i32, i32),
    backdrop: &Backdrop,
    glass: &Glass,
) {
    /// Less than this is done before another thread has started.
    const WORTH_IT: usize = 1 << 18;
    let band = |out: &mut [u32], first: usize| match glass.border {
        Some(border) => render_soft(out, first, width, area, origin, backdrop, glass, border),
        None => render_liquid(out, first, width, area, origin, backdrop, glass),
    };
    let helpers = (out.len() / WORTH_IT)
        .min(std::thread::available_parallelism().map_or(1, |count| count.get() / 2))
        .min(8);
    if helpers < 2 {
        return band(out, 0);
    }
    let rows = (out.len() / width).div_ceil(helpers);
    std::thread::scope(|scope| {
        for (index, part) in out.chunks_mut(rows * width).enumerate() {
            scope.spawn(move || band(part, index * rows));
        }
    });
}

/// `out` starts at the row `first`.
fn render_liquid(
    out: &mut [u32],
    first: usize,
    width: usize,
    area: RECT,
    origin: (i32, i32),
    backdrop: &Backdrop,
    glass: &Glass,
) {
    let (w, h) = ((area.right - area.left) as f32, (area.bottom - area.top) as f32);
    let half = (w / 2.0, h / 2.0);
    let center = (area.left as f32 + half.0, area.top as f32 + half.1);
    let radius = glass.radius.min(half.0).min(half.1);
    // The curve may not reach beyond the center of a corner, where its direction is undefined.
    let rim = glass.rim.min(if radius > 0.0 { radius } else { half.1 }).max(1.0);
    let [tint_alpha, tr, tg, tb] = glass.tint.0.to_be_bytes().map(f32::from);
    let (tint, tint_alpha) = ([tr, tg, tb], tint_alpha / 255.0);

    let behind = |x: f32, y: f32| backdrop.sample(x + origin.0 as f32, y + origin.1 as f32);
    let finish = |color: [f32; 3], light: f32| {
        let gray = 0.3 * color[0] + 0.59 * color[1] + 0.11 * color[2];
        std::array::from_fn(|i| {
            let vivid = (gray + (color[i] - gray) * SATURATION).clamp(0.0, 255.0);
            let tinted = vivid + (tint[i] - vivid) * tint_alpha;
            tinted + (255.0 - tinted) * light
        })
    };

    for (row, pixels) in (first..).zip(out.chunks_exact_mut(width)) {
        let y = row as f32 + 0.5;
        // A soft reflection of the sky, strongest at the top.
        let sheen = 0.075 * (1.0 - ((y - area.top as f32) / h).clamp(0.0, 1.0)).powi(2);
        for (column, pixel) in pixels.iter_mut().enumerate() {
            let x = column as f32 + 0.5;
            let (distance, nx, ny) = edge(x, y, center, half, radius);
            if distance >= 0.5 {
                *pixel = shadow(x, y, center, half, radius, glass.shadow);
                continue;
            }
            let depth = -distance;
            if depth > rim + 1.0 {
                *pixel = pack(finish(behind(x, y), sheen), 1.0);
                continue;
            }
            // The side of a drop: flat inside, steep at the edge.
            let t = (1.0 - depth / rim).clamp(0.0, 1.0);
            let bend = glass.bend * (1.0 - (1.0 - t * t).sqrt());
            let part = |amount: f32| behind(x - nx * bend * amount, y - ny * bend * amount);
            let (red, green, blue) = (part(1.08), part(1.0), part(0.92));
            let facing = nx * LIGHT.0 + ny * LIGHT.1;
            let line = (-(depth - 0.6).max(0.0) / glass.line).exp();
            let shine = 0.16 + 0.74 * facing.max(0.0).powf(1.4) + 0.36 * (-facing).max(0.0).powi(2);
            let light = (sheen + line * shine + 0.10 * t.powi(3)).min(0.95);
            let color = finish([red[0], green[1], blue[2]], light);
            let cover = (0.5 - distance).clamp(0.0, 1.0);
            *pixel = if cover >= 1.0 {
                pack(color, 1.0)
            } else {
                // Over its own shadow.
                let under = shadow(x, y, center, half, radius, glass.shadow) >> 24;
                let rest = (under as f32 / 255.0 * (1.0 - cover) * 255.0 + 0.5) as u32;
                pack(color, cover) + (rest << 24)
            };
        }
    }
}

#[expect(clippy::too_many_arguments)]
fn render_soft(
    out: &mut [u32],
    first: usize,
    width: usize,
    area: RECT,
    origin: (i32, i32),
    backdrop: &Backdrop,
    glass: &Glass,
    border: Color,
) {
    let half = ((area.right - area.left) as f32 / 2.0, (area.bottom - area.top) as f32 / 2.0);
    let center = (area.left as f32 + half.0, area.top as f32 + half.1);
    let radius = glass.radius.min(half.0).min(half.1);
    let split = |color: Color| {
        let [a, r, g, b] = color.0.to_be_bytes().map(f32::from);
        ([r, g, b], a / 255.0)
    };
    let ((tint, alpha), (line, strength)) = (split(glass.tint), split(border));
    let mix = |from: [f32; 3], to: [f32; 3], share: f32| -> [f32; 3] {
        std::array::from_fn(|i| from[i] + (to[i] - from[i]) * share)
    };
    let solid = alpha >= 0.999;
    let whole = pack(tint, 1.0);
    // Only near the edge the distance to it matters.
    let near = (radius.max(glass.line) + 2.0).ceil() as i32;
    for (row, pixels) in (first..).zip(out.chunks_exact_mut(width)) {
        let inside = (area.top + near..area.bottom - near).contains(&(row as i32));
        let y = row as f32 + 0.5;
        for (column, pixel) in pixels.iter_mut().enumerate() {
            let x = column as f32 + 0.5;
            let ground = || {
                if solid {
                    return tint;
                }
                let behind = backdrop.sample(x + origin.0 as f32, y + origin.1 as f32);
                mix(behind, tint, alpha)
            };
            if inside && (area.left + near..area.right - near).contains(&(column as i32)) {
                *pixel = if solid { whole } else { pack(ground(), 1.0) };
                continue;
            }
            let (distance, ..) = edge(x, y, center, half, radius);
            if distance >= 0.5 {
                *pixel = shadow(x, y, center, half, radius, glass.shadow);
                continue;
            }
            let on_line = (glass.line + 0.5 + distance).clamp(0.0, 1.0) * strength;
            let color = mix(ground(), line, on_line);
            let cover = (0.5 - distance).clamp(0.0, 1.0);
            let under = shadow(x, y, center, half, radius, glass.shadow) >> 24;
            let rest = (under as f32 * (1.0 - cover) + 0.5) as u32;
            *pixel = pack(color, cover) + (rest << 24);
        }
    }
}

/// Black, softer with the distance, and a little lower than the glass.
fn shadow(x: f32, y: f32, center: (f32, f32), half: (f32, f32), radius: f32, size: f32) -> u32 {
    if size <= 0.0 {
        return 0;
    }
    let (distance, ..) = edge(x, y - size * 0.22, center, half, radius);
    let fade = 1.0 - (distance.max(0.0) / (size * 0.78)).min(1.0);
    ((0.34 * fade * fade * 255.0) as u32) << 24
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLASS: Glass = Glass {
        radius: 20.0,
        rim: 14.0,
        bend: 20.0,
        tint: Color(0),
        shadow: 10.0,
        line: 1.2,
        border: None,
    };

    fn piece(glass: &Glass) -> Vec<u32> {
        let screen = RECT { left: 0, top: 0, right: 100, bottom: 80 };
        let backdrop =
            Backdrop::test(screen, |x, _| if x < 50 { 0x00_c0_20_20 } else { 0x00_20_20_c0 });
        let mut out = vec![0; 100 * 80];
        let area = RECT { left: 10, top: 10, right: 90, bottom: 70 };
        render(&mut out, 100, area, (0, 0), &backdrop, glass);
        out
    }

    #[test]
    fn glass_is_opaque_inside_and_fades_outside() {
        let out = piece(&GLASS);
        assert_eq!(out[40 * 100 + 30] >> 24, 255);
        assert_eq!(out[0] >> 24, 0, "nothing in the corner of the window");
        let below = out[74 * 100 + 50];
        assert!((1..120).contains(&(below >> 24)) && below & 0x00ff_ffff == 0, "a black shadow");
        let clear = piece(&Glass { shadow: 0.0, ..GLASS });
        assert_eq!(clear[74 * 100 + 50], 0);
        // Premultiplied: no color is stronger than its alpha.
        for pixel in out {
            let [a, r, g, b] = pixel.to_be_bytes();
            assert!(r <= a && g <= a && b <= a, "{pixel:08x}");
        }
    }

    #[test]
    fn soft_surfaces_have_one_color_and_a_line() {
        let tint = Color::rgb(0x202020);
        let out = piece(&Glass { tint, line: 1.0, border: Some(Color::rgb(0x505050)), ..GLASS });
        assert_eq!(out[40 * 100 + 30], tint.0);
        assert_eq!(out[40 * 100 + 60], tint.0);
        assert_eq!(out[10 * 100 + 50], 0xff50_5050, "the line at the top");
        assert_eq!(out[0], 0);
        assert!(out[74 * 100 + 50] >> 24 > 0, "a shadow");
    }

    #[test]
    fn the_rim_is_lit_from_the_top_left() {
        let out = piece(&GLASS);
        let brightness = |x: usize, y: usize| out[y * 100 + x] >> 8 & 255;
        assert!(brightness(50, 10) > brightness(50, 40) + 60, "a bright line at the top");
        assert!(brightness(50, 10) > brightness(50, 69), "brighter than at the bottom");
    }

    #[test]
    fn the_rim_bends_what_is_behind() {
        // A line down the middle, seen through a narrow piece of glass right of it.
        let screen = RECT { left: 0, top: 0, right: 200, bottom: 100 };
        let backdrop = Backdrop::test(screen, |x, _| if x < 120 { 0 } else { 0x00ff_ffff });
        let mut out = vec![0; 200 * 100];
        let area = RECT { left: 110, top: 10, right: 190, bottom: 90 };
        let glass = Glass { shadow: 0.0, bend: 24.0, ..GLASS };
        render(&mut out, 200, area, (0, 0), &backdrop, &glass);
        // Without bending this place would show the dark side.
        let pixel = out[50 * 200 + 112] & 255;
        assert!(pixel > 150, "{pixel}");
    }

    /// Large pieces are drawn by several threads. Nobody may see where one of them ends.
    #[test]
    fn threads_draw_the_same() {
        let screen = RECT { left: 0, top: 0, right: 1300, bottom: 900 };
        let backdrop = Backdrop::test(screen, |x, y| (x as u32 * 7) << 8 ^ y as u32);
        let area = RECT { left: 20, top: 20, right: 1280, bottom: 880 };
        for border in [None, Some(Color(0xff40_4040))] {
            let glass = Glass { border, tint: Color(0xc010_1012), ..GLASS };
            let (mut whole, mut parts) = (vec![0; 1300 * 900], vec![0; 1300 * 900]);
            let time = std::time::Instant::now();
            match border {
                Some(line) => {
                    render_soft(&mut whole, 0, 1300, area, (0, 0), &backdrop, &glass, line);
                }
                None => render_liquid(&mut whole, 0, 1300, area, (0, 0), &backdrop, &glass),
            }
            let one = time.elapsed();
            render(&mut parts, 1300, area, (0, 0), &backdrop, &glass);
            println!("one thread {one:?}, several {:?}", time.elapsed() - one);
            assert!(whole == parts);
        }
    }
}
