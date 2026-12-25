use std::path::Path;

use anyhow::{Result, bail};
use rs_ipc::config::{self, Clock, Config};
use windows::{
    Win32::{
        Graphics::Gdi::{DISPLAY_DEVICE_PRIMARY_DEVICE, DISPLAY_DEVICEW, EnumDisplayDevicesW},
        System::{
            Registry::HKEY_LOCAL_MACHINE,
            SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX},
        },
        UI::WindowsAndMessaging::{
            SPI_GETDOCKMOVING, SPI_GETSNAPSIZING, SPI_GETWINARRANGING, SPI_SETDOCKMOVING,
            SPI_SETSNAPSIZING, SPI_SETWINARRANGING,
        },
    },
    core::{BOOL, PCWSTR},
};

use super::{Flag, Hive, Sheet, children, names, number_choice, stem};
use crate::{
    admin::{self, Task},
    model::{After, Page, Row},
    sys, wmi,
};

const VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
const PROCESSOR: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
const BIOS: &str = r"HARDWARE\DESCRIPTION\System\BIOS";
pub const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";

pub fn rows() -> Vec<Row> {
    let mut rows = children(
        Page::System,
        &[
            (Page::Display, "Monitors, brightness, night light, scale"),
            (Page::Sound, "Volume levels, output, input, sound devices"),
            (Page::Notifications, "Alerts from apps, do not disturb"),
            (Page::Focus, "Time without interruptions"),
            (Page::Power, "Sleep, battery usage, power mode"),
            (Page::Storage, "Storage space, drives, cleaning up"),
            (Page::Multitasking, "Snap windows, title bar shake, Alt+Tab"),
            (Page::Activation, "Activation state, product key"),
            (Page::Troubleshoot, "Repairs for common problems"),
            (Page::Recovery, "Reset, advanced startup, restore points"),
            (Page::RemoteDesktop, "Use this computer from another one"),
            (Page::Clipboard, "Cut and copy history, clear"),
            (Page::Features, "Extra functionality for this computer"),
            (Page::Developers, "Long paths, sudo, terminal, developer mode"),
            (Page::About, "Device specifications, rename, Windows version"),
        ],
    );
    if rs_ui::shell::explorer_is_running() || rs_ui::host::is_there() {
        rows.push(
            Row::new('\u{E713}', "Settings of Windows").about("For what is not here yet").button(
                "Open",
                || {
                    rs_ui::shell::windows_settings()?;
                    Ok(After::Stay)
                },
            ),
        );
    }
    rows
}

// About

fn windows_name() -> String {
    let text = |name: &str| sys::text(HKEY_LOCAL_MACHINE, VERSION, name).unwrap_or_default();
    let name = text("ProductName");
    // The registry never learned about Windows 11.
    let is_eleven = text("CurrentBuildNumber").parse::<u32>().is_ok_and(|build| build >= 22000);
    if is_eleven { name.replace("Windows 10", "Windows 11") } else { name }
}

fn graphics() -> String {
    (0..16)
        .map_while(|index| {
            let size = size_of::<DISPLAY_DEVICEW>() as u32;
            let mut device = DISPLAY_DEVICEW { cb: size, ..Default::default() };
            // SAFETY: the structure tells its size.
            let known = unsafe { EnumDisplayDevicesW(PCWSTR::null(), index, &mut device, 0) };
            known.as_bool().then_some(device)
        })
        .find(|device| device.StateFlags.0 & DISPLAY_DEVICE_PRIMARY_DEVICE.0 != 0)
        .map(|device| {
            let end = device.DeviceString.iter().position(|unit| *unit == 0).unwrap_or(0);
            String::from_utf16_lossy(&device.DeviceString[..end])
        })
        .unwrap_or_default()
}

