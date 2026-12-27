//! The inside of an app folder: a small window over the desktop that exists only while it is open.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use rs_files::entry::Entry;
use rs_ipc::config::Edge;
use rs_ui::{
    field::{Field, Reaction},
    geometry::{Rect, rect},
    ghost::Ghost,
    menu::{self, Item},
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Button, Input, Position, View, ViewOptions, ViewWindow, request_repaint},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{
            VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_F2, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
        },
        WindowsAndMessaging::{
            GetForegroundWindow, SetForegroundWindow, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_KEYDOWN,
        },
    },
};

use crate::icons::{Icons, key_of};

const PADDING: f32 = 18.0;
const TITLE: f32 = 46.0;
const BELOW: f32 = 10.0;
const TILE: (f32, f32) = (96.0, 100.0);
/// More rows than this are scrolled.
const ROWS: usize = 4;
/// Somebody who clicks twice to open the folder must not start what comes up below the pointer.
const DEAF: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Id {
    App(usize),
    Name,
    Blank,
    Bar,
}

pub struct Panel {
    desktop: Weak<Icons>,
    pub id: u32,
    /// For which the window is large enough.
    pub count: usize,
    /// On the screen, and the side of the window where it is.
    pub icon: RECT,
    pub side: Edge,
    hwnd: Cell<HWND>,
    name: Field,
    renaming: Cell<bool>,
    /// By keyboard.
    chosen: Cell<Option<usize>>,
    scroll: Cell<f32>,
    pressed: Cell<Option<(usize, Position)>>,
    /// Where the pointer is with the icon it holds.
    drag: Cell<Option<Position>>,
    /// The icon outside of the window.
    ghost: RefCell<Option<Ghost>>,
    /// A menu is open, for which the window stays.
    busy: Cell<bool>,
    born: Instant,
}

fn columns(count: usize) -> usize {
    match count {
        0..=2 => 2,
        3..=9 => 3,
        10..=16 => 4,
        _ => 5,
    }
}

/// Width and height in points.
fn size(count: usize) -> (f32, f32) {
    let columns = columns(count);
    let rows = count.div_ceil(columns).clamp(1, ROWS);
    (columns as f32 * TILE.0 + 2.0 * PADDING, TITLE + rows as f32 * TILE.1 + BELOW)
}

/// Beside the icon, where there is room, and the side of the window where the icon is. In pixels.
pub fn place(screen: &Screen, icon: RECT, count: usize) -> (RECT, Edge) {
    let (width, height) = size(count);
    let (width, height, gap) = (screen.px(width), screen.px(height), screen.px(10.0));
    let RECT { left, top, right, bottom } = screen.work;
    let away = screen.px(26.0);
    let (x, side) = if icon.right + away + width <= right - gap {
        (icon.right + away, Edge::Left)
    } else {
        ((icon.left - away - width).max(left + gap), Edge::Right)
    };
    let middle = (icon.top + icon.bottom) / 2;
    // A little higher than the icon, so that the name below it is not the middle.
    let y = (middle - height / 3).min(bottom - gap - height).max(top + gap);
    (RECT { left: x, top: y, right: x + width, bottom: y + height }, side)
}

pub fn open(
    desktop: &Rc<Icons>,
    id: u32,
    screen: &Screen,
    icon: RECT,
    count: usize,
) -> windows::core::Result<ViewWindow<Panel>> {
    let (place, side) = place(screen, icon, count);
    let panel = Rc::new(Panel {
        desktop: Rc::downgrade(desktop),
        id,
        count,
        icon,
        side,
        hwnd: Cell::default(),
        name: Field::default(),
        renaming: Cell::new(false),
        chosen: Cell::new(None),
        scroll: Cell::new(0.0),
        pressed: Cell::new(None),
        drag: Cell::new(None),
        ghost: RefCell::default(),
        busy: Cell::new(false),
        born: Instant::now(),
    });
    let options = ViewOptions::popup("rs-app-folder", place, screen.scale).round(24.0).focused();
    let window = ViewWindow::create(&options, Rc::clone(&panel))?;
    panel.hwnd.set(window.hwnd());
    Ok(window)
}

pub fn focus(hwnd: HWND) {
    // SAFETY: passed by value.
    let _ = unsafe { SetForegroundWindow(hwnd) };
}

impl Panel {
    fn repaint(&self) {
        request_repaint(self.hwnd.get());
    }

    fn apps(&self) -> Vec<Entry> {
        self.desktop.upgrade().map(|desktop| desktop.inside(self.id)).unwrap_or_default()
    }

    /// The part with the icons.
    fn list(count: usize) -> Rect {
        let (width, height) = size(count);
        rect(PADDING, TITLE, width - 2.0 * PADDING, height - TITLE - BELOW)
    }

