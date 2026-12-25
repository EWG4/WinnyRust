use anyhow::bail;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;

use super::{Flag, Hive, Sheet, children, number_choice, stem};
use crate::{
    admin::{self, Task},
    model::{After, Page, Row},
    sys, wmi,
};

const CONSENT: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";

/// What Windows calls a permission, what people call it, and where it belongs.
const PERMISSIONS: [(&str, &str, char, &str); 23] = [
    ("location", "Location", '\u{E707}', "App permissions"),
    ("webcam", "Camera", '\u{E722}', "App permissions"),
    ("microphone", "Microphone", '\u{E720}', "App permissions"),
    ("userNotificationListener", "Notifications", '\u{EA8F}', "App permissions"),
    ("userAccountInformation", "Account info", '\u{E77B}', "App permissions"),
    ("contacts", "Contacts", '\u{E716}', "App permissions"),
    ("appointments", "Calendar", '\u{E787}', "App permissions"),
    ("userDataTasks", "Tasks", '\u{E9D5}', "App permissions"),
    ("phoneCall", "Phone calls", '\u{E717}', "Communication"),
    ("phoneCallHistory", "Call history", '\u{E81C}', "Communication"),
    ("email", "Email", '\u{E715}', "Communication"),
    ("chat", "Messaging", '\u{E8BD}', "Communication"),
    ("radios", "Radios", '\u{E701}', "Devices"),
    ("bluetoothSync", "Other devices", '\u{E702}', "Devices"),
    ("appDiagnostics", "App diagnostics", '\u{E9D9}', "Devices"),
    ("graphicsCaptureProgrammatic", "Screenshots and screen recording", '\u{E7C5}', "Devices"),
    ("graphicsCaptureWithoutBorder", "Screenshot borders", '\u{E7C5}', "Devices"),
    ("documentsLibrary", "Documents", '\u{E8A5}', "Files"),
    ("downloadsFolder", "Downloads folder", '\u{E896}', "Files"),
    ("musicLibrary", "Music library", '\u{E8D6}', "Files"),
    ("picturesLibrary", "Pictures", '\u{E8B9}', "Files"),
    ("videosLibrary", "Videos", '\u{E714}', "Files"),
    ("broadFileSystemAccess", "File system", '\u{E8B7}', "Files"),
];

pub fn rows() -> Vec<Row> {
    let mut rows = children(
        Page::Privacy,
        &[
            (Page::Security, "Antivirus and firewall"),
            (Page::Encryption, "Protects files if the computer is stolen"),
            (Page::General, "Advertising ID, offers, suggestions"),
            (Page::SpeechPrivacy, "Speech recognition over the internet"),
            (Page::Inking, "What Windows learns from your typing"),
            (Page::Diagnostics, "What is sent to Microsoft"),
            (Page::Activity, "What you did on this computer"),
            (Page::SearchPrivacy, "History, safe search, indexing"),
        ],
    );
    if let Some(first) = rows.first_mut() {
        first.group = Some("Security");
    }
    if let Some(row) = rows.get_mut(2) {
        row.group = Some("Windows permissions");
    }
    let mut group = "";
    for (name, title, glyph, place) in PERMISSIONS {
        let on = is_allowed(Hive::Machine, name) && is_allowed(Hive::User, name);
        let row = Row::new(glyph, title)
            .about(if on { "On" } else { "Off" })
            .go_to(Page::Permission, name);
        rows.push(if place == group { row } else { row.group(place) });
        group = place;
    }
    rows
}

/// Allowed unless it says otherwise.
fn is_allowed(hive: Hive, name: &str) -> bool {
    hive.text(&format!(r"{CONSENT}\{name}"), "Value").as_deref() != Some("Deny")
}

fn permission_switch(row: Row, hive: Hive, key: String, default: bool) -> Row {
    let on = hive.text(&key, "Value").map_or(default, |value| value != "Deny");
    let row = if hive == Hive::Machine { row.admin() } else { row };
    row.switch(on, move |on| hive.set_text(&key, "Value", if on { "Allow" } else { "Deny" }))
}

