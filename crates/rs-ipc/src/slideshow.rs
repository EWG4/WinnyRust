//! Which picture of the slideshow is shown now.
//!
//! It follows from the time alone, so all programs agree without talking to each other.

use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::config::DesktopConfig;

const KINDS: [&str; 9] = ["jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "webp", "heic"];

fn pictures(folder: &Path) -> Vec<PathBuf> {
    let Ok(items) = std::fs::read_dir(folder) else { return Vec::new() };
    let is_picture = |path: &PathBuf| {
        let kind = path.extension().map(|kind| kind.to_string_lossy().to_lowercase());
        kind.is_some_and(|kind| KINDS.contains(&kind.as_str()))
    };
    let mut list: Vec<PathBuf> =
        items.flatten().map(|item| item.path()).filter(is_picture).collect();
    list.sort();
    list
}

/// Mixes the bits of a number, so that neighbors have nothing in common.
fn mix(value: u64) -> u64 {
    let value = (value ^ value >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let value = (value ^ value >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ value >> 31
}

fn choose(turn: u64, count: usize, shuffle: bool) -> usize {
    let count = count as u64;
    if !shuffle || count < 2 {
        return (turn % count.max(1)) as usize;
    }
    let pick = |turn: u64| mix(turn) % count;
    let now = pick(turn);
    // Not the same one twice in a row.
    (if now == pick(turn.wrapping_sub(1)) { (now + 1) % count } else { now }) as usize
}

/// `None` without a slideshow, or if its folder has no pictures.
pub fn current(config: &DesktopConfig) -> Option<PathBuf> {
    let folder = config.slideshow.as_ref()?;
    let list = pictures(folder);
    if list.is_empty() {
        return None;
    }
    let turn = turn(config);
    list.get(choose(turn, list.len(), config.slideshow_shuffle)).cloned()
}

/// Counts the pictures since 1970.
pub fn turn(config: &DesktopConfig) -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    now / (u64::from(config.slideshow_minutes.max(1)) * 60)
}

/// Seconds until the next picture.
pub fn next(config: &DesktopConfig) -> Option<u64> {
    config.slideshow.as_ref()?;
    let length = u64::from(config.slideshow_minutes.max(1)) * 60;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    Some(length - now % length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_picture_gets_its_turn() {
        assert_eq!([0, 1, 2, 3].map(|turn| choose(turn, 3, false)), [0, 1, 2, 0]);
        let shuffled: Vec<usize> = (0..200).map(|turn| choose(turn, 5, true)).collect();
        assert!((0..5).all(|index| shuffled.contains(&index)));
        assert_ne!(shuffled[..5], [0, 1, 2, 3, 4]);
        assert_eq!(choose(7, 1, true), 0);
    }

    #[test]
    fn nothing_without_a_folder() {
        assert_eq!(current(&DesktopConfig::default()), None);
        let config = DesktopConfig { slideshow: Some("Z:/none".into()), ..Default::default() };
        assert_eq!(current(&config), None);
        assert!(next(&config).is_some_and(|left| (1..=1800).contains(&left)));
    }
}
