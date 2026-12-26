//! What the search shows: groups on the left, and everything about the chosen one on the right.

use super::*;
use crate::hits::{self, Hit, Scope};

const HEADING: f32 = 30.0;
const BEST: f32 = 76.0;
const ROW: f32 = 46.0;
/// How large the picture of the chosen one is.
const LARGE: f32 = 72.0;

/// What can be done with the chosen one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Deed {
    Open,
    Elevated,
    Folder,
    Pin,
    Taskbar,
    CopyPath,
    CopyResult,
}

/// Shortcuts on the first page of the search.
pub const QUICK: [(&str, &str, char, &str); 6] = [
    ("Display", "Resolution, scale, refresh rate", '\u{E7F4}', "ms-settings:display"),
    ("Sound", "Speakers, microphone, volume", '\u{E767}', "ms-settings:sound"),
    ("Network", "Wi-Fi, Ethernet, addresses", '\u{E774}', "ms-settings:network"),
    ("Personalization", "Wallpaper, colors, dark mode", '\u{E771}', "ms-settings:personalization"),
    ("Installed apps", "Uninstall programs", '\u{E74C}', "ms-settings:appsfeatures"),
    ("Taskbar", "Style, position, clock", '\u{E90E}', "ms-settings:taskbar"),
];

fn height_of(index: usize, hit: &Hit) -> f32 {
    if index == 0 && !matches!(hit, Hit::File(_)) { BEST } else { ROW }
}

/// A symbol for what has no picture of its own.
fn tool_glyph(launch: &str) -> Option<char> {
    let page = launch.strip_prefix("ms-settings:").or_else(|| launch.strip_suffix(".cpl"))?;
    Some(match page {
        "display" => '\u{E7F4}',
        "sound" | "mmsys" => '\u{E767}',
        "network" | "ncpa" | "inetcpl" => '\u{E774}',
        "personalization" => '\u{E771}',
        "appsfeatures" | "appwiz" => '\u{E74C}',
        "taskbar" => '\u{E90E}',
        "windowsupdate" | "winnyrust" => '\u{E895}',
        "dateandtime" | "timedate" => '\u{E823}',
        "powersleep" | "powercfg" => '\u{E945}',
        "mousetouchpad" | "main" => '\u{E962}',
        "bluetooth" => '\u{E702}',
        "privacy" | "firewall" => '\u{EA18}',
        "storagesense" => '\u{EDA2}',
        "about" | "sysdm" => '\u{E946}',
        "regionlanguage" | "intl" => '\u{F2B7}',
        _ => '\u{E713}',
    })
}

fn size_text(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["bytes", "KB", "MB", "GB"] {
        if value < 1000.0 || unit == "GB" {
            let digits = usize::from(unit != "bytes" && value < 10.0);
            return format!("{value:.digits$} {unit}");
        }
        value /= 1024.0;
    }
    String::new()
}

impl StartMenu {
    pub fn filter(&self) {
        let query = self.field.text();
        let usage = self.usage.borrow();
        let found = self.search.borrow_mut().find(&self.entries.borrow(), &query, |entry| {
            i64::from(usage.count(&entry.launch).min(12)) * 4
        });
        self.found.replace(found);
        // Those that still fit stay until the disk has answered.
        let lower = query.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        let wanted = words.iter().map(|word| word.len()).sum::<usize>() >= 2
            && !lower.starts_with('>')
            && matches!(self.scope.get(), Scope::All | Scope::Files);
        self.files.borrow_mut().retain(|file| {
            let name = file.name.to_lowercase();
            wanted && words.iter().all(|word| name.contains(word))
        });
        if let Some(searcher) = self.searcher.get() {
            searcher.search(if wanted { &lower } else { "" });
        }
        self.selected.set(None);
        self.resting.set(None);
        self.below.set(None);
        self.still.set(Some(rs_ui::monitor::cursor()));
        self.scroll.set(0.0);
        self.arrange();
    }

