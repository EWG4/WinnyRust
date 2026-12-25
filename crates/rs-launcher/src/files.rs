//! Finds the user's files. We know the names of all files on all drives; the index of Windows, if
//! there is one, also knows what is written in them. Until the names are there, the folders people
//! use are looked through.

use std::{
    collections::{HashSet, VecDeque},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use rs_system::{names::Names, search};
use windows::{
    Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
            FOLDERID_Pictures, FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
        },
    },
    core::GUID,
};

/// As many as can be shown.
const MOST: usize = 40;
/// Long enough for a home folder. Nobody waits longer for a search box.
const TIME: Duration = Duration::from_secs(6);
const HIDDEN_OR_SYSTEM: u32 = 2 | 4;

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: SystemTime,
    /// The words are not in the name, but in the file.
    pub inside: bool,
    /// In a folder that belongs to programs.
    pub dull: bool,
}

fn known(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the string is copied, then released as documented.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(path.into())
    }
}

/// Where to look, in this order.
pub fn roots() -> Vec<PathBuf> {
    let usual = [
        FOLDERID_Desktop,
        FOLDERID_Downloads,
        FOLDERID_Documents,
        FOLDERID_Pictures,
        FOLDERID_Videos,
        FOLDERID_Music,
    ];
    let mut roots: Vec<PathBuf> = usual.iter().filter_map(known).collect();
    roots.extend(std::env::var_os("USERPROFILE").map(PathBuf::from));
    roots
}

/// Folders that belong to programs.
fn is_dull(name: &str) -> bool {
    name.starts_with(['.', '$']) || ["AppData", "node_modules", "__pycache__"].contains(&name)
}

/// Calls `found` with everything so far, best first, whenever there is more.
pub fn search(
    roots: &[PathBuf],
    names: Option<&Names>,
    query: &str,
    cancelled: &(dyn Fn() -> bool + Sync),
    found: &mut dyn FnMut(&[Found]),
) {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return;
    }
    if let Some(names) = names {
        let mut list = from_names(names, &words, cancelled);
        sort(&mut list, &query);
        if cancelled() {
            return;
        }
        found(&list);
        let known: HashSet<PathBuf> = list.iter().map(|found| found.path.clone()).collect();
        let more = from_index(&query, &words);
        list.extend(more.into_iter().filter(|found| !known.contains(&found.path)));
        sort(&mut list, &query);
        if !cancelled() {
            found(&list);
        }
        return;
    }
    let started = Instant::now();
    let (mut list, mut told) = (from_index(&query, &words), Instant::now());
    if !list.is_empty() {
        sort(&mut list, &query);
        found(&list);
    }
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for root in roots {
        // Near files first: one level after the other.
        let mut folders = VecDeque::from([root.clone()]);
        while let Some(folder) = folders.pop_front() {
            if cancelled() {
                return;
            }
            if started.elapsed() > TIME {
                found(&list);
                return;
            }
            if !seen.insert(folder.clone()) {
                continue;
            }
            let before = list.len();
            look_into(&folder, &words, &mut folders, &mut list);
            if list.len() > before && (told.elapsed() > Duration::from_millis(120)) {
                sort(&mut list, &query);
                found(&list);
                told = Instant::now();
            }
        }
    }
    sort(&mut list, &query);
    if !cancelled() {
        found(&list);
    }
}

/// From all drives, with the facts of the best ones.
fn from_names(names: &Names, words: &[&str], cancelled: &(dyn Fn() -> bool + Sync)) -> Vec<Found> {
    let hits = names.find(words, None, 6 * MOST, cancelled);
    let found = hits.into_iter().filter_map(|hit| {
        let facts = std::fs::metadata(&hit.path).ok()?;
        (facts.file_attributes() & HIDDEN_OR_SYSTEM == 0).then_some(())?;
        Some(Found {
            name: hit.path.file_name()?.to_string_lossy().into_owned(),
            path: hit.path,
            is_dir: hit.is_dir,
            size: facts.len(),
            modified: facts.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            inside: false,
            dull: hit.rank >= 10,
        })
    });
    found.collect()
}

