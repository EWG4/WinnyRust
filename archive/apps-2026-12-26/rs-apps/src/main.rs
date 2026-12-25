//! Small programs in one file: `rs-apps calculator`. They stand in for apps of Windows that show
//! no window without explorer.exe. The list is in `rs_ui::programs`.

#![windows_subsystem = "windows"]

mod app;
mod calculator;
mod camera;
mod clock;
mod dates;
mod files;
mod http;
mod json;
mod media;
mod news;
mod photos;
mod player;
mod recorder;
mod store;
mod taskbar;
mod todo;
mod voice;
mod weather;
mod widgets;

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
    let name = if words.is_empty() { "calculator".into() } else { words.remove(0) };
    let program = programs::find(&name).with_context(|| format!("no program called {name}"))?;
    // SAFETY: no window exists yet, as the first call requires. OLE stays until the end.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .context("could not enable per-monitor DPI awareness")?;
        OleInitialize(None).context("could not start OLE")?;
    }
    theme::apply(&config.ui);
    match program.id {
        "calculator" => app::run(program, calculator::Calculator::new(), words),
        "clock" if words.first().is_some_and(|word| word == "--ring") => {
            let ring = clock::Ring::new(&words[1..]);
            app::run_as("ring", program, ring, Vec::new(), true)
        }
        "clock" => app::run(program, clock::Clock::new(), words),
        "todo" => app::run(program, todo::ToDo::new(), words),
        "player" => app::run(program, player::Player::new(), words),
        "photos" => app::run(program, photos::Photos::new(), words),
        "recorder" => app::run(program, recorder::Recorder::new(), words),
        "camera" => app::run(program, camera::Camera::new(), words),
        "weather" => app::run(program, weather::Weather::new(), words),
        "news" => app::run(program, news::Reader::new(), words),
        "store" => app::run(program, store::Store::new(), words),
        "voice" => voice::run(),
        "widgets" => widgets::run(),
        id => bail!("{id} has no window"),
    }
}
