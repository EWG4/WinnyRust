//! Alt+Tab: all windows with live pictures, the last used one first.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use rs_ui::{
    geometry::{Rect, rect},
    image::Icon,
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Button, Input, View, ViewOptions, ViewWindow, content_rect, request_repaint},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, VIRTUAL_KEY, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_MENU,
            VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
        },
        WindowsAndMessaging::{
            GetWindowPlacement, PostMessageW, SetForegroundWindow, WA_INACTIVE, WINDOWPLACEMENT,
            WM_ACTIVATE, WM_CLOSE, WM_KEYDOWN, WM_SYSCHAR, WM_SYSKEYDOWN,
        },
    },
};

use crate::{
    monitors::Monitor,
    preview::{Thumbnail, thumbnail},
};

const TITLE: f32 = 34.0;
const PADDING: f32 = 8.0;
const EDGE: f32 = 18.0;
const GAP: f32 = 8.0;
/// The height of a picture, if there is room.
const PICTURE: f32 = 150.0;
const SMALLEST: f32 = 60.0;
/// The row with the desktops, and one of them.
const DESKTOPS: f32 = 52.0;
const DESKTOP: f32 = 124.0;
/// From here on, a number means a desktop and not a window.
const FIRST_DESKTOP: usize = 1000;

#[derive(Debug, Clone)]
pub struct Entry {
    pub hwnd: HWND,
    pub title: String,
    pub icon: Option<Icon>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Activate(HWND),
    Close(HWND),
    /// Goes to this virtual desktop. One more than there are makes a new one.
    Desktop(usize),
    CloseDesktop(usize),
    Cancel,
}

/// Width divided by height of a window, also of a minimized one.
fn shape(hwnd: HWND) -> f32 {
    let mut placement =
        WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    // SAFETY: `placement` has its size set; a stale handle fails.
    let _ = unsafe { GetWindowPlacement(hwnd, &mut placement) };
    let RECT { left, top, right, bottom } = placement.rcNormalPosition;
    if bottom - top < 10 { 1.6 } else { (right - left) as f32 / (bottom - top) as f32 }
}

fn centered(area: RECT, width: i32, height: i32) -> RECT {
    let left = (area.left + area.right - width) / 2;
    let top = (area.top + area.bottom - height) / 2;
    RECT { left, top, right: left + width, bottom: top + height }
}

/// The size of the card and the place of each window in it. Rows are centered.
fn layout(shapes: &[f32], most: (f32, f32)) -> ((f32, f32), Vec<Rect>) {
    let mut picture = PICTURE;
    loop {
        let width = |shape: f32| {
            (shape * picture).clamp(110.0f32.min(picture * 1.4), picture * 2.0) + 2.0 * PADDING
        };
        let mut rows: Vec<Vec<f32>> = vec![Vec::new()];
        let mut used = 0.0;
        for &shape in shapes {
            let width = width(shape);
            if used + width > most.0 - 2.0 * EDGE && used > 0.0 {
                rows.push(Vec::new());
                used = 0.0;
            }
            used += width + GAP;
            if let Some(row) = rows.last_mut() {
                row.push(width);
            }
        }
        let height = TITLE + picture + PADDING;
        let total = rows.len() as f32 * (height + GAP) - GAP + 2.0 * EDGE;
        if total > most.1 && picture > SMALLEST {
            // Smaller pictures, until everything fits.
            picture *= 0.9;
            continue;
        }
        let of = |row: &Vec<f32>| row.iter().sum::<f32>() + GAP * (row.len().max(1) - 1) as f32;
        let widest = rows.iter().map(of).fold(0.0, f32::max);
        let mut places = Vec::with_capacity(shapes.len());
        for (index, row) in rows.iter().enumerate() {
            let mut x = EDGE + (widest - of(row)) / 2.0;
            for &width in row {
                places.push(rect(x, EDGE + index as f32 * (height + GAP), width, height));
                x += width + GAP;
            }
        }
        return ((widest + 2.0 * EDGE, total), places);
    }
}

/// The window in the next row whose middle is closest.
fn beside(places: &[Rect], from: usize, down: bool) -> usize {
    let here = places[from];
    let rows = |place: &&Rect| if down { place.y > here.y + 1.0 } else { place.y < here.y - 1.0 };
    let next = places.iter().filter(rows).map(|place| place.y);
    let row = if down { next.reduce(f32::min) } else { next.reduce(f32::max) };
    let Some(row) = row else { return from };
    let away = |place: &Rect| (place.center().0 - here.center().0).abs();
    (0..places.len())
        .filter(|&index| places[index].y == row)
        .min_by(|&a, &b| away(&places[a]).total_cmp(&away(&places[b])))
        .unwrap_or(from)
}

