//! A window with something drawn in it that reacts to the mouse.
//!
//! A view draws a frame and names the places that react ([`Painter::zone`]). It then hears what
//! happened in terms of those names. It is drawn again only when something under the pointer
//! changes or when it asks for it.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    hash::Hash,
    rc::Rc,
    time::Instant,
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        BeginPaint, ClientToScreen, EndPaint, InvalidateRect, PAINTSTRUCT, ScreenToClient,
    },
    UI::{
        Controls::WM_MOUSELEAVE,
        Input::KeyboardAndMouse::{
            GetDoubleClickTime, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT,
            TrackMouseEvent,
        },
        WindowsAndMessaging::{
            ChangeWindowMessageFilterEx, DestroyWindow, GetClientRect, GetMessageTime,
            GetWindowRect, HTTRANSPARENT, HWND_TOPMOST, KillTimer, MA_NOACTIVATE, MSGFLT_ALLOW,
            PostMessageW, RegisterWindowMessageW, SPI_SETDESKWALLPAPER, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SWP_SHOWWINDOW, SetTimer, SetWindowPos, WHEEL_DELTA, WINDOW_EX_STYLE,
            WINDOW_STYLE, WM_APP, WM_CAPTURECHANGED, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
            WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETOBJECT, WM_LBUTTONDOWN,
            WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEHWHEEL,
            WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT,
            WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_SHOWWINDOW, WM_SIZE, WM_TIMER,
            WM_XBUTTONUP, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_POPUP,
        },
    },
};
use windows::core::w;

use crate::{
    backdrop::{self, Backdrop},
    flow::Picture,
    frame,
    glass::{self, Edge},
    liquid,
    monitor::Screen,
    motion::{self, Feel, Motion, is_settled},
    packed::Packed,
    painter::{Baked, Cache, Painter, Zone},
    reader::{self, Nodes, Notes},
    recorder::{Frame, Recorder},
    surface::Surface,
    text::Text,
    theme,
    window::{Window, WindowHandler, WindowOptions},
};

/// In points, relative to the window.
pub type Position = (f32, f32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input<Id> {
    /// The pointer moved onto something else, or off everything.
    Hover(Option<Id>),
    Move {
        at: Position,
        held: Option<Id>,
    },
    /// `count` is 2 for the second press of a double click, which is on the same thing.
    Press {
        id: Option<Id>,
        button: Button,
        at: Position,
        count: u32,
    },
    /// Pressed and released on the same thing.
    Click {
        id: Id,
        button: Button,
        at: Position,
    },
    /// After `Click`, if there was one. `held` is where it was pressed.
    Release {
        over: Option<Id>,
        held: Option<Id>,
        button: Button,
        at: Position,
    },
    /// Positive is up or right.
    Wheel {
        over: Option<Id>,
        notches: f32,
        sideways: bool,
    },
}

pub trait View: 'static {
    type Id: Clone + PartialEq + Hash + 'static;

    /// Must not call anything that pumps messages.
    fn draw(&self, painter: &mut Painter<'_, Self::Id>);

    fn input(&self, hwnd: HWND, input: Input<Self::Id>);

    /// The mouse was pressed on the shadow around the window.
    fn outside(&self, hwnd: HWND) {
        let _ = hwnd;
    }

    /// Sees every message first.
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let _ = (hwnd, msg, w, l);
        None
    }
}

/// The drawing and mouse side of a window.
struct Host<V: View> {
    view: Rc<V>,
    text: Text,
    surface: RefCell<Option<Surface>>,
    /// The newest frame.
    newest: RefCell<Option<Rc<Frame>>>,
    /// The frame that the surface holds. `None` if it holds only parts of one, or nothing.
    ready: RefCell<Option<Rc<Frame>>>,
    /// The frame that Windows shows.
    shown: RefCell<Option<Rc<Frame>>>,
    cache: RefCell<Cache>,
    zones: RefCell<Vec<Zone<V::Id>>>,
    scale: Cell<f32>,
    edge: Edge,
    glass: RefCell<Option<Material>>,
    /// What was behind the window when it opened.
    behind: RefCell<Option<Backdrop>>,
    motion: RefCell<Motion>,
    /// When the last frame was, while something moves.
    clock: Cell<Option<Instant>>,
    opening: Cell<Opening>,
    /// What is shown of it on the way.
    stage: RefCell<Option<Surface>>,
    /// Somebody drags the window or one of its edges.
    dragged: Cell<bool>,
    /// Keeps the picture that is on the screen, whatever changes.
    frozen: Cell<bool>,
    /// What should be on the screen now.
    #[cfg(debug_assertions)]
    screen: RefCell<Vec<u32>>,
    /// Whether there is one.
    is_painted: Cell<bool>,
    takes_focus: bool,
    pointer: Cell<Option<Position>>,
    hovered: RefCell<Option<V::Id>>,
    /// The held button, and what it was pressed on.
    held: RefCell<Option<(Button, Option<V::Id>)>>,
    last_press: Cell<(u32, Button, Position, u32)>,
    last_pressed: RefCell<Option<V::Id>>,
    /// What a screen reader can say.
    nodes: Nodes,
}

/// The finished glass, for one place and size of the window.
struct Material {
    place: RECT,
    pixels: Rc<Packed>,
    /// The glass with the panes that never move, and what they were drawn for.
    baked: Baked,
}

/// How far a window has come on its way in or out.
#[derive(Clone, Copy)]
struct Opening {
    /// 0 is gone, 1 is there.
    value: f32,
    velocity: f32,
    target: f32,
    /// It grows from the top edge instead of the bottom one.
    from_top: bool,
}

impl Opening {
    const DONE: Self = Self { value: 1.0, velocity: 0.0, target: 1.0, from_top: false };

    fn is_leaving(self) -> bool {
        self.target == 0.0
    }
}

/// Runs only while something moves. The window must not use it for anything else.
const MOTION_TIMER: usize = 0xE602;
/// Windows rounds this up to its own clock, about 64 frames per second.
const MOTION_INTERVAL: u32 = 10;
/// When nothing has been drawn for a while, the frame is given back. Windows keeps what is on the
/// screen, and the next frame is drawn from the start anyway.
const REST_TIMER: usize = 0xE603;
const REST: u32 = 2_000;
/// Not worth it for fewer pixels than this.
const LARGE: usize = 1 << 18;

thread_local! {
    /// The shadow around each layered window, in pixels.
    static MARGINS: RefCell<HashMap<isize, i32>> = RefCell::default();
}