    fn tile(&self, index: usize, count: usize) -> Rect {
        let columns = columns(count);
        let (column, row) = (index % columns, index / columns);
        let (x, y) = (column as f32 * TILE.0, row as f32 * TILE.1);
        rect(PADDING + x, TITLE + y - self.scroll.get(), TILE.0, TILE.1)
    }

    fn content(count: usize) -> f32 {
        count.div_ceil(columns(count)) as f32 * TILE.1
    }

    fn scroll_to(&self, offset: f32, count: usize) {
        let most = (Self::content(count) - Self::list(count).h).max(0.0);
        self.scroll.set(offset.clamp(0.0, most));
        self.repaint();
    }

    /// The place in the grid under the pointer. `None` outside of the window.
    fn slot(&self, at: Position, count: usize) -> Option<usize> {
        let (width, height) = size(count);
        if !rect(0.0, 0.0, width, height).inset(-6.0, -6.0).contains(at) || count == 0 {
            return None;
        }
        let columns = columns(count);
        let column = (((at.0 - PADDING) / TILE.0).max(0.0) as usize).min(columns - 1);
        let row = ((at.1 - TITLE + self.scroll.get()) / TILE.1).max(0.0) as usize;
        Some((row * columns + column).min(count - 1))
    }

    /// Which app is shown at which place, while one of them is held over another.
    fn order(&self, count: usize) -> Vec<usize> {
        let mut order: Vec<usize> = (0..count).collect();
        if let (Some(at), Some((held, _))) = (self.drag.get(), self.pressed.get())
            && let Some(to) = self.slot(at, count)
            && held < count
        {
            let app = order.remove(held);
            order.insert(to, app);
        }
        order
    }

    fn drag_to(&self, at: Position) {
        let Some((index, from)) = self.pressed.get() else { return };
        if self.drag.get().is_none() && (at.0 - from.0).abs() < 5.0 && (at.1 - from.1).abs() < 5.0 {
            return;
        }
        self.drag.set(Some(at));
        let apps = self.apps();
        let inside = self.slot(at, apps.len()).is_some();
        if inside {
            self.ghost.take();
        } else if let Some(ghost) = &*self.ghost.borrow() {
            ghost.follow();
        } else if let (Some(app), Some(desktop)) = (apps.get(index), self.desktop.upgrade()) {
            let icon = desktop.picture_now(app);
            let ghost = Ghost::new(icon, '\u{E7C3}', &desktop.title(app))
                .inspect_err(|error| tracing::debug!(%error, "nothing hangs on the pointer"));
            self.ghost.replace(ghost.ok());
        }
        self.repaint();
    }

    fn release(&self, over: Option<&Id>) {
        let Some((index, _)) = self.pressed.take() else { return };
        self.ghost.take();
        let apps = self.apps();
        let Some(desktop) = self.desktop.upgrade() else { return };
        let Some(app) = apps.get(index) else { return };
        let Some(at) = self.drag.take() else {
            if over == Some(&Id::App(index)) {
                self.start(app);
            }
            return;
        };
        match self.slot(at, apps.len()) {
            Some(to) => {
                let rest: Vec<&Entry> =
                    apps.iter().filter(|other| other.path != app.path).collect();
                let before = rest.get(to).map(|entry| key_of(entry));
                desktop.reorder(self.id, &key_of(app), before.as_deref());
                self.repaint();
            }
            None => desktop.take_out(self.id, &key_of(app), Some(cursor())),
        }
    }

    fn start(&self, app: &Entry) {
        if let Some(desktop) = self.desktop.upgrade() {
            desktop.launch(&app.path);
            desktop.close_panel();
        }
    }

    fn start_rename(&self) {
        let Some(desktop) = self.desktop.upgrade() else { return };
        self.name.set(&desktop.folder_name(self.id));
        self.name.select_all();
        self.renaming.set(true);
        self.repaint();
    }

    pub fn commit_rename(&self) {
        if self.renaming.replace(false)
            && let Some(desktop) = self.desktop.upgrade()
        {
            desktop.rename_folder(self.id, self.name.text().trim());
        }
        self.repaint();
    }

