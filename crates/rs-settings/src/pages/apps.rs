use std::{path::Path, sync::Arc};

use anyhow::{Context, Result, bail};
use rs_system::startup::{self, Impact};
use windows::{
    ApplicationModel::Package,
    Management::Deployment::PackageManager,
    Win32::{
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
            REG_SAM_FLAGS,
        },
        UI::Shell::{
            ASSOCF_NONE, ASSOCSTR, ASSOCSTR_EXECUTABLE, ASSOCSTR_FRIENDLYAPPNAME,
            AssocQueryStringW, OAIF_ALLOW_REGISTRATION, OAIF_REGISTER_EXT, OAIF_URL_PROTOCOL,
            OPENASINFO, SHOpenWithDialog,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

use super::{Flag, Hive, Sheet, children, names, size_text};
use crate::{
    admin::{self, Task},
    model::{After, Page, Question, Row},
    sys, wmi,
};

const NATIVE: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const WOW: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";

pub fn rows() -> Vec<Row> {
    let mut rows = children(
        Page::Apps,
        &[
            (Page::Installed, "Uninstall and manage apps"),
            (Page::DefaultApps, "Which app opens what"),
            (Page::Startup, "Apps that start when you sign in"),
            (Page::AdvancedApps, "Where apps come from, commands"),
            (Page::Video, "HDR, saving bandwidth"),
        ],
    );
    rows.push(Row::new('\u{E74C}', "Optional features").go(Page::Features));
    rows
}

#[derive(Clone)]
struct App {
    /// Finds it again: `HKLM|key`, `HKCU|key`, or `package|full name`.
    id: String,
    name: String,
    publisher: String,
    version: String,
    /// In kilobytes.
    size: u32,
    icon: Option<String>,
    installed: String,
    place: Option<String>,
    uninstall: String,
    modify: Option<String>,
}

fn read(root: HKEY, folder: &str, key: &str) -> Option<App> {
    let path = format!(r"{folder}\{key}");
    let text = |name: &str| sys::text(root, &path, name);
    // Parts of other programs, and updates.
    let hidden = sys::number(root, &path, "SystemComponent") == Some(1)
        || text("ParentKeyName").is_some()
        || text("ReleaseType").is_some_and(|kind| kind.contains("Update"));
    if hidden {
        return None;
    }
    let hive = if root == HKEY_CURRENT_USER { "HKCU" } else { "HKLM" };
    Some(App {
        id: format!("{hive}|{path}"),
        name: text("DisplayName")?,
        uninstall: text("UninstallString")?,
        icon: text("DisplayIcon").and_then(|icon| icon_file(&icon)),
        publisher: text("Publisher").unwrap_or_default(),
        version: text("DisplayVersion").unwrap_or_default(),
        size: sys::number(root, &path, "EstimatedSize").unwrap_or(0),
        // 20261225
        installed: text("InstallDate")
            .filter(|date| date.len() == 8)
            .map_or_else(String::new, |date| {
                format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..])
            }),
        place: text("InstallLocation").filter(|place| Path::new(place).is_dir()),
        modify: text("ModifyPath")
            .filter(|_| sys::number(root, &path, "NoModify").unwrap_or(0) == 0),
    })
}

/// `"C:\a\b.exe",0` is the first icon in that file.
fn icon_file(text: &str) -> Option<String> {
    let text = text.trim();
    let file = match text.rsplit_once(',') {
        Some((file, number)) if number.trim().parse::<i32>().is_ok() => file,
        _ => text,
    };
    let file = file.trim().trim_matches('"');
    Path::new(file).is_file().then(|| file.to_owned())
}

fn desktop_apps() -> Vec<App> {
    let places: [(HKEY, &str, REG_SAM_FLAGS); 3] = [
        (HKEY_LOCAL_MACHINE, NATIVE, KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, WOW, KEY_WOW64_32KEY),
        (HKEY_CURRENT_USER, NATIVE, KEY_WOW64_64KEY),
    ];
    places
        .into_iter()
        .flat_map(|(root, folder, view)| {
            let keys = sys::keys(root, if folder == WOW { NATIVE } else { folder }, view);
            keys.into_iter().filter_map(move |key| read(root, folder, &key))
        })
        .collect()
}

