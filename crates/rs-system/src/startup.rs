//! Programs that start with Windows, and the switch that Windows' own Task Manager uses.

use std::{collections::HashMap, path::PathBuf};

use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, FILETIME},
        Storage::Packaging::Appx::GetPackagesByPackageFamily,
        System::{
            Com::CoTaskMemFree,
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_BINARY,
                REG_DWORD, REG_OPTION_NON_VOLATILE, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
                RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
            },
            SystemInformation::GetSystemTimeAsFileTime,
        },
        UI::Shell::{
            BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT,
            SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, Result},
};

use crate::registry;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const PACKAGES: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

#[derive(Debug, Clone, PartialEq)]
pub struct Startup {
    /// How it is called in the registry, or the file name of the shortcut.
    pub name: String,
    pub command: String,
    /// The program file, if it can be told from the command.
    pub program: Option<String>,
    pub enabled: bool,
    /// For every user of the computer. Changing it needs administrator rights.
    pub shared: bool,
    pub publisher: Option<String>,
    /// What has its icon, if that is not the program file.
    pub icon: Option<String>,
    /// How much it slowed down the last start, if Windows lets us read that.
    pub impact: Option<Impact>,
    group: Group,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Impact {
    None,
    Low,
    Medium,
    High,
}

impl Impact {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }

    /// The limits Windows uses: microseconds of processor time and bytes from the disk.
    fn new(time: u64, bytes: u64) -> Self {
        match (time, bytes) {
            (1_000_000.., _) | (_, 3_000_000..) => Self::High,
            (300_000.., _) | (_, 300_000..) => Self::Medium,
            _ => Self::Low,
        }
    }
}

/// Where Windows keeps the switch.
#[derive(Debug, Clone, PartialEq)]
enum Group {
    /// A key below `StartupApproved`.
    Approved(&'static str),
    /// The key of a task that belongs to a packaged app.
    Package(String),
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn open(root: HKEY, path: &str) -> Option<Key> {
    let mut key = HKEY::default();
    // SAFETY: the string outlives the call and `key` is a valid out-pointer.
    let result = unsafe { RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_READ, &mut key) };
    (result == ERROR_SUCCESS).then_some(Key(key))
}

fn values(root: HKEY, path: &str) -> Vec<(String, String)> {
    let Some(key) = open(root, path) else { return Vec::new() };
    let mut found = Vec::new();
    for index in 0.. {
        let mut name = [0u16; 512];
        let mut name_length = name.len() as u32;
        let mut data = vec![0u16; 4096];
        let mut size = (data.len() * 2) as u32;
        // SAFETY: every buffer comes with its size.
        let result = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_length,
                None,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if result != ERROR_SUCCESS {
            break;
        }
        let end = data.iter().position(|&unit| unit == 0).unwrap_or(0);
        let command = String::from_utf16_lossy(&data[..end]);
        let name = String::from_utf16_lossy(&name[..name_length as usize]);
        if !command.is_empty() && !name.is_empty() {
            found.push((name, command));
        }
    }
    found
}

/// The first byte is even while the program is allowed to start. Without a value it is.
fn is_enabled(root: HKEY, group: &str, name: &str) -> bool {
    let Some(key) = open(root, &format!(r"{APPROVED}\{group}")) else { return true };
    let mut data = [0u8; 12];
    let mut size = data.len() as u32;
    // SAFETY: pointer and size describe `data`.
    let result = unsafe {
        let data = Some(data.as_mut_ptr());
        RegQueryValueExW(key.0, &HSTRING::from(name), None, None, data, Some(&mut size))
    };
    result != ERROR_SUCCESS || data[0] & 1 == 0
}

/// `"C:\a b\c.exe" -x` and `C:\a b\c.exe -x` both start `C:\a b\c.exe`.
fn program_in(command: &str) -> Option<String> {
    let command = expand(command);
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split_once('"').map(|(program, _)| program.to_owned());
    }
    let lower = command.to_lowercase();
    lower.find(".exe").map(|at| command[..at + 4].to_owned())
}

