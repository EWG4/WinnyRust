//! `install.exe`, which is this program under another name, and `--uninstall`.
//!
//! Everything is for the current user only: the files, two entries in Start and one in
//! Settings > Apps. Which shell Windows uses is not touched, see `install.rs` for that.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, bail};
use rs_ipc::{
    client,
    handle::Handle,
    pipe::pipe_name,
    protocol::{Request, RunMode},
};
use rs_ui::redirect::write_link;
use windows::{
    Win32::{
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree},
            Registry::HKEY_CURRENT_USER,
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
        UI::{
            Shell::{FOLDERID_Programs, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
            WindowsAndMessaging::{
                IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_SETFOREGROUND,
                MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW,
            },
        },
    },
    core::{HSTRING, PWSTR, w},
};

use crate::{
    install::FILES,
    recovery,
    registry::{self, WINLOGON},
};

const BOOT: &str = "rs-shell-boot.exe";
const EXTRAS: [&str; 2] = ["config.toml", "vm-rollback.ps1"];
const ENTRY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\rs-shell";
const LINKS: [(&str, &str); 2] =
    [("Try rs-shell.lnk", "--dry-run"), ("Back to Windows Explorer.lnk", "--restore")];

/// Whether somebody opened `install.exe`.
pub fn is_installer() -> bool {
    std::env::current_exe().is_ok_and(|exe| {
        exe.file_name().is_some_and(|name| name.eq_ignore_ascii_case("install.exe"))
    })
}

/// The installation with message boxes, for a double click.
pub fn with_messages() -> anyhow::Result<()> {
    let folder = match install() {
        Ok(folder) => folder,
        Err(error) => {
            ask(&format!("rs-shell could not be installed.\n\n{error:#}"), MB_ICONERROR);
            return Err(error);
        }
    };
    if running().is_some() {
        ask(
            "rs-shell is installed.\n\nIt is running already. The new version is used after the \
             next sign-in.",
            MB_ICONINFORMATION,
        );
        return Ok(());
    }
    let question = "rs-shell is installed, and Windows Explorer is still your shell.\n\n\
                    Try rs-shell beside it now? You can also do that later with \
                    Start > Try rs-shell.\n\nCtrl+Alt+Shift+Backspace ends it.";
    if ask(question, MB_YESNO | MB_ICONQUESTION) {
        Command::new(folder.join(BOOT))
            .arg("--dry-run")
            .current_dir(&folder)
            .spawn()
            .context("could not start rs-shell")?;
    }
    Ok(())
}

/// Whether every program is there.
pub fn check_package(folder: &Path) -> anyhow::Result<()> {
    if let Some(file) = FILES.iter().find(|file| !folder.join(file).is_file()) {
        bail!("{file} is missing. Extract the whole ZIP file first, then open install.exe there.");
    }
    Ok(())
}

/// The installed supervisor.
pub fn program() -> anyhow::Result<PathBuf> {
    Ok(place()?.join(BOOT))
}

/// Whether this is the installed copy.
pub fn is_installed() -> bool {
    let own = std::env::current_exe().ok();
    let folder = own.as_deref().and_then(Path::parent);
    folder.zip(place().ok()).is_some_and(|(folder, place)| same(folder, &place))
}