fn package(package: &Package) -> windows::core::Result<Option<App>> {
    if package.IsFramework()? || package.IsResourcePackage()? {
        return Ok(None);
    }
    let name = package.DisplayName()?.to_string_lossy();
    // Parts of Windows without a name for people.
    if name.trim().is_empty() || name.starts_with("ms-resource") {
        return Ok(None);
    }
    let id = package.Id()?;
    let version = id.Version()?;
    let family = id.FamilyName()?.to_string_lossy();
    let entry = package.GetAppListEntries().ok().and_then(|entries| {
        let first = entries.GetAt(0).ok()?;
        Some(first.AppUserModelId().ok()?.to_string_lossy())
    });
    Ok(Some(App {
        id: format!("package|{}", id.FullName()?.to_string_lossy()),
        name,
        publisher: package.PublisherDisplayName()?.to_string_lossy(),
        version: format!(
            "{}.{}.{}.{}",
            version.Major, version.Minor, version.Build, version.Revision
        ),
        size: 0,
        icon: entry.map(|entry| format!(r"shell:AppsFolder\{entry}")),
        installed: String::new(),
        place: package.InstalledPath().ok().map(|path| path.to_string_lossy()),
        uninstall: family,
        modify: None,
    }))
}

/// Apps from the store.
fn packages() -> Result<Vec<App>> {
    let manager = PackageManager::new()?;
    let mut apps = Vec::new();
    // An empty id stands for the current user.
    for found in manager.FindPackagesByUserSecurityId(&HSTRING::new())? {
        // System apps cannot be removed, and mostly have no window.
        let system = found
            .SignatureKind()
            .is_ok_and(|kind| kind == windows::ApplicationModel::PackageSignatureKind::System);
        if !system && let Ok(Some(app)) = package(&found) {
            apps.push(app);
        }
    }
    Ok(apps)
}

fn all() -> Vec<App> {
    let mut apps = desktop_apps();
    match packages() {
        Ok(packages) => apps.extend(packages),
        Err(error) => tracing::warn!(%error, "no packaged apps"),
    }
    apps.sort_by_cached_key(|app| app.name.to_lowercase());
    apps.dedup_by(|a, b| a.name == b.name && a.version == b.version);
    apps
}

/// Program and arguments of what a program wrote down for its removal. Many leave out the
/// quotes around a path with spaces.
fn split(command: &str) -> (String, String) {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"')
        && let Some((program, arguments)) = rest.split_once('"')
    {
        return (program.to_owned(), arguments.trim().to_owned());
    }
    // Same length in lower case: only ASCII letters change.
    let lower = command.to_ascii_lowercase();
    match lower.find(".exe") {
        Some(at) => (command[..at + 4].to_owned(), command[at + 4..].trim().to_owned()),
        None => (command.to_owned(), String::new()),
    }
}

fn start(command: &str) -> Result<()> {
    let (program, arguments) = split(command);
    if program.is_empty() {
        bail!("It did not say how");
    }
    rs_ui::shell::launch_with(&program, &arguments)?;
    Ok(())
}

fn uninstall(app: &App) -> Result<After> {
    if let Some(full) = app.id.strip_prefix("package|") {
        let remove = || -> windows::core::Result<String> {
            let work = PackageManager::new()?.RemovePackageAsync(&HSTRING::from(full))?;
            Ok(work.join()?.ErrorText()?.to_string_lossy())
        };
        let problem = rs_system::com::apart(remove).context("no thread")??;
        if !problem.is_empty() {
            bail!("{problem}");
        }
        return Ok(After::Go(Page::Installed.into()));
    }
    let (program, mut arguments) = split(&app.uninstall);
    if program.is_empty() {
        bail!("It did not say how it can be removed");
    }
    // "/I" would open the installer to change it.
    if program.to_ascii_lowercase().ends_with("msiexec.exe") {
        arguments = arguments.replacen("/I{", "/X{", 1).replacen("/i{", "/X{", 1);
    }
    rs_ui::shell::launch_with(&program, &arguments)?;
    Ok(After::Tell("The uninstaller has started. F5 reads the list again".into()))
}

fn uninstall_question(app: App) -> After {
    After::Confirm(Question {
        title: format!("Uninstall {}?", app.name),
        text: if app.id.starts_with("package|") {
            "The app and its data are removed.".into()
        } else {
            "This starts the uninstaller that came with it.".into()
        },
        yes: "Uninstall".into(),
        no: "Cancel".into(),
        on_yes: Arc::new(move |_| uninstall(&app)),
        on_no: None,
        seconds: None,
        danger: true,
    })
}

