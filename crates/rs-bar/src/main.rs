//! The taskbar: one always-on-top strip per monitor with the open windows and a clock.
//! Started by `rs-shell-boot`.

#![windows_subsystem = "windows"]

mod actions;
mod app;
mod bar;
mod calendar;
mod clips;
mod clock;
mod desktops;
mod drives;
mod emoji;
mod flyouts;
mod fullscreen;
mod genie;
mod hooks;
mod hotkeys;
mod icons;
mod jump;
mod keys;
mod layouts;
mod marks;
mod media;
mod monitors;
mod notices;
mod orbit;
mod peek;
mod preview;
mod quick;
mod reserve;
mod screen;
mod snip;
mod sounds;
mod spaces;
mod status;
mod switcher;
mod takeover;
mod telemetry;
mod toasts;
mod tooltip;
mod tray;
mod windows_list;

use rs_system::{audio, netinfo};
use std::process::ExitCode;

use anyhow::{Context, bail};
use rs_ipc::{config::Config, logging, protocol::RunMode};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

fn main() -> ExitCode {
    // A broken config must never keep the bar from starting.
    let (config, problem) = match Config::load() {
        Ok(config) => (config, None),
        Err(error) => (Config::default(), Some(error)),
    };
    // Without a log file the bar still works, and there is nowhere to report the problem.
    let _ = logging::init("rs-bar", config.log_level);
    if let Some(error) = problem {
        tracing::warn!(%error, "using the default configuration");
    }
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
        bail!("rs-bar is started by rs-shell-boot; run `rs-shell-boot --dry-run` instead");
    };
    let mode = RunMode::from_arg(mode).with_context(|| format!("unknown mode {mode:?}"))?;

    // SAFETY: no pointers are passed, and no window exists yet, as the call requires.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .context("could not enable per-monitor DPI awareness")?;
    app::run(config, mode, pipe)
}
