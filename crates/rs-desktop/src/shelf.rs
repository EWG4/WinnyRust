//! The shelf: a place at the edge of the screen for files on their way from one folder to another.
//!
//! It only remembers where the files are. Its window exists while something is dragged or lies on
//! it, and not at any other time.

use std::{
    cell::{Cell, OnceCell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
};

use rs_files::{
    dragdrop,
    entry::{self, Entry},
};
use rs_ui::{
    dragover::{Landing, Registration},
    geometry::{Rect, rect},
    glass::Edge,
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Button, Input, Position, View, ViewOptions, ViewWindow, request_repaint},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    System::Ole::DROPEFFECT_NONE,
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, VK_LBUTTON, VK_RBUTTON},
        WindowsAndMessaging::{KillTimer, SetTimer, WM_TIMER},
    },
};

use crate::icons::Icons;

const OPEN: f32 = 128.0;
const TAB: f32 = 16.0;
const TAB_HEIGHT: f32 = 112.0;
const HEAD: f32 = 42.0;
const ROW: f32 = 78.0;
/// More are scrolled.
const ROWS: usize = 4;
const HEIGHT: f32 = HEAD + ROWS as f32 * ROW + 8.0;
/// Around the glass, for its shadow and the gap to the edge of the screen.
const ROOM: f32 = 8.0;
const MOST: usize = 60;

const WATCH_TIMER: usize = 1;
/// How often to look whether the mouse button is still down. Only while something is dragged.
const WATCH: u32 = 120;
const CLOSE_TIMER: usize = 2;
const CLOSE: u32 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Ground,
    File(usize),
    Remove(usize),
    All,
    Clear,
    Bar,
}

pub struct Shelf {
    icons: Weak<Icons>,
    hwnd: Cell<HWND>,
    me: OnceCell<Weak<Shelf>>,
    left: bool,
    files: RefCell<Vec<Entry>>,
    /// Somebody drags something, somewhere.
    dragging: Cell<bool>,
    /// Files hang over it.
    over: Cell<bool>,
    hovered: Cell<bool>,
    /// The pointer has just left.
    waits: Cell<bool>,
    scroll: Cell<f32>,
    pressed: Cell<Option<(Id, Position)>>,
    /// Files of its own are on their way, and have come back.
    away: Cell<bool>,
    home: Cell<bool>,
}

pub struct ShelfWindow {
    // Ends before the window does.
    _landing: Option<Registration>,
    window: ViewWindow<Shelf>,
}

impl ShelfWindow {
    /// On the screen with the pointer. `left` if the taskbar is at the right.
    pub fn create(icons: &Rc<Icons>, left: bool) -> windows::core::Result<Self> {
        let screen = Screen::at(cursor());
        let RECT { left: from, top, right: to, bottom } = screen.work;
        let (width, height) = (screen.px(OPEN + 2.0 * ROOM), screen.px(HEIGHT + 2.0 * ROOM));
        let x = if left { from } else { to - width };
        let y = (top + bottom - height) / 2;
        let mut options = ViewOptions::popup(
            "rs-shelf",
            RECT { left: x, top: y, right: x + width, bottom: y + height },
            screen.scale,
        );
        options.edge = Edge::Dock;
        let shelf = Rc::new(Shelf::new(Rc::downgrade(icons), left));
        let window = ViewWindow::create(&options, Rc::clone(&shelf))?;
        shelf.hwnd.set(window.hwnd());
        let _ = shelf.me.set(Rc::downgrade(&shelf));
        let landing: Weak<dyn Landing> = Rc::downgrade(&shelf) as _;
        let landing = Registration::new(window.hwnd(), landing)
            .inspect_err(|error| tracing::warn!(%error, "nothing can be put on the shelf"))
            .ok();
        window.show();
        Ok(Self { _landing: landing, window })
    }

    /// A drag has begun somewhere.
    pub fn drag_began(&self) {
        let shelf = self.window.view();
        shelf.dragging.set(true);
        shelf.timer(WATCH_TIMER, WATCH);
        self.window.show();
    }

    pub fn repaint(&self) {
        self.window.repaint();
    }
}

/// Looks up what a path is. `None` if it is gone.
fn describe(path: &str) -> Option<Entry> {
    let path = PathBuf::from(path);
    let metadata = std::fs::metadata(&path).ok()?;
    let name = path.file_name()?.to_owned();
    Some(entry::describe(path, &name, &metadata))
}

