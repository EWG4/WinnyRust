//! The names of all files and folders on the drives of this computer, in one file on the disk that
//! is searched in milliseconds.
//!
//! Folders are read once. After that NTFS itself tells which of them have changed: its journal can
//! be read without administrator rights, and gives the number of the folder for each change.

use std::{
    collections::HashMap,
    io::{self, Write},
    mem::offset_of,
    path::{Path, PathBuf},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
            FileIdBothDirectoryInfo, GetDriveTypeW, GetFileInformationByHandleEx, GetLogicalDrives,
            OPEN_EXISTING, SYNCHRONIZE,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{
                FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, READ_USN_JOURNAL_DATA_V0,
                STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty, USN_JOURNAL_DATA_V0,
                USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE, USN_REASON_RENAME_NEW_NAME,
                USN_REASON_RENAME_OLD_NAME, USN_RECORD_V2,
            },
            Threading::CreateMutexW,
        },
    },
    core::{HSTRING, w},
};

const MAGIC: &[u8; 8] = b"rsnames1";
/// The parent of the first folder of a drive.
const NONE: u32 = u32::MAX;
/// No name can have this sign in it.
const END: u8 = b'\n';

/// Folders that nobody looks for anything in, and that would double the size.
const SKIPPED: [&str; 7] = [
    "$Recycle.Bin",
    "System Volume Information",
    "WinSxS",
    "servicing",
    "$WinREAgent",
    "$Extend",
    "DriverStore",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Dir {
    parent: u32,
    /// The number NTFS knows it by.
    id: u64,
    /// Where its name is in the text, and how long it is.
    name: (u32, u32),
    /// The names of its files, each with [`END`] behind it.
    files: (u32, u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Volume {
    /// `C:\`
    root: String,
    /// Which journal, and how far it was read. 0 where there is none.
    journal: u64,
    next: i64,
    /// The position of its first folder.
    first: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    volumes: Vec<Volume>,
    dirs: Vec<Dir>,
    text: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub path: PathBuf,
    pub is_dir: bool,
    /// The lower, the better. From 10 on it is in a folder that belongs to programs.
    pub rank: u32,
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened by `open` and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open(path: &str, access: u32) -> windows::core::Result<Handle> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    // SAFETY: the string outlives the call; the handle is closed by `Handle`.
    unsafe {
        let name = HSTRING::from(path);
        let flags = FILE_FLAG_BACKUP_SEMANTICS;
        CreateFileW(&name, access, share, None, OPEN_EXISTING, flags, None).map(Handle)
    }
}

/// What a folder has in it: the names of its files, and its folders with their numbers.
#[derive(Default)]
struct Listing {
    files: Vec<u8>,
    dirs: Vec<(Vec<u8>, u64)>,
}

fn list(path: &str, buffer: &mut [u64]) -> windows::core::Result<Listing> {
    let folder = open(path, (FILE_LIST_DIRECTORY | SYNCHRONIZE).0)?;
    let mut listing = Listing::default();
    loop {
        // SAFETY: pointer and size describe the buffer, which is aligned to 8 bytes.
        let result = unsafe {
            GetFileInformationByHandleEx(
                folder.0,
                FileIdBothDirectoryInfo,
                buffer.as_mut_ptr().cast(),
                size_of_val(buffer) as u32,
            )
        };
        if result.is_err() {
            // No more files.
            return Ok(listing);
        }
        let mut at = buffer.as_ptr().cast::<u8>();
        loop {
            // SAFETY: Windows built a list inside the buffer: each entry says how far the next one
            // is, and its name follows the fixed part.
            let (next, attributes, id, name) = unsafe {
                let info = &*at.cast::<FILE_ID_BOTH_DIR_INFO>();
                let name = at.add(offset_of!(FILE_ID_BOTH_DIR_INFO, FileName)).cast::<u16>();
                let name = std::slice::from_raw_parts(name, info.FileNameLength as usize / 2);
                (info.NextEntryOffset, info.FileAttributes, info.FileId as u64, name)
            };
            let is_dir = attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
            // Links could lead in circles.
            let is_link = attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
            if name != [46] && name != [46, 46] {
                let name = String::from_utf16_lossy(name);
                if !is_dir || is_link {
                    listing.files.extend_from_slice(name.as_bytes());
                    listing.files.push(END);
                } else if !SKIPPED.iter().any(|skipped| skipped.eq_ignore_ascii_case(&name)) {
                    listing.dirs.push((name.into_bytes(), id));
                }
            }
            if next == 0 {
                break;
            }
            // SAFETY: as above.
            at = unsafe { at.add(next as usize) };
        }
    }
}

fn buffer() -> Vec<u64> {
    vec![0; 16 * 1024]
}

/// Moving parts make several readers at a time slower instead of faster.
pub fn has_heads(root: &str) -> bool {
    let Ok(volume) = open(&format!(r"\\.\{}", root.trim_end_matches('\\')), 0) else {
        return true;
    };
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    // Version, size, and whether there is a penalty.
    let mut answer = [0u8; 12];
    let mut returned = 0;
    // SAFETY: both buffers come with their real sizes and outlive the call.
    let result = unsafe {
        DeviceIoControl(
            volume.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of_val(&query) as u32,
            Some(answer.as_mut_ptr().cast()),
            answer.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    result.is_err() || answer[8] != 0
}

fn journal(volume: &Handle) -> Option<(u64, i64)> {
    let mut data = USN_JOURNAL_DATA_V0::default();
    let mut returned = 0;
    // SAFETY: the structure is as large as stated and outlives the call.
    unsafe {
        DeviceIoControl(
            volume.0,
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some((&raw mut data).cast()),
            size_of_val(&data) as u32,
            Some(&mut returned),
            None,
        )
    }
    .inspect_err(|error| tracing::debug!(%error, "no journal"))
    .ok()?;
    Some((data.UsnJournalID, data.NextUsn))
}

/// The journal can be asked through the first folder of the drive.
fn open_volume(root: &str) -> windows::core::Result<Handle> {
    open(root, (FILE_TRAVERSE | SYNCHRONIZE).0)
}

/// Numbers of the folders in which something came, went or got another name.
fn changes(volume: &Handle, id: u64, from: i64) -> Option<(Vec<u64>, i64)> {
    let mut wanted = READ_USN_JOURNAL_DATA_V0 {
        StartUsn: from,
        ReasonMask: USN_REASON_FILE_CREATE
            | USN_REASON_FILE_DELETE
            | USN_REASON_RENAME_NEW_NAME
            | USN_REASON_RENAME_OLD_NAME,
        UsnJournalID: id,
        ..Default::default()
    };
    let mut buffer = vec![0u64; 32 * 1024];
    let mut changed = Vec::new();
    loop {
        let mut returned = 0;
        // SAFETY: both buffers come with their real sizes and outlive the call.
        unsafe {
            DeviceIoControl(
                volume.0,
                FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                Some((&raw const wanted).cast()),
                size_of_val(&wanted) as u32,
                Some(buffer.as_mut_ptr().cast()),
                size_of_val(buffer.as_slice()) as u32,
                Some(&mut returned),
                None,
            )
        }
        .inspect_err(|error| tracing::debug!(%error, "cannot read the journal"))
        .ok()?;
        let returned = returned as usize;
        if returned < 8 {
            return Some((changed, wanted.StartUsn));
        }
        let next = buffer[0] as i64;
        let mut at = 8;
        while at + size_of::<USN_RECORD_V2>() <= returned {
            // SAFETY: a record begins here, and its fixed part is inside of what was returned.
            let record = unsafe { &*buffer.as_ptr().cast::<u8>().add(at).cast::<USN_RECORD_V2>() };
            if record.MajorVersion == 2 {
                changed.push(record.ParentFileReferenceNumber);
            }
            if record.RecordLength == 0 {
                break;
            }
            at += record.RecordLength as usize;
        }
        if next == wanted.StartUsn || returned == 8 {
            changed.sort_unstable();
            changed.dedup();
            return Some((changed, next));
        }
        wanted.StartUsn = next;
    }
}

/// The drives that are part of the computer.
pub fn drives() -> Vec<String> {
    const FIXED: u32 = 3;
    // SAFETY: no arguments.
    let present = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|index| present & 1 << index != 0)
        .map(|index| format!("{}:\\", char::from(b'A' + index)))
        // SAFETY: the string outlives the call.
        .filter(|root| unsafe { GetDriveTypeW(&HSTRING::from(root.as_str())) } == FIXED)
        .collect()
}

/// Everything below some folders, read by several threads. The parents of the first ones are
/// positions in the list that this will be added to.
struct Crawl {
    /// Folders that wait: their position, and their path.
    waiting: Mutex<(Vec<(u32, String)>, usize)>,
    news: Condvar,
    found: Mutex<Names>,
    stop: AtomicBool,
}

impl Crawl {
    fn run(first: Vec<(Dir, String, Vec<u8>)>, base: u32, threads: usize) -> Names {
        let mut names = Names::default();
        let mut waiting = Vec::new();
        for (dir, path, name) in first {
            waiting.push((base + names.dirs.len() as u32, path));
            let name = names.add_text(&name);
            names.dirs.push(Dir { name, ..dir });
        }
        let crawl = Self {
            waiting: Mutex::new((waiting, 0)),
            news: Condvar::new(),
            found: Mutex::new(names),
            stop: AtomicBool::new(false),
        };
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| crawl.work(base));
            }
        });
        crawl.found.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn next(&self) -> Option<(u32, String)> {
        let mut waiting = self.waiting.lock().ok()?;
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return None;
            }
            if let Some(folder) = waiting.0.pop() {
                waiting.1 += 1;
                return Some(folder);
            }
            // Nobody is reading, so nothing more will come.
            if waiting.1 == 0 {
                self.news.notify_all();
                return None;
            }
            waiting = self.news.wait(waiting).ok()?;
        }
    }

    fn work(&self, base: u32) {
        let mut buffer = buffer();
        while let Some((index, path)) = self.next() {
            // Some are not for us.
            let listing = list(&path, &mut buffer).unwrap_or_default();
            let mut more = Vec::with_capacity(listing.dirs.len());
            if let Ok(mut found) = self.found.lock() {
                let files = found.add_text(&listing.files);
                found.dirs[(index - base) as usize].files = files;
                for (name, id) in &listing.dirs {
                    let position = base + found.dirs.len() as u32;
                    let place = found.add_text(name);
                    found.dirs.push(Dir { parent: index, id: *id, name: place, files: (0, 0) });
                    more.push((position, join(&path, name)));
                }
            }
            if let Ok(mut waiting) = self.waiting.lock() {
                waiting.0.extend(more);
                waiting.1 -= 1;
            }
            self.news.notify_all();
        }
    }
}

