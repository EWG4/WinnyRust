//! One bar on one monitor.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Instant,
};

use rs_ipc::{
    config::{BarStyle, Edge},
    protocol::{LauncherPage, Reservation, RunMode},
};
use rs_ui::{
    dragover::{self, Landing, Registration},
    geometry::{Color, Rect, rect},
    ghost::Ghost,
    glass,
    image::Icon,
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{
        Button, Input, View, ViewOptions, ViewWindow, content_rect, request_repaint, to_screen,
    },
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    UI::{
        Shell::{ABN_POSCHANGED, ABN_STATECHANGE},
        WindowsAndMessaging::{
            KillTimer, PostMessageW, SW_HIDE, SetTimer, ShowWindow, WM_APP, WM_CLOSE,
            WM_DPICHANGED, WM_TIMER,
        },
    },
};

use crate::{
    app::{WM_APP_COMMAND, WM_APP_REBUILD},
    audio::Volume,
    marks::Progress,
    monitors::{self, Monitor},
    reserve::Reserve,
    status::{Battery, Network, Status},
    tray::{Click, IconId, TrayIcon},
};

const WM_APP_APPBAR: u32 = WM_APP + 50;
/// Posted to the app window with the bar's handle in `wParam`.
pub const WM_APP_APPBAR_MOVED: u32 = WM_APP + 51;

const SLOT: f32 = 44.0;
const APP_ICON: f32 = 24.0;
const TRAY_ICON: f32 = 16.0;
const TRAY_SLOT: f32 = 34.0;
/// Between two highlights in the status area.
const TRAY_GAP: f32 = 4.0;
/// Around a floating bar.
const FLOAT_SIDE: f32 = 12.0;
pub const FLOAT_GAP: f32 = 8.0;
/// Above it, for its shadow.
const FLOAT_TOP: f32 = 6.0;
/// At the end of the bar, to show the desktop.
const CORNER: f32 = 8.0;

/// Cards that open from the status area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Sound,
    Network,
    Calendar,
    Overflow,
    /// Win+A.
    Quick,
    Notices,
    /// Win+V.
    Clips,
    /// Win+.
    Emoji,
    /// Win+Z.
    Layouts,
    /// Win+Y.
    Spaces,
}

/// Something the user asked for. Carried out by the app window. Points are screen positions at
/// the bar's inner edge.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Open(Slot),
    Menu(Slot, POINT),
    /// Start another instance.
    Launch(String),
    /// Moves the first program to the place of the second.
    Reorder(String, String),
    Launcher(LauncherPage),
    Widgets,
    StartMenu(POINT),
    BarMenu(POINT),
    Tray(IconId, Click),
    /// Puts the icons of this program behind the arrow.
    HideTray(String),
    Toggle(Panel, POINT),
    VolumeStep(f32),
    Mute,
    Language,
    ShowDesktop,
    /// All windows and desktops.
    Overview,
    /// Files hang over the button: brings its window up, without the keyboard.
    Raise(Slot),
    /// Files were dropped on the button.
    OpenWith(Slot, Vec<String>),
    Pin(Vec<String>),
    /// The pointer came to the edge where the bar hides.
    Reveal,
    /// The pointer rests on something with a name, or on nothing any more.
    Hover(Option<Hover>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hover {
    pub text: String,
    pub anchor: POINT,
    /// The program, if it has windows to preview.
    pub slot: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SlotWindow {
    pub hwnd: HWND,
    pub title: String,
    pub active: bool,
}

/// One program: pinned, running, or both.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    /// Tells programs apart. Never shown.
    pub key: String,
    pub name: String,
    pub launch: String,
    pub icon: Option<Icon>,
    pub pinned: bool,
    pub windows: Vec<SlotWindow>,
    pub attention: bool,
    pub progress: Option<Progress>,
    /// A small picture on the icon, such as a number of messages.
    pub badge: Option<Icon>,
}

impl Slot {
    pub fn handles(&self) -> Vec<(HWND, String)> {
        self.windows.iter().map(|window| (window.hwnd, window.title.clone())).collect()
    }
}

/// Everything a frame shows. The bar repaints only when this changes or on input.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    pub centered: bool,
    pub search: bool,
    pub widgets: bool,
    pub spaces: bool,
    pub launcher_open: Option<LauncherPage>,
    pub panel: Option<Panel>,
    pub slots: Vec<Slot>,
    pub tray: Vec<TrayIcon>,
    /// More tray icons behind the arrow.
    pub hidden_icons: usize,
    pub status: Status,
    pub volume: Option<Volume>,
    /// Percent of processor and memory.
    pub load: Option<(u32, u32)>,
    /// Notifications since the list was open. `None` where Windows shows them itself.
    pub unseen: Option<usize>,
    /// explorer.exe is the shell only for a while, and there is a way back.
    pub borrowed: bool,
    /// Nothing pops up.
    pub quiet: bool,
    /// The current virtual desktop and how many there are, if more than one.
    pub desktops: Option<(usize, usize)>,
    pub time: String,
    pub date: String,
}

pub struct Bar {
    // Dropped first: the space is given back while the window still exists.
    reserve: Reserve,
    window: ViewWindow<Strip>,
    _landing: Option<Registration>,
    style: BarStyle,
    edge: Edge,
    pub monitor: Monitor,
    /// The other screens, onto which it must not slide.
    others: Vec<RECT>,
    rect: Cell<RECT>,
    /// How far it has slid off the screen, from 0 to 1, and where to.
    slide: Cell<(f32, f32)>,
    /// The fullscreen window this bar is hidden for.
    pub yielded_to: Cell<Option<HWND>>,
    /// A window that has just become fullscreen, and when. See `App::update_fullscreen`.
    pub yield_candidate: Cell<Option<(HWND, Instant)>>,
}

#[derive(Debug, Clone, PartialEq, Hash)]
enum Id {
    Empty,
    Start,
    Search,
    Widgets,
    Spaces,
    Slot(String),
    Tray(IconId),
    Overflow,
    Language,
    Network,
    Volume,
    Battery,
    Load,
    Clock,
    Bell,
    /// Makes rs-shell the shell again.
    Return,
    Desktops,
    Corner,
}

/// The drawing side.
struct Strip {
    app: HWND,
    dpi: u32,
    style: BarStyle,
    edge: Edge,
    model: RefCell<Model>,
    commands: RefCell<Vec<Command>>,
    /// Where each zone is, for anchors.
    places: RefCell<Vec<(Id, Rect)>>,
    /// Where the button was pressed, and where the pointer is now.
    drag: Cell<Option<(f32, f32)>>,
    /// A tray icon on its way.
    ghost: RefCell<Option<Ghost>>,
    /// Programs that were just started: their icons jump.
    jumping: RefCell<Vec<String>>,
    /// Where the mark of the active program was last.
    last_active: Cell<usize>,
    /// Off the screen, except for a thin line that feels the pointer.
    away: Cell<bool>,
    /// What files are hanging over.
    under: RefCell<Option<Id>>,
}

impl Bar {
    /// `behind` is a fullscreen window on this screen: then the bar does not appear yet.
    #[expect(clippy::too_many_arguments)]
    pub fn create(
        app: HWND,
        mode: RunMode,
        monitor: Monitor,
        edge: Edge,
        style: BarStyle,
        height: u32,
        autohide: bool,
        model: Model,
        behind: Option<HWND>,
        announce: impl FnOnce(Reservation),
    ) -> anyhow::Result<Self> {
        let strip = Rc::new(Strip {
            app,
            dpi: monitor.dpi,
            style,
            edge,
            model: RefCell::new(model),
            commands: RefCell::default(),
            places: RefCell::default(),
            drag: Cell::new(None),
            ghost: RefCell::default(),
            jumping: RefCell::default(),
            last_active: Cell::new(0),
            away: Cell::new(false),
            under: RefCell::default(),
        });
        // Created on its own monitor, so it gets the right DPI from the start.
        let RECT { left, top, .. } = monitor.rect;
        let place = RECT { left, top, right: left + 1, bottom: top + 1 };
        let mut options = ViewOptions::popup("rs-bar", place, monitor.scale());
        options.title = "rs-bar";
        let gap = match style {
            BarStyle::Full => {
                options.edge = glass::Edge::Flat;
                0.0
            }
            BarStyle::Floating => {
                options.edge = glass::Edge::Dock;
                FLOAT_GAP + FLOAT_TOP
            }
        };
        let window = ViewWindow::create(&options, strip)?;
        // Along a side the clock needs some room.
        let height = if edge.is_vertical() { height.max(44) } else { height };
        let height = monitor.screen().px(height as f32 + gap);
        let reserve = Reserve::new(
            mode,
            window.hwnd(),
            WM_APP_APPBAR,
            &monitor,
            edge,
            height,
            autohide,
            announce,
        );
        let landing: Weak<dyn Landing> = Rc::downgrade(window.view()) as _;
        let landing = Registration::new(window.hwnd(), landing)
            .inspect_err(|error| tracing::warn!(%error, "no dropping on the bar"))
            .ok();
        let bar = Self {
            reserve,
            window,
            _landing: landing,
            style,
            edge,
            others: monitors::all()
                .into_iter()
                .filter(|other| other.handle != monitor.handle)
                .map(|other| other.rect)
                .collect(),
            monitor,
            rect: Cell::default(),
            slide: Cell::default(),
            yielded_to: Cell::new(behind),
            yield_candidate: Cell::new(None),
        };
        bar.update_position(None);
        if behind.is_none() {
            bar.show();
        }
        Ok(bar)
    }