impl Shelf {
    fn new(icons: Weak<Icons>, left: bool) -> Self {
        Self {
            icons,
            hwnd: Cell::default(),
            me: OnceCell::new(),
            left,
            files: RefCell::default(),
            dragging: Cell::new(false),
            over: Cell::new(false),
            hovered: Cell::new(false),
            waits: Cell::new(false),
            scroll: Cell::new(0.0),
            pressed: Cell::new(None),
            away: Cell::new(false),
            home: Cell::new(false),
        }
    }

    fn repaint(&self) {
        request_repaint(self.hwnd.get());
    }

    fn timer(&self, id: usize, time: u32) {
        // SAFETY: our own live window; no callback is passed.
        unsafe { SetTimer(Some(self.hwnd.get()), id, time, None) };
    }

    fn stop(&self, id: usize) {
        // SAFETY: our own live window.
        let _ = unsafe { KillTimer(Some(self.hwnd.get()), id) };
    }

    fn is_open(&self) -> bool {
        self.over.get() || self.hovered.get() || self.waits.get() || self.away.get()
    }

    /// The glass, in points.
    fn glass(&self) -> Rect {
        let count = self.files.borrow().len();
        let (width, height) = if self.is_open() {
            (OPEN, HEAD + count.clamp(2, ROWS) as f32 * ROW + 8.0)
        } else {
            (TAB, TAB_HEIGHT)
        };
        let whole = OPEN + 2.0 * ROOM;
        let x = if self.left { ROOM } else { whole - ROOM - width };
        rect(x, ROOM + (HEIGHT - height) / 2.0, width, height)
    }

    fn scroll_by(&self, by: f32) {
        let count = self.files.borrow().len();
        let most = count.saturating_sub(ROWS) as f32 * ROW;
        self.scroll.set((self.scroll.get() + by).clamp(0.0, most));
        self.repaint();
    }

    fn add(&self, paths: Vec<String>) {
        {
            let mut files = self.files.borrow_mut();
            for file in paths.iter().filter_map(|path| describe(path)) {
                if files.len() < MOST && files.iter().all(|known| known.path != file.path) {
                    files.push(file);
                }
            }
        }
        // To the newest.
        self.scroll_by(f32::MAX);
    }

    /// Forgets files that are gone, and the window if nothing is left.
    fn tidy(&self) {
        self.files.borrow_mut().retain(|file| file.path.exists());
        self.scroll_by(0.0);
        if self.files.borrow().is_empty()
            && !self.dragging.get()
            && !self.is_open()
            && let Some(icons) = self.icons.upgrade()
        {
            icons.put_shelf_away();
        }
    }

    /// Lets the user drag some of the files out.
    fn drag_out(&self, which: Id) {
        let paths: Vec<PathBuf> = {
            let files = self.files.borrow();
            match which {
                Id::File(index) => {
                    files.get(index).map(|file| file.path.clone()).into_iter().collect()
                }
                _ => files.iter().map(|file| file.path.clone()).collect(),
            }
        };
        self.pressed.set(None);
        if paths.is_empty() {
            return;
        }
        // SAFETY: no arguments. OLE takes the mouse over from here.
        let _ = unsafe { ReleaseCapture() };
        self.away.set(true);
        self.home.set(false);
        // Until the files are dropped. Nothing is borrowed meanwhile.
        let result = dragdrop::drag(self.hwnd.get(), &paths);
        self.away.set(false);
        match result {
            Ok(effect) if effect != DROPEFFECT_NONE && !self.home.get() => {
                self.files.borrow_mut().retain(|file| !paths.contains(&file.path));
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "could not drag"),
        }
        self.leave();
    }

    /// The pointer is not here any more.
    fn leave(&self) {
        self.waits.set(true);
        self.timer(CLOSE_TIMER, CLOSE);
        self.repaint();
    }

