//! What was opened lately and often, favorites, and what is shared. Shown on the home page and in
//! the sidebar.
//!
//! Windows keeps a shortcut to every file that was opened, in any program. How often something
//! was opened here is counted in a file of our own.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use rs_ui::{redirect, shell};
use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        NetworkManagement::NetManagement::{MAX_PREFERRED_LENGTH, NetApiBufferFree},
        Storage::FileSystem::{GetDriveTypeW, NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE},
    },
    core::{HSTRING, PCWSTR},
};

use crate::{
    entry::{self, Entry},
    places,
};

const VERSION: u32 = 1;
/// More than this is never shown, so the oldest are forgotten.
const MAX_VISITS: usize = 300;
const RECENT: usize = 20;
const DAY: u64 = 24 * 60 * 60 * 10_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Visit {
    path: PathBuf,
    is_dir: bool,
    count: u32,
    /// As in [`Entry::modified`].
    last: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct History {
    visits: Vec<Visit>,
    favorites: Vec<PathBuf>,
}

/// Everything the home page shows below the folders. `modified` is when something was opened,
/// and `origin` where it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Known {
    /// Files, the newest first.
    pub recent: Vec<Entry>,
    pub favorites: Vec<Entry>,
    pub shared: Vec<Entry>,
    /// Files and folders, the most used first.
    pub often: Vec<Entry>,
}

impl History {
    fn visit(&mut self, path: &Path, is_dir: bool, now: u64) {
        match self.visits.iter_mut().find(|visit| visit.path == path) {
            Some(visit) => (visit.count, visit.last) = (visit.count.saturating_add(1), now),
            None => self.visits.push(Visit { path: path.into(), is_dir, count: 1, last: now }),
        }
        if self.visits.len() > MAX_VISITS {
            self.visits.sort_by_key(|visit| std::cmp::Reverse(visit.last));
            self.visits.truncate(MAX_VISITS);
        }
    }
}

/// What was used often a long time ago makes room for what is used now.
fn score(visit: &Visit, now: u64) -> u32 {
    let weight = match now.saturating_sub(visit.last) / DAY {
        0 => 8,
        1..=6 => 4,
        7..=30 => 2,
        _ => 1,
    };
    visit.count.saturating_mul(weight)
}

const HISTORY: &str = "history";
const LINKS: &str = "links";

/// Where a shortcut leads, by its name and when it was written.
type Links = HashMap<(String, u64), String>;

fn file(name: &str) -> std::io::Result<PathBuf> {
    // Tests must not change what the user has opened.
    if cfg!(test) {
        return Ok(std::env::temp_dir().join(format!("rs-{name}-{}.bin", std::process::id())));
    }
    Ok(rs_ipc::paths::data_dir()?.join("cache").join(format!("{name}.bin")))
}

fn read_file<T: for<'a> Deserialize<'a>>(name: &str) -> Option<T> {
    let bytes = std::fs::read(file(name).ok()?).ok()?;
    let (version, rest) = postcard::take_from_bytes::<u32>(&bytes).ok()?;
    (version == VERSION).then(|| postcard::from_bytes(rest).ok()).flatten()
}

fn write_file(name: &str, what: &impl Serialize) -> std::io::Result<()> {
    let file = file(name)?;
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut bytes = postcard::to_stdvec(&VERSION).map_err(std::io::Error::other)?;
    bytes.extend(postcard::to_stdvec(what).map_err(std::io::Error::other)?);
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, &file)
}

fn load() -> History {
    read_file(HISTORY).unwrap_or_default()
}

/// Other windows may have written since, so everything is read again before each change.
fn change(body: impl FnOnce(&mut History)) {
    let mut history = load();
    body(&mut history);
    if let Err(error) = write_file(HISTORY, &history) {
        tracing::warn!(%error, "could not save what was opened");
    }
}

pub fn visit(path: &Path, is_dir: bool) {
    // Whole drives are in the sidebar anyway.
    if shell::keeps_recent_files() && path.parent().is_some() {
        change(|history| history.visit(path, is_dir, entry::now()));
    }
}

pub fn set_favorite(paths: &[PathBuf], on: bool) {
    change(|history| {
        history.favorites.retain(|known| !paths.contains(known));
        if on {
            history.favorites.extend_from_slice(paths);
        }
    });
}