    pub fn draw_now(&self) {
        self.window.draw_now();
    }

    /// Hides the bar and gives its space back, even if somebody still holds on to it.
    pub fn retire(&self) {
        self.reserve.release();
        self.hide();
    }

    /// See [`Reserve::renew`].
    pub fn renew_space(&self) -> bool {
        self.reserve.renew()
    }

    pub fn reservation(&self) -> Reservation {
        self.reserve.reservation()
    }

    pub fn rect(&self) -> RECT {
        self.visible(self.rect.get())
    }

    pub fn owns(&self, hwnd: HWND) -> bool {
        self.window.hwnd() == hwnd
    }

    /// Moves the bar if other AppBars made it necessary.
    pub fn reposition(&self) {
        self.update_position(Some(self.rect.get()));
    }

    /// The part of the reserved strip that has glass in it.
    fn visible(&self, strip: RECT) -> RECT {
        if self.style == BarStyle::Full {
            return strip;
        }
        let screen = self.monitor.screen();
        let (inner, outer) = (screen.px(FLOAT_TOP), screen.px(FLOAT_GAP));
        match self.edge {
            Edge::Top => RECT { top: strip.top + outer, bottom: strip.bottom - inner, ..strip },
            Edge::Bottom => RECT { top: strip.top + inner, bottom: strip.bottom - outer, ..strip },
            Edge::Left => RECT { left: strip.left + outer, right: strip.right - inner, ..strip },
            Edge::Right => RECT { left: strip.left + inner, right: strip.right - outer, ..strip },
        }
    }

    fn update_position(&self, current: Option<RECT>) {
        let strip = self.reserve.position(current);
        if current != Some(strip) {
            self.rect.set(strip);
            self.window.place(self.slid());
        }
    }

    /// Where the window is on its way off the screen.
    fn slid(&self) -> RECT {
        slid(self.rect.get(), self.edge, self.slide.get().0, &self.others)
    }

    /// Whether there is another screen where it would slide to.
    fn has_neighbour(&self) -> bool {
        let away = moved(self.rect.get(), self.edge, 1.0);
        self.others.iter().any(|other| overlaps(away, *other))
    }

    /// Starts to slide away, or back. [`Self::step`] does the rest.
    pub fn slide(&self, away: bool) {
        self.slide.set((self.slide.get().0, f32::from(away)));
        if self.window.view().away.replace(false) {
            // Nothing is on it yet that could slide in.
            self.window.freeze(false);
            self.window.draw_now();
        }
        // Glass takes long to draw, so on the way the picture stays as it is.
        self.window.freeze(!self.has_neighbour());
    }

    pub fn is_away(&self) -> bool {
        self.slide.get().1 == 1.0
    }

    /// One frame of sliding. `false` at the end.
    pub fn step(&self) -> bool {
        let (now, target) = self.slide.get();
        // Next to another screen it cannot slide out of sight, so it disappears at once.
        let speed = if self.has_neighbour() { 1.0 } else { 0.42 };
        let next = now + (target - now) * speed;
        let done = (target - next).abs() < 0.02;
        let next = if done { target } else { next };
        self.slide.set((next, target));
        let gone = done && target == 1.0;
        if gone {
            self.window.view().away.set(true);
        }
        if self.has_neighbour() {
            self.window.place(self.slid());
        } else {
            self.window.move_to(self.slid());
        }
        if done {
            self.window.freeze(false);
            self.window.repaint();
        }
        !done
    }

    pub fn show(&self) {
        self.window.show();
    }

    /// Hidden, not just lowered: a window that is not there cannot cost a game its direct path
    /// to the screen. The reserved space stays, so other windows do not move.
    pub fn hide(&self) {
        // SAFETY: `hwnd` is our live window.
        let _ = unsafe { ShowWindow(self.window.hwnd(), SW_HIDE) };
    }

    pub fn set_model(&self, model: Model) {
        let strip = self.window.view();
        let changed = strip.model.replace(model) != *strip.model.borrow();
        if changed {
            self.window.repaint();
        }
    }

    /// The current state of a program's button.
    pub fn slot(&self, key: &str) -> Option<Slot> {
        self.window.view().model.borrow().slots.iter().find(|slot| slot.key == key).cloned()
    }

    pub fn edge(&self) -> Edge {
        self.edge
    }

    /// Where the button of a window is on the screen.
    pub fn place_of(&self, window: HWND) -> Option<RECT> {
        let strip = self.window.view();
        let model = strip.model.borrow();
        let has = |slot: &&Slot| slot.windows.iter().any(|known| known.hwnd == window);
        let key = &model.slots.iter().find(has)?.key;
        let places = strip.places.borrow();
        let is_it = |id: &Id| matches!(id, Id::Slot(slot) if slot == key);
        let (_, area) = places.iter().find(|(id, _)| is_it(id))?;
        let hwnd = self.window.hwnd();
        let from = to_screen(hwnd, (area.x, area.y));
        let to = to_screen(hwnd, (area.right(), area.bottom()));
        Some(RECT { left: from.x, top: from.y, right: to.x, bottom: to.y })
    }

    /// The program at a position, from the left.
    pub fn slot_at(&self, index: usize) -> Option<Slot> {
        self.window.view().model.borrow().slots.get(index).cloned()
    }

    pub fn take_commands(&self) -> Vec<Command> {
        self.window.view().commands.take()
    }
}

impl Strip {
    fn notify(&self, message: u32, w: usize) {
        // SAFETY: posting takes no pointers.
        if let Err(error) = unsafe { PostMessageW(Some(self.app), message, WPARAM(w), LPARAM(0)) } {
            tracing::error!(%error, "could not post a message");
        }
    }

    fn command(&self, command: Command) {
        self.commands.borrow_mut().push(command);
        self.notify(WM_APP_COMMAND, 0);
    }

    /// The middle of a zone at the bar's inner edge, on the screen.
    fn anchor(&self, hwnd: HWND, id: &Id) -> POINT {
        let mut window = content_rect(hwnd);
        if self.style == BarStyle::Floating {
            let px = |points: f32| (points * self.dpi as f32 / 96.0).round() as i32;
            window.top += px(FLOAT_TOP);
            window.left += px(FLOAT_TOP);
            window.right -= px(FLOAT_TOP);
            window.bottom -= px(FLOAT_TOP);
        }
        let places = self.places.borrow();
        let middle =
            places.iter().find(|(known, _)| known == id).map_or((0.0, 0.0), |(_, at)| at.center());
        let POINT { x, y } = to_screen(hwnd, middle);
        match self.edge {
            Edge::Top => POINT { x, y: window.bottom },
            Edge::Bottom => POINT { x, y: window.top },
            Edge::Left => POINT { x: window.right, y },
            Edge::Right => POINT { x: window.left, y },
        }
    }

    fn tray_icon(&self, id: IconId) -> Option<TrayIcon> {
        self.model.borrow().tray.iter().find(|icon| icon.id == id).cloned()
    }

    fn slot(&self, key: &str) -> Option<Slot> {
        self.model.borrow().slots.iter().find(|slot| slot.key == key).cloned()
    }

