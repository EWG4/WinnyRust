//! The clouds of these days, from a picture of the whole Earth that a satellite of NASA has taken.
//!
//! Once a day, and only if the user wants it: see `orbit.online`. The server gets nothing but the date
//! of the picture. What is white in it and not in the map of the ground is a cloud. Until the first
//! one is there, and where the Sun does not rise at that time of the year, the clouds that come with
//! the program stay.

use std::{
    path::PathBuf,
    time::{Duration, SystemTime},
};

use anyhow::{Context, ensure};
use rs_system::web;
use rs_ui::image::{self, Image};

use crate::{
    clock,
    lanes::{F8, LANES, f8},
    math::log2,
    texture::{self, Chart, Veil},
};

const WIDTH: usize = 4096;
const HEIGHT: usize = WIDTH / 2;
/// Pixels each way for one point of what is only needed roughly.
const STEP: usize = 8;
const COLUMNS: usize = WIDTH / STEP;
const ROWS: usize = HEIGHT / STEP;

fn store() -> Option<PathBuf> {
    Some(rs_ipc::paths::data_dir().ok()?.join("clouds.map"))
}

fn age() -> Option<Duration> {
    let time = store()?.metadata().ok()?.modified().ok()?;
    SystemTime::now().duration_since(time).ok()
}

pub fn are_due() -> bool {
    age().is_none_or(|age| age > Duration::from_secs(20 * 3600))
}

/// The last ones, if they are not too old. Needs COM.
pub fn known() -> Option<Veil> {
    age().filter(|age| *age < Duration::from_secs(8 * 24 * 3600))?;
    let bytes = std::fs::read(store()?).ok()?;
    Veil::read(&bytes).inspect_err(|error| tracing::warn!(%error, "the clouds cannot be read")).ok()
}

/// Gets the picture of the day before yesterday, the last one that surely is complete, and keeps its
/// clouds. Takes some seconds. Needs COM.
pub fn renew(ground: &Chart, before: &Veil) -> anyhow::Result<()> {
    let day = clock::local(clock::unix() - 2.0 * 86_400.0);
    let path = format!(
        "/wms/epsg4326/best/wms.cgi?SERVICE=WMS&REQUEST=GetMap&VERSION=1.3.0\
         &LAYERS=VIIRS_NOAA20_CorrectedReflectance_TrueColor&CRS=EPSG:4326&BBOX=-90,-180,90,180\
         &WIDTH={WIDTH}&HEIGHT={HEIGHT}&FORMAT=image/jpeg&TIME={:04}-{:02}-{:02}",
        day.wYear, day.wMonth, day.wDay
    );
    let picture = image::decode(&web::bytes("gibs.earthdata.nasa.gov", &path, 16 << 20)?)?;
    let clouds = extract(&picture, ground, before)?;
    drop(picture);
    let parts: windows::core::Result<Vec<Vec<u8>>> = clouds
        .chunks(WIDTH * HEIGHT / 4)
        .map(|part| {
            let pixels = part.iter().map(|light| 0xff00_0000 | (u32::from(*light) * 0x0001_0101));
            Image::new(WIDTH, HEIGHT / 4, pixels.collect()).to_jpeg()
        })
        .collect();
    let path = store().context("no folder")?;
    let new = path.with_extension("new");
    std::fs::write(&new, texture::pack(WIDTH, HEIGHT, &parts?))?;
    std::fs::rename(new, path)?;
    Ok(())
}

