//! Lets a window flow into its button when it is minimized, and out of it again.
//!
//! Without explorer.exe Windows only hides and shows the window. It still tells the taskbar about
//! it, right after the window is gone, by asking where its button is. DWM keeps the picture of a
//! minimized window and draws it here in strips, which become narrower one after the other. So no
//! pixel is copied, and no other program is touched.

use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::{
        Mutex, OnceLock,
        mpsc::{self, Sender},
    },
    time::{Duration, Instant},
};

use rs_ipc::config::{Edge, Movement};
use rs_ui::{
    flow::Path,
    motion,
    window::{Window, WindowHandler, WindowOptions},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM},
    Graphics::Dwm::{
        DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE,
        DWM_TNP_VISIBLE, DwmFlush, DwmUpdateThumbnailProperties,
    },
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        ANIMATIONINFO, DispatchMessageW, GWL_STYLE, GetMessageW, GetWindowLongW, HWND_TOPMOST,
        IsIconic, MSG, PM_REMOVE, PeekMessageW, PostThreadMessageW, SPI_GETANIMATION,
        SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, SystemParametersInfoW, WINDOW_STYLE, WM_APP,
        WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP,
    },
};

use crate::{
    peek,
    preview::{Thumbnail, register},
    windows_list::is_cloaked,
};

/// The window stays until its picture is there, but not longer than this.
const PATIENCE: Duration = Duration::from_millis(80);
/// The picture stays until the window itself is there.
const OVERLAP: Duration = Duration::from_millis(60);
/// "Show the desktop" minimizes everything at once. The first ones are enough to see.
const MOST: usize = 3;

type Finder = Box<dyn Fn(HWND) -> Option<(RECT, Edge)>>;

thread_local! {
    /// Where the button of a window is. Only the thread of the bar knows.
    static FINDER: RefCell<Option<Finder>> = const { RefCell::new(None) };
}

pub fn set_finder(finder: impl Fn(HWND) -> Option<(RECT, Edge)> + 'static) {
    FINDER.set(Some(Box::new(finder)));
}

fn find(window: HWND) -> Option<(RECT, Edge)> {
    FINDER.with_borrow(|finder| finder.as_ref()?(window))
}

type Then = Box<dyn FnOnce() + Send>;

struct Job {
    source: isize,
    button: RECT,
    edge: Edge,
    /// Out of the button, and what comes then.
    up: Option<Then>,
    /// Hears when the first picture is on the screen.
    ready: Option<Sender<()>>,
}

/// The thread that moves the pictures, and what it has to do. It sleeps in between.
struct Mover {
    thread: u32,
    jobs: Mutex<VecDeque<Job>>,
    /// Windows on their way right now.
    busy: Mutex<Vec<isize>>,
}

static MOVER: OnceLock<Mover> = OnceLock::new();

/// Starts the thread ahead of time, so that the first window does not wait for it.
pub fn start() {
    let (sender, thread) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("genie".into()).spawn(move || {
        // SAFETY: no arguments, and a valid out-pointer. Looking for messages makes the queue,
        // which has to exist before anybody posts to it.
        unsafe {
            let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_REMOVE);
            let _ = sender.send(GetCurrentThreadId());
        }
        work();
    });
    if let Err(error) = spawned {
        return tracing::warn!(%error, "windows are minimized without a movement");
    }
    if let Ok(thread) = thread.recv() {
        let mover = Mover { thread, jobs: Mutex::default(), busy: Mutex::default() };
        let _ = MOVER.set(mover);
    }
}

/// Windows has just minimized a window.
pub fn went_down(window: HWND) {
    // SAFETY: passed by value.
    if unsafe { IsIconic(window) }.as_bool() {
        begin(window, None, None);
    }
}

/// Before the bar itself minimizes a window. Returns when the picture is in front of it.
pub fn before_down(window: HWND) {
    let (sender, ready) = mpsc::channel();
    if begin(window, None, Some(sender)).is_none() {
        // Also returns when there is nothing to show.
        let _ = ready.recv_timeout(PATIENCE);
    }
}

