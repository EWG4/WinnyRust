//! Copies and moves files with several threads. It asks with our own windows: about names that are
//! there already, a full disk, and what does not work. Links, and places that need administrator
//! rights, are left to Windows, which then shows nothing.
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
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use rs_system::names::{self, has_heads};
use windows::{
    Win32::{
        Foundation::{
            E_ACCESSDENIED, ERROR_REQUEST_ABORTED, ERROR_SHARING_VIOLATION, ERROR_USER_MAPPED_FILE,
            HANDLE,
        },
        Storage::FileSystem::{
            COPY_FILE_FAIL_IF_EXISTS, COPYPROGRESSROUTINE_PROGRESS, CopyFileExW,
            CreateDirectoryExW, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAGS_AND_ATTRIBUTES, GetDiskFreeSpaceExW, LPPROGRESS_ROUTINE_CALLBACK_REASON,
            MOVE_FILE_FLAGS, MOVEFILE_REPLACE_EXISTING, MoveFileExW, PROGRESS_CANCEL,
            PROGRESS_CONTINUE, SetFileAttributesW,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::FSCTL_GET_RETRIEVAL_POINTERS,
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        },
    },
    core::{HSTRING, PCWSTR},
};

use crate::{
    cards::{About, Answer, Asks, Look, Question},
    entry::{self, date_text, size_text},
    places,
};

/// Files from this size on are copied by fewer threads.
const LARGE: u64 = 16 << 20;
/// Files below this size are finished before anybody could see how far they are.
const TINY: u64 = 1 << 20;
/// So many files of one folder are given to a thread at once.
const PORTION: usize = 32;
/// The most files that are read ahead from a drive with heads.
const BATCH: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    Copy,
    Move,
    Recycle,
    Delete,
    Restore,
}

const NOT_YET: u32 = u32::MAX;

/// What is seen from outside while it runs.
#[derive(Debug)]
pub struct Progress {
    pub work: Work,
    pub to: PathBuf,
    pub files: AtomicUsize,
    pub bytes: AtomicU64,
    pub files_done: AtomicUsize,
    pub bytes_done: AtomicU64,
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
    /// The user has to decide something first, and how long that took, in milliseconds.
    pub asking: AtomicBool,
    waited: AtomicU64,
    /// How far Windows is with its part, in thousandths. [`NOT_YET`] if it has none.
    pub windows: AtomicU32,
    pub finished: AtomicBool,
    pub started: Instant,
    /// What to tell in the end.
    pub problem: Mutex<Option<String>>,
}

impl Progress {
    pub fn new(work: Work, to: PathBuf) -> Self {
        Self {
            work,
            to,
            files: AtomicUsize::new(0),
            bytes: AtomicU64::new(0),
            files_done: AtomicUsize::new(0),
            bytes_done: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            asking: AtomicBool::new(false),
            waited: AtomicU64::new(0),
            windows: AtomicU32::new(NOT_YET),
            finished: AtomicBool::new(false),
            started: Instant::now(),
            problem: Mutex::new(None),
        }
    }

    /// From 0 to 1. Many small files count as well as a few large ones.
    pub fn share(&self) -> f32 {
        /// Opening and closing a file takes as long as writing this many bytes.
        const FILE: u64 = 256 << 10;
        let windows = self.windows.load(Relaxed);
        if windows != NOT_YET {
            return (windows as f32 / 1000.0).clamp(0.0, 1.0);
        }
        let weight = |bytes: u64, files: usize| (bytes + files as u64 * FILE) as f32;
        let all = weight(self.bytes.load(Relaxed), self.files.load(Relaxed));
        let done = weight(self.bytes_done.load(Relaxed), self.files_done.load(Relaxed));
        (done / all.max(1.0)).clamp(0.0, 1.0)
    }

    fn moving(&self) -> bool {
        self.work == Work::Move
    }

    /// Since it began, without the time in which it waited for an answer.
    pub fn working(&self) -> Duration {
        self.started.elapsed().saturating_sub(Duration::from_millis(self.waited.load(Relaxed)))
    }

