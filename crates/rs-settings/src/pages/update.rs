use std::sync::Mutex;

use anyhow::Result;
use rs_ipc::config::{Config, Movement};
use windows::{
    Win32::System::{
        Com::{CLSCTX_ALL, CoCreateInstance},
        Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY},
        UpdateAgent::{AutomaticUpdates, IAutomaticUpdates, IUpdateSession, UpdateSession},
    },
    core::BSTR,
};

use super::{Flag, Hive, children, number_choice};
use crate::{
    admin::{self, Task},
    model::{After, Page, Row},
    sys, wmi,
};

const RESTART: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update";
const SETTINGS: &str = r"SOFTWARE\Microsoft\WindowsUpdate\UX\Settings";

/// What the last search found, until the program ends: title, and whether it is a driver.
static FOUND: Mutex<Option<Vec<(String, bool)>>> = Mutex::new(None);

fn session() -> Result<IUpdateSession> {
    // SAFETY: COM is initialized on this thread.
    Ok(unsafe { CoCreateInstance(&UpdateSession, None, CLSCTX_ALL)? })
}

/// Can take a minute.
fn search() -> Result<Vec<(String, bool)>> {
    // SAFETY: all interfaces are alive.
    unsafe {
        let query = BSTR::from("IsInstalled=0 and IsHidden=0");
        let updates = session()?.CreateUpdateSearcher()?.Search(&query)?.Updates()?;
        let mut titles = Vec::new();
        for index in 0..updates.Count()? {
            let update = updates.get_Item(index)?;
            // 2 is a driver, 1 is software.
            let title: String = update.Title()?.try_into()?;
            titles.push((title, update.Type()?.0 == 2));
        }
        // Asks the service to fetch and install them as it is set up to do.
        if !titles.is_empty() {
            let service: IAutomaticUpdates = CoCreateInstance(&AutomaticUpdates, None, CLSCTX_ALL)?;
            if let Err(error) = service.DetectNow() {
                tracing::warn!(%error, "the update service was not told");
            }
        }
        Ok(titles)
    }
}

fn found() -> Option<Vec<(String, bool)>> {
    FOUND.lock().map(|found| found.clone()).unwrap_or_default()
}

fn search_row(about: String) -> Row {
    Row::new('\u{E895}', "Check for updates").about(about).button("Check now", || {
        let list = search()?;
        if let Ok(mut found) = FOUND.lock() {
            *found = Some(list);
        }
        Ok(After::Reload)
    })
}

/// Until when updates are paused, as Windows writes it: 2026-12-25T00:00:00Z.
fn paused() -> Option<String> {
    let text = Hive::Machine.text(SETTINGS, "PauseUpdatesExpiryTime")?;
    let end = super::time::parse_iso(&text)?;
    (end > super::time::now()).then(|| super::time::date_text(end))
}

fn pause_row() -> Row {
    let row = Row::new('\u{E769}', "Pause updates").admin();
    if let Some(end) = paused() {
        return row.about(format!("Paused until {end}")).button("Resume", || {
            let names = [
                "PauseUpdatesExpiryTime",
                "PauseUpdatesStartTime",
                "PauseFeatureUpdatesStartTime",
                "PauseFeatureUpdatesEndTime",
                "PauseQualityUpdatesStartTime",
                "PauseQualityUpdatesEndTime",
            ];
            let tasks: Vec<Task> =
                names.iter().map(|name| Task::Delete(SETTINGS.into(), (*name).into())).collect();
            admin::ask(&tasks)?;
            Ok(After::Reload)
        });
    }
    let weeks = ["1 week", "2 weeks", "3 weeks", "4 weeks", "5 weeks"];
    row.about("For at most five weeks").choice(super::names(&weeks), None, |index| {
        let start = super::time::now();
        let end = start + (index as u64 + 1) * 7 * 86_400;
        let (start, end) = (super::time::iso(start), super::time::iso(end));
        admin::ask(&[
            Task::text(SETTINGS, "PauseUpdatesStartTime", &start),
            Task::text(SETTINGS, "PauseUpdatesExpiryTime", &end),
            Task::text(SETTINGS, "PauseFeatureUpdatesStartTime", &start),
            Task::text(SETTINGS, "PauseFeatureUpdatesEndTime", &end),
            Task::text(SETTINGS, "PauseQualityUpdatesStartTime", &start),
            Task::text(SETTINGS, "PauseQualityUpdatesEndTime", &end),
        ])
    })
}