/// When an app used something last. 0 as the end means that it still does.
fn last_used(key: &str) -> Option<String> {
    let start = sys::wide_number(HKEY_CURRENT_USER, key, "LastUsedTimeStart").filter(|t| *t > 0)?;
    let end = sys::wide_number(HKEY_CURRENT_USER, key, "LastUsedTimeStop");
    if end == Some(0) {
        return Some("In use now".into());
    }
    // From 100 nanoseconds since 1601 to seconds since 1970.
    let seconds = (start / 10_000_000).saturating_sub(11_644_473_600);
    Some(format!("Last used {}", super::time::date_text(seconds)))
}

pub fn permission(name: &str) -> Sheet {
    let Some((_, title, glyph, _)) = PERMISSIONS.iter().find(|(known, ..)| *known == name) else {
        return vec![Row::new('\u{E8D7}', "Windows does not know this permission")].into();
    };
    let key = format!(r"{CONSENT}\{name}");
    let mut rows = vec![
        permission_switch(
            Row::new(*glyph, format!("{title} on this computer")).about("For everybody"),
            Hive::Machine,
            key.clone(),
            true,
        ),
        permission_switch(
            Row::new(*glyph, "Apps may use it").about("In your account"),
            Hive::User,
            key.clone(),
            true,
        ),
    ];
    let mut first = true;
    for app in sys::keys(HKEY_CURRENT_USER, &key, Default::default()) {
        if app == "NonPackaged" {
            continue;
        }
        let own = format!(r"{key}\{app}");
        // The name before the first underscore, without the publisher.
        let short = app.split('_').next().unwrap_or(&app);
        let short = short.split_once('.').map_or(short, |(_, name)| name);
        let row = Row::new('\u{ECAA}', short).about(last_used(&own).unwrap_or_default());
        let row = permission_switch(row, Hive::User, own, false);
        rows.push(if std::mem::take(&mut first) { row.group("Apps from the Store") } else { row });
    }
    if name == "webcam" || name == "microphone" || name == "location" {
        let desktop = format!(r"{key}\NonPackaged");
        rows.push(permission_switch(
            Row::new('\u{E7F8}', "Desktop programs may use it").group("Desktop programs"),
            Hive::User,
            desktop.clone(),
            true,
        ));
        for app in sys::keys(HKEY_CURRENT_USER, &desktop, Default::default()) {
            // Windows writes the path with # instead of backslashes.
            let path = app.replace('#', "\\");
            let used = last_used(&format!(r"{desktop}\{app}")).unwrap_or_default();
            let icon = std::path::Path::new(&path).is_file().then(|| path.clone());
            rows.push(Row::new('\u{ECAA}', stem(&path)).icon(icon).text(used));
        }
    }
    Sheet { rows, title: Some((*title).to_owned()) }
}

// Security

const FIREWALL: &str = r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy";

fn firewall_row(title: &str, about: &str, key: &str, profile: &'static str) -> Row {
    let on = Hive::Machine.number(&format!(r"{FIREWALL}\{key}"), "EnableFirewall") != Some(0);
    let row = Row::new('\u{E83D}', title).about(about).admin();
    let set = move |state: &'static str| {
        admin::ask(&[Task::run(&["netsh.exe", "advfirewall", "set", profile, "state", state])])
    };
    if on {
        // One question more on the way to less safety.
        row.confirm(
            "Turn off",
            &format!("Turn off the firewall: {title}?"),
            "Other computers can then reach every program that listens.",
            move || {
                set("off")?;
                Ok(After::Reload)
            },
        )
    } else {
        row.button("Turn on", move || {
            set("on")?;
            Ok(After::Reload)
        })
    }
}