    /// Asks the user. The card that shows how far it is knows about it.
    pub fn ask(&self, asker: &dyn Asks, question: &Question) -> Answer {
        let since = Instant::now();
        self.asking.store(true, Relaxed);
        let answer = asker.ask(question);
        self.waited.fetch_add(since.elapsed().as_millis() as u64, Relaxed);
        self.asking.store(false, Relaxed);
        answer
    }

    /// Waits while it is paused. Returns whether to go on.
    pub fn go_on(&self) -> bool {
        while self.paused.load(Relaxed) && !self.cancelled.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        !self.cancelled.load(Relaxed)
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// From where to where, for each item that is complete or at least begun, and that can be taken
    /// back: not what was mixed with something that was there.
    pub done: Vec<(PathBuf, PathBuf)>,
    /// For Windows.
    pub left: Vec<Left>,
}

/// Something that only Windows can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub from: PathBuf,
    pub to: PathBuf,
    /// The user wants it in the place of what is there.
    pub replace: bool,
    /// The user has agreed to use administrator rights.
    pub admin: bool,
}

#[derive(Debug, Clone)]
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
    /// Takes the place of what is there.
    replace: bool,
    /// Only its name in the folder has to change.
    rename: bool,
    /// What is left is to remove the original.
    copied: bool,
}

struct Item {
    from: PathBuf,
    to: PathBuf,
    /// Something with this name was there before.
    existed: bool,
    /// Folders, each before those inside of it.
    folders: Vec<(PathBuf, PathBuf)>,
}