fn memory() -> String {
    let mut status =
        MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the structure tells its size.
    let _ = unsafe { GlobalMemoryStatusEx(&mut status) };
    // The size of the modules: a little of it is reserved.
    let size = format!("{} GB", status.ullTotalPhys.div_ceil(1 << 30));
    let modules = wmi::list(r"ROOT\CIMV2", "Win32_PhysicalMemory", &["ConfiguredClockSpeed"], "");
    match modules.first().map(|module| module["ConfiguredClockSpeed"].as_str()) {
        Some(speed) if !speed.is_empty() && speed != "0" => format!("{size}, {speed} MT/s"),
        _ => size,
    }
}

fn uptime() -> String {
    // SAFETY: no arguments.
    let minutes = unsafe { GetTickCount64() } / 60_000;
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    match days {
        0 => format!("{hours} h {minutes} min"),
        1 => format!("1 day {hours} h"),
        _ => format!("{days} days {hours} h"),
    }
}

fn valid_name(name: &str) -> bool {
    let fits = |sign: char| sign.is_ascii_alphanumeric() || sign == '-';
    (1..=15).contains(&name.len())
        && name.chars().all(fits)
        && !name.chars().all(|sign| sign.is_ascii_digit())
}

pub fn about_rows() -> Vec<Row> {
    let machine = |name: &str| sys::text(HKEY_LOCAL_MACHINE, BIOS, name).unwrap_or_default();
    let version = |name: &str| sys::text(HKEY_LOCAL_MACHINE, VERSION, name).unwrap_or_default();
    let processor = sys::text(HKEY_LOCAL_MACHINE, PROCESSOR, "ProcessorNameString");
    let processor = processor.unwrap_or_default().trim().to_owned();
    let name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "This PC".into());
    let update = sys::number(HKEY_LOCAL_MACHINE, VERSION, "UBR").unwrap_or(0);
    let build = format!("{}.{update}", version("CurrentBuildNumber"));
    let installed = sys::number(HKEY_LOCAL_MACHINE, VERSION, "InstallDate").unwrap_or(0);
    let id = sys::text(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\SQMClient", "MachineId");
    let id = id.unwrap_or_default().trim_matches(['{', '}']).to_owned();
    let facts = [
        ("Processor", '\u{EEA1}', processor),
        ("Installed memory", '\u{E964}', memory()),
        ("Graphics card", '\u{E950}', graphics()),
        ("Device ID", '\u{E8EC}', id),
        ("Product ID", '\u{E8EC}', version("ProductId")),
        ("System type", '\u{E770}', format!("64-bit, {}", std::env::consts::ARCH)),
    ];
    let system = [
        ("Edition", '\u{E8D7}', windows_name()),
        ("Version", '\u{E946}', version("DisplayVersion")),
        ("OS build", '\u{E943}', build),
        ("Installed on", '\u{E787}', super::time::date_text(installed.into())),
        ("Running for", '\u{E823}', uptime()),
    ];
    let mut report = format!("Device name\t{name}\n");
    for (title, _, text) in facts.iter().chain(&system) {
        report += &format!("{title}\t{text}\n");
    }
    let mut rows = vec![
        Row::new('\u{E7F8}', name)
            .group("Device")
            .about(format!("{} {}", machine("SystemManufacturer"), machine("SystemProductName")))
            .admin()
            .ask("Rename", "New name of this computer", "Letters, digits and -", |name| {
                if !valid_name(name) {
                    bail!("Up to 15 letters, digits and hyphens, and not only digits");
                }
                admin::ask(&[Task::Rename(name.to_owned())])?;
                Ok(After::Tell("The new name counts after a restart".into()))
            }),
    ];
    let fact = |(title, glyph, text): (&str, char, String)| Row::new(glyph, title).text(text);
    rows.extend(facts.into_iter().filter(|(.., text)| !text.is_empty()).map(fact));
    let first = rows.len();
    rows.extend(system.into_iter().map(fact));
    if let Some(row) = rows.get_mut(first) {
        row.group = Some("Windows");
    }
    rows.push(Row::new('\u{E8C8}', "Copy all of this").button("Copy", move || {
        rs_ui::clipboard::set_text(&report)?;
        Ok(After::Tell("Copied".into()))
    }));
    rows.push(Row::new('\u{E821}', "Domain or workgroup").group("Related").open("sysdm.cpl", ""));
    rows.push(Row::new('\u{E83D}', "System protection").open("SystemPropertiesProtection.exe", ""));
    rows.push(
        Row::new('\u{E713}', "Advanced system settings")
            .about("Performance, profiles, environment variables")
            .open("SystemPropertiesAdvanced.exe", ""),
    );
    rows.push(Row::new('\u{E950}', "Device Manager").open("devmgmt.msc", ""));
    rows.push(Row::new('\u{E8D7}', "Product key and activation").go(Page::Activation));
    rows.push(Row::new('\u{E8AF}', "Remote Desktop").go(Page::RemoteDesktop));
    rows.push(Row::new('\u{E8D7}', "Device encryption").go(Page::Encryption));
    rows
}