pub fn security_rows() -> Vec<Row> {
    let status = wmi::list(
        r"ROOT\Microsoft\Windows\Defender",
        "MSFT_MpComputerStatus",
        &[
            "RealTimeProtectionEnabled",
            "IsTamperProtected",
            "AntivirusSignatureVersion",
            "AntivirusSignatureAge",
            "QuickScanAge",
        ],
        "",
    );
    let products = wmi::list(r"ROOT\SecurityCenter2", "AntiVirusProduct", &["displayName"], "");
    let names: Vec<&str> = products.iter().map(|p| p["displayName"].as_str()).collect();
    let mut rows = vec![
        Row::new('\u{E83D}', "Antivirus")
            .group("Virus and threat protection")
            .text(if names.is_empty() { "Unknown".into() } else { names.join(", ") }),
    ];
    if let Some(status) = status.first() {
        let is_true = |name: &str| status[name].starts_with(['-', '1', 'T', 't']);
        let state = |on: bool| if on { "On" } else { "Off" };
        let real_time = is_true("RealTimeProtectionEnabled");
        rows.push(Row::new('\u{E83D}', "Real-time protection").text(state(real_time)));
        rows.push(
            Row::new('\u{E72E}', "Tamper protection")
                .about("Keeps programs from switching it off")
                .text(state(is_true("IsTamperProtected"))),
        );
        let age = |name: &str| match status[name].parse::<u32>() {
            Ok(0) => "Today".to_owned(),
            Ok(1) => "Yesterday".to_owned(),
            // The largest number stands for never.
            Ok(days) if days < 10_000 => format!("{days} days ago"),
            _ => "Never".to_owned(),
        };
        rows.push(
            Row::new('\u{E896}', "Definitions")
                .about(format!(
                    "{}, {}",
                    status["AntivirusSignatureVersion"],
                    age("AntivirusSignatureAge")
                ))
                .button("Update", || {
                    admin::ask(&[Task::Defender("-SignatureUpdate".into())])?;
                    Ok(After::Reload)
                }),
        );
        rows.push(
            Row::new('\u{E721}', "Quick scan")
                .about(format!("Last one: {}", age("QuickScanAge")))
                .button("Scan", || {
                    admin::ask(&[Task::Defender("-Scan -ScanType 1".into())])?;
                    Ok(After::Tell("The scan is done. Nothing is left to do".into()))
                }),
        );
        rows.push(
            Row::new('\u{E721}', "Full scan").about("Every file. Takes an hour or more").button(
                "Scan",
                || {
                    admin::ask(&[Task::Defender("-Scan -ScanType 2".into())])?;
                    Ok(After::Tell("The scan is done".into()))
                },
            ),
        );
    }
    rows.push(
        firewall_row("Private networks", "At home", "StandardProfile", "privateprofile")
            .group("Firewall"),
    );
    rows.push(firewall_row("Public networks", "In a café", "PublicProfile", "publicprofile"));
    rows.push(firewall_row("Domain networks", "At work", "DomainProfile", "domainprofile"));
    rows.push(Row::new('\u{E8D7}', "Let a program through").open("firewall.cpl", ""));
    rows.push(Row::new('\u{E713}', "Advanced firewall").open("wf.msc", ""));
    const EXPLORER: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer";
    let warn = Hive::Machine.text(EXPLORER, "SmartScreenEnabled").as_deref() != Some("Off");
    rows.push(
        Row::new('\u{E7BA}', "Warn about unknown programs")
            .group("App control")
            .about("SmartScreen asks Microsoft about downloads")
            .admin()
            .switch(warn, |on| {
                let value = if on { "Warn" } else { "Off" };
                Hive::Machine.set_text(EXPLORER, "SmartScreenEnabled", value)
            }),
    );
    rows.push(
        Row::new('\u{E7EF}', "When Windows asks for permission")
            .about("Before a program changes the computer")
            .open("UserAccountControlSettings.exe", ""),
    );
    rows.push(Row::new('\u{EB95}', "Certificates").open("certmgr.msc", ""));
    rows
}

pub fn encryption_rows() -> Vec<Row> {
    let mut rows: Vec<Row> = super::storage::roots()
        .into_iter()
        .map(|root| {
            let state = match sys::drive_protection(&root) {
                Some(1) => "Encrypted",
                Some(2) => "Not encrypted",
                Some(3) => "Encrypting",
                Some(4) => "Decrypting",
                Some(5) => "Paused",
                Some(6) => "Encrypted and locked",
                _ => "Cannot be encrypted, or unknown",
            };
            Row::new('\u{EDA2}', format!("Drive {}", root.trim_end_matches('\\'))).text(state)
        })
        .collect();
    if let Some(first) = rows.first_mut() {
        first.group = Some("Drives");
    }
    rows.push(
        Row::new('\u{E8D7}', "BitLocker")
            .group("Manage")
            .about("Switch on and off, passwords, recovery keys")
            .open("control.exe", "/name Microsoft.BitLockerDriveEncryption"),
    );
    rows
}

