//! The window behind all others.
//!
//! It deliberately does not use the class names `Progman` or `WorkerW`, see docs/phase-0.md 1.4.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc::{self, Receiver},
    thread::JoinHandle,
};

use anyhow::Context;
use rs_ipc::{
    client::{Client, ClientEvent},
    config::{Config, DesktopConfig},
    protocol::{Component, Event, Request},
    slideshow,
};
use rs_ui::{
    backdrop::{self, Fit},
    gdi::{Brush, Canvas},
    host,
    view::{process_age, request_repaint},
    window::{Window, WindowHandler, WindowOptions, run_message_loop},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, EndPaint, EnumDisplayMonitors, FillRect, HDC, HMONITOR, PAINTSTRUCT,
            SetViewportOrgEx, UpdateWindow,
        },
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            Ole::OleInitialize,
            Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
        },
        UI::WindowsAndMessaging::{
            DestroyWindow, GetSystemMetrics, HWND_BOTTOM, KillTimer, MA_NOACTIVATE, PostMessageW,
            PostQuitMessage, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN, SPI_SETDESKWALLPAPER, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
            SWP_NOZORDER, SetTimer, SetWindowPos, ShowWindow, WINDOWPOS, WM_APP, WM_CLOSE,
            WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_PAINT,
            WM_SETTINGCHANGE, WM_TIMER, WM_WINDOWPOSCHANGING, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_POPUP,
        },
    },
    core::BOOL,
};

use crate::{icons::IconWindow, wallpaper};

const WM_APP_IPC: u32 = WM_APP + 1;
const SLIDE_TIMER: usize = 1;

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Undocumented, but unchanged since Windows NT and used by every shell. Makes
    /// `GetShellWindow` return the window.
    fn SetShellWindow(hwnd: HWND) -> BOOL;
}

/// Lets programs that call `GetShellWindow` find a desktop. Not the desktop itself, because
/// Windows only forgets the shell window when it is destroyed, see `rs_ui::host`.
struct Placeholder {
    release: u32,
}

impl Placeholder {
    fn create() -> Option<Window> {
        let options = WindowOptions {
            class: host::PLACEHOLDER,
            title: "",
            style: WS_POPUP,
            ex_style: WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            rect: RECT::default(),
        };
        let handler = Rc::new(Self { release: host::release_message() });
        let window = Window::create(&options, handler)
            .inspect_err(|error| tracing::warn!(%error, "no shell window"))
            .ok()?;
        // SAFETY: our own live window.
        if !unsafe { SetShellWindow(window.hwnd()) }.as_bool() {
            // The usual case after a restart of this program, when Store apps are open.
            tracing::info!("another program has the shell window");
            return None;
        }
        Some(window)
    }
}

impl WindowHandler for Placeholder {
    fn message(&self, hwnd: HWND, msg: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg == self.release {
            tracing::info!("Store apps need the shell window");
            // SAFETY: our own window, on its own thread.
            let _ = unsafe { DestroyWindow(hwnd) };
            return Some(LRESULT(0));
        }
        (msg == WM_CLOSE).then_some(LRESULT(0))
    }
}

struct Desktop {
    config: RefCell<Config>,
    ipc: Client,
    inbox: Receiver<ClientEvent>,
    icons: RefCell<Option<IconWindow>>,
    /// Decoded while everything else started, for the first time the window is painted.
    early: RefCell<Vec<Early>>,
}

/// The wallpaper of one monitor.
struct Early {
    monitor: RECT,
    path: PathBuf,
    pixels: Vec<u32>,
}

/// Reads the wallpaper on a thread of its own, which is what takes longest at the start.
fn read_ahead(config: &DesktopConfig) -> Option<JoinHandle<Vec<Early>>> {
    let (path, color, fit) = (wallpaper::path(config)?, wallpaper::color(config), Fit::chosen());
    let read = move || {
        // SAFETY: COM for this short-lived thread; paired below.
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let read = |monitor| {
            // A problem is reported when it is tried again.
            let pixels = backdrop::wallpaper_pixels(&path, monitor, fit, color).ok()?;
            Some(Early { monitor, path: path.clone(), pixels })
        };
        let all = monitors().into_iter().filter_map(read).collect();
        if com.is_ok() {
            // SAFETY: pairs with the successful call above; no object is left.
            unsafe { CoUninitialize() };
        }
        all
    };
    std::thread::Builder::new()
        .name("wallpaper".into())
        .spawn(read)
        .inspect_err(|error| tracing::warn!(%error, "could not start a thread"))
        .ok()
}

