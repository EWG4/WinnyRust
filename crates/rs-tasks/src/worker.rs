//! Measuring and looking things up, away from the UI thread.

use std::{
    collections::HashMap,
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
};

use rs_ui::{
    image::{self, Icon},
    shell,
};
use windows::{
    Wdk::System::Threading::{NtQueryInformationProcess, PROCESSINFOCLASS},
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, UNICODE_STRING, WPARAM},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        Security::{
            GetTokenInformation, LookupAccountSidW, PSID, SID_NAME_USE, TOKEN_ELEVATION,
            TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
        },
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            RemoteDesktop::{WTS_PROCESS_INFOW, WTSEnumerateProcessesW, WTSFreeMemory},
            SystemInformation::{
                IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64,
                IMAGE_FILE_MACHINE_I386, IMAGE_FILE_MACHINE_UNKNOWN,
            },
            Threading::{
                IsWow64Process2, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, FindWindowExW, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow,
            GetWindowLongW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
            IsHungAppWindow, IsWindowVisible, PostMessageW, WINDOW_EX_STYLE, WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, HSTRING, PCWSTR, PWSTR, w},
};

use crate::{
    hardware::{self, Hardware, NetworkFacts},
    services::{self, Service},
    startup::{self, Startup},
    system::{Sample, Sampler},
    users::{self, User},
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Details {
    pub path: Option<String>,
    /// What the program calls itself.
    pub title: Option<String>,
    pub publisher: Option<String>,
    pub command: Option<String>,
    pub user: Option<String>,
    /// Such as "x64".
    pub architecture: &'static str,
    /// Runs as administrator. `None` if Windows does not tell.
    pub elevated: Option<bool>,
}

/// One that would have a button on a taskbar.
#[derive(Debug, Clone, PartialEq)]
pub struct AppWindow {
    pub handle: isize,
    pub title: String,
    /// Does not react any more.
    pub hung: bool,
}

/// By process.
pub type Windows = HashMap<u32, Vec<AppWindow>>;

pub enum Answer {
    Sample(Box<Sample>, Windows),
    /// By process id and start time.
    Details((u32, i64), Details),
    Icon(String, Option<Icon>),
    Startup(Vec<Startup>),
    Services(Vec<Service>),
    Users(Vec<User>),
    Hardware(Box<Hardware>),
    Networks(Vec<NetworkFacts>),
    /// The result of something that took a while.
    Notice(String),
}

pub enum Lookup {
    Process(u32, i64),
    Icon(String, u32),
    Startup,
    Services,
    Users,
    Hardware,
    Networks,
}

pub struct Worker {
    ticks: Sender<()>,
    lookups: Sender<Lookup>,
    post: Post,
}

#[derive(Clone)]
struct Post {
    answers: Sender<Answer>,
    window: isize,
    message: u32,
    /// Whether the window has been told already and has not looked yet.
    told: Arc<AtomicBool>,
}

impl Post {
    fn send(&self, answer: Answer) -> bool {
        if self.answers.send(answer).is_err() {
            return false;
        }
        if self.told.swap(true, Ordering::AcqRel) {
            return true;
        }
        let window = HWND(self.window as *mut _);
        // SAFETY: posting from another thread is allowed; no pointers are passed.
        let _ = unsafe { PostMessageW(Some(window), self.message, WPARAM(0), LPARAM(0)) };
        true
    }
}

impl Worker {
    pub fn start(hwnd: HWND, message: u32) -> std::io::Result<(Self, Receiver<Answer>)> {
        let (answers, results) = mpsc::channel();
        let post = Post { answers, window: hwnd.0 as isize, message, told: Arc::default() };
        let (ticks, tick_jobs) = mpsc::channel::<()>();
        let (lookups, lookup_jobs) = mpsc::channel::<Lookup>();
        let sender = post.clone();
        std::thread::Builder::new().name("measure".into()).spawn(move || {
            let mut sampler = Sampler::new();
            while tick_jobs.recv().is_ok() {
                // A slow computer skips measurements instead of falling behind.
                while tick_jobs.try_recv().is_ok() {}
                let sample = Box::new(sampler.sample());
                if !sender.send(Answer::Sample(sample, app_windows())) {
                    break;
                }
            }
        })?;
        let sender = post.clone();
        std::thread::Builder::new().name("look up".into()).spawn(move || {
            // SAFETY: COM for this thread; paired with CoUninitialize below.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let mut files = Files::default();
            let mut accounts = Accounts::default();
            let mut services = services::Reader::default();
            while let Ok(job) = lookup_jobs.recv() {
                let answer = match job {
                    Lookup::Process(pid, created) => {
                        let details = look_at(pid, &mut files, &mut accounts);
                        Answer::Details((pid, created), details)
                    }
                    Lookup::Icon(path, size) => {
                        let source = shell::borrowed_icon(&path).unwrap_or_else(|| path.clone());
                        let icon = image::from_shell_item(&source, size).ok().map(Icon::from);
                        Answer::Icon(path, icon)
                    }
                    Lookup::Startup => {
                        let mut list = startup::list();
                        for item in &mut list {
                            if let Some(program) = &item.program {
                                item.publisher = files.about(program).1;
                            }
                        }
                        Answer::Startup(list)
                    }
                    Lookup::Services => Answer::Services(services.read()),
                    Lookup::Users => Answer::Users(users::list()),
                    Lookup::Hardware => Answer::Hardware(Box::new(hardware::look())),
                    Lookup::Networks => Answer::Networks(hardware::networks()),
                };
                if !sender.send(answer) {
                    break;
                }
            }
            if com.is_ok() {
                // SAFETY: pairs with the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
        })?;
        Ok((Self { ticks, lookups, post }, results))
    }

    /// Has to be called before the answers are looked at.
    pub fn looks(&self) {
        self.post.told.store(false, Ordering::Release);
    }

    pub fn measure(&self) {
        let _ = self.ticks.send(());
    }

    pub fn look_up(&self, what: Lookup) {
        let _ = self.lookups.send(what);
    }

    /// Something that may take long, on a thread of its own. Says how it went.
    pub fn run(&self, job: impl FnOnce() -> String + Send + 'static) {
        let post = self.post.clone();
        let result = std::thread::Builder::new().name("action".into()).spawn(move || {
            post.send(Answer::Notice(job()));
        });
        if let Err(error) = result {
            tracing::error!(%error, "could not start a thread");
        }
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn look_at(pid: u32, files: &mut Files, accounts: &mut Accounts) -> Details {
    let mut details = Details::default();
    // SAFETY: the handle is closed by `Drop`.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
    let Ok(process) = process.map(Handle) else {
        details.user = accounts.of_process(pid);
        return details;
    };
    details.path = process_path(&process);
    if let Some(path) = &details.path {
        (details.title, details.publisher) = files.about(path);
        details.title = own_name(path).or(details.title);
    }
    details.command = command_line(&process);
    details.architecture = architecture(&process);
    let mut token = HANDLE::default();
    // SAFETY: a valid out-pointer; the handle is closed by `Drop`.
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) }.is_ok() {
        let token = Handle(token);
        details.user = accounts.of_token(&token);
        details.elevated = is_elevated(&token);
    }
    details.user = details.user.or_else(|| accounts.of_process(pid));
    details
}

fn process_path(process: &Handle) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let text = PWSTR(buffer.as_mut_ptr());
    // SAFETY: the handle is open; `length` is the size of the buffer.
    unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, text, &mut length) }.ok()?;
    Some(String::from_utf16_lossy(&buffer[..length as usize]))
}