// What Windows collects

const TIPS: &str = r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager";
const PRIVACY: &str = r"Software\Microsoft\Windows\CurrentVersion\Privacy";

pub fn general_rows() -> Vec<Row> {
    vec![
        Flag::user(PRIVACY, "TailoredExperiencesWithDiagnosticDataEnabled").row(
            Row::new('\u{E8D7}', "Personalized offers").about("Based on what you do in Windows"),
        ),
        Flag::user(r"Control Panel\International\User Profile", "HttpAcceptLanguageOptOut")
            .values(0, 1)
            .on_by_default()
            .row(Row::new('\u{F2B7}', "Websites may see my languages")),
        Flag::user(super::system::ADVANCED, "Start_TrackProgs")
            .on_by_default()
            .row(Row::new('\u{E8FC}', "Remember which apps I open").about("For Start and search")),
        Flag::user(
            r"Software\Microsoft\Windows\CurrentVersion\SystemSettings\AccountNotifications",
            "EnableAccountNotifications",
        )
        .on_by_default()
        .row(Row::new('\u{EA8F}', "Notifications in the settings of Windows")),
        Flag::user(TIPS, "SubscribedContent-338393Enabled")
            .on_by_default()
            .row(Row::new('\u{E82F}', "Recommendations and offers in the settings of Windows")),
        Flag::user(r"Software\Microsoft\Windows\CurrentVersion\AdvertisingInfo", "Enabled")
            .on_by_default()
            .row(Row::new('\u{E789}', "Advertising ID").about("Lets apps show ads that fit you")),
    ]
}

pub fn speech_rows() -> Vec<Row> {
    vec![
        Flag::user(
            r"Software\Microsoft\Speech_OneCore\Settings\OnlineSpeechPrivacy",
            "HasAccepted",
        )
        .row(
            Row::new('\u{E720}', "Online speech recognition")
                .about("Your voice is sent to Microsoft, for dictation in apps"),
        ),
        Row::new('\u{E720}', "Microphone").group("Related").go_to(Page::Permission, "microphone"),
    ]
}

pub fn inking_rows() -> Vec<Row> {
    const LEARN: &str = r"Software\Microsoft\InputPersonalization";
    let on = Hive::User.number(LEARN, "RestrictImplicitTextCollection") == Some(0);
    vec![
        Row::new('\u{E765}', "Learn from my typing and handwriting")
            .about("Keeps a dictionary of your words on this computer")
            .switch(on, |on| {
                let off = u32::from(!on);
                Hive::User.set_number(LEARN, "RestrictImplicitTextCollection", off)?;
                Hive::User.set_number(LEARN, "RestrictImplicitInkCollection", off)?;
                let store = format!(r"{LEARN}\TrainedDataStore");
                Hive::User.set_number(&store, "HarvestContacts", on.into())?;
                let accepted = r"Software\Microsoft\Personalization\Settings";
                Hive::User.set_number(accepted, "AcceptedPrivacyPolicy", on.into())
            }),
        Row::new('\u{E765}', "Typing").group("Related").go(Page::Typing),
    ]
}

