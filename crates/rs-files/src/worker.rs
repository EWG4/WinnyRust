//! Reading folders, searching, and loading icons and previews, away from the UI thread.

use std::{
    cell::RefCell,
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use rs_system::{
    names::{FactsOf, Finder, Names},
    search,
};
use rs_ui::image::{self, Icon};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
    System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN},
    UI::WindowsAndMessaging::PostMessageW,
};

use crate::{
    entry::{self, Entry},
    facts::{self, Facts, Total},
    filter::Filter,
    history::{self, Known},
    newfiles::{self, Template},
    ops,
    places::{self, Drive, Location},
    shellspace,
};

/// Results of a search beyond this are of no use to anyone.
const MAX_FOUND: usize = 5000;

pub enum Answer {
    /// The contents of a location. `serial` tells which request this answers.
    Listing {
        serial: usize,
        entries: std::io::Result<Vec<Entry>>,
    },
    /// More search results, and whether the search is over.
    Found {
        serial: usize,
        entries: Vec<Entry>,
        finished: bool,
    },
    Drives(Vec<Drive>),
    Devices(Vec<shellspace::Device>),
    Facts(Facts),
    /// Names and values for the card below the pointer.
    Brief(PathBuf, Vec<(String, String)>),
    /// How many bytes are in a folder of the list.
    FolderSize(PathBuf, u64),
    /// All of them are counted.
    FolderSizes,
    /// The size of a folder, so far.
    Total(Total),
    /// What the home page and the sidebar show besides folders.
    Known(Known),
    Templates(Vec<Template>),
    Icon(String, Option<Icon>),
    /// Names of file types by extension.
    Kind(String, String),
}

enum List {
    /// A search. Everything else is read on a thread of its own.
    Location {
        serial: usize,
        location: Location,
        show_hidden: bool,
    },
    /// No search is on screen any more.
    Forget,
    Templates,
}

/// About what was opened. Afterwards everything is read again.
enum Note {
    Nothing,
    Visit(PathBuf, bool),
    Favorite(Vec<PathBuf>, bool),
    Forget(PathBuf),
}

enum Look {
    Picture(Picture),
    Facts(Entry, u32),
    Brief(Entry),
}

struct Picture {
    key: String,
    source: PathBuf,
    size: u32,
    preview: bool,
    /// Also find out what this extension is called.
    kind: Option<(String, bool)>,
}

/// Several threads: neither a slow preview nor a sleeping drive holds up opening the next folder.
pub struct Worker {
    lists: Sender<List>,
    drives: Sender<()>,
    devices: Sender<()>,
    /// Pictures of drives and usual folders.
    places: Sender<Look>,
    notes: Sender<Note>,
    looks: Sender<Look>,
    post: Post,
    /// Tells the thread that adds up a folder to give up.
    measuring: RefCell<Arc<AtomicBool>>,
    /// The same for the card below the pointer.
    measuring_tip: RefCell<Arc<AtomicBool>>,
    /// The same for the folders in the list.
    counting: RefCell<Arc<AtomicBool>>,
    /// The newest listing. Older searches stop.
    current: Arc<AtomicUsize>,
}

#[derive(Clone)]
struct Post {
    answers: Sender<Answer>,
    window: isize,
    message: u32,
}

impl Post {
    fn send(&self, answer: Answer) -> bool {
        if self.answers.send(answer).is_err() {
            return false;
        }
        let window = HWND(self.window as *mut _);
        // SAFETY: posting from another thread is allowed; no pointers are passed.
        let _ = unsafe { PostMessageW(Some(window), self.message, WPARAM(0), LPARAM(0)) };
        true
    }
}

