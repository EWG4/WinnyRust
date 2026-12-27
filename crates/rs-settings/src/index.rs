//! What can be found: the names of all pages, and of the rows on them.
//!
//! The list is kept in a file that the Start menu reads as well: page and row, one pair a line.

use std::{io, path::PathBuf};

use crate::{
    model::{Control, PAGES, Page},
    pages,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub page: Page,
    /// The title of a row, or `None` for the page itself.
    pub row: Option<String>,
}

/// Rows from here on are contents, such as programs or fonts, and not settings.
const MOST_ROWS: usize = 40;

fn file() -> io::Result<PathBuf> {
    Ok(rs_ipc::paths::data_dir()?.join("cache").join("settings.txt"))
}

fn names() -> impl Iterator<Item = Hit> {
    let all = PAGES.iter().filter(|about| !about.needs_item());
    all.map(|about| Hit { page: about.page, row: None })
}

/// Only names until the pages have been read once.
pub fn load() -> Vec<Hit> {
    let text = file().and_then(std::fs::read_to_string).unwrap_or_default();
    let rows = text.lines().filter_map(|line| {
        let (page, row) = line.split_once('\t')?;
        let about = PAGES.iter().find(|about| format!("{:?}", about.page) == page)?;
        // The names of the pages are there for others.
        (row != about.title).then(|| Hit { page: about.page, row: Some(row.to_owned()) })
    });
    names().chain(rows).collect()
}

/// Reads every page. Takes some seconds.
pub fn build() -> Vec<Hit> {
    let mut hits: Vec<Hit> = names().collect();
    // Lists of what is installed say nothing about settings.
    let is_list = |page: Page| {
        matches!(
            page,
            Page::Features
                | Page::KnownWifi
                | Page::Fonts
                | Page::Installed
                | Page::Startup
                | Page::Aliases
                | Page::Mixer
                | Page::UpdateHistory
                | Page::OptionalUpdates
        )
    };
    for about in PAGES.iter().filter(|about| !about.needs_item() && !is_list(about.page)) {
        let rows = pages::build(&about.page.into()).rows;
        for row in rows.into_iter().take(MOST_ROWS) {
            // A row that only leads to a page says the same as the page.
            let leads = match &row.control {
                Control::Go(place) => place.page.about().title == row.title,
                Control::None => true,
                _ => false,
            };
            if !leads {
                hits.push(Hit { page: about.page, row: Some(row.title) });
            }
        }
    }
    hits
}

pub fn save(hits: &[Hit]) -> io::Result<()> {
    // Tests must not change what the user has.
    if cfg!(test) {
        return Ok(());
    }
    let mut text = String::new();
    for hit in hits {
        let row = hit.row.as_deref().unwrap_or(hit.page.about().title);
        text += &format!("{:?}\t{}\n", hit.page, row.replace(['\t', '\n'], " "));
    }
    let file = file()?;
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, &file)
}

/// What people call a setting that has another name here. Such as in Windows.
fn other_words(row: &str) -> &'static str {
    const WORDS: [(&str, &str); 16] = [
        ("Hide by itself", "auto-hide autohide automatically hiding"),
        ("Alignment", "left center middle icons behaviors"),
        ("Style", "floating full width islands dock"),
        ("Position", "top bottom left right side move"),
        ("Height", "size bigger smaller"),
        ("On every screen", "all displays monitors second"),
        ("Icons beside the clock", "tray system corner overflow hidden"),
        ("Processor and memory", "cpu ram load"),
        ("Start with Windows", "autostart startup boot shell sign in run"),
        ("Get updates by itself", "automatic update"),
        ("Minimizing windows", "animation movement effects flow shrink"),
        ("Sizes of folders", "folder size"),
        ("Other programs in the menu", "winrar 7-zip 7zip context right click extract"),
        ("Info when pointing at a file", "hover tooltip"),
        ("Open by itself", "screen saver idle"),
        ("Solar system", "off disable 3d"),
    ];
    WORDS.iter().find(|(name, _)| *name == row).map_or("", |(_, words)| words)
}

/// Every word has to be in the title or among the words of the page. Best first.
pub fn search(index: &[Hit], text: &str) -> Vec<Hit> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u32, &Hit)> = index
        .iter()
        .filter_map(|hit| {
            let about = hit.page.about();
            let title = hit.row.as_deref().unwrap_or(about.title).to_lowercase();
            let all = match &hit.row {
                None => format!("{title} {}", about.words),
                Some(row) => {
                    format!("{title} {} {}", about.title.to_lowercase(), other_words(row))
                }
            };
            if !text.split_whitespace().all(|word| all.contains(word)) {
                return None;
            }
            let place = if title == text {
                0
            } else if title.starts_with(&text) {
                1
            } else if title.contains(&text) {
                2
            } else {
                4
            };
            // A page before its rows.
            Some((place * 2 + u32::from(hit.row.is_some()), hit))
        })
        .collect();
    found.sort_by_key(|(place, _)| *place);
    found.into_iter().map(|(_, hit)| hit.clone()).take(80).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_before_other_words() {
        let row = |page, row: &str| Hit { page, row: Some(row.into()) };
        let page = |page| Hit { page, row: None };
        let index = [
            row(Page::Display, "Refresh rate"),
            page(Page::AdvancedDisplay),
            page(Page::Display),
            row(Page::Power, "Turn the screen off after"),
        ];
        let found = search(&index, "display");
        assert_eq!(found[0], page(Page::Display));
        assert_eq!(found[1], page(Page::AdvancedDisplay));
        assert_eq!(search(&index, "screen off"), [row(Page::Power, "Turn the screen off after")]);
        // The words of a page count less than the title of a row.
        let found = search(&index, "refresh");
        assert_eq!(found, [row(Page::Display, "Refresh rate"), page(Page::AdvancedDisplay)]);
        assert!(search(&index, " ").is_empty());
        // Under the name it has in Windows.
        let index = [row(Page::Taskbar, "Hide by itself"), row(Page::Files, "Previews")];
        assert_eq!(search(&index, "auto-hide taskbar"), [row(Page::Taskbar, "Hide by itself")]);
    }
}
