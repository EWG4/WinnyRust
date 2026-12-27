//! Newer versions, from the releases on GitHub.
//!
//! `--update` runs for a moment, now and then: it asks for the newest version, fetches it, checks
//! it, and leaves it in a folder of its own. The next start of rs-shell puts it in place before
//! anything else runs, so parts of two versions never meet. Only the installed copy does this.

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};
use rs_ipc::{
    client,
    handle::Handle,
    paths,
    pipe::pipe_name,
    protocol::{Request, RunMode},
};
use windows::{
    Win32::{
        Networking::WinHttp::{
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_URL,
            WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle,
            WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
            WinHttpQueryOption, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
        },
        Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash},
        System::Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, OpenProcess, PROCESS_TERMINATE,
            TerminateProcess,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

use crate::{recovery, setup};

const HOST: PCWSTR = w!("github.com");
const RELEASES: &str = "/EWG4/WinnyRust/releases";
const PACKAGE: &str = "rs-shell-x64.zip";
/// The package has about 7 MB. Whatever is much larger is something else.
const LARGEST: usize = 64 << 20;
const VERSION_FILE: &str = "version.txt";

type Version = [u32; 4];

/// `v1.2.3` or `1.2.3`, and `1.2.3.4` for something small.
fn parse(text: &str) -> Option<Version> {
    let mut parts = text.trim().trim_start_matches('v').split('.').map(|part| part.parse().ok());
    let version =
        [parts.next()??, parts.next()??, parts.next()??, parts.next().unwrap_or(Some(0))?];
    parts.next().is_none().then_some(version)
}

fn name([major, minor, patch, small]: Version) -> String {
    let small = if small > 0 { format!(".{small}") } else { String::new() };
    format!("{major}.{minor}.{patch}{small}")
}

fn own_version() -> anyhow::Result<Version> {
    parse(&rs_ipc::version()).context("this program has no version")
}

fn folder() -> anyhow::Result<PathBuf> {
    Ok(paths::data_dir()?.join("update"))
}

/// Complete and checked, waiting for the next start.
fn ready() -> anyhow::Result<PathBuf> {
    Ok(folder()?.join("ready"))
}

fn waiting() -> Option<Version> {
    parse(&fs::read_to_string(ready().ok()?.join(VERSION_FILE)).ok()?)
}

/// Starts `--update` in the background.
pub fn look() {
    let spawn = || -> anyhow::Result<()> {
        Command::new(std::env::current_exe()?)
            .arg("--update")
            .creation_flags(BELOW_NORMAL_PRIORITY_CLASS.0)
            .spawn()?;
        Ok(())
    };
    if let Err(error) = spawn() {
        tracing::warn!("cannot look for a new version: {error:#}");
    }
}

/// Looks for a newer version and fetches it. Returns what to tell.
pub fn update() -> anyhow::Result<String> {
    ensure!(
        setup::is_installed(),
        "only the installed copy updates itself. This one was built or copied by hand"
    );
    let own = own_version()?;
    let newest = newest().context("could not ask GitHub for the newest version")?;
    if newest <= own {
        return Ok(format!("Version {} is the newest", name(own)));
    }
    let message = format!("Version {} is used after the next start of rs-shell", name(newest));
    if waiting() == Some(newest) {
        return Ok(message);
    }
    let path = format!("{RELEASES}/download/v{}/{PACKAGE}", name(newest));
    let package = get(&path)?.body;
    let sum = get(&format!("{path}.sha256"))?.body;
    let sum = String::from_utf8_lossy(&sum).split_whitespace().next().unwrap_or("").to_owned();
    ensure!(
        sum.eq_ignore_ascii_case(&sha256(&package)?),
        "the download is damaged and was thrown away"
    );
    stage(&package, newest)?;
    Ok(message)
}

fn stage(package: &[u8], version: Version) -> anyhow::Result<()> {
    let (folder, ready) = (folder()?, ready()?);
    let (file, new) = (folder.join(PACKAGE), folder.join("new"));
    let _ = fs::remove_dir_all(&new);
    fs::create_dir_all(&new).context("no place for the new version")?;
    fs::write(&file, package).context("could not keep the new version")?;
    // A part of Windows since 2018. It knows ZIP files as well.
    let status = Command::new(recovery::system_file("tar.exe")?)
        .arg("-xf")
        .arg(&file)
        .arg("-C")
        .arg(&new)
        .creation_flags(CREATE_NO_WINDOW.0)
        .status()
        .context("could not run tar.exe")?;
    let _ = fs::remove_file(&file);
    ensure!(status.success(), "the package could not be extracted");
    setup::check_package(&new)?;
    fs::write(new.join(VERSION_FILE), name(version))?;
    let _ = fs::remove_dir_all(&ready);
    // Only a complete one gets this name.
    setup::patient(|| fs::rename(&new, &ready)).context("could not keep the new version")
}

/// Puts a waiting version in place and starts it. Returns whether this program has to make room.
pub fn apply(arguments: &[&str]) -> bool {
    if waiting().is_none() || !setup::is_installed() || setup::running().is_some() {
        return false;
    }
    match install_waiting(arguments) {
        Ok(()) => true,
        Err(error) => {
            tracing::error!("the new version could not be installed: {error:#}");
            false
        }
    }
}

fn install_waiting(arguments: &[&str]) -> anyhow::Result<()> {
    const PATIENCE: Duration = Duration::from_secs(60);
    let version = waiting().context("there is none")?;
    let busy = folder()?.join("installing");
    let _ = fs::remove_dir_all(&busy);
    // Under another name it is not tried again, whatever happens now.
    let ready = ready()?;
    setup::patient(|| fs::rename(&ready, &busy))?;
    let result = (|| {
        ensure!(version > own_version()?, "it is not newer than this one");
        // The new version knows best what belongs to it.
        let mut child = Command::new(busy.join("install.exe")).arg("--install").spawn()?;
        let end = Instant::now() + PATIENCE;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() > end {
                child.kill()?;
                bail!("the installer did not end");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        ensure!(status.success(), "the installer failed, see its log");
        tracing::info!(version = name(version), "installed a new version");
        Command::new(setup::program()?).args(arguments).spawn().context("it does not start")?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&busy);
    result
}

/// Ends the running rs-shell and starts it again the same way. Open programs stay.
pub fn restart() -> anyhow::Result<String> {
    let ask = |mode| {
        let pipe = pipe_name(mode).ok()?;
        client::request(&pipe, &Request::GetStatus, Duration::from_secs(2)).ok()
    };
    let found =
        [RunMode::Shell, RunMode::DryRun].into_iter().find_map(|mode| ask(mode).map(|r| (mode, r)));
    let (mode, reply) = found.context("rs-shell is not running")?;
    // SAFETY: the opened handle is ours. The components end with the job of the supervisor.
    unsafe {
        let process = Handle::from_raw(OpenProcess(PROCESS_TERMINATE, false, reply.server_pid)?);
        TerminateProcess(process.raw(), 1)?;
    }
    recovery::wait_for_exit(reply.server_pid, Duration::from_secs(5));
    // If rs-shell is the shell of this user, Windows itself starts it again.
    let end = Instant::now() + Duration::from_secs(4);
    while mode == RunMode::Shell && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(250));
        if ask(mode).is_some() {
            return Ok("rs-shell was started again".to_owned());
        }
    }
    let shell = mode == RunMode::Shell && !recovery::explorer_is_shell();
    let argument = if shell { "--skip-autorun" } else { "--dry-run" };
    Command::new(std::env::current_exe()?).arg(argument).spawn()?;
    Ok("rs-shell was started again".to_owned())
}

fn newest() -> anyhow::Result<Version> {
    // Leads to .../releases/tag/v1.2.3
    let address = request(w!("HEAD"), &format!("{RELEASES}/latest"))?.address;
    let tag = address.rsplit_once("/tag/").map(|(_, tag)| tag);
    tag.and_then(parse).with_context(|| format!("no version in {address}"))
}

fn sha256(data: &[u8]) -> anyhow::Result<String> {
    let mut hash = [0u8; 32];
    // SAFETY: a pseudo-handle that is always valid, and slices that outlive the call.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash) }.ok()?;
    Ok(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

struct Answer {
    /// After all redirections.
    address: String,
    body: Vec<u8>,
}

fn get(path: &str) -> anyhow::Result<Answer> {
    request(w!("GET"), path).with_context(|| format!("could not download {path}"))
}

struct Internet(*mut std::ffi::c_void);

impl Internet {
    fn new(handle: *mut std::ffi::c_void) -> windows::core::Result<Self> {
        if handle.is_null() { Err(windows::core::Error::from_thread()) } else { Ok(Self(handle)) }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: opened by WinHTTP and closed once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// Over HTTPS only. WinHTTP checks the certificate, and never goes from HTTPS to HTTP.
fn request(verb: PCWSTR, path: &str) -> anyhow::Result<Answer> {
    const HTTPS: u16 = 443;
    let path = HSTRING::from(path);
    // SAFETY: the strings and buffers outlive the calls and are given with their sizes. The
    // handles are closed in the opposite order.
    unsafe {
        let proxy = WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY;
        let session =
            Internet::new(WinHttpOpen(w!("rs-shell"), proxy, PCWSTR::null(), PCWSTR::null(), 0))?;
        let connection = Internet::new(WinHttpConnect(session.0, HOST, HTTPS, 0))?;
        let request = Internet::new(WinHttpOpenRequest(
            connection.0,
            verb,
            &path,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let (mut status, mut size) = (0u32, size_of::<u32>() as u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut size,
            std::ptr::null_mut(),
        )?;
        ensure!(status == 200, "the server answered {status}");
        let mut address = [0u16; 2048];
        let mut size = size_of_val(&address) as u32;
        WinHttpQueryOption(
            request.0,
            WINHTTP_OPTION_URL,
            Some(address.as_mut_ptr().cast()),
            &mut size,
        )?;
        let address = PWSTR(address.as_mut_ptr()).to_string()?;
        let mut body = Vec::new();
        let mut part = vec![0u8; 64 << 10];
        loop {
            let mut count = 0;
            WinHttpReadData(request.0, part.as_mut_ptr().cast(), part.len() as u32, &mut count)?;
            if count == 0 {
                return Ok(Answer { address, body });
            }
            body.extend_from_slice(&part[..count as usize]);
            ensure!(body.len() <= LARGEST, "the file is too large");
        }
    }
}

/// Removes what is waiting.
pub fn forget() {
    if let Ok(folder) = folder() {
        let _ = fs::remove_dir_all::<&Path>(&folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_as_numbers() {
        assert_eq!(parse("v0.10.2"), Some([0, 10, 2, 0]));
        assert_eq!(parse("1.2.3\r\n"), Some([1, 2, 3, 0]));
        for wrong in ["", "v1.2", "1.2.3.4.5", "1.2.3.x", "1.2.x", "latest"] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
        assert!(parse("0.10.0") > parse("0.9.9"));
        assert!(parse("0.3.0.1") > parse("0.3.0") && parse("0.3.1") > parse("0.3.0.1"));
        for text in ["0.3.0", "0.3.0.1"] {
            assert_eq!(name(parse(text).unwrap()), text);
        }
        assert!(own_version().is_ok());
    }

    #[test]
    fn the_sum_is_the_usual_one() {
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256(b"abc").unwrap(), expected);
    }
}