/// Takes it off the lists. The file itself stays.
pub fn forget(path: &Path) {
    change(|history| history.visits.retain(|visit| visit.path != path));
    for link in shortcuts().into_iter().filter(|link| link.target == path) {
        if let Err(error) = std::fs::remove_file(&link.file) {
            tracing::warn!(%error, "could not forget a file");
        }
    }
}

struct Shortcut {
    file: PathBuf,
    target: PathBuf,
    time: u64,
}

/// The newest shortcuts Windows has made. Needs COM.
fn shortcuts() -> Vec<Shortcut> {
    const MOST: usize = 60;
    let Some(roaming) = std::env::var_os("APPDATA") else { return Vec::new() };
    let folder = Path::new(&roaming).join(r"Microsoft\Windows\Recent");
    let mut links = entry::read(&folder, true).unwrap_or_default();
    links.retain(|link| link.extension() == "lnk");
    links.sort_by_key(|link| std::cmp::Reverse(link.modified));
    links.truncate(MOST);
    // Windows takes a while for each of them, and most are the same as the last time.
    let known: Links = read_file(LINKS).unwrap_or_default();
    let mut now: Links = HashMap::with_capacity(links.len());
    let found = links
        .into_iter()
        .filter_map(|link| {
            let key = (link.name.clone(), link.modified);
            let target = match known.get(&key) {
                Some(target) => target.clone(),
                None => redirect::read_link(&link.path.display().to_string()).ok()?.0,
            };
            now.insert(key, target.clone());
            let target = PathBuf::from(target);
            target.is_absolute().then_some(Shortcut {
                file: link.path,
                target,
                time: link.modified,
            })
        })
        .collect();
    if now != known
        && let Err(error) = write_file(LINKS, &now)
    {
        tracing::debug!(%error, "could not keep the targets");
    }
    found
}

/// On a drive that is built in and answers quickly.
pub fn is_local(path: &Path) -> bool {
    const FIXED: u32 = 3;
    let Some(root) = path.ancestors().last() else { return false };
    // SAFETY: the string outlives the call.
    unsafe { GetDriveTypeW(&HSTRING::from(root)) == FIXED }
}

/// On another computer, which may be off and would keep us waiting.
fn is_remote(path: &Path) -> bool {
    const REMOTE: u32 = 4;
    if path.as_os_str().to_string_lossy().starts_with(r"\\") {
        return true;
    }
    let Some(root) = path.ancestors().last() else { return false };
    // SAFETY: the string outlives the call.
    unsafe { GetDriveTypeW(&HSTRING::from(root)) == REMOTE }
}

/// `None` if it is gone.
fn describe(path: &Path, time: u64) -> Option<Entry> {
    let name = path.file_name()?;
    let mut entry = if is_remote(path) {
        Entry {
            name: name.to_string_lossy().into_owned(),
            path: path.into(),
            is_dir: path.extension().is_none(),
            hidden: false,
            size: 0,
            modified: time,
            created: 0,
            is_shell: false,
            origin: None,
        }
    } else {
        entry::describe(path.into(), name, &std::fs::metadata(path).ok()?)
    };
    entry.modified = time;
    entry.origin = path.parent().map(|parent| parent.display().to_string());
    Some(entry)
}

/// Folders of this computer that others can open.
fn shares() -> Vec<Entry> {
    let Ok(computer) = std::env::var("COMPUTERNAME") else { return Vec::new() };
    let mut data: *mut SHARE_INFO_1 = std::ptr::null_mut();
    let (mut count, mut total) = (0, 0);
    // SAFETY: a null name means this computer. Windows allocates the list, which holds `count`
    // structures with strings in the same block; it is released after they were copied.
    unsafe {
        let result = NetShareEnum(
            PCWSTR::null(),
            1,
            (&raw mut data).cast(),
            MAX_PREFERRED_LENGTH,
            &mut count,
            &mut total,
            None,
        );
        if data.is_null() {
            return Vec::new();
        }
        let list = if result == 0 {
            std::slice::from_raw_parts(data, count as usize)
                .iter()
                // Those for administrators have a further bit set.
                .filter(|share| share.shi1_type == STYPE_DISKTREE)
                .filter_map(|share| share.shi1_netname.to_string().ok())
                .filter(|name| !name.ends_with('$'))
                .map(|name| Entry {
                    path: format!(r"\\{computer}\{name}").into(),
                    name,
                    is_dir: true,
                    hidden: false,
                    size: 0,
                    modified: 0,
                    created: 0,
                    is_shell: false,
                    origin: Some("Shared by this computer".into()),
                })
                .collect()
        } else {
            Vec::new()
        };
        NetApiBufferFree(Some(data.cast()));
        list
    }
}