fn command_line(process: &Handle) -> Option<String> {
    const COMMAND_LINE: PROCESSINFOCLASS = PROCESSINFOCLASS(60);
    let mut size = 0;
    // SAFETY: the first call only asks for the size. The second one gets a buffer of it, with a
    // string structure at the start that points into the same buffer.
    unsafe {
        let nothing = std::ptr::null_mut();
        let _ = NtQueryInformationProcess(process.0, COMMAND_LINE, nothing, 0, &mut size);
        if size == 0 || size > 1 << 20 {
            return None;
        }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let out = buffer.as_mut_ptr().cast();
        if NtQueryInformationProcess(process.0, COMMAND_LINE, out, size, &mut size).is_err() {
            return None;
        }
        let text = &*buffer.as_ptr().cast::<UNICODE_STRING>();
        if text.Buffer.is_null() {
            return None;
        }
        let units = std::slice::from_raw_parts(text.Buffer.0, text.Length as usize / 2);
        Some(String::from_utf16_lossy(units).trim().to_owned())
    }
}

fn architecture(process: &Handle) -> &'static str {
    let (mut own, mut native) = (IMAGE_FILE_MACHINE::default(), IMAGE_FILE_MACHINE::default());
    // SAFETY: valid out-pointers; the handle is open.
    if unsafe { IsWow64Process2(process.0, &mut own, Some(&mut native)) }.is_err() {
        return "";
    }
    match if own == IMAGE_FILE_MACHINE_UNKNOWN { native } else { own } {
        IMAGE_FILE_MACHINE_AMD64 => "x64",
        IMAGE_FILE_MACHINE_I386 => "x86",
        IMAGE_FILE_MACHINE_ARM64 => "ARM64",
        _ => "",
    }
}