/// The rectangle around all monitors. Its origin is negative if one is left of or above the
/// primary monitor.
fn virtual_screen() -> RECT {
    // SAFETY: no pointers are passed.
    let metric = |index| unsafe { GetSystemMetrics(index) };
    let (left, top) = (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN));
    RECT {
        left,
        top,
        right: left + metric(SM_CXVIRTUALSCREEN),
        bottom: top + metric(SM_CYVIRTUALSCREEN),
    }
}

pub fn run(config: Config, pipe: &str) -> anyhow::Result<()> {
    let early = read_ahead(&config.desktop);
    // For the pictures, and for dragging files.
    // SAFETY: this thread lives as long as the process, so OLE is never uninitialized while an
    // object is in use.
    unsafe { OleInitialize(None) }.context("no OLE")?;

    let target = std::sync::Arc::new(std::sync::atomic::AtomicIsize::new(0));
    let (sender, inbox) = mpsc::channel();
    let ipc_target = std::sync::Arc::clone(&target);
    let ipc = Client::start(pipe, Component::Desktop, move |event| {
        let hwnd = ipc_target.load(std::sync::atomic::Ordering::Acquire);
        if sender.send(event).is_ok() && hwnd != 0 {
            // SAFETY: posting to a window from another thread is allowed; no pointers involved.
            let _ = unsafe {
                PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_IPC, WPARAM(0), LPARAM(0))
            };
        }
    })
    .context("could not connect to rs-shell-boot")?;

    let desktop = Rc::new(Desktop {
        config: RefCell::new(config),
        ipc,
        inbox,
        icons: RefCell::default(),
        early: RefCell::default(),
    });
    let window = Window::create(
        &WindowOptions {
            class: "rs-desktop",
            title: "",
            style: WS_POPUP,
            ex_style: WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            rect: virtual_screen(),
        },
        desktop.clone(),
    )
    .context("could not create the desktop window")?;
    let hwnd = window.hwnd();
    target.store(hwnd.0 as isize, std::sync::atomic::Ordering::Release);

    let _placeholder = Placeholder::create();
    // SAFETY: our own live window.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    place(hwnd);
    let icons = IconWindow::create(hwnd, &desktop.config.borrow())
        .inspect_err(|error| tracing::error!("no icons: {error:#}"))
        .ok();
    if let Some(Ok(early)) = early.map(JoinHandle::join) {
        desktop.early.replace(early);
    }
    // Both at once, instead of whenever the messages for it arrive.
    // SAFETY: our own live window.
    let _ = unsafe { UpdateWindow(hwnd) };
    if let Some(icons) = &icons {
        icons.draw_now();
    }
    desktop.icons.replace(icons);
    if let Err(error) = desktop.ipc.send(Request::Ready) {
        tracing::warn!(%error, "could not reach rs-shell-boot");
    }
    desktop.wait_for_next(hwnd);
    desktop.drain_inbox(hwnd);
    tracing::info!(rect = ?virtual_screen(), age = ?process_age(), "desktop ready");
    run_message_loop().context("the message loop failed")?;
    Ok(())
}

fn place(hwnd: HWND) {
    let RECT { left, top, right, bottom } = virtual_screen();
    // SAFETY: our own live window.
    let result = unsafe {
        SetWindowPos(hwnd, Some(HWND_BOTTOM), left, top, right - left, bottom - top, SWP_NOACTIVATE)
    };
    if let Err(error) = result {
        tracing::error!(%error, "could not place the desktop");
    }
    request_repaint(hwnd);
}

impl WindowHandler for Desktop {
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_WINDOWPOSCHANGING => {
                // SAFETY: for this message `l` points to a WINDOWPOS that may be changed.
                let position = unsafe { &mut *(l.0 as *mut WINDOWPOS) };
                // Whoever moves the window and for whatever reason, it stays behind all others.
                position.hwndInsertAfter = HWND_BOTTOM;
                position.flags &= !SWP_NOZORDER;
            }
            WM_PAINT => self.paint(hwnd),
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_MOUSEACTIVATE => return Some(LRESULT(MA_NOACTIVATE as isize)),
            // The window spans monitors of any DPI and is measured in pixels, so only the
            // arrangement of the monitors matters.
            WM_DISPLAYCHANGE => {
                place(hwnd);
                if let Some(icons) = &*self.icons.borrow() {
                    icons.place();
                }
            }
            WM_DPICHANGED | WM_CLOSE => {}
            WM_SETTINGCHANGE if w.0 as u32 == SPI_SETDESKWALLPAPER.0 => request_repaint(hwnd),
            WM_TIMER if w.0 == SLIDE_TIMER => {
                self.wait_for_next(hwnd);
                request_repaint(hwnd);
            }
            WM_APP_IPC => self.drain_inbox(hwnd),
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

impl Desktop {
    fn take_early(&self, path: &Path, monitor: RECT) -> Option<Canvas> {
        let mut early = self.early.borrow_mut();
        let index = early.iter().position(|one| one.monitor == monitor && one.path == path)?;
        let pixels = early.swap_remove(index).pixels;
        let (width, height) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
        let mut canvas = Canvas::new(width, height).ok()?;
        if canvas.pixels().len() != pixels.len() {
            return None;
        }
        canvas.pixels().copy_from_slice(&pixels);
        Some(canvas)
    }

