//! How large the folders on the screen are. A thread that everything else goes before adds them up,
//! and only while they are shown.

use std::time::Duration;

use super::*;
use crate::history;

/// What was added up lately is not added up again when something in the folder changes.
const FRESH: Duration = Duration::from_secs(120);
/// So many are remembered.
const KNOWN: usize = 4000;

/// Bytes, and when they were counted.
pub type Sizes = HashMap<PathBuf, (u64, Instant)>;

impl Files {
    pub fn folder_size(&self, entry: &Entry) -> Option<u64> {
        if !entry.is_dir || !self.folder_sizes.get() {
            return None;
        }
        self.sizes.borrow().get(&entry.path).map(|(bytes, _)| *bytes)
    }

    /// Starts to add up what this view shows and nobody has counted yet.
    pub fn count_folders(&self) {
        let Some(worker) = self.worker.get() else { return };
        let shows = matches!(self.mode.get(), Mode::Details | Mode::Tiles);
        let folders = if self.folder_sizes.get() && shows {
            let sizes = self.sizes.borrow();
            let is_old = |path: &PathBuf| {
                sizes.get(path).is_none_or(|(_, counted)| counted.elapsed() > FRESH)
            };
            self.with_tab(|tab| match &tab.location {
                Location::Folder(folder) if history::is_local(folder) => tab
                    .entries
                    .iter()
                    .filter(|entry| entry.is_dir && !entry.is_shell)
                    .map(|entry| entry.path.clone())
                    .filter(is_old)
                    .collect(),
                _ => Vec::new(),
            })
        } else {
            Vec::new()
        };
        let mut counting = self.counting.borrow_mut();
        // A folder that changes all the time must not start the work anew each time.
        if !folders.is_empty() && folders.iter().all(|folder| counting.contains(folder)) {
            return;
        }
        *counting = folders.iter().cloned().collect();
        drop(counting);
        worker.count_folders(folders);
    }

    pub fn take_size(&self, path: PathBuf, bytes: u64) {
        let mut sizes = self.sizes.borrow_mut();
        if sizes.len() >= KNOWN {
            sizes.clear();
        }
        sizes.insert(path, (bytes, Instant::now()));
    }

    /// Gives the entries their sizes, so that they can be sorted by them. Only at the end, or the
    /// rows would jump all the time.
    pub fn sort_by_size(&self) {
        if self.order.get().by != Column::Size {
            return;
        }
        self.change_tab(|tab| {
            let sizes = self.sizes.borrow();
            for entry in tab.entries.iter_mut().filter(|entry| entry.is_dir) {
                entry.size = sizes.get(&entry.path).map_or(0, |(bytes, _)| *bytes);
            }
            drop(sizes);
            tab.sort(self.order.get(), self.group.get());
        });
    }
}
