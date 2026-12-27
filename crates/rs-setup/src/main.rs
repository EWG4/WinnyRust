//! The whole of WinnyRust in one file: a window with a few choices, and behind the program the
//! package with everything else. `scripts/package.ps1` puts the two together.
//!
//! The installation itself is that of `rs-shell-boot.exe --install`, for the current user only.

#![windows_subsystem = "windows"]

mod package;
mod ui;
mod work;

use std::process::ExitCode;

use anyhow::Context;
use rs_ipc::{config::LogLevel, logging};
use windows::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
    UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
};

fn main() -> ExitCode {
    // Without a log file it still works, and there is nowhere to report the problem.
    let _ = logging::init("rs-setup", LogLevel::default());
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<()> {
    // SAFETY: no window exists yet, as the first call requires. COM stays until the end.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .context("could not enable per-monitor DPI awareness")?;
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().context("could not start COM")?;
    }
    ui::run()
}
