//! Which apps are on the first page.

use rs_ipc::config::{self, Config};
use rs_ui::programs;

use crate::index::{Entry, Kind};

pub const PER_PAGE: usize = 18;

/// Most wanted first. The start of an app's name decides.
const FAVORITES: [&str; 39] = [
    "files",
    "brave",
    "google chrome",
    "firefox",
    "microsoft edge",
    "opera",
    "vivaldi",
    "terminal",
    "windows terminal",
    "discord",
    "steam",
    "telegram",
    "whatsapp",
    "spotify",
    "visual studio code",
    "cursor",
    "claude",
    "epic games launcher",
    "riot client",
    "valorant",
    "ea ",
    "battle.net",
    "obs studio",
    "vlc",
    "word",
    "excel",
    "powerpoint",
    "outlook",
    "microsoft teams",
    "photos",
    "notepad++",
    "notepad",
    "calculator",
    "settings",
    "camera",
    "paint",
    "7-zip",
    "winrar",
    "oracle virtualbox",
];

/// Not worth a place that nobody asked for.
const DULL: [&str; 9] = [
    "administrative tools",
    "command prompt",
    "control panel",
    "file explorer",
    "run",
    "task manager",
    "windows tools",
    "windows powershell",
    "windows powershell ise",
];

/// What the user pinned, or a selection from what is installed.
pub fn current(config: &Config, entries: &[Entry]) -> Vec<String> {
    match &config.launcher.pinned {
        Some(pins) => pins.iter().filter_map(|pin| programs::successor(pin)).collect(),
        None => suggest(entries),
    }
}

fn suggest(entries: &[Entry]) -> Vec<String> {
    let apps: Vec<(String, &Entry)> = entries
        .iter()
        .filter(|entry| !entry.hidden && matches!(entry.kind, Kind::App | Kind::Store))
        .map(|entry| (entry.name.to_lowercase(), entry))
        .collect();
    let mut pins: Vec<String> = Vec::new();
    for favorite in FAVORITES {
        let best = apps
            .iter()
            .filter(|(name, _)| name.starts_with(favorite))
            .min_by_key(|(name, _)| name.len());
        if let Some((_, entry)) = best
            && !pins.contains(&entry.launch)
        {
            pins.push(entry.launch.clone());
        }
    }
    // Shortcuts are programs the user installed. Packaged apps are mostly part of Windows.
    let wanted = |(name, entry): &&(String, &Entry)| {
        entry.kind == Kind::App && !DULL.contains(&name.as_str()) && !name.contains("(x86)")
    };
    for (_, entry) in apps.iter().filter(wanted) {
        if !pins.contains(&entry.launch) {
            pins.push(entry.launch.clone());
        }
    }
    pins.truncate(PER_PAGE);
    pins
}

pub fn save(section: &str, pins: &[String]) {
    if let Err(error) = config::set(section, "pinned", config::list(pins.iter().cloned())) {
        tracing::warn!(%error, "could not save the pinned apps");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_come_first_and_clutter_never() {
        let entry = |name: &str, kind, hidden| Entry {
            name: name.into(),
            launch: name.into(),
            kind,
            hidden,
            needs_explorer: false,
            program: None,
        };
        let entries = [
            entry("A tool", Kind::App, false),
            entry("Discord", Kind::App, false),
            entry("Uninstall Discord", Kind::App, true),
            entry("Get Help", Kind::Store, false),
            entry("Steam Support Center", Kind::App, false),
            entry("Steam", Kind::App, false),
            entry("cmd", Kind::Command, true),
        ];
        let pins = suggest(&entries);
        assert_eq!(pins, ["Discord", "Steam", "A tool", "Steam Support Center"]);
    }
}
