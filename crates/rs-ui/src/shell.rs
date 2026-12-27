//! Starting programs.

use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{host, redirect};

static REPLACE_EXPLORER: AtomicBool = AtomicBool::new(true);

/// Whether folders open in our own file manager. They do unless told otherwise.
pub fn replace_explorer(replace: bool) {
    REPLACE_EXPLORER.store(replace, Ordering::Relaxed);
}

use windows::{
    Win32::{
        Foundation::ERROR_FILE_NOT_FOUND,
        Storage::FileSystem::GetLongPathNameW,
        System::Com::CoTaskMemFree,
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::{
            Shell::{
                BHID_EnumItems, IEnumShellItems, ILFree, ILGetSize, IShellItem,
                SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC,
                SHCreateItemFromIDList, SHCreateItemFromParsingName, SHCreateItemFromRelativeName,
                SHELLEXECUTEINFOW, SHGetIDListFromObject, SIGDN_DESKTOPABSOLUTEPARSING,
                ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

/// Opens a program, shortcut, document or `shell:AppsFolder\...` item like a double click.
///
/// May block for a while, so not for a UI thread. The thread should have COM initialized.
/// Windows itself tells the user about errors. The program does not join the supervisor's job,
/// see `Job` in `rs-shell-boot`.
pub fn launch(what: &str) -> windows::core::Result<()> {
    launch_with(what, "")?;
    if what != SWITCH {
        remember(what);
    }
    Ok(())
}

/// Puts a file on the list of recent files, which every program and our Start show. That is a
/// task of explorer.exe: without it `SHAddToRecentDocs` does nothing.
fn remember(what: &str) {
    const PROGRAMS: [&str; 10] =
        ["exe", "lnk", "bat", "cmd", "com", "msi", "url", "scr", "msc", "cpl"];
    let path = std::path::Path::new(what);
    let Some(kind) = path.extension().and_then(|kind| kind.to_str()) else { return };
    if PROGRAMS.contains(&kind.to_lowercase().as_str())
        || !path.is_absolute()
        || explorer_is_running()
        || !keeps_recent_files()
        || !path.is_file()
    {
        return;
    }
    let Some(roaming) = std::env::var_os("APPDATA") else { return };
    let folder = std::path::Path::new(&roaming).join(r"Microsoft\Windows\Recent");
    if let Err(error) = keep_link(&folder, path) {
        tracing::warn!(%error, "a file is missing from the recent ones");
    }
}

/// Names it as Windows does: `report.pdf.lnk`, and `report (2).pdf.lnk` for another file with the
/// same name. An old shortcut becomes new again.
fn keep_link(folder: &std::path::Path, target: &std::path::Path) -> windows::core::Result<()> {
    const MOST: u32 = 50;
    let part = |part: Option<&std::ffi::OsStr>| part.unwrap_or_default().display().to_string();
    // Shortcuts know the long name of what was `PROGRA~1`.
    let target = &long_name(target);
    let (stem, kind) = (part(target.file_stem()), part(target.extension()));
    let what = target.display().to_string();
    let file = (1..MOST)
        .map(|number| {
            let number = if number == 1 { String::new() } else { format!(" ({number})") };
            folder.join(format!("{stem}{number}.{kind}.lnk")).display().to_string()
        })
        .find(|file| {
            !std::path::Path::new(file).exists()
                || redirect::read_link(file).is_ok_and(|(to, _)| to.eq_ignore_ascii_case(&what))
        });
    file.map_or(Ok(()), |file| redirect::write_link(&file, &what, ""))
}

fn long_name(path: &std::path::Path) -> std::path::PathBuf {
    let mut buffer = [0u16; 1024];
    // SAFETY: the string outlives the call, and the length is passed with the buffer.
    let length = unsafe { GetLongPathNameW(&HSTRING::from(path), Some(&mut buffer)) } as usize;
    if length == 0 || length > buffer.len() {
        return path.to_owned();
    }
    String::from_utf16_lossy(&buffer[..length]).into()
}

/// The switch "Show recently opened items" of Windows.
pub fn keeps_recent_files() -> bool {
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: static strings; pointer and size describe `value`, which stays as it is if there
    // is no such setting.
    unsafe {
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
            w!("Start_TrackDocs"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        );
    }
    value != 0
}

pub fn launch_with(what: &str, arguments: &str) -> windows::core::Result<()> {
    launch_quietly(what, arguments, 0)
}

/// The same for what nobody has just asked for. Windows shows no message if it cannot be started.
pub fn launch_unasked(what: &str, arguments: &str) -> windows::core::Result<()> {
    launch_quietly(what, arguments, SEE_MASK_FLAG_NO_UI)
}

/// The file that a shortcut leads to, such as one in the list of recent files. The program for it
/// may be one of ours. `None` for shortcuts of programs, which can say more than what to start.
fn document_behind(link: &str, arguments: &str) -> Option<String> {
    let kind = |path: &str| {
        let kind = std::path::Path::new(path).extension()?.to_str()?;
        Some(kind.to_lowercase())
    };
    if !arguments.is_empty() || kind(link)? != "lnk" {
        return None;
    }
    let (target, more) = redirect::read_link(link).ok()?;
    let is_program = ["exe", "com", "bat", "cmd", "msc", "lnk"].contains(&kind(&target)?.as_str());
    (!is_program && more.is_empty() && std::path::Path::new(&target).is_file()).then_some(target)
}

fn launch_quietly(what: &str, arguments: &str, flags: u32) -> windows::core::Result<()> {
    if what == SWITCH {
        return if is_borrowed() { come_back() } else { borrow_explorer("") };
    }
    let document = document_behind(what, arguments);
    let what = document.as_deref().unwrap_or(what);
    // The settings of Windows show no window without explorer.exe.
    if let Some(page) = settings_page(what)
        && let Some(program) = settings()
    {
        return execute(&program, page, "", flags);
    }
    #[cfg(feature = "kit")]
    if let Some((program, line)) = own_program(what, arguments) {
        return execute(&program, &line, "", flags);
    }
    // Folders open in our own file manager, also behind shortcuts such as "Windows Tools".
    if REPLACE_EXPLORER.load(Ordering::Relaxed)
        && let Some(program) = file_manager()
        && let Some(place) = redirect::to_files(what, arguments)
    {
        return execute(&program, &place, "", flags);
    }
    let needs = if explorer_is_running() { Needs::Nothing } else { needs(what) };
    if needs != Needs::Nothing && host::ensure() && needs == Needs::Frame {
        let known = host::frames();
        execute(what, arguments, "", flags)?;
        host::bring_forward(&known);
        return Ok(());
    }
    execute(what, arguments, "", flags)
}

/// Lets explorer.exe be the shell for a while, for apps whose windows only it can show, and opens
/// `what` then. Our bar stays, with a button to come back.
pub fn borrow_explorer(what: &str) -> windows::core::Result<()> {
    let program = neighbour("rs-shell-boot.exe")
        .ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_NOTIMPL))?;
    let what = what.replace('"', "");
    let arguments = if what.is_empty() {
        "--borrow-explorer".to_owned()
    } else {
        format!("--borrow-explorer \"{what}\"")
    };
    execute(&program, &arguments, "", 0)
}

/// Set for our bar while explorer.exe is the shell for a while.
pub const BORROWED: &str = "RS_SHELL_BORROWED";
/// Opened like a program: goes to explorer.exe for a while, or back again.
pub const SWITCH: &str = "rs-shell:switch";

pub fn is_borrowed() -> bool {
    std::env::var_os(BORROWED).is_some()
}

fn come_back() -> windows::core::Result<()> {
    let program = neighbour("rs-shell-boot.exe")
        .ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_NOTIMPL))?;
    execute(&program, "--come-back", "", 0)
}