/// The version of rs-shell that the next start will use.
fn waiting() -> Option<String> {
    let folder = rs_ipc::paths::data_dir().ok()?;
    std::fs::read_to_string(folder.join(r"update\ready\version.txt")).ok()
}

/// Whether Windows starts it at sign-in instead of explorer.exe.
fn at_sign_in() -> Row {
    const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
    let shell = Hive::User.text(WINLOGON, "Shell").unwrap_or_default().to_lowercase();
    Row::new('\u{E7E8}', "Start with Windows")
        .group("Startup")
        .about("From the next sign-in on. Ctrl+Alt+Shift+Backspace always brings Windows Explorer back")
        .switch(shell.contains("rs-shell-boot"), |on| {
            sys::ask_boot(if on { "--sign-in-on" } else { "--sign-in-off" }).map(drop)
        })
}

/// The updates of this program itself, which `rs-shell-boot.exe` does.
pub fn own_rows() -> Vec<Row> {
    let version = rs_ipc::version();
    let row = Row::new('\u{E895}', "Check for updates").group("Version");
    let row = match waiting() {
        Some(new) => {
            row.about(format!("Version {} is ready. You have {version}", new.trim())).confirm(
                "Install now",
                "Install the new version now?",
                "The taskbar and the desktop go away for a moment. Open programs stay.",
                || {
                    sys::spawn_boot("--restart")?;
                    Ok(After::Stay)
                },
            )
        }
        None => row.about(format!("You have version {version}")).button("Check now", || {
            let answer = sys::ask_boot("--update")?;
            Ok(if waiting().is_some() { After::Reload } else { After::Tell(answer) })
        }),
    };
    let config = Config::load().unwrap_or_default();
    let automatic = config.updates.automatic;
    let moves = Movement::ALL.iter().position(|(movement, ..)| *movement == config.ui.movement);
    vec![
        at_sign_in(),
        row,
        Row::new('\u{E777}', "Get updates by itself")
            .about("Looks after the start and every two hours. A new version is used after the next start")
            .switch(automatic, |on| sys::set_own("updates", "automatic", on)),
        Row::new('\u{E946}', "What is new")
            .about("All versions on GitHub")
            .open("https://github.com/EWG4/WinnyRust/releases", ""),
        Row::new('\u{E90E}', "Taskbar")
            .group("Its parts")
            .about("Position, style, alignment, hiding, and what it shows")
            .go(Page::Taskbar),
        Row::new('\u{E8FC}', "Start").about("Pinned apps, recent files, folders").go(Page::Start),
        Row::new('\u{E7F4}', "Desktop").about("App folders, shelf, background").go(Page::Desktop),
        Row::new('\u{E8B7}', "Files")
            .about("Extensions, hidden files, sizes of folders, WinRAR and others in the menu")
            .go(Page::Files),
        Row::new('\u{E708}', "Solar system")
            .about(if config.orbit.enabled { "On" } else { "Off" })
            .go(Page::SolarSystem),
        Row::new('\u{E771}', "Design and colors")
            .group("Look")
            .about("Soft or Liquid Glass, every single color, transparency and round corners")
            .go(Page::Look),
        Row::new('\u{E921}', "Minimizing windows")
            .about("Flow pours the window into its button, Shrink is like Windows. Also for app folders")
            .choice(
                Movement::ALL.iter().map(|(.., name)| (*name).to_owned()).collect(),
                moves,
                |index| {
                    rs_ipc::config::set("ui", "movement", Movement::ALL[index].1)?;
                    rs_ui::theme::announce();
                    sys::reload_shell();
                    Ok(())
                },
            ),
        Row::new('\u{E70F}', "All settings as a text file")
            .group("For experts")
            .about("Every setting with an explanation")
            .button("Open", || {
                let file = Config::ensure_file()?;
                rs_ui::shell::launch_with("notepad.exe", &format!("\"{}\"", file.display()))?;
                Ok(After::Stay)
            }),
    ]
}

