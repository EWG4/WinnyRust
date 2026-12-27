//! The file manager: `rs-files [folder]` or `rs-files --select file`. A tab that is dragged out
//! of its window opens with `--at left,top,width,height --tab tab`.

#![windows_subsystem = "windows"]

use std::{path::PathBuf, process::ExitCode};

use anyhow::Context;
use rs_files::{
    places::Location,
    tab::Tab,
    ui::{self, Start, WindowPlace},
};
use rs_ipc::{config::Config, logging};
use windows::Win32::{
    System::Ole::OleInitialize,
    UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
};

fn main() -> ExitCode {
    let config = Config::load().unwrap_or_default();
    // Without a log file it still works, and there is nowhere to report the problem.
    let _ = logging::init("rs-files", config.log_level);
    match run(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(config: Config) -> anyhow::Result<()> {
    // SAFETY: no window exists yet, as the first call requires. OLE is needed for the clipboard
    // and for dragging, and stays until the process ends.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .context("could not enable per-monitor DPI awareness")?;
        OleInitialize(None).context("could not start OLE")?;
    }
    // Only now can the places be found that are no folders on a disk.
    ui::run(config, arguments(std::env::args().skip(1).collect()))
}

fn arguments(arguments: Vec<String>) -> Start {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let (location, reveal) = match words.as_slice() {
        ["--at", place, "--tab", tab] => {
            let (tab, place) = (Tab::unpack(tab), WindowPlace::parse(place));
            return Start { tab, place, ..Start::default() };
        }
        ["--select", file] => {
            // Other programs also write paths with the other slash, which the shell does not know.
            let file = PathBuf::from(file.replace('/', r"\"));
            let folder = file.parent().filter(|folder| folder.is_dir());
            (folder.map_or(Location::Home, |folder| Location::Folder(folder.into())), vec![file])
        }
        // A path with spaces that nobody put in quotes arrives in pieces.
        [folder, ..] => {
            let whole = Location::parse(&words.join(" "));
            (whole.or_else(|| Location::parse(folder)).unwrap_or(Location::Home), Vec::new())
        }
        [] => (Location::Home, Vec::new()),
    };
    Start { tab: Some(Tab::new(location)), reveal, place: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        let start = |words: &[&str]| arguments(words.iter().map(|w| (*w).to_owned()).collect());
        let parse = |words: &[&str]| {
            let start = start(words);
            (start.tab.unwrap().location, start.reveal)
        };
        let torn = start(&["--at", "-5,7,900,600", "--tab", r"home|C:\Windows|1"]);
        assert_eq!(torn.place.map(|place| (place.left, place.height)), Some((-5, 600)));
        let tab = torn.tab.unwrap();
        assert_eq!(tab.location, Location::Folder(r"C:\Windows".into()));
        assert_eq!(tab.back, [Location::Home]);
        assert!(start(&["--at", "1,2,3", "--tab", ""]).place.is_none());
        assert_eq!(parse(&[]).0, Location::Home);
        assert_eq!(parse(&[r"C:\"]).0, Location::Folder(r"C:\".into()));
        let split = parse(&[r"C:\Program", "Files"]).0;
        assert_eq!(split, Location::Folder(r"C:\Program Files".into()));
        assert_eq!(parse(&["nonsense"]).0, Location::Home);
        let (folder, reveal) = parse(&["--select", r"C:\Windows\explorer.exe"]);
        assert_eq!(folder, Location::Folder(r"C:\Windows".into()));
        assert_eq!(reveal, [PathBuf::from(r"C:\Windows\explorer.exe")]);
        let (_, reveal) = parse(&["--select", "C:/Windows/explorer.exe"]);
        assert_eq!(reveal[0].as_os_str(), r"C:\Windows\explorer.exe");
    }
}
