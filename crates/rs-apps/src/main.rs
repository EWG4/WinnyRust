//! Our own programs besides the shell: `rs-apps player`. The list is in `rs_ui::programs`.

#![windows_subsystem = "windows"]

mod app;
mod files;
mod film;
mod media;
mod player;
mod taskbar;

use std::process::ExitCode;

use anyhow::{Context, bail};
use rs_ipc::{config::Config, logging};
use rs_ui::{programs, theme};
use windows::Win32::{
    System::Ole::OleInitialize,
    UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
};

fn main() -> ExitCode {
    let config = Config::load().unwrap_or_default();
    // Without a log file it still works, and there is nowhere to report the problem.
    let _ = logging::init("rs-apps", config.log_level);
    match run(&config, std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(config: &Config, mut words: Vec<String>) -> anyhow::Result<()> {
    let name = if words.is_empty() { "player".into() } else { words.remove(0) };
    let program = programs::find(&name).with_context(|| format!("no program called {name}"))?;
    // SAFETY: no window exists yet, as the first call requires. OLE stays until the end.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .context("could not enable per-monitor DPI awareness")?;
        OleInitialize(None).context("could not start OLE")?;
    }
    theme::apply_all(config);
    match program.id {
        "player" => app::run(program, player::Player::new(), words),
        id => bail!("{id} has no window"),
    }
}
