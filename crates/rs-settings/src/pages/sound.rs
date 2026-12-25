use std::time::Duration;

use anyhow::bail;
use rs_system::audio::{self, Device, Format};
use windows::Win32::{
    Media::Audio::{PlaySoundW, SND_ALIAS, SND_SYNC},
    System::Registry::HKEY_CURRENT_USER,
};
use windows::core::w;

use super::{Hive, Sheet, number_choice};
use crate::{
    model::{After, Page, Row, percent},
    sys,
};

const MONO: &str = r"Software\Microsoft\Multimedia\Audio";

fn devices(input: bool) -> Vec<Device> {
    audio::devices(input)
        .inspect_err(|error| tracing::warn!(%error, "cannot list the sound devices"))
        .unwrap_or_default()
}

/// Left and right as one, also on the page for people who hear with one ear.
pub fn mono_row() -> Row {
    let on = sys::number(HKEY_CURRENT_USER, MONO, "AccessibilityMonoMixState") == Some(1);
    Row::new('\u{E7F3}', "Mono audio").about("Left and right sound the same").switch(on, |on| {
        sys::set_number(HKEY_CURRENT_USER, MONO, "AccessibilityMonoMixState", on.into())
    })
}

pub fn rows() -> Vec<Row> {
    let mut rows = Vec::new();
    for input in [false, true] {
        let devices = devices(input);
        let (title, name, glyph) = if input {
            ("Input", "Microphone", '\u{E720}')
        } else {
            ("Output", "Speakers", '\u{E767}')
        };
        if devices.is_empty() {
            let text = if input { "No microphone is connected" } else { "Nothing can play sound" };
            rows.push(Row::new(glyph, name).group(title).text(text));
        } else {
            rows.extend(device_rows(devices, title, name, glyph));
        }
        if !input {
            rows.push(mono_row());
        }
    }
    rows.push(number_choice(
        Row::new('\u{E717}', "During a call").group("More").about("What other sounds do"),
        Hive::User,
        MONO,
        "UserDuckingPreference",
        &[(3, "Stay as loud"), (2, "Half as loud"), (1, "80% quieter"), (0, "Go silent")],
        1,
    ));
    rows.push(Row::new('\u{E9E9}', "Volume mixer").about("The volume of each app").go(Page::Mixer));
    rows.push(
        Row::new('\u{E7F6}', "All sound devices")
            .about("Also those that are switched off")
            .go(Page::SoundDevices),
    );
    rows.push(Row::new('\u{E90F}', "Sound does not work").go(Page::Troubleshoot));
    rows.push(
        Row::new('\u{E8D6}', "Sounds of Windows")
            .open("rundll32.exe", "shell32.dll,Control_RunDLL mmsys.cpl,,2"),
    );
    rows
}

fn volume_rows(id: &str) -> Vec<Row> {
    let Ok(volume) = audio::device_volume(id) else { return Vec::new() };
    let (own, muted) = (id.to_owned(), id.to_owned());
    vec![
        Row::new(volume.glyph(), "Volume")
            .slider(volume.level, percent, move |level| Ok(audio::set_device_level(&own, level)?)),
        Row::new('\u{E74F}', "Mute")
            .switch(volume.muted, move |on| Ok(audio::mute_device(&muted, on)?)),
    ]
}

fn device_rows(devices: Vec<Device>, title: &'static str, name: &str, glyph: char) -> Vec<Row> {
    let names = devices.iter().map(|device| device.name.clone()).collect();
    let current = devices.iter().position(|device| device.current);
    let chosen = current.map(|index| devices[index].id.clone());
    let mut rows = vec![Row::new(glyph, name).group(title).about("The one programs use").choice(
        names,
        current,
        move |index| Ok(audio::select_device(&devices[index].id)?),
    )];
    if let Some(id) = chosen {
        rows.extend(volume_rows(&id));
        rows.push(
            Row::new('\u{E713}', "Properties")
                .about("Format, balance, enhancements, test")
                .go_to(Page::SoundDevice, &id),
        );
    }
    rows
}

pub fn device_list() -> Vec<Row> {
    let mut rows = Vec::new();
    for input in [false, true] {
        let glyph = if input { '\u{E720}' } else { '\u{E767}' };
        let list = audio::all_devices(input).unwrap_or_default();
        for (index, device) in list.into_iter().enumerate() {
            let state = match (device.current, device.active) {
                (true, _) => "In use",
                (_, true) => "Ready",
                _ => "Off or not connected",
            };
            let mut row =
                Row::new(glyph, device.name).about(state).go_to(Page::SoundDevice, &device.id);
            if index == 0 {
                row = row.group(if input { "Input" } else { "Output" });
            }
            rows.push(row);
        }
    }
    if rows.is_empty() {
        rows.push(Row::new('\u{E74F}', "There is no sound device"));
    }
    rows
}

fn format_name(format: Format) -> String {
    let channels = if format.channels == 1 { "channel" } else { "channels" };
    format!("{} {channels}, {} bit, {} Hz", format.channels, format.bits, format.rate)
}