struct Tiles {
    app: HWND,
    message: u32,
    entries: Vec<Entry>,
    places: Vec<Rect>,
    /// The current virtual desktop and how many there are. Only in the overview.
    desktops: Option<(usize, usize)>,
    chosen: Cell<usize>,
    outcome: RefCell<Option<Outcome>>,
}

pub struct Switcher {
    // Released before the window they draw into.
    thumbnails: Vec<Thumbnail>,
    window: ViewWindow<Tiles>,
}

impl Switcher {
    /// `message` is posted to `app` when the user has decided.
    pub fn show(
        app: HWND,
        message: u32,
        entries: Vec<Entry>,
        chosen: usize,
        desktops: Option<(usize, usize)>,
        monitor: &Monitor,
    ) -> windows::core::Result<Self> {
        let screen = monitor.screen();
        let points = |pixels: i32| pixels as f32 / screen.scale;
        let area = screen.work;
        let most = (points(area.right - area.left) * 0.86, points(area.bottom - area.top) * 0.84);
        let shapes: Vec<f32> = entries.iter().map(|entry| shape(entry.hwnd)).collect();
        let ((mut width, mut height), mut places) = layout(&shapes, most);
        if let Some((_, count)) = desktops {
            // A row of its own above the windows.
            let wide = width.max((count + 1) as f32 * DESKTOP + 2.0 * EDGE).max(420.0);
            for place in &mut places {
                *place = place.offset((wide - width) / 2.0, DESKTOPS);
            }
            (width, height) = (wide, height.max(EDGE + 60.0) + DESKTOPS);
        }
        let (width, height) = (screen.px(width), screen.px(height));
        let place = centered(area, width, height);
        let view = Rc::new(Tiles {
            app,
            message,
            entries,
            places,
            desktops,
            chosen: Cell::new(chosen),
            outcome: RefCell::default(),
        });
        let options =
            ViewOptions::popup("rs-bar-switcher", place, screen.scale).round(30.0).focused();
        let window = ViewWindow::create(&options, Rc::clone(&view))?;
        let margin = window.margin();
        let thumbnails = view
            .entries
            .iter()
            .zip(&view.places)
            .filter_map(|(entry, place)| {
                let RECT { left, top, right, bottom } = picture(*place).to_pixels(screen.scale);
                // Thumbnails count from the window, which has a shadow around the content.
                let area = RECT {
                    left: left + margin,
                    top: top + margin,
                    right: right + margin,
                    bottom: bottom + margin,
                };
                thumbnail(window.hwnd(), entry.hwnd, area)
            })
            .collect();
        window.animate_in(false);
        window.show();
        // Keys belong here now, and so does letting go of Alt, which would open the menu of the
        // window behind.
        // SAFETY: our own live window.
        let _ = unsafe { SetForegroundWindow(window.hwnd()) };
        Ok(Self { thumbnails, window })
    }

    pub fn hwnd(&self) -> HWND {
        self.window.hwnd()
    }

    /// To the middle of a screen that has changed: a game in front goes back to the resolution of
    /// the desktop once the switcher has the keyboard.
    pub fn center(&self, monitor: &Monitor) {
        let RECT { left, top, right, bottom } = content_rect(self.window.hwnd());
        self.window.place(centered(monitor.work, right - left, bottom - top));
    }

    pub fn choose(&self, index: usize) {
        self.window.view().chosen.set(index);
        self.window.repaint();
    }

    pub fn chosen(&self) -> usize {
        self.window.view().chosen.get()
    }

    pub fn take_outcome(&self) -> Option<Outcome> {
        self.window.view().outcome.take()
    }

    /// The pictures go at once, the card fades.
    pub fn close(self) {
        let Self { thumbnails, window } = self;
        drop(thumbnails);
        window.fade_out();
    }
}

pub fn alt_is_down() -> bool {
    // SAFETY: no pointers are passed.
    unsafe { GetAsyncKeyState(VK_MENU.0.into()) as u16 & 0x8000 != 0 }
}

fn picture(place: Rect) -> Rect {
    rect(place.x + PADDING, place.y + TITLE, place.w - 2.0 * PADDING, place.h - TITLE - PADDING)
}

