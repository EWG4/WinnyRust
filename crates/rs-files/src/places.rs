//! Where one can go: locations, drives and the usual folders.

use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
        },
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
            FOLDERID_Pictures, FOLDERID_Videos, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
        },
    },
    core::{GUID, HSTRING},
};

use crate::shellspace;

#[derive(Debug, Clone)]
pub enum Location {
    /// Usual folders, recent files and drives.
    Home,
    /// "This PC": all drives.
    Computer,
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
            (Self::Home, Self::Home)
            | (Self::Computer, Self::Computer)
            | (Self::RecycleBin, Self::RecycleBin) => true,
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
            "" | "home" => return Some(Self::Home),
            "this pc" | "computer" | "shell:mycomputerfolder" => return Some(Self::Computer),
            "recycle bin" | "shell:recyclebinfolder" => return Some(Self::RecycleBin),
            _ => {}
        }
        // Windows has places of its own for these.
        let is_id = |id: &str| lower.contains("::{") && lower.ends_with(&format!("{id}}}"));
        if is_id("645ff040-5081-101b-9f08-00aa002f954e") {
            return Some(Self::RecycleBin);
        }
        if is_id("20d04fe0-3aea-1069-a2d8-08002b30309d") {
            return Some(Self::Computer);
        }
        // Home and Quick access
        if is_id("f874310e-b6b7-47dc-bc84-b9e6b38f5903")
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
        if !path.is_absolute() {
            return None;
        }
        let (text, likely) = (text.to_owned(), Self::Folder(path.clone()));
        soon(Some(likely), move || {
            if path.is_dir() {
                return Some(Self::Folder(path));
            }
            // A computer in the network, or something inside an archive.
            let inside = path.ancestors().skip(1).any(|part| part.is_file());
            (text.starts_with(r"\\") || inside).then(|| shellspace::find(&text)).flatten()
        })
    }

    /// For [`Self::unpack`], in this program or another copy of it.
    pub fn pack(&self) -> String {
        match self {
            Self::Home => "home".into(),
            Self::Computer => "this pc".into(),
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
                (root.is_absolute() && is_dir_soon(&root))
                    .then(|| Self::Search { root, query: query.to_owned() })
            }
            None if text.is_empty() => None,
            None => Self::parse(text),
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Home => "Home".into(),
            Self::Computer => "This PC".into(),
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

    /// A page of cards instead of a list.
    pub fn is_overview(&self) -> bool {
        matches!(self, Self::Home | Self::Computer)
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
            Self::Computer | Self::RecycleBin => Some(Self::Home),
            Self::Shell { name, .. } => shellspace::parent(name).or(Some(Self::Home)),
            Self::Search { root, .. } => Some(Self::Folder(root.clone())),
            Self::Folder(path) => {
                Some(path.parent().map_or(Self::Computer, |parent| Self::Folder(parent.into())))
            }
        }
    }

    /// The way here, for the address bar.
    pub fn crumbs(&self) -> Vec<(String, Self)> {
        let on_disk = match self {
            Self::Folder(_) | Self::Search { .. } => true,
            Self::Shell { name, .. } => Path::new(name).is_absolute(),
            _ => false,
        };
        let first = if on_disk { Self::Computer } else { Self::Home };
        let mut crumbs = vec![(first.title(), first)];
        match self {
            Self::Home => {}
            Self::Computer => crumbs.push((self.title(), self.clone())),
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

/// The window waits for this. A drive that has to wake up first, or a computer that does not
/// answer, gets the benefit of the doubt: if there is nothing, the listing will say so.
fn soon<T: Send + 'static>(otherwise: T, ask: impl FnOnce() -> T + Send + 'static) -> T {
    const PATIENCE: Duration = Duration::from_millis(400);
    let (sender, answer) = mpsc::channel();
    let started = std::thread::Builder::new().name("place".into()).spawn(move || {
        // SAFETY: COM for this thread; paired below.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let _ = sender.send(ask());
        if com.is_ok() {
            // SAFETY: pairs with the successful call above.
            unsafe { CoUninitialize() };
        }
    });
    if let Err(error) = started {
        tracing::warn!(%error, "no thread to look for a place");
    }
    answer.recv_timeout(PATIENCE).unwrap_or(otherwise)
}

fn is_dir_soon(path: &Path) -> bool {
    let path = path.to_owned();
    soon(true, move || path.is_dir())
}

/// Without asking the drive whether the folder is there.
fn known(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the string is copied, then released as the function requires.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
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

/// Every drive is asked on a thread of its own, since one that sleeps takes many seconds. `report`
/// gets all of them soon, those that have not answered as in `before` or only with their letter,
/// and again after each late answer. Returns the last state, once all have answered.
pub fn drives(before: &[Drive], report: &mut dyn FnMut(Vec<Drive>)) -> Vec<Drive> {
    const SOON: Duration = Duration::from_millis(250);
    // SAFETY: no arguments.
    let present = unsafe { GetLogicalDrives() };
    let letters: Vec<char> = (0..26u8)
        .filter(|index| present & (1 << index) != 0)
        .map(|index| char::from(b'A' + index))
        .collect();
    let (sender, answers) = mpsc::channel();
    let mut open = 0;
    // `None` as long as a drive has not answered.
    let mut known: Vec<Option<Option<Drive>>> = vec![None; letters.len()];
    for (index, &letter) in letters.iter().enumerate() {
        let sender = sender.clone();
        let ask = move || _ = sender.send((index, drive(letter)));
        match std::thread::Builder::new().name("drive".into()).spawn(ask) {
            Ok(_) => open += 1,
            Err(_) => known[index] = Some(drive(letter)),
        }
    }
    drop(sender);
    let all = |known: &[Option<Option<Drive>>]| -> Vec<Drive> {
        let states = letters.iter().zip(known);
        states
            .filter_map(|(&letter, state)| match state {
                Some(drive) => drive.clone(),
                None => waiting(letter, before),
            })
            .collect()
    };
    let started = Instant::now();
    let mut told = false;
    while open > 0 {
        let left = SOON.saturating_sub(started.elapsed());
        let answer = if told {
            answers.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else {
            answers.recv_timeout(left)
        };
        match answer {
            Ok((index, drive)) => {
                known[index] = Some(drive);
                open -= 1;
                if told {
                    report(all(&known));
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                told = true;
                report(all(&known));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let last = all(&known);
    if !told {
        report(last.clone());
    }
    last
}

const REMOVABLE: u32 = 2;
const FIXED: u32 = 3;
const NETWORK: u32 = 4;
const DISC: u32 = 5;

/// What is shown until the drive answers. Empty card readers and disc drives stay away.
fn waiting(letter: char, before: &[Drive]) -> Option<Drive> {
    let path = PathBuf::from(format!("{letter}:\\"));
    if let Some(drive) = before.iter().find(|drive| drive.path == path) {
        return Some(drive.clone());
    }
    // SAFETY: the string is NUL-terminated. This does not touch the drive.
    let kind = unsafe { GetDriveTypeW(&HSTRING::from(path.as_path())) };
    let name = match kind {
        FIXED => format!("Local disk ({letter}:)"),
        NETWORK => format!("Network drive ({letter}:)"),
        _ => return None,
    };
    Some(Drive { name, path, total: 0, free: 0 })
}

/// Waits as long as the drive does.
fn drive(letter: char) -> Option<Drive> {
    const NO_ROOT: u32 = 1;
    let root = format!("{letter}:\\");
    let wide = HSTRING::from(root.as_str());
    let mut label = [0u16; 64];
    let (mut total, mut free) = (0, 0);
    // SAFETY: the string is NUL-terminated and all out-pointers are valid.
    let (kind, ready) = unsafe {
        let kind = GetDriveTypeW(&wide);
        let ready = GetVolumeInformationW(&wide, Some(&mut label), None, None, None, None).is_ok();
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
        // Nobody waits for something that does not answer.
        let started = Instant::now();
        let slow = || {
            std::thread::sleep(Duration::from_secs(3));
            1
        };
        assert_eq!((soon(2, slow), soon(2, || 1)), (2, 1));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(expand("100% sure %nope%"), "100% sure %nope%");
    }

    #[test]
    fn the_way_up() {
        let place = Location::Folder(r"C:\Users\me".into());
        let names: Vec<String> = place.crumbs().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["This PC", "C:", "Users", "me"]);
        let up = place.parent().and_then(|p| p.parent()).unwrap();
        assert_eq!(up, Location::Folder(r"C:\".into()));
        assert_eq!(up.parent(), Some(Location::Computer));
        assert_eq!(Location::parse("This PC"), Some(Location::Computer));
        let desktop = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
        assert_eq!(Location::parse(desktop), Some(Location::Computer));
        assert_eq!(Location::unpack(&Location::Computer.pack()), Some(Location::Computer));
        assert_eq!(Location::Computer.parent(), Some(Location::Home));
        assert_eq!(Location::Home.parent(), None);
    }

    #[test]
    fn this_computer_has_a_system_drive() {
        let mut told = Vec::new();
        let drives = drives(&[], &mut |now| told.push(now));
        assert_eq!(told.last(), Some(&drives), "the last report is complete");
        // Until it answers, a drive looks as before, or has at least a name.
        let system = drives.iter().find(|drive| drive.path == Path::new(r"C:\")).unwrap();
        assert_eq!(waiting('C', &drives).as_ref(), Some(system));
        assert_eq!(waiting('C', &[]).unwrap().name, "Local disk (C:)");
        let system = drives.iter().find(|drive| drive.path == Path::new(r"C:\")).unwrap();
        assert!(system.total > system.free && system.name.ends_with("(C:)"));
        assert!(usual_folders().iter().any(|place| place.name == "Downloads"));
    }
}
