//! Startup programs. explorer.exe starts them when it is the shell; `userinit.exe` does not.
//!
//! They are started by the supervisor, which is not a member of its own job, so they survive it.

use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    time::Duration,
};

use rs_ipc::handle::Handle;
use rs_ui::shell;
use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HANDLE, LUID},
        Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_STATISTICS, TokenStatistics},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Environment::ExpandEnvironmentStringsW,
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_BINARY,
                RegCloseKey, RegDeleteKeyValueW, RegEnumValueW, RegGetValueW, RegOpenKeyExW,
            },
            Threading::{
                CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetCurrentProcess, OpenProcessToken,
                PROCESS_INFORMATION, STARTUPINFOW,
            },
        },
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
/// Where Task Manager and Settings remember what the user turned off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

/// After the desktop and the bar have appeared, which still have some icons to fetch.
const INITIAL_DELAY: Duration = Duration::from_secs(1);
/// Between two programs, so that they do not all fight for the disk at once.
const PAUSE: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    /// A command line from the registry.
    Command(String),
    /// A shortcut or file in a Startup folder.
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    name: String,
    source: &'static str,
    enabled: bool,
    /// From `RunOnce`: to be removed before it runs.
    once: bool,
    action: Action,
}

/// Starts everything on a thread of its own, once per sign-in.
pub fn start() {
    match first_time_in_this_logon() {
        Ok(true) => {}
        Ok(false) => {
            tracing::info!("startup programs already ran in this session");
            return;
        }
        // Starting them twice is worse than not at all.
        Err(error) => {
            tracing::error!(%error, "cannot tell whether startup programs already ran");
            return;
        }
    }
    let result = std::thread::Builder::new().name("autorun".into()).spawn(|| {
        std::thread::sleep(INITIAL_DELAY);
        // SAFETY: initializes COM for this thread, for shortcuts; paired with CoUninitialize.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        for item in items() {
            if item.enabled {
                run(&item);
                std::thread::sleep(PAUSE);
            } else {
                tracing::info!(item.name, item.source, "startup program is turned off");
            }
        }
        if com.is_ok() {
            // SAFETY: pairs with the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    });
    if let Err(error) = result {
        tracing::error!(%error, "could not start the autorun thread");
    }
}

/// For `--list-autorun`: what would run, without running it.
pub fn describe() -> String {
    let lines: Vec<String> = items()
        .iter()
        .map(|item| {
            let state = if item.enabled { "on " } else { "off" };
            let what = match &item.action {
                Action::Command(command) => command.clone(),
                Action::File(path) => path.display().to_string(),
            };
            format!("{state}  {:<14} {}  ->  {what}", item.source, item.name)
        })
        .collect();
    if lines.is_empty() { "no startup programs".to_owned() } else { lines.join("\n") }
}

fn run(item: &Item) {
    if item.once
        && let Err(error) = delete_value(RUN_ONCE, &item.name)
    {
        // It would run again at every sign-in.
        tracing::warn!(%error, item.name, "skipped: cannot remove the RunOnce entry");
        return;
    }
    let result = match &item.action {
        Action::File(path) => shell::launch_unasked(&path.display().to_string(), ""),
        // CreateProcess cannot ask for elevation or look up registered program names, and the
        // shell can. On the other hand it needs the program and its arguments separately. Some
        // programs keep other things here, such as numbers, which Windows ignores as well.
        Action::Command(command) => create_process(command).or_else(|_| {
            let (program, arguments) = split_command(command, |path| Path::new(path).is_file());
            shell::launch_unasked(&program, &arguments)
        }),
    };
    match result {
        Ok(()) => tracing::info!(item.name, item.source, "started"),
        Err(error) => tracing::warn!(%error, item.name, item.source, "could not start it"),
    }
}

fn create_process(command: &str) -> windows::core::Result<()> {
    let mut command: Vec<u16> = command.encode_utf16().chain([0]).collect();
    let directory = std::env::var("USERPROFILE").map(HSTRING::from).unwrap_or_default();
    let directory = if directory.is_empty() { PCWSTR::null() } else { PCWSTR(directory.as_ptr()) };
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: `command` is a mutable NUL-terminated buffer, and all pointers outlive the call.
    // No handles are inherited. Both returned handles are ours and closed at once.
    unsafe {
        CreateProcessW(
            None,
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT,
            None,
            directory,
            &startup,
            &mut info,
        )?;
        drop(Handle::from_raw(info.hThread));
        drop(Handle::from_raw(info.hProcess));
    }
    Ok(())
}

/// Splits a command line into program and arguments. Many entries have paths with spaces and
/// no quotes, so the shortest prefix that is a file wins, as in `CreateProcess`.
fn split_command(command: &str, is_file: impl Fn(&str) -> bool) -> (String, String) {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        let (program, arguments) = rest.split_once('"').unwrap_or((rest, ""));
        return (program.to_owned(), arguments.trim().to_owned());
    }
    let ends = command.match_indices(' ').map(|(index, _)| index).chain([command.len()]);
    for end in ends {
        let (program, arguments) = command.split_at(end);
        if is_file(program) || is_file(&format!("{program}.exe")) {
            return (program.to_owned(), arguments.trim().to_owned());
        }
    }
    let (program, arguments) = command.split_once(' ').unwrap_or((command, ""));
    (program.to_owned(), arguments.trim().to_owned())
}

fn items() -> Vec<Item> {
    let mut items = Vec::new();
    let mut registry = |root: HKEY, key: &str, approved: &str, source, once| {
        for (name, command) in values(root, key) {
            let enabled = once || is_approved(root, approved, &name);
            let action = Action::Command(expand(&command));
            items.push(Item { name, source, enabled, once, action });
        }
    };
    // RunOnce of the machine is left to Windows: it needs administrator rights.
    registry(HKEY_CURRENT_USER, RUN_ONCE, "", "HKCU RunOnce", true);
    registry(HKEY_LOCAL_MACHINE, RUN, "Run", "HKLM Run", false);
    registry(HKEY_LOCAL_MACHINE, RUN_32, "Run32", "HKLM Run (32)", false);
    registry(HKEY_CURRENT_USER, RUN, "Run", "HKCU Run", false);

    let folders = [
        ("ProgramData", HKEY_LOCAL_MACHINE, "Startup (all)"),
        ("APPDATA", HKEY_CURRENT_USER, "Startup"),
    ];
    for (variable, root, source) in folders {
        let Some(base) = std::env::var_os(variable) else { continue };
        let folder = PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        let Ok(entries) = std::fs::read_dir(folder) else { continue };
        for path in entries.flatten().map(|entry| entry.path()) {
            let Some(name) = path.file_name().map(|name| name.to_string_lossy().into_owned())
            else {
                continue;
            };
            if path.is_file() && !name.eq_ignore_ascii_case("desktop.ini") {
                let enabled = is_approved(root, "StartupFolder", &name);
                items.push(Item { name, source, enabled, once: false, action: Action::File(path) });
            }
        }
    }
    items
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by RegOpenKeyExW and closed only here.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

/// All string values of a key. A missing key has none.
fn values(root: HKEY, key: &str) -> Vec<(String, String)> {
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    let mut raw = HKEY::default();
    // SAFETY: the name is a valid string and `raw` a valid out-pointer.
    if unsafe { RegOpenKeyExW(root, &HSTRING::from(key), None, KEY_READ, &mut raw) }
        != ERROR_SUCCESS
    {
        return Vec::new();
    }
    let key = Key(raw);
    // Documented maximum for names, and more than Windows accepts as a command line.
    let mut name = vec![0u16; 16_384];
    let mut data = vec![0u16; 32_768];
    let mut found = Vec::new();
    for index in 0.. {
        let mut name_length = name.len() as u32;
        let mut data_bytes = (data.len() * 2) as u32;
        let mut kind = 0;
        // SAFETY: both buffers are writable and their sizes are passed in the documented units:
        // characters for the name, bytes for the data.
        let result = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_length,
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr().cast()),
                Some(&mut data_bytes),
            )
        };
        if result != ERROR_SUCCESS {
            break; // the end, or a value too long to be a command
        }
        if kind == REG_SZ || kind == REG_EXPAND_SZ {
            let text = &data[..data_bytes as usize / 2];
            // The data may or may not end with NUL.
            let end = text.iter().position(|&unit| unit == 0).unwrap_or(text.len());
            let command = String::from_utf16_lossy(&text[..end]);
            if !command.trim().is_empty() {
                found.push((String::from_utf16_lossy(&name[..name_length as usize]), command));
            }
        }
    }
    found
}

