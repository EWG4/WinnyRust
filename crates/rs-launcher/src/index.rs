//! What can be started, and the cache that makes the launcher open at once.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

use rs_ui::programs::{self, PROGRAMS};
use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::Com::CoTaskMemFree,
        UI::Shell::{
            BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
            KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY,
            SIGDN_PARENTRELATIVEPARSING,
        },
    },
    core::{GUID, Interface, PWSTR},
};

/// Bump on any change to the types below.
const VERSION: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Kind {
    /// From the Start menu.
    App,
    /// A packaged app.
    Store,
    /// Part of Windows: control panels and consoles.
    Tool,
    /// A program in a `PATH` directory.
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    /// What `ShellExecuteExW` opens.
    pub launch: String,
    pub kind: Kind,
    /// Found by searching, but not shown in lists: administrative tools and leftovers.
    pub hidden: bool,
    /// Shows nothing without explorer.exe: UWP apps and settings pages.
    pub needs_explorer: bool,
    /// The program file of a packaged app. Without explorer.exe only this can be started.
    pub program: Option<String>,
}

impl Entry {
    /// Without the extra search words.
    pub fn display_name(&self) -> &str {
        self.name.split('|').next().unwrap_or_default()
    }

    /// What it is, in small print.
    pub fn caption(&self) -> &str {
        match self.kind {
            Kind::App => "App",
            Kind::Store => "Windows app",
            Kind::Tool if self.launch.starts_with("ms-settings:") => "Settings",
            Kind::Tool => "System tool",
            Kind::Command => &self.launch,
        }
    }

    /// The file behind it, if there is one to show in its folder.
    pub fn file(&self) -> Option<&str> {
        let is_file = matches!(self.kind, Kind::App | Kind::Command);
        (is_file && !self.launch.starts_with(programs::SCHEME)).then_some(self.launch.as_str())
    }
}

/// Name and what to start. The words after `|` can be searched for, but are not shown.
const TOOLS: [(&str, &str); 38] = [
    ("Windows Task Manager|taskmgr", "taskmgr.exe"),
    ("Control Panel|settings", "control.exe"),
    ("Network Connections|adapter wifi ethernet ncpa", "ncpa.cpl"),
    ("Sound Devices|audio speakers microphone mmsys", "mmsys.cpl"),
    ("Device Manager|drivers devmgmt", "devmgmt.msc"),
    ("Disk Management|partition diskmgmt", "diskmgmt.msc"),
    ("Services|services.msc", "services.msc"),
    ("Event Viewer|logs eventvwr", "eventvwr.msc"),
    ("Task Scheduler|taskschd", "taskschd.msc"),
    ("Registry Editor|regedit", "regedit.exe"),
    ("System Information|msinfo32", "msinfo32.exe"),
    ("System Properties|environment variables sysdm", "sysdm.cpl"),
    ("System Configuration|msconfig boot", "msconfig.exe"),
    ("Programs and Features|uninstall remove appwiz", "appwiz.cpl"),
    ("Power Options|sleep battery powercfg", "powercfg.cpl"),
    ("Date and Time|clock timedate", "timedate.cpl"),
    ("Region|language format intl", "intl.cpl"),
    ("Mouse Properties|pointer main.cpl", "main.cpl"),
    ("Windows Defender Firewall|firewall", "firewall.cpl"),
    ("Internet Options|proxy inetcpl", "inetcpl.cpl"),
    ("Display|settings resolution monitor screen scale hdr brightness", "ms-settings:display"),
    ("Sound|settings volume audio speakers microphone output", "ms-settings:sound"),
    ("Network and internet|settings wifi ethernet proxy dns", "ms-settings:network"),
    ("Bluetooth and devices|settings pair headphones printers", "ms-settings:bluetooth"),
    ("Personalization|settings wallpaper colors dark mode theme", "ms-settings:personalization"),
    ("Taskbar settings|clock tray icons position", "ms-settings:taskbar"),
    ("Installed apps|settings uninstall remove programs", "ms-settings:appsfeatures"),
    ("Time and language|settings zone keyboard clock region", "ms-settings:dateandtime"),
    ("Mouse and keyboard|settings pointer speed", "ms-settings:mousetouchpad"),
    ("Power and battery|settings sleep screen off plan", "ms-settings:powersleep"),
    ("Privacy and security|settings camera microphone location", "ms-settings:privacy"),
    ("About this PC|settings system specs memory processor", "ms-settings:about"),
    ("Storage|settings drives disk space free", "ms-settings:storagesense"),
    ("Windows Update|settings updates", "ms-settings:windowsupdate"),
    ("Check for WinnyRust updates|rs-shell version", "ms-settings:winnyrust"),
    ("Command Prompt|cmd console terminal", "cmd.exe"),
    ("Resource Monitor|resmon", "resmon.exe"),
    ("Snipping|screenshot capture", "ms-screenclip:"),
];

