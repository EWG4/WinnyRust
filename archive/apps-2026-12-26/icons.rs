//! Makes the pictures of our programs: flat shapes in a few plain colors, each described by the
//! distance to its edge. Run once after changing them:
//!
//! `cargo run --release -p rs-ui --example icons [name...]`

use std::f32::consts::{PI, TAU};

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

fn cloud(p: P, at: P, size: f32) -> f32 {
    let q = ((p.0 - at.0) / size, (p.1 - at.1) / size);
    let puffs = disc(q, (-0.42, 0.12), 0.30).min(disc(q, (0.02, -0.12), 0.42)).min(disc(
        q,
        (0.48, 0.10),
        0.32,
    ));
    puffs.min(block(q, (0.03, 0.24), (0.76, 0.18), 0.18)) * size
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

fn calculator() -> Vec<Layer> {
    let mut layers = vec![
        layer(|p| block(p, (0.0, 0.0), (0.66, 0.86), 0.17), 0x4d9bff, 0x2a6fe0),
        plain(|p| block(p, (0.0, -0.52), (0.50, 0.19), 0.08), 0xdcecff),
    ];
    for index in 0..9 {
        let at = (-0.36 + 0.36 * (index % 3) as f32, -0.10 + 0.33 * (index / 3) as f32);
        let color = if index % 3 == 2 { 0xffc14d } else { 0xffffff };
        layers.push(plain(move |p| block(p, at, (0.135, 0.115), 0.055), color));
    }
    layers
}

fn clock() -> Vec<Layer> {
    let mut layers = vec![
        layer(|p| disc(p, (0.0, 0.0), 0.88), 0x3d8bf0, 0x2464c8),
        plain(|p| disc(p, (0.0, 0.0), 0.71), 0xf6f9fd),
    ];
    for index in 0..4 {
        let angle = index as f32 * PI / 2.0;
        let at = move |far: f32| (far * angle.sin(), far * angle.cos());
        layers.push(plain(move |p| line(p, at(0.56), at(0.61), 0.035), 0x9db2cc));
    }
    layers.push(plain(|p| lines(p, &[(0.0, -0.44), (0.0, 0.0), (0.30, 0.18)], 0.062), 0x24364d));
    layers.push(plain(|p| disc(p, (0.0, 0.0), 0.085), 0xf2643d));
    layers
}

fn todo() -> Vec<Layer> {
    vec![
        layer(|p| line(p, (-0.62, 0.10), (-0.20, 0.50), 0.20), 0x2b6fd6, 0x1c57b4),
        layer(|p| line(p, (-0.20, 0.50), (0.64, -0.44), 0.20), 0x6fb6ff, 0x3d8df2),
    ]
}

fn recorder() -> Vec<Layer> {
    vec![
        layer(
            |p| {
                let bow = disc(p, (0.0, -0.06), 0.62).max(-disc(p, (0.0, -0.06), 0.49));
                let bow = bow.max(-0.02 - p.1).min(line(p, (0.0, 0.56), (0.0, 0.80), 0.065));
                bow.min(line(p, (-0.30, 0.82), (0.30, 0.82), 0.065))
            },
            0x8f9db0,
            0x6d7b8f,
        ),
        layer(|p| line(p, (0.0, -0.52), (0.0, -0.02), 0.34), 0xff6f61, 0xe0404a),
        plain(
            |p| {
                let mark = |y: f32| line(p, (0.10, y), (0.30, y), 0.034);
                mark(-0.46).min(mark(-0.27)).min(mark(-0.08))
            },
            0xffc9c0,
        ),
    ]
}

fn camera() -> Vec<Layer> {
    vec![
        layer(
            |p| {
                let top = [(-0.30, -0.44), (-0.20, -0.62), (0.20, -0.62), (0.30, -0.44)];
                block(p, (0.0, 0.08), (0.88, 0.58), 0.18).min(polygon(p, &top, 0.06))
            },
            0x6d7d93,
            0x4c596c,
        ),
        plain(|p| disc(p, (0.0, 0.10), 0.43), 0xf2f6fb),
        layer(|p| disc(p, (0.0, 0.10), 0.32), 0x45a5ff, 0x1c68d8),
        plain(|p| disc(p, (-0.10, -0.01), 0.085), 0xcfe7ff),
        plain(|p| disc(p, (0.64, -0.24), 0.075), 0xffc14d),
    ]
}

fn player() -> Vec<Layer> {
    vec![
        layer(|p| disc(p, (0.0, 0.0), 0.88), 0xff9447, 0xee5a35),
        plain(|p| polygon(p, &[(-0.22, -0.36), (0.40, 0.0), (-0.22, 0.36)], 0.09), 0xffffff),
    ]
}

fn photos() -> Vec<Layer> {
    let frame = |p: P| block(p, (0.0, 0.0), (0.86, 0.72), 0.17);
    vec![
        layer(frame, 0x8fd0ff, 0x4aa4f5),
        plain(|p| disc(p, (0.40, -0.28), 0.17), 0xffd34f),
        plain(
            move |p| {
                let hill = [(-0.10, 1.0), (0.42, 0.02), (1.1, 0.9), (1.1, 1.2), (-0.1, 1.2)];
                polygon(p, &hill, 0.05).max(frame(p))
            },
            0x2f9e78,
        ),
        plain(
            move |p| {
                let hill = [(-1.2, 0.7), (-0.32, -0.22), (0.56, 1.0), (0.2, 1.3), (-1.2, 1.3)];
                polygon(p, &hill, 0.05).max(frame(p))
            },
            0x1d7f63,
        ),
    ]
}

fn weather() -> Vec<Layer> {
    vec![
        layer(
            |p| {
                let rays = (0..8).map(|index| {
                    let angle = index as f32 * TAU / 8.0 + PI / 8.0;
                    let at = |far: f32| (0.26 + far * angle.cos(), -0.26 + far * angle.sin());
                    line(p, at(0.53), at(0.63), 0.05)
                });
                rays.fold(disc(p, (0.26, -0.26), 0.40), f32::min)
            },
            0xffcf45,
            0xfba922,
        ),
        layer(|p| cloud(p, (-0.10, 0.34), 0.86), 0xffffff, 0xcfe2f7),
    ]
}

fn news() -> Vec<Layer> {
    vec![
        layer(|p| block(p, (0.14, 0.06), (0.74, 0.74), 0.14), 0xc3cedc, 0xa5b3c6),
        plain(|p| block(p, (-0.10, 0.0), (0.76, 0.80), 0.12), 0xf7f9fc),
        layer(|p| block(p, (-0.10, -0.50), (0.58, 0.14), 0.05), 0xf0553f, 0xdc3d33),
        layer(|p| block(p, (-0.42, 0.04), (0.26, 0.24), 0.05), 0x63b0ff, 0x3a86ea),
        plain(
            |p| {
                let short = |y: f32| line(p, (0.06, y), (0.42, y), 0.042);
                let long = |y: f32| line(p, (-0.62, y), (0.42, y), 0.042);
                short(-0.14).min(short(0.04)).min(short(0.22)).min(long(0.44)).min(long(0.62))
            },
            0xa9b6c6,
        ),
    ]
}

fn store() -> Vec<Layer> {
    let mut layers = vec![
        layer(
            |p| {
                let bow = block(p, (0.0, -0.44), (0.36, 0.40), 0.30);
                bow.max(-block(p, (0.0, -0.44), (0.25, 0.29), 0.20))
            },
            0x1b8f86,
            0x14746f,
        ),
        layer(|p| block(p, (0.0, 0.22), (0.80, 0.64), 0.17), 0x37c9a8, 0x139a8c),
    ];
    for (index, color) in [0xffffff, 0xe3fff6, 0xe3fff6, 0xffffff].into_iter().enumerate() {
        let at = (-0.16 + 0.32 * (index % 2) as f32, 0.08 + 0.32 * (index / 2) as f32);
        layers.push(plain(move |p| block(p, at, (0.135, 0.135), 0.03), color));
    }
    layers
}

fn voice() -> Vec<Layer> {
    let mut layers = vec![layer(
        |p| {
            let tail = [(-0.44, 0.40), (-0.06, 0.40), (-0.42, 0.80)];
            block(p, (0.0, -0.10), (0.86, 0.62), 0.30).min(polygon(p, &tail, 0.05))
        },
        0xa485ff,
        0x7049e0,
    )];
    for (index, tall) in [0.10, 0.26, 0.38, 0.22, 0.12].into_iter().enumerate() {
        let x = -0.48 + 0.24 * index as f32;
        layers.push(plain(move |p| line(p, (x, -0.10 - tall), (x, -0.10 + tall), 0.062), 0xffffff));
    }
    layers
}

fn widgets() -> Vec<Layer> {
    vec![
        layer(|p| block(p, (-0.44, -0.24), (0.39, 0.59), 0.13), 0x58a9ff, 0x2c74e6),
        layer(|p| block(p, (0.44, -0.49), (0.39, 0.34), 0.13), 0xffcb52, 0xf8a62a),
        layer(|p| block(p, (-0.44, 0.64), (0.39, 0.19), 0.11), 0xff8175, 0xe9544f),
        layer(|p| block(p, (0.44, 0.38), (0.39, 0.45), 0.13), 0x3fcaa9, 0x17998a),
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

const PICTURES: [(&str, Maker); 16] = [
    ("calculator", calculator),
    ("clock", clock),
    ("todo", todo),
    ("recorder", recorder),
    ("camera", camera),
    ("player", player),
    ("photos", photos),
    ("weather", weather),
    ("news", news),
    ("store", store),
    ("voice", voice),
    ("widgets", widgets),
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
