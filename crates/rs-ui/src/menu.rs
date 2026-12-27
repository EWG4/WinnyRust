//! Context menus in the style of everything else, with submenus and keyboard control.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use rs_ipc::config::Edge;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{
            VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
        },
        WindowsAndMessaging::{
            DispatchMessageW, GetForegroundWindow, GetMessageW, IsWindow, MSG, PostQuitMessage,
            SetForegroundWindow, TranslateMessage, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_KEYDOWN,
            WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_NCLBUTTONDOWN, WM_NCRBUTTONDOWN, WM_QUIT,
            WM_RBUTTONDOWN, WM_SYSKEYDOWN,
        },
    },
};

use crate::{
    geometry::{Rect, rect},
    image::Icon,
    monitor::Screen,
    motion::Feel,
    painter::{Align, Painter},
    text::Text,
    theme,
    view::{Input, View, ViewOptions, ViewWindow, content_rect, request_repaint},
};

const ROW: f32 = 32.0;
const SEPARATOR: f32 = 9.0;
const PADDING: f32 = 7.0;
const GLYPH: f32 = 36.0;

#[derive(Debug, Clone, Default)]
pub struct Item {
    id: u32,
    label: String,
    glyph: Option<char>,
    /// Instead of the glyph, such as the one of another program.
    icon: Option<Icon>,
    hint: String,
    disabled: bool,
    checked: bool,
    danger: bool,
    separator: bool,
    children: Vec<Item>,
}

