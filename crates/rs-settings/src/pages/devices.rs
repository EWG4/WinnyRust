use std::sync::Arc;

use anyhow::bail;
use windows::Win32::{
    Devices::Bluetooth::{
        BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_FIND_RADIO_PARAMS,
        BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindFirstRadio,
        BluetoothFindNextDevice, BluetoothFindRadioClose, BluetoothRemoveDevice,
    },
    Foundation::{CloseHandle, HANDLE},
    Graphics::Printing::SetDefaultPrinterW,
};
use windows::core::HSTRING;

use super::{Flag, Hive, Sheet, children, names};
use crate::{
    model::{After, Page, Question, Row},
    sys, wmi,
};

fn has_radio() -> bool {
    let size = size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32;
    let mut radio = HANDLE::default();
    // SAFETY: the structure tells its size. Both handles are ours and closed once.
    unsafe {
        let search = BLUETOOTH_FIND_RADIO_PARAMS { dwSize: size };
        let Ok(found) = BluetoothFindFirstRadio(&search, &mut radio) else { return false };
        let _ = CloseHandle(radio);
        let _ = BluetoothFindRadioClose(found);
    }
    true
}

/// Devices Windows remembers.
fn devices() -> Vec<BLUETOOTH_DEVICE_INFO> {
    let search = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: true.into(),
        fReturnRemembered: true.into(),
        fReturnConnected: true.into(),
        ..Default::default()
    };
    let size = size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
    let mut device = BLUETOOTH_DEVICE_INFO { dwSize: size, ..Default::default() };
    let mut list = Vec::new();
    // SAFETY: both structures tell their size, and the search is closed once.
    unsafe {
        let Ok(found) = BluetoothFindFirstDevice(&search, &mut device) else { return list };
        loop {
            list.push(device);
            if BluetoothFindNextDevice(found, &mut device).is_err() {
                break;
            }
        }
        let _ = BluetoothFindDeviceClose(found);
    }
    list
}

pub fn rows() -> Vec<Row> {
    let mut rows = children(
        Page::Devices,
        &[
            (Page::Bluetooth, "Mouse, keyboard, audio, displays, everything connected"),
            (Page::Printers, "Preferences, queue, default"),
            (Page::Cameras, "Connected cameras, permission"),
            (Page::Mouse, "Buttons, pointer speed, scrolling"),
            (Page::Touchpad, "Taps, gestures, scrolling"),
            (Page::Pen, "Handwriting"),
            (Page::Autoplay, "What happens with drives and memory cards"),
            (Page::Usb, "Notifications"),
        ],
    );
    rows.push(Row::new('\u{E765}', "Keyboard").about("Repeat, suggestions").go(Page::Typing));
    rows.push(
        Row::new('\u{E950}', "Device Manager")
            .group("More")
            .about("Drivers of all parts")
            .open("devmgmt.msc", ""),
    );
    rows
}

/// What Windows calls a kind of device, and what people call it.
const CLASSES: [(&str, &str, char); 6] = [
    ("Keyboard", "Input", '\u{E765}'),
    ("Mouse", "Input", '\u{E962}'),
    ("AudioEndpoint", "Audio", '\u{E767}'),
    ("Monitor", "Screens", '\u{E7F4}'),
    ("DiskDrive", "Drives", '\u{EDA2}'),
    ("Camera", "Cameras", '\u{E722}'),
];

fn connected() -> Vec<(usize, String, String)> {
    let wanted: Vec<String> =
        CLASSES.iter().map(|(class, ..)| format!("PNPClass='{class}'")).collect();
    let found = wmi::list(
        r"ROOT\CIMV2",
        "Win32_PnPEntity",
        &["Name", "PNPClass", "Status", "Present"],
        &format!("WHERE {}", wanted.join(" OR ")),
    );
    let mut list: Vec<(usize, String, String)> = found
        .into_iter()
        .filter(|device| !device["Present"].starts_with(['0', 'F', 'f']))
        .filter_map(|device| {
            let class = CLASSES.iter().position(|(class, ..)| *class == device["PNPClass"])?;
            Some((class, device["Name"].clone(), device["Status"].clone()))
        })
        .collect();
    list.sort();
    list.dedup();
    list
}