fn join(path: &str, name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    if path.ends_with('\\') { format!("{path}{name}") } else { format!("{path}\\{name}") }
}

impl Names {
    fn add_text(&mut self, text: &[u8]) -> (u32, u32) {
        let start = self.text.len() as u32;
        self.text.extend_from_slice(text);
        (start, text.len() as u32)
    }

    fn part(&self, (start, length): (u32, u32)) -> &[u8] {
        self.text.get(start as usize..(start + length) as usize).unwrap_or_default()
    }

    /// Takes over the folders of a crawl that has started at our end.
    fn append(&mut self, other: Names) {
        let shift = self.text.len() as u32;
        self.text.extend(other.text);
        self.dirs.extend(other.dirs.into_iter().map(|dir| Dir {
            name: (dir.name.0 + shift, dir.name.1),
            files: (dir.files.0 + shift, dir.files.1),
            ..dir
        }));
    }

    /// Reads all folders of these drives. Takes from seconds to minutes.
    pub fn build(roots: &[String]) -> Self {
        let mut names = Self::default();
        names.read_drives(roots);
        names
    }

    fn read_drives(&mut self, roots: &[String]) {
        let parts: Vec<(Volume, Names)> = std::thread::scope(|scope| {
            let work: Vec<_> = roots
                .iter()
                .map(|root| {
                    scope.spawn(|| {
                        // The journal first, so that nothing is missed in the meantime.
                        let state = open_volume(root).ok().and_then(|volume| journal(&volume));
                        let (journal, next) = state.unwrap_or_default();
                        let threads = if has_heads(root) { 2 } else { 8 };
                        let first = Dir { parent: NONE, id: 0, name: (0, 0), files: (0, 0) };
                        let name = root.trim_end_matches('\\').as_bytes().to_vec();
                        let found = Crawl::run(vec![(first, root.clone(), name)], 0, threads);
                        (Volume { root: root.clone(), journal, next, first: 0 }, found)
                    })
                })
                .collect();
            work.into_iter().filter_map(|thread| thread.join().ok()).collect()
        });
        for (mut volume, mut part) in parts {
            volume.first = self.dirs.len() as u32;
            for dir in &mut part.dirs {
                if dir.parent != NONE {
                    dir.parent += volume.first;
                }
            }
            self.append(part);
            self.volumes.push(volume);
        }
    }