fn is_approved(root: HKEY, group: &str, name: &str) -> bool {
    let mut data = [0u8; 12];
    let mut size = data.len() as u32;
    // SAFETY: the names are valid strings; the buffer size is passed with the buffer.
    let result = unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(format!(r"{APPROVED}\{group}")),
            &HSTRING::from(name),
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    // No entry: never touched, so on.
    result != ERROR_SUCCESS || approved_state(&data)
}

/// An odd first byte means turned off; the rest is the time of the change.
fn approved_state(data: &[u8]) -> bool {
    data.first().is_none_or(|state| state & 1 == 0)
}

fn delete_value(key: &str, name: &str) -> windows::core::Result<()> {
    // SAFETY: both names are valid strings.
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)).ok() }
}

fn expand(text: &str) -> String {
    let source = HSTRING::from(text);
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: the source is NUL-terminated and the buffer length is passed with the buffer.
    let length = unsafe { ExpandEnvironmentStringsW(&source, Some(&mut buffer)) } as usize;
    // The length includes the terminating NUL.
    if (1..=buffer.len()).contains(&length) {
        String::from_utf16_lossy(&buffer[..length - 1])
    } else {
        text.to_owned()
    }
}

/// Winlogon may restart the shell in the same session. The id of the logon tells the cases
/// apart, and survives in a file.
fn first_time_in_this_logon() -> std::io::Result<bool> {
    let id = logon_id()?;
    let current = (format!("{:x}-{:x}", id.HighPart, id.LowPart), boot_time());
    let folder = rs_ipc::paths::data_dir()?;
    let file = folder.join("autorun-session");
    if std::fs::read_to_string(&file).is_ok_and(|previous| same_logon(&previous, &current)) {
        return Ok(false);
    }
    std::fs::create_dir_all(folder)?;
    std::fs::write(file, format!("{} {}", current.0, current.1))?;
    Ok(true)
}