    /// Decodes the picture, shows it and frees it again. DWM keeps what is on the screen, so
    /// this is rare: at the start, and when the monitors or the wallpaper change.
    fn paint(&self, hwnd: HWND) {
        let config = self.config.borrow().desktop.clone();
        let origin = virtual_screen();
        let back = wallpaper::color(&config);
        let color = Brush::new(back);
        let fit = Fit::chosen();
        let picture = wallpaper::path(&config);
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: called for WM_PAINT of our own window; Begin and End are paired, and the DC is
        // used only in between.
        unsafe {
            let dc = BeginPaint(hwnd, &mut paint);
            for monitor in monitors() {
                let area = RECT {
                    left: monitor.left - origin.left,
                    top: monitor.top - origin.top,
                    right: monitor.right - origin.left,
                    bottom: monitor.bottom - origin.top,
                };
                let image = picture.as_ref().and_then(|path| {
                    if let Some(image) = self.take_early(path, monitor) {
                        return Some(image);
                    }
                    rs_ui::backdrop::load_wallpaper(path, monitor, 1, fit, back)
                        .inspect_err(|error| {
                            tracing::warn!(%error, path = %path.display(), "no wallpaper");
                        })
                        .ok()
                });
                match image {
                    Some(image) => {
                        let _ = SetViewportOrgEx(dc, area.left, area.top, None);
                        if let Err(error) = image.present(dc) {
                            tracing::error!(%error, "could not paint the wallpaper");
                        }
                        let _ = SetViewportOrgEx(dc, 0, 0, None);
                    }
                    None => _ = FillRect(dc, &area, color.raw()),
                }
            }
            let _ = EndPaint(hwnd, &paint);
        }
        // The image codecs are not needed again until the wallpaper changes, so their memory
        // goes back to Windows. This process only waits from here on.
        // SAFETY: the pseudo-handle is always valid; the two maximum values mean "trim".
        let trimmed =
            unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
        if let Err(error) = trimmed {
            tracing::debug!(%error, "could not trim the working set");
        }
    }

    /// Wakes up when the slideshow goes on. Without one there is no timer at all.
    fn wait_for_next(&self, hwnd: HWND) {
        // SAFETY: our own live window; no callback is passed.
        unsafe {
            match slideshow::next(&self.config.borrow().desktop) {
                Some(seconds) => {
                    _ = SetTimer(Some(hwnd), SLIDE_TIMER, seconds as u32 * 1000 + 200, None)
                }
                None => _ = KillTimer(Some(hwnd), SLIDE_TIMER),
            }
        }
    }

    fn drain_inbox(&self, hwnd: HWND) {
        while let Ok(event) = self.inbox.try_recv() {
            match event {
                ClientEvent::Event(Event::Ping) => {
                    if let Err(error) = self.ipc.send(Request::Pong) {
                        tracing::warn!(%error, "could not reach rs-shell-boot");
                    }
                }
                ClientEvent::Event(Event::ConfigChanged) => match Config::load() {
                    Ok(config) => {
                        if let Some(icons) = &*self.icons.borrow() {
                            icons.apply(&config);
                        }
                        self.config.replace(config);
                        self.wait_for_next(hwnd);
                        request_repaint(hwnd);
                    }
                    Err(error) => tracing::error!(%error, "keeping the previous configuration"),
                },
                ClientEvent::Event(Event::Quit | Event::Rejected(_))
                | ClientEvent::Disconnected => {
                    // SAFETY: no pointers are passed.
                    unsafe { PostQuitMessage(0) };
                }
                ClientEvent::Event(
                    Event::Welcome { .. }
                    | Event::LauncherOpen(_)
                    | Event::Pin(_)
                    | Event::Ack
                    | Event::Status { .. },
                ) => {}
            }
        }
    }
}

fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn collect(_: HMONITOR, _: HDC, rect: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: Windows passes a valid rectangle, and `list` is the Vec passed below, which
        // nothing else uses during enumeration.
        unsafe { (*(list.0 as *mut Vec<RECT>)).push(*rect) };
        true.into()
    }
    let mut list: Vec<RECT> = Vec::new();
    // SAFETY: `list` outlives the call, which invokes the callback synchronously.
    let complete =
        unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut list as isize)) };
    if !complete.as_bool() {
        tracing::warn!("EnumDisplayMonitors failed");
    }
    list
}