impl File {
    fn new(from: PathBuf, to: PathBuf, size: u64, item: usize, folder: usize) -> Self {
        Self { from, to, size, item, folder, id: 0, replace: false, rename: false, copied: false }
    }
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
    /// `wanted`: whether to look into it at all.
    fn run(items: &[Item], wanted: &[bool], threads: usize, progress: &'a Progress) -> Self {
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
        for (index, item) in items.iter().enumerate().filter(|(index, _)| wanted[*index]) {
            let (from, to) = (item.from.clone(), item.to.clone());
            match std::fs::symlink_metadata(&item.from) {
                Ok(facts) if is_link(&facts) => scan.refused[index].store(true, Relaxed),
                Ok(facts) if facts.is_dir() => {
                    waiting.push(Folder { from, to, item: index, depth: 0 });
                }
                Ok(facts) => {
                    let folder = scan.count.fetch_add(1, Relaxed);
                    let file = File::new(from, to, facts.len(), index, folder);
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
                let file = File::new(from, to, entry.size, item, number);
                files.push(File { id: entry.id, ..file });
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
fn copy_file(file: &File, to: &Path, progress: &Progress) -> windows::core::Result<()> {
    let mut watch = Watch { progress, counted: 0 };
    let (from, to) = (wide(&file.from), wide(to));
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
    let name = PathBuf::from(std::ffi::OsString::from_wide(&long(path)));
    std::fs::remove_file(&name).or_else(|error| {
        let denied = error.kind() == std::io::ErrorKind::PermissionDenied;
        if denied && allow_writing(path) { std::fs::remove_file(&name) } else { Err(error) }
    })
}

/// Changes the name, or the folder on the same drive.
fn rename(from: &Path, to: &Path, replace: bool) -> windows::core::Result<()> {
    let flags = if replace { MOVEFILE_REPLACE_EXISTING } else { MOVE_FILE_FLAGS(0) };
    let (old, new) = (wide(from), wide(to));
    // SAFETY: the strings outlive the call.
    let go = || unsafe { MoveFileExW(&old, PCWSTR(new.as_ptr()), flags) };
    go().or_else(|error| {
        if replace && error.code() == E_ACCESSDENIED && allow_writing(to) {
            go()
        } else {
            Err(error)
        }
    })
}

/// Takes "read-only" away from a file. `false` if that was not it.
fn allow_writing(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    let Ok(facts) = std::fs::symlink_metadata(path) else { return false };
    let attributes = facts.file_attributes();
    if attributes & FILE_ATTRIBUTE_READONLY.0 == 0 {
        return false;
    }
    let attributes = FILE_FLAGS_AND_ATTRIBUTES(attributes & !FILE_ATTRIBUTE_READONLY.0);
    // SAFETY: the string outlives the call.
    unsafe { SetFileAttributesW(&wide(path), attributes) }.is_ok()
}

/// In the place of what is there, which stays until the new one is complete.
fn copy_over(file: &File, progress: &Progress) -> windows::core::Result<()> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Relaxed);
    let name = format!("~rs-copy-{}-{number}.tmp", std::process::id());
    let waiting = file.to.with_file_name(name);
    copy_file(file, &waiting, progress)?;
    // What cannot be written to cannot be removed either.
    rename(&waiting, &file.to, true).inspect_err(|_| {
        let _ = remove_file(&waiting);
        progress.bytes_done.fetch_sub(file.size, Relaxed);
    })
}

/// "report.docx - Copy.docx" and so on, as Windows calls it.
pub fn copy_name(path: &Path) -> PathBuf {
    let folder = path.parent().unwrap_or(path);
    let (stem, extension) = split_name(path);
    entry::free_name(folder, &format!("{stem} - Copy"), &extension)
}

/// "report (2).docx"
fn name_beside(path: &Path) -> PathBuf {
    let (stem, extension) = split_name(path);
    entry::free_name(path.parent().unwrap_or(path), &stem, &extension)
}

fn split_name(path: &Path) -> (String, String) {
    let text =
        |part: Option<&std::ffi::OsStr>| part.unwrap_or_default().to_string_lossy().into_owned();
    if path.is_dir() || path.extension().is_none() {
        return (text(path.file_name()), String::new());
    }
    (text(path.file_stem()), format!(".{}", text(path.extension())))
}

fn lower(path: &Path) -> PathBuf {
    path.as_os_str().to_string_lossy().to_lowercase().into()
}

fn quoted(path: &Path) -> String {
    format!("\u{201c}{}\u{201d}", path.file_name().unwrap_or(path.as_os_str()).display())
}

/// What to do with a file whose name is there already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clash {
    Replace,
    Both,
    Skip,
    Stop,
}

fn ask_about_name(
    file: &File,
    others: usize,
    progress: &Progress,
    asker: &dyn Asks,
) -> (Clash, bool) {
    use std::os::windows::fs::MetadataExt;
    let facts = |path: &Path| {
        let facts = std::fs::symlink_metadata(path).ok();
        facts.map_or((0, 0), |facts| (facts.file_size(), facts.last_write_time()))
    };
    let (new, old) = (facts(&file.from), facts(&file.to));
    let about = |path: &Path, title: &str, mine: (u64, u64), other: (u64, u64)| {
        let mut detail = format!("{}   {}", size_text(mine.0), date_text(mine.1));
        // Copies to a stick are up to two seconds off.
        if mine.1 > other.1 + 20_000_000 {
            detail += "   newer";
        }
        if mine.0 > other.0 {
            detail += "   larger";
        }
        About { path: path.into(), title: title.into(), detail }
    };
    let is_folder = file.to.is_dir();
    let folder = file.to.parent().map(places::folder_name).unwrap_or_default();
    let all = [
        ("Replace", Look::Main, Clash::Replace),
        ("Keep both", Look::Plain, Clash::Both),
        ("Skip", Look::Plain, Clash::Skip),
        ("Stop", Look::Plain, Clash::Stop),
    ];
    let choices = &all[usize::from(is_folder)..];
    let mine = if progress.moving() { "The one you move" } else { "The one you copy" };
    let question = Question {
        glyph: '\u{E8C8}',
        title: format!("{} is already there", quoted(&file.to)),
        text: if is_folder {
            format!("{folder} has a folder with the same name.")
        } else {
            format!("{folder} has a file with the same name.")
        },
        files: vec![
            about(&file.from, mine, new, old),
            about(&file.to, "The one that is there", old, new),
        ],
        rest: match others {
            0 => None,
            1 => Some("The same for the other one".into()),
            count => Some(format!("The same for the other {count}")),
        },
        choices: choices.iter().map(|(words, look, _)| ((*words).to_owned(), *look)).collect(),
    };
    let Answer { choice, rest } = progress.ask(asker, &question);
    (choices.get(choice).map_or(Clash::Stop, |(.., clash)| *clash), rest)
}

/// Asks about every file whose name is there already. `false` if nothing should be done at all.
fn settle_names(
    files: &mut Vec<File>,
    items: &mut [Item],
    progress: &Progress,
    asker: &dyn Asks,
) -> bool {
    let is_there = |file: &File| std::fs::symlink_metadata(&file.to).is_ok();
    let clashing: Vec<usize> = (0..files.len())
        .filter(|&index| items[files[index].item].existed && is_there(&files[index]))
        .collect();
    let mut for_all = None;
    let mut skipped = HashSet::new();
    for (turn, &index) in clashing.iter().enumerate() {
        let file = &mut files[index];
        let clash = for_all.unwrap_or_else(|| {
            let (clash, rest) = ask_about_name(file, clashing.len() - turn - 1, progress, asker);
            for_all = rest.then_some(clash);
            clash
        });
        match clash {
            Clash::Replace if !file.to.is_dir() => file.replace = true,
            Clash::Replace | Clash::Both => {
                file.to = name_beside(&file.to);
                let item = &mut items[file.item];
                if item.from == file.from {
                    (item.to, item.existed) = (file.to.clone(), false);
                }
            }
            Clash::Skip => _ = skipped.insert(index),
            Clash::Stop => {
                progress.cancelled.store(true, Relaxed);
                return false;
            }
        }
    }
    let mut index = 0;
    files.retain(|_| {
        index += 1;
        !skipped.contains(&(index - 1))
    });
    true
}

/// `false` if the user does not want to go on.
fn has_room(to: &Path, needed: u64, progress: &Progress, asker: &dyn Asks) -> bool {
    while let Some(free) = free_space(to).filter(|free| *free < needed) {
        let drive = root_of(to);
        let question = Question {
            glyph: '\u{EDA2}',
            title: format!("Not enough room on {}", drive.trim_end_matches('\\')),
            text: format!("It takes {}, and {} are free.", size_text(needed), size_text(free)),
            files: Vec::new(),
            rest: None,
            choices: vec![
                ("Look again".into(), Look::Main),
                ("Try anyway".into(), Look::Plain),
                ("Cancel".into(), Look::Plain),
            ],
        };
        match progress.ask(asker, &question).choice {
            0 => {}
            1 => return true,
            _ => return false,
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    Retry,
    /// With administrator rights.
    Admin,
    Skip,
}

pub fn is_denied(error: &windows::core::Error) -> bool {
    use windows::Win32::UI::Shell::{
        COPYENGINE_E_ACCESS_DENIED_DEST, COPYENGINE_E_ACCESS_DENIED_SRC,
        COPYENGINE_E_REQUIRES_ELEVATION,
    };
    [
        E_ACCESSDENIED,
        COPYENGINE_E_ACCESS_DENIED_DEST,
        COPYENGINE_E_ACCESS_DENIED_SRC,
        COPYENGINE_E_REQUIRES_ELEVATION,
    ]
    .contains(&error.code())
}

fn reason(error: &windows::core::Error) -> String {
    use windows::Win32::UI::Shell::{
        COPYENGINE_E_SHARING_VIOLATION_DEST, COPYENGINE_E_SHARING_VIOLATION_SRC,
    };
    let busy = [
        ERROR_SHARING_VIOLATION.to_hresult(),
        ERROR_USER_MAPPED_FILE.to_hresult(),
        COPYENGINE_E_SHARING_VIOLATION_DEST,
        COPYENGINE_E_SHARING_VIOLATION_SRC,
    ];
    if busy.contains(&error.code()) {
        return "Another program has it open.".into();
    }
    if is_denied(error) {
        return "Windows does not allow it, or another program uses it.".into();
    }
    let words = error.message();
    let words = words.trim();
    if words.is_empty() { format!("Error {:#010x}.", error.code().0) } else { words.into() }
}

/// Something did not work. What now?
pub fn ask_about_trouble(
    failed: &[(PathBuf, windows::core::Error)],
    progress: &Progress,
    asker: &dyn Asks,
) -> Trouble {
    let Some((path, error)) = failed.first() else { return Trouble::Skip };
    let done = match progress.work {
        Work::Copy => "copied",
        Work::Move => "moved",
        Work::Recycle | Work::Delete => "deleted",
        Work::Restore => "put back",
    };
    let (title, text) = match failed.len() {
        1 => (format!("{} could not be {done}", quoted(path)), reason(error)),
        count => (
            format!("{count} files could not be {done}"),
            format!("{}: {}", quoted(path), reason(error)),
        ),
    };
    let mut choices = vec![(("Try again", Look::Main), Trouble::Retry)];
    if failed.iter().any(|(_, error)| is_denied(error)) {
        choices.push((("As administrator", Look::Plain), Trouble::Admin));
    }
    choices.push((("Skip", Look::Plain), Trouble::Skip));
    let question = Question {
        glyph: '\u{E7BA}',
        title,
        text,
        files: Vec::new(),
        rest: None,
        choices: choices.iter().map(|((words, look), _)| ((*words).to_owned(), *look)).collect(),
    };
    let choice = progress.ask(asker, &question).choice;
    choices.get(choice).map_or(Trouble::Skip, |(_, trouble)| *trouble)
}

fn tell(progress: &Progress, text: String) {
    if let Ok(mut problem) = progress.problem.lock() {
        *problem = Some(text);
    }
}

/// Copies or moves each of `plan` from the first place to the second one.
pub fn run(plan: Vec<(PathBuf, PathBuf)>, progress: &Progress, asker: &dyn Asks) -> Outcome {
    let mut outcome = Outcome::default();
    let moving = progress.moving();
    let left = |from: &Path, to: &Path| Left {
        from: from.into(),
        to: to.into(),
        replace: false,
        admin: false,
    };
    let mut known: Vec<Item> = Vec::new();
    // Those of which only the name has to change.
    let mut files = Vec::new();
    let mut inner = Vec::new();
    for (from, mut to) in plan {
        if !from.is_absolute() {
            outcome.left.push(left(&from, &to));
            continue;
        }
        // Another spelling of the same name is no clash.
        let same = lower(&from) == lower(&to);
        if from == to || (!same && lower(&to).starts_with(lower(&from))) {
            if from != to {
                tell(progress, format!("{} cannot go into itself", quoted(&from)));
            }
            continue;
        }
        let there = std::fs::symlink_metadata(&to).ok().filter(|_| !same);
        // A folder in the place of a file is nothing that anybody wants.
        if there.as_ref().is_some_and(|facts| !facts.is_dir()) && from.is_dir() {
            to = name_beside(&to);
        }
        let existed = there.is_some() && std::fs::symlink_metadata(&to).is_ok();
        let here = moving && root_of(&from) == root_of(&to);
        let whole = here && !(existed && from.is_dir());
        if whole {
            let file = File::new(from.clone(), to.clone(), 0, known.len(), known.len());
            files.push(File { rename: true, ..file });
        }
        inner.push(!whole);
        known.push(Item { from, to, existed, folders: Vec::new() });
    }
    progress.files.fetch_add(files.len(), Relaxed);
    let Some(first) = known.first() else { return outcome };
    let target = first.to.parent().unwrap_or(&first.to).to_owned();
    let (slow_from, slow_to) = (is_slow(&root_of(&first.from)), is_slow(&root_of(&target)));
    let threads = std::thread::available_parallelism().map_or(8, |count| count.get().clamp(8, 12));
    let scan = Scan::run(&known, &inner, if slow_from { 2 } else { threads }, progress);
    let mut refused: HashSet<usize> =
        (0..known.len()).filter(|index| scan.refused[*index].load(Relaxed)).collect();
    files.extend(scan.files.into_inner().unwrap_or_default());
    let mut folders = scan.folders.into_inner().unwrap_or_default();
    files.retain(|file| !refused.contains(&file.item));
    folders.retain(|folder| !refused.contains(&folder.item));
    for file in &mut files {
        file.rename |= moving && root_of(&file.from) == root_of(&file.to);
    }
    if !settle_names(&mut files, &mut known, progress, asker) {
        return outcome;
    }
    let count = |files: &[File]| {
        progress.files.store(files.len(), Relaxed);
        progress.bytes.store(files.iter().map(|file| file.size).sum(), Relaxed);
    };
    count(&files);
    let needed = files.iter().filter(|file| !file.rename).map(|file| file.size).sum();
    if !has_room(&target, needed, progress, asker) {
        progress.cancelled.store(true, Relaxed);
        return outcome;
    }
    // Where the first folder cannot be made, administrator rights are needed.
    folders.sort_by_key(|folder| folder.depth);
    let wrong: Vec<Mutex<Option<windows::core::Error>>> =
        known.iter().map(|_| Mutex::new(None)).collect();
    let is_wrong = |item: usize| wrong[item].lock().is_ok_and(|error| error.is_some());
    let made = Mutex::new(HashSet::new());
    for level in folders.chunk_by(|one, other| one.depth == other.depth) {
        share(threads, level.len(), progress, |index| {
            let Folder { from, to, item, .. } = &level[index];
            if is_wrong(*item) || (known[*item].existed && to.is_dir()) {
                return;
            }
            match make_folder(from, to) {
                Ok(()) => _ = made.lock().map(|mut made| made.insert(to.clone())),
                Err(error) => _ = wrong[*item].lock().map(|mut wrong| *wrong = Some(error)),
            }
        });
    }
    let made = made.into_inner().unwrap_or_default();
    for folder in folders {
        known[folder.item].folders.push((folder.from, folder.to));
    }
    for (index, error) in wrong.into_iter().enumerate() {
        let Some(error) = error.into_inner().ok().flatten() else { continue };
        let item = &known[index];
        let ours = item.folders.iter().rev().filter(|(_, to)| made.contains(to));
        ours.for_each(|(_, to)| _ = std::fs::remove_dir(to));
        refused.insert(index);
        tracing::info!(%error, "left to Windows");
        let mut rest = left(&item.from, &item.to);
        if is_denied(&error) {
            let failed = [(item.from.clone(), error)];
            match ask_about_trouble(&failed, progress, asker) {
                // Windows tries once more by itself.
                Trouble::Retry => {}
                Trouble::Admin => rest.admin = true,
                Trouble::Skip => continue,
            }
        }
        outcome.left.push(rest);
    }
    files.retain(|file| !refused.contains(&file.item));
    count(&files);
    let failed: Mutex<Vec<(File, windows::core::Error)>> = Mutex::default();
    let transfer = |file: &File| {
        let copied = if file.copied {
            Ok(())
        } else if file.rename {
            let renamed = rename(&file.from, &file.to, file.replace);
            renamed.inspect(|()| _ = progress.bytes_done.fetch_add(file.size, Relaxed))
        } else if file.replace {
            copy_over(file, progress)
        } else {
            copy_file(file, &file.to, progress)
        };
        let arrived = copied.is_ok();
        let result = copied.and_then(|()| {
            if moving && !file.rename {
                remove_file(&file.from)?;
            }
            Ok(())
        });
        match result {
            Ok(()) => _ = progress.files_done.fetch_add(1, Relaxed),
            Err(error) if error.code() == ERROR_REQUEST_ABORTED.to_hresult() => {}
            Err(error) => {
                if let Ok(mut failed) = failed.lock() {
                    failed.push((File { copied: arrived, ..file.clone() }, error));
                }
            }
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
    let (large, mut small): (Vec<File>, Vec<File>) =
        files.into_iter().partition(|file| file.size >= LARGE && !file.rename);
    if slow_from && !small.iter().all(|file| file.rename) {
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
    loop {
        let troubled = failed.lock().map(|mut failed| std::mem::take(&mut *failed));
        let troubled = troubled.unwrap_or_default();
        if troubled.is_empty() || progress.cancelled.load(Relaxed) {
            break;
        }
        let (again, told): (Vec<File>, Vec<_>) =
            troubled.into_iter().map(|(file, error)| (file.clone(), (file.from, error))).unzip();
        match ask_about_trouble(&told, progress, asker) {
            Trouble::Retry => transfer_all(&again),
            Trouble::Admin => {
                let with_rights = |File { from, to, replace, .. }| Left {
                    from,
                    to,
                    // One that is there by now is ours.
                    replace,
                    admin: true,
                };
                outcome.left.extend(again.into_iter().map(with_rights));
                break;
            }
            Trouble::Skip => break,
        }
    }
    for (index, item) in known.into_iter().enumerate() {
        if scan.refused[index].load(Relaxed) {
            outcome.left.push(left(&item.from, &item.to));
            continue;
        }
        if refused.contains(&index) {
            continue;
        }
        if moving {
            // Only those that are empty now.
            item.folders.iter().rev().for_each(|(from, _)| _ = std::fs::remove_dir(from));
        }
        if !item.existed && item.to.exists() {
            outcome.done.push((item.from, item.to));
        }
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

    fn plan(items: &[PathBuf], to: &Path) -> Vec<(PathBuf, PathBuf)> {
        items.iter().map(|item| (item.clone(), to.join(item.file_name().unwrap()))).collect()
    }

    fn nobody(question: &Question) -> Answer {
        panic!("nobody should be asked: {question:?}")
    }

    /// Answers with the words on the button, one after the other.
    struct Says(Mutex<Vec<&'static str>>);

    impl Says {
        fn new(words: &[&'static str]) -> Self {
            Self(Mutex::new(words.iter().rev().copied().collect()))
        }
    }

    impl Asks for Says {
        fn ask(&self, question: &Question) -> Answer {
            let words = self.0.lock().unwrap().pop().expect("one question too many");
            let (words, rest) = words.strip_suffix(" all").map_or((words, false), |w| (w, true));
            let choice = question.choices.iter().position(|(known, _)| known == words);
            Answer { choice: choice.unwrap_or_else(|| panic!("{words} in {question:?}")), rest }
        }
    }

    impl Drop for Says {
        fn drop(&mut self) {
            assert!(self.0.lock().unwrap().is_empty(), "too few questions");
        }
    }

    fn copy(items: &[PathBuf], to: &Path) -> (Progress, Outcome) {
        let progress = Progress::new(Work::Copy, to.into());
        let outcome = run(plan(items, to), &progress, &nobody);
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

    /// The same name with another content in `to`.
    fn clash(name: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let (from, to) = sandbox(name);
        let there = to.join("one صورة.txt");
        std::fs::write(&there, "precious").unwrap();
        (from.join("one صورة.txt"), to, there, from)
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_name_that_is_there_is_asked_about() {
        let (file, to, there, from) = clash("clash");
        let go = |answer, work| {
            let progress = Progress::new(work, to.clone());
            run(plan(std::slice::from_ref(&file), &to), &progress, &Says::new(&[answer]))
        };
        assert!(go("Skip", Work::Copy).done.is_empty());
        assert!(go("Stop", Work::Copy).done.is_empty());
        assert_eq!(read(&there), "precious");
        let second = to.join("one صورة (2).txt");
        assert_eq!(go("Keep both", Work::Copy).done, [(file.clone(), second.clone())]);
        assert_eq!((read(&there), read(&second)), ("precious".into(), "one".into()));
        // What was replaced cannot be taken back, so nothing is claimed. Also a protected one.
        let mut rights = std::fs::metadata(&there).unwrap().permissions();
        rights.set_readonly(true);
        std::fs::set_permissions(&there, rights).unwrap();
        assert!(go("Replace", Work::Copy).done.is_empty());
        assert_eq!((read(&there), read(&file)), ("one".into(), "one".into()));
        std::fs::write(&there, "again").unwrap();
        go("Replace", Work::Move);
        assert!(read(&there) == "one" && !file.exists());
        let rest = std::fs::read_dir(&to).unwrap().count();
        assert_eq!(rest, 2, "nothing half done is left behind");
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    #[test]
    fn folders_with_the_same_name_become_one() {
        let (from, to) = sandbox("merge");
        std::fs::create_dir_all(to.join(r"tree\deep")).unwrap();
        for (name, text) in [("1.txt", "old"), ("2.txt", "old"), ("mine.txt", "mine")] {
            std::fs::write(to.join(r"tree\deep").join(name), text).unwrap();
        }
        let progress = Progress::new(Work::Copy, to.clone());
        let items = [from.join("tree")];
        let outcome = run(plan(&items, &to), &progress, &Says::new(&["Replace", "Skip"]));
        assert!(outcome.done.is_empty(), "to take it back would remove what was there");
        let text = |name: &str| read(&to.join(r"tree\deep").join(name));
        let mut both = [text("1.txt"), text("2.txt")];
        both.sort();
        assert!(both[0].starts_with("file") && both[1] == "old", "{both:?}");
        assert_eq!((text("mine.txt"), text("30.txt")), ("mine".into(), "file 30".into()));
        // One answer for all, and what is skipped stays where it was.
        let progress = Progress::new(Work::Move, to.clone());
        run(plan(&items, &to), &progress, &Says::new(&["Skip all"]));
        assert_eq!(std::fs::read_dir(from.join(r"tree\deep")).unwrap().count(), 40);
        assert!(!from.join(r"tree\deep\empty").exists());
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    #[test]
    fn trouble_is_asked_about() {
        use std::os::windows::fs::OpenOptionsExt;
        let (from, to) = sandbox("trouble");
        let file = from.join("one صورة.txt");
        // Nobody else may read it.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        let progress = Progress::new(Work::Copy, to.clone());
        let held = Mutex::new(Some(held));
        let asked = AtomicUsize::new(0);
        let free = |question: &Question| {
            asked.fetch_add(1, Relaxed);
            assert!(question.text.contains("open"), "{question:?}");
            held.lock().unwrap().take();
            Answer { choice: 0, rest: false }
        };
        let outcome = run(plan(std::slice::from_ref(&file), &to), &progress, &free);
        assert_eq!((asked.load(Relaxed), outcome.done.len()), (1, 1));
        // Into itself, and something that is not there.
        let tree = from.join("tree");
        let into = [(tree.clone(), tree.join(r"deep\tree"))];
        let outcome = run(into.to_vec(), &progress, &nobody);
        assert!(outcome.done.is_empty() && progress.problem.lock().unwrap().is_some());
        let (_, outcome) = copy(&[from.join("missing")], &to);
        assert_eq!(outcome.left.len(), 1);
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    #[test]
    fn moving_and_stopping() {
        let (from, to) = sandbox("move");
        let progress = Progress::new(Work::Move, to.clone());
        let outcome = run(plan(&[from.join("tree")], &to), &progress, &nobody);
        assert_eq!(outcome.done, [(from.join("tree"), to.join("tree"))]);
        assert!(!from.join("tree").exists() && to.join(r"tree\deep\39.txt").exists());
        // Stopped before the first file: nothing is lost, and nothing is claimed.
        let progress = Progress::new(Work::Copy, from.clone());
        progress.cancelled.store(true, Relaxed);
        run(plan(&[to.join("tree")], &from), &progress, &nobody);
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
        let left: Vec<&PathBuf> = outcome.left.iter().map(|left| &left.from).collect();
        assert_eq!(left, [&items[0]]);
        assert_eq!(outcome.done.len(), 1, "the others are copied all the same");
        assert!(!to.join("tree").exists());
        std::fs::remove_dir(from.join(r"tree\deep\up")).unwrap();
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
    }

    fn file(from: PathBuf, folder: usize) -> File {
        File::new(from, PathBuf::new(), 1, 0, folder)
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
        let progress = Progress::new(Work::Copy, to);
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
