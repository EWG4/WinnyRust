//! Finds out which program a window belongs to and what its icon looks like.
//!
//! All of it runs on a worker thread: asking a window for its icon waits for that program, and
//! the shell reads files. The bar shows the answer when it arrives.

use std::{
    ffi::c_void,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
};

use rs_ui::{
    image::{self, Icon},
    programs::{self, SCHEME},
    shell,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, PROPERTYKEY, WPARAM},
        Storage::{
            EnhancedStorage::PKEY_AppUserModel_ID, FileSystem::WIN32_FIND_DATAW,
            Packaging::Appx::GetApplicationUserModelId,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
                StructuredStorage::PropVariantToStringAlloc,
            },
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
        UI::{
            Shell::{
                IShellItem2, IShellLinkW, PropertiesSystem::IPropertyStore,
                PropertiesSystem::SHGetPropertyStoreForWindow, ShellLink,
            },
            WindowsAndMessaging::{
                GCLP_HICON, GetClassLongPtrW, GetClassNameW, HICON, ICON_BIG, ICON_SMALL2,
                PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETICON,
            },
        },
    },
    core::{GUID, HSTRING, Interface, PWSTR},
};

use crate::windows_list::process_id;

const ICON_TIMEOUT_MS: u32 = 200;

/// Large enough for the bar at 200% scaling.
const ICON_SIZE: u32 = 48;

/// What groups windows into one button.
#[derive(Debug, Clone, PartialEq)]
pub struct AppInfo {
    /// The lowercase program path, or the app id of a UWP app.
    pub key: String,
    /// What to launch for another window.
    pub launch: String,
    pub icon: Option<Icon>,
}

/// A program the user pinned to the Windows taskbar.
#[derive(Debug, Clone, PartialEq)]
pub struct Pin {
    /// As it is written in the configuration.
    pub path: String,
    pub name: String,
    pub app: AppInfo,
}

pub enum Job {
    /// Paths from the configuration, or what is pinned in Windows. `true` if our file manager
    /// takes the place of File Explorer.
    Pins(Option<Vec<String>>, bool),
    /// The window handle as an integer, because it crosses threads.
    Window(isize),
    Launch(String),
    /// With arguments.
    Open(String, String),
    LaunchElevated(String),
    /// Shows the file in its folder.
    ShowFile(String),
}

pub enum Answer {
    Pins(Vec<Pin>),
    Window(isize, AppInfo),
}

pub struct Worker {
    jobs: Sender<Job>,
}

impl Worker {
    /// `message` is posted to `target` whenever an answer is ready.
    pub fn start(target: HWND, message: u32) -> std::io::Result<(Self, Receiver<Answer>)> {
        let (jobs, inbox) = mpsc::channel();
        let (answers, results) = mpsc::channel();
        let target = target.0 as isize;
        std::thread::Builder::new().name("icons".into()).spawn(move || {
            // SAFETY: initializes COM for this thread; paired with CoUninitialize below, after
            // every COM object of the loop is gone.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            while let Ok(job) = inbox.recv() {
                let answer = match job {
                    Job::Pins(list, own_files) => {
                        let list = list.unwrap_or_else(windows_pins);
                        let pins = list.iter().map(|path| pin(path, own_files));
                        Answer::Pins(unique(pins))
                    }
                    Job::Window(window) => {
                        let hwnd = HWND(window as *mut c_void);
                        Answer::Window(window, inspect(hwnd))
                    }
                    // On a thread of its own: Windows may ask something first, and nothing else has
                    // to wait for the answer. Nor does this wait for slow icons.
                    job => {
                        let spawned = std::thread::Builder::new()
                            .name("start".into())
                            .spawn(move || start(job));
                        if let Err(error) = spawned {
                            tracing::error!(%error, "could not start a thread");
                        }
                        continue;
                    }
                };
                if answers.send(answer).is_err() {
                    break;
                }
                // SAFETY: posting from another thread is allowed; no pointers involved.
                let _ = unsafe {
                    let target = HWND(target as *mut c_void);
                    PostMessageW(Some(target), message, WPARAM(0), LPARAM(0))
                };
            }
            if com.is_ok() {
                // SAFETY: pairs with the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
        })?;
        Ok((Self { jobs }, results))
    }

    pub fn sender(&self) -> Sender<Job> {
        self.jobs.clone()
    }

    pub fn request(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            tracing::error!("the icon thread has stopped");
        }
    }
}

fn start(job: Job) {
    // SAFETY: COM for this short-lived thread; paired with CoUninitialize below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    match job {
        Job::Launch(what) => report(shell::launch(&what), &what),
        Job::Open(what, arguments) => report(shell::launch_with(&what, &arguments), &what),
        Job::LaunchElevated(what) => report(shell::launch_elevated(&what), &what),
        Job::ShowFile(path) => report(shell::show_in_folder(&path), &path),
        Job::Pins(..) | Job::Window(_) => {}
    }
    if com.is_ok() {
        // SAFETY: pairs with the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
}

