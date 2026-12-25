//! Where one can go: locations, drives and the usual folders.

use std::path::{Path, PathBuf};

use windows::{
    Win32::{
        Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
        },
        System::Com::CoTaskMemFree,
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
            FOLDERID_Pictures, FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
        },
    },
    core::{GUID, HSTRING},
};

use crate::shellspace;

#[derive(Debug, Clone)]
pub enum Location {
    /// Usual folders and drives.
    Home,
    Folder(PathBuf),
    RecycleBin,
    /// A folder that is not on a disk. Compared by its name only.
    Shell {
        /// How Windows finds it again.
        name: String,
        title: String,
    },
    Search {
        root: PathBuf,
        query: String,
    },
}

impl PartialEq for Location {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Home, Self::Home) | (Self::RecycleBin, Self::RecycleBin) => true,
            (Self::Folder(a), Self::Folder(b)) => a == b,
            // Titles depend on the language of Windows.
            (Self::Shell { name: a, .. }, Self::Shell { name: b, .. }) => a.eq_ignore_ascii_case(b),
            (Self::Search { root: a, query: x }, Self::Search { root: b, query: y }) => {
                a == b && x == y
            }
            _ => false,
        }
    }
}

impl Eq for Location {}

impl Location {
    /// What someone typed into the address bar.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_matches('"');
        let lower = text.to_lowercase();
        match lower.as_str() {
            "" | "home" | "this pc" => return Some(Self::Home),
            "recycle bin" | "shell:recyclebinfolder" => return Some(Self::RecycleBin),
            _ => {}
        }
        // Windows has places of its own for these.
        let is_id = |id: &str| lower.contains("::{") && lower.ends_with(&format!("{id}}}"));
        if is_id("645ff040-5081-101b-9f08-00aa002f954e") {
            return Some(Self::RecycleBin);
        }
        // This PC, Home, and Quick access
        if is_id("20d04fe0-3aea-1069-a2d8-08002b30309d")
            || is_id("f874310e-b6b7-47dc-bc84-b9e6b38f5903")
            || is_id("679f85cb-0220-4080-b29b-5540cc05aab6")
        {
            return Some(Self::Home);
        }
        if lower.starts_with("shell:") || lower.starts_with("::{") {
            return shellspace::find(text);
        }
        let mut path = expand(text);
        // `C:` alone means the current folder of that drive, which nobody expects.
        if path.ends_with(':') {
            path.push('\\');
        }
        let path = PathBuf::from(path);
        if path.is_absolute() && path.is_dir() {
            return Some(Self::Folder(path));
        }
        // A computer in the network, or something inside an archive.
        let inside = path.is_absolute() && path.ancestors().skip(1).any(|part| part.is_file());
        (text.starts_with(r"\\") || inside).then(|| shellspace::find(text)).flatten()
    }

    /// For [`Self::unpack`], in this program or another copy of it.
    pub fn pack(&self) -> String {
        match self {
            Self::Home => "home".into(),
            Self::Folder(path) => path.display().to_string(),
            Self::RecycleBin => "recycle bin".into(),
            Self::Shell { name, .. } => name.clone(),
            // No path has this sign in it.
            Self::Search { root, query } => format!("{}>{query}", root.display()),
        }
    }

    pub fn unpack(text: &str) -> Option<Self> {
        match text.split_once('>') {
            Some((root, query)) => {
                let root = PathBuf::from(root);
                (root.is_absolute() && root.is_dir())
                    .then(|| Self::Search { root, query: query.to_owned() })
            }
            None if text.is_empty() => None,
            None => Self::parse(text),
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Home => "Home".into(),
            Self::Folder(path) => folder_name(path),
            Self::RecycleBin => "Recycle Bin".into(),
            Self::Shell { title, .. } => title.clone(),
            Self::Search { query, .. } => format!("Search: {query}"),
        }
    }

    /// As text for the address bar.
    pub fn address(&self) -> String {
        match self {
            Self::Folder(path) | Self::Search { root: path, .. } => path.display().to_string(),
            // The inside of an archive has something like a path; the rest is not for people.
            Self::Shell { name, .. } if !name.contains("::{") => name.clone(),
            _ => self.title(),
        }
    }

    pub fn folder(&self) -> Option<&Path> {
        match self {
            Self::Folder(path) => Some(path),
            _ => None,
        }
    }

    pub fn parent(&self) -> Option<Self> {
        match self {
            Self::Home => None,
            Self::RecycleBin => Some(Self::Home),
            Self::Shell { name, .. } => shellspace::parent(name).or(Some(Self::Home)),
            Self::Search { root, .. } => Some(Self::Folder(root.clone())),
            Self::Folder(path) => {
                Some(path.parent().map_or(Self::Home, |parent| Self::Folder(parent.into())))
            }
        }
    }

    /// The way here, for the address bar.
    pub fn crumbs(&self) -> Vec<(String, Self)> {
        let mut crumbs = vec![("Home".to_owned(), Self::Home)];
        match self {
            Self::Home => {}
            Self::RecycleBin => crumbs.push((self.title(), self.clone())),
            Self::Shell { name, .. } => {
                let path = Path::new(name);
                if !path.is_absolute() {
                    crumbs.push((self.title(), self.clone()));
                    return crumbs;
                }
                // Through the folders, into the archive.
                let mut parts: Vec<_> = path
                    .ancestors()
                    .map(|part| {
                        let title = folder_name(part);
                        let place = if part.is_dir() {
                            Self::Folder(part.into())
                        } else {
                            Self::Shell { name: part.display().to_string(), title: title.clone() }
                        };
                        (title, place)
                    })
                    .collect();
                parts.reverse();
                crumbs.extend(parts);
            }
            Self::Folder(path) | Self::Search { root: path, .. } => {
                let mut parts: Vec<_> = path
                    .ancestors()
                    .map(|path| (folder_name(path), Self::Folder(path.into())))
                    .collect();
                parts.reverse();
                crumbs.extend(parts);
            }
        }
        if let Self::Search { .. } = self {
            crumbs.push((self.title(), self.clone()));
        }
        crumbs
    }
}

