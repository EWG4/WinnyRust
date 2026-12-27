//! Lets a window flow into its button when it is minimized, and out of it again.
//!
//! Without explorer.exe Windows only hides and shows the window. It still tells the taskbar about
//! it, right after the window is gone, by asking where its button is. DWM keeps the picture of a
//! minimized window. It is drawn into an empty window of ours once and read from there, so no other
//! program is touched, and what follows does not depend on that window any more.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Mutex,
        mpsc::{self, Sender},
    },
    time::Duration,
};

use rs_ipc::config::{Edge, Movement};
use rs_ui::{
    flow::{self, Path, Picture},
    motion,
    surface::Surface,
    window::{Window, WindowHandler, WindowOptions},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Dwm::{
            DWM_THUMBNAIL_PROPERTIES, DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE, DWMWA_CLOAK,
            DwmFlush, DwmSetWindowAttribute, DwmUpdateThumbnailProperties,
        },
        Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
        UI::WindowsAndMessaging::{
            ANIMATIONINFO, GWL_STYLE, GetWindowLongW, HWND_TOPMOST, IsIconic, SPI_GETANIMATION,
            SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, SystemParametersInfoW, WINDOW_STYLE,
            WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_POPUP,
        },
    },
    core::BOOL,
};

use crate::{
    peek,
    preview::{Thumbnail, register},
    windows_list::is_cloaked,
};

/// The window stays until its picture is there, but not longer than this.
const PATIENCE: Duration = Duration::from_millis(120);
/// "Show the desktop" minimizes everything at once. The first ones are enough to see.
const MOST: usize = 3;
/// `PW_RENDERFULLCONTENT`: also what DWM draws.
const EVERYTHING: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);

type Finder = Box<dyn Fn(HWND) -> Option<(RECT, Edge)>>;

thread_local! {
    /// Where the button of a window is. Only the thread of the bar knows.
    static FINDER: RefCell<Option<Finder>> = const { RefCell::new(None) };
}

/// Windows on their way right now.
static BUSY: Mutex<Vec<isize>> = Mutex::new(Vec::new());

pub fn set_finder(finder: impl Fn(HWND) -> Option<(RECT, Edge)> + 'static) {
    FINDER.set(Some(Box::new(finder)));
}

fn find(window: HWND) -> Option<(RECT, Edge)> {
    FINDER.with_borrow(|finder| finder.as_ref()?(window))
}

type Then = Box<dyn FnOnce() + Send>;

/// Windows has just minimized a window.
pub fn went_down(window: HWND) {
    // SAFETY: passed by value.
    if unsafe { IsIconic(window) }.as_bool() {
        let _ = begin(window, None, None);
    }
}

/// Before the bar itself minimizes a window. Returns when the picture is in front of it.
pub fn before_down(window: HWND) {
    let (sender, ready) = mpsc::channel();
    if begin(window, None, Some(sender)).is_ok() {
        // Also returns when there is nothing to show.
        let _ = ready.recv_timeout(PATIENCE);
    }
}

/// Before the bar restores a window, which `then` does as soon as the picture has arrived.
pub fn up(window: HWND, then: impl FnOnce() + Send + 'static) {
    if let Err(Some(then)) = begin(window, Some(Box::new(then)), None) {
        then();
    }
}

/// Gives back what should follow if there is no movement.
fn begin(window: HWND, up: Option<Then>, ready: Option<Sender<()>>) -> Result<(), Option<Then>> {
    let movement = motion::movement();
    if movement == Movement::Off || !minimizing_is_animated() || is_cloaked(window) {
        return Err(up);
    }
    let Some((button, edge)) = find(window) else { return Err(up) };
    // SAFETY: passed by value.
    let style = WINDOW_STYLE(unsafe { GetWindowLongW(window, GWL_STYLE) } as u32);
    if !style.contains(WS_CAPTION) && peek::covers_screen(window) {
        // A game. Nothing may stand between it and the screen.
        return Err(up);
    }
    let source = window.0 as isize;
    match BUSY.lock() {
        Ok(mut busy) if busy.len() < MOST && !busy.contains(&source) => busy.push(source),
        _ => return Err(up),
    }
    let spawned = std::thread::Builder::new().name("genie".into()).spawn(move || {
        go(HWND(source as *mut _), button, edge, movement, up, ready);
        done(source);
    });
    if let Err(error) = spawned {
        tracing::warn!(%error, "no thread for a movement");
        done(source);
    }
    Ok(())
}

