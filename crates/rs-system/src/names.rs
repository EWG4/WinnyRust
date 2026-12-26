//! The names of all files and folders on the drives of this computer, in one file on the disk that
//! is searched in milliseconds.
//!
//! Folders are read once. After that NTFS itself tells which of them have changed: its journal can
//! be read without administrator rights, and gives the number of the folder for each change.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    hash::{BuildHasherDefault, Hasher},
    io::{self, Write},
    mem::offset_of,
    ops::Range,
    os::windows::fs::FileExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, ERROR_NO_MORE_FILES, HANDLE},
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
            Threading::{
                CreateMutexW, GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
            },
        },
    },
    core::{HSTRING, w},
};

const MAGIC: &[u8; 8] = b"rsnames2";
/// Some folders are missing in those, otherwise they are the same.
const OLD_MAGIC: &[u8; 8] = b"rsnames1";
/// The parent of the first folder of a drive.
const NONE: u32 = u32::MAX;
/// No name can have this sign in it.
const END: u8 = b'\n';

/// Folders that hold nothing anybody could open.
const SKIPPED: [&str; 3] = ["$Recycle.Bin", "System Volume Information", "$Extend"];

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

#[derive(Debug, Clone, Default)]
pub struct Names {
    volumes: Vec<Volume>,
    dirs: Vec<Dir>,
    text: Vec<u8>,
    /// Made of the rest, for searching. Not in the file.
    map: Map,
    /// Written by a version that left folders out: good enough until all drives are read again.
    old: bool,
}

impl PartialEq for Names {
    fn eq(&self, other: &Self) -> bool {
        (&self.volumes, &self.dirs, &self.text) == (&other.volumes, &other.dirs, &other.text)
    }
}

impl Eq for Names {}

#[derive(Debug, Clone, Default)]
struct Map {
    /// Where the pieces of the text begin, in this order, and whose they are: twice the position of
    /// the folder, and one more if it is its own name. Pieces that are out of date stay in here.
    places: Vec<(u32, u32)>,
    /// For each folder [`HERE`], [`DULL`], and the number of its drive above that.
    state: Vec<u8>,
    ready: bool,
}

/// It is still there, and so are the folders above it.
const HERE: u8 = 1;
/// It belongs to programs.
const DULL: u8 = 2;
const DRIVE: u32 = 2;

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

/// One thing in a folder, as NTFS has it in the list.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    pub name: &'a [u16],
    pub attributes: u32,
    /// Its number on the drive. Files that were made together have numbers next to each other.
    pub id: u64,
    pub size: u64,
}

impl Entry<'_> {
    pub fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    /// A link, or something that is in the cloud.
    pub fn is_link(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }
}

/// Calls `each` with everything in a folder. `buffer` is from [`buffer`].
pub fn read_folder(
    path: &str,
    buffer: &mut [u64],
    each: &mut dyn FnMut(Entry<'_>),
) -> windows::core::Result<()> {
    let folder = open(path, (FILE_LIST_DIRECTORY | SYNCHRONIZE).0)?;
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
        if let Err(error) = result {
            let end = error.code() == ERROR_NO_MORE_FILES.to_hresult();
            return if end { Ok(()) } else { Err(error) };
        }
        let mut at = buffer.as_ptr().cast::<u8>();
        loop {
            // SAFETY: Windows built a list inside the buffer: each entry says how far the next one
            // is, and its name follows the fixed part.
            let (next, entry) = unsafe {
                let info = &*at.cast::<FILE_ID_BOTH_DIR_INFO>();
                let name = at.add(offset_of!(FILE_ID_BOTH_DIR_INFO, FileName)).cast::<u16>();
                let entry = Entry {
                    name: std::slice::from_raw_parts(name, info.FileNameLength as usize / 2),
                    attributes: info.FileAttributes,
                    id: info.FileId as u64,
                    size: info.EndOfFile as u64,
                };
                (info.NextEntryOffset, entry)
            };
            if entry.name != [46] && entry.name != [46, 46] {
                each(entry);
            }
            if next == 0 {
                break;
            }
            // SAFETY: as above.
            at = unsafe { at.add(next as usize) };
        }
    }
}

fn list(path: &str, buffer: &mut [u64]) -> windows::core::Result<Listing> {
    let mut listing = Listing::default();
    let result = read_folder(path, buffer, &mut |entry| {
        let name = String::from_utf16_lossy(entry.name);
        // Links could lead in circles.
        if !entry.is_dir() || entry.is_link() {
            listing.files.extend_from_slice(name.as_bytes());
            listing.files.push(END);
        } else if !SKIPPED.iter().any(|skipped| skipped.eq_ignore_ascii_case(&name)) {
            listing.dirs.push((name.into_bytes(), entry.id));
        }
    });
    // What was read before something went wrong is still true.
    let nothing = listing.files.is_empty() && listing.dirs.is_empty();
    result.or_else(|error| if nothing { Err(error) } else { Ok(()) })?;
    Ok(listing)
}