pub fn installed_rows() -> Vec<Row> {
    let apps = all();
    let mut rows = vec![
        Row::new('\u{E74C}', format!("{} apps", apps.len()))
            .about("Those of Windows itself are not in the list")
            .text(size_text(apps.iter().map(|app| u64::from(app.size) * 1024).sum())),
    ];
    for app in apps {
        let size = if app.size > 0 { size_text(u64::from(app.size) * 1024) } else { String::new() };
        let facts = [app.publisher.clone(), app.version.clone(), app.installed.clone(), size];
        let about: Vec<String> = facts.into_iter().filter(|fact| !fact.is_empty()).collect();
        rows.push(
            Row::new('\u{ECAA}', app.name.clone())
                .icon(app.icon.clone())
                .about(about.join("  ·  "))
                .go_to(Page::InstalledApp, &app.id),
        );
    }
    rows
}

pub fn app(id: &str) -> Sheet {
    let Some(app) = all().into_iter().find(|app| app.id == id) else {
        return vec![Row::new('\u{ECAA}', "This app is gone")].into();
    };
    let mut rows = vec![
        Row::new('\u{ECAA}', app.name.clone()).icon(app.icon.clone()).about(app.publisher.clone()),
    ];
    for (title, text) in [("Version", &app.version), ("Installed on", &app.installed)] {
        if !text.is_empty() {
            rows.push(Row::new('\u{E946}', title).text(text.clone()));
        }
    }
    if app.size > 0 {
        let size = size_text(u64::from(app.size) * 1024);
        rows.push(Row::new('\u{EDA2}', "Size").text(size));
    }
    if let Some(place) = app.place.clone() {
        let folder = place.clone();
        rows.push(
            Row::new('\u{E838}', "Folder")
                .about(place)
                .button("Open", move || super::system::open_folder(Path::new(&folder))),
        );
    }
    if let Some(command) = app.modify.clone() {
        rows.push(Row::new('\u{E70F}', "Change or repair").button("Change", move || {
            start(&command)?;
            Ok(After::Stay)
        }));
    }
    let title = app.name.clone();
    rows.push(
        Row::new('\u{E74D}', "Uninstall")
            .group("Remove")
            .button("Uninstall", move || Ok(uninstall_question(app.clone()))),
    );
    Sheet { rows, title: Some(title) }
}

// Default apps

/// What people open, with an ending or the name of a protocol.
const KINDS: [(&str, &str, &[&str]); 9] = [
    ("Web browser", "https", &["http", ".htm", ".html"]),
    ("Mail", "mailto", &[]),
    ("Pictures", ".jpg", &[".png", ".gif", ".bmp", ".webp", ".heic"]),
    ("Music", ".mp3", &[".flac", ".wav", ".m4a", ".ogg"]),
    ("Videos", ".mp4", &[".mkv", ".avi", ".mov", ".webm"]),
    ("PDF", ".pdf", &[]),
    ("Text", ".txt", &[".log", ".ini", ".md"]),
    ("Archives", ".zip", &[".7z", ".rar", ".tar", ".gz"]),
    ("Office", ".docx", &[".xlsx", ".pptx", ".csv"]),
];

fn association(kind: &str, what: ASSOCSTR) -> Option<String> {
    let mut buffer = [0u16; 512];
    let mut length = buffer.len() as u32;
    // SAFETY: the string outlives the call; the buffer comes with its length.
    unsafe {
        let out = Some(PWSTR(buffer.as_mut_ptr()));
        AssocQueryStringW(ASSOCF_NONE, what, &HSTRING::from(kind), None, out, &mut length)
            .ok()
            .ok()?;
    }
    let end = buffer.iter().position(|unit| *unit == 0)?;
    (end > 0).then(|| String::from_utf16_lossy(&buffer[..end]))
}

/// Windows lets only its own dialog change this.
fn choose_app(kind: &str) -> Result<()> {
    let protocol = !kind.starts_with('.');
    // The dialog wants a file. For an ending any will do.
    let file = std::env::temp_dir().join(format!("rs-example{kind}"));
    let name = if protocol {
        format!("{kind}://example.com")
    } else {
        if !file.exists() {
            std::fs::write(&file, b"")?;
        }
        file.display().to_string()
    };
    let (name, class) = (HSTRING::from(name), HSTRING::from(kind));
    let flags = if protocol { OAIF_URL_PROTOCOL } else { OAIF_REGISTER_EXT };
    let info = OPENASINFO {
        pcszFile: PCWSTR(name.as_ptr()),
        pcszClass: PCWSTR(class.as_ptr()),
        oaifInFlags: flags | OAIF_ALLOW_REGISTRATION,
    };
    // SAFETY: the structure and its strings outlive the call.
    unsafe { SHOpenWithDialog(None, &info)? };
    Ok(())
}

