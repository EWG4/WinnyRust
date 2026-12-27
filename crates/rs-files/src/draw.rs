//! How the window looks.

use std::{path::Path, sync::atomic::Ordering::Relaxed};

use rs_ui::{
    frame,
    geometry::{Color, Rect, rect},
    image::Icon,
    motion::Feel,
    painter::{Align, Painter},
    theme,
};

use crate::{
    entry::{Column, Entry, date_text, size_text},
    peek::Page,
    places::{self, Location},
    state::Mode,
    tab::Tab,
    ui::{Files, Focus, HomeList, Id, Side},
};

pub const TITLE_BAR: f32 = 42.0;
pub const TOOLBAR: f32 = 48.0;
pub const COMMANDS: f32 = 44.0;
pub const STATUS: f32 = 28.0;
pub const SIDEBAR: f32 = 212.0;
pub const DETAILS: f32 = 270.0;
pub const HEADER: f32 = 32.0;
const TAB_WIDTH: f32 = 220.0;
const SEARCH_WIDTH: f32 = 240.0;

/// Where everything is for one window size.
pub struct Layout {
    pub area: Rect,
    pub sidebar: Rect,
    /// The files, without the column headings.
    pub list: Rect,
    pub header: Option<Rect>,
    pub details: Option<Rect>,
    pub address: Rect,
    pub search: Rect,
}

impl Files {
    pub fn layout(&self, area: Rect) -> Layout {
        let top = TITLE_BAR + TOOLBAR + COMMANDS;
        let height = (area.h - top - STATUS).max(0.0);
        // Narrow windows show the files and leave out the rest.
        let sidebar = if area.w < 640.0 { 0.0 } else { SIDEBAR };
        let details = self.details.get() && area.w > 900.0;
        let right = if details { DETAILS } else { 0.0 };
        let mut list = rect(sidebar, top, area.w - sidebar - right - 8.0, height);
        let is_home = self.with_tab(|tab| tab.location.is_overview());
        let header = (self.mode.get() == Mode::Details && !is_home).then(|| {
            let header = Rect { h: HEADER, ..list };
            list.y += HEADER;
            list.h = (list.h - HEADER).max(0.0);
            header
        });
        let toolbar = rect(156.0, TITLE_BAR + 7.0, area.w - 156.0 - 12.0, 34.0);
        let search_width = SEARCH_WIDTH.min(toolbar.w * 0.4);
        Layout {
            area,
            sidebar: rect(0.0, top, sidebar, height),
            list,
            header,
            details: details.then(|| rect(area.w - DETAILS - 8.0, top, DETAILS, height)),
            address: Rect { w: toolbar.w - search_width - 10.0, ..toolbar },
            search: rect(toolbar.right() - search_width, toolbar.y, search_width, toolbar.h),
        }
    }

    pub fn draw_window(&self, p: &mut Painter<'_, Id>) {
        let layout = self.layout(p.area());
        let top = layout.sidebar.y;
        let height = layout.area.h - STATUS - top;
        p.background_with(layout.sidebar.w.to_bits(), |p| {
            if layout.sidebar.w > 0.0 {
                p.card(rect(8.0, top, layout.sidebar.w - 14.0, height), 18.0);
            }
            let left = layout.sidebar.right();
            let sheet = rect(left, top, layout.area.w - left - 8.0, height);
            p.well(sheet, 18.0, 0.22);
            p.glass(sheet, 18.0, 0.32);
        });
        self.draw_title_bar(p);
        self.draw_toolbar(p, &layout);
        self.draw_commands(p, &layout);
        if layout.sidebar.w > 0.0 {
            self.draw_sidebar(p, layout.sidebar);
        }
        self.with_tab(|tab| {
            // A new folder rises into place.
            let new = p.spring_from(("enter", tab.location.address()), 0.0, 1.0, Feel::SMOOTH);
            p.faded(0.2 + 0.8 * new.clamp(0.0, 1.0), |p| match tab.location {
                Location::Home | Location::Computer => self.draw_home(p, tab, layout.list),
                _ => self.draw_list(p, tab, &layout),
            });
        });
        if let Some(details) = layout.details {
            self.draw_details(p, details);
        }
        self.draw_status(p, &layout);
        self.draw_transfers(p, &layout);
        self.draw_tip(p);
    }

    fn draw_title_bar(&self, p: &mut Painter<'_, Id>) {
        let area = p.area();
        let mut taken = frame::draw_controls(p, self.maximized.get(), Id::Control).to_vec();
        let right = area.w - frame::BUTTONS;

        let tabs = self.tabs.borrow();
        let active = self.active.get();
        let room = (right - 60.0 - 8.0).max(60.0);
        let width = (room / tabs.len().max(1) as f32).min(TAB_WIDTH);
        self.tab_width.set(width);
        let front = rect(8.0 + active as f32 * width, 7.0, width - 4.0, TITLE_BAR - 11.0);
        let front = p.glide("tab", front);
        p.glass(front, 15.0, if self.torn.borrow().is_some() { 0.25 } else { 1.0 });
        for (index, tab) in tabs.iter().enumerate() {
            let place = rect(8.0 + index as f32 * width, 7.0, width - 4.0, TITLE_BAR - 11.0);
            let touch = p.button(place, 15.0, Id::Tab(index));
            taken.push(place);
            if index == active && self.torn.borrow().is_some() {
                continue; // It hangs on the pointer.
            }
            let icon = rect(place.x + 10.0, place.y, 16.0, place.h).middle(16.0, 16.0);
            self.place_icon(p, icon, &tab.location);
            let close = rect(place.right() - 28.0, place.y + 4.5, 22.0, 22.0);
            let hot = p.zone(close, Id::CloseTab(index));
            if (touch.hovered || hot.hovered || index == active) && width > 90.0 {
                if hot.hovered {
                    p.glass(close, 11.0, 1.0);
                }
                p.glyph(close, '\u{E8BB}', 8.0, theme::muted());
            }
            let text = place.skip_left(34.0).skip_right(32.0);
            let color = if index == active { theme::text() } else { theme::muted() };
            p.label(text, &tab.location.title(), theme::CAPTION, color, Align::Left);
        }
        let plus = rect(8.0 + tabs.len() as f32 * width + 2.0, 10.0, 28.0, 28.0);
        p.button(plus, 14.0, Id::NewTab);
        p.glyph(plus, '\u{E710}', 11.0, theme::text());
        taken.push(plus);
        self.title_zones.replace(taken);
    }