fn is_elevated(token: &Handle) -> Option<bool> {
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = size_of::<TOKEN_ELEVATION>() as u32;
    let out: *mut c_void = (&raw mut elevation).cast();
    // SAFETY: pointer and size describe `elevation`.
    unsafe { GetTokenInformation(token.0, TokenElevation, Some(out), size, &mut size) }.ok()?;
    Some(elevation.TokenIsElevated != 0)
}

/// Names of users. Asking Windows is slow, so each one is asked for once.
#[derive(Default)]
struct Accounts {
    names: HashMap<Vec<u8>, String>,
    /// Of processes that cannot be opened.
    by_process: HashMap<u32, Option<String>>,
}

impl Accounts {
    fn of_token(&mut self, token: &Handle) -> Option<String> {
        let mut buffer = [0u64; 32];
        let mut size = size_of_val(&buffer) as u32;
        let out = buffer.as_mut_ptr().cast();
        // SAFETY: pointer and size describe the buffer. The id in the answer points into it.
        unsafe {
            GetTokenInformation(token.0, TokenUser, Some(out), size, &mut size).ok()?;
            self.name((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid)
        }
    }

    fn of_process(&mut self, pid: u32) -> Option<String> {
        if let Some(name) = self.by_process.get(&pid) {
            return name.clone();
        }
        let mut list: *mut WTS_PROCESS_INFOW = std::ptr::null_mut();
        let mut count = 0;
        // SAFETY: Windows allocates the list with `count` entries. It is freed after use.
        unsafe {
            WTSEnumerateProcessesW(None, 0, 1, &mut list, &mut count).ok()?;
            self.by_process.clear();
            for entry in std::slice::from_raw_parts(list, count as usize) {
                let name = self.name(entry.pUserSid);
                self.by_process.insert(entry.ProcessId, name);
            }
            WTSFreeMemory(list.cast());
        }
        // Those that Windows says nothing about are not asked for again and again.
        self.by_process.entry(pid).or_default().clone()
    }

    /// # Safety
    /// `sid` must be null or point to a valid security id.
    unsafe fn name(&mut self, sid: PSID) -> Option<String> {
        if sid.is_invalid() {
            return None;
        }
        // SAFETY: an id has a count at byte 1, and that many numbers of 4 bytes after a header
        // of 8. The buffers come with their sizes.
        unsafe {
            let count = *sid.0.cast::<u8>().add(1) as usize;
            let key = std::slice::from_raw_parts(sid.0.cast::<u8>(), 8 + 4 * count);
            if let Some(name) = self.names.get(key) {
                return Some(name.clone());
            }
            let (mut name, mut domain) = ([0u16; 256], [0u16; 256]);
            let (mut length, mut domain_length) = (256, 256);
            let mut kind = SID_NAME_USE::default();
            LookupAccountSidW(
                PCWSTR::null(),
                sid,
                Some(PWSTR(name.as_mut_ptr())),
                &mut length,
                Some(PWSTR(domain.as_mut_ptr())),
                &mut domain_length,
                &mut kind,
            )
            .ok()?;
            let name = String::from_utf16_lossy(&name[..length as usize]);
            self.names.insert(key.to_vec(), name.clone());
            Some(name)
        }
    }
}

/// What program files say about themselves: description and company.
#[derive(Default)]
struct Files(HashMap<String, (Option<String>, Option<String>)>);

impl Files {
    fn about(&mut self, path: &str) -> (Option<String>, Option<String>) {
        if let Some(known) = self.0.get(path) {
            return known.clone();
        }
        let about = version_texts(path);
        self.0.insert(path.to_owned(), about.clone());
        about
    }
}

/// The parts of the shell itself.
fn own_name(path: &str) -> Option<String> {
    let name = match path.rsplit('\\').next()? {
        "rs-bar.exe" => "Taskbar (rs-shell)",
        "rs-desktop.exe" => "Desktop (rs-shell)",
        "rs-files.exe" => "Files (rs-shell)",
        "rs-launcher.exe" => "Start (rs-shell)",
        "rs-shell-boot.exe" => "Shell supervisor (rs-shell)",
        "rs-tasks.exe" => "Task Manager (rs-shell)",
        _ => return None,
    };
    Some(name.into())
}

/// `FileDescription`, such as "Google Chrome", and `CompanyName`.
fn version_texts(path: &str) -> (Option<String>, Option<String>) {
    let path = HSTRING::from(path);
    // SAFETY: the buffer has the size Windows asked for. The values found point into it and are
    // copied before it is freed.
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        let mut buffer = vec![0u8; size as usize];
        if size == 0 || GetFileVersionInfoW(&path, None, size, buffer.as_mut_ptr().cast()).is_err()
        {
            return (None, None);
        }
        let find = |name: &str| {
            let (mut value, mut length): (*mut c_void, u32) = (std::ptr::null_mut(), 0);
            let name = HSTRING::from(name);
            VerQueryValueW(buffer.as_ptr().cast(), &name, &mut value, &mut length)
                .as_bool()
                .then_some((value, length))
                .filter(|(value, length)| !value.is_null() && *length > 0)
        };
        let Some((languages, 4..)) = find(r"\VarFileInfo\Translation") else { return (None, None) };
        let [language, page] = *languages.cast::<[u16; 2]>();
        let read = |name: &str| {
            let (text, length) =
                find(&format!(r"\StringFileInfo\{language:04x}{page:04x}\{name}"))?;
            let units = std::slice::from_raw_parts(text.cast::<u16>(), length as usize);
            let end = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
            let text = String::from_utf16_lossy(&units[..end]).trim().to_owned();
            (!text.is_empty()).then_some(text)
        };
        (read("FileDescription"), read("CompanyName"))
    }
}

