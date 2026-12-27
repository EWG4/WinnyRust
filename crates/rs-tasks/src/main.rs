//! The task manager: what runs, what it costs, and what starts with Windows.

#![windows_subsystem = "windows"]

mod actions;
mod devices;
mod fields;
mod groups;
mod hardware;
mod history;
mod services;
mod system;
mod ui;
mod users;
mod worker;

use rs_system::{registry, startup};
use std::process::ExitCode;

use anyhow::Context;
use rs_ipc::{config::Config, logging};
use windows::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
    UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
};

fn main() -> ExitCode {
    let config = Config::load().unwrap_or_default();
    // Without a log file it still works, and there is nowhere to report the problem.
    let _ = logging::init("rs-tasks", config.log_level);
    match run(&config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(config: &Config) -> anyhow::Result<()> {
    // SAFETY: no window exists yet, as the first call requires. COM stays until the end.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .context("could not enable per-monitor DPI awareness")?;
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().context("could not start COM")?;
    }
    ui::run(config, std::env::args().any(|argument| argument == "--network"))
}