impl Item {
    /// `id` is what [`show`] returns, and must not be 0.
    pub fn new(id: u32, label: impl Into<String>) -> Self {
        Self { id, label: label.into(), ..Self::default() }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn is_separator(&self) -> bool {
        self.separator
    }

    pub fn separator() -> Self {
        Self { separator: true, disabled: true, ..Self::default() }
    }

    pub fn submenu(label: impl Into<String>, children: Vec<Item>) -> Self {
        Self { label: label.into(), disabled: children.is_empty(), children, ..Self::default() }
    }

    pub fn glyph(mut self, glyph: char) -> Self {
        self.glyph = Some(glyph);
        self
    }

    pub fn icon(mut self, icon: Option<Icon>) -> Self {
        self.icon = icon;
        self
    }

    /// The keyboard shortcut, shown at the right.
    pub fn hint(mut self, hint: &str) -> Self {
        self.hint = hint.to_owned();
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.disabled = !enabled;
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    fn height(&self) -> f32 {
        if self.separator { SEPARATOR } else { ROW }
    }
}

/// Shared by all levels of one open menu.
#[derive(Default)]
struct Session {
    levels: RefCell<Vec<ViewWindow<Level>>>,
    choice: Cell<Option<u32>>,
    done: Cell<bool>,
}

struct Level {
    session: Rc<Session>,
    depth: usize,
    items: Vec<Item>,
    selected: Cell<Option<usize>>,
    screen: Screen,
}

thread_local! {
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

/// Whether a menu of this thread is on the screen.
pub fn is_open() -> bool {
    OPEN.get()
}

/// Shows a menu at `at` and waits for the choice. Runs its own message loop, so the caller must
/// not hold any `RefCell` borrow. With `above`, the menu ends at `at` instead of starting there.
pub fn show(items: Vec<Item>, at: POINT, above: bool) -> Option<u32> {
    show_at(items, at, |screen, (_, height)| {
        let over = above || at.y + height > screen.rect.bottom;
        (at.x, if over { at.y - height } else { at.y })
    })
}

/// The same next to a bar whose inner edge is at `anchor`.
pub fn show_beside(items: Vec<Item>, anchor: POINT, bar: Edge) -> Option<u32> {
    show_at(items, anchor, |screen, size| {
        let place = screen.next_to(anchor, size, bar, screen.px(6.0));
        (place.left, place.top)
    })
}

fn show_at(
    items: Vec<Item>,
    at: POINT,
    place: impl FnOnce(&Screen, (i32, i32)) -> (i32, i32),
) -> Option<u32> {
    if items.is_empty() {
        return None;
    }
    let screen = Screen::at(at);
    let session = Rc::new(Session::default());
    let (width, height) = size(&items, screen.scale);
    let (width, height) = (screen.px(width), screen.px(height));
    let corner = place(&screen, (width, height));
    open(&session, 0, items, screen, corner, (width, height))?;
    let root = session.levels.borrow().first().map(ViewWindow::hwnd)?;
    // SAFETY: handles are passed by value. The menu has to be in front to notice a click
    // elsewhere and to get the keyboard.
    let before = unsafe {
        let before = GetForegroundWindow();
        let _ = SetForegroundWindow(root);
        before
    };
    OPEN.set(true);
    run(&session);
    OPEN.set(false);
    // SAFETY: as above. Hand the focus back, unless the user already clicked into another window.
    unsafe {
        let ours =
            session.levels.borrow().iter().any(|level| level.hwnd() == GetForegroundWindow());
        if ours && IsWindow(Some(before)).as_bool() {
            let _ = SetForegroundWindow(before);
        }
    }
    let levels = session.levels.take();
    let choice = session.choice.get();
    if choice.is_some() {
        // What was chosen may keep this thread busy, and a menu that fades would stay until then.
        drop(levels);
    } else {
        levels.into_iter().for_each(ViewWindow::fade_out);
    }
    choice
}

fn size(items: &[Item], scale: f32) -> (f32, f32) {
    let height: f32 = items.iter().map(Item::height).sum();
    let widest = Text::get().map_or(0.0, |text| {
        items
            .iter()
            .map(|item| {
                let hint = text.width(&item.hint, theme::CAPTION, scale);
                let gap = if item.hint.is_empty() { 0.0 } else { 28.0 };
                text.width(&item.label, theme::BODY, scale) + hint + gap
            })
            .fold(0.0, f32::max)
    });
    ((widest + GLYPH + 46.0).clamp(170.0, 460.0), height + 2.0 * PADDING)
}

fn open(
    session: &Rc<Session>,
    depth: usize,
    items: Vec<Item>,
    screen: Screen,
    (left, top): (i32, i32),
    (width, height): (i32, i32),
) -> Option<()> {
    let area = screen.rect;
    let left = left.min(area.right - width).max(area.left);
    let top = top.min(area.bottom - height).max(area.top);
    let place = RECT { left, top, right: left + width, bottom: top + height };
    let level =
        Level { session: Rc::clone(session), depth, items, selected: Cell::new(None), screen };
    let options = ViewOptions::popup("rs-menu", place, screen.scale).round(16.0);
    let options = if depth == 0 { options.focused() } else { options };
    let window = ViewWindow::create(&options, Rc::new(level))
        .inspect_err(|error| tracing::warn!(%error, "could not open a menu"))
        .ok()?;
    window.animate_in(true);
    window.show();
    session.levels.borrow_mut().push(window);
    Some(())
}

fn run(session: &Session) {
    let mut msg = MSG::default();
    while !session.done.get() {
        // SAFETY: `msg` is a valid out-pointer; dispatching a message we just received is sound.
        unsafe {
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                if msg.message == WM_QUIT {
                    PostQuitMessage(msg.wParam.0 as i32); // for the outer loop
                }
                return;
            }
            let ours = session.levels.borrow().iter().any(|level| level.hwnd() == msg.hwnd);
            match msg.message {
                WM_KEYDOWN | WM_SYSKEYDOWN => key(session, VIRTUAL_KEY(msg.wParam.0 as u16)),
                WM_CHAR | WM_KEYUP => {}
                // Windows of this thread that never become active, such as the bar.
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN
                | WM_NCRBUTTONDOWN
                    if !ours =>
                {
                    return;
                }
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}

fn key(session: &Session, key: VIRTUAL_KEY) {
    let Some((level, hwnd)) =
        session.levels.borrow().last().map(|level| (Rc::clone(level.view()), level.hwnd()))
    else {
        return;
    };
    match key {
        VK_ESCAPE | VK_LEFT if level.depth > 0 => session.close_below(level.depth),
        VK_ESCAPE => session.done.set(true),
        VK_DOWN | VK_UP => level.step(hwnd, key == VK_DOWN),
        VK_RETURN | VK_SPACE | VK_RIGHT => {
            if let Some(index) = level.selected.get() {
                let deeper = !level.items[index].children.is_empty();
                if deeper || key != VK_RIGHT {
                    level.choose(index);
                }
                if deeper
                    && let Some((next, hwnd)) = session
                        .levels
                        .borrow()
                        .last()
                        .map(|level| (Rc::clone(level.view()), level.hwnd()))
                {
                    next.step(hwnd, true);
                }
            }
        }
        _ => {}
    }
}

impl Session {
    /// Closes the level `depth` and everything opened from it.
    fn close_below(&self, depth: usize) {
        let mut levels = self.levels.borrow_mut();
        let closed =
            if levels.len() > depth.max(1) { levels.split_off(depth.max(1)) } else { Vec::new() };
        drop(levels);
        closed.into_iter().for_each(ViewWindow::fade_out);
    }
}

impl Level {
    fn rows(&self, width: f32) -> impl Iterator<Item = Rect> {
        let mut y = PADDING;
        self.items.iter().map(move |item| {
            let row = rect(PADDING, y, width - 2.0 * PADDING, item.height());
            y += item.height();
            row
        })
    }

    fn step(&self, hwnd: HWND, down: bool) {
        let count = self.items.len();
        let mut index = self.selected.get().unwrap_or(if down { count - 1 } else { 0 });
        for _ in 0..count {
            index = if down { (index + 1) % count } else { (index + count - 1) % count };
            if !self.items[index].disabled {
                self.selected.set(Some(index));
                break;
            }
        }
        request_repaint(hwnd);
    }

    fn choose(&self, index: usize) {
        let item = &self.items[index];
        if item.disabled {
            return;
        }
        if item.children.is_empty() {
            self.session.choice.set(Some(item.id));
            self.session.done.set(true);
        } else {
            self.open_children(index);
        }
    }

    fn open_children(&self, index: usize) {
        self.session.close_below(self.depth + 1);
        let hwnd = self.session.levels.borrow().get(self.depth).map(ViewWindow::hwnd);
        let Some(place) = hwnd.map(content_rect) else { return };
        let items = self.items[index].children.clone();
        let (width, height) = size(&items, self.screen.scale);
        let (width, height) = (self.screen.px(width), self.screen.px(height));
        let Some(row) = self.rows(100.0).nth(index) else { return };
        let gap = self.screen.px(2.0);
        let right = place.right - gap;
        let left =
            if right + width > self.screen.rect.right { place.left + gap - width } else { right };
        let top = place.top + self.screen.px(row.y - PADDING);
        open(&self.session, self.depth + 1, items, self.screen, (left, top), (width, height));
    }
}

impl View for Level {
    type Id = usize;

    fn draw(&self, painter: &mut Painter<'_, usize>) {
        painter.background();
        let width = painter.area().w;
        for (index, (item, row)) in self.items.iter().zip(self.rows(width)).enumerate() {
            if item.separator {
                painter.divider(row.x + 6.0, row.center().1, row.w - 12.0);
                continue;
            }
            painter.zone(row, index);
            let selected = self.selected.get() == Some(index) && !item.disabled;
            let light = painter.spring(("row", index), f32::from(selected), Feel::SNAPPY);
            let piece = if item.danger { theme::danger().alpha(0.75) } else { theme::piece() };
            painter.tinted_glass(row.inset(0.0, 1.0), 10.0, piece, light);
            let share = if item.danger { light } else { 0.0 };
            let color = theme::text_on(theme::danger(), share);
            let color = if item.disabled { theme::disabled() } else { color };
            let glyph = if item.checked { Some('\u{E73E}') } else { item.glyph };
            if let Some(glyph) = glyph {
                painter.glyph(rect(row.x, row.y, GLYPH, row.h), glyph, 14.0, color);
            } else if let Some(icon) = &item.icon {
                let place = rect(row.x, row.y, GLYPH, row.h).middle(16.0, 16.0);
                painter.icon(place, icon, if item.disabled { 0.4 } else { 1.0 });
            }
            let text = row.skip_left(GLYPH).skip_right(12.0);
            let hint =
                painter.label(text, &item.hint, theme::CAPTION, theme::faint(), Align::Right);
            let label = text.skip_right(if hint > 0.0 { hint + 10.0 } else { 14.0 });
            painter.label(label, &item.label, theme::BODY, color, Align::Left);
            if !item.children.is_empty() {
                let arrow = rect(row.right() - 26.0, row.y, 20.0, row.h);
                painter.glyph(arrow, '\u{E76C}', 9.0, theme::muted());
            }
        }
    }

    fn input(&self, hwnd: HWND, input: Input<usize>) {
        match input {
            Input::Hover(Some(index)) => {
                if self.selected.replace(Some(index)) != Some(index) {
                    request_repaint(hwnd);
                    if self.items[index].children.is_empty() {
                        self.session.close_below(self.depth + 1);
                    } else if !self.items[index].disabled {
                        self.open_children(index);
                    }
                }
            }
            // Stays selected while the pointer is on the submenu it opened.
            Input::Hover(None) => {
                if self.session.levels.borrow().len() <= self.depth + 1 {
                    self.selected.set(None);
                    request_repaint(hwnd);
                }
            }
            Input::Click { id, .. } if self.items[id].children.is_empty() => {
                self.choose(id);
            }
            _ => {}
        }
    }

    fn outside(&self, _: HWND) {
        self.session.done.set(true);
    }

    fn message(&self, _: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg == WM_ACTIVATE && (w.0 & 0xffff) as u32 == WA_INACTIVE {
            self.session.done.set(true);
        }
        None
    }
}
