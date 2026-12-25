//! Copies and moves files with several threads. Everything that needs a question is left to
//! Windows: names that exist already, places that need administrator rights, links, a full disk.

use std::{
    collections::HashSet,
    ffi::c_void,
    path::{Component, Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use rs_system::names::has_heads;
use windows::{
    Win32::{
        Foundation::{ERROR_REQUEST_ABORTED, HANDLE},
        Storage::FileSystem::{
            COPY_FILE_FAIL_IF_EXISTS, COPYPROGRESSROUTINE_PROGRESS, CopyFileExW,
            CreateDirectoryExW, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAGS_AND_ATTRIBUTES, GetDiskFreeSpaceExW, LPPROGRESS_ROUTINE_CALLBACK_REASON,
            MOVE_FILE_FLAGS, MoveFileExW, PROGRESS_CANCEL, PROGRESS_CONTINUE, SetFileAttributesW,
        },
    },
    core::{HSTRING, PCWSTR},
};

/// Files from this size on are copied by fewer threads.
const LARGE: u64 = 16 << 20;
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

/// Everything in `item`. `None` if there is something in it that is better left to Windows.
fn scan(item: Item, index: usize, files: &mut Vec<File>, progress: &Progress) -> Option<Item> {
    let mut item = item;
    let facts = std::fs::symlink_metadata(&item.from).ok()?;
    if is_link(&facts) {
        return None;
    }
    if !facts.is_dir() {
        let (from, to) = (item.from.clone(), item.to.clone());
        files.push(File { from, to, size: facts.len(), item: index });
        return Some(item);
    }
    let mut waiting = vec![(item.from.clone(), item.to.clone())];
    while let Some((from, to)) = waiting.pop() {
        if progress.cancelled.load(Relaxed) {
            return Some(item);
        }
        for entry in std::fs::read_dir(&from).ok()? {
            let entry = entry.ok()?;
            let facts = entry.metadata().ok()?;
            let (from, to) = (entry.path(), to.join(entry.file_name()));
            if is_link(&facts) {
                return None;
            }
            if facts.is_dir() {
                waiting.push((from, to));
            } else {
                files.push(File { from, to, size: facts.len(), item: index });
            }
        }
        item.folders.push((from, to));
    }
    Some(item)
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

/// How many threads for small and for large files.
fn threads(from: &str, to: &str) -> (usize, usize) {
    // Over a network waiting takes the time, so many at once help.
    let slow = |root: &str| !root.starts_with(r"\\") && has_heads(root);
    if slow(from) || slow(to) { (1, 1) } else { (8, 2) }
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
    let (from, to) = (HSTRING::from(file.from.as_path()), HSTRING::from(file.to.as_path()));
    // SAFETY: the strings and `watch` outlive the call, which waits until everything is copied.
    let result = unsafe {
        CopyFileExW(
            &from,
            &to,
            Some(on_progress),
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
    unsafe { CreateDirectoryExW(&HSTRING::from(from), &HSTRING::from(to), None) }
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
            let (old, new) = (HSTRING::from(from.as_path()), HSTRING::from(target.as_path()));
            // SAFETY: the strings outlive the call.
            match unsafe { MoveFileExW(&old, PCWSTR(new.as_ptr()), flags) } {
                Ok(()) => outcome.done.push((from.clone(), target.clone())),
                Err(_) => outcome.left.push(from.clone()),
            }
            false
        });
    }
    let mut files = Vec::new();
    let mut known: Vec<Item> = Vec::new();
    for (from, to) in rest {
        let before = files.len();
        let item = Item { from: from.clone(), to, folders: Vec::new() };
        match scan(item, known.len(), &mut files, progress) {
            Some(item) => known.push(item),
            None => {
                files.truncate(before);
                outcome.left.push(from);
            }
        }
        progress.files.store(files.len(), Relaxed);
        progress.bytes.store(files.iter().map(|file| file.size).sum(), Relaxed);
    }
    let bytes = progress.bytes.load(Relaxed);
    let too_much = !watched && (files.len() > SMALL_JOB.0 || bytes > SMALL_JOB.1);
    if too_much || free_space(to).is_some_and(|free| free < bytes) {
        outcome.left.extend(known.into_iter().map(|item| item.from));
        return outcome;
    }
    // Where the first folder cannot be made, administrator rights are needed.
    let mut refused = HashSet::new();
    for (index, item) in known.iter().enumerate() {
        for (from, to) in &item.folders {
            if let Err(error) = make_folder(from, to) {
                tracing::info!(%error, "left to Windows");
                item.folders.iter().rev().for_each(|(_, to)| _ = std::fs::remove_dir(to));
                refused.insert(index);
                break;
            }
        }
    }
    files.retain(|file| !refused.contains(&file.item));
    let from = known.first().map_or_else(String::new, |item| root_of(&item.from));
    let failed = Mutex::new(Vec::new());
    let (large, small): (Vec<File>, Vec<File>) =
        files.into_iter().partition(|file| file.size >= LARGE);
    let (many, few) = threads(&from, &root_of(to));
    for (files, count) in [(&small, many), (&large, few)] {
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..count.min(files.len()) {
                scope.spawn(|| {
                    while progress.go_on()
                        && let Some(file) = files.get(next.fetch_add(1, Relaxed))
                    {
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
                    }
                });
            }
        });
    }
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