/// The desktop, as far as only this program has it.
pub fn desktop_rows() -> Vec<Row> {
    let desktop = Config::load().unwrap_or_default().desktop;
    vec![
        Row::new('\u{F168}', "App folders")
            .about("Drop one icon onto another to put both into a folder. No file is moved")
            .switch(desktop.app_folders, |on| sys::set_own("desktop", "app_folders", on)),
        Row::new('\u{E7B8}', "Shelf")
            .about("Drag files to the side of the screen to keep them at hand")
            .switch(desktop.shelf, |on| sys::set_own("desktop", "shelf", on)),
        Row::new('\u{E8B9}', "Background")
            .group("Related")
            .about("Picture, color, slideshow")
            .go(Page::Background),
        Row::new('\u{E8B9}', "Desktop icons").about("This PC, Recycle Bin").go(Page::DesktopIcons),
    ]
}

/// Our own file manager.
pub fn file_rows() -> Vec<Row> {
    let files = Config::load().unwrap_or_default().files;
    let own = |row: Row, on: bool, key: &'static str| {
        row.switch(on, move |on| sys::set_own("files", key, on))
    };
    vec![
        own(
            Row::new('\u{E8B7}', "Show file extensions").group("What it shows"),
            files.show_extensions,
            "show_extensions",
        ),
        own(Row::new('\u{E7B3}', "Show hidden files"), files.show_hidden, "show_hidden"),
        own(
            Row::new('\u{E8B9}', "Previews").about("Pictures and videos instead of icons"),
            files.thumbnails,
            "thumbnails",
        ),
        own(
            Row::new('\u{EDA2}', "Sizes of folders")
                .about("Added up in the background, while everything else goes first"),
            files.folder_sizes,
            "folder_sizes",
        ),
        own(
            Row::new('\u{E946}', "Info when pointing at a file").about("Size, date and more"),
            files.hover_info,
            "hover_info",
        ),
        own(
            Row::new('\u{E71D}', "Other programs in the menu")
                .group("Together with others")
                .about("WinRAR, 7-Zip, editors and more, when you right click a file"),
            files.other_programs,
            "other_programs",
        ),
        own(
            Row::new('\u{E8E5}', "Open folders with Files")
                .about("Also when another program shows a file. Off: Windows Explorer opens them"),
            files.replace_explorer,
            "replace_explorer",
        ),
        Row::new('\u{E8E5}', "Default apps").group("Related").go(Page::DefaultApps),
        Row::new('\u{EDA2}', "Storage").go(Page::Storage),
    ]
}

pub fn rows() -> Vec<Row> {
    let waiting = sys::keys(HKEY_LOCAL_MACHINE, RESTART, KEY_WOW64_64KEY)
        .iter()
        .any(|key| key == "RebootRequired");
    let found = found();
    let state = match &found {
        None => "Windows also looks for them by itself".to_owned(),
        Some(list) if list.is_empty() => "Everything is up to date".to_owned(),
        Some(list) => format!("{} found. Windows downloads and installs them", list.len()),
    };
    let mut rows = vec![search_row(state).group("Updates")];
    if waiting {
        rows.push(
            Row::new('\u{E777}', "Restart to finish").about("An update waits for it").confirm(
                "Restart",
                "Restart now?",
                "Everything that is open will be closed. Save your work first.",
                || {
                    sys::run("shutdown.exe", &["/r", "/t", "0"])?;
                    Ok(After::Stay)
                },
            ),
        );
    }
    rows.extend(
        found
            .into_iter()
            .flatten()
            .filter(|(_, driver)| !driver)
            .map(|(title, _)| Row::new('\u{E896}', title)),
    );
    rows.push(
        Row::new('\u{E777}', "WinnyRust").about("Updates of this program").go(Page::WinnyRust),
    );
    rows.push(
        Flag::machine(SETTINGS, "IsContinuousInnovationOptedIn").row(
            Row::new('\u{E945}', "Get the latest updates at once")
                .group("More")
                .about("New features before everybody else"),
        ),
    );
    rows.push(pause_row());
    rows.extend(children(
        Page::Update,
        &[
            (Page::UpdateHistory, "What was installed, and removing it"),
            (Page::UpdateOptions, "Active hours, metered connections, other products"),
            (Page::OptionalUpdates, "Drivers"),
            (Page::Delivery, "From other computers, limits"),
            (Page::Insider, "Try what comes next"),
        ],
    ));
    rows
}