fn expand(text: &str) -> String {
    let mut result = String::new();
    for (index, part) in text.split('%').enumerate() {
        match std::env::var(part) {
            Ok(value) if index % 2 == 1 => result.push_str(&value),
            _ if index % 2 == 1 => result.push_str(&format!("%{part}%")),
            _ => result.push_str(part),
        }
    }
    result
}

pub fn list() -> Vec<Startup> {
    let mut found = Vec::new();
    for (root, path, group, shared) in [
        (HKEY_CURRENT_USER, RUN, "Run", false),
        (HKEY_LOCAL_MACHINE, RUN, "Run", true),
        (HKEY_LOCAL_MACHINE, RUN_32, "Run32", true),
    ] {
        for (name, command) in values(root, path) {
            let enabled = is_enabled(root, group, &name);
            let program = program_in(&command);
            found.push(Startup {
                name,
                command,
                program,
                enabled,
                shared,
                publisher: None,
                icon: None,
                impact: None,
                group: Group::Approved(group),
            });
        }
    }
    for (variable, root, shared) in
        [("APPDATA", HKEY_CURRENT_USER, false), ("ProgramData", HKEY_LOCAL_MACHINE, true)]
    {
        let Some(base) = std::env::var_os(variable) else { continue };
        let folder = PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let enabled = is_enabled(root, "StartupFolder", &name);
            let path = file.path().display().to_string();
            let program = Some(path.clone());
            found.push(Startup {
                name,
                command: path,
                program,
                enabled,
                shared,
                publisher: None,
                icon: None,
                impact: None,
                group: Group::Approved("StartupFolder"),
            });
        }
    }
    add_packages(&mut found);
    let impacts = impacts();
    for item in &mut found {
        let program = item.program.as_deref().unwrap_or_default().to_lowercase();
        item.impact = match impacts.get(&program) {
            _ if !item.enabled => Some(Impact::None),
            Some(&(time, bytes)) => Some(Impact::new(time, bytes)),
            None => None,
        };
    }
    found.sort_by_key(|item| item.title().to_lowercase());
    found
}

/// Tasks that packaged apps have registered.
fn add_packages(found: &mut Vec<Startup>) {
    let packages = open(HKEY_CURRENT_USER, PACKAGES).map(|key| subkeys(&key)).unwrap_or_default();
    let mut apps = None;
    for package in packages {
        let path = format!(r"{PACKAGES}\{package}");
        for task in open(HKEY_CURRENT_USER, &path).map(|key| subkeys(&key)).unwrap_or_default() {
            let path = format!(r"{path}\{task}");
            // Other settings of the app are here as well, but only tasks have a state.
            let Some(state) = registry::number(HKEY_CURRENT_USER, &path, "State") else {
                continue;
            };
            // Settings stay behind when an app is removed.
            if !is_installed(&package) {
                continue;
            }
            let apps = apps.get_or_insert_with(|| {
                packaged_apps()
                    .inspect_err(|error| tracing::warn!(%error, "no list of apps"))
                    .unwrap_or_default()
            });
            let app = apps.iter().find(|(id, _)| {
                id.split_once('!').is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(&package))
            });
            // "SpotifyAB.SpotifyMusic_zpdnekdrzrea0" is "SpotifyMusic" of "SpotifyAB".
            let full = package.split('_').next().unwrap_or(&package);
            let (publisher, name) = full.rsplit_once('.').unwrap_or(("", full));
            found.push(Startup {
                name: app.map_or_else(|| name.to_owned(), |(_, name)| name.clone()),
                icon: app.map(|(id, _)| format!(r"shell:AppsFolder\{id}")),
                command: format!("{package}!{task}"),
                program: None,
                enabled: matches!(state, 2 | 4),
                shared: false,
                publisher: (!publisher.is_empty()).then(|| publisher.to_owned()),
                impact: None,
                group: Group::Package(path),
            });
        }
    }
}

fn is_installed(family: &str) -> bool {
    let (mut count, mut length) = (0, 0);
    // SAFETY: without buffers it only counts; the string and the out-pointers are valid.
    unsafe {
        let family = HSTRING::from(family);
        let _ = GetPackagesByPackageFamily(&family, &mut count, None, &mut length, None);
    }
    count > 0
}