// Notifications

const NOTES: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";
const PUSH: &str = r"Software\Microsoft\Windows\CurrentVersion\PushNotifications";
const TIPS: &str = r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager";

fn own(row: Row, on: bool, key: &'static str) -> Row {
    row.switch(on, move |on| sys::set_own("notifications", key, on))
}

/// Every half hour, and "Off" first.
pub fn clock_choice(row: Row, now: Option<Clock>, section: &'static str, key: &'static str) -> Row {
    let mut options = vec!["Off".to_owned()];
    let times: Vec<Clock> = (0..48).map(|half| Clock(half * 30)).collect();
    options.extend(times.iter().map(Clock::to_string));
    let at = match now {
        None => Some(0),
        Some(now) => times.iter().position(|time| *time == now).map(|at| at + 1),
    };
    row.choice(options, at, move |index| {
        if index == 0 {
            config::remove(section, key)?;
            sys::reload_shell();
            return Ok(());
        }
        sys::set_own(section, key, times[index - 1].to_string())
    })
}

/// The name to show for the id of a sender.
fn sender_name(id: &str) -> String {
    let known = rs_ui::shell::item(&format!(r"shell:AppsFolder\{id}")).ok().and_then(|item| {
        // SAFETY: the text is copied, then released as documented.
        unsafe {
            let text = item.GetDisplayName(windows::Win32::UI::Shell::SIGDN_NORMALDISPLAY).ok()?;
            let name = String::from_utf16_lossy(text.as_wide());
            windows::Win32::System::Com::CoTaskMemFree(Some(text.0.cast()));
            Some(name)
        }
    });
    known.unwrap_or_else(|| {
        let name = id.split(['!', '_']).next().unwrap_or(id);
        name.trim_start_matches("Windows.SystemToast.").to_owned()
    })
}