    /// Puts the groups together again, and keeps what is chosen.
    pub fn arrange(&self) {
        let chosen = self.selected.get().and_then(|_| self.chosen());
        let query = self.field.text();
        let (entries, found) = (self.entries.borrow(), self.found.borrow());
        let scope = self.scope.get();
        let rows = if query.trim().is_empty() {
            self.everything(scope, &entries)
        } else {
            hits::arrange(&query, scope, &entries, &found, &self.files.borrow())
        };
        if let Some(chosen) = chosen {
            self.selected.set(rows.iter().position(|(_, hit)| *hit == chosen));
        }
        self.rows.replace(rows);
    }

    /// A group without a search: all apps, all settings, or the files that were opened lately.
    fn everything(&self, scope: Scope, entries: &[Entry]) -> Vec<Row> {
        let listed = |wanted: &dyn Fn(&Entry) -> bool| {
            let mut fits: Vec<usize> =
                (0..entries.len()).filter(|&index| wanted(&entries[index])).collect();
            fits.sort_by_cached_key(|&index| entries[index].name.to_lowercase());
            fits.into_iter().map(Hit::Entry).collect::<Vec<_>>()
        };
        let (title, hits) = match scope {
            Scope::All => return Vec::new(),
            Scope::Apps => ("Apps", listed(&|entry| !entry.hidden)),
            Scope::Settings => ("Settings and tools", listed(&index::is_tool)),
            Scope::Files => {
                let recent = self.recent.borrow();
                ("Recent files", recent.iter().map(|recent| Hit::File(recent.found())).collect())
            }
        };
        let title = |index: usize| (index == 0).then_some(title);
        hits.into_iter().enumerate().map(|(index, hit)| (title(index), hit)).collect()
    }

    pub fn chosen(&self) -> Option<Hit> {
        let rows = self.rows.borrow();
        rows.get(self.selected.get().unwrap_or(0)).map(|(_, hit)| hit.clone())
    }

    pub fn set_scope(&self, scope: Scope) {
        self.scope.set(scope);
        self.filter();
    }

    /// Where each row starts, and the total height.
    pub fn result_positions(&self) -> (Vec<f32>, f32) {
        let mut y = 0.0;
        let rows = self.rows.borrow();
        let tops = rows.iter().enumerate().map(|(index, (title, hit))| {
            if title.is_some() {
                y += HEADING;
            }
            let top = y;
            y += height_of(index, hit);
            top
        });
        (tops.collect(), y)
    }

    pub fn result_height(&self, index: usize) -> f32 {
        self.rows.borrow().get(index).map_or(ROW, |(_, hit)| height_of(index, hit))
    }

    fn texts(&self, hit: &Hit) -> (String, String) {
        match hit {
            Hit::Entry(index) => {
                let entries = self.entries.borrow();
                let Some(entry) = entries.get(*index) else { return Default::default() };
                (entry.display_name().to_owned(), entry.caption().to_owned())
            }
            Hit::File(file) => {
                let folder = file.path.parent().map(|path| path.display().to_string());
                (file.name.clone(), folder.unwrap_or_default())
            }
            Hit::Sum(result) => (format!("= {result}"), self.field.text().trim().to_owned()),
            Hit::Run(command) => (command.clone(), "Run this command".into()),
            Hit::Web(query) => (query.clone(), "Search the web".into()),
        }
    }

    /// `size` is in points.
    fn draw_picture(&self, p: &mut Painter<'_, Id>, area: Rect, hit: &Hit, size: f32) {
        let big = size > PIN_ICON;
        let mut tool = None;
        let key = match hit {
            Hit::Entry(index) => {
                let entries = self.entries.borrow();
                let launch = entries.get(*index).map(|entry| entry.launch.clone());
                // Pages of the settings have no icon, and control panels only gears.
                tool = launch.as_deref().and_then(tool_glyph);
                launch.filter(|_| tool.is_none())
            }
            Hit::File(file) => Some(file.path.display().to_string()),
            _ => None,
        };
        let glyph = match hit {
            Hit::Entry(_) if let Some(glyph) = tool => glyph,
            Hit::Sum(_) => '\u{E8EF}',
            Hit::Web(_) => '\u{E774}',
            Hit::File(file) if file.is_dir => '\u{E8B7}',
            Hit::File(_) => '\u{E7C3}',
            _ => '\u{E756}',
        };
        let known = key.as_deref().and_then(|key| {
            // The small one does until the large one is there.
            let large = big.then(|| self.icon(&format!("big|{key}"))).flatten();
            large.or_else(|| self.icon(key))
        });
        match known {
            Some(image) => p.icon(area.middle(size, size), &image, 1.0),
            None if key.is_some() => p.glyph(area, glyph, size * 0.6, theme::faint()),
            None => {
                let place = area.middle(size, size);
                p.glyph(place, glyph, size * 0.7, theme::accent());
            }
        }
    }