/// Ids such as `Microsoft.Paint_8wekyb3d8bbwe!App`, and the names people know. Needs COM.
fn packaged_apps() -> Result<Vec<(String, String)>> {
    // SAFETY: COM is initialized on this thread; strings are copied, then freed as documented.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let mut apps = Vec::new();
        loop {
            let mut next = [None];
            let mut count = 0;
            items.Next(&mut next, Some(&mut count))?;
            let ([Some(item)], 1) = (next, count) else { break };
            let name = |kind: SIGDN| {
                let text = item.GetDisplayName(kind).ok()?;
                let name = String::from_utf16_lossy(text.as_wide());
                CoTaskMemFree(Some(text.0.cast()));
                Some(name)
            };
            if let (Some(id), Some(name)) =
                (name(SIGDN_PARENTRELATIVEPARSING), name(SIGDN_NORMALDISPLAY))
                && id.contains('!')
            {
                apps.push((id, name));
            }
        }
        Ok(apps)
    }
}

fn subkeys(key: &Key) -> Vec<String> {
    let mut found = Vec::new();
    for index in 0.. {
        let mut name = [0u16; 256];
        let mut length = name.len() as u32;
        // SAFETY: the buffer comes with its size.
        let result = unsafe {
            let name = Some(PWSTR(name.as_mut_ptr()));
            RegEnumKeyExW(key.0, index, name, &mut length, None, None, None, None)
        };
        if result != ERROR_SUCCESS {
            break;
        }
        found.push(String::from_utf16_lossy(&name[..length as usize]));
    }
    found
}

/// Microseconds and bytes that each program took at the last start. Only administrators may read
/// what Windows recorded.
fn impacts() -> HashMap<String, (u64, u64)> {
    let system = std::env::var_os("SystemRoot").unwrap_or_default();
    let folder = PathBuf::from(system).join(r"System32\WDI\LogFiles\StartupInfo");
    let newest = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|file| file.path().extension().is_some_and(|kind| kind == "xml"))
        .max_by_key(|file| file.metadata().and_then(|data| data.modified()).ok());
    let Some(bytes) = newest.and_then(|file| std::fs::read(file.path()).ok()) else {
        return HashMap::new();
    };
    let units: Vec<u16> =
        bytes.as_chunks().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    parse_impacts(&String::from_utf16_lossy(&units))
}

/// `<Process Name="C:\a.exe" ...><DiskUsage Units="bytes">1</DiskUsage>` and so on.
fn parse_impacts(text: &str) -> HashMap<String, (u64, u64)> {
    let mut found = HashMap::new();
    for part in text.split("<Process ").skip(1) {
        let name = part.split_once("Name=\"").and_then(|(_, rest)| rest.split_once('"'));
        let number = |tag: &str| {
            let (_, rest) = part.split_once(&format!("<{tag}"))?;
            rest.split_once('>')?.1.split_once('<')?.0.trim().parse::<u64>().ok()
        };
        if let Some((name, _)) = name {
            let sum: &mut (u64, u64) = found.entry(name.to_lowercase()).or_default();
            sum.0 += number("CpuUsage").unwrap_or(0);
            sum.1 += number("DiskUsage").unwrap_or(0);
        }
    }
    found
}

/// How long the firmware took at the last start, in milliseconds.
pub fn firmware_time() -> Option<u32> {
    let key = r"SYSTEM\CurrentControlSet\Control\Session Manager\Power";
    registry::machine_number(key, "FwPOSTTime")
}

impl Startup {
    /// Without the extension of a shortcut.
    pub fn title(&self) -> &str {
        self.name.strip_suffix(".lnk").unwrap_or(&self.name)
    }

