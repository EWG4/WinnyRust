//! Disk and shell work, on a thread of its own.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, SystemTime},
};

use rs_system::names::Finder;
use rs_ui::{
    image::{self, Icon, Image},
    kept, shell,
};
use windows::Win32::{
    Foundation::HWND,
    System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
};

use crate::{
    files::{self, Found},
    index::{self, Entry},
};

pub enum Job {
    Scan,
    /// What to show, and how large in pixels.
    Icon(String, u32),
    Start(Start),
    SaveIcons(Vec<(String, Icon)>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Start {
    Open(String),
    Elevated(String),
    /// Typed by the user.
    Line(String),
    ElevatedLine(String),
    /// Typed after `>`: runs in a console that stays open.
    Console(String),
    Folder(String),
}

pub enum Answer {
    Entries(Vec<Entry>),
    Recent(Vec<Recent>),
    Icon(String, Option<Icon>),
    /// For the search with this number.
    Files(usize, Vec<Found>),
    Started,
}

/// A document that was opened lately.
#[derive(Debug, Clone, PartialEq)]
pub struct Recent {
    pub name: String,
    /// The shortcut Windows made.
    pub link: String,
    /// The file itself.
    pub target: PathBuf,
    pub size: u64,
    pub when: SystemTime,
}

impl Recent {
    pub fn found(&self) -> Found {
        Found {
            name: self.name.clone(),
            path: self.target.clone(),
            is_dir: false,
            size: self.size,
            modified: self.when,
            inside: false,
            dull: false,
        }
    }
}

/// The most urgent job: starting something, then the icon asked for last (what is on screen
/// now), and the rest when nobody is waiting for anything else.
fn next_job(jobs: &Receiver<Job>, waiting: &mut Vec<Job>) -> Option<Job> {
    if waiting.is_empty() {
        waiting.push(jobs.recv().ok()?);
    }
    waiting.extend(jobs.try_iter());
    let urgency = |job: &Job| match job {
        Job::Start(_) => 3,
        Job::Icon(..) => 2,
        Job::Scan => 1,
        Job::SaveIcons(_) => 0,
    };
    // `max_by_key` returns the last of several equals: the newest.
    let (index, _) = waiting.iter().enumerate().max_by_key(|(_, job)| urgency(job))?;
    Some(waiting.remove(index))
}

/// `message` is posted to `hwnd` whenever an answer is ready.
pub fn start(
    hwnd: HWND,
    message: u32,
    jobs: Receiver<Job>,
    answers: Sender<Answer>,
) -> std::io::Result<()> {
    let target = hwnd.0 as isize;
    std::thread::Builder::new().name("index".into()).spawn(move || {
        // SAFETY: initializes COM for this thread; paired with CoUninitialize below.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let send = |answer| {
            let sent = answers.send(answer).is_ok();
            crate::ui::post(HWND(target as *mut _), message);
            sent
        };
        let mut waiting = Vec::new();
        while let Some(job) = next_job(&jobs, &mut waiting) {
            let alive = match job {
                Job::Scan => send(Answer::Recent(recent())) && send(Answer::Entries(scan())),
                Job::Icon(item, size) => {
                    let image = match item.strip_prefix(AVATAR) {
                        Some(file) => image::thumbnail(file, size).ok().map(|image| round(&image)),
                        None => image::from_shell_item(&icon_source(&item), size).ok(),
                    };
                    send(Answer::Icon(item, image.map(Icon::from)))
                }
                Job::Start(what) => {
                    if let Err(error) = run(&what) {
                        tracing::warn!(%error, ?what, "could not start it");
                    }
                    send(Answer::Started)
                }
                Job::SaveIcons(list) => {
                    let pairs = list.iter().map(|(item, icon)| (item.as_str(), &*icon.image));
                    if let Err(error) = kept::save(PICTURES, pairs) {
                        tracing::warn!(%error, "could not save the icons");
                    }
                    true
                }
            };
            if !alive {
                break;
            }
        }
        if com.is_ok() {
            // SAFETY: pairs with the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    })?;
    Ok(())
}

enum Wish {
    /// The number of the search, and what is searched.
    Search(usize, String),
    /// What the index of Windows found for this search.
    More(usize, Vec<Found>),
}

/// Looks for files on a thread of its own. A new search ends the one before.
pub struct Searcher {
    wishes: Sender<Wish>,
    current: Arc<AtomicUsize>,
}

impl Searcher {
    pub fn start(hwnd: HWND, message: u32, answers: Sender<Answer>) -> std::io::Result<Self> {
        let (wishes, inbox) = mpsc::channel::<Wish>();
        let current = Arc::new(AtomicUsize::new(0));
        let desk = Desk {
            newest: Arc::clone(&current),
            answers,
            target: hwnd.0 as isize,
            message,
            index: start_index(Arc::clone(&current), wishes.clone())?,
        };
        std::thread::Builder::new().name("files".into()).spawn(move || desk.work(&inbox))?;
        Ok(Self { wishes, current })
    }

    /// Nothing is searched for an empty query.
    pub fn search(&self, query: &str) {
        let serial = self.current.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.wishes.send(Wish::Search(serial, query.to_owned()));
    }

    pub fn is_current(&self, serial: usize) -> bool {
        self.current.load(Ordering::Relaxed) == serial
    }
}

/// The index of Windows takes its time, so it is asked from another thread, and only once nobody
/// types any more.
fn start_index(
    newest: Arc<AtomicUsize>,
    answers: Sender<Wish>,
) -> std::io::Result<Sender<(usize, String)>> {
    const QUIET: Duration = Duration::from_millis(120);
    let (questions, inbox) = mpsc::channel::<(usize, String)>();
    std::thread::Builder::new().name("index".into()).spawn(move || {
        // SAFETY: COM for this thread, for as long as it lives.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        while let Ok((serial, query)) = inbox.recv() {
            std::thread::sleep(QUIET);
            if newest.load(Ordering::Relaxed) != serial {
                continue;
            }
            let more = files::from_index(&query);
            if !more.is_empty() && answers.send(Wish::More(serial, more)).is_err() {
                break;
            }
        }
    })?;
    Ok(questions)
}

/// What is shown now.
#[derive(Default)]
struct Shown {
    serial: usize,
    query: String,
    list: Vec<Found>,
    /// From the index of Windows.
    more: Vec<Found>,
}

/// Does the searching.
struct Desk {
    newest: Arc<AtomicUsize>,
    answers: Sender<Answer>,
    target: isize,
    message: u32,
    index: Sender<(usize, String)>,
}

impl Desk {
    fn work(&self, inbox: &Receiver<Wish>) {
        /// While folders are read that have changed. What comes soon is shown soon.
        const FIRST: Duration = Duration::from_millis(15);
        const LAST: Duration = Duration::from_millis(240);
        let mut step = FIRST;
        let mut finder = rs_ipc::paths::names_file().ok().map(Finder::new);
        // Before anybody searches. Asks for the names if there are none yet.
        if let Some(finder) = &mut finder {
            finder.names();
            finder.look();
        }
        let mut shown = Shown::default();
        loop {
            let busy = finder.as_ref().is_some_and(Finder::is_busy);
            let wish = if busy {
                inbox.recv_timeout(step)
            } else {
                inbox.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match wish {
                Ok(Wish::Search(serial, query)) => {
                    if self.is_old(serial) || query.trim().is_empty() {
                        continue;
                    }
                    shown = Shown { serial, query, ..Shown::default() };
                    self.search(&mut finder, &mut shown);
                    let _ = self.index.send((serial, shown.query.clone()));
                    if let Some(finder) = &mut finder {
                        finder.look();
                    }
                    step = FIRST;
                }
                Ok(Wish::More(serial, more)) => {
                    if serial == shown.serial && !self.is_old(serial) {
                        files::merge(&mut shown.list, more.clone(), &shown.query);
                        shown.more = more;
                        self.show(serial, &shown.list);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    step = (step * 2).min(LAST);
                    let new = finder.as_mut().is_some_and(Finder::step);
                    if new && !shown.query.is_empty() && !self.is_old(shown.serial) {
                        self.search(&mut finder, &mut shown);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn is_old(&self, serial: usize) -> bool {
        self.newest.load(Ordering::Relaxed) != serial
    }

    fn show(&self, serial: usize, list: &[Found]) {
        if self.answers.send(Answer::Files(serial, list.to_vec())).is_ok() {
            crate::ui::post(HWND(self.target as *mut _), self.message);
        }
    }

    fn search(&self, finder: &mut Option<Finder>, shown: &mut Shown) {
        let (serial, query) = (shown.serial, shown.query.clone());
        let cancelled = || self.is_old(serial);
        let mut tell = |list: &[Found]| {
            let mut list = list.to_vec();
            if !shown.more.is_empty() {
                files::merge(&mut list, shown.more.clone(), &query);
            }
            // The same again would only cost a picture.
            if list != shown.list || list.is_empty() {
                self.show(serial, &list);
                shown.list = list;
            }
        };
        match finder.as_mut().and_then(Finder::names) {
            Some(names) => files::from_names(names, &query, &cancelled, &mut tell),
            None => {
                // Looking through folders is work, and someone who types has not finished yet.
                std::thread::sleep(Duration::from_millis(60));
                if !cancelled() {
                    files::search(&files::roots(), &query, &cancelled, &mut tell);
                }
            }
        }
    }
}

/// The pictures of pinned apps from the last time.
pub const PICTURES: &str = "icons.bin";

/// Before the path of the user's picture, which is no icon.
pub const AVATAR: &str = "avatar|";

/// The largest circle in the middle, with soft edges.
fn round(image: &Image) -> Image {
    let size = image.width.min(image.height);
    let (left, top) = ((image.width - size) / 2, (image.height - size) / 2);
    let radius = size as f32 / 2.0;
    let mut pixels = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let away = (x as f32 + 0.5 - radius).hypot(y as f32 + 0.5 - radius);
            let share = (radius - away + 0.5).clamp(0.0, 1.0);
            let pixel = image.pixels[(top + y) * image.width + left + x].to_be_bytes();
            pixels.push(u32::from_be_bytes(pixel.map(|part| (f32::from(part) * share) as u8)));
        }
    }
    Image::new(size, size, pixels)
}

/// Our own programs have no icon of their own. Settings pages and consoles borrow one.
fn icon_source(item: &str) -> String {
    const SETTINGS: &str = r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel";
    let item = item.strip_prefix("big|").unwrap_or(item);
    if let Some(program) = rs_ui::shell::borrowed_icon(item) {
        return program;
    }
    if item.starts_with("ms-") {
        let own = rs_ui::shell::settings().and_then(|own| rs_ui::shell::borrowed_icon(&own));
        return own.unwrap_or_else(|| SETTINGS.into());
    }
    if item.contains(['\\', ':']) {
        return item.into();
    }
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default());
    let found = [windows.join("System32").join(item), windows.join(item)]
        .into_iter()
        .find(|path| path.is_file());
    found.map_or_else(|| item.into(), |path| path.display().to_string())
}

fn scan() -> Vec<Entry> {
    let entries = index::scan();
    if index::load().as_ref() != Some(&entries)
        && let Err(error) = index::save(entries.clone())
    {
        tracing::warn!(%error, "could not write the cache");
    }
    entries
}

fn run(what: &Start) -> windows::core::Result<()> {
    match what {
        Start::Open(item) => shell::launch(item),
        Start::Elevated(item) => shell::launch_elevated(item),
        Start::Line(line) => shell::run_line(line),
        Start::ElevatedLine(line) => shell::run_line_elevated(line),
        Start::Console(line) => shell::launch_with("cmd.exe", &format!("/k {line}")),
        Start::Folder(path) => shell::show_in_folder(path),
    }
}

fn recent() -> Vec<Recent> {
    const COUNT: usize = 20;
    let Some(roaming) = std::env::var_os("APPDATA") else { return Vec::new() };
    let folder = PathBuf::from(roaming).join(r"Microsoft\Windows\Recent");
    let Ok(items) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut recent: Vec<(String, PathBuf, SystemTime)> = items
        .flatten()
        .filter_map(|item| {
            let path = item.path();
            let name = path.file_stem()?.to_string_lossy().into_owned();
            // Shortcuts of documents keep the extension: `report.pdf.lnk`. Those of folders and
            // web pages have none.
            let is_file = std::path::Path::new(&name)
                .extension()
                .is_some_and(|kind| (1..=5).contains(&kind.len()) && !name.contains("://"));
            let is_link = path.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("lnk"));
            (is_link && is_file).then_some(())?;
            let when = item.metadata().ok()?.modified().ok()?;
            Some((name, path, when))
        })
        .collect();
    recent.sort_by_key(|(_, _, when)| std::cmp::Reverse(*when));
    let known = recent.into_iter().filter_map(|(name, link, when)| {
        let link = link.to_str()?.to_owned();
        let (target, _) = rs_ui::redirect::read_link(&link).ok()?;
        let target = PathBuf::from(target);
        // What is on another computer is not asked about: that may take long.
        let far = target.display().to_string().starts_with(r"\\");
        let size = if far { 0 } else { std::fs::metadata(&target).ok()?.len() };
        target.is_absolute().then_some(Recent { name, link, target, size, when })
    });
    known.take(COUNT).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn avatars_are_circles() {
        let image = round(&Image::new(60, 40, vec![0xffff_ffff; 2400]));
        assert_eq!((image.width, image.height), (40, 40));
        assert_eq!((image.pixels[0], image.pixels[20 * 40 + 20]), (0, 0xffff_ffff));
    }

    #[test]
    fn what_is_on_screen_comes_first() {
        let (sender, jobs) = mpsc::channel();
        for job in [
            Job::Scan,
            Job::Icon("old".into(), 48),
            Job::Icon("new".into(), 48),
            Job::Start(Start::Open("app".into())),
        ] {
            sender.send(job).unwrap();
        }
        let mut waiting = Vec::new();
        let order: Vec<String> = (0..4)
            .map(|_| match next_job(&jobs, &mut waiting).unwrap() {
                Job::Scan => "scan".into(),
                Job::Icon(item, _) | Job::Start(Start::Open(item)) => item,
                _ => String::new(),
            })
            .collect();
        assert_eq!(order, ["app", "new", "old", "scan"]);
    }
}