    fn tip(&self, id: &Id) -> Option<(String, Option<String>)> {
        let model = self.model.borrow();
        let plain = |text: &str| Some((text.to_owned(), None));
        match id {
            Id::Empty | Id::Corner => None,
            Id::Start => plain("Start"),
            Id::Search => plain("Search"),
            Id::Widgets => plain("Widgets"),
            Id::Spaces => plain("Spaces: open everything in its place"),
            Id::Slot(key) => {
                let slot = model.slots.iter().find(|slot| slot.key == *key)?;
                // A preview shows the titles itself, and must not close when one changes.
                let has_windows = !slot.windows.is_empty();
                let text = if has_windows { String::new() } else { slot.name.clone() };
                Some((text, has_windows.then(|| key.clone())))
            }
            Id::Tray(id) => plain(&model.tray.iter().find(|icon| icon.id == *id)?.tip),
            Id::Overflow => plain("Hidden icons"),
            Id::Language => plain("Keyboard language"),
            Id::Network => plain(network_tip(model.status.network)),
            Id::Volume => match model.volume {
                Some(volume) if volume.muted => plain("Muted"),
                Some(volume) => plain(&format!("Volume: {}%", volume.percent())),
                None => plain("No sound output"),
            },
            Id::Battery => {
                let battery = model.status.battery?;
                let state = if battery.charging { "charging" } else { "on battery" };
                plain(&format!("{}%, {state}", battery.percent))
            }
            Id::Load => {
                let (processor, memory) = model.load?;
                plain(&format!("Processor {processor}%, memory {memory}%"))
            }
            Id::Clock => plain(&model.date),
            Id::Bell => match (model.quiet, model.unseen.unwrap_or(0)) {
                (true, _) => plain("Do not disturb"),
                (_, 0) => plain("No new notifications"),
                (_, 1) => plain("1 new notification"),
                (_, count) => plain(&format!("{count} new notifications")),
            },
            Id::Return => plain("Back to rs-shell"),
            Id::Desktops => {
                let (current, count) = model.desktops?;
                plain(&format!("Desktop {} of {count}", current + 1))
            }
        }
    }

    /// How far along the bar a point is.
    fn along(&self, (x, y): (f32, f32)) -> f32 {
        if self.edge.is_vertical() { y } else { x }
    }

    /// The pinned button there, other than `key`.
    fn drop_target(&self, key: &str, at: f32) -> Option<String> {
        let model = self.model.borrow();
        self.places.borrow().iter().find_map(|(id, place)| match id {
            Id::Slot(other)
                if other != key && {
                    let place = turned(*place, self.edge);
                    (place.x..place.right()).contains(&at)
                } =>
            {
                model
                    .slots
                    .iter()
                    .any(|slot| slot.key == *other && slot.pinned)
                    .then(|| other.clone())
            }
            _ => None,
        })
    }
}

const BELL: f32 = 32.0;

fn desktops_width(count: usize) -> f32 {
    count as f32 * 11.0 + 25.0
}

/// What stays of a hidden bar, to feel the pointer.
const FEELER: i32 = 2;