pub fn bluetooth_rows() -> Vec<Row> {
    let mut rows = Vec::new();
    if has_radio() {
        rows.push(
            Row::new('\u{E710}', "Add a device")
                .group("Bluetooth")
                .about("Headphones, mouse, keyboard, phone")
                .open("DevicePairingWizard.exe", ""),
        );
        rows.extend(devices().iter().map(paired_row));
    } else {
        let row = Row::new('\u{E702}', "Bluetooth").group("Bluetooth");
        rows.push(row.text("This computer has none, or it is off"));
    }
    let mut group = "";
    for (class, name, status) in connected() {
        let (_, title, glyph) = CLASSES[class];
        let row = Row::new(glyph, name).text(if status == "OK" { "" } else { "Problem" });
        rows.push(if title == group { row } else { row.group(title) });
        group = title;
    }
    rows.push(
        Flag::machine(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\DeviceSetup",
            "CostedNetworkPolicy",
        )
        .row(
            Row::new('\u{E896}', "Fetch drivers over metered connections")
                .group("Settings")
                .about("May cost money"),
        ),
    );
    rows.push(
        Row::new('\u{E88E}', "Remove a drive safely")
            .about("USB drives and memory cards")
            .open("rundll32.exe", "shell32.dll,Control_RunDLL hotplug.dll"),
    );
    rows.push(
        Row::new('\u{E772}', "Devices and printers")
            .open("control.exe", "/name Microsoft.DevicesAndPrinters"),
    );
    rows
}

fn paired_row(device: &BLUETOOTH_DEVICE_INFO) -> Row {
    let end = device.szName.iter().position(|unit| *unit == 0).unwrap_or(device.szName.len());
    let name = String::from_utf16_lossy(&device.szName[..end]);
    let name = if name.is_empty() { "Device without a name".to_owned() } else { name };
    let state = if device.fConnected.as_bool() { "Connected" } else { "Paired" };
    let address = device.Address;
    Row::new('\u{E702}', &name).about(state).button("Remove", move || {
        Ok(After::Confirm(Question {
            title: format!("Remove {name}?"),
            text: "It has to be paired again before you can use it.".into(),
            yes: "Remove".into(),
            no: "Cancel".into(),
            on_yes: Arc::new(move |_| {
                // SAFETY: the address outlives the call.
                if unsafe { BluetoothRemoveDevice(&address) } != 0 {
                    bail!("Windows could not remove it");
                }
                Ok(After::Reload)
            }),
            on_no: None,
            seconds: None,
            danger: true,
        }))
    })
}

// Printers

const PRINT: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Windows";

pub fn printer_rows() -> Vec<Row> {
    let list = wmi::list(
        r"ROOT\CIMV2",
        "Win32_Printer",
        &["Name", "Default", "WorkOffline", "DriverName"],
        "",
    );
    let mut rows = vec![
        Row::new('\u{E710}', "Add a printer or scanner")
            .group("Printers & scanners")
            .open("rundll32.exe", "printui.dll,PrintUIEntry /il"),
    ];
    for printer in list {
        let is_true = |field: &str| printer[field].starts_with(['-', '1', 'T', 't']);
        let state = match (is_true("Default"), is_true("WorkOffline")) {
            (true, _) => "Default",
            (_, true) => "Offline",
            _ => "Ready",
        };
        rows.push(
            Row::new('\u{E749}', printer["Name"].clone())
                .about(state)
                .go_to(Page::Printer, &printer["Name"]),
        );
    }
    rows.push(
        // The value says that the user has chosen one.
        Flag::user(PRINT, "LegacyDefaultPrinterMode").values(0, 1).on_by_default().row(
            Row::new('\u{E749}', "Let Windows manage the default printer")
                .group("Preferences")
                .about("It becomes the one that was used last"),
        ),
    );
    rows.push(Row::new('\u{E90F}', "Printer does not print").go(Page::Troubleshoot));
    rows.push(
        Row::new('\u{E713}', "Properties of the print server")
            .open("rundll32.exe", "printui.dll,PrintUIEntry /s /t2"),
    );
    rows
}