/// Copies the files next to this program to their place, over an older version if there is one.
pub fn install() -> anyhow::Result<PathBuf> {
    let own = std::env::current_exe().context("cannot find my own path")?;
    let source = own.parent().context("cannot find my own folder")?;
    let folder = place()?;
    check_package(source)?;
    if same(source, &folder) {
        bail!("this is the installed copy already");
    }
    copy_files(source, &folder)?;

    // SAFETY: COM for the main thread, until the process ends.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let boot = text(&folder.join(BOOT))?;
    let menu = menu()?;
    fs::create_dir_all(&menu).context("could not write to the Start menu")?;
    for (name, arguments) in LINKS {
        write_link(&text(&menu.join(name))?, &boot, arguments)
            .context("could not write to the Start menu")?;
    }
    let entry = [
        ("DisplayName", "rs-shell".to_owned()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").to_owned()),
        ("Publisher", "WinnyRust".to_owned()),
        ("DisplayIcon", boot.clone()),
        ("InstallLocation", text(&folder)?),
        ("UninstallString", format!("\"{boot}\" --uninstall")),
    ];
    for (name, value) in entry {
        registry::write_string(ENTRY, name, &value).context("could not write the registry")?;
    }
    for name in ["NoModify", "NoRepair"] {
        registry::write_number(ENTRY, name, 1).context("could not write the registry")?;
    }
    Ok(folder)
}

/// Removes what `install` made. The settings in `%LOCALAPPDATA%\rs-shell` stay.
pub fn uninstall() -> anyhow::Result<String> {
    let folder = place()?;
    // Another copy of rs-shell, in another folder, may go on.
    let is_shell = || -> anyhow::Result<bool> {
        let shell = registry::read_string(HKEY_CURRENT_USER, WINLOGON, "Shell")
            .context("could not read the registry")?;
        Ok(shell.is_some_and(|shell| {
            Path::new(shell.trim_matches('"')).parent().is_some_and(|parent| same(parent, &folder))
        }))
    };
    if is_shell()? || running().is_some_and(|exe| exe.parent().is_some_and(|p| same(p, &folder))) {
        recovery::panic_command()?;
        if is_shell()? {
            bail!("rs-shell is still the shell of this user, so nothing was removed");
        }
    }
    remove_files(&folder, &std::env::temp_dir());
    let menu = menu()?;
    for (name, _) in LINKS {
        let _ = fs::remove_file(menu.join(name));
    }
    // Both only if nothing of somebody else is in there.
    let _ = fs::remove_dir(&menu);
    let _ = fs::remove_dir(&folder);
    crate::update::forget();
    registry::delete_key(ENTRY).context("could not write the registry")?;
    Ok(if folder.exists() {
        format!("rs-shell is removed. Some files are left in {}", folder.display())
    } else {
        "rs-shell is removed".to_owned()
    })
}

fn copy_files(source: &Path, folder: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
    for file in old_files(folder) {
        let _ = fs::remove_file(file); // fails while it still runs
    }
    for name in FILES.iter().chain(&EXTRAS) {
        let (from, to) = (source.join(name), folder.join(name));
        if !from.is_file() {
            continue; // only the extras can be missing
        }
        // The new file is complete before the old one goes.
        let new = folder.join(format!("{name}.new"));
        let copied = fs::read(&from).and_then(|data| fs::write(&new, data));
        copied
            .and_then(|()| replace(&new, &to))
            .with_context(|| format!("could not write {name}"))?;
    }
    Ok(())
}

/// Virus scanners hold a program for a moment after it was written.
pub fn patient<T>(mut work: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const PAUSE: Duration = Duration::from_millis(50);
    const TIMES: u32 = 60;
    const SHARING_VIOLATION: i32 = 32;
    for _ in 1..TIMES {
        match work() {
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    || error.raw_os_error() == Some(SHARING_VIOLATION) =>
            {
                std::thread::sleep(PAUSE);
            }
            result => return result,
        }
    }
    work()
}

/// Windows does not overwrite a program that is running, but lets it be renamed.
fn replace(new: &Path, file: &Path) -> io::Result<()> {
    if fs::rename(new, file).is_ok() {
        return Ok(());
    }
    let old = unused(file, "old");
    patient(|| fs::rename(file, &old))?;
    patient(|| fs::rename(new, file)).inspect_err(|_| _ = patient(|| fs::rename(&old, file)))
}

/// This program cannot delete itself while it runs, but it can move itself out of the way.
fn remove_files(folder: &Path, bin: &Path) {
    let names = FILES.iter().chain(&EXTRAS).map(|name| folder.join(name));
    for file in names.chain(old_files(folder)).filter(|file| file.exists()) {
        let name = file.file_name().unwrap_or_default();
        let _ = patient(|| {
            fs::remove_file(&file).or_else(|_| fs::rename(&file, unused(&bin.join(name), "old")))
        });
    }
}

/// What `replace` left behind.
fn old_files(folder: &Path) -> Vec<PathBuf> {
    let is_ours = |name: &str| {
        name.ends_with(".old")
            && FILES.iter().chain(&EXTRAS).any(|file| name.starts_with(&format!("{file}.")))
    };
    let Ok(files) = fs::read_dir(folder) else { return Vec::new() };
    files
        .flatten()
        .filter(|file| file.file_name().to_str().is_some_and(is_ours))
        .map(|file| file.path())
        .collect()
}

fn unused(file: &Path, kind: &str) -> PathBuf {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    (0u32..)
        .map(|number| file.with_file_name(format!("{name}.{number}.{kind}")))
        .find(|path| !path.exists())
        .unwrap_or_else(|| file.with_extension(kind))
}

/// The program of the supervisor that runs in this session.
pub fn running() -> Option<PathBuf> {
    [RunMode::Shell, RunMode::DryRun].into_iter().find_map(|mode| {
        let pipe = pipe_name(mode).ok()?;
        let reply = client::request(&pipe, &Request::GetStatus, Duration::from_secs(2)).ok()?;
        program_of(reply.server_pid)
    })
}

fn program_of(pid: u32) -> Option<PathBuf> {
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the opened handle is ours. The buffer is writable and `length` holds its size.
    unsafe {
        let process =
            Handle::from_raw(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let text = PWSTR(buffer.as_mut_ptr());
        QueryFullProcessImageNameW(process.raw(), PROCESS_NAME_WIN32, text, &mut length).ok()?;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize])))
}

