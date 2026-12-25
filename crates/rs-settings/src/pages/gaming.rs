use windows::Win32::UI::Shell::{FOLDERID_AppCaptures, SHSetKnownFolderPath};
use windows::core::HSTRING;

use super::{Flag, Hive, children, number_choice, system::open_folder};
use crate::{
    model::{After, Page, Row},
    sys,
};

const BAR: &str = r"Software\Microsoft\GameBar";
const DVR: &str = r"Software\Microsoft\Windows\CurrentVersion\GameDVR";

pub fn rows() -> Vec<Row> {
    let mut rows = children(
        Page::Gaming,
        &[
            (Page::GameBar, "Controller, shortcuts"),
            (Page::Captures, "Where screenshots and clips go, recording"),
            (Page::GameMode, "Less in the background while playing"),
        ],
    );
    rows.push(Row::new('\u{F211}', "Graphics").group("Related").go(Page::Graphics));
    rows.push(Row::new('\u{E962}', "Mouse").go(Page::Mouse));
    rows
}

pub fn bar_rows() -> Vec<Row> {
    vec![
        Flag::user(BAR, "UseNexusForGameBarEnabled")
            .on_by_default()
            .row(Row::new('\u{E7FC}', "The Xbox button of a controller opens it")),
        Flag::user(BAR, "GamepadNexusChordEnabled")
            .row(Row::new('\u{E7FC}', "View + Menu work as the Xbox button")),
        Flag::user(BAR, "ShowStartupPanel")
            .on_by_default()
            .row(Row::new('\u{E82F}', "Show tips when a game starts")),
        Row::new('\u{E946}', "Game Bar itself")
            .group("Good to know")
            .about("It is an app that needs explorer.exe as the shell"),
        Row::new('\u{F211}', "Graphics").go(Page::Graphics),
    ]
}

pub fn capture_rows() -> Vec<Row> {
    let folder = sys::known_folder(&FOLDERID_AppCaptures);
    let own = folder.clone();
    let mut rows = vec![
        Row::new('\u{E8B7}', "Captures location")
            .group("Folder")
            .about(folder.map_or_else(|| "Not set up".into(), |path| path.display().to_string()))
            .button("Change", || {
                let title = "Folder for screenshots and clips";
                let Some(path) = sys::choose(title, None)? else { return Ok(After::Stay) };
                // SAFETY: the id and the string outlive the call.
                unsafe {
                    SHSetKnownFolderPath(&FOLDERID_AppCaptures, 0, None, &HSTRING::from(path))?;
                }
                Ok(After::Reload)
            }),
    ];
    if let Some(path) = own {
        rows.push(
            Row::new('\u{E838}', "Open the folder").button("Open", move || open_folder(&path)),
        );
    }
    let choice = |row, name, options: &[(u32, &str)], default| {
        number_choice(row, Hive::User, DVR, name, options, default)
    };
    rows.extend([
        Flag::user(DVR, "AppCaptureEnabled")
            .on_by_default()
            .row(Row::new('\u{E714}', "Allow recording").group("Recording")),
        Flag::user(DVR, "HistoricalCaptureEnabled").row(
            Row::new('\u{E81C}', "Record what happened").about("Always keeps the last moments"),
        ),
        choice(
            Row::new('\u{E823}', "Keep the last"),
            "HistoricalBufferLength",
            &[
                (15, "15 seconds"),
                (30, "30 seconds"),
                (60, "1 minute"),
                (180, "3 minutes"),
                (600, "10 minutes"),
            ],
            30,
        ),
        choice(
            Row::new('\u{E916}', "Frames per second").group("Quality"),
            "VideoEncodingFrameRateMode",
            &[(0, "30"), (1, "60")],
            0,
        ),
        choice(
            Row::new('\u{E714}', "Video quality"),
            "VideoEncodingBitrateMode",
            &[(1, "High"), (2, "Standard")],
            2,
        ),
        Flag::user(DVR, "CursorCaptureEnabled")
            .on_by_default()
            .row(Row::new('\u{E8B0}', "Record the pointer")),
        Flag::user(DVR, "AudioCaptureEnabled")
            .on_by_default()
            .row(Row::new('\u{E767}', "Record the sound").group("Sound")),
        choice(
            Row::new('\u{E767}', "Sound quality"),
            "AudioEncodingBitrate",
            &[
                (96_000, "96 kbps"),
                (128_000, "128 kbps"),
                (160_000, "160 kbps"),
                (192_000, "192 kbps"),
            ],
            128_000,
        ),
    ]);
    rows
}

pub fn mode_rows() -> Vec<Row> {
    vec![
        Flag::user(BAR, "AutoGameModeEnabled").on_by_default().row(
            Row::new('\u{E7FC}', "Game Mode")
                .about("Turns things off in the background while a game runs"),
        ),
        Row::new('\u{F211}', "Graphics").group("Related").go(Page::Graphics),
        Row::new('\u{E945}', "Power").go(Page::Power),
    ]
}