fn kind_row(title: &str, kind: &str) -> Row {
    let app = association(kind, ASSOCSTR_FRIENDLYAPPNAME);
    let program = association(kind, ASSOCSTR_EXECUTABLE).filter(|file| Path::new(file).is_file());
    let own = kind.to_owned();
    Row::new('\u{E8E5}', title)
        .icon(program)
        .about(app.unwrap_or_else(|| "Nobody yet".into()))
        .button("Change", move || {
            choose_app(&own)?;
            Ok(After::Reload)
        })
}

pub fn default_rows() -> Vec<Row> {
    let mut rows: Vec<Row> = KINDS.iter().map(|(title, kind, _)| kind_row(title, kind)).collect();
    if let Some(first) = rows.first_mut() {
        first.group = Some("Kinds");
    }
    rows.push(
        Row::new('\u{E721}', "Another file type")
            .group("Any type")
            .about("An ending such as .psd, or a link type such as tel")
            .ask("Enter", "File type or link type", ".psd", |text| {
                let kind = text.trim().to_lowercase();
                let name = kind.strip_prefix('.').unwrap_or(&kind);
                if name.is_empty()
                    || !name.chars().all(|sign| sign.is_alphanumeric() || sign == '-')
                {
                    bail!("Something like .psd or tel");
                }
                choose_app(&kind)?;
                Ok(After::Reload)
            }),
    );
    let program = rs_ui::shell::file_manager();
    if let Some(program) = program {
        rows.push(
            Row::new('\u{E8B7}', "Folders open in Files")
                .group("Folders")
                .about("Also those that other programs open")
                .switch(rs_files::defaults::is_ours(), move |on| {
                    Ok(rs_files::defaults::set_for(&program, on)?)
                }),
        );
    }
    let mut first = true;
    for (_, _, kinds) in KINDS {
        for kind in kinds {
            let row = kind_row(kind, kind);
            rows.push(if std::mem::take(&mut first) { row.group("By type") } else { row });
        }
    }
    rows
}

// Startup

pub fn startup_rows() -> Vec<Row> {
    let mut list = startup::list();
    list.sort_by_cached_key(|entry| entry.title().to_lowercase());
    let mut rows = Vec::new();
    for entry in list {
        let impact = match entry.impact {
            Some(Impact::High) => "High impact",
            Some(Impact::Medium) => "Medium impact",
            Some(Impact::Low) => "Low impact",
            Some(Impact::None) => "No impact",
            None => "",
        };
        let about = [entry.publisher.as_deref().unwrap_or(""), impact];
        let about: Vec<&str> = about.into_iter().filter(|text| !text.is_empty()).collect();
        let row = Row::new('\u{ECAA}', entry.title())
            .icon(entry.icon.clone().or(entry.program.clone()))
            .about(about.join("  ·  "));
        let row = if entry.shared { row.admin() } else { row };
        rows.push(row.switch(entry.enabled, move |on| {
            if entry.shared {
                let words = entry.switch_command(on).context("Windows keeps this one")?;
                return admin::ask(&[Task::Run(words)]);
            }
            Ok(entry.set_enabled(on)?)
        }));
    }
    if let Some(first) = rows.first_mut() {
        first.group = Some("When you sign in");
    }
    if rows.is_empty() {
        rows.push(Row::new('\u{E7B5}', "Nothing starts by itself"));
    }
    rows.push(
        Row::new('\u{E8B7}', "Startup folder")
            .group("More")
            .about("What is in it starts as well")
            .button("Open", || {
                let roaming = std::env::var("APPDATA")?;
                let folder = format!(r"{roaming}\Microsoft\Windows\Start Menu\Programs\Startup");
                super::system::open_folder(Path::new(&folder))
            }),
    );
    rows.push(
        Row::new('\u{E9D9}', "Task Manager")
            .about("Impact and start time")
            .open(&rs_ui::shell::task_manager(), ""),
    );
    rows
}