    pub fn draw_scopes(&self, p: &mut Painter<'_, Id>) {
        let (field, _) = self.field_place(p.area());
        let mut x = field.x + 4.0;
        let active = self.scope.get();
        let widths = Scope::ALL.map(|(_, name)| p.text_width(name, theme::CAPTION_STRONG) + 30.0);
        let row = rect(x, field.bottom() + 12.0, 0.0, 30.0);
        for ((scope, name), width) in Scope::ALL.into_iter().zip(widths) {
            let chip = Rect { x, w: width, ..row };
            let on = p.spring(("scope", scope), f32::from(scope == active), Feel::SMOOTH);
            let on = on.clamp(0.0, 1.0);
            p.card(chip, 15.0);
            p.tinted_glass(chip, 15.0, theme::accent().alpha(0.9), on);
            p.button(chip, 15.0, Id::Scope(scope));
            let color = theme::text_on(theme::accent(), on);
            p.label(chip, name, theme::CAPTION_STRONG, color, Align::Center);
            x += width + 6.0;
        }
        let hint = rect(field.right() - 160.0, row.y, 154.0, row.h);
        p.label(hint, "Tab  next group", theme::SMALL, theme::faint(), Align::Right);
    }

    pub fn draw_results(&self, p: &mut Painter<'_, Id>) {
        let list = self.list(p.area());
        let body = self.body(p.area());
        let scroll = p.spring("results scroll", self.scroll.get(), Feel::SNAPPY);
        let rows = self.rows.borrow();
        if rows.is_empty() {
            let area = rect(MARGIN, body.y, body.w - 2.0 * MARGIN, body.h * 0.8);
            p.glyph(area.offset(0.0, -26.0), '\u{E721}', 34.0, theme::disabled());
            let empty = self.field.text().trim().is_empty();
            let text = if empty {
                "Files you open show up here"
            } else {
                "Nothing found. Try another group."
            };
            p.label(area.offset(0.0, 24.0), text, theme::BODY, theme::faint(), Align::Center);
            return;
        }
        let (tops, total) = self.result_positions();
        let selected = self.selected.get().unwrap_or(0).min(rows.len() - 1);
        let place = |index: usize| {
            let height = height_of(index, &rows[index].1);
            rect(list.x, list.y + tops[index], list.w - 10.0, height).inset(3.0, 1.5)
        };
        p.clipped(list, |p| {
            let mark = p.glide("result", place(selected)).offset(0.0, -scroll);
            p.glass(mark, 16.0, 1.0);
            p.fill(rect(mark.x + 5.0, mark.center().1 - 9.0, 3.0, 18.0), 1.5, theme::accent());
            for (index, (title, hit)) in rows.iter().enumerate() {
                let row = place(index).offset(0.0, -scroll);
                if row.bottom() < list.y || row.y - HEADING > list.bottom() {
                    continue;
                }
                if let Some(title) = title {
                    let head = rect(row.x + 12.0, row.y - HEADING, row.w, HEADING);
                    p.label(head, title, theme::CAPTION_STRONG, theme::muted(), Align::Left);
                }
                p.zone(row, Id::Result(index));
                let is_best = row.h > ROW;
                let (name, caption) = self.texts(hit);
                let new = p.spring_from(("found", &name, &caption), 0.0, 1.0, Feel::SMOOTH);
                let size = if is_best { PIN_ICON } else { 26.0 };
                let picture = rect(row.x + 14.0, row.y, size, row.h);
                self.draw_picture(p, picture, hit, size * (0.7 + 0.3 * new));
                let text = row.skip_left(size + 28.0).skip_right(10.0);
                let kind = if is_best { theme::SUBTITLE } else { theme::BODY };
                two_lines(p, text, &name, &caption, kind);
            }
        });
        p.scroll_bar(list.offset(6.0, 0.0), scroll, total, Id::ScrollBar);
        if let Some((_, hit)) = rows.get(selected) {
            let left = list.right() + 8.0;
            let pane = rect(left, body.y + 4.0, body.w - left - 20.0, body.h - 20.0);
            self.draw_details(p, pane, hit);
        }
    }