/// `rs-apps.exe` and its arguments, if this is one of our small programs or an app of Windows
/// that would show no window.
#[cfg(feature = "kit")]
fn own_program(what: &str, arguments: &str) -> Option<(String, String)> {
    use crate::programs::{self, SCHEME};
    let apps = apps()?;
    if let Some(rest) = what.strip_prefix(SCHEME) {
        return Some((apps, format!("{rest} {arguments}").trim().to_owned()));
    }
    if explorer_is_running() {
        return None;
    }
    if what.to_lowercase().contains("microsoft.sechealthui") {
        return Some((settings()?, "windowsdefender".into()));
    }
    if let Some(program) = programs::instead_of(what) {
        return Some((apps, program.id.to_owned()));
    }
    // Songs and films often belong to an app that would stay invisible.
    if arguments.is_empty() && std::path::Path::new(what).is_file() {
        let program = programs::instead_of(&app_of(what)?)?;
        return Some((apps, format!("{} \"{what}\"", program.id)));
    }
    None
}

/// The board with widgets that belongs to Windows.
pub const WIDGETS: &str = "ms-widgetboard:";

/// Its program is an ordinary one, but only opens the window of another app.
fn is_xbox(what: &str) -> bool {
    let name = what.to_lowercase();
    name.contains(r"\microsoft.gamingapp_")
        || ["xbox:", "msxbox:"].iter().any(|scheme| name.starts_with(scheme))
}