/// Folders in the Start menu whose contents only clutter a list of apps.
const LEGACY_FOLDERS: [&str; 6] = [
    "Administrative Tools",
    "Windows Administrative Tools",
    "Windows Accessories",
    "Accessories",
    "Accessibility",
    "Windows System",
];

#[derive(Serialize, Deserialize)]
struct Cache {
    version: u32,
    entries: Vec<Entry>,
}

fn cache_file() -> io::Result<PathBuf> {
    Ok(rs_ipc::paths::data_dir()?.join("cache").join("apps.bin"))
}

/// `None` if there is no usable cache. That is normal on the first start.
pub fn load() -> Option<Vec<Entry>> {
    let bytes = fs::read(cache_file().ok()?).ok()?;
    // Read by itself first: the rest of another version may not even decode.
    let (version, _) = postcard::take_from_bytes::<u32>(&bytes).ok()?;
    (version == VERSION)
        .then(|| postcard::from_bytes::<Cache>(&bytes).ok())
        .flatten()
        .map(|cache| cache.entries)
}

pub fn save(entries: Vec<Entry>) -> io::Result<()> {
    let file = cache_file()?;
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let bytes =
        postcard::to_stdvec(&Cache { version: VERSION, entries }).map_err(io::Error::other)?;
    // Renamed into place, so that a reader never sees half a file.
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, &file)
}

/// Reads everything from disk. Takes a moment; COM must be initialized.
pub fn scan() -> Vec<Entry> {
    let mut entries = Vec::new();
    for variable in ["APPDATA", "ProgramData"] {
        if let Some(root) = std::env::var_os(variable) {
            let menu = PathBuf::from(root).join(r"Microsoft\Windows\Start Menu\Programs");
            add_shortcuts(&menu, 0, &mut entries);
        }
    }
    entries.extend(tools());
    entries.extend(settings());
    let own = [
        ("Files", rs_ui::shell::file_manager()),
        ("Settings|preferences options control", rs_ui::shell::settings()),
        ("Task Manager|processes", Some(rs_ui::shell::task_manager())),
    ];
    entries.extend(own.into_iter().filter_map(|(name, launch)| {
        Some(Entry {
            name: name.into(),
            launch: launch?,
            kind: Kind::App,
            hidden: false,
            needs_explorer: false,
            program: None,
        })
    }));
    let own = rs_ui::shell::apps().is_some();
    if own {
        entries.extend(PROGRAMS.iter().map(|program| Entry {
            name: format!("{}|{}", program.name, program.words),
            launch: program.launch(),
            kind: Kind::App,
            hidden: false,
            needs_explorer: false,
            program: None,
        }));
    }
    // Newer versions of it hide from the list of apps, because they open with a picture.
    const PHOTOS: &str = r"shell:AppsFolder\Microsoft.Windows.Photos_8wekyb3d8bbwe!App";
    if rs_ui::shell::item(PHOTOS).is_ok() {
        entries.push(Entry {
            name: "Photos|pictures images viewer".into(),
            launch: PHOTOS.into(),
            kind: Kind::Store,
            hidden: false,
            needs_explorer: false,
            program: None,
        });
    }
    match store_apps() {
        // Ours take the place of those that show no window.
        Ok(apps) => entries.extend(apps.into_iter().filter(|app| {
            (rs_ui::shell::settings().is_none() || !app.launch.contains("immersivecontrolpanel"))
                && !(own && app.needs_explorer && programs::instead_of(&app.launch).is_some())
        })),
        Err(error) => tracing::warn!(%error, "could not list packaged apps"),
    }
    if let Some(path) = std::env::var_os("PATH") {
        for folder in std::env::split_paths(&path) {
            add_commands(&folder, &mut entries);
        }
    }
    tidy(entries)
}

/// Sorts, and keeps the first of several entries with the same name.
fn tidy(mut entries: Vec<Entry>) -> Vec<Entry> {
    // Ours have more words to be found by. They come before a program of Windows with the same name.
    entries.sort_by_cached_key(|entry| {
        let is_plain = entry.display_name().len() == entry.name.len();
        (entry.kind, entry.display_name().to_lowercase(), is_plain, entry.name.to_lowercase())
    });
    let mut seen = HashSet::new();
    entries.retain(|entry| {
        let group = if entry.kind == Kind::Command { 1 } else { 0 };
        // Rows of the settings can have the same name on two pages.
        let name = if entry.kind == Kind::App { entry.display_name() } else { &entry.name };
        seen.insert((group, name.to_lowercase()))
    });
    entries
}

/// One of the tools and pages above, not a single row of the settings.
pub fn is_tool(entry: &Entry) -> bool {
    TOOLS.iter().any(|(name, _)| *name == entry.name)
}