    fn menu(&self, index: usize) {
        let apps = self.apps();
        let (Some(app), Some(desktop)) = (apps.get(index), self.desktop.upgrade()) else { return };
        let extension = app.extension();
        let mut items = vec![Item::new(OPEN, "Open").glyph('\u{E8E5}')];
        if ["exe", "bat", "cmd", "msi", "lnk"].contains(&extension.as_str()) {
            items.push(Item::new(ELEVATED, "Run as administrator").glyph('\u{E7EF}'));
        }
        if extension == "lnk" {
            items.push(Item::new(LOCATION, "Open file location").glyph('\u{E838}'));
        }
        items.extend([
            Item::separator(),
            Item::new(TAKE_OUT, "Move to the desktop").glyph('\u{E8A7}'),
            Item::new(DELETE, "Delete").glyph('\u{E74D}').enabled(!app.is_shell),
            Item::separator(),
            Item::new(PROPERTIES, "Properties").glyph('\u{E90F}'),
        ]);
        self.busy.set(true);
        let choice = menu::show(items, cursor(), false);
        self.busy.set(false);
        let path: PathBuf = app.path.clone();
        match choice {
            Some(OPEN) => return self.start(app),
            Some(ELEVATED) => desktop.invoke_on(&path, "runas"),
            Some(LOCATION) => desktop.open_location_of(path),
            Some(TAKE_OUT) => return desktop.take_out(self.id, &key_of(app), None),
            Some(DELETE) => desktop.recycle(path),
            Some(PROPERTIES) => desktop.invoke_on(&path, "properties"),
            _ => {}
        }
        // SAFETY: no arguments. The click that closed the menu may have been elsewhere.
        let in_front = unsafe { GetForegroundWindow() } == self.hwnd.get();
        if choice.is_some() || !in_front {
            desktop.close_panel();
        }
    }

    fn key(&self, key: VIRTUAL_KEY) -> bool {
        if self.renaming.get() {
            match key {
                VK_RETURN => self.commit_rename(),
                VK_ESCAPE => self.renaming.set(false),
                _ => return self.name.key(key) != Reaction::Ignored,
            }
            return true;
        }
        let apps = self.apps();
        let count = apps.len();
        let step = |by: isize| {
            let at = self
                .chosen
                .get()
                .map_or(0, |at| at.saturating_add_signed(by).min(count.saturating_sub(1)));
            self.chosen.set(Some(at));
            let tile = self.tile(at, count);
            let list = Self::list(count);
            let up = (list.y - tile.y).max(0.0);
            let down = (tile.bottom() - list.bottom()).max(0.0);
            self.scroll_to(self.scroll.get() - up + down, count);
        };
        match key {
            VK_LEFT => step(-1),
            VK_RIGHT => step(1),
            VK_UP => step(-(columns(count) as isize)),
            VK_DOWN => step(columns(count) as isize),
            VK_F2 => self.start_rename(),
            VK_RETURN => {
                if let Some(app) = self.chosen.get().and_then(|at| apps.get(at)) {
                    self.start(app);
                }
            }
            VK_ESCAPE => {
                if let Some(desktop) = self.desktop.upgrade() {
                    desktop.close_panel();
                }
            }
            _ => return false,
        }
        true
    }

    fn draw_app(
        &self,
        p: &mut Painter<'_, Id>,
        desktop: &Icons,
        app: &Entry,
        index: usize,
        at: Rect,
    ) {
        let place = at.inset(3.0, 3.0);
        let touch = p.zone(place, Id::App(index));
        let lit = touch.hovered || self.chosen.get() == Some(index);
        let light = p.spring(("light", &app.path), f32::from(lit), Feel::SNAPPY).clamp(0.0, 1.0);
        let push = p.spring(("push", &app.path), f32::from(touch.pressed), Feel::BOUNCY);
        p.glass(place, 16.0, 0.9 * light);
        let size = desktop.icon_in_panel();
        let icon = rect(place.x, place.y + 8.0, place.w, size).middle(size, size);
        let icon = icon.inset(2.0 * push, 2.0 * push);
        desktop.draw_small(p, app, icon, 1.0);
        let name = desktop.title(app);
        let top = place.y + size + 14.0;
        let area = rect(place.x + 3.0, top, place.w - 6.0, place.bottom() - top - 3.0);
        // One line stands right below the picture, where the first of two would be.
        let one = p.text_width(&name, theme::CAPTION) <= area.w || !name.contains([' ', '-']);
        let area = Rect { h: if one { 16.0 } else { area.h.min(32.0) }, ..area };
        p.paragraph(area, &name, theme::CAPTION, theme::text(), Align::Center, 2);
    }
}

const OPEN: u32 = 1;
const ELEVATED: u32 = 2;
const LOCATION: u32 = 3;
const TAKE_OUT: u32 = 4;
const DELETE: u32 = 5;
const PROPERTIES: u32 = 6;

impl View for Panel {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let area = p.area();
        p.zone(area, Id::Blank);
        let Some(desktop) = self.desktop.upgrade() else { return };
        let apps = self.apps();
        let count = apps.len();

        let title = rect(PADDING, 9.0, area.w - 2.0 * PADDING, TITLE - 12.0);
        if self.renaming.get() {
            p.zone(title, Id::Name);
            p.well(title, 10.0, 0.4);
            p.stroke(title, 10.0, theme::accent());
            self.name.draw(p, title.inset(9.0, 0.0), theme::STRONG, "Folder", true);
        } else {
            let color = p.plain(title, Id::Name, theme::text());
            p.label(title, &desktop.folder_name(self.id), theme::STRONG, color, Align::Center);
        }