fn place() -> anyhow::Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").context("%LOCALAPPDATA% is not set")?;
    Ok(PathBuf::from(local).join(r"Programs\rs-shell"))
}

fn menu() -> anyhow::Result<PathBuf> {
    // SAFETY: the text is copied, then freed as documented.
    let programs = unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)
            .context("could not find the Start menu")?;
        let programs = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        programs
    };
    Ok(PathBuf::from(programs).join("rs-shell"))
}

fn same(one: &Path, other: &Path) -> bool {
    match (one.canonicalize(), other.canonicalize()) {
        (Ok(one), Ok(other)) => one == other,
        _ => one.as_os_str().eq_ignore_ascii_case(other.as_os_str()),
    }
}

fn text(path: &Path) -> anyhow::Result<String> {
    Ok(path.to_str().context("the path is not valid Unicode")?.to_owned())
}

/// Returns whether the answer was yes.
fn ask(text: &str, style: MESSAGEBOX_STYLE) -> bool {
    // SAFETY: the strings outlive the call.
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("rs-shell"), style | MB_SETFOREGROUND) == IDYES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_replaced_and_removed_but_not_those_of_others() {
        let root = std::env::temp_dir().join(format!("rs-shell-setup-{}", std::process::id()));
        let (source, folder, bin) = (root.join("zip"), root.join("app"), root.join("bin"));
        for path in [&source, &folder, &bin] {
            fs::create_dir_all(path).unwrap();
        }
        for name in FILES {
            fs::write(source.join(name), "new").unwrap();
        }
        // A running program: a copy of this test that waits for its input.
        let busy = folder.join(BOOT);
        fs::copy(std::env::current_exe().unwrap(), &busy).unwrap();
        let mut child = Command::new(&busy)
            .args(["--ignored", "--exact", "setup::tests::waits"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        fs::write(folder.join("notes.txt"), "mine").unwrap();

        copy_files(&source, &folder).unwrap();
        assert_eq!(fs::read(&busy).unwrap(), b"new");
        assert_eq!(old_files(&folder).len(), 1, "the running program was moved aside");

        remove_files(&folder, &bin);
        let left: Vec<_> = fs::read_dir(&folder).unwrap().flatten().collect();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].file_name(), "notes.txt");

        drop(child.stdin.take());
        child.wait().unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn somebody_else_may_hold_a_file_for_a_moment() {
        let mut left = 3;
        let mut busy = |kind: io::ErrorKind| {
            patient(|| {
                left -= 1;
                if left > 0 { Err(kind.into()) } else { Ok(left) }
            })
        };
        assert_eq!(busy(io::ErrorKind::PermissionDenied).unwrap(), 0);
        left = 3;
        let mut gone = || {
            left -= 1;
            Err::<(), _>(io::ErrorKind::NotFound.into())
        };
        assert!(patient(&mut gone).is_err());
        assert_eq!(left, 2, "what will not get better is not tried again");
    }

    #[test]
    #[ignore = "a program for the test above"]
    fn waits() {
        let _ = io::stdin().read_line(&mut String::new());
    }
}