pub fn diagnostic_rows() -> Vec<Row> {
    const DATA: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\DataCollection";
    const RULES: &str = r"Software\Microsoft\Siuf\Rules";
    // How often, and in which time in 100 nanoseconds.
    let often = Hive::User.number(RULES, "NumberOfSIUFInPeriod");
    let at = match often {
        None => 0,
        Some(0) => 3,
        Some(1)
            if sys::wide_number(HKEY_CURRENT_USER, RULES, "PeriodInNanoSeconds")
                == Some(864_000_000_000) =>
        {
            1
        }
        _ => 2,
    };
    vec![
        number_choice(
            Row::new('\u{E9D9}', "Diagnostic data").about("What is sent to Microsoft"),
            Hive::Machine,
            DATA,
            "AllowTelemetry",
            &[(1, "Only what is required"), (3, "Also optional data")],
            1,
        ),
        Flag::user(r"Software\Microsoft\Input\TIPC", "Enabled")
            .row(Row::new('\u{E765}', "Improve typing and handwriting").about("Sends samples")),
        Flag::user(PRIVACY, "TailoredExperiencesWithDiagnosticDataEnabled")
            .row(Row::new('\u{E8D7}', "Tips and offers based on this data")),
        Row::new('\u{E8BD}', "Windows asks for my opinion").choice(
            super::names(&["Automatically", "Once a day", "Once a week", "Never"]),
            Some(at),
            |index| {
                if index == 0 {
                    sys::delete_value(HKEY_CURRENT_USER, RULES, "NumberOfSIUFInPeriod")?;
                    return sys::delete_value(HKEY_CURRENT_USER, RULES, "PeriodInNanoSeconds");
                }
                let count = u32::from(index != 3);
                Hive::User.set_number(RULES, "NumberOfSIUFInPeriod", count)?;
                let day = 864_000_000_000u64;
                let period = if index == 1 { day } else { 7 * day };
                sys::set_wide_number(HKEY_CURRENT_USER, RULES, "PeriodInNanoSeconds", period)
            },
        ),
    ]
}

pub fn activity_rows() -> Vec<Row> {
    const SYSTEM: &str = r"SOFTWARE\Policies\Microsoft\Windows\System";
    vec![
        Flag::machine(SYSTEM, "PublishUserActivities").on_by_default().row(
            Row::new('\u{E81C}', "Keep my activity history")
                .about("Which apps and files were open. On this computer"),
        ),
        Row::new('\u{E81C}', "Recent files")
            .group("Clear")
            .about("The list in Start and in Files")
            .confirm(
                "Clear",
                "Forget the recent files?",
                "The files themselves stay where they are.",
                || {
                    // SAFETY: without an item the whole list is cleared.
                    unsafe { windows::Win32::UI::Shell::SHAddToRecentDocs(0, None) };
                    Ok(After::Tell("The list is empty".into()))
                },
            ),
        Row::new('\u{E8FC}', "Start").group("Related").go(Page::Start),
    ]
}

pub fn search_rows() -> Vec<Row> {
    const SEARCH: &str = r"Software\Microsoft\Windows\CurrentVersion\SearchSettings";
    let service = wmi::list(r"ROOT\CIMV2", "Win32_Service", &["State"], "WHERE Name='WSearch'");
    let running = service.first().is_some_and(|service| service["State"] == "Running");
    vec![
        number_choice(
            Row::new('\u{E83D}', "Safe search").group("Results").about("In the search of Windows"),
            Hive::User,
            SEARCH,
            "SafeSearchMode",
            &[(2, "Strict"), (1, "Moderate"), (0, "Off")],
            1,
        ),
        Flag::user(SEARCH, "IsMSACloudSearchEnabled")
            .on_by_default()
            .row(Row::new('\u{E753}', "Search my Microsoft account")),
        Flag::user(SEARCH, "IsAADCloudSearchEnabled")
            .on_by_default()
            .row(Row::new('\u{E821}', "Search my work or school account")),
        Flag::user(SEARCH, "IsDynamicSearchBoxEnabled")
            .on_by_default()
            .row(Row::new('\u{E82F}', "Show search highlights")),
        Flag::user(SEARCH, "IsDeviceSearchHistoryEnabled")
            .on_by_default()
            .row(Row::new('\u{E81C}', "Keep the search history on this device").group("History")),
        Row::new('\u{E8FC}', "What rs-shell has counted")
            .about("How often an app was opened from Start and search")
            .confirm(
                "Forget",
                "Forget which apps you use most?",
                "The list \"Most used\" starts over.",
                || {
                    let file = rs_ipc::paths::data_dir()?.join("cache").join("usage.bin");
                    match std::fs::remove_file(file) {
                        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                            bail!("{error}")
                        }
                        _ => Ok(After::Tell("Forgotten".into())),
                    }
                },
            ),
        Row::new('\u{E721}', "Index of Windows")
            .group("Index")
            .about("For the search inside files. Files of rs-shell does without it")
            .text(if running { "Running" } else { "Not running" }),
        Row::new('\u{E713}', "Indexing options").open("control.exe", "srchadmin.dll"),
    ]
}
