//! Start menu, and the search window with `--search`. `rs-shell-boot` starts it for each use; it ends when it closes.

#![windows_subsystem = "windows"]

mod files;
mod hits;
mod icons;
mod index;
mod pins;
mod power;
mod run;
mod search;
mod ui;
mod usage;
mod worker;

use std::process::ExitCode;

use anyhow::{Context, bail};
use rs_ipc::{
    config::Config,
    logging,
    protocol::{LauncherPage, RunMode},
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

fn main() -> ExitCode {
    let config = Config::load().unwrap_or_default();
    // Without a log file the launcher still works, and there is nowhere to report the problem.
    let _ = logging::init("rs-launcher", config.log_level);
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
    if args == ["--names"] {
        // For the next search. Without a window, and only one at a time.
        return Ok(rs_system::names::refresh(&rs_ipc::paths::names_file()?)?);
    }
    let (mode, pipe, page) = match args.as_slice() {
        ["--mode", mode, "--pipe", pipe] => (mode, pipe, LauncherPage::Start),
        ["--mode", mode, "--pipe", pipe, "--search"] => (mode, pipe, LauncherPage::Search),
        ["--mode", mode, "--pipe", pipe, "--run"] => (mode, pipe, LauncherPage::Run),
        _ => bail!("rs-launcher is started by rs-shell-boot"),
    };
    let mode = RunMode::from_arg(mode).with_context(|| format!("unknown mode {mode:?}"))?;
    // SAFETY: no pointers are passed, and no window exists yet, as the call requires.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .context("could not enable per-monitor DPI awareness")?;
    match page {
        LauncherPage::Run => run::run(config, pipe),
        page => ui::run(config, mode, pipe, page == LauncherPage::Search),
    }
}