    fn draw_toolbar(&self, p: &mut Painter<'_, Id>, layout: &Layout) {
        let (can_back, can_forward, can_up) = self.with_tab(|tab| {
            (!tab.back.is_empty(), !tab.forward.is_empty(), tab.location.parent().is_some())
        });
        let buttons = [
            (Id::Back, '\u{E72B}', can_back),
            (Id::Forward, '\u{E72A}', can_forward),
            (Id::Up, '\u{E74A}', can_up),
            (Id::Refresh, '\u{E72C}', true),
        ];
        for (index, (id, glyph, enabled)) in buttons.into_iter().enumerate() {
            let button = rect(8.0 + index as f32 * 36.0, layout.address.y, 34.0, 34.0);
            if enabled {
                p.button(button, 17.0, id);
            }
            let color = if enabled { theme::text() } else { theme::disabled() };
            p.glyph(button, glyph, 14.0, color);
        }

        let address = layout.address;
        let editing = self.focus.get() == Focus::Address;
        p.zone(address, Id::Address);
        self.box_around(p, address, editing);
        if editing {
            self.address.draw(p, address.inset(12.0, 0.0), theme::BODY, "Path", true);
        } else {
            self.draw_crumbs(p, address);
        }

        let search = layout.search;
        let searching = self.focus.get() == Focus::Search;
        p.zone(search, Id::Search);
        self.box_around(p, search, searching);
        let hint = self.with_tab(|tab| match &tab.location {
            Location::Search { root, .. } => format!("Search {}", places::folder_name(root)),
            location => format!("Search {}", location.title()),
        });
        let text = search.skip_left(12.0).skip_right(34.0);
        self.search.draw(p, text, theme::BODY, &hint, searching);
        let button = rect(search.right() - 32.0, search.y + 3.0, 28.0, 28.0);
        if self.search.is_empty() {
            p.glyph(button, '\u{E721}', 13.0, theme::muted());
        } else {
            p.button(button, 14.0, Id::ClearSearch);
            p.glyph(button, '\u{E894}', 11.0, theme::muted());
        }
    }

    fn box_around(&self, p: &mut Painter<'_, Id>, area: Rect, focused: bool) {
        p.well(area, area.h / 2.0, if focused { 0.26 } else { 0.12 });
        p.glass(area, area.h / 2.0, 0.6);
        if focused {
            p.stroke(area, area.h / 2.0, theme::accent());
        }
    }

    fn draw_crumbs(&self, p: &mut Painter<'_, Id>, area: Rect) {
        let crumbs = self.with_tab(|tab| tab.location.crumbs());
        let widths: Vec<f32> = crumbs
            .iter()
            .map(|(name, _)| (p.text_width(name, theme::BODY) + 14.0).min(220.0))
            .collect();
        // The end of a long path matters most.
        let room = area.w - 16.0;
        let mut first = 0;
        while first + 1 < crumbs.len()
            && widths[first..].iter().map(|width| width + 16.0).sum::<f32>() > room
        {
            first += 1;
        }
        let mut x = area.x + 6.0;
        for (index, (name, _)) in crumbs.iter().enumerate().skip(first) {
            let width = widths[index].min(area.right() - 6.0 - x);
            let crumb = rect(x, area.y + 3.0, width, area.h - 6.0);
            p.button(crumb, 13.0, Id::Crumb(index));
            p.label(crumb.inset(5.0, 0.0), name, theme::BODY, theme::text(), Align::Center);
            x += width;
            if index + 1 < crumbs.len() {
                let arrow = rect(x - 2.0, area.y + 5.0, 20.0, area.h - 10.0);
                p.button(arrow, 11.0, Id::Chevron(index));
                p.glyph(arrow, '\u{E76C}', 8.0, theme::faint());
                x += 16.0;
            }
        }
    }

