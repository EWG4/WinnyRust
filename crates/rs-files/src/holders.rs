//! Which programs have a file open, so that it cannot be moved, renamed or deleted.
//!
//! Windows only says that "another program" has it. Its Restart Manager, made for installers, knows
//! which one.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_MORE_DATA, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, HWND, LPARAM,
            WPARAM,
        },
        Storage::FileSystem::{
            CreateFileW, DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            RestartManager::{
                CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmCritical, RmEndSession, RmExplorer,
                RmGetList, RmRegisterResources, RmService, RmStartSession,
            },
            Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
            PostMessageW, WM_CLOSE,
        },
    },
    core::{BOOL, HSTRING, PCWSTR, PWSTR},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Can be closed like by its cross, and asks about unsaved work.
    Windowed,
    /// Has nothing to close. It can only be ended.
    Hidden,
    /// A part of Windows, or a service.
    System,
}

/// A file that is in use, and by whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub file: PathBuf,
    pub holders: Vec<Holder>,
}

/// Large folders are not searched to the end: waiting would be worse than the message of Windows.
const PATIENCE: Duration = Duration::from_millis(400);
const MOST: usize = 32;

/// The files in `items` that cannot be moved or deleted because somebody has them open.
fn locked(items: &[PathBuf]) -> Vec<PathBuf> {
    let end = Instant::now() + PATIENCE;
    let mut found = Vec::new();
    let mut waiting: Vec<PathBuf> = items.iter().rev().cloned().collect();
    while let Some(path) = waiting.pop() {
        if found.len() >= MOST || Instant::now() > end {
            break;
        }
        if is_locked(&path) {
            found.push(path);
            continue;
        }
        let Ok(kind) = path.symlink_metadata() else { continue };
        if kind.is_dir()
            && let Ok(inside) = std::fs::read_dir(&path)
        {
            waiting.extend(inside.flatten().map(|entry| entry.path()));
        }
    }
    found
}

fn is_locked(path: &Path) -> bool {
    // SAFETY: the string outlives the call and the handle is closed. Nothing is deleted: this only
    // asks for the right to.
    unsafe {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        let path = HSTRING::from(path);
        match CreateFileW(&path, DELETE.0, share, None, OPEN_EXISTING, flags, None) {
            Ok(file) => {
                let _ = CloseHandle(file);
                false
            }
            Err(error) => error.code() == ERROR_SHARING_VIOLATION.to_hresult(),
        }
    }
}

/// Who has these files open.
fn holders_of(files: &[PathBuf]) -> Vec<Holder> {
    let names: Vec<HSTRING> = files.iter().map(|file| HSTRING::from(file.as_path())).collect();
    let names: Vec<PCWSTR> = names.iter().map(|name| PCWSTR(name.as_ptr())).collect();
    let mut session = 0;
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    // SAFETY: the buffers are as large as the calls are told, the names outlive them, and the session
    // is ended.
    let list = unsafe {
        if RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())) != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut list: Vec<RM_PROCESS_INFO> = Vec::new();
        if RmRegisterResources(session, Some(&names), None, None) == ERROR_SUCCESS {
            // The number can grow between two calls.
            for _ in 0..4 {
                let (mut needed, mut count, mut reasons) = (0, list.len() as u32, 0);
                let out = (!list.is_empty()).then_some(list.as_mut_ptr());
                let result = RmGetList(session, &mut needed, &mut count, out, &mut reasons);
                if result == ERROR_MORE_DATA {
                    list.resize(needed as usize + 4, RM_PROCESS_INFO::default());
                    continue;
                }
                list.truncate(if result == ERROR_SUCCESS { count as usize } else { 0 });
                break;
            }
        }
        let _ = RmEndSession(session);
        list
    };
    let mut holders: Vec<Holder> = list
        .iter()
        // Whoever asks is always called critical, and lets go by itself.
        .filter(|info| info.Process.dwProcessId != std::process::id())
        .map(|info| {
            let name = String::from_utf16_lossy(&info.strAppName);
            let pid = info.Process.dwProcessId;
            let kind = match info.ApplicationType {
                kind if [RmService, RmCritical, RmExplorer].contains(&kind) => Kind::System,
                _ if !windows_of(pid).is_empty() => Kind::Windowed,
                _ => Kind::Hidden,
            };
            Holder { pid, name: name.trim_end_matches('\0').to_owned(), kind }
        })
        .collect();
    // Those that can be closed come first.
    holders.sort_by_key(|holder| {
        (holder.kind == Kind::System, holder.name.to_lowercase(), holder.pid)
    });
    holders
}