/// Room for [`read_folder`].
pub fn buffer() -> Vec<u64> {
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
    /// `quiet`: whatever else needs the drive comes first.
    fn run(first: Vec<(Dir, String, Vec<u8>)>, base: u32, threads: usize, quiet: bool) -> Names {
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
                scope.spawn(|| {
                    if quiet {
                        // SAFETY: the pseudo-handle of this thread, which ends with its work.
                        let _ = unsafe {
                            SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN)
                        };
                    }
                    crawl.work(base);
                });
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

    /// Text only grows at its end, so the places stay in order.
    fn set_files(&mut self, index: u32, files: &[u8]) {
        let part = self.add_text(files);
        self.dirs[index as usize].files = part;
        if self.map.ready && part.1 > 0 {
            self.map.places.push((part.0, index << 1));
        }
    }

    fn set_name(&mut self, index: u32, name: &[u8]) {
        let part = self.add_text(name);
        self.dirs[index as usize].name = part;
        if self.map.ready {
            self.map.places.push((part.0, index << 1 | 1));
        }
    }

    fn part(&self, (start, length): (u32, u32)) -> &[u8] {
        self.text.get(start as usize..(start + length) as usize).unwrap_or_default()
    }

    /// Takes over the folders of a crawl that has started at our end.
    fn append(&mut self, other: Names) {
        self.map = Map::default();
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
        names.read_drives(roots, false);
        names
    }

    /// What was known about them is replaced.
    fn read_drives(&mut self, roots: &[String], quiet: bool) {
        let parts: Vec<(Volume, Names)> = std::thread::scope(|scope| {
            let work: Vec<_> = roots
                .iter()
                .map(|root| {
                    scope.spawn(|| {
                        // The journal first, so that nothing is missed in the meantime.
                        let state = open_volume(root).ok().and_then(|volume| journal(&volume));
                        let (journal, next) = state.unwrap_or_default();
                        let threads = if has_heads(root) { 4 } else { 16 };
                        let first = Dir { parent: NONE, id: 0, name: (0, 0), files: (0, 0) };
                        let name = root.trim_end_matches('\\').as_bytes().to_vec();
                        let found =
                            Crawl::run(vec![(first, root.clone(), name)], 0, threads, quiet);
                        (Volume { root: root.clone(), journal, next, first: 0 }, found)
                    })
                })
                .collect();
            work.into_iter().filter_map(|thread| thread.join().ok()).collect()
        });
        if self.volumes.iter().any(|volume| roots.contains(&volume.root)) {
            *self = self.compact(roots);
        }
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

    /// Catches up with what has changed, however long it takes. Returns the drives that have to be
    /// read again, because they have no journal or it no longer goes back far enough, and whether
    /// anything is new.
    pub fn update(&mut self) -> (Vec<String>, bool) {
        let mut catch_up = CatchUp::begin(self);
        catch_up.finish(self);
        (std::mem::take(&mut catch_up.lost), catch_up.any)
    }

    /// Makes what searching needs. Until then every search makes it for itself.
    pub fn prepare(&mut self) {
        if !self.map.ready {
            self.map = self.make_map();
        }
    }

    fn make_map(&self) -> Map {
        let mut places = Vec::with_capacity(2 * self.dirs.len());
        for (index, dir) in self.dirs.iter().enumerate() {
            let owner = (index as u32) << 1;
            places.push((dir.name.0, owner | 1));
            if dir.files.1 > 0 {
                places.push((dir.files.0, owner));
            }
        }
        // Mostly in order already, which this kind of sorting makes use of.
        places.sort();
        Map { places, state: self.states(), ready: true }
    }

    fn states(&self) -> Vec<u8> {
        const UNKNOWN: u8 = 0xff;
        let mut state = vec![UNKNOWN; self.dirs.len()];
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
                state[at] = match self.dirs[at].parent {
                    GONE => 0,
                    NONE => {
                        let is_first = |volume: &Volume| volume.first as usize == at;
                        let drive = self.volumes.iter().position(is_first).unwrap_or(0);
                        HERE | (drive as u8) << DRIVE
                    }
                    parent => match state[parent as usize] {
                        UNKNOWN => 0,
                        above if above & HERE == 0 => 0,
                        above if is_dull(self.part(self.dirs[at].name)) => above | DULL,
                        above => above,
                    },
                };
            }
        }
        state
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
        /// Below this another thread costs more than it brings.
        const WORTH_IT: usize = 1 << 20;
        let words: Vec<&[u8]> = words.iter().map(|word| word.as_bytes()).collect();
        // The longest one is the rarest.
        let Some(rare) = words.iter().copied().max_by_key(|word| word.len()) else {
            return Vec::new();
        };
        if rare.is_empty() || self.dirs.is_empty() || most == 0 {
            return Vec::new();
        }
        let map =
            if self.map.ready { Cow::Borrowed(&self.map) } else { Cow::Owned(self.make_map()) };
        let below = below.map(|path| path.display().to_string().to_lowercase());
        let inside = below.map(|below| self.below(&below, &map.state));
        let work = Work {
            names: self,
            places: &map.places,
            state: inside.as_deref().unwrap_or(&map.state),
            words: &words,
            needle: Needle::new(rare),
            most,
            cancelled,
        };
        let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(12));
        let threads = threads.min(self.text.len() / WORTH_IT + 1);
        // The same amount of text for everybody.
        let border = |part: usize| {
            let at = (self.text.len() as u64 * part as u64 / threads as u64) as u32;
            map.places.partition_point(|(start, _)| *start < at)
        };
        let part = |part: usize| {
            let end = if part + 1 == threads { map.places.len() } else { border(part + 1) };
            border(part)..end
        };
        let mut found = std::thread::scope(|scope| {
            let others: Vec<_> = (1..threads)
                .map(|index| {
                    let (work, range) = (&work, part(index));
                    scope.spawn(move || work.run(range))
                })
                .collect();
            let mut found = work.run(part(0));
            for thread in others {
                found.extend(thread.join().unwrap_or_default());
            }
            found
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
            .filter_map(|hit| {
                let folder = self.path(hit.folder as usize)?;
                let name = self.part((hit.start, hit.length));
                let path = if hit.is_dir { folder } else { join(&folder, name) };
                Some(Match { path: path.into(), is_dir: hit.is_dir, rank: hit.rank })
            })
            .collect()
    }

    /// Like the states of all folders, but only those below this one are here.
    fn below(&self, below: &str, state: &[u8]) -> Vec<u8> {
        const UNKNOWN: u16 = u16::MAX;
        /// On no way that leads there.
        const AWAY: u16 = u16::MAX - 1;
        const INSIDE: u16 = u16::MAX - 2;
        let wanted: Vec<&str> = below.trim_end_matches('\\').split('\\').collect();
        // How many parts of the way are done, or one of the above.
        let mut way = vec![UNKNOWN; self.dirs.len()];
        let mut chain = Vec::new();
        for index in 0..self.dirs.len() {
            let mut at = index;
            chain.clear();
            while way[at] == UNKNOWN && chain.len() <= 512 {
                chain.push(at);
                match self.dirs[at].parent {
                    NONE | GONE => break,
                    parent => at = (parent as usize).min(self.dirs.len() - 1),
                }
            }
            for &at in chain.iter().rev() {
                let above = match self.dirs[at].parent {
                    GONE => AWAY,
                    NONE => 0,
                    parent => way[parent as usize],
                };
                way[at] = match above {
                    AWAY | UNKNOWN => AWAY,
                    INSIDE => INSIDE,
                    done => {
                        let name = String::from_utf8_lossy(self.part(self.dirs[at].name));
                        let fits = wanted.get(done as usize).is_some_and(|part| {
                            part.eq_ignore_ascii_case(&name) || **part == *name.to_lowercase()
                        });
                        match done + 1 {
                            _ if !fits => AWAY,
                            all if all as usize == wanted.len() => INSIDE,
                            some => some,
                        }
                    }
                };
            }
        }
        way.into_iter()
            .zip(state)
            .map(|(way, state)| if way == INSIDE { *state } else { 0 })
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
        const THREADS: usize = 6;
        let file = std::fs::File::open(file)?;
        let mut bytes = vec![0u8; usize::try_from(file.metadata()?.len()).unwrap_or(0)];
        let share = bytes.len().div_ceil(THREADS).max(1 << 20);
        std::thread::scope(|scope| {
            let parts: Vec<_> = bytes
                .chunks_mut(share)
                .enumerate()
                .map(|(index, mut part)| {
                    let (file, mut at) = (&file, (index * share) as u64);
                    scope.spawn(move || {
                        while !part.is_empty() {
                            let length = file.seek_read(part, at)?;
                            if length == 0 {
                                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                            }
                            part = &mut part[length..];
                            at += length as u64;
                        }
                        Ok(())
                    })
                })
                .collect();
            parts.into_iter().try_for_each(|part| {
                part.join().unwrap_or_else(|_| Err(io::ErrorKind::Other.into()))
            })
        })?;
        Self::parse(bytes).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    fn parse(mut bytes: Vec<u8>) -> Option<Self> {
        let old = bytes.starts_with(OLD_MAGIC);
        let mut rest = bytes.strip_prefix(if old { OLD_MAGIC } else { MAGIC })?;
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
        let mut names = Self { dirs: Vec::with_capacity(dirs), old, ..Self::default() };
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
        // The text stays where it is, only what was before it goes.
        let before = bytes.len() - text;
        bytes.drain(..before);
        names.text = bytes;
        Some(names)
    }

    /// How much of the text belongs to nothing any more.
    fn waste(&self) -> f32 {
        let used: u64 =
            self.dirs.iter().map(|dir| u64::from(dir.name.1) + u64::from(dir.files.1)).sum();
        1.0 - used as f32 / (self.text.len() as f32).max(1.0)
    }
}

/// A hit, in the order in which they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Hit {
    rank: u32,
    length: u32,
    folder: u32,
    start: u32,
    is_dir: bool,
}