impl Tiles {
    fn decide(&self, outcome: Outcome) {
        self.outcome.replace(Some(outcome));
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(self.app), self.message, WPARAM(0), LPARAM(0)) };
    }

    fn key(&self, key: VIRTUAL_KEY) -> bool {
        let (at, count) = (self.chosen.get(), self.entries.len());
        if count == 0 {
            if key == VK_ESCAPE {
                self.decide(Outcome::Cancel);
            }
            return key == VK_ESCAPE;
        }
        // SAFETY: no pointers are passed.
        let shift = unsafe { GetAsyncKeyState(VK_SHIFT.0.into()) } as u16 & 0x8000 != 0;
        let next = match key {
            VK_LEFT => (at + count - 1) % count,
            VK_TAB if shift => (at + count - 1) % count,
            VK_RIGHT | VK_TAB => (at + 1) % count,
            VK_UP => beside(&self.places, at, false),
            VK_DOWN => beside(&self.places, at, true),
            VK_RETURN | VK_SPACE => {
                self.decide(Outcome::Activate(self.entries[at].hwnd));
                return true;
            }
            VK_DELETE => {
                self.decide(Outcome::Close(self.entries[at].hwnd));
                return true;
            }
            VK_ESCAPE => {
                self.decide(Outcome::Cancel);
                return true;
            }
            _ => return false,
        };
        self.chosen.set(next);
        true
    }
}

/// A window, and whether it is the close button on it.
type Id = (usize, bool);

impl Tiles {
    fn draw_desktops(&self, p: &mut Painter<'_, Id>) {
        let Some((current, count)) = self.desktops else { return };
        let total = count as f32 * DESKTOP + 44.0;
        let left = (p.area().w - total) / 2.0;
        let place = |index: usize| {
            rect(left + index as f32 * DESKTOP, EDGE - 4.0, DESKTOP - 6.0, DESKTOPS - 14.0)
        };
        let mark = p.glide("desktop", place(current));
        p.tinted_glass(mark, 16.0, theme::accent().alpha(0.8), 1.0);
        for index in 0..count {
            let id = FIRST_DESKTOP + index;
            let area = place(index);
            let touch = p.button(area, 16.0, (id, false));
            let color = if index == current { theme::on_accent() } else { theme::text() };
            let name = format!("Desktop {}", index + 1);
            p.label(area, &name, theme::CAPTION, color, Align::Center);
            if index != current {
                let close = rect(area.right() - 26.0, area.y + 7.0, 22.0, 22.0);
                let on_close = p.zone(close, (id, true));
                if on_close.hovered {
                    p.fill(close, 11.0, theme::danger());
                }
                if touch.hovered || on_close.hovered {
                    let color = theme::text_on(theme::danger(), f32::from(on_close.hovered));
                    p.glyph(close, '\u{E8BB}', 8.0, color);
                }
            }
        }
        let add = Rect { w: 38.0, ..place(count) };
        p.button(add, 16.0, (FIRST_DESKTOP + count, false));
        p.glyph(add, '\u{E710}', 13.0, theme::text());
    }
}