/// The width of the shadow around the content of one of our windows, in pixels.
pub fn margin_of(hwnd: HWND) -> i32 {
    MARGINS.with_borrow(|margins| margins.get(&(hwnd.0 as isize)).copied().unwrap_or(0))
}

/// The place on the screen of a point in a window of ours, given in points as in drawing.
pub fn to_screen(hwnd: HWND, (x, y): Position) -> POINT {
    let content = content_rect(hwnd);
    let scale = frame::scale(hwnd);
    let place = |start: i32, at: f32| start + (at * scale).round() as i32;
    POINT { x: place(content.left, x), y: place(content.top, y) }
}

/// The other way round.
pub fn from_screen(hwnd: HWND, at: POINT) -> Position {
    let content = content_rect(hwnd);
    let scale = frame::scale(hwnd);
    ((at.x - content.left) as f32 / scale, (at.y - content.top) as f32 / scale)
}

/// Where a window of ours is on the screen, without its shadow.
pub fn content_rect(hwnd: HWND) -> RECT {
    let mut window = RECT::default();
    // SAFETY: a valid out-pointer; a stale handle leaves it empty.
    let _ = unsafe { GetWindowRect(hwnd, &mut window) };
    grow(window, -margin_of(hwnd))
}

/// Width and height of a window's content without its shadow, in pixels.
pub fn content_size(hwnd: HWND) -> (i32, i32) {
    let mut client = RECT::default();
    // SAFETY: a valid out-pointer; a stale handle leaves it empty.
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    let shadow = 2 * margin_of(hwnd);
    ((client.right - shadow).max(0), (client.bottom - shadow).max(0))
}

fn grow(area: RECT, by: i32) -> RECT {
    RECT {
        left: area.left - by,
        top: area.top - by,
        right: area.right + by,
        bottom: area.bottom + by,
    }
}

pub struct ViewOptions<'a> {
    pub class: &'a str,
    pub title: &'a str,
    /// In pixels.
    pub rect: RECT,
    pub scale: f32,
    pub style: WINDOW_STYLE,
    pub ex_style: WINDOW_EX_STYLE,
    pub edge: Edge,
}

impl<'a> ViewOptions<'a> {
    /// A small window above the others that does not take the keyboard.
    pub fn popup(class: &'a str, rect: RECT, scale: f32) -> Self {
        Self {
            class,
            title: "",
            rect,
            scale,
            style: WS_POPUP,
            ex_style: WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            edge: Edge::Card(18.0),
        }
    }

    /// How round its corners are, in points.
    pub fn round(mut self, radius: f32) -> Self {
        self.edge = Edge::Card(radius);
        self
    }

    /// The same, but it can have the keyboard.
    pub fn focused(mut self) -> Self {
        self.ex_style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        self
    }
}

pub struct ViewWindow<V: View> {
    window: Window,
    host: Rc<Host<V>>,
}

impl<V: View> ViewWindow<V> {
    pub fn create(options: &ViewOptions<'_>, view: Rc<V>) -> windows::core::Result<Self> {
        let edge = options.edge;
        let behind = matches!(edge, Edge::Card(_)).then(|| {
            // As far as the rim can bend.
            Backdrop::capture(options.rect, (40.0 * options.scale) as i32)
        });
        let host = Rc::new(Host {
            view,
            text: Text::get()?,
            surface: RefCell::default(),
            newest: RefCell::default(),
            ready: RefCell::default(),
            shown: RefCell::default(),
            cache: RefCell::default(),
            zones: RefCell::default(),
            scale: Cell::new(options.scale),
            edge,
            glass: RefCell::default(),
            behind: RefCell::new(behind.flatten()),
            motion: RefCell::default(),
            clock: Cell::new(None),
            opening: Cell::new(Opening::DONE),
            stage: RefCell::default(),
            dragged: Cell::new(false),
            frozen: Cell::new(false),
            #[cfg(debug_assertions)]
            screen: RefCell::default(),
            is_painted: Cell::new(false),
            takes_focus: !options.ex_style.contains(WS_EX_NOACTIVATE),
            pointer: Cell::new(None),
            hovered: RefCell::default(),
            held: RefCell::default(),
            last_press: Cell::new((0, Button::Left, (0.0, 0.0), 0)),
            last_pressed: RefCell::new(None),
            nodes: Nodes::default(),
        });
        let margin = (edge.margin() * options.scale).round() as i32;
        let window = Window::create(
            &WindowOptions {
                class: options.class,
                title: options.title,
                style: options.style,
                ex_style: options.ex_style | WS_EX_LAYERED,
                rect: grow(options.rect, margin),
            },
            host.clone(),
        )?;
        MARGINS.with_borrow_mut(|margins| margins.insert(window.hwnd().0 as isize, margin));
        // Colors are chosen in a program without administrator rights. Ours that have them want to
        // hear of it too. The message carries nothing, so anybody may send it.
        // SAFETY: our own live window; no struct is passed.
        let heard = unsafe {
            ChangeWindowMessageFilterEx(window.hwnd(), theme::changed_message(), MSGFLT_ALLOW, None)
        };
        if let Err(error) = heard {
            tracing::debug!(%error, "new colors come only after a restart");
        }
        if edge == Edge::Window {
            glass::dress_window(window.hwnd());
        }
        Ok(Self { window, host })
    }

    pub fn hwnd(&self) -> HWND {
        self.window.hwnd()
    }

    /// The shadow around the content, in pixels.
    pub fn margin(&self) -> i32 {
        margin_of(self.hwnd())
    }

    pub fn view(&self) -> &Rc<V> {
        &self.host.view
    }

    pub fn scale(&self) -> f32 {
        self.host.scale.get()
    }

    pub fn repaint(&self) {
        request_repaint(self.hwnd());
    }

    /// Above all other windows, without taking the keyboard.
    pub fn show(&self) {
        let flags = SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_SHOWWINDOW.0;
        self.set_pos(Some(HWND_TOPMOST), RECT::default(), flags);
        // What was asked for while it was hidden is lost: Windows paints only what can be seen.
        self.repaint();
    }

    /// Lets the window grow out of an edge while it appears. Comes before [`Self::show`].
    pub fn animate_in(&self, from_top: bool) {
        if motion::enabled() {
            // Not from nothing: it should be readable at once.
            let opening = Opening { value: 0.3, velocity: 0.0, target: 1.0, from_top };
            self.host.opening.set(opening);
            self.host.keep_moving(self.hwnd());
        }
        self.host.refresh(self.hwnd());
    }

