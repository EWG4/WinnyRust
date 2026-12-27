//! The solar system as a quiet page for a computer that rests: Win+Shift+E.
//!
//! - [`sky`]: where everything is at a given time
//! - [`draw`], [`texture`], [`station`]: draws it, on the processor alone
//! - [`scene`], [`bodies`], [`maps`]: what there is, and how it is seen
//! - [`page`], [`face`]: the window, the clock and what is known about a planet
//! - [`net`], [`clock`]: the weather, the space station, the time and the place

#![windows_subsystem = "windows"]

mod air;
mod bodies;
mod clock;
mod clouds;
mod draw;
mod face;
mod globe;
mod hull;
mod lanes;
mod maps;
mod math;
mod net;
mod page;
mod scene;
mod sky;
mod station;
mod texture;

use std::process::ExitCode;

use anyhow::Context;
use rs_ipc::{config::Config, logging};
use windows::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
    UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
};

fn main() -> ExitCode {
    let level = Config::load().unwrap_or_default().log_level;
    // Without a log file it still works, and there is nowhere to report the problem.
    let _ = logging::init("rs-orbit", level);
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
    // Opened by the taskbar because nobody has used the computer for a while.
    page::run(std::env::args().any(|argument| argument == "--rest"))
}
