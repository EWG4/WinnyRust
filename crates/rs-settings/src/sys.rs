//! The registry, and programs that work without a window.

use std::{os::windows::process::CommandExt, path::PathBuf, process::Command};

use anyhow::{Result, bail};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, LPARAM, PROPERTYKEY, WPARAM,
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            Registry::{
                HKEY, KEY_READ, REG_DWORD, REG_QWORD, REG_SAM_FLAGS, REG_SZ, RRF_RT_REG_DWORD,
                RRF_RT_REG_QWORD, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegEnumKeyExW,
                RegEnumValueW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW,
            },
            SystemInformation::{ComputerNamePhysicalDnsHostname, SetComputerNameExW},
            Threading::{
                CREATE_NO_WINDOW, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            Shell::{
                Common::COMDLG_FILTERSPEC, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
                IShellItem2, KF_FLAG_DEFAULT, PropertiesSystem::PSGetPropertyKeyFromName,
                SHGetKnownFolderPath, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::{
                HWND_BROADCAST, SMTO_ABORTIFHUNG, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
                SYSTEM_PARAMETERS_INFO_ACTION, SendMessageTimeoutW, SystemParametersInfoW,
                WM_SETTINGCHANGE,
            },
        },
    },
    core::{GUID, HSTRING, Interface, PCWSTR, PWSTR, w},
};

pub fn number(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let (mut value, mut size) = (0u32, 4u32);
    // SAFETY: the buffer is a u32, and its size is passed with it.
    let result = unsafe {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let out = Some((&raw mut value).cast());
        RegGetValueW(root, &key, &name, RRF_RT_REG_DWORD, None, out, Some(&mut size))
    };
    (result == ERROR_SUCCESS).then_some(value)
}

/// `None` also for an empty text.
pub fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
    let mut buffer = vec![0u16; 2048];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: the buffer comes with its size in bytes.
    let result = unsafe {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let out = Some(buffer.as_mut_ptr().cast());
        RegGetValueW(root, &key, &name, RRF_RT_REG_SZ, None, out, Some(&mut size))
    };
    if result != ERROR_SUCCESS {
        return None;
    }
    let end = buffer.iter().position(|unit| *unit == 0)?;
    (end > 0).then(|| String::from_utf16_lossy(&buffer[..end]))
}

pub fn set_number(root: HKEY, key: &str, name: &str, value: u32) -> Result<()> {
    // SAFETY: pointer and size describe `value`; the strings outlive the call.
    unsafe {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        RegSetKeyValueW(root, &key, &name, REG_DWORD.0, Some((&raw const value).cast()), 4).ok()?;
    }
    Ok(())
}

pub fn set_text(root: HKEY, key: &str, name: &str, value: &str) -> Result<()> {
    let units: Vec<u16> = value.encode_utf16().chain([0]).collect();
    // SAFETY: pointer and size describe the text; the strings outlive the call.
    unsafe {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let size = (units.len() * 2) as u32;
        RegSetKeyValueW(root, &key, &name, REG_SZ.0, Some(units.as_ptr().cast()), size).ok()?;
    }
    Ok(())
}

/// The names of the keys below one. `view` chooses between 32 and 64 bits.
pub fn keys(root: HKEY, key: &str, view: REG_SAM_FLAGS) -> Vec<String> {
    let mut names = Vec::new();
    let mut open = HKEY::default();
    // SAFETY: a valid out-pointer; the key is closed below.
    let result =
        unsafe { RegOpenKeyExW(root, &HSTRING::from(key), None, KEY_READ | view, &mut open) };
    if result != ERROR_SUCCESS {
        return names;
    }
    loop {
        let mut buffer = [0u16; 256];
        let mut length = buffer.len() as u32;
        // SAFETY: the buffer comes with its length, and the key is open.
        let result = unsafe {
            let name = Some(PWSTR(buffer.as_mut_ptr()));
            RegEnumKeyExW(open, names.len() as u32, name, &mut length, None, None, None, None)
        };
        if result != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buffer[..length as usize]));
    }
    // SAFETY: opened above, closed once.
    let _ = unsafe { RegCloseKey(open) };
    names
}

/// Tells every program that something has changed.
pub fn broadcast(what: &str) {
    let what = HSTRING::from(what);
    // SAFETY: the string outlives the call, which does not wait for hung programs.
    unsafe {
        let l = LPARAM(what.as_ptr() as isize);
        let flags = SMTO_ABORTIFHUNG;
        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), l, flags, 200, None);
    }
}

/// Reads one of the many settings behind `SystemParametersInfo`.
pub fn parameter<T: Default>(action: SYSTEM_PARAMETERS_INFO_ACTION) -> T {
    let mut value = T::default();
    // SAFETY: the callers choose the type that belongs to `action`.
    let _ = unsafe {
        SystemParametersInfoW(action, 0, Some((&raw mut value).cast()), Default::default())
    };
    value
}

/// Writes one, for now and for the next sign-in.
///
/// `number` and `pointer` as the documentation of `action` wants them.
pub fn set_parameter(
    action: SYSTEM_PARAMETERS_INFO_ACTION,
    number: u32,
    pointer: Option<*mut std::ffi::c_void>,
) -> Result<()> {
    // SAFETY: the callers pass what belongs to `action`, and it outlives the call.
    unsafe {
        SystemParametersInfoW(action, number, pointer, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE)?;
    }
    Ok(())
}