/// `%NAME%` becomes the value of the environment variable.
fn expand(text: &str) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        result.push_str(before);
        match after.split_once('%').and_then(|(name, tail)| Some((std::env::var(name).ok()?, tail)))
        {
            Some((value, tail)) => {
                result.push_str(&value);
                rest = tail;
            }
            None => {
                result.push('%');
                rest = after;
            }
        }
    }
    result + rest
}

pub fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string().trim_end_matches('\\').to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    pub path: PathBuf,
}

fn known(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the string is copied, then released as the function requires.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(PathBuf::from(path))
    }
}

/// Drawn for the Downloads folder instead of the picture Windows has for it.
pub const DOWNLOAD: char = '\u{E896}';

pub fn usual_folders() -> Vec<Place> {
    [
        ("Desktop", FOLDERID_Desktop),
        ("Downloads", FOLDERID_Downloads),
        ("Documents", FOLDERID_Documents),
        ("Pictures", FOLDERID_Pictures),
        ("Music", FOLDERID_Music),
        ("Videos", FOLDERID_Videos),
    ]
    .into_iter()
    .filter_map(|(name, id)| Some(Place { name: name.into(), path: known(&id)? }))
    .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    /// "Windows (C:)"
    pub name: String,
    pub path: PathBuf,
    pub total: u64,
    pub free: u64,
}

/// May wait for a sleeping disk, so not for the UI thread.
pub fn drives() -> Vec<Drive> {
    const NO_ROOT: u32 = 1;
    const REMOVABLE: u32 = 2;
    const NETWORK: u32 = 4;
    const DISC: u32 = 5;
    // SAFETY: no arguments.
    let present = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|index| present & (1 << index) != 0)
        .filter_map(|index| {
            let letter = char::from(b'A' + index);
            let root = format!("{letter}:\\");
            let wide = HSTRING::from(root.as_str());
            let mut label = [0u16; 64];
            let (mut total, mut free) = (0, 0);
            // SAFETY: the string is NUL-terminated and all out-pointers are valid.
            let (kind, ready) = unsafe {
                let kind = GetDriveTypeW(&wide);
                let ready =
                    GetVolumeInformationW(&wide, Some(&mut label), None, None, None, None).is_ok();
                if ready {
                    let _ = GetDiskFreeSpaceExW(&wide, Some(&mut free), Some(&mut total), None);
                }
                (kind, ready)
            };
            if kind == NO_ROOT || (!ready && kind != NETWORK) {
                return None;
            }
            let end = label.iter().position(|&unit| unit == 0).unwrap_or(0);
            let label = String::from_utf16_lossy(&label[..end]);
            let label = match (label.is_empty(), kind) {
                (false, _) => label,
                (_, REMOVABLE) => "USB drive".into(),
                (_, NETWORK) => "Network drive".into(),
                (_, DISC) => "Disc".into(),
                _ => "Local disk".into(),
            };
            Some(Drive { name: format!("{label} ({letter}:)"), path: root.into(), total, free })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let windows = PathBuf::from(std::env::var("SystemRoot").unwrap());
        assert_eq!(Location::parse("%SystemRoot%"), Some(Location::Folder(windows)));
        assert_eq!(Location::parse("c:"), Some(Location::Folder(r"c:\".into())));
        assert_eq!(Location::parse("  Home "), Some(Location::Home));
        assert_eq!(Location::parse(r"C:\no such folder"), None);
        assert_eq!(expand("100% sure %nope%"), "100% sure %nope%");
    }

    #[test]
    fn the_way_up() {
        let place = Location::Folder(r"C:\Users\me".into());
        let names: Vec<String> = place.crumbs().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["Home", "C:", "Users", "me"]);
        let up = place.parent().and_then(|p| p.parent()).unwrap();
        assert_eq!(up, Location::Folder(r"C:\".into()));
        assert_eq!(up.parent(), Some(Location::Home));
        assert_eq!(Location::Home.parent(), None);
    }

    #[test]
    fn this_computer_has_a_system_drive() {
        let drives = drives();
        let system = drives.iter().find(|drive| drive.path == Path::new(r"C:\")).unwrap();
        assert!(system.total > system.free && system.name.ends_with("(C:)"));
        assert!(usual_folders().iter().any(|place| place.name == "Downloads"));
    }
}