    /// Takes effect at the next sign-in. Nothing is deleted, so it can always be undone.
    /// Arguments for `reg.exe`, for what only an administrator may switch.
    pub fn switch_command(&self, enabled: bool) -> Option<Vec<String>> {
        let Group::Approved(group) = &self.group else { return None };
        let data = if enabled { "020000000000000000000000" } else { "030000000000000000000000" };
        let key = format!(r"HKLM\{APPROVED}\{group}");
        let words =
            ["reg.exe", "add", &key, "/v", &self.name, "/t", "REG_BINARY", "/d", data, "/f"];
        Some(words.iter().map(|word| (*word).to_owned()).collect())
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<()> {
        match &self.group {
            Group::Approved(group) => {
                let root = if self.shared { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
                write_state(root, &format!(r"{APPROVED}\{group}"), &self.name, enabled)
            }
            Group::Package(path) => {
                // 1 is "switched off by the user", which the app itself cannot undo.
                let state: u32 = if enabled { 2 } else { 1 };
                write(HKEY_CURRENT_USER, path, "State", REG_DWORD, &state.to_le_bytes())
            }
        }
    }
}

fn write_state(root: HKEY, path: &str, name: &str, enabled: bool) -> Result<()> {
    // SAFETY: no pointers are passed.
    let now = if enabled { FILETIME::default() } else { unsafe { GetSystemTimeAsFileTime() } };
    write(root, path, name, REG_BINARY, &state(enabled, now))
}

fn write(root: HKEY, path: &str, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<()> {
    let mut key = HKEY::default();
    // SAFETY: the strings outlive the calls, `key` is a valid out-pointer, and the data comes
    // with its length.
    unsafe {
        RegCreateKeyExW(
            root,
            &HSTRING::from(path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let key = Key(key);
        RegSetValueExW(key.0, &HSTRING::from(name), None, kind, Some(data)).ok()
    }
}

/// 2 for on, or 3 for off and since when.
fn state(enabled: bool, since: FILETIME) -> [u8; 12] {
    let mut data = [0; 12];
    data[0] = if enabled { 2 } else { 3 };
    data[4..8].copy_from_slice(&since.dwLowDateTime.to_le_bytes());
    data[8..].copy_from_slice(&since.dwHighDateTime.to_le_bytes());
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_in_commands() {
        let program = |command: &str| program_in(command);
        assert_eq!(program(r#""C:\a b\c.exe" --x"#).as_deref(), Some(r"C:\a b\c.exe"));
        assert_eq!(program(r"C:\a b\C.EXE /tray").as_deref(), Some(r"C:\a b\C.EXE"));
        assert_eq!(program("rundll32 x"), None);
        assert!(program(r"%SystemRoot%\x.exe").unwrap().to_lowercase().contains("windows"));
    }

    #[test]
    fn impacts_from_the_record_of_windows() {
        let text = r#"<StartupData><Process Name="C:\A.exe" PID="4" StartedInTraceSec="1">
            <DiskUsage Units="bytes">4000000</DiskUsage><CpuUsage Units="us">1500</CpuUsage>
            </Process><Process Name="C:\b.exe" PID="5"><CpuUsage Units="us">400000</CpuUsage>
            </Process></StartupData>"#;
        let found = parse_impacts(text);
        let impact = |name: &str| found.get(name).map(|&(time, bytes)| Impact::new(time, bytes));
        assert_eq!(impact(r"c:\a.exe"), Some(Impact::High));
        assert_eq!(impact(r"c:\b.exe"), Some(Impact::Medium));
        assert_eq!(Impact::new(10, 10), Impact::Low);
    }

    /// In a key of its own, so that nothing on this computer changes.
    #[test]
    fn switching_off_and_on() {
        let path = format!(r"Software\rs-tasks-test-{}", std::process::id());
        let read = || {
            let key = open(HKEY_CURRENT_USER, &path).unwrap();
            let (mut data, mut size) = ([0u8; 12], 12);
            // SAFETY: pointer and size describe `data`.
            let result = unsafe {
                let name = HSTRING::from("app");
                RegQueryValueExW(key.0, &name, None, None, Some(data.as_mut_ptr()), Some(&mut size))
            };
            assert_eq!(result, ERROR_SUCCESS);
            data
        };
        write_state(HKEY_CURRENT_USER, &path, "app", false).unwrap();
        assert!(read()[0] == 3 && read()[4..] != [0; 8]);
        write_state(HKEY_CURRENT_USER, &path, "app", true).unwrap();
        assert_eq!(read(), state(true, FILETIME::default()));
        // SAFETY: deletes the key made above.
        let _ = unsafe {
            windows::Win32::System::Registry::RegDeleteKeyW(
                HKEY_CURRENT_USER,
                &HSTRING::from(path.as_str()),
            )
        };
    }
}