/// Every row of our settings, from the list that rs-settings writes.
fn settings() -> Vec<Entry> {
    let Some(program) = rs_ui::shell::settings() else { return Vec::new() };
    let file = rs_ipc::paths::data_dir().map(|folder| folder.join("cache").join("settings.txt"));
    match file.and_then(fs::read_to_string) {
        Ok(text) => parse_settings(&text),
        Err(_) => {
            // Ready for the next time.
            if let Err(error) = rs_ui::shell::launch_with(&program, "--index") {
                tracing::warn!(%error, "no list of settings");
            }
            Vec::new()
        }
    }
}

/// A page and one of its rows on each line, with a tab in between.
fn parse_settings(text: &str) -> Vec<Entry> {
    let entry = |line: &str| {
        let (page, row) = line.split_once('\t')?;
        let valid = !page.is_empty() && page.bytes().all(|byte| byte.is_ascii_alphanumeric());
        // A few rows are numbers or names that say nothing on their own.
        (valid && row.trim().len() > 3).then(|| Entry {
            name: format!("{}|settings {page}", row.trim().replace('|', " ")),
            launch: format!("ms-settings:{page}"),
            kind: Kind::Tool,
            hidden: true,
            needs_explorer: false,
            program: None,
        })
    };
    text.lines().filter_map(entry).collect()
}

fn tools() -> impl Iterator<Item = Entry> {
    TOOLS.iter().map(|(name, launch)| Entry {
        name: (*name).into(),
        launch: (*launch).into(),
        kind: Kind::Tool,
        hidden: true,
        // Settings pages open in our own program.
        needs_explorer: launch.starts_with("ms-")
            && !(launch.starts_with("ms-settings:") && rs_ui::shell::settings().is_some()),
        program: None,
    })
}

/// A Start menu entry nobody looks for in a list of apps.
fn is_clutter(path: &Path) -> bool {
    let legacy = path.components().any(|part| {
        LEGACY_FOLDERS.iter().any(|folder| part.as_os_str().eq_ignore_ascii_case(folder))
    });
    let name = path.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
    let is_link = has_extension(path, &["url"]);
    legacy
        || is_link
        || ["uninstall", "readme", "release notes", "documentation", "website", "help", "license"]
            .iter()
            .any(|word| name.contains(word))
}

fn add_shortcuts(folder: &Path, depth: usize, entries: &mut Vec<Entry>) {
    // Links to folders could otherwise lead in circles.
    const MAX_DEPTH: usize = 8;
    let Ok(items) = fs::read_dir(folder) else { return };
    for item in items.flatten() {
        let path = item.path();
        if path.is_dir() {
            if depth < MAX_DEPTH {
                add_shortcuts(&path, depth + 1, entries);
            }
        } else if has_extension(&path, &["lnk", "url", "appref-ms"]) {
            add(&path, Kind::App, entries);
        }
    }
}

fn add_commands(folder: &Path, entries: &mut Vec<Entry>) {
    // An empty entry in PATH means the current directory, which is nobody's intention here.
    if !folder.is_absolute() {
        return;
    }
    let Ok(items) = fs::read_dir(folder) else { return };
    for item in items.flatten() {
        let path = item.path();
        if has_extension(&path, &["exe"]) {
            add(&path, Kind::Command, entries);
        }
    }
}

fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    path.extension().is_some_and(|kind| wanted.iter().any(|want| kind.eq_ignore_ascii_case(want)))
}

fn add(path: &Path, kind: Kind, entries: &mut Vec<Entry>) {
    if let (Some(name), Some(launch)) = (path.file_stem(), path.to_str()) {
        let name = name.to_string_lossy().into_owned();
        let hidden = kind == Kind::Command || is_clutter(path);
        entries.push(Entry {
            name,
            launch: launch.to_owned(),
            kind,
            hidden,
            needs_explorer: false,
            program: None,
        });
    }
}

fn store_apps() -> windows::core::Result<Vec<Entry>> {
    let mut apps = Vec::new();
    // SAFETY: COM is initialized on this thread, and every out-pointer is valid for its call.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut item = [None];
            // Ends with S_FALSE and no item.
            if items.Next(&mut item, None).is_err() {
                break;
            }
            let [Some(item)] = item else { break };
            let (Ok(id), Ok(name)) = (
                display_name(&item, SIGDN_PARENTRELATIVEPARSING),
                display_name(&item, SIGDN_NORMALDISPLAY),
            ) else {
                continue;
            };
            // Only packaged apps have an id with "!". The others are Start menu shortcuts.
            if id.contains('!') {
                let program = if is_uwp(&item) { None } else { program_of(&item, &id) };
                let launch = format!(r"shell:AppsFolder\{id}");
                apps.push(Entry {
                    name,
                    launch,
                    kind: Kind::Store,
                    hidden: false,
                    needs_explorer: program.is_none(),
                    program,
                });
            }
        }
    }
    Ok(apps)
}