/// Logon ids start over with every boot, so the time of the boot has to match as well.
fn same_logon(previous: &str, (id, booted): &(String, u64)) -> bool {
    // The time is computed from two clocks that drift apart, and the user may set one.
    const TOLERANCE: u64 = 120;
    previous.split_once(' ').is_some_and(|(previous_id, time)| {
        previous_id == id
            && time.parse::<u64>().is_ok_and(|time| time.abs_diff(*booted) <= TOLERANCE)
    })
}

/// In seconds since 1970.
fn boot_time() -> u64 {
    // SAFETY: no arguments.
    let uptime = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
        .saturating_sub(uptime)
}

fn logon_id() -> windows::core::Result<LUID> {
    let mut raw = HANDLE::default();
    let mut statistics = TOKEN_STATISTICS::default();
    let mut length = 0;
    // SAFETY: the out-pointers are valid, the size describes `statistics`, and the token handle
    // is ours.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw)?;
        let token = Handle::from_raw(raw);
        GetTokenInformation(
            token.raw(),
            TokenStatistics,
            Some((&raw mut statistics).cast::<c_void>()),
            size_of_val(&statistics) as u32,
            &mut length,
        )?;
    }
    Ok(statistics.AuthenticationId)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_are_split_like_windows_does() {
        let files = [r"C:\Program Files\App\app.exe", r"C:\Tools\run"];
        let split = |command: &str| split_command(command, |path| files.contains(&path));
        let pair = |program: &str, arguments: &str| (program.to_owned(), arguments.to_owned());
        assert_eq!(split(r#""C:\x y\a.exe" --hidden"#), pair(r"C:\x y\a.exe", "--hidden"));
        assert_eq!(
            split(r"C:\Program Files\App\app.exe -silent -x"),
            pair(r"C:\Program Files\App\app.exe", "-silent -x")
        );
        assert_eq!(split(r"C:\Tools\run"), pair(r"C:\Tools\run", ""));
        assert_eq!(split("steam.exe -silent"), pair("steam.exe", "-silent"));
    }

    #[test]
    fn a_restarted_shell_is_the_same_logon() {
        let current = ("0-3e7".to_owned(), 1_000_000);
        assert!(same_logon("0-3e7 1000001", &current));
        assert!(!same_logon("0-3e7 900000", &current), "another boot");
        assert!(!same_logon("0-abc 1000000", &current), "another sign-in");
        assert!(!same_logon("", &current));
    }

    #[test]
    fn task_manager_states() {
        assert!(approved_state(&[2, 0, 0, 0]));
        assert!(approved_state(&[6, 0, 0, 0]));
        assert!(!approved_state(&[3, 0, 0, 0]));
        assert!(!approved_state(&[7, 0, 0, 0]));
    }

    #[test]
    fn environment_variables_are_expanded() {
        let root = std::env::var("SystemRoot").unwrap();
        assert_eq!(expand(r"%SystemRoot%\x.exe -a"), format!(r"{root}\x.exe -a"));
    }
}