    /// Catches up with what has changed. Returns the drives that have to be read again, because
    /// they have no journal or it no longer goes back far enough, and whether anything is new.
    pub fn update(&mut self) -> (Vec<String>, bool) {
        let mut lost = Vec::new();
        let mut any = false;
        for index in 0..self.volumes.len() {
            let volume = self.volumes[index].clone();
            let news = (volume.journal != 0).then(|| {
                let handle = open_volume(&volume.root).ok()?;
                let (id, _) = journal(&handle)?;
                (id == volume.journal).then(|| changes(&handle, id, volume.next)).flatten()
            });
            match news.flatten() {
                Some((changed, next)) => {
                    any |= self.read_again(index, &changed);
                    self.volumes[index].next = next;
                }
                None => lost.push(volume.root),
            }
        }
        (lost, any)
    }

    fn read_again(&mut self, volume: usize, changed: &[u64]) -> bool {
        if changed.is_empty() {
            return false;
        }
        let first = self.volumes[volume].first as usize;
        // New folders of any drive are at the end, so their drive is that of their parents.
        let own = |mut index: usize| {
            while index != first {
                match self.dirs[index].parent {
                    NONE | GONE => return false,
                    parent => index = parent as usize,
                }
            }
            true
        };
        let mut known: HashMap<u64, u32> = (first..self.dirs.len())
            .filter(|&index| own(index))
            .map(|index| (self.dirs[index].id, index as u32))
            .collect();
        // The first folder has a number that never changes.
        const ROOT: u64 = 5;
        let is_root = |id: u64| id & 0xffff_ffff_ffff == ROOT;
        let mut buffer = buffer();
        let mut fresh = Vec::new();
        for id in changed {
            let index = if is_root(*id) { Some(first as u32) } else { known.get(id).copied() };
            let Some(index) = index else { continue };
            let Some(path) = self.path(index as usize) else { continue };
            let Ok(listing) = list(&path, &mut buffer) else {
                self.dirs[index as usize].files = (0, 0);
                continue;
            };
            let files = self.add_text(&listing.files);
            self.dirs[index as usize].files = files;
            for (name, id) in listing.dirs {
                match known.get(&id) {
                    // Another folder that is new has it as well: one of them is out of date.
                    Some(&NONE) => {}
                    // It was here, or came from elsewhere, with everything inside.
                    Some(&child) => {
                        if self.part(self.dirs[child as usize].name) != name.as_slice() {
                            self.dirs[child as usize].name = self.add_text(&name);
                        }
                        self.dirs[child as usize].parent = index;
                    }
                    None => {
                        let dir = Dir { parent: index, id, name: (0, 0), files: (0, 0) };
                        fresh.push((dir, join(&path, &name), name));
                        known.insert(id, NONE);
                    }
                }
            }
        }
        // Folders that are gone: their parent no longer has them.
        let parents: std::collections::HashSet<u32> = changed
            .iter()
            .filter_map(|id| if is_root(*id) { Some(first as u32) } else { known.get(id).copied() })
            .collect();
        for index in first..self.dirs.len() {
            let dir = self.dirs[index];
            if parents.contains(&dir.parent)
                && let Some(path) = self.path(index)
                && !Path::new(&path).is_dir()
            {
                self.dirs[index].parent = GONE;
            }
        }
        if !fresh.is_empty() {
            let more = Crawl::run(fresh, self.dirs.len() as u32, 2);
            self.append(more);
        }
        true
    }