/// Packaged apps are either UWP apps, whose windows explorer.exe provides, or ordinary programs.
fn is_uwp(item: &IShellItem) -> bool {
    /// `PKEY_AppUserModel_HostEnvironment`
    const HOST: PROPERTYKEY =
        PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 14 };
    const UWP: u32 = 1;
    // SAFETY: the interface is alive and the key is a constant.
    item.cast::<IShellItem2>().and_then(|item| unsafe { item.GetUInt32(&HOST) }) == Ok(UWP)
}

/// Looks up the program file of a packaged app in its manifest.
fn program_of(item: &IShellItem, id: &str) -> Option<String> {
    /// `PKEY_AppUserModel_PackageInstallPath`
    const FOLDER: PROPERTYKEY =
        PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 15 };
    // SAFETY: the interface is alive. The string is copied, then released.
    let folder = unsafe {
        let text = item.cast::<IShellItem2>().ok()?.GetString(&FOLDER).ok()?;
        let folder = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        PathBuf::from(folder)
    };
    let manifest = fs::read_to_string(folder.join("AppxManifest.xml")).ok()?;
    let (_, name) = id.split_once('!')?;
    let program = folder.join(executable(&manifest, name)?);
    program.is_file().then(|| program.display().to_string())
}

/// The `Executable` of `<Application Id="name" ...>`.
fn executable(manifest: &str, name: &str) -> Option<String> {
    let attribute = |tag: &str, name: &str| {
        let (_, rest) = tag.split_once(&format!(" {name}=\""))?;
        Some(rest.split_once('"')?.0.to_owned())
    };
    manifest
        .split("<Application ")
        .skip(1)
        .filter_map(|text| text.split('>').next())
        .map(|tag| format!(" {}", tag.split_whitespace().collect::<Vec<_>>().join(" ")))
        .find(|tag| attribute(tag, "Id").is_some_and(|id| id == name))
        .and_then(|tag| attribute(&tag, "Executable"))
}

fn display_name(item: &IShellItem, kind: SIGDN) -> windows::core::Result<String> {
    // SAFETY: the string is copied, then released as GetDisplayName requires.
    unsafe {
        let text: PWSTR = item.GetDisplayName(kind)?;
        let name = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Ok(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_of_the_settings_can_be_found() {
        let list = parse_settings("Display\tNight light\nbad\nX y\tNo page\nSound\tab\n");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].display_name(), "Night light");
        assert_eq!(list[0].launch, "ms-settings:Display");
    }

    fn entry(name: &str, kind: Kind) -> Entry {
        Entry {
            name: name.into(),
            launch: format!("{name}-{kind:?}"),
            kind,
            hidden: false,
            needs_explorer: false,
            program: None,
        }
    }

    #[test]
    fn duplicates_go_but_commands_stay_apart() {
        let entries = tidy(vec![
            entry("notepad", Kind::Command),
            entry("Notepad", Kind::Store),
            entry("Notepad", Kind::App),
            entry("Notepad", Kind::Command),
        ]);
        let kinds: Vec<Kind> = entries.iter().map(|entry| entry.kind).collect();
        assert_eq!(kinds, [Kind::App, Kind::Command]);
    }

    #[test]
    fn old_tools_do_not_clutter_the_list() {
        let menu = r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs";
        for (path, clutter) in [
            (r"Administrative Tools\dfrgui.lnk", true),
            (r"Accessories\Character Map.lnk", true),
            (r"Steam\Uninstall Steam.lnk", true),
            (r"Steam\Steam.lnk", false),
            ("Discord.lnk", false),
        ] {
            assert_eq!(is_clutter(&Path::new(menu).join(path)), clutter, "{path}");
        }
    }

    #[test]
    fn program_files_of_packages() {
        let manifest = r#"<Applications><Application Id="Other" Executable="a.exe"/>
            <Application Executable="Notepad\Notepad.exe"
                Id="App" EntryPoint="Windows.FullTrustApplication"><x Id="App"/></Application>"#;
        assert_eq!(executable(manifest, "App").as_deref(), Some(r"Notepad\Notepad.exe"));
        assert_eq!(executable(manifest, "Other").as_deref(), Some("a.exe"));
        assert_eq!(executable(manifest, "None"), None);
    }

    #[test]
    fn a_cache_of_another_version_is_ignored() {
        let bytes =
            postcard::to_stdvec(&Cache { version: VERSION, entries: vec![entry("a", Kind::App)] })
                .unwrap();
        let (version, _) = postcard::take_from_bytes::<u32>(&bytes).unwrap();
        assert_eq!(version, VERSION, "the version must come first");
    }
}