/// One search, shared by the threads that do it.
struct Work<'a> {
    names: &'a Names,
    places: &'a [(u32, u32)],
    state: &'a [u8],
    words: &'a [&'a [u8]],
    needle: Needle<'a>,
    most: usize,
    cancelled: &'a (dyn Fn() -> bool + Sync),
}

impl Work<'_> {
    /// Looks through these pieces of the text.
    fn run(&self, range: Range<usize>) -> Vec<Hit> {
        let text = self.names.text.as_slice();
        let Some(&(mut at, _)) = self.places.get(range.start) else { return Vec::new() };
        let begin =
            |place: usize| self.places.get(place).map_or(text.len() as u32, |place| place.0);
        let end = begin(range.end) as usize;
        let mut place = range.start;
        let mut found: Vec<Hit> = Vec::new();
        // Whatever is not better than this is not wanted any more.
        let mut limit: Option<Hit> = None;
        let mut count = 0u32;
        while let Some(hit) = self.needle.find(text, at as usize, end) {
            count += 1;
            if count.is_multiple_of(4096) && (self.cancelled)() {
                return Vec::new();
            }
            while place + 1 < range.end && self.places[place + 1].0 as usize <= hit {
                place += 1;
            }
            let (start, owner) = self.places[place];
            let index = owner >> 1;
            let dir = &self.names.dirs[index as usize];
            let is_dir = owner & 1 != 0;
            let (first, length) = if is_dir { dir.name } else { dir.files };
            let last = (first + length) as usize;
            // The name of a folder counts as something in the folder above.
            let owner = if is_dir { dir.parent } else { index };
            let state = self.state.get(owner as usize).copied().unwrap_or(0);
            if first != start || hit + self.needle.word.len() > last || state & HERE == 0 {
                at = begin(place + 1).max(hit as u32 + 1);
                continue;
            }
            let (from, to) = if is_dir {
                at = last as u32;
                (first as usize, last)
            } else {
                let from = text[first as usize..hit].iter().rposition(|byte| *byte == END);
                let from = from.map_or(first as usize, |at| first as usize + at + 1);
                let to = text[hit..last].iter().position(|byte| *byte == END);
                let to = to.map_or(last, |length| hit + length);
                at = to as u32;
                (from, to)
            };
            let name = &text[from..to];
            if self.words.len() > 1 && !self.words.iter().all(|word| position(name, word).is_some())
            {
                continue;
            }
            let own = self.state.get(index as usize).copied().unwrap_or(0);
            let rank = rank(name, self.words) + if own & DULL != 0 { 10 } else { 0 };
            let (length, start) = (name.len() as u32, from as u32);
            let hit = Hit { rank, length, folder: index, start, is_dir };
            if limit.is_some_and(|limit| hit >= limit) {
                continue;
            }
            found.push(hit);
            if found.len() >= 4 * self.most.max(64) {
                let (_, worst, _) = found.select_nth_unstable(self.most);
                limit = Some(*worst);
                found.truncate(self.most);
            }
        }
        found
    }
}