    /// `None` if it or a folder above it is gone.
    fn path(&self, mut index: usize) -> Option<String> {
        let mut parts = Vec::new();
        loop {
            let dir = self.dirs.get(index)?;
            parts.push(String::from_utf8_lossy(self.part(dir.name)));
            match dir.parent {
                NONE => break,
                GONE => return None,
                parent => index = parent as usize,
            }
            // Never in circles, whatever the file on the disk says.
            if parts.len() > 512 {
                return None;
            }
        }
        parts.reverse();
        let path = parts.join("\\");
        Some(if path.ends_with(':') { path + "\\" } else { path })
    }

    /// The same without what is gone, and without these drives.
    fn compact(&self, without: &[String]) -> Self {
        let mut volume_of = vec![NONE; self.dirs.len()];
        let mut names = Self::default();
        for (number, volume) in self.volumes.iter().enumerate() {
            if !without.contains(&volume.root) {
                volume_of[volume.first as usize] = number as u32;
            }
        }
        let mut chain = Vec::new();
        for index in 0..self.dirs.len() {
            let mut at = index;
            chain.clear();
            while volume_of[at] == NONE && chain.len() <= 512 {
                chain.push(at);
                match self.dirs[at].parent {
                    NONE | GONE => break,
                    parent => at = parent as usize,
                }
            }
            let volume = volume_of[at];
            chain.iter().for_each(|&at| volume_of[at] = volume);
        }
        // The folders of a drive stay together, the first one first.
        let mut places = vec![NONE; self.dirs.len()];
        let mut order: Vec<usize> =
            (0..self.dirs.len()).filter(|&index| volume_of[index] != NONE).collect();
        order.sort_by_key(|&index| (volume_of[index], self.dirs[index].parent != NONE, index));
        for (place, &index) in order.iter().enumerate() {
            places[index] = place as u32;
        }
        for &index in &order {
            let dir = self.dirs[index];
            let name = names.add_text(self.part(dir.name));
            let files = names.add_text(self.part(dir.files));
            let parent = if dir.parent == NONE { NONE } else { places[dir.parent as usize] };
            names.dirs.push(Dir { parent, name, files, ..dir });
        }
        for volume in self.volumes.iter().filter(|volume| !without.contains(&volume.root)) {
            let first = places[volume.first as usize];
            names.volumes.push(Volume { first, ..volume.clone() });
        }
        names
    }

