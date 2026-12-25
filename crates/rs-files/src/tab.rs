//! One open folder: where it is, how it got there, and what is selected.

use std::{collections::BTreeSet, path::PathBuf};

use crate::{
    entry::{self, Entry, Group, Order},
    places::Location,
};

pub struct Tab {
    pub location: Location,
    pub back: Vec<Location>,
    pub forward: Vec<Location>,
    pub entries: Vec<Entry>,
    /// Before which entry a heading stands, and its text.
    pub headings: Vec<(usize, String)>,
    pub selected: BTreeSet<usize>,
    /// The item that arrow keys start from.
    pub focus: Option<usize>,
    /// The other end of a selection made with Shift.
    pub anchor: usize,
    pub scroll: f32,
    pub loading: bool,
    pub problem: Option<String>,
    /// The request whose answer belongs here.
    pub serial: usize,
    /// Select these as soon as they are in the list.
    pub reveal: Vec<PathBuf>,
}

impl Tab {
    pub fn new(location: Location) -> Self {
        Self {
            location,
            back: Vec::new(),
            forward: Vec::new(),
            entries: Vec::new(),
            headings: Vec::new(),
            selected: BTreeSet::new(),
            focus: None,
            anchor: 0,
            scroll: 0.0,
            loading: false,
            problem: None,
            serial: 0,
            reveal: Vec::new(),
        }
    }

    /// As one line of text, with the way that led here. Fits between quotes on a command line.
    pub fn pack(&self) -> String {
        let steps = self.back.iter().chain([&self.location]).chain(self.forward.iter().rev());
        let steps: Vec<String> = steps.map(|step| escape(&step.pack())).collect();
        // The number comes last: a backslash before the closing quote would hide it.
        format!("{}|{}", steps.join("|"), self.back.len())
    }

    pub fn unpack(text: &str) -> Option<Self> {
        let (steps, at) = text.rsplit_once('|')?;
        let steps: Vec<&str> = steps.split('|').collect();
        let at: usize = at.parse().ok()?;
        // The place itself has to be there. Steps to places that are gone are left out.
        let location = Location::unpack(&unescape(steps.get(at)?))?;
        let known = |steps: &[&str]| -> Vec<Location> {
            steps.iter().filter_map(|step| Location::unpack(&unescape(step))).collect()
        };
        let mut tab = Self::new(location);
        tab.back = known(&steps[..at]);
        tab.forward = known(&steps[at + 1..]);
        tab.forward.reverse();
        Some(tab)
    }

    /// Changes the location. The caller requests the listing.
    pub fn go(&mut self, location: Location) {
        // Refining a search is one step, not one per letter.
        let searching = matches!(self.location, Location::Search { .. })
            && matches!(location, Location::Search { .. });
        let before = std::mem::replace(&mut self.location, location);
        if !searching {
            // Coming back up selects the folder one was in.
            if let (Some(from), Some(to)) = (before.folder(), self.location.folder())
                && from.parent() == Some(to)
            {
                self.reveal = vec![from.to_owned()];
            }
            self.back.push(before);
        }
        self.forward.clear();
        self.clear();
    }

    pub fn step(&mut self, forward: bool) -> bool {
        let (from, to) = if forward {
            (&mut self.forward, &mut self.back)
        } else {
            (&mut self.back, &mut self.forward)
        };
        let Some(next) = from.pop() else { return false };
        let before = std::mem::replace(&mut self.location, next);
        if let Some(folder) = before.folder() {
            self.reveal = vec![folder.to_owned()];
        }
        to.push(before);
        self.clear();
        true
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.headings.clear();
        self.selected.clear();
        self.focus = None;
        self.anchor = 0;
        self.scroll = 0.0;
        self.problem = None;
    }

    /// Shows a new listing and keeps what was selected.
    pub fn fill(&mut self, mut entries: Vec<Entry>, order: Order, group: Group) {
        self.headings = entry::arrange(&mut entries, order, group);
        let chosen: Vec<PathBuf> = if self.reveal.is_empty() {
            self.selection().map(|entry| entry.path.clone()).collect()
        } else {
            std::mem::take(&mut self.reveal)
        };
        let focus = self.focus.and_then(|index| self.entries.get(index)).map(|e| e.path.clone());
        self.entries = entries;
        let find = |path: &PathBuf| self.entries.iter().position(|entry| entry.path == *path);
        self.selected = chosen.iter().filter_map(find).collect();
        self.focus = self.selected.first().copied().or_else(|| focus.as_ref().and_then(find));
        self.anchor = self.focus.unwrap_or(0);
    }

    pub fn sort(&mut self, order: Order, group: Group) {
        let entries = std::mem::take(&mut self.entries);
        let chosen: Vec<PathBuf> =
            self.selected.iter().filter_map(|&i| entries.get(i)).map(|e| e.path.clone()).collect();
        self.reveal = chosen;
        self.fill(entries, order, group);
    }

    pub fn selection(&self) -> impl Iterator<Item = &Entry> {
        self.selected.iter().filter_map(|&index| self.entries.get(index))
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        self.selection().map(|entry| entry.path.clone()).collect()
    }

