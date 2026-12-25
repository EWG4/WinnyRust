//! Virtual desktops. The windows of all but the current one are hidden.

use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{IsWindow, SW_HIDE, SW_SHOWNA, ShowWindowAsync},
};

pub struct Desktops {
    /// The windows of each, from front to back. That of the current one is empty: its windows
    /// are those that can be seen.
    waiting: Vec<Vec<isize>>,
    current: usize,
}

/// More would only get lost.
const MOST: usize = 9;

impl Default for Desktops {
    fn default() -> Self {
        Self { waiting: vec![Vec::new()], current: 0 }
    }
}

impl Desktops {
    pub fn count(&self) -> usize {
        self.waiting.len()
    }

    pub fn current(&self) -> usize {
        self.current
    }

    /// `false` if there are enough.
    pub fn add(&mut self) -> bool {
        let room = self.waiting.len() < MOST;
        if room {
            self.waiting.push(Vec::new());
        }
        room
    }

    /// Leaves the desktop with the windows in `seen`. Returns what to hide and what to show.
    fn change(&mut self, to: usize, seen: Vec<isize>) -> Option<(Vec<isize>, Vec<isize>)> {
        if to == self.current || to >= self.waiting.len() {
            return None;
        }
        self.waiting[self.current] = seen.clone();
        self.current = to;
        Some((seen, std::mem::take(&mut self.waiting[to])))
    }

    fn remember(&self) {
        if let Err(error) = rs_ipc::desktops::remember(self.waiting.iter().flatten().copied()) {
            tracing::warn!(%error, "could not write down the hidden windows");
        }
    }

    /// Goes there. Returns the window that was in front.
    pub fn show(&mut self, to: usize, seen: Vec<isize>) -> Option<HWND> {
        let (hide, show) = self.change(to, seen)?;
        self.remember();
        for window in hide {
            set(window, false);
        }
        // From back to front, so that they lie as before.
        for &window in show.iter().rev() {
            set(window, true);
        }
        // SAFETY: only asks whether the handle is still a window.
        let alive = |window: &&isize| unsafe { IsWindow(Some(HWND(**window as *mut _))) }.as_bool();
        show.iter().find(alive).map(|&window| HWND(window as *mut _))
    }

    /// Puts one window on another desktop and stays here.
    pub fn send(&mut self, window: isize, to: usize) {
        if to != self.current && to < self.waiting.len() {
            self.waiting[to].insert(0, window);
            self.remember();
            set(window, false);
        }
    }

    /// Its windows move to the one before it. The current one has to be another one.
    pub fn remove(&mut self, index: usize) {
        if self.waiting.len() < 2 || index >= self.waiting.len() || index == self.current {
            return;
        }
        let orphans = self.waiting.remove(index);
        if index < self.current {
            self.current -= 1;
        }
        let heir = index.saturating_sub(1).min(self.waiting.len() - 1);
        if heir == self.current {
            orphans.into_iter().for_each(|window| set(window, true));
        } else {
            self.waiting[heir].extend(orphans);
        }
        self.remember();
    }

    /// A program showed a window that should wait elsewhere, for example for a link that was
    /// clicked. Then it belongs here.
    pub fn found(&mut self, seen: &[isize]) {
        let before: usize = self.waiting.iter().map(Vec::len).sum();
        for list in &mut self.waiting {
            list.retain(|window| !seen.contains(window));
        }
        if self.waiting.iter().map(Vec::len).sum::<usize>() != before {
            self.remember();
        }
    }
}

fn set(window: isize, shown: bool) {
    let how = if shown { SW_SHOWNA } else { SW_HIDE };
    // SAFETY: the handle is passed by value and may be stale. Does not wait for the program.
    let _ = unsafe { ShowWindowAsync(HWND(window as *mut _), how) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_stay_on_their_desktop() {
        let mut desktops = Desktops::default();
        assert!(desktops.add() && desktops.count() == 2);
        assert_eq!(desktops.change(1, vec![1, 2]), Some((vec![1, 2], vec![])));
        assert_eq!(desktops.change(1, vec![]), None);
        assert_eq!(desktops.change(0, vec![3]), Some((vec![3], vec![1, 2])));
        assert_eq!(desktops.waiting, [vec![], vec![3]]);
        assert_eq!(desktops.change(5, vec![]), None);
    }

    #[test]
    fn there_is_an_end() {
        let mut desktops = Desktops::default();
        while desktops.add() {}
        assert_eq!(desktops.count(), MOST);
    }
}