pub fn history_rows() -> Vec<Row> {
    let patches = wmi::list(
        r"ROOT\CIMV2",
        "Win32_QuickFixEngineering",
        &["HotFixID", "Description", "InstalledOn"],
        "",
    );
    let mut rows: Vec<Row> = patches
        .into_iter()
        .map(|patch| {
            let id = patch["HotFixID"].clone();
            let number = id.trim_start_matches("KB").to_owned();
            let about =
                [patch["Description"].as_str(), patch["InstalledOn"].as_str()].join("  ·  ");
            Row::new('\u{E896}', id.clone()).about(about).confirm(
                "Remove",
                &format!("Remove {id}?"),
                "Updates close gaps in security. Remove one only if it causes problems.",
                move || {
                    let arguments = format!("/uninstall /kb:{number}");
                    rs_ui::shell::launch_with("wusa.exe", &arguments)?;
                    Ok(After::Stay)
                },
            )
        })
        .collect();
    if let Some(first) = rows.first_mut() {
        first.group = Some("Can be removed");
    }
    let history = || -> Result<Vec<Row>> {
        // SAFETY: all interfaces are alive.
        unsafe {
            let searcher = session()?.CreateUpdateSearcher()?;
            let count = searcher.GetTotalHistoryCount()?.min(60);
            let mut rows = Vec::new();
            if count == 0 {
                return Ok(rows);
            }
            let entries = searcher.QueryHistory(0, count)?;
            for index in 0..entries.Count()? {
                let entry = entries.get_Item(index)?;
                let title: String = entry.Title()?.try_into()?;
                let state = match entry.ResultCode()?.0 {
                    2 | 3 => "Installed",
                    4 | 5 => "Failed",
                    _ => "Started",
                };
                // Days since the last day of 1899.
                let seconds = ((entry.Date()? - 25_569.0) * 86_400.0).max(0.0) as u64;
                let day = super::time::date_text(seconds);
                rows.push(Row::new('\u{E81C}', title).about(day).text(state));
            }
            Ok(rows)
        }
    };
    let mut past = history().unwrap_or_else(|error| {
        tracing::warn!("no update history: {error:#}");
        Vec::new()
    });
    if let Some(first) = past.first_mut() {
        first.group = Some("History");
    }
    rows.extend(past);
    if rows.is_empty() {
        rows.push(Row::new('\u{E81C}', "Nothing was installed yet"));
    }
    rows
}