/// Reads everything. Needs COM, and takes a moment.
pub fn read() -> Known {
    let history = load();
    let favorites = history.favorites.iter().filter_map(|path| describe(path, 0)).collect();
    let mut shared = shares();
    if !shell::keeps_recent_files() {
        return Known { favorites, shared, ..Known::default() };
    }
    // What was opened in other programs counts once.
    let mut all: HashMap<PathBuf, Visit> =
        history.visits.into_iter().map(|visit| (visit.path.clone(), visit)).collect();
    for Shortcut { target, time, .. } in shortcuts() {
        let visit = all.entry(target).or_insert_with_key(|path| Visit {
            path: path.clone(),
            is_dir: false,
            count: 1,
            last: time,
        });
        visit.last = visit.last.max(time);
    }
    let usual = places::usual_folders();
    let now = entry::now();
    let mut found: Vec<(Visit, Entry)> = all
        .into_values()
        .filter(|visit| visit.path.parent().is_some())
        .filter(|visit| !usual.iter().any(|place| place.path == visit.path))
        .filter_map(|visit| describe(&visit.path, visit.last).map(|entry| (visit, entry)))
        .collect();
    found.sort_by_key(|(visit, _)| std::cmp::Reverse(visit.last));
    let recent: Vec<Entry> =
        found.iter().map(|(_, entry)| entry).filter(|e| !e.is_dir).take(RECENT).cloned().collect();
    let remote = found.iter().map(|(_, entry)| entry).filter(|entry| is_remote(&entry.path));
    shared.extend(remote.take(RECENT).cloned());
    // Stable, so of two that are used as much the newer one comes first.
    found.sort_by_key(|(visit, _)| std::cmp::Reverse(score(visit, now)));
    let often = found.into_iter().map(|(_, entry)| entry).collect();
    Known { recent, favorites, shared, often }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_used_now_comes_first() {
        let now = 400 * DAY;
        let mut history = History::default();
        let (old, new) = (Path::new(r"C:\old.txt"), Path::new(r"C:\new.txt"));
        for _ in 0..5 {
            history.visit(old, false, now - 100 * DAY);
        }
        history.visit(new, false, now);
        let points = |index: usize| score(&history.visits[index], now);
        assert_eq!((points(0), points(1)), (5, 8));
        for day in 0..2 * MAX_VISITS as u64 {
            history.visit(&PathBuf::from(format!(r"C:\{day}")), true, now + day);
        }
        assert_eq!(history.visits.len(), MAX_VISITS);
        assert!(!history.visits.iter().any(|visit| visit.path == old), "the oldest are forgotten");
    }

    #[test]
    fn favorites_and_visits_are_kept() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let folder = std::env::temp_dir().join(format!("rs-files-history-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.txt");
        std::fs::write(&path, "a").unwrap();
        visit(&folder, true);
        visit(&path, false);
        visit(&path, false);
        set_favorite(std::slice::from_ref(&path), true);
        set_favorite(std::slice::from_ref(&path), true);
        let known = read();
        assert_eq!(known.favorites.iter().filter(|entry| entry.path == path).count(), 1);
        if shell::keeps_recent_files() {
            let place = |path: &Path| known.often.iter().position(|entry| entry.path == path);
            assert!(place(&path).unwrap() < place(&folder).unwrap());
            assert_eq!(known.recent[0].path, path);
            assert_eq!(known.recent[0].origin.as_deref(), folder.to_str());
        }
        assert!(!known.recent.iter().any(|entry| entry.is_dir));
        forget(&path);
        set_favorite(std::slice::from_ref(&path), false);
        let known = read();
        assert!(!known.recent.iter().chain(&known.favorites).any(|entry| entry.path == path));
        std::fs::remove_file(file(HISTORY).unwrap()).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(read().often.iter().filter(|entry| entry.path == folder).count(), 0);
    }
}
