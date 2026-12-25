//! Files and folders: reading, sorting and describing them.

use std::{
    cmp::Ordering,
    ffi::OsStr,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        Globalization::{DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
            FILE_ATTRIBUTE_SYSTEM, FILE_FLAGS_AND_ATTRIBUTES,
        },
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        UI::Shell::{
            SHFILEINFOW, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, StrCmpLogicalW,
        },
    },
    core::{HSTRING, PCWSTR},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub hidden: bool,
    pub size: u64,
    /// In 100 nanoseconds since 1601, as Windows counts. 0 if unknown.
    pub modified: u64,
    pub created: u64,
    /// Something Windows shows like a file: a tool, a device, or the inside of an archive.
    pub is_shell: bool,
    /// What to show instead of the folder it is in: for search results and the Recycle Bin.
    pub origin: Option<String>,
}

impl Entry {
    /// Lowercase, without the dot. Empty for folders.
    pub fn extension(&self) -> String {
        if self.is_dir { String::new() } else { extension_of(&self.name) }
    }

    pub fn display_name(&self, show_extension: bool) -> &str {
        let extension = self.extension();
        // Shortcuts never show theirs, as in Windows.
        let hide = !self.is_dir && !extension.is_empty() && (!show_extension || extension == "lnk");
        if hide { &self.name[..self.name.len() - extension.len() - 1] } else { &self.name }
    }

    /// Kinds that have a picture of their own contents.
    pub fn has_preview(&self) -> bool {
        const KINDS: [&str; 26] = [
            "jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "avif", "tif", "tiff", "ico",
            "svg", "mp4", "mkv", "avi", "mov", "webm", "wmv", "m4v", "pdf", "psd", "mp3", "flac",
            "m4a", "raw", "jfif",
        ];
        !self.is_dir && KINDS.contains(&self.extension().as_str())
    }

    /// Kinds where every file has its own icon.
    pub fn has_own_icon(&self) -> bool {
        ["exe", "lnk", "ico", "cur", "ani", "url", "scr", "msi", "cpl", "appref-ms"]
            .contains(&self.extension().as_str())
    }

    pub fn is_archive(&self) -> bool {
        ["zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "zst", "cab", "iso"]
            .contains(&self.extension().as_str())
    }
}

fn extension_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => extension.to_lowercase(),
        _ => String::new(),
    }
}

/// Reads a folder. Items that vanish while reading are left out.
pub fn read(folder: &Path, show_hidden: bool) -> std::io::Result<Vec<Entry>> {
    let entries = std::fs::read_dir(folder)?
        .flatten()
        .filter_map(|item| {
            // Comes with the listing, so this does not touch each file.
            let metadata = item.metadata().ok()?;
            Some(describe(item.path(), &item.file_name(), &metadata))
        })
        .filter(|entry| show_hidden || !entry.hidden)
        .collect();
    Ok(entries)
}