    fn deeds(&self, hit: &Hit) -> Vec<(Deed, char, &'static str)> {
        let open = (Deed::Open, '\u{E8A7}', "Open");
        match hit {
            Hit::Entry(index) => {
                let entries = self.entries.borrow();
                let Some(entry) = entries.get(*index) else { return Vec::new() };
                let mut deeds = vec![open];
                if entry.file().is_some() {
                    deeds.push((Deed::Elevated, '\u{E7EF}', "Run as administrator"));
                    deeds.push((Deed::Folder, '\u{E838}', "Open file location"));
                }
                let pinned = self.is_pinned(&entry.launch);
                deeds.push(if pinned {
                    (Deed::Pin, '\u{E77A}', "Unpin from Start")
                } else {
                    (Deed::Pin, '\u{E718}', "Pin to Start")
                });
                if entry.kind != Kind::Tool {
                    deeds.push((Deed::Taskbar, '\u{E90E}', "Pin to taskbar"));
                }
                deeds
            }
            Hit::File(_) => vec![
                open,
                (Deed::Folder, '\u{E838}', "Show in folder"),
                (Deed::CopyPath, '\u{E8C8}', "Copy path"),
            ],
            Hit::Sum(_) => vec![(Deed::CopyResult, '\u{E8C8}', "Copy result")],
            Hit::Run(_) => {
                vec![
                    (Deed::Open, '\u{E768}', "Run"),
                    (Deed::Elevated, '\u{E7EF}', "Run as administrator"),
                ]
            }
            Hit::Web(_) => vec![(Deed::Open, '\u{E774}', "Open in the browser")],
        }
    }

    fn draw_details(&self, p: &mut Painter<'_, Id>, pane: Rect, hit: &Hit) {
        p.well(pane, 22.0, 0.16);
        p.card(pane, 22.0);
        let (name, caption) = self.texts(hit);
        // Another one slides in.
        let new = p.spring_from(("details", &name, &caption), 0.0, 1.0, Feel::SMOOTH);
        let new = new.clamp(0.0, 1.0);
        p.faded(0.3 + 0.7 * new, |p| {
            let pane = pane.offset(0.0, 8.0 * (1.0 - new));
            let picture = rect(pane.x, pane.y + 18.0, pane.w, LARGE);
            self.draw_picture(p, picture, hit, LARGE * (0.85 + 0.15 * new));
            let text = rect(pane.x + 16.0, picture.bottom() + 10.0, pane.w - 32.0, 46.0);
            p.paragraph(text, &name, theme::SUBTITLE, theme::text(), Align::Center, 2);
            let below = match hit {
                Hit::File(file) if !file.is_dir => {
                    format!("{}  ·  {}", size_text(file.size), ago(file.modified))
                }
                Hit::File(file) => format!("Folder  ·  {}", ago(file.modified)),
                _ => caption.clone(),
            };
            let line = rect(text.x, text.bottom() + 2.0, text.w, 20.0);
            p.label(line, &below, theme::CAPTION, theme::muted(), Align::Center);
            let mut y = line.bottom() + 12.0;
            p.divider(pane.x + 16.0, y, pane.w - 32.0);
            y += 8.0;
            for (deed, glyph, label) in self.deeds(hit) {
                let row = rect(pane.x + 10.0, y, pane.w - 20.0, 36.0);
                if row.bottom() > pane.bottom() - 4.0 {
                    break;
                }
                p.button(row, 13.0, Id::Deed(deed));
                let mark = rect(row.x + 10.0, row.y, 20.0, row.h);
                p.glyph(mark, glyph, 14.0, theme::accent());
                p.label(row.skip_left(42.0), label, theme::BODY, theme::text(), Align::Left);
                y += 38.0;
            }
        });
    }