pub fn device(id: &str) -> Sheet {
    let find =
        |input| audio::all_devices(input).unwrap_or_default().into_iter().find(|d| d.id == id);
    let (device, input) = match find(false) {
        Some(device) => (Some(device), false),
        None => (find(true), true),
    };
    let Some(device) = device else {
        return vec![Row::new('\u{E74F}', "This device is gone")].into();
    };
    let own = || id.to_owned();
    let mut rows = Vec::new();
    let (select, enable, rename) = (own(), own(), own());
    if device.active && !device.current {
        rows.push(Row::new('\u{E73E}', "Use this one").button("Use", move || {
            audio::select_device(&select)?;
            Ok(After::Reload)
        }));
    }
    rows.push(
        Row::new('\u{E7E8}', "Programs may use it")
            .switch(device.active, move |on| Ok(audio::enable_device(&enable, on)?)),
    );
    rows.push(Row::new('\u{E8AC}', "Name").about(audio::short_name(id).unwrap_or_default()).ask(
        "Rename",
        "New name of the device",
        "Name",
        move |name| {
            if name.trim().is_empty() {
                bail!("It needs a name");
            }
            audio::rename_device(&rename, name.trim())?;
            Ok(After::Reload)
        },
    ));
    if device.active {
        let first = rows.len();
        rows.extend(volume_rows(id));
        if let Some(row) = rows.get_mut(first) {
            row.group = Some("Volume");
        }
        let channels = audio::channels(id).unwrap_or_default();
        if channels.len() == 2 {
            for (channel, title) in [(0, "Left"), (1, "Right")] {
                let own = own();
                rows.push(Row::new('\u{E7F3}', title).slider(
                    channels[channel],
                    percent,
                    move |level| Ok(audio::set_channel(&own, channel as u32, level)?),
                ));
            }
        }
        let now = audio::format(id).ok();
        let formats = audio::formats(id);
        if !formats.is_empty() {
            let at = formats.iter().position(|format| Some(*format) == now);
            let options = formats.iter().map(|format| format_name(*format)).collect();
            let own = own();
            rows.push(
                Row::new('\u{E8D6}', "Format")
                    .group("Quality")
                    .about("Used while several programs share the device")
                    .choice(options, at, move |index| Ok(audio::set_format(&own, formats[index])?)),
            );
        }
        let (effects, exclusive, test) = (own(), own(), own());
        rows.push(
            Row::new('\u{E9E9}', "Audio enhancements")
                .about("Effects of the driver. Off helps when it sounds wrong")
                .switch(audio::has_effects(id), move |on| Ok(audio::set_effects(&effects, on)?)),
        );
        rows.push(
            Row::new('\u{E72E}', "A program may have it for itself")
                .switch(audio::is_exclusive_allowed(id), move |on| {
                    Ok(audio::allow_exclusive(&exclusive, on)?)
                }),
        );
        rows.push(if input {
            Row::new('\u{E720}', "Test the microphone")
                .group("Test")
                .about("Say something for three seconds. Nothing is kept")
                .button("Listen", move || {
                    let loudest = audio::listen(&test, Duration::from_secs(3))?;
                    Ok(After::Tell(if loudest < 0.005 {
                        "Nothing was heard".into()
                    } else {
                        format!("The loudest moment was {}", percent(loudest))
                    }))
                })
        } else {
            Row::new('\u{E768}', "Play a sound").group("Test").button("Play", move || {
                // Windows plays on the device in use, so that is what gets tested.
                // SAFETY: a static string; the call waits until the sound is over.
                let _ = unsafe { PlaySoundW(w!("SystemAsterisk"), None, SND_ALIAS | SND_SYNC) };
                Ok(After::Stay)
            })
        });
    }
    rows.push(
        Row::new('\u{E713}', "Spatial sound and more")
            .group("More")
            .about("The control panel of Windows")
            .open("mmsys.cpl", if input { ",1" } else { "" }),
    );
    Sheet { rows, title: Some(device.name) }
}

pub fn mixer_rows() -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(device) = devices(false).into_iter().find(|device| device.current) {
        rows.push(Row::new('\u{E767}', device.name).group("Device").about("In use"));
        rows.extend(volume_rows(&device.id));
    }
    let sessions = audio::sessions().unwrap_or_default();
    let processes: Vec<u32> = sessions.iter().map(|session| session.process).collect();
    for (index, session) in sessions.into_iter().enumerate() {
        let path = crate::sys::program_of(session.process);
        let name = match (&path, session.system) {
            (_, true) => "Sounds of Windows".into(),
            (Some(path), _) => super::stem(path),
            (None, _) => format!("Process {}", session.process),
        };
        let process = session.process;
        let mut row = Row::new('\u{E8D6}', name.clone()).icon(path.clone()).slider(
            session.volume.level,
            percent,
            move |level| Ok(audio::set_session(process, Some(level), None)?),
        );
        if index == 0 {
            row = row.group("Apps");
        }
        rows.push(row);
        rows.push(
            Row::new('\u{E74F}', format!("Mute {name}")).switch(session.volume.muted, move |on| {
                Ok(audio::set_session(process, None, Some(on))?)
            }),
        );
    }
    rows.push(Row::new('\u{E72C}', "All apps as loud as the device").group("Reset").button(
        "Reset",
        move || {
            for process in &processes {
                audio::set_session(*process, Some(1.0), Some(false))?;
            }
            Ok(After::Reload)
        },
    ));
    rows
}