pub fn describe(path: PathBuf, name: &OsStr, metadata: &std::fs::Metadata) -> Entry {
    let attributes = metadata.file_attributes();
    let hidden = FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0;
    Entry {
        name: name.to_string_lossy().into_owned(),
        path,
        // Also true for links to folders.
        is_dir: attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        hidden: attributes & hidden != 0,
        size: metadata.file_size(),
        modified: metadata.last_write_time(),
        created: metadata.creation_time(),
        is_shell: false,
        origin: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Column {
    Name,
    Modified,
    Created,
    Kind,
    Size,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    pub by: Column,
    pub descending: bool,
}

impl Default for Order {
    fn default() -> Self {
        Self { by: Column::Name, descending: false }
    }
}

/// How the list is divided under headings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Group {
    #[default]
    None,
    Letter,
    Modified,
    Kind,
    Size,
}

impl Group {
    /// Where the entry belongs: the order of the headings, and the heading.
    pub fn place(self, entry: &Entry, now: u64) -> (u32, String) {
        const DAY: u64 = 24 * 60 * 60 * 10_000_000;
        let fixed = |rank: u32, title: &str| (rank, title.to_owned());
        match self {
            Self::None => (0, String::new()),
            Self::Letter => {
                let first = entry.name.chars().next().unwrap_or(' ').to_uppercase().next();
                let first = first.unwrap_or(' ');
                if first.is_alphabetic() {
                    (u32::from(first), first.to_string())
                } else {
                    fixed(0, "0 - 9 and others")
                }
            }
            Self::Modified => match now.saturating_sub(entry.modified) / DAY {
                _ if entry.modified == 0 => fixed(9, "Unknown date"),
                0 => fixed(0, "Last 24 hours"),
                1..7 => fixed(1, "Last 7 days"),
                7..30 => fixed(2, "Last 30 days"),
                30..365 => fixed(3, "Last 12 months"),
                _ => fixed(4, "Older"),
            },
            Self::Kind if entry.is_dir => fixed(0, "Folders"),
            Self::Kind => match entry.extension() {
                extension if extension.is_empty() => fixed(u32::MAX, "Files"),
                // In the order of the alphabet, by the first letters.
                extension => {
                    let rank = extension.bytes().take(3).fold(0, |sum, b| sum << 8 | u32::from(b));
                    let rank = rank << (8 * (3 - extension.len().min(3)));
                    (rank.max(1), format!("{} files", extension.to_uppercase()))
                }
            },
            Self::Size if entry.is_dir => fixed(0, "Folders"),
            Self::Size => match entry.size {
                0 => fixed(1, "Empty"),
                1..102_400 => fixed(2, "Small (up to 100 KB)"),
                102_400..1_048_576 => fixed(3, "Medium (up to 1 MB)"),
                1_048_576..134_217_728 => fixed(4, "Large (up to 128 MB)"),
                _ => fixed(5, "Huge (over 128 MB)"),
            },
        }
    }
}

/// Now, in the same units as `Entry::modified`.
pub fn now() -> u64 {
    // SAFETY: no arguments.
    let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    u64::from(now.dwHighDateTime) << 32 | u64::from(now.dwLowDateTime)
}

/// Sorts below headings. Tells where each heading goes: before which entry, and its text.
pub fn arrange(entries: &mut Vec<Entry>, order: Order, group: Group) -> Vec<(usize, String)> {
    sort(entries, order);
    if group == Group::None {
        return Vec::new();
    }
    let now = now();
    let mut placed: Vec<((u32, String), Entry)> =
        entries.drain(..).map(|entry| (group.place(&entry, now), entry)).collect();
    // Stable, so below each heading the order stays.
    placed.sort_by(|a, b| a.0.cmp(&b.0));
    let mut headings: Vec<(usize, String)> = Vec::new();
    for (index, ((_, title), entry)) in placed.into_iter().enumerate() {
        if headings.last().is_none_or(|(_, last)| *last != title) {
            headings.push((index, title));
        }
        entries.push(entry);
    }
    headings
}

/// Folders first, and numbers in names by their value: "2" before "10".
pub fn sort(entries: &mut [Entry], order: Order) {
    let wide: std::collections::HashMap<PathBuf, HSTRING> = entries
        .iter()
        .map(|entry| (entry.path.clone(), HSTRING::from(entry.name.as_str())))
        .collect();
    let by_name = |a: &Entry, b: &Entry| {
        // SAFETY: both strings are NUL-terminated and alive.
        unsafe { StrCmpLogicalW(&wide[&a.path], &wide[&b.path]) }.cmp(&0)
    };
    entries.sort_by(|a, b| {
        let folders = b.is_dir.cmp(&a.is_dir);
        let wanted = match order.by {
            Column::Name => Ordering::Equal,
            Column::Modified => a.modified.cmp(&b.modified),
            Column::Created => a.created.cmp(&b.created),
            Column::Kind => a.extension().cmp(&b.extension()),
            Column::Size => a.size.cmp(&b.size),
        };
        let wanted = wanted.then_with(|| by_name(a, b));
        folders.then(if order.descending { wanted.reverse() } else { wanted })
    });
}

/// "1.4 MB"
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1023.5 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if value < 10.0 { 1 } else { 0 };
    format!("{value:.digits$} {}", UNITS[unit])
}