/// What an app of the Microsoft Store needs to open.
#[derive(Clone, Copy, PartialEq)]
enum Needs {
    Nothing,
    /// [`host`] or explorer.exe has to start it.
    Host,
    /// They also have to show its window.
    Frame,
}

fn needs(what: &str) -> Needs {
    const APPS: &str = r"shell:AppsFolder\";
    if is_xbox(what) {
        return Needs::Frame;
    }
    if what == WIDGETS {
        return Needs::Host;
    }
    let of = |id: &str, otherwise: Needs| match id {
        id if !id.contains('!') => Needs::Nothing,
        id if is_uwp(&format!("{APPS}{id}")) => Needs::Frame,
        _ => otherwise,
    };
    let is_app = what.get(..APPS.len()).is_some_and(|start| start.eq_ignore_ascii_case(APPS));
    if is_app {
        return of(&what[APPS.len()..], Needs::Host);
    }
    // Windows starts the ordinary programs among them by itself for a file.
    app_of(what).map_or(Needs::Nothing, |id| of(&id, Needs::Nothing))
}

/// Whether Windows shows this app in a frame of its own. Needs COM.
fn is_uwp(app: &str) -> bool {
    use windows::{
        Win32::{Foundation::PROPERTYKEY, UI::Shell::IShellItem2},
        core::{GUID, Interface},
    };
    /// `PKEY_AppUserModel_HostEnvironment`
    const HOST: PROPERTYKEY =
        PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 14 };
    const UWP: u32 = 1;
    // SAFETY: the interface is alive and the key is a constant.
    let kind = item(app)
        .and_then(|item| item.cast::<IShellItem2>())
        .and_then(|item| unsafe { item.GetUInt32(&HOST) });
    kind == Ok(UWP)
}

/// The kind of a file, `.pdf`, or of an address, `mailto`. Windows keeps programs for both.
fn kind_of(what: &str) -> Option<String> {
    let path = std::path::Path::new(what);
    if path.is_absolute() {
        return Some(format!(".{}", path.extension()?.to_str()?));
    }
    let (scheme, _) = what.split_once(':')?;
    let valid = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
    let is_scheme = scheme.len() > 1 && scheme.chars().all(valid);
    (is_scheme && !scheme.eq_ignore_ascii_case("shell")).then(|| scheme.to_owned())
}

/// The id of the packaged app that opens this file or address.
fn app_of(what: &str) -> Option<String> {
    use windows::Win32::UI::Shell::{ASSOCF_NONE, ASSOCSTR_APPID, AssocQueryStringW};
    let kind = HSTRING::from(kind_of(what)?);
    let mut buffer = [0u16; 512];
    let mut length = buffer.len() as u32;
    // SAFETY: the strings outlive the call, and `length` is the size of the buffer.
    let result = unsafe {
        let buffer = Some(windows::core::PWSTR(buffer.as_mut_ptr()));
        AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_APPID, &kind, None, buffer, &mut length)
    };
    result.is_ok().then(|| {
        let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
        String::from_utf16_lossy(&buffer[..end])
    })
}

/// The page if this would open the settings of Windows.
fn settings_page(what: &str) -> Option<&str> {
    const SCHEME: &str = "ms-settings:";
    if what.to_lowercase().contains(r"\windows.immersivecontrolpanel_") {
        return Some("");
    }
    let start = what.get(..SCHEME.len())?;
    start.eq_ignore_ascii_case(SCHEME).then(|| &what[SCHEME.len()..])
}