    fn draw_commands(&self, p: &mut Painter<'_, Id>, layout: &Layout) {
        let y = TITLE_BAR + TOOLBAR;
        let (count, location) = self.with_tab(|tab| (tab.selected.len(), tab.location.clone()));
        let in_folder = location.folder().is_some();
        let in_bin = location == Location::RecycleBin;
        let is_shell = matches!(location, Location::Shell { .. });
        let is_search = matches!(location, Location::Search { .. });
        let mut x = 10.0;
        let mut put = |p: &mut Painter<'_, Id>, id: Id, glyph: char, text: &str, enabled: bool| {
            let label = if text.is_empty() { 0.0 } else { p.text_width(text, theme::BODY) + 10.0 };
            let button = rect(x, y + 4.0, 36.0 + label, 34.0);
            if enabled {
                p.button(button, 17.0, id);
            }
            let color = if enabled { theme::text() } else { theme::disabled() };
            p.glyph(rect(x, button.y, 36.0, button.h), glyph, 15.0, color);
            p.label(button.skip_left(33.0), text, theme::BODY, color, Align::Left);
            x = button.right() + 2.0;
        };
        if in_bin {
            put(p, Id::EmptyBin, '\u{E74D}', "Empty Recycle Bin", !self.is_empty());
            put(p, Id::Restore, '\u{E7A7}', "Restore", count > 0);
        } else {
            put(p, Id::New, '\u{E710}', "New", in_folder);
            put(p, Id::Cut, '\u{E8C6}', "", count > 0 && !is_shell);
            put(p, Id::Copy, '\u{E8C8}', "", count > 0);
            put(p, Id::Paste, '\u{E77F}', "", in_folder && self.can_paste());
            put(p, Id::Rename, '\u{E8AC}', "", count > 0 && !is_shell);
            put(p, Id::Delete, '\u{E74D}', "", count > 0 && !is_shell);
        }
        if !location.is_overview() {
            put(p, Id::Sort, '\u{E8CB}', "Sort", true);
            put(p, Id::View, '\u{E8A9}', "View", true);
            if is_search {
                put(p, Id::Filter, '\u{E71C}', "Filter", true);
            }
        }
        put(p, Id::More, '\u{E712}', "", true);
        let details = rect(layout.area.w - 104.0, y + 4.0, 94.0, 34.0);
        if details.x > x {
            let color = if self.details.get() { theme::accent() } else { theme::text() };
            let color = p.plain(details, Id::Details, color);
            let icon = rect(details.x, details.y, 34.0, details.h);
            p.glyph(icon, '\u{E8A0}', 14.0, color);
            p.label(details.skip_left(32.0), "Details", theme::BODY, color, Align::Left);
        }
    }

    fn draw_sidebar(&self, p: &mut Painter<'_, Id>, area: Rect) {
        let current = self.with_tab(|tab| tab.location.clone());
        let target = self.drop_target.borrow().clone();
        let scroll = self.sidebar_scroll.get();
        let mut y = area.y + 8.0 - scroll;
        // One drop of glass flows to the chosen place.
        let mut top = y;
        let rows = self.sidebar();
        let place = rows.iter().find_map(|row| {
            let here = top;
            top += row.height();
            (row.location() == Some(&current)).then_some(here)
        });
        let shown = p.spring("has place", f32::from(place.is_some()), Feel::SMOOTH);
        if let Some(here) = place {
            self.sidebar_mark.set(here);
        }
        let mark = rect(area.x + 14.0, self.sidebar_mark.get(), area.w - 26.0, 34.0);
        let mark = p.glide("place", mark);
        p.clipped(area, |p| {
            p.glass(mark, 15.0, shown.clamp(0.0, 1.0));
            for (index, side) in rows.into_iter().enumerate() {
                let row = rect(area.x + 14.0, y, area.w - 26.0, 34.0);
                y += side.height();
                let (location, name) = match side {
                    Side::Line => {
                        p.divider(area.x + 16.0, row.y + 5.0, area.w - 32.0);
                        continue;
                    }
                    Side::File(entry) => {
                        p.button(row, 15.0, Id::Place(index));
                        self.mark(p, row, 15.0, Id::Place(index));
                        let icon = rect(row.x + 12.0, row.y, 18.0, row.h).middle(18.0, 18.0);
                        if let Some(image) = self.entry_icon(&entry, 48, false) {
                            p.icon(icon, &image, 1.0);
                        }
                        let text = row.skip_left(40.0).skip_right(8.0);
                        let name = entry.display_name(self.show_extensions.get());
                        p.label(text, name, theme::BODY, theme::text(), Align::Left);
                        continue;
                    }
                    Side::Place(location, name) => (location, name),
                };
                p.button(row, 15.0, Id::Place(index));
                self.mark(p, row, 15.0, Id::Place(index));
                if location.folder().is_some() && location.folder() == target.as_deref() {
                    p.stroke(row, 15.0, theme::accent());
                }
                let icon = rect(row.x + 12.0, row.y, 18.0, row.h).middle(18.0, 18.0);
                self.place_icon(p, icon, &location);
                let mut text = row.skip_left(40.0).skip_right(8.0);
                let drive = location.folder().and_then(|path| {
                    self.drives.borrow().iter().find(|drive| drive.path == path).cloned()
                });
                if let Some(drive) = drive.filter(|drive| drive.total > 0) {
                    // A thin gauge below the name.
                    let gauge = rect(text.x, row.bottom() - 8.0, text.w - 6.0, 3.0);
                    p.fill(gauge, 1.5, theme::line());
                    let used = 1.0 - drive.free as f32 / drive.total as f32;
                    let color = if used > 0.9 { theme::attention() } else { theme::accent() };
                    p.fill(Rect { w: gauge.w * used, ..gauge }, 1.5, color);
                    text.h -= 6.0;
                }
                p.label(text, &name, theme::BODY, theme::text(), Align::Left);
            }
        });
        self.sidebar_height.set(y + scroll - area.y + 8.0);
    }

    /// It was clicked once.
    fn mark(&self, p: &mut Painter<'_, Id>, area: Rect, radius: f32, id: Id) {
        if self.marked.get() == Some(id) {
            p.fill(area, radius, theme::accent().alpha(0.16));
            p.stroke(area, radius, theme::accent().alpha(0.6));
        }
    }

    fn place_icon(&self, p: &mut Painter<'_, Id>, area: Rect, location: &Location) {
        match location {
            Location::Home => p.glyph(area, '\u{E80F}', area.w, theme::accent()),
            Location::Computer => p.glyph(area, '\u{E7F4}', area.w, theme::accent()),
            Location::RecycleBin => p.glyph(area, '\u{E74D}', area.w, theme::muted()),
            Location::Search { .. } => p.glyph(area, '\u{E721}', area.w, theme::muted()),
            Location::Shell { name, .. } => {
                let key = format!("place|{name}");
                match self.icon(&key, Path::new(name), 48, false) {
                    Some(icon) => p.icon(area, &icon, 1.0),
                    None => p.glyph(area, '\u{E8B7}', area.w, theme::muted()),
                }
            }
            Location::Folder(path) if self.is_downloads(path) => {
                p.glyph(area, places::DOWNLOAD, area.w, theme::accent());
            }
            Location::Folder(path) => {
                // Drives and usual folders have icons of their own.
                if let Some(icon) = self.icon(&format!("place|{}", path.display()), path, 48, false)
                {
                    p.icon(area, &icon, 1.0);
                }
            }
        }
    }

    fn draw_home(&self, p: &mut Painter<'_, Id>, tab: &Tab, area: Rect) {
        let target = self.drop_target.borrow().clone();
        let scroll = p.spring("home scroll", tab.scroll, Feel::SNAPPY);
        p.clipped(area, |p| {
            let mut y = area.y + 14.0 - scroll;
            let inner = area.inset(20.0, 0.0);
            let columns = (inner.w / 230.0).floor().max(1.0);
            let width = inner.w / columns;
            let heading = |p: &mut Painter<'_, Id>, y: f32, text: &str| {
                let area = rect(inner.x + 4.0, y, inner.w, 32.0);
                p.label(area, text, theme::SUBTITLE, theme::text(), Align::Left);
            };
            // This PC has only the drives.
            let is_home = tab.location == Location::Home;
            if is_home {
                heading(p, y, "Quick access");
                y += 42.0;
            }
            let folders = if is_home { self.quick() } else { Vec::new() };
            for (index, (place, stays)) in folders.iter().enumerate() {
                let (column, row) = (index as f32 % columns, (index as f32 / columns).floor());
                let card =
                    rect(inner.x + column * width, y + row * 72.0, width, 72.0).inset(4.0, 4.0);
                p.card(card, 18.0);
                p.button(card, 18.0, Id::Usual(index));
                self.mark(p, card, 18.0, Id::Usual(index));
                if target.as_ref() == Some(&place.path) {
                    p.stroke(card, 18.0, theme::accent());
                }
                let icon = rect(card.x + 14.0, card.y, 36.0, card.h).middle(36.0, 36.0);
                self.place_icon(p, icon, &Location::Folder(place.path.clone()));
                if *stays {
                    let pin = rect(card.right() - 30.0, card.y, 20.0, card.h);
                    p.glyph(pin, '\u{E718}', 11.0, theme::faint());
                }
                let text = card.skip_left(62.0).skip_right(if *stays { 32.0 } else { 8.0 });
                p.label(text, &place.name, theme::STRONG, theme::text(), Align::Left);
            }
            if is_home {
                y += (folders.len() as f32 / columns).ceil() * 72.0 + 16.0;
                y += self.draw_known(p, inner, y) + 16.0;
            }
            heading(p, y, "Drives");
            y += 42.0;
            let drives = self.drives.borrow();
            for (index, drive) in drives.iter().enumerate() {
                let (column, row) = (index as f32 % columns, (index as f32 / columns).floor());
                let card =
                    rect(inner.x + column * width, y + row * 92.0, width, 92.0).inset(4.0, 4.0);
                p.card(card, 18.0);
                p.button(card, 18.0, Id::Drive(index));
                self.mark(p, card, 18.0, Id::Drive(index));
                if target.as_ref() == Some(&drive.path) {
                    p.stroke(card, 18.0, theme::accent());
                }
                let icon = rect(card.x + 14.0, card.y, 36.0, card.h).middle(36.0, 36.0);
                self.place_icon(p, icon, &Location::Folder(drive.path.clone()));
                let text = card.skip_left(62.0).skip_right(14.0);
                let line = |y: f32, h: f32| Rect { y: card.y + y, h, ..text };
                p.label(line(12.0, 20.0), &drive.name, theme::STRONG, theme::text(), Align::Left);
                if drive.total > 0 {
                    let gauge = rect(text.x, card.y + 40.0, text.w, 6.0);
                    p.fill(gauge, 3.0, theme::line());
                    let used = 1.0 - drive.free as f32 / drive.total as f32;
                    let color = if used > 0.9 { theme::attention() } else { theme::accent() };
                    p.fill(Rect { w: (gauge.w * used).max(6.0), ..gauge }, 3.0, color);
                    let free =
                        format!("{} free of {}", size_text(drive.free), size_text(drive.total));
                    p.label(line(52.0, 18.0), &free, theme::CAPTION, theme::muted(), Align::Left);
                }
            }
            y += (drives.len() as f32 / columns).ceil() * 92.0 + 16.0;
            let devices = self.devices.borrow();
            if !devices.is_empty() {
                heading(p, y, "Devices");
                y += 42.0;
            }
            for (index, device) in devices.iter().enumerate() {
                let (column, row) = (index as f32 % columns, (index as f32 / columns).floor());
                let card =
                    rect(inner.x + column * width, y + row * 72.0, width, 72.0).inset(4.0, 4.0);
                p.card(card, 18.0);
                p.button(card, 18.0, Id::Device(index));
                self.mark(p, card, 18.0, Id::Device(index));
                let icon = rect(card.x + 14.0, card.y, 36.0, card.h).middle(36.0, 36.0);
                self.place_icon(p, icon, &device.location());
                let text = card.skip_left(62.0).skip_right(14.0);
                p.label(text, &device.title, theme::STRONG, theme::text(), Align::Left);
            }
            y += (devices.len() as f32 / columns).ceil() * 72.0;
            self.content_height.set(y + scroll - area.y);
        });
        p.scroll_bar(area, scroll, self.content_height.get(), Id::ScrollBar);
    }

    /// Recent files, favorites and what is shared. Returns how high it is.
    fn draw_known(&self, p: &mut Painter<'_, Id>, area: Rect, top: f32) -> f32 {
        const LISTS: [(HomeList, char, &str, &str); 3] = [
            (HomeList::Recent, '\u{E823}', "Recent", "Files you open show up here"),
            (
                HomeList::Favorites,
                '\u{E734}',
                "Favorites",
                "Click the star of a file, or right-click it and choose Add to Favorites",
            ),
            (
                HomeList::Shared,
                '\u{E902}',
                "Shared",
                "Folders this computer shares, and files opened from other computers, show up here",
            ),
        ];
        let current = self.home_list.get();
        let mut x = area.x + 4.0;
        let mut nothing = "";
        let chips = LISTS.map(|(list, glyph, name, empty)| {
            let chip = rect(x, top, p.text_width(name, theme::BODY) + 50.0, 34.0);
            x = chip.right() + 6.0;
            if list == current {
                nothing = empty;
            }
            (list, glyph, name, chip)
        });
        for (list, glyph, name, chip) in chips {
            let color = if list == current { theme::accent() } else { theme::muted() };
            let color = p.plain(chip, Id::HomeList(list), color);
            p.glyph(rect(chip.x + 8.0, chip.y, 24.0, chip.h), glyph, 14.0, color);
            p.label(chip.skip_left(36.0), name, theme::BODY, color, Align::Left);
        }
        let mut y = top + 44.0;
        let rows = self.home_rows();
        if rows.is_empty() {
            let text = rect(area.x + 12.0, y, area.w - 24.0, 40.0);
            p.label(text, nothing, theme::BODY, theme::faint(), Align::Left);
            return 88.0;
        }
        // Where it is comes second, if there is room.
        let wide = area.w > 560.0;
        for (index, entry) in rows.iter().enumerate() {
            let row = rect(area.x + 4.0, y, area.w - 8.0, 36.0);
            y += 37.0;
            p.button(row, 13.0, Id::Known(index));
            self.mark(p, row, 13.0, Id::Known(index));
            let icon = rect(row.x + 12.0, row.y, 22.0, row.h).middle(20.0, 20.0);
            if entry.is_dir {
                self.place_icon(p, icon, &Location::Folder(entry.path.clone()));
            } else if let Some(image) = self.entry_icon(entry, 48, false) {
                p.icon(icon, &image, 1.0);
            }
            let mut end = row.right() - 44.0;
            if !entry.is_dir {
                let star = rect(row.right() - 40.0, row.y, 32.0, row.h).middle(30.0, 30.0);
                p.button(star, 15.0, Id::Star(index));
                let (glyph, color) = if self.is_favorite(&entry.path) {
                    ('\u{E735}', theme::attention())
                } else {
                    ('\u{E734}', theme::faint())
                };
                p.glyph(star, glyph, 13.0, color);
            }
            if entry.modified > 0 {
                let date = rect(end - 150.0, row.y, 146.0, row.h);
                let text = date_text(entry.modified);
                p.label(date, &text, theme::CAPTION, theme::faint(), Align::Right);
                end = date.x;
            }
            let start = row.x + 46.0;
            let name = entry.display_name(self.show_extensions.get());
            let room = if wide { (end - start) * 0.5 } else { end - start };
            let text = rect(start, row.y, room - 10.0, row.h);
            p.label(text, name, theme::BODY, theme::text(), Align::Left);
            if wide && let Some(origin) = &entry.origin {
                let text = rect(start + room, row.y, room - 10.0, row.h);
                p.label(text, origin, theme::CAPTION, theme::faint(), Align::Left);
            }
        }
        y - top
    }

    /// Left edge and width of each column. The name takes what the others leave.
    pub fn columns(&self, area: Rect) -> Vec<(Column, f32, f32)> {
        const NAME: f32 = 180.0;
        let mut others = self.saved.borrow().columns.clone();
        // A narrow window leaves out columns from the least important one.
        for column in [Column::Created, Column::Kind, Column::Modified, Column::Size] {
            let sum: f32 = others.iter().map(|(_, width)| width).sum();
            if area.w - 30.0 - sum < NAME {
                others.retain(|(known, _)| *known != column);
            }
        }
        let sum: f32 = others.iter().map(|(_, width)| width).sum();
        let mut x = area.x + 12.0;
        let mut columns = Vec::with_capacity(others.len() + 1);
        let name = (Column::Name, (area.w - 30.0 - sum).max(NAME));
        for (column, width) in std::iter::once(name).chain(others) {
            columns.push((column, x, width));
            x += width;
        }
        columns
    }

    fn draw_list(&self, p: &mut Painter<'_, Id>, tab: &Tab, layout: &Layout) {
        let list = layout.list;
        p.zone(list, Id::Blank);
        if let Some(header) = layout.header {
            for (column, x, width) in self.columns(header) {
                let cell = rect(x - 6.0, header.y + 2.0, width - 2.0, header.h - 4.0);
                p.button(cell, 12.0, Id::Column(column));
                if column != Column::Name {
                    let edge = rect(cell.x - 5.0, cell.y, 10.0, cell.h);
                    let touch = p.zone(edge, Id::Edge(column));
                    let color = if touch.hovered { theme::muted() } else { theme::line() };
                    p.fill(rect(cell.x - 1.0, cell.y + 6.0, 1.0, cell.h - 12.0), 0.0, color);
                }
                let title = match (column, &tab.location) {
                    (Column::Name, _) => "Name",
                    (Column::Modified, Location::RecycleBin) => "Date deleted",
                    (Column::Modified, _) => "Date modified",
                    (Column::Created, _) => "Date created",
                    (Column::Kind, Location::RecycleBin) => "Original location",
                    (Column::Kind, Location::Search { .. }) => "Folder",
                    (Column::Kind, _) => "Type",
                    (Column::Size, _) => "Size",
                };
                let text = cell.inset(6.0, 0.0);
                let align = if column == Column::Size { Align::Right } else { Align::Left };
                let taken = p.label(text, title, theme::CAPTION, theme::muted(), align);
                let order = self.order.get();
                if order.by == column {
                    let x = if align == Align::Left { text.x + taken + 2.0 } else { text.x - 2.0 };
                    let glyph = if order.descending { '\u{E70D}' } else { '\u{E70E}' };
                    p.glyph(rect(x, cell.y, 14.0, cell.h), glyph, 7.0, theme::muted());
                }
            }
            p.divider(header.x, header.bottom() - 1.0, header.w);
        }
        if tab.entries.is_empty() {
            let text = match (&tab.problem, tab.loading) {
                (Some(problem), _) => problem.as_str(),
                (_, true) => "",
                (_, _) if matches!(tab.location, Location::Search { .. }) => "Nothing found",
                _ => "This folder is empty",
            };
            let place = Rect { h: list.h.min(160.0), ..list };
            p.label(place, text, theme::BODY, theme::faint(), Align::Center);
        }
        let cut = self.cut.borrow();
        let target = self.drop_target.borrow().clone();
        let scroll = p.spring(("scroll", tab.location.address()), tab.scroll, Feel::SNAPPY);
        let grid = self.grid(tab, list);
        p.clipped(list, |p| {
            for (place, (_, title)) in grid.headings(scroll).zip(&tab.headings) {
                if place.bottom() < list.y || place.y > list.bottom() {
                    continue;
                }
                let used = p.label(place, title, theme::STRONG, theme::accent(), Align::Left);
                let line = place.x + used + 12.0;
                p.divider(line, place.center().1, (place.right() - line).max(0.0));
            }
            for index in grid.visible(scroll) {
                let Some(entry) = tab.entries.get(index) else { break };
                let place = grid.item(index, scroll);
                let touch = p.zone(place, Id::Item(index));
                let selected = tab.selected.contains(&index);
                let body = place.inset(1.0, 1.0);
                let path = &entry.path;
                let light = p.spring(("hover", path), f32::from(touch.hovered), Feel::SNAPPY);
                let chosen = p.spring(("chosen", path), f32::from(selected), Feel::SNAPPY);
                p.glass(body, 12.0, light * 0.8 * (1.0 - chosen).max(0.0));
                p.tinted_glass(body, 12.0, theme::accent().alpha(0.34), chosen);
                if tab.focus == Some(index) && self.focus.get() == Focus::List && selected {
                    p.stroke(body, 12.0, theme::accent().alpha(0.5));
                }
                if entry.is_dir && target.as_ref() == Some(&entry.path) {
                    p.stroke(body, 12.0, theme::accent());
                }
                let opacity = if entry.hidden || cut.contains(&entry.path) { 0.45 } else { 1.0 };
                match self.mode.get() {
                    Mode::Details => self.draw_row(p, tab, entry, body, list, opacity),
                    Mode::List => self.draw_line(p, entry, body, opacity),
                    Mode::Tiles => self.draw_tile(p, entry, body, opacity),
                    _ => self.draw_cell(p, entry, body, opacity),
                }
            }
            if let Some((from, to)) = self.marquee.get() {
                let area = marquee_rect(from, to).offset(0.0, -scroll);
                p.fill(area, 2.0, theme::accent().alpha(0.18));
                p.stroke(area, 2.0, theme::accent().alpha(0.8));
            }
        });
        p.scroll_bar(list, scroll, grid.height(), Id::ScrollBar);
    }

    fn draw_row(
        &self,
        p: &mut Painter<'_, Id>,
        tab: &Tab,
        entry: &Entry,
        row: Rect,
        list: Rect,
        opacity: f32,
    ) {
        let text = theme::text().alpha(opacity);
        let muted = theme::muted().alpha(0.7 * opacity);
        for (column, x, width) in self.columns(list) {
            let cell = rect(x, row.y, (width - 14.0).max(0.0), row.h);
            match column {
                Column::Name => {
                    let icon = rect(x, row.y, 20.0, row.h).middle(20.0, 20.0);
                    if let Some(image) = self.entry_icon(entry, 48, false) {
                        p.icon(icon, &image, opacity);
                    }
                    self.draw_name(p, entry, cell.skip_left(30.0), text, Align::Left, 1);
                }
                Column::Modified | Column::Created => {
                    let created = column == Column::Created;
                    let date = date_text(if created { entry.created } else { entry.modified });
                    p.label(cell, &date, theme::CAPTION, muted, Align::Left);
                }
                Column::Kind => {
                    let kind = match (&entry.origin, &tab.location) {
                        (Some(origin), _) => origin.clone(),
                        _ => self.kind(entry),
                    };
                    p.label(cell, &kind, theme::CAPTION, muted, Align::Left);
                }
                Column::Size if !entry.is_dir && !(entry.is_shell && entry.size == 0) => {
                    let size = size_text(entry.size);
                    p.label(cell, &size, theme::CAPTION, muted, Align::Right);
                }
                Column::Size => {
                    if let Some(size) = self.folder_size(entry) {
                        p.label(cell, &size_text(size), theme::CAPTION, muted, Align::Right);
                    }
                }
            }
        }
    }

    /// Only a small icon and the name.
    fn draw_line(&self, p: &mut Painter<'_, Id>, entry: &Entry, row: Rect, opacity: f32) {
        let icon = rect(row.x + 8.0, row.y, 18.0, row.h).middle(18.0, 18.0);
        if let Some(image) = self.entry_icon(entry, 48, false) {
            p.icon(icon, &image, opacity);
        }
        let text = row.skip_left(34.0).skip_right(6.0);
        self.draw_name(p, entry, text, theme::text().alpha(opacity), Align::Left, 1);
    }

    /// A larger icon, with the kind and the size below the name.
    fn draw_tile(&self, p: &mut Painter<'_, Id>, entry: &Entry, tile: Rect, opacity: f32) {
        let icon = rect(tile.x + 10.0, tile.y, 44.0, tile.h).middle(44.0, 44.0);
        let pixels = (44.0 * p.scale()).ceil() as u32;
        let preview = self.previews && entry.has_preview() && !entry.is_shell;
        let image = preview.then(|| self.entry_icon(entry, pixels, true)).flatten();
        if let Some(image) = image.or_else(|| self.entry_icon(entry, pixels, false)) {
            p.icon(icon, &image, opacity);
        }
        let text = tile.skip_left(64.0).skip_right(8.0);
        let kind = self.kind(entry);
        let size = if entry.is_dir { self.folder_size(entry) } else { Some(entry.size) };
        let size = size.filter(|size| *size > 0);
        let lines = usize::from(!kind.is_empty()) + usize::from(size.is_some());
        let top = tile.center().1 - (18.0 + 15.0 * lines as f32) / 2.0;
        let name = Rect { y: top, h: 18.0, ..text };
        self.draw_name(p, entry, name, theme::text().alpha(opacity), Align::Left, 1);
        let muted = theme::muted().alpha(0.7 * opacity);
        let mut line = Rect { y: top + 18.0, h: 15.0, ..text };
        if !kind.is_empty() {
            p.label(line, &kind, theme::SMALL, muted, Align::Left);
            line = line.offset(0.0, 15.0);
        }
        if let Some(size) = size {
            p.label(line, &size_text(size), theme::SMALL, muted, Align::Left);
        }
    }

    fn draw_cell(&self, p: &mut Painter<'_, Id>, entry: &Entry, cell: Rect, opacity: f32) {
        let size = match self.mode.get() {
            Mode::Huge => 232.0,
            Mode::Large => 116.0,
            _ => 56.0,
        };
        let icon = rect(cell.x, cell.y + 8.0, cell.w, size).middle(size, size);
        let pixels = (size * p.scale()).ceil() as u32;
        let preview = self.previews && entry.has_preview() && !entry.is_shell;
        let image = preview.then(|| self.entry_icon(entry, pixels, true)).flatten();
        match image.or_else(|| self.entry_icon(entry, pixels, false)) {
            Some(image) => p.icon(icon, &image, opacity),
            None => p.glyph(icon, '\u{E7C3}', size * 0.5, theme::faint()),
        }
        let name = rect(cell.x + 5.0, icon.bottom() + 4.0, cell.w - 10.0, 36.0);
        self.draw_name(p, entry, name, theme::text().alpha(opacity), Align::Center, 2);
    }

    /// The name, or the box to change it.
    fn draw_name(
        &self,
        p: &mut Painter<'_, Id>,
        entry: &Entry,
        area: Rect,
        color: Color,
        align: Align,
        lines: usize,
    ) {
        let renaming = self.renaming.borrow().as_ref() == Some(&entry.path);
        if !renaming {
            let name = entry.display_name(self.show_extensions.get());
            let kind = if lines > 1 { theme::CAPTION } else { theme::BODY };
            p.paragraph(area, name, kind, color, align, lines);
            return;
        }
        let height = if lines > 1 { 24.0 } else { 26.0 };
        let field = rect(area.x - 4.0, area.center().1 - height / 2.0, area.w + 4.0, height);
        p.zone(field, Id::RenameField);
        p.fill(field, 4.0, theme::sheet());
        p.stroke(field, 4.0, theme::accent());
        self.rename.draw(p, field.inset(5.0, 0.0), theme::BODY, "", true);
        self.rename_place.set(field);
    }

    fn draw_details(&self, p: &mut Painter<'_, Id>, area: Rect) {
        let line = Rect { w: 1.0 / p.scale(), ..area };
        p.fill(line, 0.0, theme::line());
        let inner = area.inset(18.0, 18.0);
        let (chosen, folder) = self.with_tab(|tab| {
            let chosen: Vec<Entry> = tab.selection().cloned().collect();
            (chosen, tab.location.title())
        });
        let [entry] = chosen.as_slice() else {
            self.forget_facts();
            let computer = self.with_tab(|tab| tab.location == Location::Computer);
            let glyph = if computer { '\u{E7F4}' } else { '\u{E8B7}' };
            p.glyph(rect(inner.x, inner.y, inner.w, 110.0), glyph, 52.0, theme::accent());
            let (title, text) = if computer {
                (folder, format!("{} drives", self.drives.borrow().len()))
            } else if chosen.is_empty() {
                (folder, format!("{} items", self.with_tab(|tab| tab.entries.len())))
            } else {
                let size = chosen.iter().filter(|entry| !entry.is_dir).map(|entry| entry.size);
                (format!("{} selected", chosen.len()), size_text(size.sum()))
            };
            let title_area = rect(inner.x, inner.y + 120.0, inner.w, 28.0);
            p.label(title_area, &title, theme::SUBTITLE, theme::text(), Align::Center);
            let text_area = title_area.offset(0.0, 28.0);
            p.label(text_area, &text, theme::BODY, theme::muted(), Align::Center);
            return;
        };
        self.want_facts(entry);
        let facts_of = self.facts_of(&entry.path).unwrap_or_default();
        let picture = match (&facts_of.page, facts_of.text.is_some()) {
            (Some(page), _) => {
                let shape = page.picture.image.height as f32 / page.picture.image.width as f32;
                rect(inner.x, inner.y, inner.w, (inner.w * shape).min(inner.h * 0.55) + 30.0)
            }
            (_, true) => rect(inner.x, inner.y, inner.w, (inner.h * 0.42).max(170.0)),
            _ => rect(inner.x, inner.y, inner.w, 200.0),
        };
        let pixels = (200.0 * p.scale()).ceil() as u32;
        let preview = self.previews && entry.has_preview();
        let image = preview.then(|| self.entry_icon(entry, pixels, true)).flatten();
        let (image, size) = match image {
            Some(image) => (Some(image), 200.0),
            None => (self.entry_icon(entry, 256, false), 96.0),
        };
        if let Some(page) = &facts_of.page {
            self.draw_page(p, picture, page);
        } else if let Some(text) = &facts_of.text {
            // How the file begins, as on a sheet of paper.
            p.well(picture, 12.0, 0.28);
            p.glass(picture, 12.0, 0.4);
            let sheet = picture.inset(10.0, 8.0);
            let start: String = text.chars().take(1500).collect();
            let lines = (sheet.h / 15.0) as usize;
            // Texts are drawn in the middle of their place, but this one begins at the top.
            let units: Vec<u16> = start.encode_utf16().collect();
            let height = p
                .typesetter()
                .layout(&units, theme::SMALL, 1.0, sheet.w, lines)
                .and_then(|layout| rs_ui::text::metrics(&layout))
                .map_or(sheet.h, |metrics| metrics.height.min(sheet.h));
            p.clipped(sheet, |p| {
                let place = Rect { h: height, ..sheet };
                p.paragraph(place, &start, theme::SMALL, theme::muted(), Align::Left, lines);
            });
        } else if let Some(image) = image {
            p.icon(picture.middle(size, size), &image, 1.0);
        }
        let name = rect(inner.x, picture.bottom() + 10.0, inner.w, 46.0);
        p.paragraph(name, &entry.name, theme::STRONG, theme::text(), Align::Center, 2);
        let mut facts = vec![("Type".to_owned(), self.kind(entry))];
        let mut add = |name: &str, value: String| facts.push((name.to_owned(), value));
        if let Some(total) = self.total_of(&entry.path) {
            let more = if total.finished { "" } else { " so far..." };
            add("Size", format!("{}{more}", size_text(total.bytes)));
            add("Contains", format!("{} files, {} folders", total.files, total.folders));
        } else if !entry.is_dir && entry.size > 0 {
            add("Size", size_text(entry.size));
        }
        add("Modified", date_text(entry.modified));
        add("Created", date_text(entry.created));
        if !entry.is_shell {
            let folder = entry.path.parent().map(|path| path.display().to_string());
            add("Folder", folder.unwrap_or_default());
        }
        facts.extend(facts_of.rows);
        facts.retain(|(_, value)| !value.is_empty());
        let mut y = name.bottom() + 14.0;
        p.divider(inner.x, y - 6.0, inner.w);
        for (name, value) in facts {
            if y + 34.0 > area.bottom() {
                break;
            }
            let label = rect(inner.x, y, inner.w, 18.0);
            p.label(label, &name, theme::SMALL, theme::faint(), Align::Left);
            p.label(label.offset(0.0, 16.0), &value, theme::CAPTION, theme::text(), Align::Left);
            y += 38.0;
        }
    }

    /// A page of a document, with arrows below it if there are more.
    fn draw_page(&self, p: &mut Painter<'_, Id>, area: Rect, page: &Page) {
        let sheet = Rect { h: area.h - 30.0, ..area };
        let image = &page.picture.image;
        let scale = (sheet.w / image.width as f32).min(sheet.h / image.height as f32);
        let paper = sheet.middle(image.width as f32 * scale, image.height as f32 * scale);
        p.fill(paper.inset(-1.0, -1.0), 3.0, Color::rgb(0).alpha(0.4));
        let side = paper.w.max(paper.h);
        p.clipped(paper, |p| p.icon(paper.middle(side, side), &page.picture, 1.0));
        if page.count < 2 {
            return;
        }
        let line = rect(area.x, area.bottom() - 26.0, area.w, 26.0);
        let text = format!("{} / {}", page.number + 1, page.count);
        p.label(line, &text, theme::CAPTION, theme::muted(), Align::Center);
        for (forward, glyph) in [(false, '\u{E76B}'), (true, '\u{E76C}')] {
            let x = line.center().0 + if forward { 34.0 } else { -62.0 };
            let place = rect(x, line.y, 28.0, 26.0);
            p.button(place, 10.0, Id::Page(forward));
            p.glyph(place, glyph, 10.0, theme::text());
        }
    }

    /// What is being copied or moved, above the status line.
    fn draw_transfers(&self, p: &mut Painter<'_, Id>, layout: &Layout) {
        const SIZE: (f32, f32) = (372.0, 92.0);
        let mut bottom = layout.area.h - STATUS - 12.0;
        for (index, progress) in self.transfers.borrow().iter().enumerate() {
            let elapsed = progress.started.elapsed().as_secs_f32();
            let away = progress.elsewhere.load(Relaxed) || progress.finished.load(Relaxed);
            // Most are over before anybody could read this.
            if away || elapsed < 0.35 || bottom < SIZE.1 + 100.0 {
                continue;
            }
            let id = progress.started;
            let new = p.spring_from(("transfer", id), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
            let x = layout.area.w - SIZE.0 - 20.0;
            let card = rect(x, bottom - SIZE.1 + 14.0 * (1.0 - new), SIZE.0, SIZE.1);
            bottom -= SIZE.1 + 8.0;
            let paused = progress.paused.load(Relaxed);
            let files = progress.files.load(Relaxed);
            let done = progress.files_done.load(Relaxed);
            let share = progress.share();
            p.faded(new, |p| {
                p.zone(card, Id::Transfer(index));
                p.fill(card, 14.0, theme::sheet());
                p.stroke(card, 14.0, theme::line());
                let text = rect(card.x + 16.0, card.y + 10.0, card.w - 100.0, 22.0);
                let what = if progress.moving { "Moving" } else { "Copying" };
                let to = places::folder_name(&progress.to);
                let title = format!("{what} {files} {} to {to}", noun(files));
                p.label(text, &title, theme::STRONG, theme::text(), Align::Left);
                let keys = [
                    (Id::Pause(index), if paused { '\u{E768}' } else { '\u{E769}' }, 74.0),
                    (Id::Stop(index), '\u{E711}', 40.0),
                ];
                for (id, glyph, from_right) in keys {
                    let key = rect(card.right() - from_right, card.y + 6.0, 30.0, 30.0);
                    p.button(key, 10.0, id);
                    p.glyph(key, glyph, 12.0, theme::text());
                }
                let line = rect(card.x + 16.0, card.y + 46.0, card.w - 32.0, 6.0);
                p.fill(line, 3.0, theme::line());
                let shown = p.spring(("share", id), share, Feel::SMOOTH).clamp(0.0, 1.0);
                let color = if paused { theme::faint() } else { theme::accent() };
                p.fill(Rect { w: (line.w * shown).max(6.0), ..line }, 3.0, color);
                let below = rect(line.x, line.bottom() + 8.0, line.w, 20.0);
                let bytes = progress.bytes_done.load(Relaxed) as f32;
                let speed = size_text((bytes / elapsed.max(0.1)) as u64);
                let state = if paused {
                    "Paused".to_owned()
                } else {
                    format!("{:.0}%   {speed}/s   {done} of {files}", share * 100.0)
                };
                p.label(below, &state, theme::CAPTION, theme::muted(), Align::Left);
                if !paused && share > 0.02 {
                    let left = time_left(elapsed / share * (1.0 - share));
                    p.label(below, &left, theme::CAPTION, theme::muted(), Align::Right);
                }
            });
        }
    }

    fn draw_status(&self, p: &mut Painter<'_, Id>, layout: &Layout) {
        let bar = rect(0.0, layout.area.h - STATUS, layout.area.w, STATUS);
        let notice = self.notice.borrow();
        let text = if let Some(notice) = &*notice {
            notice.clone()
        } else {
            self.with_tab(|tab| {
                let mut text = match (tab.loading, tab.entries.len()) {
                    (true, 0) => "Loading...".into(),
                    (true, count) => format!("{count} found, searching..."),
                    (_, 1) => "1 item".into(),
                    (_, count) => format!("{count} items"),
                };
                if !tab.selected.is_empty() {
                    let files = tab.selection().filter(|entry| !entry.is_dir);
                    let size: u64 = files.map(|entry| entry.size).sum();
                    text += &format!("     {} selected", tab.selected.len());
                    if size > 0 {
                        text += &format!("  ({})", size_text(size));
                    }
                }
                if tab.location.is_overview() { String::new() } else { text }
            })
        };
        let color = if notice.is_some() { theme::attention() } else { theme::muted() };
        p.label(bar.inset(16.0, 0.0), &text, theme::CAPTION, color, Align::Left);
        let folder = self.with_tab(|tab| tab.location.folder().map(Path::to_owned));
        let free = folder.and_then(|path| self.drive(&path)).filter(|drive| drive.total > 0);
        if let Some(drive) = free {
            let text = format!("{} free", size_text(drive.free));
            p.label(bar.inset(16.0, 0.0), &text, theme::CAPTION, theme::faint(), Align::Right);
        }
    }

    pub fn entry_icon(&self, entry: &Entry, size: u32, preview: bool) -> Option<Icon> {
        if preview {
            let key = format!("pre|{size}|{}|{}", entry.modified, entry.path.display());
            return self.icon(&key, &entry.path, size, true);
        }
        let key = if entry.is_dir && !entry.is_shell {
            format!("{size}|folder")
        } else if entry.has_own_icon() || (entry.is_shell && entry.extension().is_empty()) {
            format!("{size}|{}", entry.path.display())
        } else {
            format!("{size}|.{}", entry.extension())
        };
        self.icon(&key, &entry.path, size, false)
    }
}

fn noun(files: usize) -> &'static str {
    if files == 1 { "file" } else { "files" }
}

fn time_left(seconds: f32) -> String {
    match seconds as u64 {
        0..=4 => "A few seconds left".into(),
        seconds @ 5..=59 => format!("{seconds} seconds left"),
        seconds @ 60..=3599 => format!("{} min left", seconds.div_ceil(60)),
        seconds => format!("{} h {} min left", seconds / 3600, seconds % 3600 / 60),
    }
}

pub fn marquee_rect(from: (f32, f32), to: (f32, f32)) -> Rect {
    let (x, y) = (from.0.min(to.0), from.1.min(to.1));
    rect(x, y, (from.0 - to.0).abs(), (from.1 - to.1).abs())
}