/// The first file among `items` that is in use, with everybody who has one of them open. `None` if
/// nothing is, or nobody knows by whom.
pub fn find(items: &[PathBuf]) -> Option<Held> {
    // Virus scanners and the search look into new files for a moment. Nobody has to know.
    let mut files = locked(items);
    for _ in 0..3 {
        if files.is_empty() {
            return None;
        }
        std::thread::sleep(Duration::from_millis(90));
        files = locked(items);
    }
    let first = files.first()?.clone();
    let holders = holders_of(&files);
    (!holders.is_empty()).then_some(Held { file: first, holders })
}

/// The windows a user can see.
fn windows_of(pid: u32) -> Vec<HWND> {
    struct Search {
        pid: u32,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn look(hwnd: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the structure below, which outlives the call. Handles are passed by
        // value and may be stale.
        unsafe {
            let search = &mut *(search.0 as *mut Search);
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let is_owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid());
            if pid == search.pid && !is_owned && IsWindowVisible(hwnd).as_bool() {
                search.found.push(hwnd);
            }
        }
        true.into()
    }
    let mut search = Search { pid, found: Vec::new() };
    // SAFETY: as above.
    let _ = unsafe { EnumWindows(Some(look), LPARAM((&raw mut search) as isize)) };
    search.found
}

/// Asks the programs to close, or ends those that have no windows, and waits until `items` are free.
/// Returns whether they are.
pub fn release(held: &Held, items: &[PathBuf]) -> bool {
    // Long enough to answer a question about unsaved work.
    const WAIT: Duration = Duration::from_secs(60);
    for holder in &held.holders {
        match holder.kind {
            Kind::Windowed => {
                for window in windows_of(holder.pid) {
                    // SAFETY: posting takes no pointers.
                    let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
            }
            Kind::Hidden => end(holder),
            Kind::System => {}
        }
    }
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        if locked(items).is_empty() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    false
}

fn end(holder: &Holder) {
    // SAFETY: the handle is ours and closed once.
    unsafe {
        match OpenProcess(PROCESS_TERMINATE, false, holder.pid) {
            Ok(process) => {
                if let Err(error) = TerminateProcess(process, 1) {
                    tracing::warn!(%error, name = holder.name, "could not be ended");
                }
                let _ = CloseHandle(process);
            }
            Err(error) => tracing::warn!(%error, name = holder.name, "could not be ended"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::process::CommandExt;

    use windows::Win32::System::Threading::CREATE_NO_WINDOW;

    use super::*;

    #[test]
    fn the_one_who_has_it_open_is_found() {
        let folder = std::env::temp_dir().join(format!("rs-holders-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("deep")).unwrap();
        let file = folder.join(r"deep\report.txt");
        std::fs::write(&file, "text").unwrap();
        let items = std::slice::from_ref(&folder);
        assert_eq!(find(items), None);
        // Another program, which lets others read but not delete.
        let script = format!(
            "$f = [IO.File]::Open('{}', 'Open', 'Read', 'Read'); 'open'; Start-Sleep 60",
            file.display()
        );
        let mut other = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &script])
            .stdout(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .unwrap();
        let mut said = [0u8; 4];
        std::io::Read::read_exact(other.stdout.as_mut().unwrap(), &mut said).unwrap();
        let held = find(items).unwrap();
        assert_eq!(held.file, file);
        let holder = held.holders.iter().find(|holder| holder.pid == other.id()).unwrap();
        assert_eq!(holder.kind, Kind::Hidden);
        // It has nothing to close, so it is ended.
        assert!(release(&held, items));
        assert_eq!(find(items), None);
        assert!(file.exists(), "asking changes nothing");
        other.wait().unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn what_is_not_there_is_not_held() {
        assert_eq!(find(&[PathBuf::from(r"C:\no such file")]), None);
        assert_eq!(find(&[]), None);
    }
}