pub fn notification_rows() -> Vec<Row> {
    let own_config = Config::load().unwrap_or_default().notifications;
    let mut rows = vec![
        Flag::user(PUSH, "ToastEnabled").on_by_default().row(
            Row::new('\u{EA8F}', "Notifications").about("Messages from apps and other senders"),
        ),
        Flag::user(NOTES, "NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND")
            .on_by_default()
            .row(Row::new('\u{E767}', "Sounds")),
        Flag::user(NOTES, "NOC_GLOBAL_SETTING_ALLOW_TOASTS_ABOVE_LOCK")
            .on_by_default()
            .row(Row::new('\u{E72E}', "On the lock screen")),
        Flag::user(NOTES, "NOC_GLOBAL_SETTING_ALLOW_CRITICAL_TOASTS_ABOVE_LOCK")
            .on_by_default()
            .row(Row::new('\u{E717}', "Reminders and calls on the lock screen")),
        {
            const SECONDS: [u32; 6] = [3, 5, 7, 15, 30, 60];
            let options = SECONDS.iter().map(|time| format!("{time} seconds")).collect();
            let at = SECONDS.iter().position(|time| *time == own_config.seconds);
            Row::new('\u{E823}', "How long they stay").choice(options, at, |index| {
                sys::set_own("notifications", "seconds", i64::from(SECONDS[index]))
            })
        },
        own(
            Row::new('\u{E708}', "Do not disturb")
                .group("Do not disturb")
                .about("Nothing pops up. The list next to the clock still fills"),
            own_config.do_not_disturb,
            "do_not_disturb",
        ),
        clock_choice(
            Row::new('\u{E823}', "Every day from"),
            own_config.quiet_from,
            "notifications",
            "quiet_from",
        ),
        clock_choice(
            Row::new('\u{E823}', "Until"),
            own_config.quiet_to,
            "notifications",
            "quiet_to",
        ),
        own(
            Row::new('\u{E7FC}', "While something fills the screen").about("Games and films"),
            own_config.quiet_fullscreen,
            "quiet_fullscreen",
        ),
        Row::new('\u{E823}', "Focus").about("Quiet for a while").go(Page::Focus),
    ];
    let mut senders: Vec<(String, String)> =
        sys::keys(Hive::User.root(), NOTES, Default::default())
            .into_iter()
            .map(|id| (sender_name(&id), id))
            .collect();
    senders.sort_by_cached_key(|(name, _)| name.to_lowercase());
    for (index, (name, id)) in senders.into_iter().enumerate() {
        let on = Hive::User.number(&format!(r"{NOTES}\{id}"), "Enabled") != Some(0);
        let mut row = Row::new('\u{ECAA}', name)
            .icon(Some(format!(r"shell:AppsFolder\{id}")))
            .about(if on { "On" } else { "Off" })
            .go_to(Page::NotifyApp, &id);
        if index == 0 {
            row = row.group("Senders");
        }
        rows.push(row);
    }
    rows.push(
        Flag::user(
            r"Software\Microsoft\Windows\CurrentVersion\UserProfileEngagement",
            "ScoobeSystemSettingEnabled",
        )
        .on_by_default()
        .row(Row::new('\u{E82F}', "Suggest how to finish setting up this device").group("More")),
    );
    rows.push(
        Flag::user(TIPS, "SubscribedContent-338389Enabled")
            .on_by_default()
            .row(Row::new('\u{E82F}', "Tips and suggestions about Windows")),
    );
    rows
}

pub fn notify_app(id: &str) -> Sheet {
    let key = format!(r"{NOTES}\{id}");
    let flag = |name: &str| Flag::user(&key, name).on_by_default();
    let rows = vec![
        flag("Enabled").row(Row::new('\u{EA8F}', "Notifications")),
        flag("ShowBanner").row(Row::new('\u{E8BD}', "Show them on the screen")),
        flag("ShowInActionCenter").row(Row::new('\u{E91C}', "Keep them in the list")),
        flag("AllowContentAboveLock")
            .row(Row::new('\u{E72E}', "Show what they say on the lock screen")),
        {
            let key = key.clone();
            // No sound is an empty text. Without a value there is one.
            let silent =
                sys::values(Hive::User.root(), &key).iter().any(|name| name == "SoundFile")
                    && Hive::User.text(&key, "SoundFile").is_none();
            Row::new('\u{E767}', "Sound").switch(!silent, move |on| {
                if on {
                    sys::delete_value(Hive::User.root(), &key, "SoundFile")
                } else {
                    Hive::User.set_text(&key, "SoundFile", "")
                }
            })
        },
        {
            let rank = Hive::User.number(&key, "Rank").unwrap_or(0);
            let at = match rank {
                99 => 0,
                1 => 1,
                _ => 2,
            };
            let key = key.clone();
            Row::new('\u{E8CB}', "Priority in the list").choice(
                names(&["Top", "High", "Normal"]),
                Some(at),
                move |index| Hive::User.set_number(&key, "Rank", [99, 1, 0][index]),
            )
        },
    ];
    Sheet { rows, title: Some(sender_name(id)) }
}