/// The settings app of Windows, whatever else is installed.
pub fn windows_settings() -> windows::core::Result<()> {
    host::ensure();
    execute("ms-settings:", "", "", 0)
}

/// Whether explorer.exe is the shell of this session.
pub fn explorer_is_running() -> bool {
    // Its desktop. Folder windows alone have none.
    host::is_owner("explorer.exe")
}

/// Asks for administrator rights first.
pub fn launch_elevated(what: &str) -> windows::core::Result<()> {
    execute(what, "", "runas", 0)
}

/// Any action from a file's context menu, by its fixed name: `properties`, `openas`, `print`.
pub fn invoke(what: &str, verb: &str) -> windows::core::Result<()> {
    execute(what, "", verb, SEE_MASK_INVOKEIDLIST)
}

fn execute(what: &str, arguments: &str, verb: &str, flags: u32) -> windows::core::Result<()> {
    let file = HSTRING::from(what);
    let arguments = HSTRING::from(arguments);
    let verb = HSTRING::from(verb);
    // Programs expect to start in their own folder.
    let folder = std::path::Path::new(what)
        .parent()
        .filter(|folder| folder.is_absolute())
        .map(HSTRING::from)
        .unwrap_or_default();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The thread may end right after this call.
        fMask: SEE_MASK_NOASYNC | flags,
        lpVerb: if verb.is_empty() { PCWSTR::null() } else { PCWSTR(verb.as_ptr()) },
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        lpDirectory: if folder.is_empty() { PCWSTR::null() } else { PCWSTR(folder.as_ptr()) },
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` and the strings it points to outlive the call.
    unsafe { ShellExecuteExW(&mut info) }
}

/// Runs what someone typed: a program with arguments, a path or an address.
pub fn run_line(line: &str) -> windows::core::Result<()> {
    let (program, arguments) = split_command(line);
    launch_with(program, arguments)
}

/// The same for our own window, which tells about errors itself. Knows `%NAME%`. Programs get
/// administrator rights; folders, documents and addresses open as always.
pub fn try_line(line: &str) -> windows::core::Result<()> {
    let line = expand(line.trim());
    let (program, arguments) = split_command(&line);
    if is_program(program) && !is_replaced(program, arguments) {
        return execute(program, arguments, "runas", SEE_MASK_FLAG_NO_UI);
    }
    launch_quietly(program, arguments, SEE_MASK_FLAG_NO_UI)?;
    if arguments.is_empty() {
        remember(program);
    }
    Ok(())
}

/// A file that runs, or a plain name such as `notepad`.
fn is_program(what: &str) -> bool {
    const KINDS: [&str; 6] = ["exe", "com", "bat", "cmd", "msc", "cpl"];
    // `https://...`, `shell:...`, but not `C:\...`
    let is_address = what.find(':').is_some_and(|at| at > 1);
    let path = std::path::Path::new(what);
    if is_address || what.starts_with(r"\\") && path.extension().is_none() || path.is_dir() {
        return false;
    }
    match path.extension().and_then(|kind| kind.to_str()) {
        Some(kind) => KINDS.contains(&kind.to_lowercase().as_str()),
        None => !what.contains(['\\', '/']),
    }
}

/// Whether something of ours opens instead, which needs no such rights.
fn is_replaced(what: &str, arguments: &str) -> bool {
    #[cfg(feature = "kit")]
    if own_program(what, arguments).is_some() {
        return true;
    }
    REPLACE_EXPLORER.load(Ordering::Relaxed)
        && file_manager().is_some()
        && redirect::to_files(what, arguments).is_some()
}

/// The same, but asks for administrator rights first.
pub fn run_line_elevated(line: &str) -> windows::core::Result<()> {
    let (program, arguments) = split_command(line);
    execute(program, arguments, "runas", 0)
}

fn split_command(line: &str) -> (&str, &str) {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix('"')
        && let Some((program, arguments)) = rest.split_once('"')
    {
        return (program, arguments.trim());
    }
    // `C:\Program Files` is one path, not a program with an argument.
    if std::path::Path::new(line).exists() {
        return (line, "");
    }
    line.split_once(' ').map_or((line, ""), |(program, rest)| (program, rest.trim()))
}