fn app_windows() -> Windows {
    unsafe extern "system" fn visit(hwnd: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the map passed below, which nothing else uses meanwhile. The other
        // calls take the handle by value, with valid out-pointers.
        unsafe {
            let style = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
            let shown = IsWindowVisible(hwnd).as_bool()
                && cloaked == 0
                && !style.contains(WS_EX_TOOLWINDOW)
                && !GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid())
                && GetWindowTextLengthW(hwnd) > 0;
            if shown {
                let mut text = [0u16; 256];
                let length = GetWindowTextW(hwnd, &mut text).max(0) as usize;
                let window = AppWindow {
                    handle: hwnd.0 as isize,
                    title: String::from_utf16_lossy(&text[..length]),
                    hung: IsHungAppWindow(hwnd).as_bool(),
                };
                let found = &mut *(found.0 as *mut Windows);
                found.entry(owner_of(hwnd)).or_default().push(window);
            }
        }
        true.into()
    }
    let mut found = Windows::new();
    // SAFETY: `found` outlives the call, which invokes the callback synchronously.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut found as isize)) };
    found
}

/// The process behind a window. Store apps live inside a frame of another process.
fn owner_of(hwnd: HWND) -> u32 {
    let pid_of = |hwnd: HWND| {
        let mut pid = 0;
        // SAFETY: a valid out-pointer; a stale handle leaves it 0.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        pid
    };
    let mut class = [0u16; 64];
    // SAFETY: the buffer comes with its size.
    let length = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
    if String::from_utf16_lossy(&class[..length]) == "ApplicationFrameWindow" {
        // SAFETY: a constant string; the handle is passed by value.
        let inside = unsafe {
            FindWindowExW(Some(hwnd), None, w!("Windows.UI.Core.CoreWindow"), PCWSTR::null())
        };
        if let Ok(inside) = inside {
            return pid_of(inside);
        }
    }
    pid_of(hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_programs_say_what_they_are() {
        let (title, company) = version_texts(r"C:\Windows\explorer.exe");
        assert!(!title.unwrap().is_empty());
        assert!(company.unwrap().contains("Microsoft"));
        assert_eq!(version_texts(r"C:\no such file.exe"), (None, None));
    }

    #[test]
    fn details_of_this_process() {
        let me = look_at(std::process::id(), &mut Files::default(), &mut Accounts::default());
        assert!(me.path.unwrap().to_lowercase().ends_with(".exe"));
        assert!(me.command.unwrap().contains("rs_tasks"));
        assert!(!me.user.unwrap().is_empty() && me.elevated.is_some());
        assert_eq!(me.architecture, "x64");
    }
}
