//! Copies and moves files with several threads. Everything that needs a question is left to
//! Windows: names that exist already, places that need administrator rights, links, a full disk.
//!
//! The content itself is moved by `CopyFileExW`: opening, reading and writing by hand is not
//! faster, and programs that check files, such as Defender, know that call and need not look at
//! the same content twice. What makes the difference is the order of the work:
//!
//! - Several threads in the same folder wait for each other, since only one at a time can add a
//!   name to it. So they begin in different folders.
//! - A drive with heads needs some 10 ms to get from one file to the next. So the files of a batch
//!   are first opened, which tells where their content is, then read in the order in which they
//!   lie on the disk, and only then copied, from memory.

use std::{
    collections::HashSet,
    ffi::c_void,
    ops::Range,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use rs_system::names::{self, has_heads};
use windows::{
    Win32::{
        Foundation::{ERROR_REQUEST_ABORTED, HANDLE},
        Storage::FileSystem::{
            COPY_FILE_FAIL_IF_EXISTS, COPYPROGRESSROUTINE_PROGRESS, CopyFileExW,
            CreateDirectoryExW, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAGS_AND_ATTRIBUTES, GetDiskFreeSpaceExW, LPPROGRESS_ROUTINE_CALLBACK_REASON,
            MOVE_FILE_FLAGS, MoveFileExW, PROGRESS_CANCEL, PROGRESS_CONTINUE, SetFileAttributesW,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::FSCTL_GET_RETRIEVAL_POINTERS,
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        },
    },
    core::{HSTRING, PCWSTR},
};

/// Files from this size on are copied by fewer threads.
const LARGE: u64 = 16 << 20;
/// Files below this size are finished before anybody could see how far they are.
const TINY: u64 = 1 << 20;
/// So many files of one folder are given to a thread at once.
const PORTION: usize = 32;
/// The most files that are read ahead from a drive with heads.
const BATCH: usize = 2048;
/// Without anyone who shows the progress, only this much is done here.
const SMALL_JOB: (usize, u64) = (400, 256 << 20);

/// What is seen from outside while it runs.
#[derive(Debug)]
pub struct Progress {
    pub moving: bool,
    pub to: PathBuf,
    pub files: AtomicUsize,
    pub bytes: AtomicU64,
    pub files_done: AtomicUsize,
    pub bytes_done: AtomicU64,
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
    /// Windows has taken over, with a window of its own.
    pub elsewhere: AtomicBool,
    pub finished: AtomicBool,
    pub started: Instant,
    /// What to tell in the end.
    pub problem: Mutex<Option<String>>,
}

impl Progress {
    pub fn new(moving: bool, to: PathBuf) -> Self {
        Self {
            moving,
            to,
            files: AtomicUsize::new(0),
            bytes: AtomicU64::new(0),
            files_done: AtomicUsize::new(0),
            bytes_done: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            elsewhere: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            started: Instant::now(),
            problem: Mutex::new(None),
        }
    }

    /// From 0 to 1. Many small files count as well as a few large ones.
    pub fn share(&self) -> f32 {
        /// Opening and closing a file takes as long as writing this many bytes.
        const FILE: u64 = 256 << 10;
        let weight = |bytes: u64, files: usize| (bytes + files as u64 * FILE) as f32;
        let all = weight(self.bytes.load(Relaxed), self.files.load(Relaxed));
        let done = weight(self.bytes_done.load(Relaxed), self.files_done.load(Relaxed));
        (done / all.max(1.0)).clamp(0.0, 1.0)
    }

    /// Waits while it is paused. Returns whether to go on.
    fn go_on(&self) -> bool {
        while self.paused.load(Relaxed) && !self.cancelled.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        !self.cancelled.load(Relaxed)
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// From where to where, for each item that is complete or at least begun.
    pub done: Vec<(PathBuf, PathBuf)>,
    /// For Windows.
    pub left: Vec<PathBuf>,
}

struct File {
    from: PathBuf,
    to: PathBuf,
    size: u64,
    /// Which item it belongs to.
    item: usize,
    /// Which folder it is in, among all that are copied.
    folder: usize,
    /// Its number on the drive, or 0.
    id: u64,
}

struct Item {
    from: PathBuf,
    to: PathBuf,
    /// Folders, each before those inside of it.
    folders: Vec<(PathBuf, PathBuf)>,
}

fn is_link(facts: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    facts.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

/// A folder that has to be read.
struct Folder {
    from: PathBuf,
    to: PathBuf,
    item: usize,
    depth: usize,
}

/// Everything in the items, read by several threads.
struct Scan<'a> {
    progress: &'a Progress,
    /// Folders that wait, and how many are being read.
    waiting: Mutex<(Vec<Folder>, usize)>,
    news: Condvar,
    files: Mutex<Vec<File>>,
    folders: Mutex<Vec<Folder>>,
    count: AtomicUsize,
    /// Items with something in them that is better left to Windows.
    refused: Vec<AtomicBool>,
}

impl<'a> Scan<'a> {
    fn run(items: &[Item], threads: usize, progress: &'a Progress) -> Self {
        let scan = Self {
            progress,
            waiting: Mutex::default(),
            news: Condvar::new(),
            files: Mutex::default(),
            folders: Mutex::default(),
            count: AtomicUsize::new(0),
            refused: items.iter().map(|_| AtomicBool::new(false)).collect(),
        };
        let mut waiting = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let (from, to) = (item.from.clone(), item.to.clone());
            match std::fs::symlink_metadata(&item.from) {
                Ok(facts) if is_link(&facts) => scan.refused[index].store(true, Relaxed),
                Ok(facts) if facts.is_dir() => {
                    waiting.push(Folder { from, to, item: index, depth: 0 });
                }
                Ok(facts) => {
                    let folder = scan.count.fetch_add(1, Relaxed);
                    let file = File { from, to, size: facts.len(), item: index, folder, id: 0 };
                    scan.add(vec![file]);
                }
                Err(_) => scan.refused[index].store(true, Relaxed),
            }
        }
        if !waiting.is_empty() {
            if let Ok(mut place) = scan.waiting.lock() {
                place.0 = waiting;
            }
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    scope.spawn(|| scan.work());
                }
            });
        }
        scan
    }

    fn add(&self, found: Vec<File>) {
        self.progress.files.fetch_add(found.len(), Relaxed);
        self.progress.bytes.fetch_add(found.iter().map(|file| file.size).sum(), Relaxed);
        if let Ok(mut files) = self.files.lock() {
            files.extend(found);
        }
    }

    fn next(&self) -> Option<Folder> {
        let mut waiting = self.waiting.lock().ok()?;
        loop {
            if self.progress.cancelled.load(Relaxed) {
                self.news.notify_all();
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

    fn work(&self) {
        let mut buffer = names::buffer();
        while let Some(folder) = self.next() {
            let mut more = Vec::new();
            if !self.refused[folder.item].load(Relaxed)
                && self.read(&folder, &mut buffer, &mut more).is_none()
            {
                self.refused[folder.item].store(true, Relaxed);
            }
            if let Ok(mut folders) = self.folders.lock() {
                folders.push(folder);
            }
            if let Ok(mut waiting) = self.waiting.lock() {
                waiting.0.append(&mut more);
                waiting.1 -= 1;
            }
            self.news.notify_all();
        }
    }

    /// `None` if there is a link in it, or it cannot be read.
    fn read(&self, folder: &Folder, buffer: &mut [u64], more: &mut Vec<Folder>) -> Option<()> {
        let number = self.count.fetch_add(1, Relaxed);
        let mut files = Vec::new();
        let mut links = false;
        let path = long(&folder.from);
        names::read_folder(&String::from_utf16_lossy(&path), buffer, &mut |entry| {
            let name = std::ffi::OsString::from_wide(entry.name);
            let (from, to) = (folder.from.join(&name), folder.to.join(&name));
            let item = folder.item;
            if entry.is_link() {
                links = true;
            } else if entry.is_dir() {
                more.push(Folder { from, to, item, depth: folder.depth + 1 });
            } else {
                files.push(File { from, to, size: entry.size, item, folder: number, id: entry.id });
            }
        })
        .ok()?;
        self.add(files);
        (!links).then_some(())
    }
}

/// The path in the form that may be longer than 260 letters, if it has to be. Without the zero.
fn long(path: &Path) -> Vec<u16> {
    /// A folder needs room for the name of a file in it.
    const SHORT: usize = 240;
    let text: Vec<u16> = path.as_os_str().encode_wide().collect();
    let start = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    if text.len() < SHORT || text.starts_with(&start(r"\\?\")) {
        text
    } else if text.starts_with(&start(r"\\")) {
        [start(r"\\?\UNC\"), text[2..].to_vec()].concat()
    } else {
        [start(r"\\?\"), text].concat()
    }
}

fn wide(path: &Path) -> HSTRING {
    HSTRING::from_wide(&long(path))
}

fn root_of(path: &Path) -> String {
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Prefix(prefix)) => {
            prefix.as_os_str().to_string_lossy().to_uppercase() + "\\"
        }
        _ => String::new(),
    }
}

fn free_space(folder: &Path) -> Option<u64> {
    let mut free = 0;
    // SAFETY: the string and the out-pointer outlive the call.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Over a network waiting takes the time, not a head.
fn is_slow(root: &str) -> bool {
    !root.starts_with(r"\\") && has_heads(root)
}

/// Runs `work` for the numbers below `count`, one after the other, on several threads.
fn share(threads: usize, count: usize, progress: &Progress, work: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    let run = || {
        while progress.go_on() {
            let index = next.fetch_add(1, Relaxed);
            if index >= count {
                break;
            }
            work(index);
        }
    };
    if threads.min(count) < 2 {
        return run();
    }
    std::thread::scope(|scope| {
        for _ in 0..threads.min(count) {
            scope.spawn(run);
        }
    });
}

/// Portions of files that are in the same folder, first one of each folder, then the second ones.
fn portions(files: &[File]) -> Vec<Range<usize>> {
    let mut portions: Vec<(usize, Range<usize>)> = Vec::new();
    let mut start = 0;
    while start < files.len() {
        let folder = files[start].folder;
        let end = start + files[start..].iter().take_while(|file| file.folder == folder).count();
        let parts = (start..end).step_by(PORTION).map(|from| from..(from + PORTION).min(end));
        portions.extend(parts.enumerate());
        start = end;
    }
    portions.sort_by_key(|(turn, range)| (*turn, range.start));
    portions.into_iter().map(|(_, range)| range).collect()
}

/// Where the content of a file begins on the disk. 0 if it is next to its name, or unknown:
/// Windows does not tell everybody about its own drive.
fn place(file: &std::fs::File) -> i64 {
    let start = 0i64;
    // How many pieces, where the first one starts in the file, where it ends, where it is.
    let mut answer = [0i64; 4];
    let mut returned = 0;
    // SAFETY: both buffers come with their real sizes and outlive the call, and the file is open.
    let result = unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            FSCTL_GET_RETRIEVAL_POINTERS,
            Some((&raw const start).cast()),
            size_of_val(&start) as u32,
            Some(answer.as_mut_ptr().cast()),
            size_of_val(&answer) as u32,
            Some(&mut returned),
            None,
        )
    };
    // It is an error that there are more pieces, but the first one is there.
    let known = result.is_ok() || returned as usize == size_of_val(&answer);
    if known { answer[3].max(0) } else { 0 }
}

/// How much may be read ahead: a part of the memory that nobody uses.
fn room() -> u64 {
    let mut memory =
        MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the structure has its size set and outlives the call.
    let known = unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok();
    let free = if known { memory.ullAvailPhys } else { 0 };
    (free / 8).clamp(16 << 20, 256 << 20)
}

/// Reads files in the order in which they lie on the disk, so that Windows has them in memory.
/// Whatever goes wrong here is noticed when they are copied.
fn read_ahead(files: &[File], progress: &Progress) {
    /// The drive itself puts so many requests into a good order.
    const TOGETHER: usize = 8;
    const PIECE: usize = 256 << 10;
    let open: Mutex<Vec<(i64, usize, std::fs::File)>> = Mutex::default();
    share(TOGETHER, files.len(), progress, |index| {
        if let Ok(file) = std::fs::File::open(&files[index].from) {
            let place = place(&file);
            if let Ok(mut open) = open.lock() {
                open.push((place, index, file));
            }
        }
    });
    let mut open = open.into_inner().unwrap_or_default();
    // In the order of their numbers if nothing better is known, which is often the same.
    open.sort_unstable_by_key(|(place, index, _)| (*place, *index));
    share(TOGETHER, open.len(), progress, |index| {
        use std::io::Read;
        let mut file = &open[index].2;
        let mut piece = vec![0u8; PIECE];
        while progress.go_on() && file.read(&mut piece).is_ok_and(|length| length == PIECE) {}
    });
}

struct Watch<'a> {
    progress: &'a Progress,
    counted: u64,
}

/// Counts, waits and stops.
unsafe extern "system" fn on_progress(
    _: i64,
    transferred: i64,
    _: i64,
    _: i64,
    _: u32,
    _: LPPROGRESS_ROUTINE_CALLBACK_REASON,
    _: HANDLE,
    _: HANDLE,
    data: *const c_void,
) -> COPYPROGRESSROUTINE_PROGRESS {
    // SAFETY: `copy_file` passes its own `Watch`, which outlives the copy and is used by nobody
    // else meanwhile.
    let watch = unsafe { &mut *data.cast_mut().cast::<Watch<'_>>() };
    let transferred = transferred.max(0) as u64;
    watch.progress.bytes_done.fetch_add(transferred.saturating_sub(watch.counted), Relaxed);
    watch.counted = watch.counted.max(transferred);
    if watch.progress.go_on() { PROGRESS_CONTINUE } else { PROGRESS_CANCEL }
}

/// With all streams, attributes and times. Never over something that is there.
fn copy_file(file: &File, progress: &Progress) -> windows::core::Result<()> {
    let mut watch = Watch { progress, counted: 0 };
    let (from, to) = (wide(&file.from), wide(&file.to));
    let tiny = file.size < TINY;
    // SAFETY: the strings and `watch` outlive the call, which waits until everything is copied.
    let result = unsafe {
        CopyFileExW(
            &from,
            &to,
            if tiny { None } else { Some(on_progress) },
            Some((&raw mut watch).cast()),
            None,
            COPY_FILE_FAIL_IF_EXISTS,
        )
    };
    // What was not reported, or was for nothing.
    let counted = watch.counted;
    if result.is_ok() {
        progress.bytes_done.fetch_add(file.size.saturating_sub(counted), Relaxed);
        // Further streams are not in the size of a file.
        progress.bytes_done.fetch_sub(counted.saturating_sub(file.size), Relaxed);
        progress.files_done.fetch_add(1, Relaxed);
    } else {
        progress.bytes_done.fetch_sub(counted, Relaxed);
    }
    result
}

fn make_folder(from: &Path, to: &Path) -> windows::core::Result<()> {
    // SAFETY: the strings outlive the call.
    unsafe { CreateDirectoryExW(&wide(from), &wide(to), None) }
}

/// Without asking. Only for what has just been copied.
fn remove_file(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path).or_else(|error| {
        if error.kind() != std::io::ErrorKind::PermissionDenied {
            return Err(error);
        }
        use std::os::windows::fs::MetadataExt;
        let attributes = std::fs::symlink_metadata(path)?.file_attributes();
        if attributes & FILE_ATTRIBUTE_READONLY.0 == 0 {
            return Err(error);
        }
        let attributes = FILE_FLAGS_AND_ATTRIBUTES(attributes & !FILE_ATTRIBUTE_READONLY.0);
        // SAFETY: the string outlives the call.
        unsafe { SetFileAttributesW(&HSTRING::from(path), attributes) }?;
        std::fs::remove_file(path)
    })
}

/// Whether we may do it at all: a plain item, and nothing with its name there.
fn fits(from: &Path, to: &Path) -> Option<PathBuf> {
    let target = to.join(from.file_name()?);
    let plain = from.is_absolute() && !to.starts_with(from);
    (plain && std::fs::symlink_metadata(&target).is_err()).then_some(target)
}

/// `watched`: somebody shows the progress. If not, long work is for Windows, which does.
pub fn run(items: &[PathBuf], to: &Path, progress: &Progress, watched: bool) -> Outcome {
    let mut outcome = Outcome::default();
    let mut rest = Vec::new();
    for from in items {
        match fits(from, to) {
            Some(target) => rest.push((from.clone(), target)),
            None => outcome.left.push(from.clone()),
        }
    }
    if progress.moving {
        // On the same drive only the entry in the folder changes.
        let here = root_of(to);
        rest.retain(|(from, target)| {
            if root_of(from) != here {
                return true;
            }
            let flags = MOVE_FILE_FLAGS(0);
            let (old, new) = (wide(from), wide(target));
            // SAFETY: the strings outlive the call.
            match unsafe { MoveFileExW(&old, PCWSTR(new.as_ptr()), flags) } {
                Ok(()) => outcome.done.push((from.clone(), target.clone())),
                Err(_) => outcome.left.push(from.clone()),
            }
            false
        });
    }
    let from = rest.first().map_or_else(String::new, |(from, _)| root_of(from));
    let (slow_from, slow_to) = (is_slow(&from), is_slow(&root_of(to)));
    let threads = std::thread::available_parallelism().map_or(8, |count| count.get().clamp(8, 12));
    let mut known: Vec<Item> =
        rest.into_iter().map(|(from, to)| Item { from, to, folders: Vec::new() }).collect();
    let scan = Scan::run(&known, if slow_from { 2 } else { threads }, progress);
    let mut refused: HashSet<usize> =
        (0..known.len()).filter(|index| scan.refused[*index].load(Relaxed)).collect();
    let mut files = scan.files.into_inner().unwrap_or_default();
    let mut folders = scan.folders.into_inner().unwrap_or_default();
    if !refused.is_empty() {
        files.retain(|file| !refused.contains(&file.item));
        folders.retain(|folder| !refused.contains(&folder.item));
    }
    let count = |files: &[File]| {
        progress.files.store(files.len(), Relaxed);
        progress.bytes.store(files.iter().map(|file| file.size).sum(), Relaxed);
        progress.bytes.load(Relaxed)
    };
    let bytes = count(&files);
    let too_much = !watched && (files.len() > SMALL_JOB.0 || bytes > SMALL_JOB.1);
    if too_much || free_space(to).is_some_and(|free| free < bytes) {
        outcome.left.extend(known.into_iter().map(|item| item.from));
        return outcome;
    }
    // Where the first folder cannot be made, administrator rights are needed.
    folders.sort_by_key(|folder| folder.depth);
    let wrong: Vec<AtomicBool> = known.iter().map(|_| AtomicBool::new(false)).collect();
    for level in folders.chunk_by(|one, other| one.depth == other.depth) {
        share(threads, level.len(), progress, |index| {
            let Folder { from, to, item, .. } = &level[index];
            if !wrong[*item].load(Relaxed)
                && let Err(error) = make_folder(from, to)
            {
                tracing::info!(%error, "left to Windows");
                wrong[*item].store(true, Relaxed);
            }
        });
    }
    for folder in folders {
        known[folder.item].folders.push((folder.from, folder.to));
    }
    for (index, item) in known.iter().enumerate().filter(|(index, _)| wrong[*index].load(Relaxed)) {
        item.folders.iter().rev().for_each(|(_, to)| _ = std::fs::remove_dir(to));
        refused.insert(index);
    }
    files.retain(|file| !refused.contains(&file.item));
    count(&files);
    let failed = Mutex::new(Vec::new());
    let (large, mut small): (Vec<File>, Vec<File>) =
        files.into_iter().partition(|file| file.size >= LARGE);
    let transfer = |file: &File| {
        let result = copy_file(file, progress).and_then(|()| {
            if progress.moving {
                remove_file(&file.from)?;
            }
            Ok(())
        });
        if let Err(error) = result
            && error.code() != ERROR_REQUEST_ABORTED.to_hresult()
            && let Ok(mut failed) = failed.lock()
        {
            failed.push((file.item, file.from.clone(), error));
        }
    };
    let transfer_all = |files: &[File]| {
        let portions = portions(files);
        share(threads, portions.len(), progress, |index| {
            for file in &files[portions[index].clone()] {
                if !progress.go_on() {
                    break;
                }
                transfer(file);
            }
        });
    };
    if slow_from {
        small.sort_by_key(|file| file.id);
        let room = room();
        let mut rest = small.as_mut_slice();
        while !rest.is_empty() && progress.go_on() {
            let mut bytes = 0;
            let fits = rest.iter().take(BATCH).take_while(|file| {
                bytes += file.size;
                bytes <= room
            });
            let fits = fits.count().max(1);
            let (batch, later) = std::mem::take(&mut rest).split_at_mut(fits);
            read_ahead(batch, progress);
            batch.sort_by_key(|file| file.folder);
            transfer_all(batch);
            rest = later;
        }
    } else {
        small.sort_by_key(|file| file.folder);
        transfer_all(&small);
    }
    let few = if slow_from || slow_to { 1 } else { 2 };
    share(few, large.len(), progress, |index| transfer(&large[index]));
    let failed = failed.into_inner().unwrap_or_default();
    for (index, item) in known.into_iter().enumerate() {
        let is_file = item.folders.is_empty();
        // A single file that could not be copied is asked about by Windows, with the reason.
        let nothing = is_file && failed.iter().any(|(owner, ..)| *owner == index);
        if refused.contains(&index) || (nothing && !item.to.exists()) {
            outcome.left.push(item.from);
            continue;
        }
        if progress.moving {
            // Only those that are empty now.
            item.folders.iter().rev().for_each(|(from, _)| _ = std::fs::remove_dir(from));
        }
        if item.to.exists() {
            outcome.done.push((item.from, item.to));
        }
    }
    let told: Vec<_> = failed.iter().filter(|(_, path, _)| !outcome.left.contains(path)).collect();
    if let [(_, path, error), ..] = told.as_slice()
        && let Ok(mut problem) = progress.problem.lock()
    {
        let what = if progress.moving { "Not moved" } else { "Not copied" };
        let name = path.file_name().unwrap_or_default().display();
        let more = match told.len() {
            1 => String::new(),
            count => format!(", and {} more", count - 1),
        };
        *problem = Some(format!("{what}: {name}{more}. {}", error.message().trim()));
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(name: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("rs-transfer-{name}-{}", std::process::id()));
        let (from, to) = (base.join("from"), base.join("to"));
        std::fs::create_dir_all(from.join(r"tree\deep\empty")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        for index in 0..40 {
            let text = format!("file {index}");
            std::fs::write(from.join(format!(r"tree\deep\{index}.txt")), text).unwrap();
        }
        std::fs::write(from.join("one صورة.txt"), "one").unwrap();
        (from, to)
    }

    fn copy(items: &[PathBuf], to: &Path) -> (Progress, Outcome) {
        let progress = Progress::new(false, to.into());
        let outcome = run(items, to, &progress, true);
        (progress, outcome)
    }

    #[test]
    fn a_tree_arrives_whole() {
        let (from, to) = sandbox("tree");
        std::fs::write(from.join(r"tree\deep\7.txt:stream"), "hidden").unwrap();
        let items = [from.join("tree"), from.join("one صورة.txt")];
        let (progress, outcome) = copy(&items, &to);
        assert!(outcome.left.is_empty() && outcome.done.len() == 2);
        assert!(to.join(r"tree\deep\empty").is_dir());
        for index in 0..40 {
            let text = std::fs::read_to_string(to.join(format!(r"tree\deep\{index}.txt")));
            assert_eq!(text.unwrap(), format!("file {index}"));
        }
        let stream = std::fs::read_to_string(to.join(r"tree\deep\7.txt:stream"));
        assert_eq!(stream.unwrap(), "hidden");
        let time = |folder: &Path| {
            std::fs::metadata(folder.join("one صورة.txt")).unwrap().modified().unwrap()
        };
        assert_eq!(time(&from), time(&to));
        assert_eq!((progress.files_done.load(Relaxed), progress.share()), (41, 1.0));
        assert_eq!(progress.bytes.load(Relaxed), progress.bytes_done.load(Relaxed));
        assert!(from.join(r"tree\deep\3.txt").exists(), "a copy leaves the original");
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    #[test]
    fn questions_are_left_to_windows() {
        let (from, to) = sandbox("left");
        std::fs::write(to.join("one صورة.txt"), "precious").unwrap();
        let items = [from.join("one صورة.txt"), from.join("missing")];
        let (_, outcome) = copy(&items, &to);
        assert_eq!(outcome.left, items);
        assert_eq!(std::fs::read_to_string(to.join("one صورة.txt")).unwrap(), "precious");
        // Into itself.
        let tree = from.join("tree");
        let (_, outcome) = copy(std::slice::from_ref(&tree), &tree.join("deep"));
        assert_eq!(outcome.left, [tree]);
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    #[test]
    fn moving_and_stopping() {
        let (from, to) = sandbox("move");
        let progress = Progress::new(true, to.clone());
        let outcome = run(&[from.join("tree")], &to, &progress, true);
        assert_eq!(outcome.done, [(from.join("tree"), to.join("tree"))]);
        assert!(!from.join("tree").exists() && to.join(r"tree\deep\39.txt").exists());
        // Stopped before the first file: nothing is lost, and nothing is claimed.
        let progress = Progress::new(false, from.clone());
        progress.cancelled.store(true, Relaxed);
        run(&[to.join("tree")], &from, &progress, true);
        assert_eq!(progress.files_done.load(Relaxed), 0);
        assert!(to.join(r"tree\deep\39.txt").exists());
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    #[test]
    fn paths_may_be_long() {
        let (from, to) = sandbox("long");
        let deep =
            (0..4).fold(from.join("tree"), |path, _| path.join("a long name ".repeat(6) + "x"));
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("last.txt"), "far down").unwrap();
        assert!(deep.as_os_str().len() > 300);
        let (progress, outcome) = copy(&[from.join("tree")], &to);
        assert!(outcome.left.is_empty() && progress.problem.lock().unwrap().is_none());
        let there = to.join(deep.strip_prefix(&from).unwrap()).join("last.txt");
        assert_eq!(std::fs::read_to_string(there).unwrap(), "far down");
        let text = |path: &str| String::from_utf16_lossy(&long(Path::new(path)));
        let name = "n".repeat(250);
        assert_eq!(text(r"C:\short"), r"C:\short");
        assert_eq!(text(&format!(r"C:\{name}")), format!(r"\\?\C:\{name}"));
        assert_eq!(text(&format!(r"\\server\{name}")), format!(r"\\?\UNC\server\{name}"));
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_tree_with_a_link_is_left_to_windows() {
        let (from, to) = sandbox("link");
        // Not followed: it leads back up.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([from.join(r"tree\deep\up"), from.clone()])
            .output();
        assert!(made.unwrap().status.success());
        let items = [from.join("tree"), from.join("one صورة.txt")];
        let (_, outcome) = copy(&items, &to);
        assert_eq!(outcome.left, items[..1]);
        assert_eq!(outcome.done.len(), 1, "the others are copied all the same");
        assert!(!to.join("tree").exists());
        std::fs::remove_dir(from.join(r"tree\deep\up")).unwrap();
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    fn file(from: PathBuf, folder: usize) -> File {
        File { from, to: PathBuf::new(), size: 1, item: 0, folder, id: 0 }
    }

    #[test]
    fn threads_begin_in_different_folders() {
        let files = |count: usize, folder| (0..count).map(move |_| file(PathBuf::new(), folder));
        let files: Vec<File> = files(70, 3).chain(files(1, 5)).chain(files(40, 9)).collect();
        let order = portions(&files);
        assert_eq!(order, [0..32, 70..71, 71..103, 32..64, 103..111, 64..70]);
        assert!(portions(&[]).is_empty());
    }

    #[test]
    fn reading_ahead_changes_nothing() {
        let (from, to) = sandbox("ahead");
        std::fs::write(from.join("large"), vec![7u8; 700_000]).unwrap();
        let mut files = vec![file(from.join("missing"), 0), file(from.join("large"), 0)];
        files.extend((0..40).map(|n| file(from.join(format!(r"tree\deep\{n}.txt")), 1)));
        let progress = Progress::new(false, to);
        read_ahead(&files, &progress);
        assert_eq!((progress.files_done.load(Relaxed), progress.bytes_done.load(Relaxed)), (0, 0));
        let large = std::fs::File::open(from.join("large")).unwrap();
        assert!(place(&large) >= 0);
        assert!((16 << 20..=256 << 20).contains(&room()));
        drop(large);
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_read_only_original_can_go() {
        let (from, _) = sandbox("readonly");
        let file = from.join("one صورة.txt");
        let mut rights = std::fs::metadata(&file).unwrap().permissions();
        rights.set_readonly(true);
        std::fs::set_permissions(&file, rights).unwrap();
        remove_file(&file).unwrap();
        assert!(!file.exists());
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }
}