    fn draw_file(&self, p: &mut Painter<'_, Id>, file: &Entry, index: usize, at: Rect) {
        let place = at.inset(4.0, 2.0);
        let touch = p.button(place, 14.0, Id::File(index));
        let remove = rect(place.right() - 26.0, place.y + 2.0, 24.0, 24.0);
        let on_remove = p.zone(remove, Id::Remove(index)).hovered;
        let light = f32::from(touch.hovered || on_remove);
        let light = p.spring(("hot", &file.path), light, Feel::SNAPPY).clamp(0.0, 1.0);
        if let Some(icons) = self.icons.upgrade() {
            let icon = rect(place.x, place.y + 7.0, place.w, 40.0).middle(40.0, 40.0);
            icons.draw_small(p, file, icon, 1.0);
            let name = rect(place.x + 6.0, place.y + 50.0, place.w - 12.0, 18.0);
            p.label(name, &icons.title(file), theme::CAPTION, theme::text(), Align::Center);
        }
        let color = if on_remove { theme::text() } else { theme::muted() };
        p.glyph(remove, '\u{E711}', 10.0, color.alpha(light));
    }
}

impl View for Shelf {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let target = self.glass();
        // From the edge of the screen, wherever that is.
        let width = p.spring_from("w", 0.0, target.w, Feel::SMOOTH).max(1.0);
        let height = p.spring_from("h", TAB_HEIGHT, target.h, Feel::SMOOTH);
        let x = if self.left { target.x } else { target.right() - width };
        let glass = rect(x, ROOM + (HEIGHT - height) / 2.0, width, height);
        p.island(glass);
        p.zone(glass, Id::Ground);
        let over = p.spring("over", f32::from(self.over.get()), Feel::SNAPPY).clamp(0.0, 1.0);
        p.stroke(glass.inset(1.0, 1.0), glass.w.min(glass.h) / 2.0, theme::accent().alpha(over));