fn done(source: isize) {
    if let Ok(mut busy) = BUSY.lock() {
        busy.retain(|other| *other != source);
    }
}

fn go(
    window: HWND,
    button: RECT,
    edge: Edge,
    movement: Movement,
    up: Option<Then>,
    ready: Option<Sender<()>>,
) {
    let out = up.is_some();
    let then = move || up.into_iter().for_each(|then| then());
    // On the way down it is seen at once, in the place of the window.
    let Some(stage) = Stage::new(window, !out) else { return then() };
    let Some(picture) = stage.picture() else { return then() };
    let path = Path::new(picture.place, button, edge, movement);
    let begun = move || {
        drop(stage);
        if let Some(ready) = ready {
            let _ = ready.send(());
        }
    };
    // SAFETY: passed by value.
    let there = || !unsafe { IsIconic(window) }.as_bool() && !is_cloaked(window);
    if let Err(error) = flow::run(&picture, &path, button, out, begun, then, Some(&there)) {
        tracing::warn!(%error, "a movement ended early");
    }
}

/// "Animate windows when minimizing and maximizing".
fn minimizing_is_animated() -> bool {
    let size = size_of::<ANIMATIONINFO>() as u32;
    let mut info = ANIMATIONINFO { cbSize: size, iMinAnimate: 1 };
    // SAFETY: the structure knows its size and outlives the call.
    let _ = unsafe {
        let data = Some((&raw mut info).cast());
        SystemParametersInfoW(SPI_GETANIMATION, size, data, Default::default())
    };
    info.iMinAnimate != 0
}

struct Nothing;

impl WindowHandler for Nothing {
    fn message(&self, _: HWND, _: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        None
    }
}

/// An empty window of ours, into which DWM draws another one.
struct Stage {
    // Released before the window it is drawn into.
    _thumbnail: Thumbnail,
    window: Window,
    place: RECT,
}

impl Stage {
    fn new(source: HWND, visible: bool) -> Option<Self> {
        let options = WindowOptions {
            class: "rs-bar-genie",
            title: "",
            style: WS_POPUP,
            ex_style: WS_EX_TOOLWINDOW
                | WS_EX_TOPMOST
                | WS_EX_NOACTIVATE
                | WS_EX_NOREDIRECTIONBITMAP,
            rect: RECT::default(),
        };
        let window = Window::create(&options, Rc::new(Nothing))
            .inspect_err(|error| tracing::warn!(%error, "no window for a movement"))
            .ok()?;
        let hwnd = window.hwnd();
        let (thumbnail, size) = register(hwnd, source)?;
        let place = peek::place(source, size)?;
        let (width, height) = (place.right - place.left, place.bottom - place.top);
        if width < 8 || height < 8 {
            return None;
        }
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE,
            rcDestination: RECT { left: 0, top: 0, right: width, bottom: height },
            fVisible: true.into(),
            ..Default::default()
        };
        // SAFETY: the window and the thumbnail are ours, and every pointer outlives its call.
        unsafe {
            if !visible {
                // DWM draws it all the same, but nobody sees it.
                let on = BOOL(1);
                let size = size_of::<BOOL>() as u32;
                DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, (&raw const on).cast(), size).ok()?;
            }
            DwmUpdateThumbnailProperties(thumbnail.id(), &properties).ok()?;
            let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            let (left, top) = (place.left, place.top);
            SetWindowPos(hwnd, Some(HWND_TOPMOST), left, top, width, height, flags).ok()?;
            let _ = DwmFlush();
        }
        Some(Self { _thumbnail: thumbnail, window, place })
    }

    fn picture(&self) -> Option<Picture> {
        let RECT { left, top, right, bottom } = self.place;
        let (width, height) = ((right - left) as usize, (bottom - top) as usize);
        let mut surface = Surface::new(width, height).ok()?;
        // SAFETY: our own live window, and a DC with a bitmap of its size.
        if !unsafe { PrintWindow(self.window.hwnd(), surface.dc(), EVERYTHING) }.as_bool() {
            return None;
        }
        let pixels = surface.pixels().to_vec();
        // Some programs do not let anybody have their picture.
        let is_there = pixels.iter().step_by(97).any(|pixel| *pixel != 0);
        is_there.then_some(Picture { place: self.place, width, pixels })
    }
}