pub fn printer(name: &str) -> Sheet {
    let entry = |glyph, title: &str, verb: &str| {
        let arguments = format!("printui.dll,PrintUIEntry {verb} /n \"{name}\"");
        Row::new(glyph, title).open("rundll32.exe", &arguments)
    };
    let (default, remove) = (name.to_owned(), name.to_owned());
    let rows = vec![
        Row::new('\u{E73E}', "Use it by default").button("Set", move || {
            sys::set_number(Hive::User.root(), PRINT, "LegacyDefaultPrinterMode", 1)?;
            // SAFETY: the string outlives the call.
            if !unsafe { SetDefaultPrinterW(&HSTRING::from(&default)) }.as_bool() {
                bail!("Windows did not take it");
            }
            Ok(After::Tell("It is the default printer now".into()))
        }),
        entry('\u{E8FD}', "Queue", "/o"),
        entry('\u{E749}', "Print a test page", "/k"),
        entry('\u{E713}', "Printing preferences", "/e"),
        entry('\u{E946}', "Printer properties", "/p"),
        Row::new('\u{E74D}', "Remove this printer").group("Remove").confirm(
            "Remove",
            &format!("Remove {name}?"),
            "It can be added again.",
            move || {
                let arguments = format!("printui.dll,PrintUIEntry /dl /n \"{remove}\"");
                rs_ui::shell::launch_with("rundll32.exe", &arguments)?;
                Ok(After::Go(Page::Printers.into()))
            },
        ),
    ];
    Sheet { rows, title: Some(name.to_owned()) }
}

pub fn camera_rows() -> Vec<Row> {
    let list = wmi::list(
        r"ROOT\CIMV2",
        "Win32_PnPEntity",
        &["Name", "Status", "Manufacturer"],
        "WHERE PNPClass='Camera' OR PNPClass='Image'",
    );
    let mut rows: Vec<Row> = list
        .into_iter()
        .map(|camera| {
            Row::new('\u{E722}', camera["Name"].clone())
                .about(camera["Manufacturer"].clone())
                .text(if camera["Status"] == "OK" { "Connected" } else { "Not ready" })
        })
        .collect();
    if rows.is_empty() {
        rows.push(Row::new('\u{E722}', "No camera is connected"));
    }
    rows[0].group = Some("Cameras");
    rows.push(
        Row::new('\u{E8D7}', "Which apps may use it")
            .group("Related")
            .go_to(Page::Permission, "webcam"),
    );
    rows
}

const AUTOPLAY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\AutoplayHandlers";
const ANSWERS: [(&str, &str); 3] = [
    ("MSOpenFolder", "Open the folder"),
    ("MSPromptEachTime", "Ask me every time"),
    ("MSTakeNoAction", "Do nothing"),
];

pub fn autoplay_rows() -> Vec<Row> {
    let choice = |title: &str, glyph, event: &'static str| {
        let chosen = format!(r"{AUTOPLAY}\UserChosenExecuteHandlers\{event}");
        let default = format!(r"{AUTOPLAY}\EventHandlersDefaultSelection\{event}");
        let now = Hive::User.text(&chosen, "").or_else(|| Hive::User.text(&default, ""));
        let at = now.and_then(|now| ANSWERS.iter().position(|(answer, _)| *answer == now));
        let titles: Vec<&str> = ANSWERS.iter().map(|(_, title)| *title).collect();
        Row::new(glyph, title).choice(names(&titles), Some(at.unwrap_or(1)), move |index| {
            // Windows reads both.
            Hive::User.set_text(&chosen, "", ANSWERS[index].0)?;
            Hive::User.set_text(&default, "", ANSWERS[index].0)
        })
    };
    vec![
        Flag::user(AUTOPLAY, "DisableAutoplay").values(0, 1).on_by_default().row(
            Row::new('\u{E768}', "AutoPlay").about("When a drive or a memory card is connected"),
        ),
        choice("Removable drive", '\u{E88E}', "StorageOnArrival").group("What happens"),
        choice("Memory card", '\u{E7F1}', "CameraAlternate\\ShowPicturesOnArrival"),
    ]
}

pub fn usb_rows() -> Vec<Row> {
    const USB: &str = r"Software\Microsoft\Shell\USB";
    vec![
        Flag::user(USB, "NotifyOnUsbErrors")
            .on_by_default()
            .row(Row::new('\u{E88E}', "Tell me about problems with USB devices")),
        Flag::user(USB, "NotifyOnWeakCharger")
            .on_by_default()
            .row(Row::new('\u{E83E}', "Tell me if this computer charges slowly")),
        Row::new('\u{E88E}', "Remove a drive safely")
            .group("More")
            .open("rundll32.exe", "shell32.dll,Control_RunDLL hotplug.dll"),
    ]
}
