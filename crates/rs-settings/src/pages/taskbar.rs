use rs_ipc::config::{self, Config};

use super::{Hive, names, system::ADVANCED};
use crate::{
    model::{After, Page, Row},
    sys,
};

const HEIGHTS: [u32; 4] = [40, 48, 56, 64];

fn flag(row: Row, on: bool, key: &'static str) -> Row {
    row.switch(on, move |on| sys::set_own("bar", key, on))
}

pub fn rows() -> Vec<Row> {
    let bar = Config::load().unwrap_or_default().bar;
    let style = usize::from(bar.style == config::BarStyle::Full);
    let edge = config::Edge::ALL.iter().position(|edge| *edge == bar.edge);
    let height = HEIGHTS.iter().position(|height| *height == bar.height);
    vec![
        Row::new('\u{E90E}', "Style")
            .group("Look")
            .about("Islands, or one bar from side to side")
            .choice(names(&["Floating", "Full width"]), Some(style), |index| {
                sys::set_own("bar", "style", ["floating", "full"][index])
            }),
        Row::new('\u{E8AB}', "Position").about("At any side of the screen").choice(
            names(&["Bottom", "Top", "Left", "Right"]),
            edge,
            |index| sys::set_own("bar", "edge", config::Edge::ALL[index].as_str()),
        ),
        Row::new('\u{E740}', "Height").choice(
            names(&["Small", "Normal", "Large", "Very large"]),
            height,
            |index| sys::set_own("bar", "height", i64::from(HEIGHTS[index])),
        ),
        {
            let left = Hive::User.number(ADVANCED, "TaskbarAl") == Some(0);
            Row::new('\u{E8E3}', "Alignment").choice(
                names(&["Center", "Left"]),
                Some(usize::from(left)),
                |index| {
                    Hive::User.set_number(ADVANCED, "TaskbarAl", u32::from(index == 0))?;
                    sys::reload_shell();
                    Ok(())
                },
            )
        },
        flag(
            Row::new('\u{E921}', "Hide by itself")
                .about("Comes back when the pointer touches the edge of the screen"),
            bar.autohide,
            "autohide",
        ),
        flag(
            Row::new('\u{E7F4}', "On every screen").about("Or only on the main one"),
            bar.all_monitors,
            "all_monitors",
        ),
        flag(
            Row::new('\u{E721}', "Search button").group("What it shows"),
            bar.show_search,
            "show_search",
        ),
        flag(
            Row::new('\u{E9F9}', "Widgets").about("A board with weather, tasks and news"),
            bar.show_widgets,
            "show_widgets",
        ),
        flag(
            Row::new('\u{F246}', "Spaces").about(
                "Open all programs of a task in their places. The button next to Start, or Win+Y",
            ),
            bar.spaces,
            "spaces",
        ),
        flag(Row::new('\u{E823}', "Seconds in the clock"), bar.show_seconds, "show_seconds"),
        flag(Row::new('\u{EA8F}', "Notification bell"), bar.show_bell, "show_bell"),
        flag(
            Row::new('\u{E7BA}', "Flashing").about("Programs that want attention light up"),
            bar.show_flashing,
            "show_flashing",
        ),
        Row::new('\u{E767}', "Volume indicator").about("While the volume keys are pressed").choice(
            names(&["Next to the taskbar", "Top middle", "Top left"]),
            Some(bar.indicator as usize),
            |index| sys::set_own("bar", "indicator", ["bar", "top", "corner"][index]),
        ),
        flag(
            Row::new('\u{E9D9}', "Processor and memory").about("Measured every two seconds"),
            bar.telemetry,
            "telemetry",
        ),
        Row::new('\u{E70E}', "Icons beside the clock")
            .about(match bar.tray_shown.len() {
                0 => {
                    "All are behind the arrow. Drag one to the taskbar to keep it there".to_owned()
                }
                _ => format!("On the taskbar: {}", bar.tray_shown.join(", ")),
            })
            .button("Hide all", || {
                sys::set_own("bar", "tray_shown", config::list(Vec::new()))?;
                Ok(After::Reload)
            }),
        Row::new('\u{E823}', "Date & time").group("Related").go(Page::DateTime),
        Row::new('\u{EA8F}', "Notifications").go(Page::Notifications),
        Row::new('\u{E8FC}', "Start").go(Page::Start),
    ]
}

const FOLDERS: [(&str, &str, char); 8] = [
    ("settings", "Settings", '\u{E713}'),
    ("files", "Files", '\u{E8B7}'),
    ("documents", "Documents", '\u{E8A5}'),
    ("downloads", "Downloads", '\u{E896}'),
    ("music", "Music", '\u{E8D6}'),
    ("pictures", "Pictures", '\u{E8B9}'),
    ("videos", "Videos", '\u{E714}'),
    ("home", "Personal folder", '\u{E77B}'),
];

pub fn start_rows() -> Vec<Row> {
    let start = Config::load().unwrap_or_default().launcher;
    let mut rows = vec![
        Row::new('\u{E81C}', "Recent files")
            .group("What it shows")
            .about("Files that were opened lately, on the first page and in the search")
            .switch(start.show_recent, |on| sys::set_own("launcher", "show_recent", on)),
        Row::new('\u{E718}', "Pinned apps")
            .about(match &start.pinned {
                Some(pinned) => format!("{} apps", pinned.len()),
                None => "Chosen from your programs".into(),
            })
            .confirm(
                "Start over",
                "Choose the pinned apps again?",
                "Start fills with the programs it thinks you want.",
                || {
                    config::remove("launcher", "pinned")?;
                    sys::reload_shell();
                    Ok(After::Reload)
                },
            ),
    ];
    for (index, (key, title, glyph)) in FOLDERS.into_iter().enumerate() {
        let on = start.folders.iter().any(|folder| folder == key);
        let mut row = Row::new(glyph, title).switch(on, move |on| {
            let mut folders = Config::load()?.launcher.folders;
            folders.retain(|folder| folder != key);
            if on {
                folders.push(key.to_owned());
            }
            // Always in the same order.
            folders.sort_by_key(|folder| FOLDERS.iter().position(|(name, ..)| name == folder));
            sys::set_own("launcher", "folders", config::list(folders))
        });
        if index == 0 {
            row = row.group("Next to the power buttons");
        }
        rows.push(row);
    }
    rows
}