fn overlaps(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// The strip on its way off the screen: `share` is 0 at its place and 1 when it is gone.
fn moved(strip: RECT, edge: Edge, share: f32) -> RECT {
    let RECT { left, top, right, bottom } = strip;
    let thick = (bottom - top).min(right - left);
    let way = ((thick - FEELER) as f32 * share).round() as i32;
    let (x, y) = match edge {
        Edge::Top => (0, -way),
        Edge::Bottom => (0, way),
        Edge::Left => (-way, 0),
        Edge::Right => (way, 0),
    };
    RECT { left: left + x, top: top + y, right: right + x, bottom: bottom + y }
}

/// The same, but it gets thinner instead of moving onto another screen.
fn slid(strip: RECT, edge: Edge, share: f32, others: &[RECT]) -> RECT {
    let way = moved(strip, edge, share);
    if !others.iter().any(|other| overlaps(way, *other)) {
        return way;
    }
    match edge {
        Edge::Top => RECT { bottom: way.bottom, ..strip },
        Edge::Bottom => RECT { top: way.top, ..strip },
        Edge::Left => RECT { right: way.right, ..strip },
        Edge::Right => RECT { left: way.left, ..strip },
    }
}

/// Bars are laid out as if they were at the bottom: `x` runs along the bar. At a side that means
/// from top to bottom, so both directions change places. Doing it twice changes nothing.
fn turned(area: Rect, edge: Edge) -> Rect {
    if edge.is_vertical() { rect(area.y, area.x, area.h, area.w) } else { area }
}

/// The date without its year, which is too long for a bar at the side.
fn short_date(date: &str) -> String {
    let parts: Vec<&str> =
        date.split(|c: char| !c.is_alphanumeric()).filter(|part| !part.is_empty()).collect();
    let years = parts.iter().filter(|part| part.len() == 4).count();
    if parts.len() != 3 || years != 1 {
        return date.to_owned();
    }
    let sign = date.chars().find(|c| !c.is_alphanumeric()).unwrap_or('/');
    let rest: Vec<&str> = parts.into_iter().filter(|part| part.len() != 4).collect();
    rest.join(sign.encode_utf8(&mut [0; 4]))
}

/// How much of the bar each part of the status area takes.
struct Lengths {
    clock: f32,
    battery: f32,
    icon: f32,
    tray: f32,
    language: f32,
    load: f32,
}

/// One pass of drawing.
struct Frame<'a, 'b> {
    strip: &'a Strip,
    model: &'a Model,
    p: &'a mut Painter<'b, Id>,
    places: Vec<(Id, Rect)>,
}

impl Frame<'_, '_> {
    /// A pill that lights up under the pointer or while its card is open.
    fn pill(&mut self, area: Rect, id: Id, open: bool) -> bool {
        self.places.push((id.clone(), area));
        let light = self.p.spring(("open", &id), f32::from(open), Feel::SMOOTH);
        let radius = (area.h / 2.0).min(area.w / 2.0).min(18.0);
        self.p.glass(area, radius, light);
        self.p.button(area, radius, id).pressed
    }

    fn is_vertical(&self) -> bool {
        self.strip.edge.is_vertical()
    }

    /// From where something is along the bar to where that is in the window, or back.
    fn turn(&self, area: Rect) -> Rect {
        turned(area, self.strip.edge)
    }

    /// Moves something away from the edge of the screen, or towards it if `by` is negative.
    fn lift(&self, area: Rect, by: f32) -> Rect {
        match self.strip.edge {
            Edge::Top | Edge::Bottom => area.offset(0.0, -by),
            Edge::Left => area.offset(by, 0.0),
            Edge::Right => area.offset(-by, 0.0),
        }
    }

    /// What the clock says at a side, from top to bottom.
    fn clock_lines(&self) -> Vec<String> {
        let time = self.model.time.split_whitespace().map(str::to_owned);
        time.chain([short_date(&self.model.date)]).collect()
    }

    fn lengths(&self) -> Lengths {
        if self.is_vertical() {
            return Lengths {
                clock: self.clock_lines().len() as f32 * 15.0 + 10.0,
                battery: if self.model.status.battery.is_some() { 42.0 } else { 0.0 },
                icon: 32.0,
                tray: 30.0,
                language: 28.0,
                load: 58.0,
            };
        }
        let model = self.model;
        let text = |text: &str| self.p.text_width(text, theme::CAPTION).ceil();
        let strong = |text: &str| self.p.text_width(text, theme::CAPTION_STRONG).ceil();
        let battery = model.status.battery;
        let battery = battery.map_or(0.0, |it| text(&format!("{}%", it.percent)) + 40.0);
        Lengths {
            clock: strong(&model.time).max(strong(&model.date)) + 20.0,
            battery,
            icon: TRAY_SLOT,
            tray: TRAY_SLOT - 2.0,
            language: 40.0,
            load: 86.0,
        }
    }

    /// How much room the status area needs. Has to agree with [`Self::draw_status`].
    fn status_length(&self) -> f32 {
        let (model, long) = (self.model, self.lengths());
        // The clock, sound and network are always there.
        let mut cells = vec![long.clock, long.battery + 2.0 * long.icon];
        cells.extend(model.status.language.as_ref().map(|_| long.language));
        cells.extend(model.tray.iter().map(|_| long.tray));
        cells.extend((model.hidden_icons > 0).then_some(long.icon));
        cells.extend(model.load.map(|_| long.load));
        cells.extend(model.unseen.map(|_| BELL));
        cells.extend(model.borrowed.then_some(BELL));
        cells.extend(model.desktops.map(|(_, count)| desktops_width(count)));
        cells.iter().map(|cell| cell + TRAY_GAP).sum()
    }

    /// Network, sound and battery are one button, which opens the quick settings. Each part still
    /// has a tip and a menu of its own.
    fn draw_group(&mut self, area: Rect) {
        let (model, long, vertical) = (self.model, self.lengths(), self.is_vertical());
        let mut at = 0.0;
        let mut part = |length: f32| {
            at += length;
            if vertical {
                rect(area.x, area.y + at - length, area.w, length)
            } else {
                rect(area.x + at - length, area.y, length, area.h)
            }
        };
        let mut parts = vec![(Id::Network, part(long.icon)), (Id::Volume, part(long.icon))];
        if model.status.battery.is_some() {
            parts.push((Id::Battery, part(long.battery)));
        }
        let (mut hovered, mut pressed) = (false, false);
        for (id, place) in &parts {
            let touch = self.p.zone(*place, id.clone());
            hovered |= touch.hovered;
            pressed |= touch.pressed;
        }
        let light = match (pressed, hovered || model.panel == Some(Panel::Quick)) {
            (true, _) => 0.55,
            (_, true) => 1.0,
            _ => 0.0,
        };
        let light = self.p.spring("group", light, Feel::SNAPPY);
        self.p.glass(area, 18.0f32.min(area.h / 2.0).min(area.w / 2.0), light);
        for (id, place) in parts {
            match id {
                Id::Network => {
                    let (glyph, color) = network_symbol(model.status.network);
                    self.p.glyph(place, glyph, TRAY_ICON, color);
                }
                Id::Volume => {
                    let (glyph, color) = match model.volume {
                        Some(volume) => (volume.glyph(), theme::text()),
                        None => ('\u{E74F}', theme::disabled()),
                    };
                    self.p.glyph(place, glyph, TRAY_ICON, color);
                }
                _ => {
                    if let Some(battery) = model.status.battery {
                        self.draw_battery(place, battery);
                    }
                }
            }
            self.places.push((id, place));
        }
    }

    fn draw_battery(&mut self, area: Rect, battery: Battery) {
        let text = format!("{}%", battery.percent);
        let color = if battery.percent <= 15 && !battery.charging {
            theme::attention()
        } else {
            theme::text()
        };
        if self.is_vertical() {
            let half = Rect { h: area.h / 2.0, ..area };
            self.p.glyph(half.offset(0.0, 2.0), battery_symbol(battery), TRAY_ICON, color);
            let label = half.inset(-4.0, 0.0).offset(0.0, half.h - 3.0);
            self.p.label(label, &text, theme::SMALL, theme::text(), Align::Center);
        } else {
            let glyph = rect(area.x + 8.0, area.y, 18.0, area.h);
            self.p.glyph(glyph, battery_symbol(battery), TRAY_ICON, color);
            let label = area.skip_left(31.0);
            self.p.label(label, &text, theme::CAPTION, theme::text(), Align::Left);
        }
    }

    /// Draws from the end of the bar towards its middle, and returns how far it came. `area` is
    /// along the bar, see [`turned`].
    fn draw_status(&mut self, area: Rect) -> f32 {
        let (model, long, vertical) = (self.model, self.lengths(), self.is_vertical());
        // Laid out from the edge inwards with measured widths, so more icons can only take space
        // from the middle.
        let corner = rect(area.right() - CORNER, area.y, CORNER, area.h);
        let mut right = corner.x - 2.0;
        if self.strip.style == BarStyle::Floating {
            // The highlight of the first icon keeps away from the round end.
            let pad = 13.0;
            // The clock comes first at a round end, where text needs more room than an icon.
            let end = 15.0;
            let target = self.status_length() + pad + end;
            let width = self.p.spring("status", target, Feel::BOUNCY);
            let island = rect(area.right() - width, area.y, width, area.h);
            let island = self.turn(island);
            self.p.island(island);
            self.p.zone(island, Id::Empty);
            right = area.right() - end;
        }
        if self.strip.style == BarStyle::Full {
            let place = self.turn(corner);
            self.places.push((Id::Corner, place));
            if self.p.zone(place, Id::Corner).hovered {
                let line = rect(corner.x + 2.0, corner.y + 12.0, 1.0, corner.h - 24.0);
                self.p.fill(self.turn(line), 0.0, theme::faint());
            }
        }
        let edge = self.strip.edge;
        let mut cell = |length: f32| {
            right -= length + TRAY_GAP;
            let place = rect(right + TRAY_GAP / 2.0, area.y + 6.0, length, area.h - 12.0);
            turned(place, edge)
        };

        let clock = cell(long.clock);
        self.pill(clock, Id::Clock, model.panel == Some(Panel::Calendar));
        let text = clock.inset(10.0, 0.0);
        if vertical {
            let lines = self.clock_lines();
            let last = lines.len() - 1;
            for (index, text) in lines.iter().enumerate() {
                let line =
                    rect(clock.x - 5.0, clock.y + 5.0 + index as f32 * 15.0, clock.w + 10.0, 15.0);
                let (kind, color) = match index {
                    0 => (theme::CAPTION_STRONG, theme::text()),
                    _ if index == last => (theme::SMALL, theme::text()),
                    _ => (theme::SMALL, theme::muted()),
                };
                self.p.label(line, text, kind, color, Align::Center);
            }
        } else if area.h >= 40.0 {
            let half = Rect { h: 17.0, y: clock.center().1 - 17.0, ..text };
            self.p.label(half, &model.time, theme::CAPTION_STRONG, theme::text(), Align::Right);
            let half = half.offset(0.0, 17.0);
            self.p.label(half, &model.date, theme::CAPTION_STRONG, theme::text(), Align::Right);
        } else {
            self.p.label(text, &model.time, theme::CAPTION_STRONG, theme::text(), Align::Right);
        }

        if model.borrowed {
            let area = cell(BELL);
            self.pill(area, Id::Return, true);
            self.p.glyph(area, '\u{E7A7}', 15.0, theme::accent());
        }
        if let Some(unseen) = model.unseen {
            let area = cell(BELL);
            self.pill(area, Id::Bell, model.panel == Some(Panel::Notices));
            let glyph = if model.quiet { '\u{E708}' } else { '\u{EA8F}' };
            self.p.glyph(area, glyph, 15.0, theme::text());
            let shown = f32::from(unseen > 0 && !model.quiet);
            let pop = self.p.spring("unseen", shown, Feel::BOUNCY).max(0.0);
            let (x, y) = area.center();
            let size = 8.0 * pop;
            let dot = rect(x + 6.0 - size / 2.0, y - 7.0 - size / 2.0, size, size);
            self.p.fill(dot, size / 2.0, theme::accent());
        }

        self.draw_group(cell(long.battery + 2.0 * long.icon));

        if let Some(language) = &model.status.language {
            let area = cell(long.language);
            self.pill(area, Id::Language, false);
            self.p.label(area, language, theme::CAPTION, theme::text(), Align::Center);
        }

        for icon in model.tray.iter().rev() {
            let area = cell(long.tray);
            self.pill(area, Id::Tray(icon.id), false);
            if let Some(image) = &icon.icon {
                self.p.icon(area.middle(TRAY_ICON, TRAY_ICON), image, 1.0);
            }
        }
        if model.hidden_icons > 0 {
            let area = cell(long.icon);
            let open = model.panel == Some(Panel::Overflow);
            self.pill(area, Id::Overflow, open);
            // Towards where the card is going to be, or back.
            let (up, down, left, right) = ('\u{E70E}', '\u{E70D}', '\u{E76B}', '\u{E76C}');
            let glyph = match (edge, open) {
                (Edge::Bottom, false) | (Edge::Top, true) => up,
                (Edge::Bottom, true) | (Edge::Top, false) => down,
                (Edge::Left, false) | (Edge::Right, true) => right,
                (Edge::Left, true) | (Edge::Right, false) => left,
            };
            self.p.glyph(area, glyph, 11.0, theme::text());
        }

        if let Some((current, count)) = model.desktops {
            let area = cell(desktops_width(count));
            self.pill(area, Id::Desktops, false);
            let at = self.p.spring("desktop", current as f32, Feel::BOUNCY);
            for index in 0..count {
                // The dot of the current one is long, and becomes so on the way.
                let near = (1.0 - (at - index as f32).abs()).clamp(0.0, 1.0);
                let width = 6.0 + 8.0 * near;
                let before = (0..index)
                    .map(|other| {
                        6.0 + 8.0 * (1.0 - (at - other as f32).abs()).clamp(0.0, 1.0) + 5.0
                    })
                    .sum::<f32>();
                let along = self.turn(area);
                let dot = rect(along.x + 11.0 + before, along.center().1 - 3.0, width, 6.0);
                let dot = self.turn(dot);
                let color = if near > 0.5 { theme::accent() } else { theme::disabled() };
                self.p.fill(dot, 3.0, color);
            }
        }

        if let Some((processor, memory)) = model.load {
            let area = cell(long.load);
            self.pill(area, Id::Load, false);
            for (index, (name, value)) in [("CPU", processor), ("RAM", memory)].iter().enumerate() {
                if vertical {
                    let line = rect(area.x, area.y + 2.0 + index as f32 * 27.0, area.w, 13.0);
                    self.p.label(line, name, theme::SMALL, theme::faint(), Align::Center);
                    let color = if *value >= 85 { theme::attention() } else { theme::text() };
                    let text = format!("{value}%");
                    self.p.label(line.offset(0.0, 12.0), &text, theme::SMALL, color, Align::Center);
                    continue;
                }
                let line = rect(area.x + 8.0, area.center().1 - 14.0, area.w - 16.0, 14.0)
                    .offset(0.0, index as f32 * 14.0);
                self.p.label(line, name, theme::SMALL, theme::faint(), Align::Left);
                let gauge = rect(line.x + 26.0, line.center().1 - 1.5, 22.0, 3.0);
                self.p.fill(gauge, 1.5, theme::line());
                let color = if *value >= 85 { theme::attention() } else { theme::accent() };
                let filled = Rect { w: gauge.w * *value as f32 / 100.0, ..gauge };
                self.p.fill(filled, 1.5, color);
                let text = format!("{value}%");
                self.p.label(line, &text, theme::SMALL, theme::muted(), Align::Right);
            }
        }
        right
    }

    /// `area` is along the bar, see [`turned`].
    fn draw_apps(&mut self, area: Rect, right_end: f32) {
        let model = self.model;
        let fixed =
            1 + usize::from(model.search) + usize::from(model.widgets) + usize::from(model.spaces);
        let count = model.slots.len() + fixed;
        let margin = 6.0;
        let space = (right_end - area.x - 2.0 * margin).max(0.0);
        // Buttons shrink together, so every program stays reachable however many there are.
        let width = (space / count.max(1) as f32).min(SLOT);
        let total = width * count as f32;
        let mut x = area.x + margin;
        if model.centered {
            // In the middle of the screen, unless that would run into the status area.
            x = x.max((area.center().0 - total / 2.0).min(right_end - margin - total));
        }
        if self.strip.style == BarStyle::Floating {
            let pad = if model.centered { 8.0 } else { margin };
            let left = self.p.spring("dock left", x - pad, Feel::BOUNCY);
            let right = self.p.spring("dock right", x + total + pad, Feel::BOUNCY);
            let island = rect(left, area.y, right - left, area.h);
            let island = self.turn(island);
            self.p.island(island);
            self.p.zone(island, Id::Empty);
        }
        let gap = if width >= 40.0 { 2.0 } else { 1.0 };
        let first = x;
        let edge = self.strip.edge;
        let place = |index: usize| {
            let along = rect(first + index as f32 * width, area.y + 4.0, width, area.h - 8.0);
            turned(along.inset(gap, 0.0), edge)
        };
        let pointer = self.p.pointer().filter(|_| self.strip.drag.get().is_none());
        let pointer = pointer.map(|(x, y)| if edge.is_vertical() { (y, x) } else { (x, y) });
        // Icons near the pointer grow, the nearest most.
        let nearness = |area: Rect| {
            pointer.filter(|at| at.1 >= 0.0 && at.0 >= first && at.0 < first + total).map_or(
                0.0,
                |at| {
                    let away = (at.0 - turned(area, edge).center().0) / width;
                    (-away * away * 0.9).exp()
                },
            )
        };

        let jumping = self.strip.jumping.take();
        for key in jumping {
            self.p.kick(("jump", &key), -300.0);
        }

        // One drop of glass marks the active program and flows from one to the next.
        let active =
            model.slots.iter().position(|slot| slot.windows.iter().any(|window| window.active));
        let shown = self.p.spring("has active", f32::from(active.is_some()), Feel::SMOOTH);
        let at = active.unwrap_or(self.strip.last_active.get());
        self.strip.last_active.set(at);
        if at < model.slots.len() {
            let drop = self.p.glide("active", place(at + fixed));
            self.p.glass(drop, 17.0, shown.clamp(0.0, 1.0));
        }

        let start = place(0);
        let start_open = model.launcher_open == Some(LauncherPage::Start);
        let pressed = self.pill(start, Id::Start, start_open);
        let near = self.p.spring("near start", nearness(start), Feel::SNAPPY);
        let lit = f32::from(start_open || pressed);
        let lit = self.p.spring("start", lit, Feel::SMOOTH);
        self.start_logo(start, 1.0 + 0.1 * near, lit);
        if model.search {
            let area = place(1);
            self.pill(area, Id::Search, model.launcher_open == Some(LauncherPage::Search));
            let near = self.p.spring("near search", nearness(area), Feel::SNAPPY);
            self.p.glyph(area, '\u{E721}', 18.0 + 2.0 * near, theme::text());
        }
        if model.widgets {
            let area = place(1 + usize::from(model.search));
            self.pill(area, Id::Widgets, false);
            let near = self.p.spring("near widgets", nearness(area), Feel::SNAPPY);
            self.p.glyph(area, '\u{E706}', 18.0 + 2.0 * near, theme::text());
        }
        if model.spaces {
            let area = place(fixed - 1);
            self.pill(area, Id::Spaces, model.panel == Some(Panel::Spaces));
            let near = self.p.spring("near spaces", nearness(area), Feel::SNAPPY);
            self.p.glyph(area, '\u{F246}', 18.0 + 2.0 * near, theme::text());
        }
        let dragged = self.strip.drag.get();
        let mut on_top = None;
        for (index, slot) in model.slots.iter().enumerate() {
            let target = place(index + fixed);
            let key = &slot.key;
            let id = Id::Slot(key.clone());
            let active = slot.windows.iter().any(|window| window.active);
            let pressed = self.pill(target, id.clone(), false);
            let along = self.turn(target);
            let x = self.p.spring(("x", key), along.x, Feel::BOUNCY);
            let area = self.turn(Rect { x, ..along });
            let pop = self.p.spring_from(("pop", key), 0.0, 1.0, Feel::BOUNCY);
            let under = *self.strip.under.borrow() == Some(id.clone());
            let under = self.p.spring(("under", key), f32::from(under), Feel::SMOOTH);
            self.p.glass(area, 17.0, under);
            let alarm = f32::from(slot.attention && !active);
            let alarm = self.p.spring(("alarm", key), alarm, Feel::SMOOTH);
            self.p.tinted_glass(area, 17.0, theme::attention().alpha(0.45), alarm);
            let moved = dragged.filter(|_| pressed || self.is_held(&id));
            if let Some((from, to)) = moved.filter(|(from, to)| (from - to).abs() > 10.0) {
                on_top = Some((slot, self.turn(along.offset(to - from, 0.0))));
                continue;
            }
            let near = self.p.spring(("near", key), nearness(target), Feel::SNAPPY);
            let jump = self.p.spring_from(("jump", key), 0.0, 0.0, Feel::BOUNCY);
            let press = self.p.spring(("press", key), f32::from(pressed), Feel::BOUNCY);
            // Never as large as the glass around it, which shows where the pointer is.
            let size = APP_ICON * (1.0 + 0.1 * near - 0.12 * press) * pop.max(0.0);
            self.app_icon(slot, self.lift(area, -jump), size, pop.clamp(0.0, 1.0));
            let (wide, color) = match (active, slot.attention) {
                (true, _) => (16.0, theme::accent()),
                (_, true) => (16.0, theme::attention()),
                _ if slot.windows.is_empty() => (0.0, theme::muted()),
                _ => (5.0, theme::muted()),
            };
            let wide = self.p.spring_from(("line", key), 0.0, wide, Feel::BOUNCY).max(0.0);
            // Along the edge of the screen, or below the icon if the bar is at the top.
            let (x, y) = area.center();
            let line = match edge {
                Edge::Top | Edge::Bottom => rect(x - wide / 2.0, area.bottom() - 6.0, wide, 3.0),
                Edge::Left => rect(area.x + 3.0, y - wide / 2.0, 3.0, wide),
                Edge::Right => rect(area.right() - 6.0, y - wide / 2.0, 3.0, wide),
            };
            let working = f32::from(slot.progress.is_some());
            let working = self.p.spring(("working", key), working, Feel::SMOOTH).clamp(0.0, 1.0);
            if working < 0.99 {
                self.p.faded(1.0 - working, |p| p.fill(line, 1.5, color));
            }
            if working > 0.01 {
                self.progress(slot, area, working);
            }
        }
        if let Some((slot, area)) = on_top {
            self.p.glass(area, 17.0, 1.0);
            self.app_icon(slot, area, APP_ICON * 1.25, 0.92);
        }
    }

    fn is_held(&self, id: &Id) -> bool {
        self.p.is_held(id)
    }

    fn app_icon(&mut self, slot: &Slot, area: Rect, size: f32, opacity: f32) {
        let size = size.min(area.w + 4.0);
        if size < 1.0 {
            return;
        }
        // A little higher than the middle, to make room for the line below.
        let place = if self.is_vertical() { area } else { area.offset(0.0, -2.0) };
        let place = place.middle(size, size);
        match &slot.icon {
            Some(icon) => self.p.icon(place, icon, opacity),
            None => self.p.glyph(place, '\u{ECAA}', size, theme::muted()),
        }
        let badge = f32::from(slot.badge.is_some());
        let pop = self.p.spring(("badge", &slot.key), badge, Feel::BOUNCY).max(0.0);
        if let Some(badge) = &slot.badge {
            let side = 15.0 * pop;
            let (x, y) = (place.right() - 2.0, place.bottom() - 3.0);
            self.p.icon(rect(x - side / 2.0, y - side / 2.0, side, side), badge, opacity);
        }
    }

    /// How far the program has come, where its line would be.
    fn progress(&mut self, slot: &Slot, area: Rect, opacity: f32) {
        let progress = slot.progress.unwrap_or(Progress::Running(1.0));
        let color = match progress {
            Progress::Running(_) => theme::good(),
            Progress::Unknown => theme::good().alpha(0.6),
            Progress::Paused(_) => theme::attention(),
            Progress::Failed(_) => theme::danger(),
        };
        let track = rect(area.x + 6.0, area.bottom() - 5.0, area.w - 12.0, 4.0);
        let share = self.p.spring(("share", &slot.key), progress.share(), Feel::SMOOTH);
        self.p.faded(opacity, |p| {
            p.fill(track, 2.0, theme::piece());
            p.fill(Rect { w: (track.w * share.clamp(0.0, 1.0)).max(4.0), ..track }, 2.0, color);
        });
    }

    /// Four panes, lit from above.
    fn start_logo(&mut self, area: Rect, zoom: f32, lit: f32) {
        let (x, y) = area.center();
        let size = 21.0 * zoom;
        let gap = 2.7 * zoom;
        let pane = (size - gap) / 2.0;
        // Always the same shape. It only gets brighter while Start is open.
        let color = theme::accent().lighten(0.22 * lit.clamp(0.0, 1.0));
        let (light, dark) = (color.lighten(0.45), color.darken(0.12));
        for index in 0..4u8 {
            let (right, below) = (f32::from(index % 2), f32::from(index / 2));
            let at = rect(
                x - size / 2.0 + right * (pane + gap),
                y - size / 2.0 + below * (pane + gap),
                pane,
                pane,
            );
            let share = (0.2 * right + 0.8 * below) * 0.6;
            let (top, bottom) =
                (theme::blend(light, dark, share), theme::blend(light, dark, share + 0.4));
            self.p.shade(at, 1.6, top, bottom);
        }
    }
}

/// How long files have to hang over a button before its window comes up.
const RAISE_DELAY: u32 = 550;
const RAISE_TIMER: usize = 41;

impl Strip {
    fn id_at(&self, (x, y): (i32, i32)) -> Option<Id> {
        let scale = self.dpi as f32 / 96.0;
        let at = (x as f32 / scale, y as f32 / scale);
        self.places.borrow().iter().find(|(_, area)| area.contains(at)).map(|(id, _)| id.clone())
    }
}

impl Landing for Strip {
    fn over(&self, hwnd: HWND, at: Option<(i32, i32)>, files: &[String]) -> bool {
        if at.is_some() && self.away.get() {
            self.command(Command::Reveal);
        }
        let id = at.and_then(|at| self.id_at(at));
        if *self.under.borrow() != id {
            self.under.replace(id.clone());
            // SAFETY: our own live window; no callback is passed.
            unsafe { SetTimer(Some(hwnd), RAISE_TIMER, RAISE_DELAY, None) };
            request_repaint(hwnd);
        }
        match id {
            Some(Id::Slot(_)) => !files.is_empty(),
            Some(Id::Start | Id::Search | Id::Widgets | Id::Spaces) | None => {
                at.is_some() && files.iter().any(|file| dragover::is_program(file))
            }
            _ => false,
        }
    }

    fn land(&self, _: HWND, at: (i32, i32), files: Vec<String>) {
        match self.id_at(at) {
            Some(Id::Slot(key)) => {
                if let Some(slot) = self.slot(&key) {
                    self.command(Command::OpenWith(slot, files));
                }
            }
            _ => self.command(Command::Pin(
                files.into_iter().filter(|file| dragover::is_program(file)).collect(),
            )),
        }
    }
}

impl View for Strip {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let mut area = p.area();
        if self.away.get() {
            // Only a line at the edge is on the screen. Nobody can see it, but Windows would let
            // the pointer through if there were nothing at all.
            return p.fill(area, 0.0, Color(0x0400_0000));
        }
        if self.style == BarStyle::Full {
            let thin = 1.0 / p.scale();
            match self.edge {
                Edge::Bottom => p.divider(0.0, 0.0, area.w),
                Edge::Top => p.divider(0.0, area.bottom() - thin, area.w),
                Edge::Left => p.fill(rect(area.w - thin, 0.0, thin, area.h), 0.0, theme::line()),
                Edge::Right => p.fill(rect(0.0, 0.0, thin, area.h), 0.0, theme::line()),
            }
            p.zone(area, Id::Empty);
        } else {
            // Between the islands there is nothing to see, but a right click counts there as well.
            p.fill(area, 0.0, Color(0x0200_0000));
            p.zone(area, Id::Empty);
            let along = turned(area, self.edge);
            let outside = matches!(self.edge, Edge::Top | Edge::Left);
            let top = if outside { FLOAT_GAP } else { FLOAT_TOP };
            let (length, thick) = (along.w - 2.0 * FLOAT_SIDE, along.h - FLOAT_GAP - FLOAT_TOP);
            area = turned(rect(FLOAT_SIDE, top, length, thick), self.edge);
        }
        let model = self.model.borrow();
        let mut frame = Frame {
            strip: self,
            model: &model,
            p,
            places: Vec::with_capacity(model.slots.len() + 16),
        };
        let area = turned(area, self.edge);
        let left_end = frame.draw_status(area);
        frame.draw_apps(area, left_end);
        let places = frame.places;
        self.places.replace(places);
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        match input {
            Input::Hover(id) => {
                if self.away.get() {
                    return self.command(Command::Reveal);
                }
                let hover = id.and_then(|id| {
                    let (text, slot) = self.tip(&id)?;
                    Some(Hover { text, anchor: self.anchor(hwnd, &id), slot })
                });
                self.command(Command::Hover(hover));
            }
            Input::Press { id, button: Button::Left, at, count } => {
                let at = self.along(at);
                self.drag.set(Some((at, at)));
                if let (Some(Id::Tray(id)), 2) = (id, count) {
                    self.command(Command::Tray(id, Click::Double));
                }
            }
            Input::Move { at, held: Some(Id::Tray(id)) } => {
                if let Some(ghost) = &*self.ghost.borrow() {
                    return ghost.follow();
                }
                let away = if self.edge.is_vertical() { at.0 } else { at.1 };
                if self.drag.get().is_some_and(|(from, _)| {
                    (self.along(at) - from).abs() > 10.0 || !(0.0..=70.0).contains(&away)
                }) {
                    let icon = self.tray_icon(id).and_then(|icon| icon.icon);
                    self.ghost.replace(Ghost::new(icon, '\u{E712}', "").ok());
                }
            }
            Input::Release { held: Some(Id::Tray(id)), over, .. } => {
                self.drag.set(None);
                // Anywhere else than among the icons on the bar: behind the arrow.
                if self.ghost.take().is_some()
                    && !matches!(over, Some(Id::Tray(_)))
                    && let Some(icon) = self.tray_icon(id)
                {
                    self.command(Command::HideTray(icon.program));
                }
            }
            Input::Move { .. } if self.away.get() => self.command(Command::Reveal),
            // The icons follow the pointer.
            Input::Move { held: None, .. } => request_repaint(hwnd),
            Input::Move { at, held: Some(Id::Slot(_)) } => {
                if let Some((from, _)) = self.drag.get() {
                    self.drag.set(Some((from, self.along(at))));
                    request_repaint(hwnd);
                }
            }
            Input::Release { held: Some(Id::Slot(key)), at, .. } => {
                let moved =
                    self.drag.take().is_some_and(|(from, _)| (self.along(at) - from).abs() > 10.0);
                if moved && let Some(target) = self.drop_target(&key, self.along(at)) {
                    self.command(Command::Reorder(key, target));
                }
                request_repaint(hwnd);
            }
            Input::Release { .. } => self.drag.set(None),
            Input::Click { id, button, .. } => self.click(hwnd, id, button),
            Input::Wheel { over: Some(Id::Volume), notches, .. } => {
                self.command(Command::VolumeStep(notches));
            }
            _ => {}
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_APP_APPBAR => {
                if matches!(w.0 as u32, ABN_POSCHANGED | ABN_STATECHANGE) {
                    self.notify(WM_APP_APPBAR_MOVED, hwnd.0 as usize);
                }
            }
            WM_DPICHANGED => {
                if (w.0 & 0xffff) as u32 != self.dpi {
                    self.notify(WM_APP_REBUILD, 0);
                }
            }
            WM_TIMER if w.0 == RAISE_TIMER => {
                // SAFETY: our own live window.
                let _ = unsafe { KillTimer(Some(hwnd), RAISE_TIMER) };
                match self.under.borrow().clone() {
                    Some(Id::Slot(key)) => {
                        if let Some(slot) = self.slot(&key).filter(|slot| !slot.windows.is_empty())
                        {
                            self.command(Command::Raise(slot));
                        }
                    }
                    Some(Id::Corner) => self.command(Command::ShowDesktop),
                    _ => {}
                }
            }
            // Only the supervisor ends the bar.
            WM_CLOSE => {}
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

impl Strip {
    fn click(&self, hwnd: HWND, id: Id, button: Button) {
        // A program that was dragged somewhere is not opened.
        let moved = self.drag.get().is_some_and(|(from, to)| (from - to).abs() > 10.0);
        if moved || self.ghost.borrow().is_some() {
            return;
        }
        let anchor = self.anchor(hwnd, &id);
        let right = button == Button::Right;
        self.command(match (id, button) {
            (Id::Slot(key), _) => {
                let Some(slot) = self.slot(&key) else { return };
                if button == Button::Middle || (button == Button::Left && slot.windows.is_empty()) {
                    self.jumping.borrow_mut().push(key);
                    request_repaint(hwnd);
                }
                match button {
                    Button::Left => Command::Open(slot),
                    Button::Right => Command::Menu(slot, anchor),
                    _ => Command::Launch(slot.launch),
                }
            }
            (Id::Tray(id), Button::Left) => Command::Tray(id, Click::Left),
            (Id::Tray(id), Button::Right) => Command::Tray(id, Click::Right),
            (Id::Start, Button::Right) => Command::StartMenu(anchor),
            (Id::Volume, Button::Middle) => Command::Mute,
            (Id::Empty, Button::Right) => {
                let POINT { x, y } = rs_ui::monitor::cursor();
                Command::BarMenu(if self.edge.is_vertical() {
                    POINT { y, ..anchor }
                } else {
                    POINT { x, ..anchor }
                })
            }
            (Id::Load, Button::Left) => Command::Launch(rs_ui::shell::task_manager()),
            (Id::Network | Id::Volume | Id::Battery, Button::Left) => {
                // At the same place, whichever part was pressed.
                Command::Toggle(Panel::Quick, self.anchor(hwnd, &Id::Volume))
            }
            (Id::Battery, _) if right => Command::Launch("ms-settings:powersleep".into()),
            (Id::Volume, _) if right => Command::Launch("ms-settings:sound".into()),
            (Id::Network, _) if right => Command::Launch("ms-settings:network".into()),
            (Id::Bell, _) if right => Command::Launch("ms-settings:notifications".into()),
            (Id::Clock, _) if right => Command::Launch("ms-settings:dateandtime".into()),
            (_, Button::Right | Button::Middle | Button::Back | Button::Forward) => return,
            (Id::Start, _) => Command::Launcher(LauncherPage::Start),
            (Id::Search, _) => Command::Launcher(LauncherPage::Search),
            (Id::Widgets, _) => Command::Widgets,
            (Id::Spaces, _) => Command::Toggle(Panel::Spaces, anchor),
            (Id::Overflow, _) => Command::Toggle(Panel::Overflow, anchor),
            (Id::Clock, _) => Command::Toggle(Panel::Calendar, anchor),
            (Id::Bell, _) => Command::Toggle(Panel::Notices, anchor),
            (Id::Return, _) => Command::Launch(rs_ui::shell::SWITCH.into()),
            (Id::Desktops, _) => Command::Overview,
            (Id::Language, _) => Command::Language,
            (Id::Corner, _) => Command::ShowDesktop,
            (Id::Empty, _) => return,
        });
    }
}

fn network_symbol(network: Network) -> (char, Color) {
    match network {
        Network::Wifi => ('\u{E701}', theme::text()),
        Network::Wired => ('\u{E839}', theme::text()),
        Network::NoInternet => ('\u{E774}', theme::attention()),
        Network::Offline => ('\u{F384}', theme::faint()),
    }
}

fn network_tip(network: Network) -> &'static str {
    match network {
        Network::Wifi => "Wi-Fi: internet access",
        Network::Wired => "Network: internet access",
        Network::NoInternet => "Connected, no internet",
        Network::Offline => "Not connected",
    }
}

fn battery_symbol(battery: Battery) -> char {
    const DISCHARGING: [char; 11] = [
        '\u{E850}', '\u{E851}', '\u{E852}', '\u{E853}', '\u{E854}', '\u{E855}', '\u{E856}',
        '\u{E857}', '\u{E858}', '\u{E859}', '\u{E83F}',
    ];
    const CHARGING: [char; 11] = [
        '\u{E85A}', '\u{E85B}', '\u{E85C}', '\u{E85D}', '\u{E85E}', '\u{E85F}', '\u{E860}',
        '\u{E861}', '\u{E862}', '\u{E83E}', '\u{EA93}',
    ];
    let set = if battery.charging { CHARGING } else { DISCHARGING };
    set[usize::from(battery.percent.min(100) / 10)]
}

#[cfg(test)]
mod tests {
    use rs_ui::image;

    use super::*;

    fn slot(name: &str, windows: usize, active: bool, attention: bool) -> Slot {
        let window = |index: usize| SlotWindow {
            hwnd: HWND(index as *mut _),
            title: name.into(),
            active: active && index == 0,
        };
        Slot {
            key: name.into(),
            name: name.into(),
            launch: name.into(),
            icon: image::from_shell_item(&format!(r"C:\Windows\{name}"), 48).ok().map(Icon::from),
            pinned: true,
            windows: (0..windows).map(window).collect(),
            attention,
            progress: (windows == 2).then_some(Progress::Running(0.6)),
            badge: None,
        }
    }

    fn model() -> Model {
        Model {
            centered: true,
            search: true,
            widgets: true,
            spaces: true,
            launcher_open: None,
            panel: Some(Panel::Overflow),
            slots: vec![
                slot("explorer.exe", 1, true, false),
                slot("System32\\notepad.exe", 2, false, false),
                slot("regedit.exe", 0, false, false),
                slot("System32\\mspaint.exe", 1, false, true),
                slot("System32\\cmd.exe", 1, false, false),
            ],
            hidden_icons: 3,
            status: Status {
                network: Network::Wired,
                battery: Some(Battery { percent: 80, charging: false }),
                language: Some("ENG".into()),
            },
            volume: Some(Volume { level: 0.6, muted: false }),
            load: Some((23, 88)),
            unseen: Some(2),
            desktops: Some((1, 3)),
            time: "11:42 PM".into(),
            date: "12/25/2026".into(),
            ..Default::default()
        }
    }

    fn strip(width: f32, scale: f32, style: BarStyle, edge: Edge) -> ViewWindow<Strip> {
        // SAFETY: COM for the icons of this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let view = Strip {
            app: HWND::default(),
            dpi: (scale * 96.0) as u32,
            style,
            edge,
            model: RefCell::new(model()),
            commands: RefCell::default(),
            places: RefCell::default(),
            drag: Cell::new(None),
            ghost: RefCell::default(),
            jumping: RefCell::default(),
            last_active: Cell::new(0),
            away: Cell::new(false),
            under: RefCell::default(),
        };
        let size = (
            (width * scale) as i32,
            ((48.0 + if style == BarStyle::Floating { 14.0 } else { 0.0 }) * scale) as i32,
        );
        let size = if edge.is_vertical() { (size.1, size.0) } else { size };
        let place = RECT { left: 0, top: 0, right: size.0, bottom: size.1 };
        let mut options = ViewOptions::popup("rs-bar-test", place, scale);
        options.edge = if style == BarStyle::Full { glass::Edge::Flat } else { glass::Edge::Dock };
        ViewWindow::create(&options, Rc::new(view)).unwrap()
    }

    /// Nothing overlaps and nothing leaves the bar, at every scaling and also when it is narrow.
    #[test]
    fn everything_fits() {
        let sizes = [1.0, 1.25, 1.5, 1.75, 2.0]
            .into_iter()
            .flat_map(|scale| [900.0, 1280.0, 1920.0, 3440.0].map(|width| (scale, width)));
        for (scale, width) in sizes {
            let kinds = [BarStyle::Full, BarStyle::Floating];
            for (style, edge) in kinds.into_iter().flat_map(|style| Edge::ALL.map(|e| (style, e))) {
                let window = strip(width, scale, style, edge);
                window.snapshot().unwrap();
                let mut places = window.view().places.take();
                for (id, place) in &mut places {
                    *place = turned(*place, edge);
                    assert!(place.y >= 0.0 && place.bottom() <= 62.01, "{id:?} {edge:?}");
                }
                places.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
                assert!(places.first().unwrap().1.x >= 0.0);
                assert!(places.last().unwrap().1.right() <= width + 0.01);
                for pair in places.windows(2) {
                    let gap = pair[1].1.x - pair[0].1.right();
                    assert!(gap > -0.01, "{:?} covers {:?}", pair[0], pair[1]);
                }
            }
        }
    }

    #[test]
    fn a_right_click_between_the_islands_opens_the_menu() {
        use rs_ui::view::Input;
        for edge in Edge::ALL {
            let window = strip(1600.0, 1.0, BarStyle::Floating, edge);
            window.snapshot().unwrap();
            // Far from the middle and the ends, where the islands are.
            let at = if edge.is_vertical() { (31.0, 330.0) } else { (330.0, 31.0) };
            assert_eq!(window.under(at), Some(Id::Empty), "{edge:?}");
            let click = Input::Click { id: Id::Empty, button: Button::Right, at };
            window.view().input(window.hwnd(), click);
            let commands = window.view().commands.take();
            assert!(matches!(commands.as_slice(), [Command::BarMenu(_), ..]), "{edge:?}");
        }
    }

    #[test]
    fn the_programs_move_to_the_left() {
        let window = strip(1600.0, 1.0, BarStyle::Floating, Edge::Bottom);
        let start = || {
            window.snapshot().unwrap();
            let places = window.view().places.borrow();
            places.iter().find(|(id, _)| *id == Id::Start).map(|(_, place)| place.x).unwrap()
        };
        assert!(start() > 300.0);
        window.view().model.borrow_mut().centered = false;
        assert!(start() < 100.0);
    }

    #[test]
    fn hidden_bars_stay_on_their_own_screen() {
        let screen =
            |left: i32, top: i32| RECT { left, top, right: left + 1000, bottom: top + 800 };
        let (own, right, below) = (screen(0, 0), screen(1000, 0), screen(0, 800));
        let strip = RECT { left: 938, ..own };
        // Nothing there: it slides out, except for the line that feels the pointer.
        let gone = slid(strip, Edge::Right, 1.0, &[below]);
        assert_eq!((gone.left, gone.right), (998, 1060));
        // Another screen: it gets thin instead.
        let gone = slid(strip, Edge::Right, 1.0, &[right, below]);
        assert_eq!(gone, RECT { left: 998, ..own });
        assert_eq!(slid(strip, Edge::Right, 0.0, &[right]), strip);
        for edge in Edge::ALL {
            let strip = match edge {
                Edge::Top => RECT { bottom: 62, ..own },
                Edge::Bottom => RECT { top: 738, ..own },
                Edge::Left => RECT { right: 62, ..own },
                Edge::Right => strip,
            };
            let around = [screen(-1000, 0), right, screen(0, -800), below];
            let gone = slid(strip, edge, 1.0, &around);
            assert!(around.iter().all(|other| !overlaps(gone, *other)), "{edge:?}");
            assert!(overlaps(gone, own), "{edge:?} cannot be found again");
        }
    }

    #[test]
    fn things_are_dropped_where_they_are_at_every_side() {
        for edge in Edge::ALL {
            let window = strip(1100.0, 1.25, BarStyle::Floating, edge);
            window.snapshot().unwrap();
            let strip = window.view();
            let places = strip.places.borrow().clone();
            for (id, place) in &places {
                // Files come in pixels of the window.
                let (x, y) = place.center();
                let at = ((x * 1.25) as i32, (y * 1.25) as i32);
                assert_eq!(strip.id_at(at).as_ref(), Some(id), "{edge:?}");
            }
            // A program dragged along the bar lands on the one under the pointer.
            let slots: Vec<_> = places
                .iter()
                .filter_map(|(id, place)| match id {
                    Id::Slot(key) => Some((key.as_str(), strip.along(place.center()))),
                    _ => None,
                })
                .collect();
            let ((first, start), (last, end)) = (slots[0], slots[slots.len() - 1]);
            assert_eq!(strip.drop_target(first, end).as_deref(), Some(last), "{edge:?}");
            assert_eq!(strip.drop_target(first, start), None, "not on itself");
        }
    }

    #[test]
    fn dates_lose_their_year() {
        assert_eq!(short_date("12/25/2026"), "12/25");
        assert_eq!(short_date("2026-12-25"), "12-25");
        assert_eq!(short_date("25.12.2026"), "25.12");
        assert_eq!(short_date("something"), "something");
    }

    /// `RS_PICTURES=folder cargo test -p rs-bar -- --ignored pictures`
    #[test]
    #[ignore = "needs a folder for the pictures"]
    fn pictures() {
        let folder = std::path::PathBuf::from(std::env::var("RS_PICTURES").unwrap());
        for (name, style, scale, edge) in [
            ("bar", BarStyle::Full, 1.0, Edge::Bottom),
            ("bar-floating", BarStyle::Floating, 1.0, Edge::Bottom),
            ("bar-large", BarStyle::Full, 1.5, Edge::Bottom),
            ("bar-left", BarStyle::Full, 1.0, Edge::Left),
            ("bar-right", BarStyle::Floating, 1.0, Edge::Right),
        ] {
            let window = strip(1100.0, scale, style, edge);
            for _ in 0..90 {
                window.snapshot().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            window.save_picture(&folder.join(format!("{name}.bmp"))).unwrap();
        }
    }
}