/// Date and time in the user's own format.
pub fn date_text(ticks: u64) -> String {
    if ticks == 0 {
        return String::new();
    }
    let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let (mut date, mut clock) = ([0u16; 40], [0u16; 40]);
    let none = PCWSTR::null();
    // SAFETY: all pointers are valid; a null locale name means the user's locale.
    let (date_length, clock_length) = unsafe {
        if FileTimeToSystemTime(&time, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
        {
            return String::new();
        }
        (
            GetDateFormatEx(none, DATE_SHORTDATE, Some(&local), none, Some(&mut date), none),
            GetTimeFormatEx(none, TIME_NOSECONDS, Some(&local), none, Some(&mut clock)),
        )
    };
    let text = |buffer: &[u16], length: i32| {
        String::from_utf16_lossy(&buffer[..(length.max(1) - 1) as usize])
    };
    format!("{} {}", text(&date, date_length), text(&clock, clock_length))
}

/// "PNG File", in the language of Windows. Looks only at the extension.
pub fn kind_text(extension: &str, is_dir: bool) -> String {
    let name = HSTRING::from(if is_dir { "folder".into() } else { format!("a.{extension}") });
    let attributes = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    let mut info = SHFILEINFOW::default();
    // SAFETY: the name is only looked at, not opened; pointer and size describe `info`.
    unsafe {
        SHGetFileInfoW(
            &name,
            FILE_FLAGS_AND_ATTRIBUTES(attributes.0),
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
        );
    }
    let end = info.szTypeName.iter().position(|&unit| unit == 0).unwrap_or(info.szTypeName.len());
    String::from_utf16_lossy(&info.szTypeName[..end])
}

/// A name that does not exist in `folder` yet: "New folder (2)".
pub fn free_name(folder: &Path, stem: &str, extension: &str) -> PathBuf {
    let name = |suffix: &str| folder.join(format!("{stem}{suffix}{extension}"));
    let first = name("");
    if !first.exists() {
        return first;
    }
    (2..).map(|number| name(&format!(" ({number})"))).find(|path| !path.exists()).unwrap_or(first)
}

/// Why Windows would refuse this file name.
pub fn name_problem(name: &str) -> Option<&'static str> {
    let trimmed = name.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        Some("Type a name")
    } else if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        Some("A name cannot contain \\ / : * ? \" < > |")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, size: u64) -> Entry {
        Entry {
            name: name.into(),
            path: name.into(),
            is_dir,
            hidden: false,
            size,
            modified: 0,
            created: 0,
            is_shell: false,
            origin: None,
        }
    }

    fn sorted(order: Order) -> Vec<String> {
        let mut entries = vec![
            entry("file10.txt", false, 5),
            entry("File2.txt", false, 900),
            entry("zoo", true, 0),
            entry("a.png", false, 70),
            entry("Album", true, 0),
        ];
        sort(&mut entries, order);
        entries.into_iter().map(|entry| entry.name).collect()
    }

    #[test]
    fn sorting() {
        let by = |by, descending| sorted(Order { by, descending });
        assert_eq!(by(Column::Name, false), ["Album", "zoo", "a.png", "File2.txt", "file10.txt"]);
        assert_eq!(by(Column::Name, true)[..2], ["zoo", "Album"], "folders stay first");
        assert_eq!(by(Column::Size, true)[2..], ["File2.txt", "a.png", "file10.txt"]);
        assert_eq!(by(Column::Kind, false)[2..], ["a.png", "File2.txt", "file10.txt"]);
    }

    #[test]
    fn sizes() {
        let texts = [0, 1023, 1536, 1024 * 1024 * 250, 1u64 << 40].map(size_text);
        assert_eq!(texts, ["0 bytes", "1023 bytes", "1.5 KB", "250 MB", "1.0 TB"]);
    }

    #[test]
    fn names() {
        assert_eq!(entry("photo.JPG", false, 0).display_name(false), "photo");
        assert_eq!(entry("photo.JPG", false, 0).display_name(true), "photo.JPG");
        assert_eq!(entry("Steam.lnk", false, 0).display_name(true), "Steam");
        assert_eq!(entry(".gitignore", false, 0).display_name(false), ".gitignore");
        assert_eq!(entry("v1.2", true, 0).display_name(false), "v1.2", "folders have none");
        assert!(name_problem("a/b").is_some() && name_problem("...").is_some());
        assert!(name_problem("تقرير 2026.pdf").is_none());
    }

    #[test]
    fn a_real_folder() {
        let folder = std::env::temp_dir().join(format!("rs-files-entry-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("مرحبا.txt"), "12345").unwrap();
        let mut entries = read(&folder, false).unwrap();
        sort(&mut entries, Order::default());
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_dir && entries[1].size == 5 && entries[1].modified > 0);
        assert!(!date_text(entries[1].modified).is_empty());
        assert_eq!(free_name(&folder, "sub", ""), folder.join("sub (2)"));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