    /// Lets the window fade, and destroys it at the end. It does not react any more.
    pub fn fade_out(self) {
        if motion::enabled() {
            self.window.release();
            leave(&self.host, self.hwnd());
        }
    }

    /// While frozen, the window can be moved without being drawn: Windows moves the finished picture.
    /// Afterwards it is drawn with everything that has changed.
    pub fn freeze(&self, on: bool) {
        if self.host.frozen.replace(on) && !on {
            self.repaint();
        }
    }

    /// Draws at once instead of with the next message.
    pub fn draw_now(&self) {
        let hwnd = self.hwnd();
        if let Err(error) = self.host.frame(hwnd).and_then(|()| self.host.present(hwnd)) {
            tracing::error!(%error, "painting failed");
        }
    }

    /// Moves the picture as it is.
    pub fn move_to(&self, rect: RECT) {
        self.set_pos(Some(HWND_TOPMOST), grow(rect, margin_of(self.hwnd())), 0);
    }

    pub fn place(&self, rect: RECT) {
        let rect = grow(rect, margin_of(self.hwnd()));
        self.set_pos(Some(HWND_TOPMOST), rect, 0);
        self.repaint();
    }

    fn set_pos(&self, after: Option<HWND>, rect: RECT, flags: u32) {
        let RECT { left, top, right, bottom } = rect;
        let flags =
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(flags | SWP_NOACTIVATE.0);
        // SAFETY: our own live window.
        let result = unsafe {
            SetWindowPos(self.hwnd(), after, left, top, right - left, bottom - top, flags)
        };
        if let Err(error) = result {
            tracing::warn!(%error, "could not place a window");
        }
    }

    /// The window as it is now, for [`crate::flow`].
    pub fn picture(&self) -> windows::core::Result<Picture> {
        let (width, _, pixels) = self.snapshot()?;
        Ok(Picture { place: grow(content_rect(self.hwnd()), self.margin()), width, pixels })
    }

    /// The pixels of a frame as premultiplied `0xAARRGGBB`, for tests and pictures.
    pub fn snapshot(&self) -> windows::core::Result<(usize, usize, Vec<u32>)> {
        self.host.compose(self.hwnd(), true)?;
        let mut surface = self.host.surface.borrow_mut();
        let Some(surface) = surface.as_mut() else { return Ok((0, 0, Vec::new())) };
        let (width, height) = surface.size();
        Ok((width, height, surface.pixels().to_vec()))
    }

    /// What reacts to the mouse at a point, as in the last frame.
    pub fn under(&self, at: Position) -> Option<V::Id> {
        self.host.under(at)
    }
}

fn leave<V: View>(host: &Host<V>, hwnd: HWND) {
    let opening = host.opening.get();
    host.opening.set(Opening { target: 0.0, velocity: 0.0, ..opening });
    host.keep_moving(hwnd);
}

impl<V: View> ViewWindow<V> {
    /// Writes a frame as a bitmap file.
    pub fn save_picture(&self, file: &std::path::Path) -> std::io::Result<()> {
        let (width, height, pixels) = self.snapshot().map_err(std::io::Error::other)?;
        let mut bytes = Vec::with_capacity(54 + pixels.len() * 4);
        bytes.extend(b"BM");
        for value in [54 + pixels.len() as u32 * 4, 0, 54, 40, width as u32] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend((-(height as i32)).to_le_bytes());
        for value in [1 | 32 << 16, 0, 0, 0, 0, 0, 0u32] {
            bytes.extend(value.to_le_bytes());
        }
        for pixel in &pixels {
            // On a gray page, so the shadow can be seen.
            let [a, r, g, b] = pixel.to_be_bytes();
            let rest = 120.0 * (1.0 - f32::from(a) / 255.0);
            bytes.extend([b, g, r].map(|channel| (f32::from(channel) + rest) as u8));
            bytes.push(255);
        }
        std::fs::write(file, bytes)
    }
}

/// Copies `from`, made smaller around `pivot`. Writes every pixel of `to`.
fn zoom_into(to: &mut [u32], from: &[u32], width: usize, zoom: f32, pivot: (f32, f32)) {
    let height = from.len() / width;
    // In 1/256 of a pixel.
    let place = |at: usize, pivot: f32| {
        (((at as f32 + 0.5 - pivot) / zoom + pivot - 0.5) * 256.0).round() as i32
    };
    let there = |place: i32, length: usize| place >= 0 && ((place >> 8) as usize + 1) < length;
    let columns: Vec<i32> = (0..width).map(|x| place(x, pivot.0)).collect();
    // They only grow, so what lies beside the picture is at both ends.
    let first = columns.iter().position(|x| there(*x, width)).unwrap_or(width);
    let last = columns.iter().rposition(|x| there(*x, width)).map_or(first, |last| last + 1);
    let columns: Vec<(usize, u32)> =
        columns[first..last].iter().map(|x| ((x >> 8) as usize, (x & 255) as u32)).collect();
    let mix = |a: u32, b: u32, f: u32| {
        let half = |a: u32, b: u32| {
            ((a & 0x00ff_00ff) * (256 - f) + (b & 0x00ff_00ff) * f) >> 8 & 0x00ff_00ff
        };
        half(a, b) | half(a >> 8, b >> 8) << 8
    };
    for (y, row) in to.chunks_exact_mut(width).enumerate() {
        let y = place(y, pivot.1);
        if !there(y, height) {
            row.fill(0);
            continue;
        }
        let (above, below) = from[(y >> 8) as usize * width..][..2 * width].split_at(width);
        let fy = (y & 255) as u32;
        row[..first].fill(0);
        row[last..].fill(0);
        for (pixel, &(x, fx)) in row[first..last].iter_mut().zip(&columns) {
            let (a, b, c, d) = (above[x], above[x + 1], below[x], below[x + 1]);
            // Most of a window has one color, and mixing that changes nothing.
            *pixel =
                if a == b && a == c && a == d { a } else { mix(mix(a, b, fx), mix(c, d, fx), fy) };
        }
    }
}

/// From the bar, which hears of every new window, to the desktop: somebody drags something.
pub fn drag_message() -> u32 {
    // SAFETY: a static string that ends with NUL.
    unsafe { RegisterWindowMessageW(w!("rs-shell drag began")) }
}