/// A word that is looked for in much text, whatever the case of Latin letters there.
struct Needle<'a> {
    /// Lowercase.
    word: &'a [u8],
    /// The first and the last sign, and the bit in which its two forms differ.
    first: (u8, u8),
    last: (u8, u8),
    /// The processor compares 32 signs at once.
    wide: bool,
}

impl<'a> Needle<'a> {
    fn new(word: &'a [u8]) -> Self {
        let forms = |sign: Option<&u8>| {
            let sign = sign.copied().unwrap_or(0);
            (sign, if sign.is_ascii_lowercase() { 0x20 } else { 0 })
        };
        Self {
            word,
            first: forms(word.first()),
            last: forms(word.last()),
            wide: std::arch::is_x86_feature_detected!("avx2"),
        }
    }

    /// The first place from `from` on. The whole word lies before `to`.
    fn find(&self, text: &[u8], from: usize, to: usize) -> Option<usize> {
        let to = to.min(text.len());
        let mut at = from;
        if self.wide && from < to {
            // SAFETY: the processor can do it, as was asked in `new`.
            match unsafe { self.find_wide(&text[..to], from) } {
                Ok(hit) => return Some(hit),
                Err(rest) => at = rest,
            }
        }
        position(text.get(at..to)?, self.word).map(|hit| at + hit)
    }

    /// Where it is, or up to where it is not.
    #[target_feature(enable = "avx2")]
    fn find_wide(&self, text: &[u8], from: usize) -> Result<usize, usize> {
        use std::arch::x86_64::{
            __m256i, _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8,
            _mm256_or_si256, _mm256_set1_epi8,
        };
        const STEP: usize = 32;
        let all = |sign: u8| _mm256_set1_epi8(sign.cast_signed());
        let (first, first_forms) = (all(self.first.0), all(self.first.1));
        let (last, last_forms) = (all(self.last.0), all(self.last.1));
        let further = self.word.len() - 1;
        let mut at = from;
        while at + further + STEP <= text.len() {
            // SAFETY: 32 bytes from `at` and from `at + further` are inside of the text.
            let (one, other) = unsafe {
                let start = text.as_ptr().add(at);
                (
                    _mm256_loadu_si256(start.cast::<__m256i>()),
                    _mm256_loadu_si256(start.add(further).cast::<__m256i>()),
                )
            };
            let one = _mm256_cmpeq_epi8(_mm256_or_si256(one, first_forms), first);
            let other = _mm256_cmpeq_epi8(_mm256_or_si256(other, last_forms), last);
            let mut both = _mm256_movemask_epi8(_mm256_and_si256(one, other)).cast_unsigned();
            while both != 0 {
                let hit = at + both.trailing_zeros() as usize;
                if text[hit..=hit + further].eq_ignore_ascii_case(self.word) {
                    return Ok(hit);
                }
                both &= both - 1;
            }
            at += STEP;
        }
        Err(at)
    }
}