/// Before the bar restores a window, which `then` does as soon as the picture has arrived.
pub fn up(window: HWND, then: impl FnOnce() + Send + 'static) {
    if let Some(then) = begin(window, Some(Box::new(then)), None) {
        then();
    }
}

/// Gives back what should follow if there is no movement.
fn begin(window: HWND, up: Option<Then>, ready: Option<Sender<()>>) -> Option<Then> {
    let nothing: fn() = || {};
    let refused = |up: Option<Then>| Some(up.unwrap_or_else(|| Box::new(nothing)));
    let Some(mover) = MOVER.get() else { return refused(up) };
    let Some((button, edge)) = find(window).filter(|_| wanted() && !is_cloaked(window)) else {
        return refused(up);
    };
    // SAFETY: passed by value.
    let style = WINDOW_STYLE(unsafe { GetWindowLongW(window, GWL_STYLE) } as u32);
    if !style.contains(WS_CAPTION) && peek::covers_screen(window) {
        // A game. Nothing may stand between it and the screen.
        return refused(up);
    }
    let source = window.0 as isize;
    {
        let Ok(mut busy) = mover.busy.lock() else { return refused(up) };
        if busy.len() >= MOST || busy.contains(&source) {
            return refused(up);
        }
        busy.push(source);
    }
    if let Ok(mut jobs) = mover.jobs.lock() {
        jobs.push_back(Job { source, button, edge, up, ready });
    }
    // SAFETY: no pointers are passed.
    if let Err(error) = unsafe { PostThreadMessageW(mover.thread, WM_APP, WPARAM(0), LPARAM(0)) } {
        tracing::warn!(%error, "the thread for movements is gone");
    }
    None
}

/// "Animation effects" and "Animate windows when minimizing and maximizing".
fn wanted() -> bool {
    let size = size_of::<ANIMATIONINFO>() as u32;
    let mut info = ANIMATIONINFO { cbSize: size, iMinAnimate: 1 };
    // SAFETY: the structure knows its size and outlives the call.
    let _ = unsafe {
        let data = Some((&raw mut info).cast());
        SystemParametersInfoW(SPI_GETANIMATION, size, data, Default::default())
    };
    info.iMinAnimate != 0 && motion::movement() != Movement::Off
}

struct Nothing;

impl WindowHandler for Nothing {
    fn message(&self, _: HWND, _: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        None
    }
}

/// An empty window without a surface, for DWM to draw into.
fn stage() -> Option<Window> {
    let options = WindowOptions {
        class: "rs-bar-genie",
        title: "",
        style: WS_POPUP,
        ex_style: WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
        rect: RECT::default(),
    };
    Window::create(&options, Rc::new(Nothing))
        .inspect_err(|error| tracing::warn!(%error, "no window for a movement"))
        .ok()
}