pub fn option_rows() -> Vec<Row> {
    let hours: Vec<String> = (0..24).map(|hour| format!("{hour:02}:00")).collect();
    let hour = |row: Row, name: &'static str, default: u32| {
        let now = Hive::Machine.number(SETTINGS, name).unwrap_or(default) as usize;
        row.admin().choice(hours.clone(), Some(now).filter(|now| *now < 24), move |index| {
            admin::ask(&[
                Task::number(SETTINGS, name, index as u32),
                // Otherwise Windows goes on finding out by itself.
                Task::number(SETTINGS, "SmartActiveHoursState", 0),
            ])
        })
    };
    let flag = |name: &str| Flag::machine(SETTINGS, name);
    vec![
        flag("AllowMUUpdateService").row(
            Row::new('\u{E74C}', "Updates for other Microsoft products").about("Such as Office"),
        ),
        flag("IsExpedited").row(
            Row::new('\u{E777}', "Restart as soon as possible")
                .about("Even in active hours. A message comes first"),
        ),
        flag("AllowAutoWindowsUpdateDownloadOverMeteredNetwork")
            .row(Row::new('\u{E896}', "Download over metered connections").about("May cost money")),
        flag("RestartNotificationsAllowed2")
            .row(Row::new('\u{EA8F}', "Tell me when a restart is needed")),
        hour(
            Row::new('\u{E823}', "Active hours from")
                .group("Active hours")
                .about("Windows does not restart then"),
            "ActiveHoursStart",
            8,
        ),
        hour(Row::new('\u{E823}', "Until"), "ActiveHoursEnd", 17),
        Row::new('\u{E777}', "Recovery").group("Related").go(Page::Recovery),
        Row::new('\u{E90F}', "Windows Update is stuck").go(Page::Troubleshoot),
    ]
}

pub fn optional_rows() -> Vec<Row> {
    let found = found();
    let drivers: Vec<String> = found
        .iter()
        .flatten()
        .filter(|(_, driver)| *driver)
        .map(|(title, _)| title.clone())
        .collect();
    let about = match (&found, drivers.len()) {
        (None, _) => "Not searched yet".to_owned(),
        (_, 0) => "There are none".to_owned(),
        (_, count) => format!("{count} found"),
    };
    let mut rows = vec![search_row(about).group("Drivers")];
    rows.extend(drivers.into_iter().map(|title| {
        Row::new('\u{E950}', title).about("Install it from the Device Manager: Update driver")
    }));
    rows.push(Row::new('\u{E950}', "Device Manager").open("devmgmt.msc", ""));
    rows
}

pub fn delivery_rows() -> Vec<Row> {
    const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization";
    let limits: [(u32, &str); 6] =
        [(0, "No limit"), (10, "10%"), (25, "25%"), (45, "45%"), (70, "70%"), (90, "90%")];
    vec![
        number_choice(
            Row::new('\u{E839}', "Download updates from").about("And send them there"),
            Hive::Machine,
            POLICY,
            "DODownloadMode",
            &[
                (0, "Microsoft only"),
                (1, "Also computers in my network"),
                (3, "Also computers on the internet"),
            ],
            1,
        ),
        number_choice(
            Row::new('\u{E896}', "In the background").group("Share of the connection"),
            Hive::Machine,
            POLICY,
            "DOPercentageMaxBackgroundBandwidth",
            &limits,
            0,
        ),
        number_choice(
            Row::new('\u{E896}', "When I wait for it"),
            Hive::Machine,
            POLICY,
            "DOPercentageMaxForegroundBandwidth",
            &limits,
            0,
        ),
        Row::new('\u{E9D9}', "Clear its files").group("Space").go(Page::Cleanup),
    ]
}

pub fn insider_rows() -> Vec<Row> {
    const CHOICE: &str = r"SOFTWARE\Microsoft\WindowsSelfHost\UI\Selection";
    const STATE: &str = r"SOFTWARE\Microsoft\WindowsSelfHost\Applicability";
    let branch = Hive::Machine
        .text(CHOICE, "UIBranch")
        .or_else(|| Hive::Machine.text(STATE, "BranchName"))
        .filter(|_| Hive::Machine.number(STATE, "EnablePreviewBuilds").unwrap_or(0) > 0);
    vec![
        Row::new('\u{F1AD}', "Windows Insider Program")
            .about("Gets versions of Windows before they are finished")
            .text(
                branch.map_or_else(|| "Not taking part".into(), |name| format!("Channel {name}")),
            ),
        Row::new('\u{E946}', "Joining and leaving").about(
            "Needs a Microsoft account and the settings of Windows, with explorer.exe as the shell",
        ),
    ]
}