    /// A click or an arrow key. Ctrl adds or removes, Shift selects everything in between.
    pub fn choose(&mut self, index: usize, ctrl: bool, shift: bool) {
        if index >= self.entries.len() {
            return;
        }
        if shift {
            let range = self.anchor.min(index)..=self.anchor.max(index);
            if !ctrl {
                self.selected.clear();
            }
            self.selected.extend(range);
        } else if ctrl {
            if !self.selected.remove(&index) {
                self.selected.insert(index);
            }
            self.anchor = index;
        } else {
            self.selected = BTreeSet::from([index]);
            self.anchor = index;
        }
        self.focus = Some(index);
    }

    pub fn invert(&mut self) {
        self.selected =
            (0..self.entries.len()).filter(|index| !self.selected.contains(index)).collect();
    }

    pub fn select_all(&mut self) {
        self.selected = (0..self.entries.len()).collect();
    }

    /// The next item whose name starts with what was typed.
    pub fn find(&self, typed: &str) -> Option<usize> {
        let typed = typed.to_lowercase();
        let count = self.entries.len();
        // One letter again and again goes through all matches; more letters refine.
        let start = self.focus.map_or(0, |at| if typed.chars().count() == 1 { at + 1 } else { at });
        (0..count)
            .map(|offset| (start + offset) % count)
            .find(|&index| self.entries[index].name.to_lowercase().starts_with(&typed))
    }
}

fn escape(text: &str) -> String {
    text.replace('%', "%25").replace('|', "%7C").replace('"', "%22")
}

fn unescape(text: &str) -> String {
    text.replace("%22", "\"").replace("%7C", "|").replace("%25", "%")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> Entry {
        Entry {
            name: name.into(),
            path: PathBuf::from(r"C:\x").join(name),
            is_dir: false,
            hidden: false,
            size: 0,
            modified: 0,
            created: 0,
            is_shell: false,
            origin: None,
        }
    }

    fn tab() -> Tab {
        let mut tab = Tab::new(Location::Folder(r"C:\x".into()));
        let entries = ["b", "a", "d", "c", "apple"].map(entry).into();
        tab.fill(entries, Order::default(), Group::None);
        tab
    }

    fn names(tab: &Tab) -> Vec<&str> {
        tab.selection().map(|entry| entry.name.as_str()).collect()
    }

    #[test]
    fn selecting() {
        let mut tab = tab(); // a apple b c d
        tab.choose(1, false, false);
        tab.choose(3, false, true);
        assert_eq!(names(&tab), ["apple", "b", "c"]);
        tab.choose(2, true, false);
        assert_eq!(names(&tab), ["apple", "c"]);
        tab.choose(0, false, false);
        assert_eq!(names(&tab), ["a"]);
        tab.choose(99, false, false);
        assert_eq!(names(&tab), ["a"]);
    }

    #[test]
    fn selection_survives_changes_in_the_folder() {
        let mut tab = tab();
        tab.choose(3, false, false);
        tab.fill(["c", "new", "a"].map(entry).into(), Order::default(), Group::None);
        assert_eq!(names(&tab), ["c"]);
        tab.fill(["a"].map(entry).into(), Order::default(), Group::None);
        assert!(tab.selected.is_empty());
    }

    #[test]
    fn history() {
        let folder = |path: &str| Location::Folder(path.into());
        let mut tab = Tab::new(folder(r"C:\"));
        tab.go(folder(r"C:\a"));
        tab.go(folder(r"C:\a\b"));
        assert!(tab.step(false) && tab.step(false) && !tab.step(false));
        assert_eq!(tab.location, folder(r"C:\"));
        assert!(tab.step(true));
        assert_eq!(tab.location, folder(r"C:\a"));
        tab.go(folder(r"C:\z"));
        assert!(!tab.step(true), "a new way ends the old one");
        for query in ["r", "re", "rep"] {
            tab.go(Location::Search { root: r"C:\z".into(), query: query.into() });
        }
        assert!(tab.step(false));
        assert_eq!(tab.location, folder(r"C:\z"));
    }

    #[test]
    fn a_tab_fits_on_a_command_line() {
        let folder = |path: &str| Location::Folder(path.into());
        let query = "content:\"a | b\" 100%7C".to_owned();
        let mut tab = Tab::new(folder(r"C:\"));
        tab.go(folder(r"C:\Windows"));
        tab.go(Location::Search { root: r"C:\Windows".into(), query });
        tab.go(Location::Home);
        tab.step(false);
        let text = tab.pack();
        assert!(!text.contains('"') && !text.ends_with('\\'), "{text}");
        let copy = Tab::unpack(&text).unwrap();
        assert_eq!(copy.location, tab.location);
        assert_eq!((&copy.back, &copy.forward), (&tab.back, &tab.forward));
        for wrong in ["", "x", "C:\\|7", r"Q:\not there|0", "|"] {
            assert!(Tab::unpack(wrong).is_none(), "{wrong}");
        }
    }

    #[test]
    fn typing_jumps() {
        let mut tab = tab();
        assert_eq!(tab.find("a"), Some(0));
        tab.choose(0, false, false);
        assert_eq!(tab.find("a"), Some(1), "again: the next one");
        assert_eq!(tab.find("ap"), Some(1));
        assert_eq!(tab.find("zz"), None);
    }
}