fn work() {
    let mut spare = stage();
    let mut moving: Vec<Flight> = Vec::new();
    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` is a valid out-pointer; messages of this thread are dispatched on it.
        unsafe {
            if moving.is_empty() && GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                return;
            }
            DispatchMessageW(&msg);
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        let Some(mover) = MOVER.get() else { continue };
        while let Some(job) = mover.jobs.lock().ok().and_then(|mut jobs| jobs.pop_front()) {
            let source = job.source;
            match spare.take().or_else(stage).map(|stage| Flight::new(stage, job)) {
                Some(Ok(movement)) => moving.push(movement),
                Some(Err(then)) => {
                    then.into_iter().for_each(|then| then());
                    done(mover, source);
                }
                None => done(mover, source),
            }
        }
        if moving.is_empty() {
            continue;
        }
        moving.iter().for_each(Flight::draw);
        // SAFETY: no arguments. Waits for the next frame of the screen.
        if unsafe { DwmFlush() }.is_err() {
            std::thread::sleep(Duration::from_millis(8));
        }
        moving.retain_mut(|movement| {
            let goes_on = movement.goes_on();
            if !goes_on {
                done(mover, movement.source);
            }
            goes_on
        });
        if moving.is_empty() && spare.is_none() {
            spare = stage();
        }
    }
}

fn done(mover: &Mover, source: isize) {
    if let Ok(mut busy) = mover.busy.lock() {
        busy.retain(|other| *other != source);
    }
}

struct Flight {
    // Released before the window they are drawn into.
    strips: Vec<Thumbnail>,
    stage: Window,
    source: isize,
    size: SIZE,
    path: Path,
    whole: RECT,
    /// From the first picture on the screen.
    start: Option<Instant>,
    is_up: bool,
    then: Option<Then>,
    ready: Option<Sender<()>>,
}

impl Flight {
    fn new(stage: Window, job: Job) -> Result<Self, Option<Then>> {
        let Job { source, button, edge, up, ready } = job;
        let window = HWND(source as *mut _);
        let hwnd = stage.hwnd();
        let Some((first, size)) = register(hwnd, window) else { return Err(up) };
        let Some(from) = peek::place(window, size) else { return Err(up) };
        if from.right - from.left < 8 || from.bottom - from.top < 8 {
            return Err(up);
        }
        let whole = RECT {
            left: from.left.min(button.left),
            top: from.top.min(button.top),
            right: from.right.max(button.right),
            bottom: from.bottom.max(button.bottom),
        };
        let movement = Self {
            // One is enough to stand in for the window, and is there soonest.
            strips: vec![first],
            stage,
            source,
            size,
            path: Path::new(from, button, edge, motion::movement()),
            whole,
            start: None,
            is_up: up.is_some(),
            then: up,
            ready,
        };
        movement.draw();
        let (width, height) = (whole.right - whole.left, whole.bottom - whole.top);
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        // SAFETY: our own live window.
        let shown = unsafe {
            SetWindowPos(hwnd, Some(HWND_TOPMOST), whole.left, whole.top, width, height, flags)
        };
        match shown {
            Ok(()) => Ok(movement),
            Err(_) => Err(movement.then),
        }
    }

    fn time(&self) -> f32 {
        let length = self.path.length(self.is_up);
        let passed = self.start.map_or(0.0, |start| start.elapsed().as_secs_f32());
        (passed / length.as_secs_f32()).min(1.0)
    }

    fn draw(&self) {
        let time = if self.is_up { 1.0 - self.time() } else { self.time() };
        let count = self.strips.len() as i32;
        let opacity = (self.path.opacity(time) * 255.0) as u8;
        // The first one stood in for all of them, so it changes last: no part is missing if the
        // screen is drawn meanwhile.
        for (index, strip) in (0..count).zip(&self.strips).rev() {
            let place = self.path.strip(index, count, time);
            let slice = self.path.slice(index, count, self.size);
            paint(strip, place, slice, self.whole, opacity);
        }
    }

    /// After a frame. `false` at the end.
    fn goes_on(&mut self) -> bool {
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
        }
        if self.start.is_none() {
            let (window, count) = (HWND(self.source as *mut _), self.path.strips());
            let more = (1..count).map_while(|_| Some(register(self.stage.hwnd(), window)?.0));
            self.strips.extend(more);
            self.start = Some(Instant::now());
        }
        if self.time() < 1.0 {
            return true;
        }
        if let Some(then) = self.then.take() {
            then();
        }
        self.is_up
            && self.start.is_some_and(|start| start.elapsed() < self.path.length(true) + OVERLAP)
    }
}

fn paint(strip: &Thumbnail, place: Option<RECT>, slice: RECT, whole: RECT, opacity: u8) {
    let properties = match place {
        Some(place) => DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_RECTSOURCE
                | DWM_TNP_VISIBLE
                | DWM_TNP_OPACITY,
            rcDestination: RECT {
                left: place.left - whole.left,
                top: place.top - whole.top,
                right: place.right - whole.left,
                bottom: place.bottom - whole.top,
            },
            rcSource: slice,
            opacity,
            fVisible: true.into(),
            ..Default::default()
        },
        None => DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE,
            fVisible: false.into(),
            ..Default::default()
        },
    };
    // SAFETY: the thumbnail is ours, and `properties` outlives the call. If the window is gone,
    // there is nothing to draw.
    let _ = unsafe { DwmUpdateThumbnailProperties(strip.id(), &properties) };
}