/// Sent by [`fade`].
const WM_FADE: u32 = WM_APP + 0x3f00;

/// Lets a window fade away and then destroys it, from inside its own view.
pub fn fade(hwnd: HWND) {
    // SAFETY: posting takes no pointers.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_FADE, WPARAM(0), LPARAM(0)) };
}

/// Since Windows made this process, which is before its first line of code.
pub fn process_age() -> std::time::Duration {
    use windows::Win32::{
        Foundation::FILETIME,
        System::{
            SystemInformation::GetSystemTimeAsFileTime,
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
    };
    let ticks =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    let (mut created, mut unused) = (FILETIME::default(), [FILETIME::default(); 3]);
    let [exited, kernel, user] = &mut unused;
    // SAFETY: the pseudo-handle is always valid, and so are the out-pointers.
    let now = unsafe {
        let _ = GetProcessTimes(GetCurrentProcess(), &mut created, exited, kernel, user);
        GetSystemTimeAsFileTime()
    };
    std::time::Duration::from_nanos(ticks(now).saturating_sub(ticks(created)) * 100)
}

/// Marks the whole window for painting. Repeated calls before the next `WM_PAINT` are merged.
pub fn request_repaint(hwnd: HWND) {
    // SAFETY: no pointers are passed; a stale handle only makes the call fail.
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

pub fn low_word(value: isize) -> i32 {
    i32::from(value as u16 as i16)
}

pub fn high_word(value: isize) -> i32 {
    i32::from((value >> 16) as u16 as i16)
}

impl<V: View> Host<V> {
    fn margin(&self, hwnd: HWND) -> i32 {
        margin_of(hwnd)
    }

    /// Computes the glass if the window is new, or has moved or changed its size.
    fn update_glass(&self, hwnd: HWND, place: RECT, margin: i32) {
        let size = |of: RECT| (of.right - of.left, of.bottom - of.top);
        let still_good = |glass: &Material| {
            glass.place == place || (self.dragged.get() && size(glass.place) == size(place))
        };
        if self.glass.borrow().as_ref().is_some_and(still_good) {
            return;
        }
        if matches!(self.edge, Edge::Dock | Edge::Clear) {
            // A window as large as the screen would only waste memory on nothing.
            let is_clear = self.edge == Edge::Clear;
            let size = (place.right - place.left) * (place.bottom - place.top);
            let pixels =
                if is_clear { Packed::default() } else { Packed::new(&vec![0; size as usize]) };
            let pixels = Rc::new(pixels);
            self.glass.replace(Some(Material { place, pixels, baked: RefCell::default() }));
            return;
        }
        let area = grow(place, -margin);
        let maximized = self.edge == Edge::Window && frame::is_maximized(hwnd);
        let scale = self.scale.get();
        let (width, height) =
            ((place.right - place.left) as usize, (place.bottom - place.top) as usize);
        let mut pixels = vec![0; width * height];
        let inside = RECT {
            left: margin,
            top: margin,
            right: width as i32 - margin,
            bottom: height as i32 - margin,
        };
        let mut render = |backdrop: &Backdrop| {
            let mut glass = self.edge.glass(backdrop, area, scale);
            if maximized {
                (glass.radius, glass.shadow) = (0.0, 0.0);
            }
            liquid::render(&mut pixels, width, inside, (place.left, place.top), backdrop, &glass);
        };
        match &*self.behind.borrow() {
            Some(backdrop) => render(backdrop),
            None => {
                let middle =
                    POINT { x: (area.left + area.right) / 2, y: (area.top + area.bottom) / 2 };
                render(&backdrop::desktop(Screen::at(middle).rect));
            }
        }
        // While an edge is dragged, every picture is used only once.
        let once = self.dragged.get();
        let pixels = Rc::new(if once { Packed::Pixels(pixels) } else { Packed::new(&pixels) });
        self.glass.replace(Some(Material { place, pixels, baked: RefCell::default() }));
    }

    /// Draws the content. Nothing is on the screen yet.
    fn frame(&self, hwnd: HWND) -> windows::core::Result<()> {
        self.compose(hwnd, self.opening.get().value != 1.0)
    }

    /// `wants_all`: every pixel is needed, not only those that are new.
    fn compose(&self, hwnd: HWND, wants_all: bool) -> windows::core::Result<()> {
        let can_wait = !wants_all || self.ready.borrow().is_some();
        if self.frozen.get() && self.is_painted.get() && can_wait {
            return Ok(());
        }
        let mut client = RECT::default();
        let mut corner = POINT::default();
        // SAFETY: valid out-pointers, and `hwnd` is our live window.
        unsafe {
            GetClientRect(hwnd, &mut client)?;
            let _ = ClientToScreen(hwnd, &mut corner);
        }
        let (width, height) = (client.right as usize, client.bottom as usize);
        let margin = self.margin(hwnd);
        if client.right <= 2 * margin || client.bottom <= 2 * margin {
            self.forget();
            return Ok(());
        }
        self.update_glass(
            hwnd,
            RECT {
                left: corner.x,
                top: corner.y,
                right: corner.x + client.right,
                bottom: corner.y + client.bottom,
            },
            margin,
        );
        let mut surface = self.surface.borrow_mut();
        if surface.as_ref().is_some_and(|surface| surface.size() != (width, height)) {
            *surface = None; // free the old pixels before allocating new ones
            self.ready.replace(None);
        }
        let scale = self.scale.get();
        let now = Instant::now();
        let step = self.clock.get().map_or(1.0 / 60.0, |last| (now - last).as_secs_f32());
        let mut zones = Vec::new();
        let mut notes = reader::is_listening().then(Notes::default);
        let (moving, drawn) = {
            let hovered = self.hovered.borrow();
            let held = self.held.borrow();
            let glass = self.glass.borrow();
            let mut cache = self.cache.borrow_mut();
            let mut motion = self.motion.borrow_mut();
            motion.begin(step);
            let size = (client.right, client.bottom);
            let canvas = Recorder::new(&mut surface, size, (margin, margin));
            let inner = |size: i32| (size - 2 * margin) as f32 / scale;
            let mut painter = Painter {
                canvas,
                text: &self.text,
                cache: &mut cache,
                zones: &mut zones,
                hovered: hovered.as_ref(),
                pressed: held.as_ref().and_then(|(_, id)| id.as_ref()),
                scale,
                size: (inner(client.right), inner(client.bottom)),
                glass: glass.as_ref().map(|glass| &glass.pixels),
                baked: glass.as_ref().map(|glass| &glass.baked),
                corner: (corner.x + margin, corner.y + margin),
                motion: &mut motion,
                pointer: self.pointer.get(),
                notes: notes.as_mut(),
            };
            theme::within(self.edge.ground(), || self.view.draw(&mut painter));
            let Painter { canvas, .. } = painter;
            let (ready, shown) = (self.ready.borrow(), self.shown.borrow());
            let drawn = canvas.finish(ready.as_deref(), shown.as_deref(), wants_all);
            cache.sweep();
            (motion.end(), drawn)
        };
        let (frame, is_whole) = drawn.inspect_err(|_| {
            self.ready.replace(None);
        })?;
        let frame = Rc::new(frame);
        self.ready.replace(is_whole.then(|| Rc::clone(&frame)));
        self.newest.replace(Some(frame));
        if let Some(notes) = notes {
            let areas: Vec<_> = zones.iter().map(|zone| zone.area).collect();
            reader::publish(hwnd, &self.nodes, reader::gather(hwnd, &areas, notes, scale));
        }
        self.zones.replace(zones);
        self.clock.set(moving.then_some(now));
        if moving {
            self.keep_moving(hwnd);
        }
        Ok(())
    }

    /// Gives the pixels back. Windows keeps what is on the screen.
    fn drop_surface(&self) {
        self.surface.replace(None);
        self.ready.replace(None);
    }

    /// Everything that can be drawn again, for a window nobody sees.
    fn forget(&self) {
        self.drop_surface();
        self.newest.replace(None);
        self.shown.replace(None);
        self.glass.replace(None);
        self.cache.replace(Cache::default());
    }

    fn keep_moving(&self, hwnd: HWND) {
        // SAFETY: `hwnd` is our live window and no callback is passed. Starting a running timer
        // again only keeps it running.
        unsafe { SetTimer(Some(hwnd), MOTION_TIMER, MOTION_INTERVAL, None) };
    }

    /// The next frame of whatever is moving.
    fn move_on(&self, hwnd: HWND) {
        let mut opening = self.opening.get();
        let opens = !is_settled(opening.value, opening.velocity, opening.target);
        if opens {
            let feel = if opening.is_leaving() { Feel::SNAPPY } else { Feel::SMOOTH };
            let Opening { value, velocity, target, .. } = &mut opening;
            motion::advance(value, velocity, *target, feel, 1.0 / 64.0);
            if is_settled(*value, *velocity, *target) || (*target == 0.0 && *value < 0.06) {
                (*value, *velocity) = (*target, 0.0);
            }
            self.opening.set(opening);
        }
        if opening.is_leaving() && opening.value == 0.0 {
            // SAFETY: our own window on this thread; nothing of `self` is borrowed.
            let _ = unsafe { DestroyWindow(hwnd) };
            return;
        }
        let content = self.clock.get().is_some();
        if !content && !opens {
            // SAFETY: `hwnd` is our live window.
            let _ = unsafe { KillTimer(Some(hwnd), MOTION_TIMER) };
            return;
        }
        let is_gone = self.surface.borrow().is_none();
        let result = if content || is_gone { self.frame(hwnd) } else { Ok(()) };
        if let Err(error) = result.and_then(|()| self.present(hwnd)) {
            tracing::error!(%error, "painting failed");
        }
    }

    /// Draws and shows a layered window.
    fn refresh(&self, hwnd: HWND) {
        if let Err(error) = self.frame(hwnd).and_then(|()| self.present(hwnd)) {
            tracing::error!(%error, "painting failed");
        }
    }

    /// Puts the last frame on the screen.
    fn present(&self, hwnd: HWND) -> windows::core::Result<()> {
        let Opening { value, from_top, .. } = self.opening.get();
        let wants_all = value != 1.0 || self.shown.borrow().is_none();
        if wants_all && self.ready.borrow().is_none() {
            self.compose(hwnd, true)?;
        }
        let Some(newest) = self.newest.borrow().clone() else { return Ok(()) };
        let areas = newest.changes(self.shown.borrow().as_deref());
        if value == 1.0 && areas.is_empty() {
            // It would look the same.
            self.shown.replace(Some(newest));
            self.rest(hwnd);
            return Ok(());
        }
        let mut whole = self.surface.borrow_mut();
        let Some(surface) = whole.as_mut() else { return Ok(()) };
        let mut place = RECT::default();
        // SAFETY: a valid out-pointer, and our own live window.
        unsafe { GetWindowRect(hwnd, &mut place)? };
        let size = (place.right - place.left, place.bottom - place.top);
        if surface.size() != (size.0.max(0) as usize, size.1.max(0) as usize) {
            // Minimized or just resized. The picture would give the window its old size back.
            return Ok(());
        }
        let at = POINT { x: place.left, y: place.top };
        if value == 1.0 {
            self.stage.replace(None);
            let is_all = areas.first() == Some(&newest.whole());
            let result = if is_all {
                surface.show(hwnd, at, 255)
            } else {
                areas.iter().try_for_each(|&area| surface.show_part(hwnd, at, area))
            };
            self.is_painted.set(result.is_ok());
            #[cfg(debug_assertions)]
            self.compare(surface, &areas, result.is_ok());
            // After a failure nobody knows what is there.
            self.shown.replace(result.is_ok().then_some(newest));
            drop(whole);
            self.rest(hwnd);
            return result;
        }
        self.shown.replace(None);
        let (width, height) = surface.size();
        let mut stage = self.stage.borrow_mut();
        let stage = match stage.as_mut().filter(|stage| stage.size() == (width, height)) {
            Some(_) => stage.as_mut(),
            None => Some(stage.insert(Surface::new(width, height)?)),
        };
        let Some(stage) = stage else { return Ok(()) };
        // Grows out of the edge next to the bar.
        let zoom = 0.84 + 0.16 * value;
        let pivot = if from_top { 0.0 } else { height as f32 };
        zoom_into(stage.pixels(), surface.pixels(), width, zoom, (width as f32 / 2.0, pivot));
        let alpha = (value * 1.35).clamp(0.0, 1.0) * 255.0;
        stage.show(hwnd, at, alpha as u8)
    }

    /// Between two changes nobody needs the pixels.
    fn rest(&self, hwnd: HWND) {
        let Some((width, height)) = self.surface.borrow().as_ref().map(Surface::size) else {
            return;
        };
        if self.edge == Edge::Clear && self.clock.get().is_none() {
            self.drop_surface();
        } else if width * height > LARGE {
            // SAFETY: our live window, and no callback. This starts the time anew.
            unsafe { SetTimer(Some(hwnd), REST_TIMER, REST, None) };
        }
    }

    /// In tests: the parts have to add up to what a new picture would be.
    #[cfg(debug_assertions)]
    fn compare(&self, surface: &mut Surface, areas: &[RECT], worked: bool) {
        let (width, height) = surface.size();
        let mut screen = self.screen.borrow_mut();
        screen.resize(width * height, 0);
        for area in areas {
            for y in area.top as usize..area.bottom as usize {
                let row = y * width + area.left as usize..y * width + area.right as usize;
                screen[row.clone()].copy_from_slice(&surface.pixels()[row]);
            }
        }
        if let Some(frame) = &*self.newest.borrow()
            && worked
            && let Some(all) = frame.picture()
        {
            assert!(*screen == all, "a part of the window was not drawn");
        }
    }

    fn paint(&self, hwnd: HWND) {
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: called for WM_PAINT of our own window. BeginPaint must run in every case: it
        // validates the window, and without it Windows would send WM_PAINT again at once.
        unsafe { BeginPaint(hwnd, &mut paint) };
        let result = self.frame(hwnd).and_then(|()| self.present(hwnd));
        // SAFETY: pairs with BeginPaint above.
        let _ = unsafe { EndPaint(hwnd, &paint) };
        if let Err(error) = result {
            tracing::error!(%error, "painting failed");
        }
        // What lies under a resting pointer may have changed.
        self.update_hover(hwnd);
    }

    fn under(&self, at: Position) -> Option<V::Id> {
        let zones = self.zones.borrow();
        zones.iter().rev().find(|zone| zone.area.contains(at)).map(|zone| zone.id.clone())
    }

    fn update_hover(&self, hwnd: HWND) {
        let now = self.pointer.get().and_then(|at| self.under(at));
        if *self.hovered.borrow() != now {
            self.hovered.replace(now.clone());
            request_repaint(hwnd);
            self.view.input(hwnd, Input::Hover(now));
        }
    }

    fn position(&self, hwnd: HWND, l: LPARAM) -> Position {
        let (scale, margin) = (self.scale.get(), self.margin(hwnd));
        let place = |at: i32| (at - margin) as f32 / scale;
        (place(low_word(l.0)), place(high_word(l.0)))
    }

    fn is_outside(&self, hwnd: HWND, at: Position) -> bool {
        let RECT { left, top, right, bottom } = content_rect(hwnd);
        let scale = self.scale.get();
        let (width, height) = ((right - left) as f32 / scale, (bottom - top) as f32 / scale);
        at.0 < 0.0 || at.1 < 0.0 || at.0 >= width || at.1 >= height
    }

    fn press(&self, hwnd: HWND, button: Button, l: LPARAM) {
        let at = self.position(hwnd, l);
        if self.is_outside(hwnd, at) {
            return self.view.outside(hwnd);
        }
        self.pointer.set(Some(at));
        self.update_hover(hwnd);
        // When it was pressed, not when a busy computer gets round to it.
        // SAFETY: no arguments.
        let (now, limit) = unsafe { (GetMessageTime() as u32, GetDoubleClickTime()) };
        let (before, last, place, count) = self.last_press.get();
        let near = (at.0 - place.0).abs() < 4.0 && (at.1 - place.1).abs() < 4.0;
        let count = if last == button && near && now.wrapping_sub(before) <= limit && count == 1 {
            2
        } else {
            1
        };
        let id = self.under(at);
        // Something else may have come below the pointer since the first press.
        let same = self.last_pressed.replace(id.clone()) == id;
        let count = if same { count } else { 1 };
        self.last_press.set((now, button, at, count));
        self.held.replace(Some((button, id.clone())));
        // SAFETY: our own live window. Sends messages back to us, so nothing is borrowed here.
        unsafe { SetCapture(hwnd) };
        request_repaint(hwnd);
        self.view.input(hwnd, Input::Press { id, button, at, count });
    }

    fn release(&self, hwnd: HWND, button: Button, l: LPARAM) {
        let at = self.position(hwnd, l);
        let held = self.held.take();
        // SAFETY: no arguments; fails harmlessly if capture was already lost.
        let _ = unsafe { ReleaseCapture() };
        let Some((pressed, held)) = held.filter(|(pressed, _)| *pressed == button) else { return };
        let over = self.under(at);
        request_repaint(hwnd);
        if let Some(id) = held.clone()
            && over.as_ref() == Some(&id)
        {
            self.view.input(hwnd, Input::Click { id, button: pressed, at });
        }
        self.view.input(hwnd, Input::Release { over, held, button: pressed, at });
        self.update_hover(hwnd);
    }

    fn track_leave(&self, hwnd: HWND) {
        let mut request = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: `request` is fully initialized and outlives the call.
        if let Err(error) = unsafe { TrackMouseEvent(&mut request) } {
            tracing::debug!(%error, "TrackMouseEvent failed");
        }
    }
}

impl<V: View> WindowHandler for Host<V> {
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        if msg == WM_NCDESTROY {
            MARGINS.with_borrow_mut(|margins| margins.remove(&(hwnd.0 as isize)));
        }
        if msg == WM_SIZE && self.edge == Edge::Window {
            // A maximized window reaches beyond the screen, and has no shadow there.
            let margin = if frame::is_maximized(hwnd) {
                frame::overhang(hwnd)
            } else {
                (self.edge.margin() * self.scale.get()).round() as i32
            };
            MARGINS.with_borrow_mut(|margins| margins.insert(hwnd.0 as isize, margin));
            if frame::is_minimized(hwnd) {
                self.forget();
            }
        }
        if matches!(msg, WM_SIZE | WM_SHOWWINDOW | WM_DISPLAYCHANGE) {
            // Windows may have made room for a new picture.
            self.shown.replace(None);
        }
        let recolored = msg == theme::changed_message();
        if recolored || (msg == WM_SETTINGCHANGE && l.0 != 0) {
            // Some palettes follow Windows.
            theme::reload();
            self.glass.replace(None);
            self.cache.borrow_mut().repaint_glass();
            request_repaint(hwnd);
            if recolored {
                // Whatever it answers, the message is done.
                let _ = self.view.message(hwnd, msg, w, l);
                return Some(LRESULT(0));
            }
        }
        if msg == WM_TIMER && w.0 == MOTION_TIMER {
            self.move_on(hwnd);
            return Some(LRESULT(0));
        }
        if msg == WM_TIMER && w.0 == REST_TIMER {
            // SAFETY: `hwnd` is our live window.
            let _ = unsafe { KillTimer(Some(hwnd), REST_TIMER) };
            self.drop_surface();
            return Some(LRESULT(0));
        }
        if msg == WM_FADE {
            if motion::enabled() {
                leave(self, hwnd);
            } else {
                // SAFETY: our own window on this thread.
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            return Some(LRESULT(0));
        }
        if msg == WM_GETOBJECT {
            return reader::answer(hwnd, &self.nodes, w, l);
        }
        if msg == reader::WM_PRESS {
            // As if it had been clicked. The place comes without the shadow.
            let margin = self.margin(hwnd);
            let (x, y) = (low_word(l.0) + margin, high_word(l.0) + margin);
            let at = LPARAM(((y & 0xffff) << 16 | (x & 0xffff)) as isize);
            self.press(hwnd, Button::Left, at);
            self.release(hwnd, Button::Left, at);
            return Some(LRESULT(0));
        }
        if self.opening.get().is_leaving() && msg != WM_DESTROY {
            // Nobody hears from a window that is on its way out.
            return (msg == WM_NCHITTEST).then_some(LRESULT(HTTRANSPARENT as isize));
        }
        if let Some(result) = self.view.message(hwnd, msg, w, l) {
            return Some(result);
        }
        match msg {
            WM_PAINT => self.paint(hwnd),
            // Every pixel is painted, so erasing first would only cause flicker.
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_MOUSEACTIVATE if !self.takes_focus => return Some(LRESULT(MA_NOACTIVATE as isize)),
            WM_SIZE => {
                request_repaint(hwnd);
                return None;
            }
            // The glass shows another part of the wallpaper now. While the window is dragged,
            // Windows moves the finished picture, which costs nothing: to draw it anew for every
            // step would hold the window back behind the pointer.
            WM_MOVE if self.edge == Edge::Window => {
                if !self.dragged.get() {
                    request_repaint(hwnd);
                }
                return None;
            }
            WM_ENTERSIZEMOVE => {
                self.dragged.set(true);
                return None;
            }
            WM_EXITSIZEMOVE => {
                self.dragged.set(false);
                self.glass.replace(None);
                request_repaint(hwnd);
                return None;
            }
            WM_SETTINGCHANGE if !matches!(self.edge, Edge::Card(_)) => {
                if w.0 as u32 == SPI_SETDESKWALLPAPER.0 {
                    backdrop::forget();
                    self.glass.replace(None);
                    request_repaint(hwnd);
                }
                return None;
            }
            WM_DPICHANGED if self.takes_focus => {
                self.scale.set((w.0 & 0xffff) as f32 / 96.0);
                // SAFETY: Windows passes a valid suggested rectangle with this message.
                let RECT { left, top, right, bottom } = unsafe { *(l.0 as *const RECT) };
                // SAFETY: our own live window.
                let _ = unsafe {
                    SetWindowPos(hwnd, None, left, top, right - left, bottom - top, SWP_NOACTIVATE)
                };
                request_repaint(hwnd);
            }
            WM_MOUSEMOVE => {
                let at = self.position(hwnd, l);
                if self.pointer.replace(Some(at)).is_none() {
                    self.track_leave(hwnd);
                }
                self.update_hover(hwnd);
                let held = self.held.borrow().as_ref().and_then(|(_, id)| id.clone());
                self.view.input(hwnd, Input::Move { at, held });
            }
            WM_MOUSELEAVE => {
                self.pointer.set(None);
                self.update_hover(hwnd);
            }
            WM_LBUTTONDOWN => self.press(hwnd, Button::Left, l),
            WM_RBUTTONDOWN => self.press(hwnd, Button::Right, l),
            WM_MBUTTONDOWN => self.press(hwnd, Button::Middle, l),
            WM_LBUTTONUP => self.release(hwnd, Button::Left, l),
            WM_RBUTTONUP => self.release(hwnd, Button::Right, l),
            WM_MBUTTONUP => self.release(hwnd, Button::Middle, l),
            WM_XBUTTONUP => {
                let button = if (w.0 >> 16) & 1 != 0 { Button::Back } else { Button::Forward };
                let at = self.position(hwnd, l);
                self.view.input(hwnd, Input::Release { over: None, held: None, button, at });
                return Some(LRESULT(1));
            }
            WM_CAPTURECHANGED => {
                if l.0 != hwnd.0 as isize && self.held.take().is_some() {
                    request_repaint(hwnd);
                }
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                // Unlike other mouse messages, the wheel reports screen coordinates.
                let mut point = POINT { x: low_word(l.0), y: high_word(l.0) };
                // SAFETY: `point` is a valid in/out pointer and `hwnd` is our live window.
                let _ = unsafe { ScreenToClient(hwnd, &mut point) };
                let scale = self.scale.get();
                let place = |at: i32| (at - self.margin(hwnd)) as f32 / scale;
                let over = self.under((place(point.x), place(point.y)));
                let notches = high_word(w.0 as isize) as f32 / WHEEL_DELTA as f32;
                let sideways = msg == WM_MOUSEHWHEEL;
                self.view.input(hwnd, Input::Wheel { over, notches, sideways });
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;

    use super::*;
    use crate::geometry::rect;

    #[derive(Default)]
    struct Probe {
        clicks: RefCell<Vec<(u32, Button)>>,
        doubles: Cell<u32>,
        drawn: Cell<u32>,
    }

    impl View for Probe {
        type Id = u32;

        fn draw(&self, painter: &mut Painter<'_, u32>) {
            self.drawn.set(self.drawn.get() + 1);
            painter.button(rect(0.0, 0.0, 50.0, 40.0), 4.0, 1);
            painter.button(rect(50.0, 0.0, 50.0, 40.0), 4.0, 2);
        }

        fn input(&self, hwnd: HWND, input: Input<u32>) {
            request_repaint(hwnd);
            match input {
                Input::Click { id, button, .. } => self.clicks.borrow_mut().push((id, button)),
                Input::Press { count: 2, .. } => self.doubles.set(self.doubles.get() + 1),
                _ => {}
            }
        }
    }

    #[test]
    fn a_frozen_window_moves_without_being_drawn() {
        let area = RECT { left: 0, top: 0, right: 200, bottom: 80 };
        let options = ViewOptions::popup("rs-ui-test-frozen", area, 1.0);
        let window = ViewWindow::create(&options, Rc::new(Probe::default())).unwrap();
        let drawn = || window.view().drawn.get();
        // Without a picture there is nothing to keep.
        window.freeze(true);
        window.draw_now();
        assert_eq!(drawn(), 1);
        window.move_to(RECT { top: 40, bottom: 120, ..area });
        window.draw_now();
        assert_eq!(drawn(), 1, "Windows moves the picture");
        window.freeze(false);
        window.draw_now();
        assert_eq!(drawn(), 2);
    }

    #[test]
    fn zooming_leaves_nothing_behind() {
        let (width, height) = (40, 30);
        let from: Vec<u32> = (0..width * height)
            .map(|at| if at / width > 12 { 0xff20_3040 } else { at as u32 * 0x0001_0305 })
            .collect();
        let mut clean = vec![0; from.len()];
        zoom_into(&mut clean, &from, width, 0.8, (20.0, 30.0));
        let mut used = vec![7; from.len()];
        zoom_into(&mut used, &from, width, 0.8, (20.0, 30.0));
        assert!(clean == used);
        assert_eq!((clean[0], clean[28 * width + 20]), (0, 0xff20_3040));
        let mut same = vec![0; from.len()];
        zoom_into(&mut same, &from, width, 1.0, (20.0, 30.0));
        assert_eq!(same[5 * width + 7], from[5 * width + 7]);
    }

    /// [`Host::compare`] looks at the pixels after every step.
    #[test]
    fn parts_add_up_to_the_whole() {
        let area = RECT { left: 0, top: 0, right: 200, bottom: 80 };
        for edge in [Edge::Card(18.0), Edge::Dock, Edge::Clear] {
            let mut options = ViewOptions::popup("rs-ui-test-parts", area, 1.0);
            options.edge = edge;
            let window = ViewWindow::create(&options, Rc::new(Probe::default())).unwrap();
            let margin = window.margin();
            for turn in 0..60 {
                if turn % 5 == 0 {
                    let x = [20, 70, 150][turn / 5 % 3] + margin;
                    let at = LPARAM(((20 + margin) << 16 | x) as isize);
                    // SAFETY: our own live window on this thread; no pointers are passed.
                    unsafe { SendMessageW(window.hwnd(), WM_MOUSEMOVE, None, Some(at)) };
                }
                if turn == 33 {
                    // As after two seconds without a change.
                    window.host.drop_surface();
                }
                if turn == 47 {
                    window.snapshot().unwrap();
                }
                window.draw_now();
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
            assert!(window.host.shown.borrow().is_some());
        }
    }

    /// Real window, real messages: pressing a button changes the mouse capture, which re-enters
    /// the window procedure.
    #[test]
    fn clicks_need_press_and_release_on_the_same_thing() {
        let area = RECT { left: 0, top: 0, right: 200, bottom: 80 };
        let window = ViewWindow::create(
            &ViewOptions::popup("rs-ui-test", area, 2.0),
            Rc::new(Probe::default()),
        )
        .unwrap();
        let send = |msg, x: isize| {
            // SAFETY: our own live window on this thread; no pointers are passed.
            unsafe {
                let at = LPARAM(((30 + 52) << 16) | (x + 52));
                SendMessageW(window.hwnd(), msg, None, Some(at))
            };
        };
        // The window is never shown, so WM_PAINT is sent by hand.
        send(WM_PAINT, 0);
        for (msg, x) in [
            (WM_LBUTTONDOWN, 20),
            (WM_LBUTTONUP, 20),
            (WM_LBUTTONDOWN, 20),
            (WM_LBUTTONUP, 20),
            (WM_RBUTTONDOWN, 150),
            (WM_RBUTTONUP, 150),
            (WM_LBUTTONDOWN, 20),
            (WM_LBUTTONUP, 150),
        ] {
            send(msg, x);
        }
        let clicks = window.view().clicks.borrow();
        assert_eq!(*clicks, [(1, Button::Left), (1, Button::Left), (2, Button::Right)]);
        assert_eq!(window.view().doubles.get(), 1);
    }
    struct Large;

    impl View for Large {
        type Id = u32;

        fn draw(&self, p: &mut Painter<'_, u32>) {
            let area = p.area();
            p.background_with("large", |p| {
                p.well(rect(8.0, 46.0, 230.0, area.h - 54.0), 18.0, 0.2);
                p.glass(rect(246.0, 46.0, area.w - 254.0, area.h - 54.0), 18.0, 0.3);
            });
        }

        fn input(&self, _: HWND, _: Input<u32>) {}
    }

    /// `cargo test --release -p rs-ui -- --ignored --nocapture large_windows`
    #[test]
    #[ignore = "a measurement"]
    fn large_windows() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let look = std::env::var("RS_OWN_LOOK").unwrap_or_default();
        theme::apply(&rs_ipc::config::UiConfig::parse(&look).unwrap());
        let options = ViewOptions {
            class: "rs-ui-large",
            title: "",
            rect: RECT { left: 0, top: 0, right: 1920, bottom: 1030 },
            scale: 1.0,
            style: frame::STYLE,
            ex_style: WS_EX_TOOLWINDOW,
            edge: Edge::Window,
        };
        let window = ViewWindow::create(&options, Rc::new(Large)).unwrap();
        let time = |what: &str, turns: u32, work: &dyn Fn()| {
            let mut all: Vec<_> = (0..turns)
                .map(|_| {
                    let start = Instant::now();
                    work();
                    start.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            all.sort_by(f64::total_cmp);
            println!("{what}: {:.2} ms, slowest {:.2}", all[all.len() / 2], all[all.len() - 1]);
        };
        let host = &window.host;
        time("first frame", 1, &|| host.frame(window.hwnd()).unwrap());
        time("frame", 200, &|| host.frame(window.hwnd()).unwrap());
        time("after moving", 30, &|| {
            host.glass.replace(None);
            host.frame(window.hwnd()).unwrap();
        });
        time("after a rest", 60, &|| {
            host.drop_surface();
            host.frame(window.hwnd()).unwrap();
        });
        let (_, _, pixels) = window.snapshot().unwrap();
        let sum = pixels.iter().fold(7u64, |sum, p| sum.wrapping_mul(31).wrapping_add(*p as u64));
        println!("looks {sum:x}");
    }
}