/// Runs a console program of Windows, without showing it, and returns what it said.
pub fn run(program: &str, arguments: &[&str]) -> Result<String> {
    let folder = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let output = Command::new(format!(r"{folder}\System32\{program}"))
        .args(arguments)
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()?;
    if !output.status.success() {
        bail!("{program}: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Changes a setting of rs-shell and lets the bar and the desktop know.
pub fn set_own(section: &str, key: &str, value: impl Into<rs_ipc::config::Value>) -> Result<()> {
    rs_ipc::config::set(section, key, value)?;
    reload_shell();
    Ok(())
}

fn boot(argument: &str) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?.with_file_name("rs-shell-boot.exe"));
    command.arg(argument).creation_flags(CREATE_NO_WINDOW.0);
    Ok(command)
}

/// Lets the supervisor's program do something and waits for it.
pub fn ask_boot(argument: &str) -> Result<String> {
    let output = boot(argument)?.output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim().trim_start_matches("error: ");
    if !output.status.success() {
        bail!("{text}");
    }
    Ok(text.to_owned())
}

/// The same without waiting.
pub fn spawn_boot(argument: &str) -> Result<()> {
    boot(argument)?.spawn()?;
    Ok(())
}

pub fn reload_shell() {
    let Ok(program) = std::env::current_exe() else { return };
    let boot = program.with_file_name("rs-shell-boot.exe");
    let started = Command::new(boot).arg("--reload").creation_flags(CREATE_NO_WINDOW.0).status();
    // Without a running shell there is nobody to tell.
    if let Err(error) = started {
        tracing::info!(%error, "rs-shell was not told");
    }
}

pub fn delete_value(root: HKEY, key: &str, name: &str) -> Result<()> {
    // SAFETY: the strings outlive the call.
    let result = unsafe { RegDeleteKeyValueW(root, &HSTRING::from(key), &HSTRING::from(name)) };
    if result != ERROR_FILE_NOT_FOUND {
        result.ok()?;
    }
    Ok(())
}

/// The names of the values of a key.
pub fn values(root: HKEY, key: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut open = HKEY::default();
    // SAFETY: a valid out-pointer; the key is closed below.
    let result = unsafe { RegOpenKeyExW(root, &HSTRING::from(key), None, KEY_READ, &mut open) };
    if result != ERROR_SUCCESS {
        return names;
    }
    loop {
        let mut buffer = vec![0u16; 1024];
        let mut length = buffer.len() as u32;
        // SAFETY: the buffer comes with its length, and the key is open.
        let result = unsafe {
            let name = Some(PWSTR(buffer.as_mut_ptr()));
            RegEnumValueW(open, names.len() as u32, name, &mut length, None, None, None, None)
        };
        if result != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buffer[..length as usize]));
    }
    // SAFETY: opened above, closed once.
    let _ = unsafe { RegCloseKey(open) };
    names
}

pub fn rename_computer(name: &str) -> Result<()> {
    // SAFETY: the string outlives the call.
    unsafe { SetComputerNameExW(ComputerNamePhysicalDnsHostname, &HSTRING::from(name))? };
    Ok(())
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the string is copied, then released as documented.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(path.into())
    }
}

/// Lets the user choose a file, or a folder without `kinds`. `None` if they changed their mind.
/// Blocks, and needs COM.
pub fn choose(title: &str, kinds: Option<(&str, &str)>) -> Result<Option<String>> {
    // SAFETY: COM is initialized on this thread, all strings outlive the calls, and the path is
    // copied before it is released.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(&HSTRING::from(title))?;
        match kinds {
            Some((name, pattern)) => {
                let (name, pattern) = (HSTRING::from(name), HSTRING::from(pattern));
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                    pszName: PCWSTR(name.as_ptr()),
                    pszSpec: PCWSTR(pattern.as_ptr()),
                }])?;
            }
            None => dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS)?,
        }
        // Closed without a choice.
        if dialog.Show(None).is_err() {
            return Ok(None);
        }
        let text = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Ok(Some(path))
    }
}

/// The program file of a running process.
pub fn program_of(process: u32) -> Option<String> {
    // SAFETY: the handle is ours and closed once; `length` is the size of the buffer.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let text = PWSTR(buffer.as_mut_ptr());
        let result = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, text, &mut length);
        let _ = CloseHandle(handle);
        result.ok()?;
        Some(String::from_utf16_lossy(&buffer[..length as usize]))
    }
}

/// A number of 64 bits.
pub fn wide_number(root: HKEY, key: &str, name: &str) -> Option<u64> {
    let (mut value, mut size) = (0u64, 8u32);
    // SAFETY: the buffer is a u64, and its size is passed with it.
    let result = unsafe {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let out = Some((&raw mut value).cast());
        RegGetValueW(root, &key, &name, RRF_RT_REG_QWORD, None, out, Some(&mut size))
    };
    (result == ERROR_SUCCESS).then_some(value)
}

pub fn set_wide_number(root: HKEY, key: &str, name: &str, value: u64) -> Result<()> {
    // SAFETY: pointer and size describe `value`; the strings outlive the call.
    unsafe {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let data = Some((&raw const value).cast());
        RegSetKeyValueW(root, &key, &name, REG_QWORD.0, data, 8).ok()?;
    }
    Ok(())
}

/// What the file manager of Windows knows about BitLocker on a drive, without an administrator.
pub fn drive_protection(root: &str) -> Option<i32> {
    let item = rs_ui::shell::item(root).ok()?;
    let mut key = PROPERTYKEY::default();
    // SAFETY: a static string, a valid out-pointer, and an interface that is alive.
    unsafe {
        PSGetPropertyKeyFromName(w!("System.Volume.BitLockerProtection"), &mut key).ok()?;
        item.cast::<IShellItem2>().ok()?.GetInt32(&key).ok()
    }
}