fn report(result: windows::core::Result<()>, what: &str) {
    if let Err(error) = result {
        tracing::warn!(%error, what, "could not start it");
    }
}

fn inspect(hwnd: HWND) -> AppInfo {
    let app = look_at(hwnd);
    AppInfo { icon: app.icon.map(even), ..app }
}

/// All icons of the bar look equally large.
fn even(icon: Icon) -> Icon {
    Icon::from(icon.image.trimmed())
}

fn look_at(hwnd: HWND) -> AppInfo {
    let mut class = [0u16; 64];
    // SAFETY: the buffer length is passed with it.
    let length = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    if String::from_utf16_lossy(&class[..length]) == "ApplicationFrameWindow"
        && let Some(id) = app_user_model_id(hwnd)
    {
        // The process is a host shared by all UWP apps, so it says nothing about this one.
        let item = format!(r"shell:AppsFolder\{id}");
        let icon = shell_icon(&item);
        return AppInfo { key: id.to_lowercase(), launch: item, icon };
    }
    let path = process_path(process_id(hwnd));
    // Our small programs share one file, but not one button.
    if let Some(program) = app_user_model_id(hwnd)
        .filter(|_| {
            path.as_ref().is_some_and(|path| path.to_lowercase().ends_with(r"\rs-apps.exe"))
        })
        .and_then(|id| programs::find(id.strip_prefix("rs-apps.")?))
    {
        let launch = program.launch();
        let icon = Some(program.icon(ICON_SIZE as usize).into());
        return AppInfo { key: launch.clone(), launch, icon };
    }
    // An app made from a web page runs in the browser, but has its own icon and button.
    let web_app = app_user_model_id(hwnd).filter(|id| id.contains("_crx_"));
    let own = window_icon(hwnd);
    let is_small = own.as_ref().is_none_or(|icon| icon.image.width < ICON_SIZE as usize);
    let icon = match &path {
        // Most windows only offer 32 pixels; the program file has more.
        Some(path) if is_small && web_app.is_none() && !is_host(path) => {
            let borrowed = shell::borrowed_icon(path);
            // The file of a packaged program often has no icon. Its package has one.
            let packaged = path
                .contains(r"\WindowsApps\")
                .then(|| packaged_id(process_id(hwnd)))
                .flatten()
                .and_then(|id| shell_icon(&format!(r"shell:AppsFolder\{id}")));
            packaged.or_else(|| shell_icon(borrowed.as_deref().unwrap_or(path))).or(own)
        }
        _ => own,
    };
    match path {
        Some(path) => {
            let key = web_app.map_or_else(|| key_of(&path), |id| id.to_lowercase());
            AppInfo { key, launch: path, icon }
        }
        // Protected processes hide their path. Such a window gets a button of its own.
        None => AppInfo { key: format!("window {:?}", hwnd.0), launch: String::new(), icon },
    }
}

/// Programs that show windows for others, whose own icon would say nothing.
fn is_host(path: &str) -> bool {
    let file = path.rsplit('\\').next().unwrap_or_default().to_lowercase();
    [
        "java.exe",
        "javaw.exe",
        "python.exe",
        "pythonw.exe",
        "mmc.exe",
        "rundll32.exe",
        "rs-files.exe",
        "rs-tasks.exe",
    ]
    .contains(&file.as_str())
}

fn explorer_path() -> String {
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{windows}\explorer.exe")
}

/// Folder windows share one button, whichever file manager they belong to.
fn key_of(path: &str) -> String {
    let path = path.to_lowercase();
    if path.ends_with(r"\rs-files.exe") { explorer_path().to_lowercase() } else { path }
}

pub fn app_user_model_id(hwnd: HWND) -> Option<String> {
    // SAFETY: COM is initialized on this thread. The string is copied, then freed as documented.
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let text = PropVariantToStringAlloc(&value).ok()?;
        let id = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const c_void));
        (!id.is_empty()).then_some(id)
    }
}

/// The id of the package a process belongs to.
fn packaged_id(pid: u32) -> Option<String> {
    // SAFETY: the handle is ours and closed once; `length` is the size of the buffer.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 256];
        let mut length = buffer.len() as u32;
        let id = PWSTR(buffer.as_mut_ptr());
        let result = GetApplicationUserModelId(process, &mut length, Some(id));
        let _ = CloseHandle(process);
        result.is_ok().then(|| String::from_utf16_lossy(&buffer[..(length.max(1) - 1) as usize]))
    }
}

pub fn process_path(pid: u32) -> Option<String> {
    // SAFETY: the handle is ours and closed once; `length` is the size of the buffer.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let text = PWSTR(buffer.as_mut_ptr());
        let result = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, text, &mut length);
        let _ = CloseHandle(process);
        result.ok()?;
        Some(String::from_utf16_lossy(&buffer[..length as usize]))
    }
}