    /// The first page of the search window.
    pub fn draw_search_home(&self, p: &mut Painter<'_, Id>) {
        let body = self.body(p.area());
        let title = |p: &mut Painter<'_, Id>, x: f32, y: f32, text: &str| {
            p.label(rect(x, y, 260.0, 28.0), text, theme::STRONG, theme::text(), Align::Left);
        };
        title(p, MARGIN + 6.0, body.y, "Most used");
        let grid = self.list(p.area());
        self.draw_tiles(p, grid, 0.0);
        let top = grid.bottom() + 8.0;
        let half = (body.w - 2.0 * 18.0) / 2.0;
        self.draw_recent(p, rect(18.0, top, half, body.bottom() - top), 1);
        let right = 18.0 + half + 8.0;
        title(p, right + 14.0, top, "Quick settings");
        for (index, (name, about, glyph, _)) in QUICK.into_iter().enumerate() {
            let row = rect(right, top + 32.0 + index as f32 * RECENT, half - 8.0, RECENT);
            if row.bottom() > body.bottom() {
                break;
            }
            let row = row.inset(3.0, 1.0);
            p.button(row, 15.0, Id::Quick(index));
            let mark = rect(row.x + 10.0, row.y, 32.0, row.h).middle(32.0, 32.0);
            p.glyph(mark, glyph, 18.0, theme::accent());
            two_lines(p, row.skip_left(54.0).skip_right(8.0), name, about, theme::BODY);
        }
    }

    // Doing things.

    pub fn act(&self, deed: Deed) {
        let Some(hit) = self.chosen() else { return };
        let path = match &hit {
            Hit::Entry(index) => {
                self.entries.borrow().get(*index).map(|entry| entry.launch.clone())
            }
            Hit::File(file) => Some(file.path.display().to_string()),
            _ => None,
        };
        match (deed, hit, path) {
            (Deed::Open, hit, _) => self.open_hit(hit),
            (Deed::Elevated, Hit::Run(command), _) => self.start(Start::ElevatedLine(command)),
            (Deed::Elevated, _, Some(path)) => self.start(Start::Elevated(path)),
            (Deed::Folder, _, Some(path)) => self.start(Start::Folder(path)),
            (Deed::Pin, _, Some(path)) => self.toggle_pin(&path),
            (Deed::Taskbar, _, Some(path)) => {
                self.send(Request::PinToBar(path));
                self.close();
            }
            (Deed::CopyPath, _, Some(path)) => self.copy(&path),
            (Deed::CopyResult, Hit::Sum(result), _) => self.copy(&result),
            _ => {}
        }
    }

    fn copy(&self, text: &str) {
        if let Err(error) = rs_ui::clipboard::set_text(text) {
            tracing::warn!(%error, "could not copy");
        }
        self.close();
    }

    pub fn open_hit(&self, hit: Hit) {
        match hit {
            Hit::Entry(index) => {
                let entry = self.entries.borrow().get(index).cloned();
                if let Some(entry) = entry {
                    self.open_entry(entry);
                }
            }
            Hit::File(file) => self.start(Start::Open(file.path.display().to_string())),
            Hit::Sum(result) => self.copy(&result),
            Hit::Run(command) if self.field.text().trim_start().starts_with('>') => {
                self.start(Start::Console(command));
            }
            Hit::Run(command) if command.is_empty() => {}
            Hit::Run(command) => self.start(Start::Line(command)),
            Hit::Web(query) => self.start(Start::Open(hits::web_address(&query))),
        }
    }

    pub fn open_entry(&self, entry: Entry) {
        self.usage.borrow_mut().add(&entry.launch);
        if let Err(error) = self.usage.borrow().save() {
            tracing::warn!(%error, "could not count this");
        }
        self.start(Start::Open(self.what_to_start(entry)));
    }
}
