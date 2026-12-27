//! What is worth knowing about one file: dimensions, length, artist, and how a text begins.

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use windows::{
    Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{
            IShellItem2,
            PropertiesSystem::{
                GPS_BESTEFFORT, IPropertyStore, PDFF_DEFAULT, PSFormatForDisplayAlloc,
                PSGetPropertyKeyFromName,
            },
        },
    },
    core::{Interface, Result, w},
};

use crate::{
    entry::Entry,
    filter, ops,
    peek::{self, Page},
};

/// In pixels: sharp on a large screen, too.
const PAGE_WIDTH: u32 = 700;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub path: PathBuf,
    /// Name and value.
    pub rows: Vec<(String, String)>,
    /// The beginning of a text file.
    pub text: Option<String>,
    /// A page of a PDF.
    pub page: Option<Page>,
}

/// Reads what the file says about itself. `page` is the page of a document, counted from 0.
pub fn look(entry: &Entry, page: u32) -> Facts {
    let rows = properties(&entry.path).unwrap_or_default();
    let text = (!entry.is_dir && !entry.is_shell && !entry.has_preview())
        .then(|| peek::words(&entry.path).or_else(|| beginning(&entry.path)))
        .flatten();
    let page = (entry.extension() == "pdf")
        .then(|| {
            peek::page(&entry.path, page, PAGE_WIDTH)
                .inspect_err(|error| tracing::debug!(%error, "no picture of the page"))
                .ok()
        })
        .flatten();
    Facts { path: entry.path.clone(), rows, text, page }
}

/// Only what the file says about itself, for a quick look. Files that are still in a cloud are left
/// there: reading one would fetch it.
pub fn brief(entry: &Entry) -> Vec<(String, String)> {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_READ: u32 = 0x40_0000;
    if entry.is_dir || entry.is_shell {
        return Vec::new();
    }
    let is_here = std::fs::symlink_metadata(&entry.path).is_ok_and(|metadata| {
        metadata.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_READ) == 0
    });
    if is_here { properties(&entry.path).unwrap_or_default() } else { Vec::new() }
}

fn properties(path: &Path) -> Result<Vec<(String, String)>> {
    let wanted = [
        (w!("System.Image.Dimensions"), "Dimensions"),
        (w!("System.Video.FrameWidth"), "Frame width"),
        (w!("System.Video.FrameHeight"), "Frame height"),
        (w!("System.Media.Duration"), "Length"),
        (w!("System.Music.Artist"), "Artist"),
        (w!("System.Music.AlbumTitle"), "Album"),
        (w!("System.Audio.EncodingBitrate"), "Bit rate"),
        (w!("System.Photo.CameraModel"), "Camera"),
        (w!("System.Photo.DateTaken"), "Taken"),
        (w!("System.Document.PageCount"), "Pages"),
        (w!("System.Author"), "Author"),
        (w!("System.Title"), "Title"),
        (w!("System.FileDescription"), "Description"),
        (w!("System.Company"), "Company"),
        (w!("System.FileVersion"), "Version"),
        (w!("System.Link.TargetParsingPath"), "Target"),
    ];
    let mut rows = Vec::new();
    // SAFETY: COM is initialized on this thread, all out-pointers are valid, and texts are copied
    // before they are freed.
    unsafe {
        let store: IPropertyStore =
            ops::item(path)?.cast::<IShellItem2>()?.GetPropertyStore(GPS_BESTEFFORT)?;
        for (name, title) in wanted {
            let mut key = Default::default();
            if PSGetPropertyKeyFromName(name, &mut key).is_err() {
                continue;
            }
            let Ok(value) = store.GetValue(&key) else { continue };
            if value.is_empty() {
                continue;
            }
            let Ok(text) = PSFormatForDisplayAlloc(&key, &value, PDFF_DEFAULT) else { continue };
            let copy = String::from_utf16_lossy(text.as_wide());
            CoTaskMemFree(Some(text.0.cast()));
            // Windows marks the direction of texts with characters nobody can see.
            let copy = copy.replace(['\u{200e}', '\u{200f}', '\u{202a}', '\u{202c}'], "");
            if !copy.trim().is_empty() {
                rows.push((title.to_owned(), copy.trim().to_owned()));
            }
        }
    }
    Ok(rows)
}

/// The first lines, if it is a text.
fn beginning(path: &Path) -> Option<String> {
    const ENOUGH: u64 = 4096;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(ENOUGH).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let text = filter::decode(&bytes)?;
    Some(text.lines().take(40).collect::<Vec<_>>().join("\n").replace('\t', "    "))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Total {
    pub path: PathBuf,
    pub bytes: u64,
    pub files: u64,
    pub folders: u64,
    pub finished: bool,
}

/// Adds up a folder. Reports now and then, until `stop` is set.
pub fn measure(path: &Path, stop: &Arc<AtomicBool>, mut report: impl FnMut(Total)) {
    let mut total = Total { path: path.to_owned(), ..Total::default() };
    let mut waiting = vec![path.to_owned()];
    let mut last = std::time::Instant::now();
    while let Some(folder) = waiting.pop() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        for item in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            // Does not follow links, which would count things twice.
            let Ok(metadata) = item.metadata() else { continue };
            if metadata.is_dir() {
                total.folders += 1;
                waiting.push(item.path());
            } else {
                total.files += 1;
                total.bytes += metadata.len();
            }
        }
        if last.elapsed().as_millis() > 250 {
            report(total.clone());
            last = std::time::Instant::now();
        }
    }
    report(Total { finished: true, ..total });
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    use super::*;

    #[test]
    fn folders_are_added_up() {
        let root = std::env::temp_dir().join(format!("rs-files-size-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        for (name, size) in [("x", 10), ("a/y", 20), ("a/b/z", 30)] {
            std::fs::write(root.join(name), vec![0; size]).unwrap();
        }
        let mut last = Total::default();
        measure(&root, &Arc::default(), |total| last = total);
        assert_eq!((last.bytes, last.files, last.folders, last.finished), (60, 3, 2, true));
        let mut called = false;
        measure(&root, &Arc::new(AtomicBool::new(true)), |_| called = true);
        assert!(!called);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn programs_say_who_made_them() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let rows = properties(Path::new(r"C:\Windows\notepad.exe")).unwrap();
        assert!(rows.iter().any(|(name, value)| name == "Company" && value.contains("Microsoft")));
        assert!(beginning(Path::new(r"C:\Windows\notepad.exe")).is_none());
    }
}