/// Finds something by its path or by the name Windows gives it. Needs COM.
pub fn item(name: &str) -> windows::core::Result<IShellItem> {
    let find = |name: &str| {
        // SAFETY: the string outlives the call.
        unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(name), None) }
    };
    if is_on_device(name) {
        return known_item(name).or_else(|| find(name).ok()).map_or_else(|| look_for(name), Ok);
    }
    find(name).or_else(|error| {
        if (name.contains(':') && !name.starts_with("::{")) || name.starts_with('\\') {
            // Windows does not always look into an archive by itself.
            let inside = name.rsplit_once('\\').filter(|(parent, _)| parent.len() > 2);
            let Some((parent, child)) = inside else { return Err(error) };
            let parent = item(parent)?;
            // SAFETY: the string and the interface outlive the call.
            return unsafe { SHCreateItemFromRelativeName(&parent, &HSTRING::from(child), None) };
        }
        // Some folders only have a name with this prefix, and the tools in "Windows Tools" are
        // apps of the Start menu.
        find(&format!("shell:{name}"))
            .or_else(|_| find(&format!(r"shell:AppsFolder\{name}")))
            .map_err(|_| error)
    })
}

/// Where the things on phones and cameras are, by their names: as bytes, since every thread needs
/// interfaces of its own. Windows gives them names, but does not find them again by those.
static ON_DEVICES: Mutex<Option<HashMap<String, Vec<u8>>>> = Mutex::new(None);

/// This PC, then the path of the device itself.
pub fn is_on_device(name: &str) -> bool {
    name.starts_with("::{") && name.contains(r"}\\\?\")
}

/// So that [`item`] finds it at once. Only for what is on a device.
pub fn keep_item(name: &str, item: &IShellItem) {
    const MOST: usize = 50_000;
    if !is_on_device(name) {
        return;
    }
    // SAFETY: the interface is alive. The list is copied with the size Windows gives, then freed.
    let bytes = unsafe {
        let Ok(id) = SHGetIDListFromObject(item) else { return };
        let bytes = std::slice::from_raw_parts(id.cast::<u8>(), ILGetSize(Some(id)) as usize);
        let bytes = bytes.to_vec();
        ILFree(Some(id));
        bytes
    };
    if let Ok(mut known) = ON_DEVICES.lock() {
        let known = known.get_or_insert_with(HashMap::new);
        if known.len() >= MOST {
            known.clear();
        }
        known.insert(name.to_owned(), bytes);
    }
}

fn known_item(name: &str) -> Option<IShellItem> {
    let bytes = ON_DEVICES.lock().ok()?.as_ref()?.get(name)?.clone();
    // SAFETY: a complete list as Windows made it, which outlives the call.
    unsafe { SHCreateItemFromIDList(bytes.as_ptr().cast()) }.ok()
}

/// Goes there from folder to folder, as when somebody opens a new window.
fn look_for(name: &str) -> windows::core::Result<IShellItem> {
    let missing = || windows::core::Error::from_hresult(ERROR_FILE_NOT_FOUND.to_hresult());
    let (parent, _) = name.rsplit_once('\\').ok_or_else(missing)?;
    if !is_on_device(parent) {
        return Err(missing());
    }
    let parent = item(parent)?;
    // SAFETY: COM is initialized on this thread, the slice is valid for each call, and the text is
    // copied, then released.
    unsafe {
        let items: IEnumShellItems = parent.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut next = [None];
            items.Next(&mut next, None)?;
            let [Some(item)] = next else { return Err(missing()) };
            let text = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)?;
            let found = String::from_utf16_lossy(text.as_wide());
            CoTaskMemFree(Some(text.0.cast()));
            keep_item(&found, &item);
            if found == name {
                return Ok(item);
            }
        }
    }
}

/// Fills in `%SystemRoot%` and the like.
pub fn expand(text: &str) -> String {
    let mut buffer = vec![0u16; 2048];
    // SAFETY: the buffer comes with its length and the string outlives the call.
    let length = unsafe {
        windows::Win32::System::Environment::ExpandEnvironmentStringsW(
            &HSTRING::from(text),
            Some(&mut buffer),
        )
    } as usize;
    if length == 0 || length > buffer.len() {
        return text.to_owned();
    }
    String::from_utf16_lossy(&buffer[..length - 1])
}