        let list = Self::list(count);
        let held = self.drag.get().and(self.pressed.get()).map(|(index, _)| index);
        p.clipped(rect(0.0, list.y, area.w, list.h), |p| {
            for (slot, index) in self.order(count).into_iter().enumerate() {
                if held == Some(index) {
                    continue;
                }
                let app = &apps[index];
                let to = self.tile(slot, count);
                // Scrolling is not a movement of its own, so it is left out of the spring.
                let scroll = self.scroll.get();
                let place = p.glide(("app", rs_ui::motion::key(&app.path)), to.offset(0.0, scroll));
                self.draw_app(p, &desktop, app, index, place.offset(0.0, -scroll));
            }
        });
        if let (Some(index), Some((x, y))) = (held, self.drag.get())
            && self.slot((x, y), count).is_some()
            && let Some(app) = apps.get(index)
        {
            let size = desktop.icon_in_panel() * 1.12;
            desktop.draw_small(p, app, rect(x, y, 0.0, 0.0).middle(size, size), 0.95);
        }
        let bar = rect(area.x, list.y, area.w - 3.0, list.h);
        p.scroll_bar(bar, self.scroll.get(), Self::content(count), Id::Bar);
    }

    fn input(&self, _: HWND, input: Input<Id>) {
        let deaf = self.born.elapsed() < DEAF;
        match input {
            Input::Press { .. } if deaf => {}
            Input::Press { id: Some(Id::Name), at, .. } if self.renaming.get() => {
                self.point(at, false);
            }
            Input::Press { id, button, at, .. } => {
                self.commit_rename();
                if let (Some(Id::App(index)), Button::Left) = (id, button) {
                    self.pressed.set(Some((index, at)));
                }
            }
            Input::Move { at, held: Some(Id::App(_)) } => self.drag_to(at),
            Input::Move { at, held: Some(Id::Name) } if self.renaming.get() => self.point(at, true),
            Input::Move { at, held: Some(Id::Bar) } => {
                let count = self.apps().len();
                let list = Self::list(count);
                self.scroll_to(
                    rs_ui::painter::scroll_offset(list, at.1, Self::content(count)),
                    count,
                );
            }
            Input::Click { id: Id::App(index), button: Button::Right, .. } => self.menu(index),
            Input::Click { id: Id::Name, button: Button::Left, .. }
                if !deaf && !self.renaming.get() =>
            {
                self.start_rename();
            }
            Input::Release { over, button: Button::Left, .. } => self.release(over.as_ref()),
            Input::Wheel { notches, sideways: false, .. } => {
                let count = self.apps().len();
                self.scroll_to(self.scroll.get() - notches * 70.0, count);
            }
            _ => {}
        }
    }

    fn outside(&self, _: HWND) {
        if let Some(desktop) = self.desktop.upgrade() {
            desktop.close_panel();
        }
    }

    fn message(&self, _: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ACTIVATE if (w.0 & 0xffff) as u32 == WA_INACTIVE && !self.busy.get() => {
                if let Some(desktop) = self.desktop.upgrade() {
                    desktop.close_panel();
                }
                None
            }
            WM_KEYDOWN if self.key(VIRTUAL_KEY(w.0 as u16)) => {
                self.repaint();
                Some(LRESULT(0))
            }
            WM_CHAR if self.renaming.get() => {
                self.name.character(w.0 as u16);
                self.repaint();
                Some(LRESULT(0))
            }
            _ => None,
        }
    }
}

impl Panel {
    fn point(&self, at: Position, extend: bool) {
        let scale = Screen::at(cursor()).scale;
        self.name.point(at.0 - PADDING - 9.0, theme::STRONG, scale, extend);
        self.repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_grows_with_the_apps_and_stays_on_the_screen() {
        assert_eq!((columns(2), columns(9), columns(10), columns(40)), (2, 3, 4, 5));
        assert!(size(40).1 == size(20).1 && size(9).1 > size(6).1);
        let whole = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let screen = Screen { rect: whole, work: RECT { bottom: 1020, ..whole }, scale: 1.0 };
        for (x, y) in [(40, 40), (1900, 1000), (960, 500)] {
            let icon = RECT { left: x - 20, top: y - 20, right: x + 20, bottom: y + 20 };
            let (RECT { left, top, right, bottom }, side) = place(&screen, icon, 9);
            assert!(if side == Edge::Left { left > icon.right } else { right < icon.left });
            assert!(left >= 0 && top >= 0 && right <= 1920 && bottom <= 1020);
        }
    }
}