/// What a program calls itself, such as "Google Chrome".
pub fn description(path: &str) -> Option<String> {
    const DESCRIPTION: PROPERTYKEY =
        PROPERTYKEY { fmtid: GUID::from_u128(0x0cef7d53_fa64_11d1_a203_0000f81fedee), pid: 3 };
    // SAFETY: COM is initialized on this thread. The string is copied, then freed as documented.
    unsafe {
        let item: IShellItem2 = shell::item(path).ok()?.cast().ok()?;
        let text = item.GetString(&DESCRIPTION).ok()?;
        let name = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const c_void));
        (!name.trim().is_empty()).then(|| name.trim().to_owned())
    }
}

fn window_icon(hwnd: HWND) -> Option<Icon> {
    let ask = |kind: u32| {
        let mut result = 0;
        // SAFETY: `result` is a valid out-pointer. The time limit covers hung programs.
        unsafe {
            let kind = WPARAM(kind as usize);
            let time = ICON_TIMEOUT_MS;
            let result = Some(&raw mut result);
            SendMessageTimeoutW(hwnd, WM_GETICON, kind, LPARAM(0), SMTO_ABORTIFHUNG, time, result)
        };
        result
    };
    let mut handle = ask(ICON_BIG);
    if handle == 0 {
        // SAFETY: reads a value; a stale window gives 0.
        handle = unsafe { GetClassLongPtrW(hwnd, GCLP_HICON) };
    }
    if handle == 0 {
        handle = ask(ICON_SMALL2);
    }
    if handle == 0 {
        return None;
    }
    image::from_hicon(HICON(handle as *mut c_void)).map(Icon::from)
}

fn shell_icon(item: &str) -> Option<Icon> {
    image::from_shell_item(item, ICON_SIZE)
        .inspect_err(|error| tracing::debug!(%error, item, "no icon"))
        .ok()
        .map(Icon::from)
}

/// Shortcuts of desktop programs pinned to the Windows taskbar. Windows keeps pinned Store apps
/// and the order in an undocumented registry format, so those are not available.
fn windows_pins() -> Vec<String> {
    let Some(roaming) = std::env::var_os("APPDATA") else { return Vec::new() };
    let folder = PathBuf::from(roaming)
        .join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut links: Vec<String> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("lnk")))
        .map(|path| path.display().to_string())
        .collect();
    links.sort();
    links
}

/// The first of several pins for the same program.
fn unique(pins: impl Iterator<Item = Pin>) -> Vec<Pin> {
    let mut unique: Vec<Pin> = Vec::new();
    for pin in pins {
        if !unique.iter().any(|known| known.app.key == pin.app.key) {
            unique.push(pin);
        }
    }
    unique
}

fn pin(path: &str, own_files: bool) -> Pin {
    let Pin { path, name, app } = look_up(path, own_files);
    Pin { path, name, app: AppInfo { icon: app.icon.map(even), ..app } }
}

fn look_up(path: &str, own_files: bool) -> Pin {
    if let Some(id) = path.strip_prefix(r"shell:AppsFolder\") {
        let name = id.split(['!', '_']).next().unwrap_or(id);
        let name = name.rsplit('.').next().unwrap_or(name).to_owned();
        let app = AppInfo { key: id.to_lowercase(), launch: path.into(), icon: shell_icon(path) };
        return Pin { path: path.into(), name, app };
    }
    if let Some(program) = path.strip_prefix(SCHEME).and_then(programs::find) {
        let icon = Some(program.icon(ICON_SIZE as usize).into());
        let app = AppInfo { key: program.launch(), launch: program.launch(), icon };
        return Pin { path: path.into(), name: program.name.into(), app };
    }
    let file = PathBuf::from(path);
    let is_link = file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("lnk"));
    let target = if is_link {
        match link_target(path) {
            Ok(target) if !target.is_empty() => target,
            // The File Explorer shortcut points to a folder, not to a program.
            _ => explorer_path(),
        }
    } else {
        path.to_owned()
    };
    let key = key_of(&target);
    let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let is_files = key == explorer_path().to_lowercase();
    let launch = match shell::file_manager() {
        Some(program) if is_files && own_files => program,
        _ => path.to_owned(),
    };
    let borrowed = shell::borrowed_icon(&target);
    let icon = shell_icon(match &borrowed {
        Some(program) => program,
        // What opens is ours, so it looks like ours.
        None if is_files && own_files && shell::file_manager().is_some() => "rs-apps:files",
        None if is_files => &key,
        None => path,
    });
    let name = match name.as_str() {
        "rs-files" => "Files".into(),
        "rs-tasks" => "Task Manager".into(),
        _ => name,
    };
    Pin { path: path.into(), name, app: AppInfo { key, icon, launch } }
}

fn link_target(link: &str) -> windows::core::Result<String> {
    let mut buffer = [0u16; 1024];
    let mut unused = WIN32_FIND_DATAW::default();
    // SAFETY: COM is initialized on this thread, and strings and buffers outlive the calls.
    unsafe {
        let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell_link.cast::<IPersistFile>()?.Load(&HSTRING::from(link), STGM_READ)?;
        shell_link.GetPath(&mut buffer, &mut unused, 0)?;
    }
    let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(0);
    Ok(String::from_utf16_lossy(&buffer[..end]))
}
