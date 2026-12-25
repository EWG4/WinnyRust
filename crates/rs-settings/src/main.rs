//! The settings: `rs-settings [page]`, with our names for the pages or those of Windows.
//!
//! The settings app of Windows cannot open a window without explorer.exe.

#![windows_subsystem = "windows"]

mod admin;
mod index;
mod model;
mod pages;
mod sys;
mod ui;
mod wmi;
mod worker;

use std::process::ExitCode;

use anyhow::Context;
use rs_ipc::{config::Config, logging};
use windows::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
    UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
};

use model::Page;

fn main() -> ExitCode {
    let config = Config::load().unwrap_or_default();
    // Without a log file it still works, and there is nowhere to report the problem.
    let _ = logging::init("rs-settings", config.log_level);
    match run(&config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(config: &Config) -> anyhow::Result<()> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if words.first().is_some_and(|word| word == "--admin") {
        // SAFETY: COM for this thread, until the process ends.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().context("no COM")?;
        return admin::carry_out(&words[1..]);
    }
    if words.first().is_some_and(|word| word == "--index") {
        // SAFETY: COM for this thread, until the process ends.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().context("no COM")?;
        return index::save(&index::build()).context("could not save the list of settings");
    }
    let page = words.first().and_then(|name| Page::named(name));
    if ui::show_running(page) {
        return Ok(());
    }
    // SAFETY: no window exists yet, as the first call requires. COM stays until the end.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .context("could not enable per-monitor DPI awareness")?;
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().context("could not start COM")?;
    }
    ui::run(config, page.unwrap_or(Page::System))
}