pub fn focus_rows() -> Vec<Row> {
    let until = rs_ipc::focus::until();
    let left = until.map(|until| until.div_ceil(60));
    let mut rows = Vec::new();
    match left {
        Some(minutes) => rows.push(
            Row::new('\u{E823}', "Focus is on")
                .about(format!("{minutes} minutes left. Nothing pops up until then"))
                .button("End", || {
                    rs_ipc::focus::end()?;
                    Ok(After::Reload)
                }),
        ),
        None => {
            for (minutes, title) in [
                (15, "15 minutes"),
                (30, "30 minutes"),
                (45, "45 minutes"),
                (60, "1 hour"),
                (120, "2 hours"),
            ] {
                rows.push(Row::new('\u{E823}', title).button("Start", move || {
                    rs_ipc::focus::start(minutes * 60)?;
                    Ok(After::Reload)
                }));
            }
        }
    }
    if let Some(row) = rows.first_mut() {
        row.group = Some("Focus session");
    }
    rows.push(
        Row::new('\u{EA8F}', "Notifications")
            .group("Related")
            .about("Who may send them, and when")
            .go(Page::Notifications),
    );
    rows
}

// Windows and desktops

pub fn multitasking_rows() -> Vec<Row> {
    let get = |action| sys::parameter::<BOOL>(action).as_bool();
    vec![
        Row::new('\u{E7C4}', "Snap windows")
            .group("Snap")
            .about("At the edges of the screen, and with Win and the arrows")
            .switch(get(SPI_GETWINARRANGING), |on| {
                sys::set_parameter(SPI_SETWINARRANGING, on.into(), None)
            }),
        Row::new('\u{E7C4}', "Snap when dragged to an edge").switch(get(SPI_GETDOCKMOVING), |on| {
            sys::set_parameter(SPI_SETDOCKMOVING, on.into(), None)
        }),
        Row::new('\u{E7C4}', "Resize the neighbor as well").switch(get(SPI_GETSNAPSIZING), |on| {
            sys::set_parameter(SPI_SETSNAPSIZING, on.into(), None)
        }),
        Flag::user(ADVANCED, "DisallowShaking").values(0, 1).row(
            Row::new('\u{E7E6}', "Shake a title bar")
                .group("Windows")
                .about("Minimizes all other windows"),
        ),
        Row::new('\u{F0E2}', "Layouts for windows")
            .about("Shows ways to divide the screen for the window in front")
            .text("Win+Z"),
        Row::new('\u{E7F4}', "Virtual desktops")
            .about("Win+Ctrl+D makes one, Win+Ctrl+arrow changes, Win+Ctrl+F4 closes")
            .text("Win+Tab"),
        Row::new('\u{E7C4}', "Alt+Tab and Win+Tab")
            .about("Show all open windows with live pictures")
            .text("Always on"),
        Row::new('\u{E7F4}', "Several screens").group("Related").go(Page::Display),
    ]
}

// Activation

pub fn activation_rows() -> Vec<Row> {
    let found = wmi::list(
        r"ROOT\CIMV2",
        "SoftwareLicensingProduct",
        &["LicenseStatus", "Name", "Description", "PartialProductKey", "GracePeriodRemaining"],
        "WHERE ApplicationID='55c92734-d682-4d71-983e-d6ec3f16059f' AND PartialProductKey IS NOT NULL",
    );
    let license = found.first();
    let state = match license.map(|license| license["LicenseStatus"].as_str()) {
        Some("1") => "Active",
        Some("2" | "3" | "4" | "6") => "Grace period",
        Some("5") => "Not activated",
        _ => "Not active",
    };
    let mut rows = vec![
        Row::new('\u{E8D7}', "Edition").text(windows_name()),
        Row::new('\u{E930}', "Activation state").text(state),
    ];
    if let Some(license) = license {
        let kind = license["Description"].split(',').nth(1).unwrap_or_default().trim().to_owned();
        rows.push(Row::new('\u{E8EC}', "Kind of license").text(kind));
        rows.push(
            Row::new('\u{E8D7}', "Product key")
                .text(format!("ends with {}", license["PartialProductKey"])),
        );
    }
    rows.push(Row::new('\u{E8D7}', "Change product key").group("Change").open("changepk.exe", ""));
    rows.push(
        Row::new('\u{E72C}', "Activate now")
            .about("Asks the activation service again")
            .open("slui.exe", ""),
    );
    rows
}