pub fn advanced_rows() -> Vec<Row> {
    const EXPLORER: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer";
    const SOURCES: [&str; 4] = ["Anywhere", "PreferStore", "Recommendations", "StoreOnly"];
    let now = Hive::Machine.text(EXPLORER, "AicEnabled").unwrap_or_else(|| "Anywhere".into());
    let at = SOURCES.iter().position(|source| *source == now);
    vec![
        Row::new('\u{E896}', "Where to get apps").admin().choice(
            names(&[
                "Anywhere",
                "Warn if not from the Store",
                "Tell me if the Store has one",
                "The Store only",
            ]),
            at,
            |index| Hive::Machine.set_text(EXPLORER, "AicEnabled", SOURCES[index]),
        ),
        Row::new('\u{E756}', "App execution aliases")
            .about("Commands that apps from the Store bring along")
            .go(Page::Aliases),
        Row::new('\u{E81C}', "Uninstall updates").go(Page::UpdateHistory),
        Row::new('\u{E74C}', "Programs and Features")
            .about("The list of Windows, also to repair or change")
            .open("appwiz.cpl", ""),
    ]
}

pub fn alias_rows() -> Vec<Row> {
    let folder = std::env::var("LOCALAPPDATA").unwrap_or_default() + r"\Microsoft\WindowsApps";
    let items = std::fs::read_dir(&folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = items
        .map(|item| item.file_name().to_string_lossy().into_owned())
        .filter(|name| name.to_lowercase().ends_with(".exe"))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    if names.is_empty() {
        return vec![Row::new('\u{E756}', "No app has brought a command along")];
    }
    names
        .into_iter()
        .map(|name| {
            let file = Path::new(&folder).join(&name);
            Row::new('\u{E756}', name.clone()).confirm(
                "Remove",
                &format!("Remove the command {name}?"),
                "The app itself stays. The command comes back when the app is installed again.",
                move || {
                    std::fs::remove_file(&file)?;
                    Ok(After::Reload)
                },
            )
        })
        .collect()
}

pub fn video_rows() -> Vec<Row> {
    const VIDEO: &str = r"Software\Microsoft\Windows\CurrentVersion\VideoSettings";
    vec![
        Flag::user(VIDEO, "EnableHDRForPlayback")
            .row(Row::new('\u{E7F7}', "Stream HDR videos").about("If the screen can show them")),
        Flag::user(VIDEO, "AllowLowResolution")
            .row(Row::new('\u{E896}', "Lower resolution to save bandwidth")),
        Flag::user(VIDEO, "EnableAutoEnhanceDuringPlayback").row(
            Row::new('\u{E7FA}', "Improve videos while they play")
                .about("Depends on the graphics card"),
        ),
        Row::new('\u{E7F4}', "Display").group("Related").go(Page::Display),
        Row::new('\u{E945}', "Power").go(Page::Power),
    ]
}

pub fn feature_rows() -> Vec<Row> {
    let list =
        wmi::list(r"ROOT\CIMV2", "Win32_OptionalFeature", &["Name", "Caption", "InstallState"], "");
    let mut features: Vec<(String, String, bool)> = list
        .into_iter()
        .map(|feature| {
            let title = feature["Caption"].trim();
            let title = if title.is_empty() { feature["Name"].clone() } else { title.to_owned() };
            (title, feature["Name"].clone(), feature["InstallState"] == "1")
        })
        .collect();
    features.sort_by_cached_key(|(title, ..)| title.to_lowercase());
    let mut rows = vec![
        Row::new('\u{E74C}', "The list of Windows")
            .group("Features")
            .open("OptionalFeatures.exe", ""),
    ];
    rows.extend(features.into_iter().map(|(title, name, on)| {
        Row::new('\u{E74C}', title).about(name.clone()).admin().switch(on, move |on| {
            let verb = if on { "/enable-feature" } else { "/disable-feature" };
            let feature = format!("/featurename:{name}");
            let mut words = vec!["dism.exe", "/online", verb, &feature, "/norestart", "/quiet"];
            if on {
                words.push("/all");
            }
            admin::ask(&[Task::run(&words)])
        })
    }));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_with_and_without_quotes() {
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(split(r#""C:\a b\u.exe" /S"#), pair(r"C:\a b\u.exe", "/S"));
        let split_up = pair(r"C:\Program Files\x\Unins.EXE", "/S");
        assert_eq!(split(r"C:\Program Files\x\Unins.EXE /S"), split_up);
        assert_eq!(split("MsiExec.exe /I{1-2}"), pair("MsiExec.exe", "/I{1-2}"));
    }

    #[test]
    fn icons_lose_their_number() {
        let windows = std::env::var("SystemRoot").unwrap();
        let file = format!(r"{windows}\explorer.exe");
        assert_eq!(icon_file(&format!("\"{file}\",-3")), Some(file.clone()));
        assert_eq!(icon_file(&file), Some(file));
        assert_eq!(icon_file(r"C:\nothing.exe,0"), None);
    }
}