/// Folders of programs, in which people rarely look for something.
fn is_dull(name: &[u8]) -> bool {
    const NAMES: [&str; 9] = [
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
    name.starts_with(b".")
        || name.starts_with(b"$")
        || NAMES.iter().any(|dull| dull.as_bytes().eq_ignore_ascii_case(name))
}

/// Whether it is in a folder that belongs to programs.
pub fn is_of_programs(path: &Path) -> bool {
    let folders = path.parent().into_iter().flat_map(Path::components);
    folders.filter_map(|folder| folder.as_os_str().to_str()).any(|name| is_dull(name.as_bytes()))
}

/// The numbers of NTFS are as good as random already.
#[derive(Default)]
struct NumberHasher(u64);

impl Hasher for NumberHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }

    fn write_u32(&mut self, number: u32) {
        self.write_u64(number.into());
    }

    fn write_u64(&mut self, number: u64) {
        self.0 = (self.0.rotate_left(26) ^ number).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

type Quick = BuildHasherDefault<NumberHasher>;

/// A folder that has to be read: which drive, which position, and its path.
type Job = (usize, u32, String);

/// Jobs that wait, and whether nobody wants them any more.
type Queue = (Mutex<(Vec<Job>, bool)>, Condvar);
type Reading = (usize, u32, Option<Listing>);

/// Threads that read folders and send back what is in them.
struct Readers {
    queue: Arc<Queue>,
    answers: Receiver<Reading>,
    sender: Sender<Reading>,
    threads: usize,
    /// Jobs without an answer yet.
    open: usize,
}

impl Readers {
    fn new() -> Self {
        let (sender, answers) = mpsc::channel();
        Self { queue: Arc::default(), answers, sender, threads: 0, open: 0 }
    }

    fn read(&mut self, jobs: Vec<Job>) {
        const MOST: usize = 8;
        self.open += jobs.len();
        while self.threads < MOST.min(self.open) {
            let (queue, sender) = (Arc::clone(&self.queue), self.sender.clone());
            let thread = std::thread::Builder::new().name("folders".into());
            let started = thread.spawn(move || {
                let mut buffer = buffer();
                while let Some((drive, index, path)) = Self::next(&queue) {
                    let listing = list(&path, &mut buffer).ok();
                    if sender.send((drive, index, listing)).is_err() {
                        break;
                    }
                }
            });
            match started {
                Ok(_) => self.threads += 1,
                Err(error) => {
                    tracing::warn!(%error, "no thread to read folders");
                    break;
                }
            }
        }
        if self.threads == 0 {
            // Then right here.
            let mut buffer = buffer();
            for (drive, index, path) in jobs {
                let _ = self.sender.send((drive, index, list(&path, &mut buffer).ok()));
            }
            return;
        }
        if let Ok(mut queue) = self.queue.0.lock() {
            queue.0.extend(jobs);
        }
        self.queue.1.notify_all();
    }

    fn next(queue: &Queue) -> Option<Job> {
        let mut jobs = queue.0.lock().ok()?;
        loop {
            if jobs.1 {
                return None;
            }
            if let Some(job) = jobs.0.pop() {
                return Some(job);
            }
            jobs = queue.1.wait(jobs).ok()?;
        }
    }
}

impl Drop for Readers {
    fn drop(&mut self) {
        if let Ok(mut queue) = self.queue.0.lock() {
            queue.1 = true;
        }
        self.queue.1.notify_all();
    }
}

/// One drive that has news.
struct News {
    /// Where the journal ends now.
    next: i64,
    /// The folders of this drive by their numbers.
    known: HashMap<u64, u32, Quick>,
    /// Folders that were read again, and what is in them: position and number.
    read: HashSet<u32, Quick>,
    seen: HashSet<(u32, u64), Quick>,
}

/// Finds out what has changed since the names were read. Folders are read by other threads, so
/// that one can go on searching meanwhile.
pub struct CatchUp {
    readers: Readers,
    news: Vec<Option<News>>,
    /// Drives that have to be read from the start.
    pub lost: Vec<String>,
    /// Whether anything has changed at all.
    pub any: bool,
    /// How many folders were read.
    pub folders: usize,
}

impl CatchUp {
    pub fn begin(names: &mut Names) -> Self {
        let mut own = Self {
            readers: Readers::new(),
            news: Vec::new(),
            lost: Vec::new(),
            any: false,
            folders: 0,
        };
        for drive in 0..names.volumes.len() {
            let volume = names.volumes[drive].clone();
            let news = (volume.journal != 0).then(|| {
                let handle = open_volume(&volume.root).ok()?;
                let (id, _) = journal(&handle)?;
                (id == volume.journal).then(|| changes(&handle, id, volume.next)).flatten()
            });
            let Some((changed, next)) = news.flatten() else {
                own.lost.push(volume.root);
                own.news.push(None);
                continue;
            };
            if changed.is_empty() {
                names.volumes[drive].next = next;
                own.news.push(None);
                continue;
            }
            names.prepare();
            let on_drive = |state: &u8| state & HERE != 0 && usize::from(state >> DRIVE) == drive;
            let states = names.map.state.iter().enumerate();
            let known: HashMap<u64, u32, Quick> = states
                .filter(|(_, state)| on_drive(state))
                .map(|(index, _)| (names.dirs[index].id, index as u32))
                .collect();
            // The first folder has a number that never changes.
            const ROOT: u64 = 5;
            let jobs: Vec<Job> = changed
                .iter()
                .filter_map(|id| {
                    let is_root = id & 0xffff_ffff_ffff == ROOT;
                    let index = if is_root { volume.first } else { *known.get(id)? };
                    Some((drive, index, names.path(index as usize)?))
                })
                .collect();
            if jobs.is_empty() {
                names.volumes[drive].next = next;
                own.news.push(None);
                continue;
            }
            own.news.push(Some(News {
                next,
                known,
                read: HashSet::default(),
                seen: HashSet::default(),
            }));
            own.folders += jobs.len();
            own.readers.read(jobs);
        }
        own
    }

    pub fn is_done(&self) -> bool {
        self.readers.open == 0 && self.news.iter().all(Option::is_none)
    }

    /// Takes over what has been read by now, without waiting. Returns whether anything is new.
    pub fn step(&mut self, names: &mut Names) -> bool {
        let mut new = false;
        while let Ok((drive, index, listing)) = self.readers.answers.try_recv() {
            self.take(names, drive, index, listing);
            new = true;
        }
        self.close(names);
        new
    }

    /// Waits for everything.
    pub fn finish(&mut self, names: &mut Names) {
        while self.readers.open > 0
            && let Ok((drive, index, listing)) = self.readers.answers.recv()
        {
            self.take(names, drive, index, listing);
        }
        self.close(names);
    }

    fn take(&mut self, names: &mut Names, drive: usize, index: u32, listing: Option<Listing>) {
        self.readers.open -= 1;
        self.any = true;
        let Some(news) = self.news.get_mut(drive).and_then(Option::as_mut) else { return };
        let Some(listing) = listing else {
            // It is gone, or no longer for us. Whether it is there is up to the folder above.
            names.dirs[index as usize].files = (0, 0);
            return;
        };
        news.read.insert(index);
        names.set_files(index, &listing.files);
        let mut jobs: Vec<Job> = Vec::new();
        for (name, id) in listing.dirs {
            news.seen.insert((index, id));
            match news.known.get(&id) {
                // It was here, or came from elsewhere, with everything inside.
                Some(&child) => {
                    if names.part(names.dirs[child as usize].name) != name.as_slice() {
                        names.set_name(child, &name);
                    }
                    names.dirs[child as usize].parent = index;
                }
                None => {
                    let child = names.dirs.len() as u32;
                    names.dirs.push(Dir { parent: index, id, name: (0, 0), files: (0, 0) });
                    names.map.state.push(0);
                    names.set_name(child, &name);
                    news.known.insert(id, child);
                    if let Some(path) = names.path(child as usize) {
                        jobs.push((drive, child, path));
                    }
                }
            }
        }
        names.map.state.clear();
        self.folders += jobs.len();
        self.readers.read(jobs);
    }

    /// Everything of a drive has been read: what no folder has any more is gone.
    fn close(&mut self, names: &mut Names) {
        if self.readers.open == 0 {
            for (drive, news) in self.news.iter_mut().enumerate() {
                let Some(news) = news.take() else { continue };
                for dir in &mut names.dirs {
                    if news.read.contains(&dir.parent) && !news.seen.contains(&(dir.parent, dir.id))
                    {
                        dir.parent = GONE;
                    }
                }
                names.volumes[drive].next = news.next;
                names.map.state.clear();
            }
        }
        if names.map.ready && names.map.state.len() != names.dirs.len() {
            names.map.state = names.states();
        }
    }
}

/// Older than this, drives without a journal are read again.
const STALE: Duration = Duration::from_secs(24 * 60 * 60);
/// So long after it was read, a drive whose journal has run over is read again. It happens when
/// very much is written.
const SOON: Duration = Duration::from_secs(10 * 60);
/// What has changed is written down after this time, or if finding it out was much work.
const KEEP: Duration = Duration::from_secs(6 * 60 * 60);
const MUCH: usize = 300;

/// The names while someone is searching.
pub struct Finder {
    file: PathBuf,
    names: Option<Names>,
    catch_up: Option<CatchUp>,
    /// Reading the drives was asked for already.
    asked: bool,
}

impl Finder {
    pub fn new(file: PathBuf) -> Self {
        Self { file, names: None, catch_up: None, asked: false }
    }

    /// The names as far as they are known, or `None` as long as the drives have not been read.
    /// Never waits for a drive other than for the file itself.
    pub fn names(&mut self) -> Option<&Names> {
        if self.names.is_none() {
            self.names = Names::load(&self.file).ok().filter(|names| !names.is_empty());
            match &mut self.names {
                Some(names) => names.prepare(),
                None => self.ask(),
            }
        }
        self.names.as_ref()
    }

    /// Begins to find out what has changed. [`Self::step`] takes it over, bit by bit.
    pub fn look(&mut self) {
        if self.catch_up.is_none()
            && let Some(names) = &mut self.names
        {
            self.catch_up = Some(CatchUp::begin(names));
        }
    }

    pub fn is_busy(&self) -> bool {
        self.catch_up.is_some()
    }

    /// Whether the names have changed since the last time.
    pub fn step(&mut self) -> bool {
        let (Some(names), Some(catch_up)) = (&mut self.names, &mut self.catch_up) else {
            return false;
        };
        let new = catch_up.step(names);
        if catch_up.is_done() {
            self.settle();
        }
        new
    }

    /// Everything that has changed is known: whether it is worth writing down, or whether a drive
    /// has to be read again. Another process does that, so that nobody waits for it here.
    fn settle(&mut self) {
        let (Some(names), Some(catch_up)) = (&self.names, self.catch_up.take()) else { return };
        let age = std::fs::metadata(&self.file).and_then(|facts| facts.modified()).ok();
        let age = age.and_then(|time| time.elapsed().ok()).unwrap_or(STALE);
        let present = drives();
        let old = names.volumes.iter().any(|volume| {
            let allowed = if volume.journal == 0 { STALE } else { SOON };
            catch_up.lost.contains(&volume.root) && present.contains(&volume.root) && age >= allowed
        });
        let new = present.iter().any(|root| !names.volumes.iter().any(|v| v.root == *root));
        let much = catch_up.any && (age > KEEP || catch_up.folders > MUCH);
        if old || new || much || names.old || names.waste() > 0.4 {
            self.ask();
        }
    }

    /// Gives the memory back.
    pub fn forget(&mut self) {
        self.names = None;
        self.catch_up = None;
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

/// The facts of many files, read by several threads, since each may be a trip to the drive.
pub struct FactsOf {
    answers: Receiver<(usize, Option<std::fs::Metadata>)>,
    stop: Arc<AtomicBool>,
}

impl FactsOf {
    /// They come in any order, with their position in the list.
    pub fn read(paths: Vec<PathBuf>) -> Self {
        const THREADS: usize = 12;
        /// For so few no other thread is worth it.
        const FEW: usize = 8;
        let (sender, answers) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let work = Arc::new((paths, AtomicUsize::new(0), Arc::clone(&stop)));
        let run = |work: &(Vec<PathBuf>, AtomicUsize, Arc<AtomicBool>), sender: &Sender<_>| {
            while !work.2.load(Ordering::Relaxed) {
                let index = work.1.fetch_add(1, Ordering::Relaxed);
                let Some(path) = work.0.get(index) else { break };
                if sender.send((index, std::fs::symlink_metadata(path).ok())).is_err() {
                    break;
                }
            }
        };
        for _ in 0..work.0.len().div_ceil(FEW).min(THREADS) {
            let (work, sender) = (Arc::clone(&work), sender.clone());
            let thread = std::thread::Builder::new().name("facts".into());
            if thread.spawn(move || run(&work, &sender)).is_err() {
                break;
            }
        }
        Self { answers, stop }
    }

    /// The next one, `Err(true)` if there will be no more, or `Err(false)` if it takes too long.
    pub fn next(&self, wait: Duration) -> Result<(usize, Option<std::fs::Metadata>), bool> {
        let end = |error| error == mpsc::RecvTimeoutError::Disconnected;
        self.answers.recv_timeout(wait).map_err(end)
    }
}

impl Drop for FactsOf {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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
    let all = names.old;
    // There is something to search in meanwhile.
    let quiet = !names.is_empty();
    let (lost, _) = names.update();
    let present = drives();
    let roots = names.volumes.iter().map(|volume| volume.root.clone());
    let gone: Vec<String> = roots.filter(|root| !present.contains(root)).collect();
    names = names.compact(&gone);
    // Quick ones first.
    let mut wanted: Vec<(bool, String)> = present
        .into_iter()
        .filter(|root| {
            all || lost.contains(root) || !names.volumes.iter().any(|volume| volume.root == *root)
        })
        .map(|root| (has_heads(&root), root))
        .collect();
    wanted.sort();
    // Not written as long as something is missing that nobody would notice later.
    if !all {
        names.save(file)?;
    }
    let mut left = wanted.len();
    for (_, root) in wanted {
        let start = Instant::now();
        // What was known until now is in the file and can be searched in the meantime.
        names.read_drives(std::slice::from_ref(&root), quiet);
        left -= 1;
        if !all || left == 0 {
            names.save(file)?;
        }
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
        let mut names =
            Crawl::run(vec![(first, path.clone(), path.clone().into_bytes())], 0, 3, true);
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
        assert!(Names::parse(bytes[..bytes.len() - 1].to_vec()).is_none());
        assert!(Names::parse(b"something else".to_vec()).is_none());
        let old = Names::parse([OLD_MAGIC, &bytes[8..]].concat()).unwrap();
        assert!(old.old && old == names, "what an older version has written still helps");
        let compact = names.compact(&[]);
        assert_eq!(compact.len(), names.len());
        assert_eq!(found(&compact, &["budget"]), found(&names, &["budget"]));
        assert!(names.compact(&["C:\\".into()]).is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// As if the journal had said that these folders have changed.
    fn catch_up(names: &mut Names, changed: &[&str]) -> CatchUp {
        names.prepare();
        let known = (0..names.dirs.len()).map(|index| (names.dirs[index].id, index as u32));
        let news = News {
            next: 7,
            known: known.collect(),
            read: HashSet::default(),
            seen: HashSet::default(),
        };
        let mut catch_up = CatchUp {
            readers: Readers::new(),
            news: vec![Some(news)],
            lost: Vec::new(),
            any: false,
            folders: 0,
        };
        let paths =
            (0..names.dirs.len()).filter_map(|index| Some((0, index as u32, names.path(index)?)));
        let ends = |path: &str| changed.iter().any(|name| path.ends_with(name));
        catch_up.readers.read(paths.filter(|(_, _, path)| ends(path)).collect());
        catch_up
    }

    #[test]
    fn what_has_changed_is_taken_over() {
        let folder = sandbox("news");
        let mut names = crawl(&folder);
        std::fs::rename(folder.join("Budget.xlsx"), folder.join(r"deep\Budget 2027.xlsx")).unwrap();
        std::fs::rename(folder.join(r"deep\er"), folder.join("moved")).unwrap();
        std::fs::remove_dir_all(folder.join("node_modules")).unwrap();
        std::fs::create_dir_all(folder.join(r"new\newer")).unwrap();
        std::fs::write(folder.join(r"new\newer\budget 3.txt"), "x").unwrap();
        let top = folder.file_name().unwrap().to_str().unwrap();
        let mut news = catch_up(&mut names, &[top, "deep"]);
        assert!(!news.is_done());
        while !news.is_done() {
            news.step(&mut names);
            assert!(names.map.state.len() == names.dirs.len(), "one can always search");
            std::thread::yield_now();
        }
        assert!(news.any && news.lost.is_empty() && names.volumes[0].next == 7);
        let all = ["BUDGET.pdf", "budget 3.txt", "Budget 2027.xlsx", "my budget 2.txt"];
        assert_eq!(found(&names, &["budget"]), all);
        assert_eq!(found(&names, &["er"]), ["newer"], "the old name is gone");
        assert_eq!(found(&names, &["move"]), ["moved"]);
        // The quick way knows the same as one that is made from the start, and still has the
        // places of what is out of date.
        let (fresh, places) = (names.make_map(), &names.map.places);
        assert_eq!(fresh.state, names.map.state);
        assert!(places.is_sorted() && fresh.places.iter().all(|place| places.contains(place)));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_folder_that_is_gone_takes_everything_with_it() {
        let folder = sandbox("gone");
        let mut names = crawl(&folder);
        std::fs::remove_dir_all(folder.join("deep")).unwrap();
        let top = folder.file_name().unwrap().to_str().unwrap();
        // In any order: the folder itself is among those that have changed.
        catch_up(&mut names, &[top, "deep", "er"]).finish(&mut names);
        assert_eq!(found(&names, &["budget"]), ["Budget.xlsx", "my budget 2.txt", "budget.js"]);
        assert!(found(&names, &["deep"]).is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_best_of_many_and_all_threads_agree() {
        // Enough text for several threads.
        let mut names = Names::default();
        let mut dir = |parent: u32, name: &str, files: &str| {
            let (name, files) = (names.add_text(name.as_bytes()), names.add_text(files.as_bytes()));
            names.dirs.push(Dir { parent, id: 0, name, files });
        };
        dir(NONE, "C:", "");
        for folder in 0..6000 {
            let files: String = (0..30).map(|n| format!("some file {folder}-{n}.dat\n")).collect();
            let special = if folder % 1000 == 999 { "Needle.txt\nmy needle.txt\n" } else { "" };
            dir(0, &format!("folder {folder}"), &(files + special));
        }
        assert!(names.text.len() > 3 << 20);
        names.volumes.push(Volume { root: "C:\\".into(), journal: 0, next: 0, first: 0 });
        let find = |names: &Names, words: &[&str], most| names.find(words, None, most, &|| false);
        let all = find(&names, &["needle"], 50);
        assert_eq!(all.len(), 12);
        assert!(all[..6].iter().all(|hit| hit.path.ends_with("Needle.txt")));
        assert_eq!(find(&names, &["needle"], 3).len(), 3);
        assert_eq!(find(&names, &["file", "5999-29"], 9).len(), 1, "the last one");
        // Far more than are wanted: still the shortest.
        let best = find(&names, &["file"], 10);
        assert!(
            best.iter()
                .all(|hit| hit.path.as_os_str().len() == r"C:\folder 1\some file 1-1.dat".len())
        );
        names.prepare();
        assert_eq!(find(&names, &["file"], 10), best, "prepared or not");
    }

    #[test]
    fn many_signs_at_once_find_the_same() {
        let mut state = 7u32;
        let mut random = |below: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) % below
        };
        let text: Vec<u8> = (0..4000).map(|_| b"aAbB\n-"[random(6) as usize]).collect();
        for word in ["a", "ab", "b-a", "abba", "-", "bbabab", "a-b-a-b-a-b-a-b", "zz"] {
            let needle = Needle::new(word.as_bytes());
            for _ in 0..300 {
                let (from, length) = (random(4000) as usize, random(90) as usize);
                let to = (from + length).min(text.len());
                let one = position(&text[from..to], word.as_bytes()).map(|at| from + at);
                assert_eq!(needle.find(&text, from, to), one, "{word} in {from}..{to}");
            }
        }
    }

    #[test]
    fn facts_of_all_files() {
        let folder = sandbox("facts");
        let names = ["Budget.xlsx", "not there", "node_modules", "my budget 2.txt"];
        let facts = FactsOf::read(names.iter().map(|name| folder.join(name)).collect());
        let mut found = [None; 4];
        while let Ok((index, facts)) = facts.next(Duration::from_secs(9)) {
            found[index] = facts.map(|facts| facts.is_dir());
        }
        assert_eq!(found, [Some(false), None, Some(true), Some(false)]);
        assert_eq!(FactsOf::read(Vec::new()).next(Duration::from_secs(9)).err(), Some(true));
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