/// Our own file manager, if it is installed next to this program.
pub fn file_manager() -> Option<String> {
    neighbour("rs-files.exe")
}

/// Our own task manager, or the one of Windows.
pub fn task_manager() -> String {
    neighbour("rs-tasks.exe").unwrap_or_else(|| "taskmgr.exe".into())
}

/// Our own settings, if they are installed next to this program.
pub fn settings() -> Option<String> {
    neighbour("rs-settings.exe")
}

/// Our own small programs.
pub fn apps() -> Option<String> {
    neighbour("rs-apps.exe")
}

/// The page with the solar system.
pub fn solar_system() -> Option<String> {
    neighbour("rs-orbit.exe")
}

fn neighbour(program: &str) -> Option<String> {
    let path = std::env::current_exe().ok()?.with_file_name(program);
    path.is_file().then(|| path.display().to_string())
}

/// Our own programs have no icon in their file. This is where theirs is found.
pub fn borrowed_icon(program: &str) -> Option<String> {
    let id = match program.rsplit('\\').next()?.to_lowercase().as_str() {
        "rs-files.exe" => "files",
        "rs-settings.exe" => "settings",
        "rs-tasks.exe" => "tasks",
        "rs-apps.exe" => "player",
        "rs-bar.exe" | "rs-desktop.exe" | "rs-launcher.exe" | "rs-shell-boot.exe"
        | "rs-orbit.exe" => "shell",
        _ => return None,
    };
    Some(format!("rs-apps:{id}"))
}

/// Opens the folder of `path` with the file selected.
pub fn show_in_folder(path: &str) -> windows::core::Result<()> {
    match file_manager() {
        Some(program) => launch_with(&program, &format!("--select \"{path}\"")),
        None => launch_with("explorer.exe", &format!("/select,\"{path}\"")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_files_get_a_shortcut() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let folder = std::env::temp_dir().join(format!("rs-ui-recent-{}", std::process::id()));
        let (one, two) = (folder.join(r"1\a.b.txt"), folder.join(r"2\a.b.txt"));
        for file in [&one, &two] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        for file in [&one, &two, &one, &two] {
            keep_link(&folder, file).unwrap();
        }
        let target =
            |name: &str| redirect::read_link(&folder.join(name).display().to_string()).unwrap().0;
        assert_eq!(target("a.b.txt.lnk"), long_name(&one).display().to_string());
        assert_eq!(target("a.b (2).txt.lnk"), long_name(&two).display().to_string());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 4, "none twice");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn our_programs_have_icons() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        for program in [r"C:\a\rs-files.exe", r"D:\RS-Tasks.exe", r"D:\rs-settings.exe"] {
            let icon = borrowed_icon(program).unwrap();
            assert!(crate::image::from_shell_item(&icon, 32).is_ok(), "{icon}");
        }
        assert_eq!(borrowed_icon(r"C:\a\notepad.exe"), None);
    }

    #[test]
    fn pages_of_the_settings() {
        assert_eq!(settings_page("ms-settings:display"), Some("display"));
        assert_eq!(settings_page("MS-Settings:"), Some(""));
        let app = r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft";
        assert_eq!(settings_page(app), Some(""));
        assert_eq!(settings_page("ms-screenclip:"), None);
        assert_eq!(settings_page("م"), None);
    }

    #[test]
    fn only_programs_get_more_rights() {
        for program in ["notepad", "regedit.exe", "services.msc", r"C:\Tools\a.BAT"] {
            assert!(is_program(program), "{program}");
        }
        for other in [
            r"C:\Windows",
            r"C:\a.txt",
            "https://example.com",
            "shell:Downloads",
            "ms-settings:display",
            r"\\server\share",
            r"C:\no\such",
        ] {
            assert!(!is_program(other), "{other}");
        }
    }

    #[test]
    fn commands_are_split_after_the_program() {
        assert_eq!(split_command("notepad a b.txt"), ("notepad", "a b.txt"));
        assert_eq!(split_command(r#""C:\a b\c.exe" -x "y z""#), (r"C:\a b\c.exe", r#"-x "y z""#));
        assert_eq!(split_command("https://example.com"), ("https://example.com", ""));
        assert_eq!(split_command(r"C:\Program Files"), (r"C:\Program Files", ""));
    }
}