// Repairs

fn repair(
    glyph: char,
    title: &str,
    about: &str,
    tasks: &'static [&'static [&'static str]],
    done: &'static str,
) -> Row {
    Row::new(glyph, title).about(about).admin().confirm(
        "Repair",
        &format!("Repair: {title}"),
        about,
        move || {
            let tasks: Vec<Task> = tasks.iter().map(|words| Task::run(words)).collect();
            admin::ask(&tasks)?;
            Ok(After::Tell(done.into()))
        },
    )
}

pub fn troubleshoot_rows() -> Vec<Row> {
    vec![
        repair(
            '\u{E767}',
            "No sound",
            "Starts the sound service again. Sound stops for a moment.",
            &[&["net.exe", "stop", "Audiosrv", "/y"], &["net.exe", "start", "Audiosrv"]],
            "The sound service runs again",
        )
        .group("Repairs"),
        repair(
            '\u{E774}',
            "No internet",
            "Resets sockets and addresses. The computer has to restart afterwards.",
            &[
                &["netsh.exe", "winsock", "reset"],
                &["netsh.exe", "int", "ip", "reset", "C:\\Windows\\Temp\\rs-ip-reset.log"],
                &["ipconfig.exe", "/flushdns"],
            ],
            "Restart the computer to finish",
        ),
        repair(
            '\u{E749}',
            "Printer does not print",
            "Starts the print service again.",
            &[&["net.exe", "stop", "Spooler", "/y"], &["net.exe", "start", "Spooler"]],
            "The print service runs again",
        ),
        repair(
            '\u{E895}',
            "Windows Update is stuck",
            "Starts the update services again.",
            &[
                &["net.exe", "stop", "wuauserv", "/y"],
                &["net.exe", "stop", "bits", "/y"],
                &["net.exe", "start", "bits"],
                &["net.exe", "start", "wuauserv"],
            ],
            "The update services run again",
        ),
        repair(
            '\u{E90F}',
            "Damaged files of Windows",
            "Checks all files of Windows and replaces damaged ones. Takes ten minutes or more.",
            &[&["sfc.exe", "/scannow"]],
            "All files were checked",
        ),
        Row::new('\u{E9D9}', "Event Viewer").group("Look closer").open("eventvwr.msc", ""),
        Row::new('\u{E9D9}', "Reliability history")
            .about("What crashed, day by day")
            .open("perfmon.exe", "/rel"),
        Row::new('\u{E964}', "Memory test").about("Runs at the next start").open("mdsched.exe", ""),
        Row::new('\u{E950}', "Device Manager").open("devmgmt.msc", ""),
    ]
}

pub fn recovery_rows() -> Vec<Row> {
    let points = wmi::list(
        r"ROOT\DEFAULT",
        "SystemRestore",
        &["Description", "CreationTime", "SequenceNumber"],
        "",
    );
    let latest = match points.last() {
        Some(point) => format!("{} points, the last one: {}", points.len(), point["Description"]),
        None => "Undoes changes to the system without touching your files".into(),
    };
    vec![
        Row::new('\u{E90F}', "Try a repair first").group("Without a reset").go(Page::Troubleshoot),
        Row::new('\u{E777}', "System Restore").about(latest).open("rstrui.exe", ""),
        Row::new('\u{E83D}', "Create or set up restore points")
            .open("SystemPropertiesProtection.exe", ""),
        Row::new('\u{E81C}', "Remove an update").go(Page::UpdateHistory),
        Row::new('\u{E777}', "Reset this computer")
            .group("Recovery options")
            .about("Keep or remove your files, then install Windows again")
            .open("systemreset.exe", "-factoryreset"),
        Row::new('\u{E7E8}', "Advanced startup")
            .about("Start from a drive, change firmware settings")
            .confirm(
                "Restart now",
                "Restart to the advanced options?",
                "Everything that is open will be closed. Save your work first.",
                || {
                    sys::run("shutdown.exe", &["/r", "/o", "/t", "0"])?;
                    Ok(After::Stay)
                },
            ),
        Row::new('\u{E88E}', "Recovery drive")
            .about("A USB drive that can start this computer")
            .open("RecoveryDrive.exe", ""),
    ]
}

// Remote Desktop

const TERMINAL: &str = r"SYSTEM\CurrentControlSet\Control\Terminal Server";
const LISTENER: &str = r"SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\RDP-Tcp";

pub fn remote_rows() -> Vec<Row> {
    let on = Hive::Machine.number(TERMINAL, "fDenyTSConnections") == Some(0);
    let port = Hive::Machine.number(LISTENER, "PortNumber").unwrap_or(3389);
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    let edition = Hive::Machine.text(VERSION, "EditionID").unwrap_or_default();
    let mut rows = Vec::new();
    if edition.starts_with("Core") {
        rows.push(Row::new('\u{E946}', "This edition of Windows cannot be used from outside"));
    } else {
        rows.push(
            Row::new('\u{E8AF}', "Remote Desktop")
                .about("Others with an account can use this computer")
                .admin()
                .switch(on, |on| {
                    let enable = if on { "enable=yes" } else { "enable=no" };
                    admin::ask(&[
                        Task::number(TERMINAL, "fDenyTSConnections", (!on).into()),
                        // The name of the group in every language.
                        Task::run(&[
                            "netsh.exe",
                            "advfirewall",
                            "firewall",
                            "set",
                            "rule",
                            "group=@FirewallAPI.dll,-28752",
                            "new",
                            enable,
                        ]),
                    ])
                }),
        );
        rows.push(
            Flag::machine(LISTENER, "UserAuthentication").on_by_default().row(
                Row::new('\u{E83D}', "Require Network Level Authentication")
                    .about("Asks for the password before anything is shown. Recommended"),
            ),
        );
    }
    rows.push(Row::new('\u{E968}', "Port").text(port.to_string()));
    rows.push(Row::new('\u{E7F8}', "Name to connect to").text(name));
    rows.push(Row::new('\u{E716}', "Who may connect").open("SystemPropertiesRemote.exe", ""));
    rows.push(
        Row::new('\u{E8AF}', "Connect to another computer")
            .group("Other way round")
            .open("mstsc.exe", ""),
    );
    rows
}

pub fn clipboard_rows() -> Vec<Row> {
    vec![
        Flag::user(r"Software\Microsoft\Clipboard", "EnableClipboardHistory").row_then(
            Row::new('\u{E77F}', "Clipboard history")
                .about("Win+V shows what was copied before. It is kept in memory only"),
            || {
                sys::reload_shell();
                Ok(())
            },
        ),
        Row::new('\u{E74D}', "Clear the clipboard").button("Clear", || {
            rs_ui::clipboard::Clipboard::open()?.clear()?;
            rs_ipc::focus::clear_clipboard()?;
            Ok(After::Tell("The clipboard is empty".into()))
        }),
    ]
}

// For developers

const POWERSHELL: &str = r"Software\Microsoft\PowerShell\1\ShellIds\Microsoft.PowerShell";
const CONSOLE: &str = r"Console\%%Startup";
const SUDO: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Sudo";
/// Pairs of ids Windows uses for the console and the terminal.
const TERMINALS: [(&str, &str, &str); 3] = [
    ("Let Windows decide", ZERO, ZERO),
    ("Windows Console Host", CONHOST, CONHOST),
    (
        "Windows Terminal",
        "{2EACA947-7F5F-4CFA-BA87-8F7FBEEFBE69}",
        "{E12CFF52-A866-4C77-9A90-F570A7AA2C6B}",
    ),
];
const ZERO: &str = "{00000000-0000-0000-0000-000000000000}";
const CONHOST: &str = "{B23D10C0-E52E-411E-9D5B-C09FDF709C7D}";

pub fn developer_rows() -> Vec<Row> {
    let files = Config::load().unwrap_or_default().files;
    let own = |row: Row, on: bool, key: &'static str| {
        row.switch(on, move |on| sys::set_own("files", key, on))
    };
    let policy = Hive::User.text(POWERSHELL, "ExecutionPolicy").unwrap_or_default();
    let terminal = Hive::User.text(CONSOLE, "DelegationTerminal").unwrap_or_else(|| ZERO.into());
    let terminal = TERMINALS.iter().position(|(.., id)| id.eq_ignore_ascii_case(&terminal));
    vec![
        own(
            Row::new('\u{E8B7}', "Show file extensions").group("Files"),
            files.show_extensions,
            "show_extensions",
        ),
        own(Row::new('\u{E7B3}', "Show hidden files"), files.show_hidden, "show_hidden"),
        Flag::machine(r"SYSTEM\CurrentControlSet\Control\FileSystem", "LongPathsEnabled").row(
            Row::new('\u{E8E5}', "Long paths")
                .about("More than 260 letters, for programs that can"),
        ),
        Row::new('\u{E756}', "Terminal")
            .group("Command line")
            .about("Where console programs open")
            .choice(
                TERMINALS.iter().map(|(name, ..)| (*name).to_owned()).collect(),
                terminal,
                |index| {
                    let (_, console, terminal) = TERMINALS[index];
                    Hive::User.set_text(CONSOLE, "DelegationConsole", console)?;
                    Hive::User.set_text(CONSOLE, "DelegationTerminal", terminal)
                },
            ),
        Row::new('\u{E756}', "Run local PowerShell scripts")
            .about("Those from the internet still need a signature")
            .switch(["RemoteSigned", "Unrestricted", "Bypass"].contains(&policy.as_str()), |on| {
                let policy = if on { "RemoteSigned" } else { "Restricted" };
                Hive::User.set_text(POWERSHELL, "ExecutionPolicy", policy)
            }),
        number_choice(
            Row::new('\u{E7EF}', "sudo").about("Runs one command as administrator"),
            Hive::Machine,
            SUDO,
            "Enabled",
            &[(0, "Off"), (1, "In a new window"), (2, "Without input"), (3, "In the same window")],
            0,
        ),
        Flag::machine(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock",
            "AllowDevelopmentWithoutDevLicense",
        )
        .row(
            Row::new('\u{EC7A}', "Developer Mode")
                .group("Development")
                .about("Install apps from anywhere, and make links without an administrator"),
        ),
        Row::new('\u{E8AF}', "Remote Desktop").go(Page::RemoteDesktop),
        Row::new('\u{E713}', "Environment variables")
            .open("rundll32.exe", "sysdm.cpl,EditEnvironmentVariables"),
        {
            let boot = Path::new(&std::env::current_exe().unwrap_or_default())
                .with_file_name("rs-shell-boot.exe");
            Row::new('\u{E70F}', "All settings of rs-shell")
                .about(stem(&boot.display().to_string()) + " reads them from a text file")
                .button("Open", || {
                    let file = Config::ensure_file()?;
                    rs_ui::shell::launch_with("notepad.exe", &format!("\"{}\"", file.display()))?;
                    Ok(After::Stay)
                })
        },
    ]
}

/// Used by several pages: opens a folder in our own file manager.
pub fn open_folder(path: &Path) -> Result<After> {
    rs_ui::shell::launch(&path.display().to_string())?;
    Ok(After::Stay)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_computers() {
        for good in ["PC-1", "Desktop", "a"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", "with space", "123", "sixteen-letters1", "a_b", "حاسوب"] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