    pub fn len(&self) -> usize {
        self.dirs.len() + self.text.iter().filter(|byte| **byte == END).count()
    }

    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty()
    }

    /// Whether everything on the drive of this folder is known.
    pub fn covers(&self, path: &Path) -> bool {
        let path = path.display().to_string().to_lowercase();
        self.volumes
            .iter()
            .any(|volume| volume.journal != 0 && path.starts_with(&volume.root.to_lowercase()))
    }

    /// Names with all of these words, which have to be lowercase, the best first.
    pub fn find(
        &self,
        words: &[&str],
        below: Option<&Path>,
        most: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Vec<Match> {
        let words: Vec<&[u8]> = words.iter().map(|word| word.as_bytes()).collect();
        // The longest one is the rarest.
        let Some(rare) = words.iter().copied().max_by_key(|word| word.len()) else {
            return Vec::new();
        };
        if rare.is_empty() || self.dirs.is_empty() {
            return Vec::new();
        }
        let below = below.map(|path| path.display().to_string().to_lowercase());
        let state = self.reach(below.as_deref());
        let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(8));
        let share = self.dirs.len().div_ceil(threads);
        let mut found: Vec<(u32, usize, u32, &[u8], bool)> = std::thread::scope(|scope| {
            let work: Vec<_> = self
                .dirs
                .chunks(share)
                .enumerate()
                .map(|(chunk, dirs)| {
                    let (words, state) = (&words, &state);
                    scope.spawn(move || {
                        let mut found = Vec::new();
                        for (at, dir) in dirs.iter().enumerate() {
                            let index = chunk * share + at;
                            if at % 4096 == 0 && cancelled() {
                                return found;
                            }
                            let Some(dull) = state[index] else { continue };
                            let mut add = |name: &'_ [u8], start: u32, is_dir: bool| {
                                if words.iter().all(|word| position(name, word).is_some()) {
                                    let rank = rank(name, words) + dull;
                                    found.push((rank, name.len(), start, index as u32, is_dir));
                                }
                            };
                            // Not the folder itself that is searched in.
                            if dir.parent != NONE && state[dir.parent as usize].is_some() {
                                add(self.part(dir.name), dir.name.0, true);
                            }
                            let files = self.part(dir.files);
                            let mut from = 0;
                            while let Some(hit) = position(&files[from..], rare) {
                                let hit = from + hit;
                                let start = files[..hit]
                                    .iter()
                                    .rposition(|byte| *byte == END)
                                    .map_or(0, |at| at + 1);
                                let end = files[hit..]
                                    .iter()
                                    .position(|byte| *byte == END)
                                    .map_or(files.len(), |at| hit + at);
                                let place = dir.files.0 + start as u32;
                                add(&files[start..end], place, false);
                                from = end;
                            }
                        }
                        found
                    })
                })
                .collect();
            work.into_iter()
                .filter_map(|thread| thread.join().ok())
                .flatten()
                .map(|(rank, length, start, index, is_dir)| {
                    (rank, length, index, self.part((start, length as u32)), is_dir)
                })
                .collect()
        });
        if cancelled() {
            return Vec::new();
        }
        if found.len() > most {
            found.select_nth_unstable(most);
            found.truncate(most);
        }
        found.sort_unstable();
        found
            .into_iter()
            .filter_map(|(rank, _, index, name, is_dir)| {
                let folder = self.path(index as usize)?;
                let path = if is_dir { folder } else { join(&folder, name) };
                Some(Match { path: path.into(), is_dir, rank })
            })
            .collect()
    }

    /// For each folder: `None` if it is gone or elsewhere, otherwise how much worse a hit in it is
    /// because the folder belongs to programs.
    fn reach(&self, below: Option<&str>) -> Vec<Option<u32>> {
        const DULL: [&str; 9] = [
            "windows",
            "program files",
            "program files (x86)",
            "programdata",
            "appdata",
            "node_modules",
            "__pycache__",
            "target",
            "site-packages",
        ];
        const UNKNOWN: u8 = 0;
        const AWAY: u8 = 1;
        // Bit 1: known. Bit 2: inside. Bit 3: dull.
        let mut state = vec![UNKNOWN; self.dirs.len()];
        // The parts of the folder that is searched in, one after the other.
        let wanted: Vec<&str> =
            below.map_or(Vec::new(), |path| path.trim_end_matches('\\').split('\\').collect());
        let mut depth = vec![0u16; self.dirs.len()];
        let mut chain = Vec::new();
        for index in 0..self.dirs.len() {
            let mut at = index;
            chain.clear();
            while state[at] == UNKNOWN && chain.len() <= 512 {
                chain.push(at);
                match self.dirs[at].parent {
                    NONE | GONE => break,
                    parent => at = (parent as usize).min(self.dirs.len() - 1),
                }
            }
            for &at in chain.iter().rev() {
                let dir = self.dirs[at];
                let name = String::from_utf8_lossy(self.part(dir.name)).to_lowercase();
                let (above, level) = match dir.parent {
                    GONE => {
                        state[at] = AWAY;
                        continue;
                    }
                    NONE => (if wanted.is_empty() { 3 } else { 5 }, 0),
                    parent => (state[parent as usize], depth[parent as usize] + 1),
                };
                depth[at] = level;
                state[at] = if above == AWAY {
                    AWAY
                } else if above & 2 != 0 {
                    // Inside already.
                    let dull = DULL.contains(&name.as_str()) || name.starts_with(['.', '$']);
                    above | if dull { 8 } else { 0 }
                } else {
                    // On the way there.
                    match wanted.get(level as usize) {
                        Some(part) if *part == name => {
                            if level as usize + 1 == wanted.len() {
                                3
                            } else {
                                5
                            }
                        }
                        _ => AWAY,
                    }
                };
            }
        }
        state
            .into_iter()
            .map(|state| (state & 2 != 0).then_some(if state & 8 != 0 { 10 } else { 0 }))
            .collect()
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
        let mut out = io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&temporary)?);
        out.write_all(MAGIC)?;
        for count in [self.volumes.len(), self.dirs.len(), self.text.len()] {
            out.write_all(&(count as u64).to_le_bytes())?;
        }
        for volume in &self.volumes {
            out.write_all(&[volume.root.as_bytes().first().copied().unwrap_or(b'C')])?;
            out.write_all(&volume.journal.to_le_bytes())?;
            out.write_all(&volume.next.to_le_bytes())?;
            out.write_all(&volume.first.to_le_bytes())?;
        }
        for dir in &self.dirs {
            out.write_all(&dir.id.to_le_bytes())?;
            for part in [dir.parent, dir.name.0, dir.name.1, dir.files.0, dir.files.1] {
                out.write_all(&part.to_le_bytes())?;
            }
        }
        out.write_all(&self.text)?;
        out.into_inner().map_err(io::IntoInnerError::into_error)?.sync_data()?;
        std::fs::rename(&temporary, file)
    }

    pub fn load(file: &Path) -> io::Result<Self> {
        let bytes = std::fs::read(file)?;
        Self::parse(&bytes).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let mut rest = bytes.strip_prefix(MAGIC)?;
        fn take<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
            let (part, after) = rest.split_first_chunk::<N>()?;
            *rest = after;
            Some(*part)
        }
        let mut counts = [0usize; 3];
        for count in &mut counts {
            *count = usize::try_from(u64::from_le_bytes(take(&mut rest)?)).ok()?;
        }
        let [volumes, dirs, text] = counts;
        let size =
            volumes.checked_mul(21)?.checked_add(dirs.checked_mul(28)?)?.checked_add(text)?;
        if rest.len() != size {
            return None;
        }
        let mut names = Self { dirs: Vec::with_capacity(dirs), ..Self::default() };
        for _ in 0..volumes {
            let [letter] = take::<1>(&mut rest)?;
            names.volumes.push(Volume {
                root: format!("{}:\\", char::from(letter)),
                journal: u64::from_le_bytes(take(&mut rest)?),
                next: i64::from_le_bytes(take(&mut rest)?),
                first: u32::from_le_bytes(take(&mut rest)?),
            });
        }
        for _ in 0..dirs {
            let id = u64::from_le_bytes(take(&mut rest)?);
            let mut part = || Some(u32::from_le_bytes(take(&mut rest)?));
            let dir =
                Dir { id, parent: part()?, name: (part()?, part()?), files: (part()?, part()?) };
            let inside = |(start, length): (u32, u32)| start as usize + length as usize <= text;
            if !inside(dir.name) || !inside(dir.files) {
                return None;
            }
            names.dirs.push(dir);
        }
        names.text = rest.to_vec();
        Some(names)
    }

    /// How much of the text belongs to nothing any more.
    fn waste(&self) -> f32 {
        let used: u64 =
            self.dirs.iter().map(|dir| u64::from(dir.name.1) + u64::from(dir.files.1)).sum();
        1.0 - used as f32 / (self.text.len() as f32).max(1.0)
    }
}

