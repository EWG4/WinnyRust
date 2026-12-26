//! Pictures on disk, so that the first frame already shows them.

use std::{fs, io, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::image::Image;

const VERSION: u32 = 3;

#[derive(Serialize, Deserialize)]
struct Stored {
    item: String,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

fn file(name: &str) -> io::Result<PathBuf> {
    Ok(rs_ipc::paths::data_dir()?.join("cache").join(name))
}

/// Empty if there is nothing usable in this file.
pub fn load(name: &str) -> Vec<(String, Image)> {
    let Some(bytes) = file(name).ok().and_then(|file| fs::read(file).ok()) else {
        return Vec::new();
    };
    decode(&bytes).unwrap_or_default()
}

fn decode(bytes: &[u8]) -> Option<Vec<(String, Image)>> {
    let (version, rest) = postcard::take_from_bytes::<u32>(bytes).ok()?;
    if version != VERSION {
        return None;
    }
    let stored: Vec<Stored> = postcard::from_bytes(rest).ok()?;
    let images = stored.into_iter().filter_map(|stored| {
        let (width, height) = (stored.width as usize, stored.height as usize);
        let pixels: Vec<u32> = stored
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| u32::from_le_bytes(*pixel))
            .collect();
        (pixels.len() == width.checked_mul(height)?)
            .then(|| (stored.item, Image::new(width, height, pixels)))
    });
    Some(images.collect())
}

fn encode<'a>(icons: impl Iterator<Item = (&'a str, &'a Image)>) -> io::Result<Vec<u8>> {
    let stored: Vec<Stored> = icons
        .map(|(item, image)| Stored {
            item: item.to_owned(),
            width: image.width as u32,
            height: image.height as u32,
            pixels: image.pixels.iter().flat_map(|pixel| pixel.to_le_bytes()).collect(),
        })
        .collect();
    let mut bytes = postcard::to_stdvec(&VERSION).map_err(io::Error::other)?;
    bytes.extend(postcard::to_stdvec(&stored).map_err(io::Error::other)?);
    Ok(bytes)
}

pub fn save<'a>(name: &str, icons: impl Iterator<Item = (&'a str, &'a Image)>) -> io::Result<()> {
    let file = file(name)?;
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temporary, encode(icons)?)?;
    fs::rename(&temporary, &file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_garbage() {
        let image = Image::new(2, 1, vec![0xff00_1122, 0x8012_0304]);
        let bytes = encode([("a", &image)].into_iter()).unwrap();
        assert_eq!(decode(&bytes).unwrap(), [("a".to_owned(), image)]);
        assert!(decode(&bytes[..bytes.len() - 3]).is_none());
        assert!(decode(&[]).is_none());
    }
}