impl View for Tiles {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        self.draw_desktops(p);
        let chosen = self.chosen.get().min(self.places.len().saturating_sub(1));
        if let Some(&place) = self.places.get(chosen) {
            // One piece of glass that flows from window to window.
            let mark = p.glide("chosen", place);
            p.glass(mark, 20.0, 1.0);
            p.stroke(mark.inset(0.5, 0.5), 20.0, theme::accent());
        } else {
            let text = p.area().offset(0.0, DESKTOPS / 2.0);
            p.label(text, "No windows here", theme::BODY, theme::muted(), Align::Center);
        }
        for (index, (entry, &place)) in self.entries.iter().zip(&self.places).enumerate() {
            let touch = p.zone(place, (index, false));
            let close = rect(place.right() - 32.0, place.y + 4.0, 26.0, 26.0);
            let on_close = p.zone(close, (index, true));
            let hot = touch.hovered || on_close.hovered;
            let light = p.spring(("tile", index), f32::from(hot), Feel::SNAPPY);
            p.glass(place, 20.0, light.clamp(0.0, 1.0) * 0.6);
            let title = rect(place.x + 12.0, place.y, place.w - 20.0, TITLE);
            if let Some(icon) = &entry.icon {
                p.icon(rect(title.x, title.y, 18.0, title.h).middle(18.0, 18.0), icon, 1.0);
            }
            let text = title.skip_left(26.0).skip_right(if hot { 26.0 } else { 0.0 });
            let color = if index == chosen { theme::text() } else { theme::muted() };
            p.label(text, &entry.title, theme::CAPTION, color, Align::Left);
            if hot {
                if on_close.hovered {
                    p.fill(close, 13.0, theme::danger());
                }
                let color = theme::text_on(theme::danger(), f32::from(on_close.hovered));
                p.glyph(close, '\u{E8BB}', 9.0, color);
            }
            // Seen only where DWM has no picture: a window minimized since before we started.
            let picture = picture(place);
            p.fill(picture, 8.0, theme::surface());
            if let Some(icon) = &entry.icon {
                p.icon(picture.middle(44.0, 44.0), icon, 1.0);
            }
        }
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        match input {
            Input::Click { id: (index, on_close), button, .. } if index >= FIRST_DESKTOP => {
                let desktop = index - FIRST_DESKTOP;
                self.decide(if on_close || button == Button::Middle {
                    Outcome::CloseDesktop(desktop)
                } else {
                    Outcome::Desktop(desktop)
                });
            }
            Input::Click { id: (index, on_close), button, .. } => {
                let target = self.entries[index].hwnd;
                let closes = on_close || button == Button::Middle;
                self.decide(if closes {
                    Outcome::Close(target)
                } else {
                    Outcome::Activate(target)
                });
            }
            Input::Wheel { notches, .. } => {
                self.key(if notches > 0.0 { VK_LEFT } else { VK_RIGHT });
                request_repaint(hwnd);
            }
            _ => {}
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            // With Alt held, every key is a "system" key.
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if !self.key(VIRTUAL_KEY(w.0 as u16)) {
                    return None;
                }
                request_repaint(hwnd);
            }
            // Otherwise it beeps.
            WM_SYSCHAR => {}
            WM_ACTIVATE if (w.0 & 0xffff) as u32 == WA_INACTIVE => self.decide(Outcome::Cancel),
            WM_CLOSE => self.decide(Outcome::Cancel),
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_number_of_windows_fits() {
        let most = (1600.0, 860.0);
        for count in 1..60 {
            let shapes: Vec<f32> = (0..count).map(|index| 0.5 + (index % 5) as f32 * 0.6).collect();
            let ((width, height), places) = layout(&shapes, most);
            assert_eq!(places.len(), count);
            assert!(width <= most.0 + 1.0, "{count}: {width}");
            assert!(height <= most.1 || picture(places[0]).h < SMALLEST, "{count}: {height}");
            let inside = |place: &Rect| place.right() <= width && place.bottom() <= height;
            assert!(places.iter().all(inside));
        }
    }

    #[test]
    fn up_and_down() {
        let row = |y: f32, xs: &[f32]| xs.iter().map(|&x| rect(x, y, 90.0, 50.0)).collect();
        let mut places: Vec<Rect> = row(0.0, &[0.0, 100.0, 200.0]);
        places.extend::<Vec<Rect>>(row(60.0, &[50.0, 160.0]));
        assert_eq!(beside(&places, 0, true), 3);
        assert_eq!(beside(&places, 2, true), 4);
        assert_eq!(beside(&places, 4, false), 2);
        assert_eq!((beside(&places, 1, false), beside(&places, 3, true)), (1, 3));
    }

    /// `RS_PICTURES=folder cargo test -p rs-bar -- --ignored pictures`
    #[test]
    #[ignore = "needs a folder for the pictures"]
    fn pictures_of_the_switcher() {
        let titles = ["Files", "Notes about liquid glass - Editor", "Task Manager", "مشروع"];
        let shapes = [1.6, 0.8, 1.7, 1.3];
        let ((width, height), places) = layout(&shapes, (1200.0, 700.0));
        let entries = titles
            .map(|title| Entry { hwnd: HWND::default(), title: title.into(), icon: None })
            .into();
        let view = Rc::new(Tiles {
            app: HWND::default(),
            message: 0,
            entries,
            places,
            desktops: None,
            chosen: Cell::new(1),
            outcome: RefCell::default(),
        });
        let place =
            RECT { left: 100, top: 100, right: 100 + width as i32, bottom: 100 + height as i32 };
        let options = ViewOptions::popup("rs-switcher-test", place, 1.0).round(30.0);
        let window = ViewWindow::create(&options, view).unwrap();
        for _ in 0..40 {
            window.snapshot().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        let folder = std::path::PathBuf::from(std::env::var("RS_PICTURES").unwrap());
        window.save_picture(&folder.join("switcher.bmp")).unwrap();
    }
}