/// Older than this, drives without a journal are read again.
const STALE: Duration = Duration::from_secs(24 * 60 * 60);
/// How often what has changed is written down.
const KEEP: Duration = Duration::from_secs(10 * 60);

/// The names while someone is searching.
pub struct Finder {
    file: PathBuf,
    names: Option<Names>,
    /// Reading the drives was asked for already.
    asked: bool,
}

impl Finder {
    pub fn new(file: PathBuf) -> Self {
        Self { file, names: None, asked: false }
    }

    /// Up to date, or `None` as long as the drives have not been read.
    pub fn ready(&mut self) -> Option<&Names> {
        if self.names.is_none() {
            self.names = Names::load(&self.file).ok().filter(|names| !names.is_empty());
        }
        let age = std::fs::metadata(&self.file).and_then(|facts| facts.modified()).ok();
        let age = age.and_then(|time| time.elapsed().ok()).unwrap_or(STALE);
        let Some(names) = &mut self.names else {
            self.ask();
            return None;
        };
        let (lost, new) = names.update();
        let more = drives().iter().any(|root| !names.volumes.iter().any(|v| v.root == *root));
        let wasteful = names.waste() > 0.4;
        if new
            && age > KEEP
            && let Err(error) = names.save(&self.file)
        {
            tracing::warn!(%error, "could not write the names");
        }
        if more || wasteful || (!lost.is_empty() && age >= STALE) {
            self.ask();
        }
        self.names.as_ref()
    }

