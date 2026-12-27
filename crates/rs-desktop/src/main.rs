//! The desktop: one window behind all others, across all monitors, with the wallpaper.
//! Runs only while `rs-shell-boot` is the shell.

#![windows_subsystem = "windows"]

mod desktop;
mod folders;
mod icons;
mod layout;
mod panel;
mod shelf;
mod wallpaper;

use std::process::ExitCode;

use anyhow::{Context, bail};
use rs_ipc::{config::Config, logging, protocol::RunMode};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

fn main() -> ExitCode {
    let config = Config::load().unwrap_or_default();
    // Without a log file the desktop still works, and there is nowhere to report the problem.
    let _ = logging::init("rs-desktop", config.log_level);
    match run(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(config: Config) -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let ["--mode", mode, "--pipe", pipe] = args.as_slice() else {
        bail!("rs-desktop is started by rs-shell-boot");
    };
    if RunMode::from_arg(mode).with_context(|| format!("unknown mode {mode:?}"))? != RunMode::Shell
    {
        bail!("explorer.exe provides the desktop in a dry run");
    }
    // SAFETY: no pointers are passed, and no window exists yet, as the call requires.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .context("could not enable per-monitor DPI awareness")?;
    desktop::run(config, pipe)
}
