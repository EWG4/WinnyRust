//! The installation, step by step, on a thread of its own.

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};
use rs_ipc::{
    client,
    config::{self, Config},
    pipe::pipe_name,
    protocol::{Request, RunMode},
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::package;

const BOOT: &str = "rs-shell-boot.exe";

/// What the user can choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    /// Instead of explorer.exe, from the next sign-in on.
    pub sign_in: bool,
    pub solar_system: bool,
    pub start_now: bool,
}

/// As it is on this computer. Everything is on where nothing is installed yet.
pub fn current() -> Choice {
    const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
    let is_new = !installed().is_ok_and(|boot| boot.is_file());
    let shell = rs_system::registry::user_text(WINLOGON, "Shell").unwrap_or_default();
    Choice {
        sign_in: is_new || shell.to_lowercase().contains(BOOT),
        solar_system: Config::load().is_ok_and(|config| config.orbit.enabled),
        start_now: true,
    }
}

/// Whether it is the desktop right now.
pub fn is_running() -> bool {
    [RunMode::Shell, RunMode::DryRun].into_iter().any(|mode| {
        pipe_name(mode).is_ok_and(|pipe| {
            client::request(&pipe, &Request::GetStatus, Duration::from_millis(500)).is_ok()
        })
    })
}

fn installed() -> anyhow::Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").context("%LOCALAPPDATA% is not set")?;
    Ok(PathBuf::from(local).join(r"Programs\rs-shell").join(BOOT))
}

/// Tells how far it is, from 0 to 1.
pub fn install(choice: Choice, report: &dyn Fn(f32, &'static str)) -> anyhow::Result<()> {
    const UNPACKING: &str = "Unpacking";
    report(0.02, UNPACKING);
    let own = std::env::current_exe().context("cannot find my own path")?;
    let folder = std::env::temp_dir().join(format!("WinnyRust-setup-{}", std::process::id()));
    fs::create_dir_all(&folder).context("no place to unpack")?;
    let result =
        unpack(&own, &folder, &|share| report(0.05 + 0.6 * share, UNPACKING)).and_then(|source| {
            report(0.7, "Copying the programs");
            run(&source.join(BOOT), "--install")
        });
    // Everything in there was unpacked a moment ago, by us.
    if let Err(error) = fs::remove_dir_all(&folder) {
        tracing::info!(%error, "the unpacked files stay in the folder for temporary files");
    }
    result?;

    report(0.88, "Your choices");
    let boot = installed()?;
    let before = current();
    if before.solar_system != choice.solar_system {
        config::set("orbit", "enabled", choice.solar_system).context("could not save a setting")?;
    }
    run(&boot, if choice.sign_in { "--sign-in-on" } else { "--sign-in-off" })?;
    report(1.0, "Done");
    Ok(())
}

/// Takes the place of explorer.exe, or of an older version that runs.
pub fn start() -> anyhow::Result<()> {
    let boot = installed()?;
    let argument = if is_running() { "--restart" } else { "--start" };
    hidden(&boot, argument).spawn().context("could not start it")?;
    Ok(())
}

/// Returns the folder with the programs.
fn unpack(own: &Path, folder: &Path, report: &dyn Fn(f32)) -> anyhow::Result<PathBuf> {
    let archive = folder.join("package.zip");
    if !package::unpack(own, &archive).context("could not unpack")? {
        // The ZIP file has the programs next to this one.
        let beside = own.parent().context("cannot find my own folder")?;
        ensure!(
            beside.join(BOOT).is_file(),
            "This file is not complete. Please download it again."
        );
        return Ok(beside.to_owned());
    }
    let target = folder.join("files");
    fs::create_dir_all(&target)?;
    let windows = std::env::var_os("SystemRoot").context("%SystemRoot% is not set")?;
    // A part of Windows since 2018. It knows ZIP files as well.
    let mut child = Command::new(Path::new(&windows).join(r"System32\tar.exe"))
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(&target)
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .context("could not run tar.exe")?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        // It does not say how far it is. This gets slower, but never stands still.
        report(1.0 - (-started.elapsed().as_secs_f32() / 1.5).exp());
        std::thread::sleep(Duration::from_millis(40));
    };
    ensure!(status.success(), "The package is damaged. Please download it again.");
    Ok(target)
}

fn hidden(program: &Path, argument: &str) -> Command {
    let mut command = Command::new(program);
    command.arg(argument).creation_flags(CREATE_NO_WINDOW.0);
    command
}

fn run(program: &Path, argument: &str) -> anyhow::Result<()> {
    let output = hidden(program, argument)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not start {}", program.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim().trim_start_matches("error: ");
    tracing::info!(argument, text, "done");
    if !output.status.success() {
        bail!("{text}");
    }
    Ok(())
}