/// What is a cloud in the picture, from 0 to 255.
fn extract(picture: &Image, ground: &Chart, before: &Veil) -> anyhow::Result<Vec<u8>> {
    ensure!((picture.width, picture.height) == (WIDTH, HEIGHT), "the picture has another size");
    let parts = |pixel: u32| [16, 8, 0].map(|shift| (pixel >> shift) as u8);
    let (mut light, mut holes) = (vec![0.0f32; COLUMNS * ROWS], vec![0.0f32; COLUMNS * ROWS]);
    for (index, pixel) in picture.pixels.iter().enumerate() {
        let place = index / WIDTH / STEP * COLUMNS + index % WIDTH / STEP;
        let [red, green, blue] = parts(*pixel);
        light[place] += f32::from(red.min(green).min(blue)) / (STEP * STEP) as f32;
        holes[place] += f32::from(u8::from(red.max(green).max(blue) < 6)) / (STEP * STEP) as f32;
    }
    // Between 50 degrees south and north the Sun rises every day.
    let sure = &holes[ROWS * 40 / 180 * COLUMNS..ROWS * 140 / 180 * COLUMNS];
    let missing = sure.iter().sum::<f32>() / sure.len() as f32;
    ensure!(missing < 0.2, "{:.0} % of the picture are missing", missing * 100.0);

    // Haze and the mirror image of the Sun on the sea are smooth and have no bright cloud near them.
    let low = soft(&spread(&light, 1, f32::min), 1);
    let high = soft(&spread(&light, 2, f32::max), 2);
    // Light fades long before it is gone.
    let unknown = soft(&spread(&holes, 5, f32::max), 3);
    let rough = |grid: &[f32], scale: f32| {
        Veil::new(COLUMNS, grid.iter().map(|value| (value * scale + 0.5) as u8).collect())
    };
    let (low, high, unknown) = (rough(&low, 1.0), rough(&high, 1.0), rough(&unknown, 255.0));

    let own = log2(ground.width() as f32 / WIDTH as f32);
    let other = log2(before.width() as f32 / WIDTH as f32);
    let one = f8(1.0);
    let mut clouds = Vec::with_capacity(WIDTH * HEIGHT);
    for (y, row) in picture.pixels.as_chunks::<WIDTH>().0.iter().enumerate() {
        let v = f8((y as f32 + 0.5) / HEIGHT as f32);
        let away = ((y as f32 + 0.5) / HEIGHT as f32 * 180.0 - 90.0).abs();
        let warm = ((48.0 - away) / 12.0).clamp(0.0, 1.0);
        let cold = ((away - 36.0) / 12.0).clamp(0.0, 1.0) * 0.8;
        for (x, pixels) in row.as_chunks::<LANES>().0.iter().enumerate() {
            let u = F8::from(std::array::from_fn(|lane| {
                ((x * LANES + lane) as f32 + 0.5) / WIDTH as f32
            }));
            let here = F8::from(pixels.map(|pixel| {
                let [red, green, blue] = parts(pixel);
                f32::from(red.min(green).min(blue))
            }));
            let stored = ground.stored(u, v, own);
            let bare = least(stored.x, least(stored.y, stored.z)) * 255.0;
            let calm = one - ((high.at(u, v, 0.0) * 255.0 - 120.0) * (1.0 / 80.0)).unit();
            let low = low.at(u, v, 0.0) * 255.0;
            let haze =
                (low + calm * 14.0).min(150.0) * (calm * 0.45 + 0.55) * warm + low.min(70.0) * cold;
            let water = (f8(45.0) - bare).above(0.0);
            let base = most(haze * water, (bare * 0.95 + 8.0).min(215.0));
            let cover = ((here - base - 8.0) / (f8(247.0) - base.min(150.0))).unit();
            // Ice is as white as they are.
            let cover = cover * (one - ((bare - 150.0) * (1.0 / 60.0)).unit() * 0.75);
            let cover = ((cover - 0.04) * (1.0 / 0.96)).unit();
            let cover = cover.mix(before.at(u, v, other), unknown.at(u, v, 0.0));
            clouds.extend(cover.array().map(|cover| (cover * 255.0 + 0.5) as u8));
        }
    }
    Ok(clouds)
}

fn least(a: F8, b: F8) -> F8 {
    a - (a - b).max(0.0)
}

fn most(a: F8, b: F8) -> F8 {
    a + (b - a).max(0.0)
}

/// The smallest or largest value around each point.
fn spread(grid: &[f32], reach: usize, pick: fn(f32, f32) -> f32) -> Vec<f32> {
    around(grid, reach, |values| values.reduce(pick).unwrap_or_default())
}

fn soft(grid: &[f32], reach: usize) -> Vec<f32> {
    let share = 1.0 / (2 * reach + 1) as f32;
    let once = around(grid, reach, |values| values.sum::<f32>() * share);
    around(&once, reach, |values| values.sum::<f32>() * share)
}

/// Makes one value of all next to a point, first along the rows and then along the columns.
fn around(
    grid: &[f32],
    reach: usize,
    join: impl Fn(&mut dyn Iterator<Item = f32>) -> f32,
) -> Vec<f32> {
    let along = |x: usize, y: usize| {
        join(
            &mut (0..=2 * reach)
                .map(|step| grid[y * COLUMNS + (x + COLUMNS + step - reach) % COLUMNS]),
        )
    };
    let rows: Vec<f32> =
        (0..COLUMNS * ROWS).map(|index| along(index % COLUMNS, index / COLUMNS)).collect();
    let down = |x: usize, y: usize| {
        join(
            &mut (0..=2 * reach)
                .map(|step| rows[(y + step).saturating_sub(reach).min(ROWS - 1) * COLUMNS + x]),
        )
    };
    (0..COLUMNS * ROWS).map(|index| down(index % COLUMNS, index / COLUMNS)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "asks NASA"]
    fn the_clouds_of_these_days() {
        // SAFETY: for this thread, until it ends.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let large = crate::bodies::BODIES[crate::bodies::EARTH].map.large;
        let ground = Chart::read(large).unwrap().smaller();
        let started = std::time::Instant::now();
        renew(&ground, &crate::maps::usual_clouds().unwrap()).unwrap();
        println!("clouds after {:?}", started.elapsed());
        assert!(!are_due());
        assert_eq!(known().unwrap().width(), WIDTH);
    }

    #[test]
    fn what_is_white_is_a_cloud() {
        let ground = Chart::new(64, &[0x0010_2030; 64 * 32]);
        let before = Veil::new(64, vec![77; 64 * 32]);
        let mut picture = Image::new(WIDTH, HEIGHT, vec![0xff14_2434; WIDTH * HEIGHT]);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                if (1000..1400).contains(&x) && (900..1100).contains(&y) {
                    picture.pixels[y * WIDTH + x] = 0xfff0_f0f0;
                }
                if y > 1900 {
                    picture.pixels[y * WIDTH + x] = 0xff00_0000;
                }
            }
        }
        let clouds = extract(&picture, &ground, &before).unwrap();
        let at = |x: usize, y: usize| clouds[y * WIDTH + x];
        assert!(at(1200, 1000) > 225, "{}", at(1200, 1000));
        assert!(at(2500, 1000) < 5, "{}", at(2500, 1000));
        // Without light, the old ones stay.
        assert!(at(1200, 2000).abs_diff(77) < 3, "{}", at(1200, 2000));

        picture.pixels.iter_mut().for_each(|pixel| *pixel = 0xff00_0000);
        assert!(extract(&picture, &ground, &before).is_err());
    }
}
