//! Makes the pictures of our programs: flat shapes in a few plain colors, each described by the
//! distance to its edge. Run once after changing them:
//!
//! `cargo run --release -p rs-ui --example icons [name...]`

use rs_ui::image::Image;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

const SIZE: usize = 192;
/// Samples per pixel, in each direction.
const FINE: usize = 6;

/// From -1 at the left and at the top to 1.
type P = (f32, f32);
type Shape = Box<dyn Fn(P) -> f32>;

/// A shape, and its colors at the top and at the bottom.
struct Layer(Shape, u32, u32);

fn layer(shape: impl Fn(P) -> f32 + 'static, top: u32, bottom: u32) -> Layer {
    Layer(Box::new(shape), top, bottom)
}

fn plain(shape: impl Fn(P) -> f32 + 'static, color: u32) -> Layer {
    layer(shape, color, color)
}

fn block((x, y): P, at: P, half: P, round: f32) -> f32 {
    let (qx, qy) = ((x - at.0).abs() - half.0 + round, (y - at.1).abs() - half.1 + round);
    qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - round
}

fn disc((x, y): P, at: P, radius: f32) -> f32 {
    (x - at.0).hypot(y - at.1) - radius
}

fn line((x, y): P, a: P, b: P, half: f32) -> f32 {
    let (px, py, bx, by) = (x - a.0, y - a.1, b.0 - a.0, b.1 - a.1);
    let t = ((px * bx + py * by) / (bx * bx + by * by)).clamp(0.0, 1.0);
    (px - bx * t).hypot(py - by * t) - half
}

fn lines(p: P, points: &[P], half: f32) -> f32 {
    points.windows(2).map(|pair| line(p, pair[0], pair[1], half)).fold(f32::MAX, f32::min)
}