/// What Windows knows already: first by name, then by what is written inside. Nothing if its
/// search is switched off.
fn from_index(query: &str, words: &[&str]) -> Vec<Found> {
    if cfg!(test) {
        return Vec::new();
    }
    let ask = |inside: bool| {
        search::find(query, None, inside, MOST)
            .inspect_err(|error| tracing::debug!(%error, "no search index"))
            .unwrap_or_default()
    };
    let mut paths = ask(false);
    if query.chars().count() > 3 {
        paths.extend(ask(true).into_iter().take(12));
    }
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .filter_map(|path| {
            let facts = std::fs::metadata(&path).ok()?;
            let name = path.file_name()?.to_string_lossy().into_owned();
            let dull = path.components().any(|part| is_dull(&part.as_os_str().to_string_lossy()));
            let hidden = facts.file_attributes() & HIDDEN_OR_SYSTEM != 0;
            (!dull && !hidden).then(|| Found {
                dull,
                inside: !words.iter().all(|word| name.to_lowercase().contains(word)),
                is_dir: facts.is_dir(),
                size: facts.len(),
                modified: facts.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                name,
                path,
            })
        })
        .collect()
}

fn look_into(
    folder: &Path,
    words: &[&str],
    folders: &mut VecDeque<PathBuf>,
    list: &mut Vec<Found>,
) {
    let Ok(items) = std::fs::read_dir(folder) else { return };
    for item in items.flatten() {
        // Costs nothing: Windows has sent it along with the name.
        let Ok(facts) = item.metadata() else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        if facts.file_attributes() & HIDDEN_OR_SYSTEM != 0 || is_dull(&name) {
            continue;
        }
        // Links are not followed: they could lead in circles.
        if facts.is_dir() {
            folders.push_back(item.path());
        }
        let lower = name.to_lowercase();
        if words.iter().all(|word| lower.contains(word))
            && !list.iter().any(|found| found.name == name && found.path == item.path())
        {
            list.push(Found {
                inside: false,
                dull: false,
                path: item.path(),
                is_dir: facts.is_dir(),
                size: facts.len(),
                modified: facts.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                name,
            });
        }
    }
}

fn sort(list: &mut Vec<Found>, query: &str) {
    list.sort_by_cached_key(|found| {
        let name = found.name.to_lowercase();
        let rank = if found.inside {
            3
        } else if name.starts_with(query) {
            0
        } else if name.contains(&format!(" {query}")) {
            1
        } else {
            2
        };
        (found.dull, rank, std::cmp::Reverse(found.modified))
    });
    list.truncate(MOST);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_and_well_named_files_come_first() {
        let root = std::env::temp_dir().join(format!("rs-find-{}", std::process::id()));
        std::fs::create_dir_all(root.join("deep").join("er")).unwrap();
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        for name in
            ["my budget.xlsx", r"deep\er\Budget 2026.pdf", r"node_modules\budget.js", "other.txt"]
        {
            std::fs::write(root.join(name), "x").unwrap();
        }
        let names = |query: &str| {
            let mut names = Vec::new();
            let roots = [root.clone(), root.clone()];
            search(&roots, None, query, &|| false, &mut |list| {
                names = list.iter().map(|found| found.name.clone()).collect();
            });
            names
        };
        assert_eq!(names("budget"), ["Budget 2026.pdf", "my budget.xlsx"]);
        assert_eq!(names("BUDGET xlsx"), ["my budget.xlsx"]);
        assert!(names(" ").is_empty());
        let mut called = false;
        search(std::slice::from_ref(&root), None, "budget", &|| true, &mut |_| called = true);
        assert!(!called, "a cancelled search stays silent");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