        let files = self.files.borrow();
        let wide = ((width - TAB) / (OPEN - TAB)).clamp(0.0, 1.0);
        if wide < 0.6 {
            let mark = if files.is_empty() { theme::muted() } else { theme::accent() };
            p.fill(glass.middle(4.0, 44.0), 2.0, mark.alpha(1.0 - wide));
            return;
        }
        p.faded((wide - 0.6) / 0.4, |p| {
            if files.is_empty() {
                let middle = glass.middle(OPEN - 24.0, 80.0);
                p.glyph(Rect { h: 40.0, ..middle }, '\u{E896}', 22.0, theme::accent());
                let text = Rect { y: middle.y + 44.0, h: 20.0, ..middle };
                p.label(text, "Drop it here", theme::CAPTION, theme::text(), Align::Center);
                return;
            }
            let head = rect(glass.x + 10.0, glass.y + 8.0, glass.w - 20.0, 28.0);
            let all = head.skip_right(30.0);
            p.button(all, 14.0, Id::All);
            let words =
                if files.len() == 1 { "1 file".into() } else { format!("All {}", files.len()) };
            p.glyph(rect(all.x + 4.0, all.y, 20.0, all.h), '\u{E8AB}', 11.0, theme::muted());
            p.label(all.skip_left(26.0), &words, theme::CAPTION, theme::text(), Align::Left);
            let clear = rect(head.right() - 28.0, head.y, 28.0, 28.0);
            p.button(clear, 14.0, Id::Clear);
            p.glyph(clear, '\u{E711}', 11.0, theme::muted());

            let list = rect(glass.x, glass.y + HEAD, glass.w, glass.h - HEAD - 8.0);
            let scroll = p.spring("scroll", self.scroll.get(), Feel::SMOOTH);
            p.clipped(list, |p| {
                for (index, file) in files.iter().enumerate() {
                    let y = list.y + index as f32 * ROW - scroll;
                    if y + ROW > list.y && y < list.bottom() {
                        self.draw_file(p, file, index, rect(list.x + 4.0, y, list.w - 8.0, ROW));
                    }
                }
            });
            p.scroll_bar(list, scroll, files.len() as f32 * ROW, Id::Bar);
        });
    }

    fn input(&self, _: HWND, input: Input<Id>) {
        match input {
            Input::Hover(Some(_)) => {
                self.waits.set(false);
                self.stop(CLOSE_TIMER);
                // While somebody drags, only the files themselves open it.
                if !self.hovered.replace(true) {
                    self.repaint();
                }
            }
            Input::Hover(None) => {
                self.hovered.set(false);
                self.leave();
            }
            Input::Press {
                id: Some(id @ (Id::File(_) | Id::All)),
                button: Button::Left,
                at,
                ..
            } => {
                self.pressed.set(Some((id, at)));
            }
            Input::Move { at, held: Some(Id::File(_) | Id::All) } => {
                if let Some((id, from)) = self.pressed.get()
                    && ((at.0 - from.0).abs() > 5.0 || (at.1 - from.1).abs() > 5.0)
                {
                    self.drag_out(id);
                }
            }
            Input::Click { id, button: Button::Left, .. } => match id {
                Id::File(index) => {
                    let path = self.files.borrow().get(index).map(|file| file.path.clone());
                    if let (Some(path), Some(icons)) = (path, self.icons.upgrade()) {
                        icons.launch(&path);
                    }
                }
                Id::Remove(index) => {
                    if index < self.files.borrow().len() {
                        self.files.borrow_mut().remove(index);
                    }
                    self.scroll_by(0.0);
                }
                Id::Clear => {
                    self.files.borrow_mut().clear();
                    self.scroll_by(0.0);
                }
                Id::Ground | Id::All | Id::Bar => {}
            },
            Input::Release { .. } => self.pressed.set(None),
            Input::Wheel { notches, sideways: false, .. } => self.scroll_by(-notches * ROW),
            _ => {}
        }
    }

    fn message(&self, _: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg != WM_TIMER {
            return None;
        }
        match w.0 {
            WATCH_TIMER => {
                // SAFETY: passed by value.
                let down = |key: i32| unsafe { GetAsyncKeyState(key) } < 0;
                if !down(VK_LBUTTON.0.into()) && !down(VK_RBUTTON.0.into()) {
                    self.stop(WATCH_TIMER);
                    self.dragging.set(false);
                    self.over.set(false);
                    self.leave();
                }
            }
            CLOSE_TIMER => {
                self.stop(CLOSE_TIMER);
                self.waits.set(false);
                self.repaint();
                self.tidy();
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

impl Landing for Shelf {
    fn over(&self, _: HWND, at: Option<(i32, i32)>, files: &[String]) -> bool {
        let over = at.is_some() && !files.is_empty();
        if self.over.replace(over) != over {
            self.repaint();
        }
        over
    }

    fn land(&self, _: HWND, _: (i32, i32), files: Vec<String>) {
        if self.away.get() {
            // From here to here.
            self.home.set(true);
        } else {
            self.add(files);
        }
        self.leave();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_on_it_once_and_leave_when_they_are_gone() {
        let folder = std::env::temp_dir().join(format!("rs-shelf-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = |name: &str| folder.join(name).display().to_string();
        for name in ["a.txt", "ملف.txt"] {
            std::fs::write(file(name), "x").unwrap();
        }
        let shelf = Shelf::new(Weak::new(), false);
        assert!(!shelf.over(HWND::default(), Some((1, 1)), &[]), "only files");
        assert!(shelf.over(HWND::default(), Some((1, 1)), &[file("a.txt")]));
        assert!(shelf.is_open());
        shelf.land(HWND::default(), (1, 1), vec![file("a.txt"), file("ملف.txt"), file("none")]);
        shelf.land(HWND::default(), (1, 1), vec![file("a.txt")]);
        assert_eq!(shelf.files.borrow().len(), 2);
        assert!(folder.join("a.txt").exists(), "it stays where it is");
        std::fs::remove_file(file("a.txt")).unwrap();
        shelf.tidy();
        assert_eq!(shelf.files.borrow()[0].name, "ملف.txt");
        // Its own files that come back are no new ones.
        shelf.away.set(true);
        shelf.land(HWND::default(), (1, 1), vec![file("ملف.txt")]);
        assert!(shelf.home.get() && shelf.files.borrow().len() == 1);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn it_scrolls_and_ends() {
        let shelf = Shelf::new(Weak::new(), true);
        let name = |index: usize| {
            std::env::temp_dir().join(format!("rs-shelf-{}-{index}", std::process::id()))
        };
        (0..7).for_each(|index| std::fs::write(name(index), "").unwrap());
        shelf.add((0..7).map(|index| name(index).display().to_string()).collect());
        assert_eq!(shelf.scroll.get(), 3.0 * ROW, "the newest can be seen");
        shelf.scroll_by(-f32::MAX);
        assert_eq!(shelf.scroll.get(), 0.0);
        assert!(shelf.glass().w == TAB);
        shelf.hovered.set(true);
        assert!(shelf.glass().w == OPEN && shelf.glass().bottom() <= HEIGHT + ROOM);
        (0..7).for_each(|index| std::fs::remove_file(name(index)).unwrap());
    }
}