/// With corners as round as `round`.
fn polygon((x, y): P, points: &[P], round: f32) -> f32 {
    let mut best = f32::MAX;
    let mut inside = false;
    for (index, &a) in points.iter().enumerate() {
        let b = points[(index + 1) % points.len()];
        best = best.min(line((x, y), a, b, 0.0));
        if (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
    }
    (if inside { -best } else { best }) - round
}

fn settings() -> Vec<Layer> {
    let gear = |(x, y): P| {
        let angle = y.atan2(x);
        let tooth = ((8.0 * angle).cos() * 2.4).clamp(-1.0, 1.0);
        x.hypot(y) - (0.76 + 0.13 * tooth)
    };
    vec![
        layer(move |p| gear(p).max(-disc(p, (0.0, 0.0), 0.36)), 0x93a1b5, 0x66748a),
        layer(|p| disc(p, (0.0, 0.0), 0.36).max(-disc(p, (0.0, 0.0), 0.20)), 0x4aa8ff, 0x1f7ae0),
    ]
}

fn files() -> Vec<Layer> {
    vec![
        layer(
            |p| {
                let tab = block(p, (-0.44, -0.52), (0.42, 0.20), 0.12);
                tab.min(block(p, (0.0, 0.05), (0.86, 0.58), 0.13))
            },
            0xf0a818,
            0xe0930c,
        ),
        layer(|p| block(p, (0.0, -0.08), (0.74, 0.34), 0.06), 0xffffff, 0xeef3f8),
        layer(|p| block(p, (0.0, 0.18), (0.86, 0.49), 0.13), 0xffd968, 0xfbbf35),
        plain(|p| block(p, (0.0, 0.44), (0.30, 0.055), 0.05), 0xe39d14),
    ]
}

fn tasks() -> Vec<Layer> {
    vec![
        layer(|p| block(p, (0.0, 0.0), (0.84, 0.72), 0.18), 0x1fb6a6, 0x0d8a86),
        layer(|p| block(p, (0.0, 0.0), (0.70, 0.58), 0.08), 0x0f4a50, 0x0b3a42),
        plain(
            |p| {
                let beat = [
                    (-0.56, 0.10),
                    (-0.26, 0.10),
                    (-0.10, -0.34),
                    (0.12, 0.36),
                    (0.26, -0.02),
                    (0.56, -0.02),
                ];
                lines(p, &beat, 0.052)
            },
            0x7ff5dc,
        ),
    ]
}

/// An iron nut in the color of rust, which plays.
fn player() -> Vec<Layer> {
    let nut = |radius: f32| -> Vec<P> {
        (0..6)
            .map(|corner| (corner as f32 * 60.0 + 30.0).to_radians().sin_cos())
            .map(|(sin, cos)| (cos * radius, sin * radius))
            .collect()
    };
    let (outer, inner) = (nut(0.70), nut(0.52));
    vec![
        layer(move |p| polygon(p, &outer, 0.24), 0xf59a56, 0xb8401c),
        layer(move |p| polygon(p, &inner, 0.24), 0xe2683a, 0xa33413),
        plain(|p| polygon(p, &[(-0.17, -0.29), (0.32, 0.0), (-0.17, 0.29)], 0.09), 0xfff3e6),
    ]
}

/// For the parts of the shell that have no window of their own.
fn shell() -> Vec<Layer> {
    let mut layers = Vec::new();
    for (index, colors) in
        [(0x7cc6ff, 0x55acff), (0x62b7ff, 0x3d97fa), (0x4fa8fb, 0x2f86ee), (0x3d97fa, 0x1c70dc)]
            .into_iter()
            .enumerate()
    {
        let at = (-0.42 + 0.84 * (index % 2) as f32, -0.42 + 0.84 * (index / 2) as f32);
        layers.push(layer(move |p| block(p, at, (0.36, 0.36), 0.07), colors.0, colors.1));
    }
    layers
}

type Maker = fn() -> Vec<Layer>;

const PICTURES: [(&str, Maker); 5] = [
    ("player", player),
    ("files", files),
    ("tasks", tasks),
    ("settings", settings),
    ("shell", shell),
];

/// Red, green, blue and how solid it is, with the colors multiplied by the latter.
fn sample(layers: &[Layer], p: P) -> [f32; 4] {
    let mut color = [0.0; 4];
    for Layer(shape, top, bottom) in layers {
        if shape(p) < 0.0 {
            let share = (p.1 * 0.5 + 0.5).clamp(0.0, 1.0);
            let part = |shift: u32| {
                let (top, bottom) = ((top >> shift & 255) as f32, (bottom >> shift & 255) as f32);
                top + (bottom - top) * share
            };
            color = [part(16), part(8), part(0), 255.0];
        }
    }
    color
}

fn draw(layers: &[Layer]) -> Image {
    let pixels = (0..SIZE * SIZE)
        .map(|index| {
            let mut sum = [0.0; 4];
            for part in 0..FINE * FINE {
                let place = |pixel: usize, part: usize| {
                    (pixel as f32 + (part as f32 + 0.5) / FINE as f32) / SIZE as f32 * 2.0 - 1.0
                };
                let p = (place(index % SIZE, part % FINE), place(index / SIZE, part / FINE));
                let color = sample(layers, p);
                (0..4).for_each(|channel| sum[channel] += color[channel]);
            }
            let [r, g, b, a] = sum.map(|all| (all / (FINE * FINE) as f32).round() as u8);
            u32::from_be_bytes([a, r, g, b])
        })
        .collect();
    Image::new(SIZE, SIZE, pixels)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: COM for this thread, which lasts as long as the program.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
    let wanted: Vec<String> = std::env::args().skip(1).collect();
    for (name, picture) in PICTURES {
        if wanted.is_empty() || wanted.iter().any(|one| one == name) {
            let file = format!("{}/icons/{name}.png", env!("CARGO_MANIFEST_DIR"));
            let bytes = draw(&picture()).to_png()?;
            println!("{name}: {} KB", bytes.len() / 1024);
            std::fs::write(file, bytes)?;
        }
    }
    Ok(())
}