fn thread(name: &str, body: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).spawn(move || {
        // SAFETY: COM for this thread; paired with CoUninitialize below.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        body();
        if com.is_ok() {
            // SAFETY: pairs with the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    })?;
    Ok(())
}

impl Worker {
    pub fn start(hwnd: HWND, message: u32) -> std::io::Result<(Self, Receiver<Answer>)> {
        let (answers, results) = mpsc::channel();
        let post = Post { answers, window: hwnd.0 as isize, message };
        let (lists, list_jobs) = mpsc::channel::<List>();
        let (pictures, picture_jobs) = mpsc::channel::<Look>();
        let current = Arc::new(AtomicUsize::new(0));
        let (newest, sender) = (Arc::clone(&current), post.clone());
        let own = post.clone();
        let (notes, note_jobs) = mpsc::channel::<Note>();
        let reader = post.clone();
        thread("history", move || {
            while let Ok(first) = note_jobs.recv() {
                for note in std::iter::once(first).chain(note_jobs.try_iter()) {
                    match note {
                        Note::Nothing => {}
                        Note::Visit(path, is_dir) => history::visit(&path, is_dir),
                        Note::Favorite(paths, on) => history::set_favorite(&paths, on),
                        Note::Forget(path) => history::forget(&path),
                    }
                }
                if !reader.send(Answer::Known(history::read())) {
                    break;
                }
            }
        })?;
        thread("lists", move || {
            let mut finder = rs_ipc::paths::names_file().ok().map(Finder::new);
            while let Ok(job) = list_jobs.recv() {
                let alive = match job {
                    List::Forget => {
                        if let Some(finder) = &mut finder {
                            finder.forget();
                        }
                        true
                    }
                    List::Templates => sender.send(Answer::Templates(newfiles::list())),
                    List::Location { serial, .. } if serial != newest.load(Ordering::Relaxed) => {
                        true // the user has already moved on
                    }
                    List::Location { serial, location, show_hidden } => {
                        list(&sender, &newest, serial, &location, show_hidden, &mut finder)
                    }
                };
                if !alive {
                    break;
                }
            }
        })?;
        let (drives, drive_jobs) = mpsc::channel::<()>();
        let reporter = post.clone();
        thread("drives", move || {
            let mut known = Vec::new();
            while drive_jobs.recv().is_ok() {
                // Several requests at once want the same.
                drive_jobs.try_iter().for_each(drop);
                known = places::drives(&known, &mut |now| _ = reporter.send(Answer::Drives(now)));
            }
        })?;
        let (devices, device_jobs) = mpsc::channel::<()>();
        let reporter = post.clone();
        thread("devices", move || watch_devices(&device_jobs, &reporter))?;
        let (places, place_jobs) = mpsc::channel::<Look>();
        let painter = post.clone();
        thread("places", move || self::pictures(&place_jobs, &painter))?;
        thread("pictures", move || self::pictures(&picture_jobs, &post))?;
        let looks = pictures;
        let measuring = RefCell::default();
        Ok((
            Self {
                lists,
                drives,
                devices,
                places,
                notes,
                looks,
                post: own,
                measuring,
                measuring_tip: RefCell::default(),
                counting: RefCell::default(),
                current,
            },
            results,
        ))
    }

    /// Reads a location. Any earlier request that is not finished is dropped.
    pub fn list(&self, location: Location, show_hidden: bool) -> usize {
        let serial = self.current.fetch_add(1, Ordering::Relaxed) + 1;
        if matches!(location, Location::Search { .. }) {
            let _ = self.lists.send(List::Location { serial, location, show_hidden });
            return serial;
        }
        let _ = self.lists.send(List::Forget);
        // The one before may still be waiting for its drive.
        let (post, newest) = (self.post.clone(), Arc::clone(&self.current));
        let started = thread("folder", move || {
            list(&post, &newest, serial, &location, show_hidden, &mut None);
        });
        if let Err(error) = started {
            self.post.send(Answer::Listing { serial, entries: Err(error) });
        }
        serial
    }

    pub fn drives(&self) {
        let _ = self.drives.send(());
        let _ = self.devices.send(());
    }

    pub fn known(&self) {
        let _ = self.notes.send(Note::Nothing);
    }

    /// Something was opened.
    pub fn visit(&self, path: PathBuf, is_dir: bool) {
        let _ = self.notes.send(Note::Visit(path, is_dir));
    }

    pub fn set_favorite(&self, paths: Vec<PathBuf>, on: bool) {
        let _ = self.notes.send(Note::Favorite(paths, on));
    }

    /// Takes it off the lists.
    pub fn forget(&self, path: PathBuf) {
        let _ = self.notes.send(Note::Forget(path));
    }

    pub fn templates(&self) {
        let _ = self.lists.send(List::Templates);
    }

    pub fn brief(&self, entry: &Entry) {
        let _ = self.looks.send(Look::Brief(entry.clone()));
    }

    /// `page` counts for documents.
    pub fn facts(&self, entry: &Entry, page: u32) {
        let _ = self.looks.send(Look::Facts(entry.clone(), page));
    }

    /// Adds up a folder on a thread of its own, instead of the one before. `None` only stops.
    pub fn measure(&self, folder: Option<PathBuf>) {
        self.measure_with(&self.measuring, folder);
    }

    pub fn measure_for_tip(&self, folder: Option<PathBuf>) {
        self.measure_with(&self.measuring_tip, folder);
    }

    fn measure_with(&self, running: &RefCell<Arc<AtomicBool>>, folder: Option<PathBuf>) {
        let stop = Arc::new(AtomicBool::new(false));
        running.replace(Arc::clone(&stop)).store(true, Ordering::Relaxed);
        let Some(folder) = folder else { return };
        let post = self.post.clone();
        let result = std::thread::Builder::new().name("measure".into()).spawn(move || {
            facts::measure(&folder, &stop, |total| _ = post.send(Answer::Total(total)));
        });
        if let Err(error) = result {
            tracing::error!(%error, "could not start a thread");
        }
    }

    /// Adds up one folder after the other, and gives up on those before.
    pub fn count_folders(&self, folders: Vec<PathBuf>) {
        let stop = Arc::new(AtomicBool::new(false));
        self.counting.replace(Arc::clone(&stop)).store(true, Ordering::Relaxed);
        if folders.is_empty() {
            return;
        }
        let post = self.post.clone();
        let result = std::thread::Builder::new().name("count".into()).spawn(move || {
            // Everything else gets the processor and the drive first.
            // SAFETY: only changes this thread, which ends afterwards.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
            for folder in folders {
                let mut bytes = None;
                facts::measure(&folder, &stop, |total| {
                    bytes = total.finished.then_some(total.bytes);
                });
                let Some(bytes) = bytes else { return };
                if !post.send(Answer::FolderSize(folder, bytes)) {
                    return;
                }
            }
            if !stop.load(Ordering::Relaxed) {
                post.send(Answer::FolderSizes);
            }
        });
        if let Err(error) = result {
            tracing::error!(%error, "could not start a thread");
        }
    }

    pub fn picture(
        &self,
        key: String,
        source: &Path,
        size: u32,
        preview: bool,
        kind: Option<(String, bool)>,
    ) {
        let source = source.to_owned();
        let to = if key.starts_with("place|") { &self.places } else { &self.looks };
        let _ = to.send(Look::Picture(Picture { key, source, size, preview, kind }));
    }
}

/// Looks for phones and cameras when somebody asks. Windows needs some seconds for a new one, so
/// it looks again a little later.
fn watch_devices(jobs: &Receiver<()>, post: &Post) {
    const LATER: [Duration; 3] =
        [Duration::from_millis(1500), Duration::from_secs(3), Duration::from_secs(6)];
    let mut known = Vec::new();
    while jobs.recv().is_ok() {
        let mut turn = 0;
        loop {
            jobs.try_iter().for_each(drop);
            let now = shellspace::devices();
            if now != known {
                known.clone_from(&now);
                if !post.send(Answer::Devices(now)) {
                    return;
                }
            }
            let Some(pause) = LATER.get(turn) else { break };
            turn += 1;
            match jobs.recv_timeout(*pause) {
                // Something else has changed: from the start.
                Ok(()) => turn = 0,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// Loads pictures until nobody wants any more.
fn pictures(jobs: &Receiver<Look>, post: &Post) {
    let mut waiting: Vec<Look> = Vec::new();
    let mut kinds = HashSet::new();
    loop {
        if waiting.is_empty() {
            let Ok(job) = jobs.recv() else { break };
            waiting.push(job);
        }
        waiting.extend(jobs.try_iter());
        // The newest is what is on screen now.
        let job = match waiting.pop() {
            Some(Look::Picture(job)) => job,
            Some(Look::Facts(entry, page)) => {
                post.send(Answer::Facts(facts::look(&entry, page)));
                continue;
            }
            Some(Look::Brief(entry)) => {
                let rows = facts::brief(&entry);
                post.send(Answer::Brief(entry.path, rows));
                continue;
            }
            None => continue,
        };
        if let Some((extension, is_dir)) = job.kind
            && kinds.insert(extension.clone())
        {
            let text = entry::kind_text(&extension, is_dir);
            post.send(Answer::Kind(extension, text));
        }
        let source = job.source.display().to_string();
        let picture = if job.preview {
            image::thumbnail(&source, job.size)
        } else {
            image::from_shell_item(&source, job.size)
        };
        // Some previews are far larger than asked for.
        let picture = picture.ok().map(|picture| {
            let longest = picture.width.max(picture.height);
            if longest > job.size as usize * 3 / 2 {
                let (width, height) = picture.fitted(job.size as usize);
                picture.resize(width, height)
            } else {
                picture
            }
        });
        if !post.send(Answer::Icon(job.key, picture.map(Icon::from))) {
            break;
        }
    }
}

fn list(
    post: &Post,
    newest: &AtomicUsize,
    serial: usize,
    location: &Location,
    show_hidden: bool,
    finder: &mut Option<Finder>,
) -> bool {
    let entries = match location {
        Location::Home | Location::Computer => Ok(Vec::new()),
        Location::Folder(path) => entry::read(path, show_hidden),
        Location::RecycleBin => ops::recycle_bin().map_err(std::io::Error::from),
        Location::Shell { name, .. } => shellspace::read(name).map_err(std::io::Error::from),
        Location::Search { root, query } => {
            let cancelled = || newest.load(Ordering::Relaxed) != serial;
            search(root, finder, query, show_hidden, &cancelled, &mut |entries, finished| {
                post.send(Answer::Found { serial, entries, finished });
            });
            return true;
        }
    };
    post.send(Answer::Listing { serial, entries })
}

/// All names on this drive are known already, so only the facts have to be read. What was found
/// before is not found again.
fn from_names(
    names: &Names,
    filter: &Filter,
    root: &Path,
    show_hidden: bool,
    known: &mut HashSet<PathBuf>,
    cancelled: &(dyn Fn() -> bool + Sync),
    found: &mut dyn FnMut(Vec<Entry>, bool),
) {
    /// The first results come at once, then so many at a time that drawing them does not hold up
    /// the rest.
    const FIRST: Duration = Duration::from_millis(15);
    const NEXT: Duration = Duration::from_millis(150);
    let mut paths: Vec<PathBuf> = Vec::new();
    for words in filter.names().unwrap_or_default() {
        let hits = names.find(&words, Some(root), MAX_FOUND, cancelled);
        paths.extend(hits.into_iter().map(|hit| hit.path).filter(|path| !known.contains(path)));
    }
    let mut seen = HashSet::new();
    paths.retain(|path| seen.insert(path.clone()));
    paths.truncate(MAX_FOUND.saturating_sub(known.len()));
    let facts = FactsOf::read(paths.clone());
    let (mut batch, mut last, mut pause) = (Vec::new(), Instant::now(), FIRST);
    loop {
        if cancelled() {
            return;
        }
        match facts.next(pause) {
            Ok((index, Some(facts))) => {
                let path = &paths[index];
                let Some(name) = path.file_name() else { continue };
                let mut entry = entry::describe(path.clone(), name, &facts);
                if (show_hidden || !entry.hidden) && filter.matches(&entry) {
                    entry.origin = path.parent().map(|folder| folder.display().to_string());
                    known.insert(path.clone());
                    batch.push(entry);
                }
            }
            Ok((_, None)) | Err(false) => {}
            Err(true) => break,
        }
        if !batch.is_empty() && last.elapsed() > pause {
            found(std::mem::take(&mut batch), false);
            (last, pause) = (Instant::now(), NEXT);
        }
    }
    found(batch, false);
}

/// First from the names as they were written down, then again with what has changed since.
fn from_finder(
    finder: &mut Finder,
    filter: &Filter,
    root: &Path,
    show_hidden: bool,
    cancelled: &(dyn Fn() -> bool + Sync),
    found: &mut dyn FnMut(Vec<Entry>, bool),
) -> bool {
    const STEP: Duration = Duration::from_millis(10);
    if finder.names().is_none_or(|names| !names.covers(root)) {
        return false;
    }
    let mut known = HashSet::new();
    let mut again = true;
    finder.look();
    loop {
        if again && let Some(names) = finder.names() {
            from_names(names, filter, root, show_hidden, &mut known, cancelled, found);
        }
        if cancelled() || !finder.is_busy() {
            break;
        }
        std::thread::sleep(STEP);
        again = finder.step();
    }
    if !cancelled() {
        found(Vec::new(), true);
    }
    true
}

/// Every word has to be in the name. `*.pdf` finds an extension.
fn search(
    root: &Path,
    finder: &mut Option<Finder>,
    query: &str,
    show_hidden: bool,
    cancelled: &(dyn Fn() -> bool + Sync),
    found: &mut dyn FnMut(Vec<Entry>, bool),
) {
    let filter = Filter::new(query);
    if filter.names().is_some()
        && let Some(finder) = finder
        && from_finder(finder, &filter, root, show_hidden, cancelled, found)
    {
        return;
    }
    let mut folders = std::collections::VecDeque::from([root.to_owned()]);
    let (mut batch, mut total) = (Vec::new(), 0);
    let mut known = HashSet::new();
    // Windows may know the answer already. The rest is looked at all the same: not every folder
    // is in its index.
    if !query.contains([':', '*']) {
        let root = root.display().to_string();
        let paths = search::find(query, Some(&root), false, 200).unwrap_or_default();
        for path in paths {
            let (Some(name), Ok(facts)) = (path.file_name(), std::fs::symlink_metadata(&path))
            else {
                continue;
            };
            let mut entry = entry::describe(path.clone(), name, &facts);
            if (show_hidden || !entry.hidden) && filter.matches(&entry) {
                entry.origin = path.parent().map(|folder| folder.display().to_string());
                known.insert(path);
                batch.push(entry);
                total += 1;
            }
        }
        if !batch.is_empty() && !cancelled() {
            found(std::mem::take(&mut batch), false);
        }
    }
    let mut last = Instant::now();
    while let Some(folder) = folders.pop_front() {
        if cancelled() {
            return;
        }
        for mut entry in entry::read(&folder, show_hidden).unwrap_or_default() {
            // Not into links, which can lead in circles.
            if entry.is_dir && std::fs::symlink_metadata(&entry.path).is_ok_and(|m| m.is_dir()) {
                folders.push_back(entry.path.clone());
            }
            if cancelled() {
                return;
            }
            if filter.matches(&entry) && !known.contains(&entry.path) {
                entry.origin = Some(folder.display().to_string());
                batch.push(entry);
                total += 1;
            }
        }
        if total >= MAX_FOUND {
            break;
        }
        // Often enough to look alive.
        if !batch.is_empty() && last.elapsed().as_millis() > 150 {
            found(std::mem::take(&mut batch), false);
            last = Instant::now();
        }
    }
    found(batch, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searching_goes_into_subfolders() {
        let root = std::env::temp_dir().join(format!("rs-files-search-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a").join("Deep Report")).unwrap();
        for name in ["report 2026.pdf", "other.txt", r"a\Deep Report\Final REPORT.pdf"] {
            std::fs::write(root.join(name), "").unwrap();
        }
        let names = |query: &str| {
            let mut names = Vec::new();
            search(&root, &mut None, query, false, &|| false, &mut |entries, _| {
                names.extend(entries.into_iter().map(|entry| entry.name));
            });
            names.sort();
            names
        };
        assert_eq!(names("report"), ["Deep Report", "Final REPORT.pdf", "report 2026.pdf"]);
        assert_eq!(names("*.pdf final"), ["Final REPORT.pdf"]);
        let mut called = false;
        search(&root, &mut None, "report", false, &|| true, &mut |_, _| called = true);
        assert!(!called, "a cancelled search stays silent");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
