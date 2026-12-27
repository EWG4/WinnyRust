//! A small card with what is worth knowing about a file, when the pointer rests on it.

use rs_ui::{geometry::rect, image::Icon, motion::Feel, painter::Align, theme};

use super::*;
use crate::{
    draw::STATUS,
    entry::{date_text, size_text},
};

pub const TIP_TIMER: usize = 22;
/// Until the pointer rests, in milliseconds.
const REST: u32 = 450;
/// More would hide what is around it.
const MOST_ROWS: usize = 8;
const PICTURE: f32 = 76.0;

pub struct Tip {
    entry: Entry,
    /// Where the pointer rests.
    at: (f32, f32),
    is_shown: bool,
    /// What the file says about itself, as soon as somebody has read it.
    rows: Vec<(String, String)>,
    total: Option<Total>,
}

impl Files {
    fn entry_of(&self, id: Id) -> Option<Entry> {
        match id {
            Id::Item(index) => self.with_tab(|tab| tab.entries.get(index).cloned()),
            Id::Known(index) => self.home_rows().into_iter().nth(index),
            _ => None,
        }
    }

    /// The pointer is on something else now.
    pub fn tip_for(&self, id: Option<Id>) {
        self.hide_tip();
        if !self.hover_info.get() {
            return;
        }
        let Some(entry) = id.and_then(|id| self.entry_of(id)) else { return };
        let tip = Tip { entry, at: (0.0, 0.0), is_shown: false, rows: Vec::new(), total: None };
        self.tip.replace(Some(tip));
    }

    /// Waits from the start each time, so that nothing appears while the pointer only passes by.
    pub fn tip_moved(&self, at: (f32, f32)) {
        if let Some(tip) = self.tip.borrow_mut().as_mut().filter(|tip| !tip.is_shown) {
            tip.at = at;
            // SAFETY: our own window, and no function is passed.
            unsafe { SetTimer(Some(self.hwnd.get()), TIP_TIMER, REST, None) };
        }
    }

    pub fn show_tip(&self) {
        // SAFETY: as above.
        let _ = unsafe { KillTimer(Some(self.hwnd.get()), TIP_TIMER) };
        let entry = {
            let mut tip = self.tip.borrow_mut();
            let Some(tip) = tip.as_mut().filter(|tip| !tip.is_shown) else { return };
            tip.is_shown = true;
            tip.entry.clone()
        };
        if let Some(worker) = self.worker.get() {
            worker.brief(&entry);
            if entry.is_dir && !entry.is_shell {
                worker.measure_for_tip(Some(entry.path));
            }
        }
        self.repaint();
    }

    pub fn hide_tip(&self) {
        if self.tip.take().is_some_and(|tip| tip.is_shown) {
            if let Some(worker) = self.worker.get() {
                worker.measure_for_tip(None);
            }
            self.repaint();
        }
    }

    pub fn tip_rows(&self, path: &Path, rows: Vec<(String, String)>) {
        if let Some(tip) = self.tip.borrow_mut().as_mut().filter(|tip| tip.entry.path == path) {
            tip.rows = rows;
        }
    }

    pub fn tip_total(&self, total: &Total) {
        if let Some(tip) = self.tip.borrow_mut().as_mut().filter(|tip| tip.entry.path == total.path)
        {
            tip.total = Some(total.clone());
        }
    }

    fn rows_of(&self, tip: &Tip) -> Vec<(String, String)> {
        let entry = &tip.entry;
        let mut rows = vec![("Type".to_owned(), self.kind(entry))];
        let mut add = |name: &str, value: String| rows.push((name.to_owned(), value));
        if let Some(total) = &tip.total {
            let more = if total.finished { "" } else { " so far..." };
            add("Size", format!("{}{more}", size_text(total.bytes)));
            add("Contains", format!("{} files, {} folders", total.files, total.folders));
        } else if entry.is_dir && !entry.is_shell {
            add("Size", "Counting...".to_owned());
        } else if !entry.is_dir && !entry.is_shell {
            add("Size", size_text(entry.size));
        }
        add("Modified", date_text(entry.modified));
        add("From", entry.origin.clone().unwrap_or_default());
        rows.extend(tip.rows.iter().cloned());
        rows.retain(|(_, value)| !value.trim().is_empty());
        rows.truncate(MOST_ROWS);
        rows
    }

    /// Above everything else in the window.
    pub fn draw_tip(&self, p: &mut Painter<'_, Id>) {
        const LINE: f32 = 19.0;
        const NAMES: f32 = 78.0;
        let tip = self.tip.borrow();
        let Some(tip) = tip.as_ref().filter(|tip| tip.is_shown) else { return };
        let entry = &tip.entry;
        let rows = self.rows_of(tip);
        let picture: Option<Icon> = (self.previews && entry.has_preview())
            .then(|| self.entry_icon(entry, (PICTURE * p.scale()).ceil() as u32, true))
            .flatten();
        let left = if picture.is_some() { PICTURE + 14.0 } else { 0.0 };
        let widest = rows
            .iter()
            .map(|(_, value)| NAMES + p.text_width(value, theme::CAPTION))
            .chain([p.text_width(&entry.name, theme::STRONG)])
            .fold(0.0, f32::max);
        let inner = (widest + 4.0).clamp(150.0, 320.0);
        let lines = if p.text_width(&entry.name, theme::STRONG) > inner { 2.0 } else { 1.0 };
        let title = 20.0 * lines;
        let text_height = title + 6.0 + rows.len() as f32 * LINE;
        let least = if picture.is_some() { PICTURE } else { 0.0 };
        let size = (inner + left + 28.0, text_height.max(least) + 24.0);

        // Below the pointer, or above it where there is no room.
        let area = p.area();
        let x = (tip.at.0 + 14.0).min(area.w - size.0 - 10.0).max(10.0);
        let below = tip.at.1 + 22.0;
        let y = if below + size.1 > area.h - STATUS { tip.at.1 - size.1 - 12.0 } else { below };
        let new = p.spring_from(("tip", &entry.path), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
        let card = rect(x, y.max(10.0) + 5.0 * (1.0 - new), size.0, size.1);
        p.faded(new, |p| {
            p.fill(card, 13.0, theme::sheet());
            p.stroke(card, 13.0, theme::line());
            if let Some(picture) = &picture {
                let place = rect(card.x + 14.0, card.y + 12.0, PICTURE, PICTURE);
                p.icon(place, picture, 1.0);
            }
            let text = rect(card.x + 14.0 + left, card.y + 11.0, inner, title);
            let color = theme::text();
            p.paragraph(text, &entry.name, theme::STRONG, color, Align::Left, lines as usize);
            for (index, (name, value)) in rows.iter().enumerate() {
                let y = text.bottom() + 6.0 + index as f32 * LINE;
                let line = rect(text.x, y, inner, LINE);
                p.label(line, name, theme::CAPTION, theme::faint(), Align::Left);
                p.label(line.skip_left(NAMES), value, theme::CAPTION, theme::text(), Align::Left);
            }
        });
    }
}