    /// Gives the memory back.
    pub fn forget(&mut self) {
        self.names = None;
    }

    /// Starts `rs-launcher --names`, which outlives the search.
    fn ask(&mut self) {
        use std::os::windows::process::CommandExt;
        const BELOW_NORMAL: u32 = 0x4000;
        const NO_WINDOW: u32 = 0x0800_0000;
        if std::mem::replace(&mut self.asked, true) || cfg!(test) {
            return;
        }
        let Some(program) = std::env::current_exe()
            .ok()
            .map(|own| own.with_file_name("rs-launcher.exe"))
            .filter(|program| program.is_file())
        else {
            return;
        };
        let mut command = std::process::Command::new(program);
        command.arg("--names").creation_flags(BELOW_NORMAL | NO_WINDOW);
        if let Err(error) = command.spawn() {
            tracing::warn!(%error, "nobody reads the names");
        }
    }
}

/// Reads what is missing, one drive after the other, and writes the file after each. Returns at
/// once if another process is at it.
pub fn refresh(file: &Path) -> io::Result<()> {
    // SAFETY: a static name; the handle is closed by `Handle`, which also gives up the mutex.
    let _only = unsafe {
        let mutex = CreateMutexW(None, true, w!("Local\\rs-shell-names")).map(Handle)?;
        if windows::core::Error::from_thread().code() == ERROR_ALREADY_EXISTS.to_hresult() {
            return Ok(());
        }
        mutex
    };
    let mut names = Names::load(file).unwrap_or_default();
    let (lost, _) = names.update();
    let mut names = names.compact(&lost);
    let present = drives();
    let gone: Vec<String> = names.volumes.iter().map(|volume| volume.root.clone()).collect();
    let gone: Vec<String> = gone.into_iter().filter(|root| !present.contains(root)).collect();
    if !gone.is_empty() {
        names = names.compact(&gone);
    }
    // Quick ones first.
    let mut wanted: Vec<(bool, String)> = present
        .into_iter()
        .filter(|root| !names.volumes.iter().any(|volume| volume.root == *root))
        .map(|root| (has_heads(&root), root))
        .collect();
    wanted.sort();
    names.save(file)?;
    for (_, root) in wanted {
        let start = Instant::now();
        names.read_drives(std::slice::from_ref(&root));
        names.save(file)?;
        tracing::info!(root, all = names.len(), time = ?start.elapsed(), "names read");
    }
    Ok(())
}

/// The parent of a folder that no longer exists.
const GONE: u32 = u32::MAX - 1;

/// Where `word`, which is lowercase, is in `text`, whatever the case of Latin letters there.
fn position(text: &[u8], word: &[u8]) -> Option<usize> {
    let (&first, rest) = word.split_first()?;
    let last = text.len().checked_sub(word.len())?;
    let upper = first.to_ascii_uppercase();
    let mut at = 0;
    while at <= last {
        let next = text[at..=last].iter().position(|byte| *byte == first || *byte == upper)?;
        at += next;
        if text[at + 1..at + word.len()].eq_ignore_ascii_case(rest) {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// From 0, the name itself, to 3, somewhere inside.
fn rank(name: &[u8], words: &[&[u8]]) -> u32 {
    let first = words[0];
    let stem = name.iter().rposition(|byte| *byte == b'.').map_or(name, |dot| &name[..dot]);
    if words.len() == 1 && (stem.eq_ignore_ascii_case(first) || name.eq_ignore_ascii_case(first)) {
        return 0;
    }
    match position(name, first) {
        Some(0) => 1,
        Some(at) if !name[at - 1].is_ascii_alphanumeric() => 2,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crawl(folder: &Path) -> Names {
        let path = folder.display().to_string();
        let first = Dir { parent: NONE, id: 0, name: (0, 0), files: (0, 0) };
        let mut names = Crawl::run(vec![(first, path.clone(), path.clone().into_bytes())], 0, 3);
        names.volumes.push(Volume { root: "C:\\".into(), journal: 0, next: 0, first: 0 });
        names
    }

    fn sandbox(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rs-names-{name}-{}", std::process::id()));
        std::fs::create_dir_all(folder.join(r"deep\er")).unwrap();
        std::fs::create_dir_all(folder.join("node_modules")).unwrap();
        for file in ["Budget.xlsx", "my budget 2.txt", r"deep\er\BUDGET.pdf", "صورة.png"] {
            std::fs::write(folder.join(file), "x").unwrap();
        }
        std::fs::write(folder.join(r"node_modules\budget.js"), "x").unwrap();
        folder
    }

    fn found(names: &Names, words: &[&str]) -> Vec<String> {
        let found = names.find(words, None, 50, &|| false);
        assert!(found.iter().all(|found| found.path.exists()));
        found
            .iter()
            .map(|found| found.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn names_are_found_wherever_they_are() {
        let folder = sandbox("find");
        let names = crawl(&folder);
        assert_eq!(names.len(), 4 + 5);
        let all = ["BUDGET.pdf", "Budget.xlsx", "my budget 2.txt", "budget.js"];
        assert_eq!(found(&names, &["budget"]), all, "those of programs come last");
        assert_eq!(found(&names, &["budget", "xls"]), ["Budget.xlsx"]);
        assert_eq!(found(&names, &["صور"]), ["صورة.png"]);
        assert_eq!(found(&names, &["er"]), ["er"], "folders as well");
        assert!(found(&names, &["nothing here"]).is_empty() && found(&names, &[]).is_empty());
        assert_eq!(names.find(&["budget"], None, 2, &|| false).len(), 2);
        assert!(names.find(&["budget"], None, 9, &|| true).is_empty(), "cancelled");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn only_below_a_folder() {
        // The first folder has to look like a drive for this.
        let mut names = Names::default();
        let mut dir = |parent: u32, name: &str, files: &str| {
            let (name, files) = (names.add_text(name.as_bytes()), names.add_text(files.as_bytes()));
            names.dirs.push(Dir { parent, id: 0, name, files });
        };
        dir(NONE, "C:", "a.txt\n");
        dir(0, "Users", "a.txt\n");
        dir(1, "me", "a.txt\nb.txt\n");
        dir(0, "Usersx", "a.txt\n");
        let paths = |below: Option<&str>| {
            let found = names.find(&["a.t"], below.map(Path::new), 9, &|| false);
            let mut paths: Vec<_> =
                found.iter().map(|found| found.path.display().to_string()).collect();
            paths.sort();
            paths
        };
        assert_eq!(paths(None).len(), 4);
        assert_eq!(paths(Some(r"c:\users")), [r"C:\Users\a.txt", r"C:\Users\me\a.txt"]);
        assert_eq!(paths(Some(r"C:\")).len(), 4);
        assert!(paths(Some(r"D:\")).is_empty());
    }

    #[test]
    fn the_file_keeps_everything_and_damage_is_noticed() {
        let folder = sandbox("save");
        let names = crawl(&folder);
        let file = folder.join("names.idx");
        names.save(&file).unwrap();
        assert_eq!(Names::load(&file).unwrap(), names);
        let bytes = std::fs::read(&file).unwrap();
        assert!(Names::parse(&bytes[..bytes.len() - 1]).is_none());
        assert!(Names::parse(b"something else").is_none());
        let compact = names.compact(&[]);
        assert_eq!(compact.len(), names.len());
        assert_eq!(found(&compact, &["budget"]), found(&names, &["budget"]));
        assert!(names.compact(&["C:\\".into()]).is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn words_in_any_case() {
        assert_eq!(position(b"My Report.PDF", b"report"), Some(3));
        assert_eq!(position(b"rerereport", b"report"), Some(4));
        assert_eq!((position(b"abc", b"abcd"), position(b"", b"a")), (None, None));
        assert_eq!([rank(b"a.txt", &[b"a"]), rank(b"ab", &[b"a"])], [0, 1]);
        assert_eq!([rank(b"x a", &[b"a"]), rank(b"xa", &[b"a"])], [2, 3]);
    }
}
