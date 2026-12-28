//! Ties everything together: a hidden window that receives all events and updates the bars.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use anyhow::Context;
use rs_ipc::{
    client::{Client, ClientEvent},
    config::{self, BarStyle, Config, Edge, Indicator, OrbitConfig, ScreenConfig, is_between},
    focus,
    protocol::{Component, Event, LauncherPage, PanicReason, Request, RunMode},
    slideshow, taskbar,
};
use rs_ui::{
    backdrop, dragover,
    geometry::Color,
    host,
    image::{Icon, Image},
    menu::{self, Item},
    monitor::Screen,
    programs, shell, theme,
    view::{View, ViewOptions, ViewWindow},
    window::{Window, WindowHandler, WindowOptions, run_message_loop},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            DataExchange::AddClipboardFormatListener,
            Ole::OleInitialize,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
            Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
        },
        UI::WindowsAndMessaging::{
            DBT_DEVNODES_CHANGED, GetCursorPos, HSHELL_APPCOMMAND, HSHELL_GETMINRECT,
            HSHELL_LANGUAGE, IsWindow, KillTimer, PostMessageW, PostQuitMessage,
            RegisterShellHookWindow, RegisterWindowMessageW, SHELLHOOKINFO, SendNotifyMessageW,
            SetForegroundWindow, SetTimer, WINDOW_EX_STYLE, WM_APP, WM_CLIPBOARDUPDATE,
            WM_DEVICECHANGE, WM_DISPLAYCHANGE, WM_HOTKEY, WM_POWERBROADCAST, WM_TIMER, WS_POPUP,
        },
    },
    core::w,
};

use crate::{
    actions::{self, MenuChoice},
    audio::Audio,
    bar::{Bar, Command, Hover, Model, Panel, Slot, SlotWindow, WM_APP_APPBAR_MOVED},
    calendar::{self, Calendar},
    clips::{self, Clips, ClipsCard, Content},
    clock,
    desktops::Desktops,
    drives,
    emoji::EmojiCard,
    flyouts::{Act, NetworkCard, Overflow, Owner, Sound},
    fullscreen::{self, Foreground},
    genie,
    hooks::{self, Changes, Hooks},
    hotkeys::{self, Action as Shortcut, Switch},
    icons::{Answer, AppInfo, Job, Pin, Worker},
    keys,
    layouts::{self, Layouts},
    marks::Mark,
    media::{self, Key, Playing},
    monitors,
    notices::{self, List, Notice, Notices, Open, Ring, Toast},
    orbit::{self, Orbit},
    preview::{Action, Preview, PreviewWindow},
    quick::{Level, Quick},
    screen::Colors,
    snip::{self, Snip},
    sounds,
    spaces::{self, Opening, Running, Spaces, SpacesCard},
    status::{self, Status, Watch},
    switcher::{self, Switcher},
    takeover,
    telemetry::Telemetry,
    toasts,
    tooltip::Tooltip,
    tray::{Heard, Tray, with_explorer_tray},
    windows_list::{self, WindowInfo, process_id},
};

const WM_APP_IPC: u32 = WM_APP + 1;
const WM_APP_WINEVENT: u32 = WM_APP + 2;
/// A bar has commands waiting.
pub const WM_APP_COMMAND: u32 = WM_APP + 3;
/// The monitors changed.
pub const WM_APP_REBUILD: u32 = WM_APP + 4;
const WM_APP_ICONS: u32 = WM_APP + 5;
const WM_APP_TRAY: u32 = WM_APP + 6;
const WM_APP_NETWORK: u32 = WM_APP + 7;
const WM_APP_PREVIEW: u32 = WM_APP + 8;
const WM_APP_VOLUME: u32 = WM_APP + 9;
const WM_APP_DEVICE: u32 = WM_APP + 10;
/// A card wants to close.
const WM_APP_DISMISS: u32 = WM_APP + 11;
/// A window was chosen in the switcher.
const WM_APP_SWITCH: u32 = WM_APP + 12;
/// A card asks for something.
const WM_APP_ACT: u32 = WM_APP + 13;
/// Something in the background is done.
const WM_APP_NEWS: u32 = WM_APP + 14;
/// The part of the screen is chosen.
const WM_APP_SNIP: u32 = WM_APP + 15;
/// An app has sent a notification.
const WM_APP_TOASTS: u32 = WM_APP + 16;

/// `HSHELL_REDRAW | HSHELL_HIGHBIT`; missing from the `windows` crate.
const HSHELL_FLASH: u32 = 0x8006;

const CLOCK_TIMER: usize = 1;
const REFRESH_TIMER: usize = 2;
const REBUILD_TIMER: usize = 3;
const TOOLTIP_TIMER: usize = 4;
const SETTLE_TIMER: usize = 5;
const PREVIEW_TIMER: usize = 6;
const LANGUAGE_TIMER: usize = 7;
const FULLSCREEN_TIMER: usize = 8;
const TRIM_TIMER: usize = 9;
const LOAD_TIMER: usize = 10;
const NOTICE_TIMER: usize = 11;
const SWITCH_TIMER: usize = 12;
const TOAST_TIMER: usize = 13;
const COPY_TIMER: usize = 14;
const TYPE_TIMER: usize = 15;
const HIDE_TIMER: usize = 16;
const SLIDE_TIMER: usize = 17;
const DEVICE_TIMER: usize = 18;
const PEEK_TIMER: usize = 19;
const DISPLAY_TIMER: usize = 20;
const SPACE_TIMER: usize = 21;
const IDLE_TIMER: usize = 22;
const SPACE_INTERVAL: u32 = 700;
/// Until Windows has decided whether a new device works, in milliseconds.
const DEVICE_DELAY: u32 = 1500;

/// Programs put several formats on the clipboard, one after the other.
const COPY_DELAY: u32 = 150;
/// Until the program behind has the keyboard again.
const TYPE_DELAY: u32 = 90;
/// How often a bar that hides looks whether the pointer has gone.
const HIDE_INTERVAL: u32 = 120;
const SLIDE_INTERVAL: u32 = 10;
/// More notifications at once would cover the screen.
const MOST_TOASTS: usize = 4;

/// Only while Alt is held.
const SWITCH_INTERVAL: u32 = 15;
/// Whoever only taps Alt+Tab goes back and forth, and does not want to see a list.
const SWITCH_PATIENCE: Duration = Duration::from_millis(110);

/// Collects bursts: opening one window causes dozens of events.
const REFRESH_DELAY: u32 = 30;
/// Display changes arrive in several steps; the last one counts.
const REBUILD_DELAY: u32 = 300;
/// A game gives the resolution of the desktop back a moment after it has lost the keyboard.
const AFTER_GAME_DELAY: u32 = 900;
const TOOLTIP_DELAY: u32 = 400;
const LOAD_INTERVAL: u32 = 2000;
/// How long a volume key shows the new level.
const NOTICE_TIME: u32 = 1200;
/// Between the bar and the cards above it.
const CARD_GAP: f32 = 12.0;
/// Time to move the pointer from the button to the preview.
const PREVIEW_LEAVE_DELAY: u32 = 250;
/// Until the window behind a preview shows up at its real place.
const PEEK_DELAY: u32 = 400;
/// Programs can change their keyboard layout without telling anyone.
const LANGUAGE_INTERVAL: u32 = 500;
/// Overlays of Windows cover the screen for a few milliseconds while they open. A window has to
/// stay fullscreen for this long before the bar hides, or it would flicker.
const FULLSCREEN_DELAY: Duration = Duration::from_millis(80);
/// explorer frees the space of its hidden taskbar a moment later.
const SETTLE_DELAY: u32 = 700;
/// By then fonts, icons and the startup programs' tray icons have been loaded.
const TRIM_DELAY: u32 = 15_000;
/// Many programs set their icon only after their window is open, and Windows does not report
/// it. So a window is asked again when it is activated, up to this many times.
const MAX_ICON_REQUESTS: u8 = 3;

struct App {
    mode: RunMode,
    /// Broadcast by explorer.exe when it (re)starts, which forgets all AppBars.
    taskbar_created: u32,
    ipc: Client,
    inbox: Receiver<ClientEvent>,
    config: RefCell<Config>,
    hooks: RefCell<Option<Hooks>>,
    bars: RefCell<Vec<Rc<Bar>>>,
    /// All screens at the time when the bars were made.
    screens: RefCell<Vec<monitors::Monitor>>,
    /// The last fullscreen window. When it comes back, the bar goes at once.
    last_game: Cell<HWND>,
    windows: RefCell<Vec<WindowInfo>>,
    /// Programs behind the windows, by window handle, with the number of times asked.
    apps: RefCell<HashMap<isize, (u8, Option<AppInfo>)>>,
    pins: RefCell<Vec<Pin>>,
    worker: Worker,
    answers: Receiver<Answer>,
    /// Windows that asked for attention by flashing.
    attention: RefCell<HashSet<isize>>,
    shell_hook: u32,
    button_created: u32,
    tray: RefCell<Option<Rc<Tray>>>,
    announcing: Cell<bool>,
    status: RefCell<Status>,
    tooltip: Tooltip,
    hover: RefCell<Option<Hover>>,
    preview: RefCell<Option<Rc<Preview>>>,
    preview_anchor: Cell<POINT>,
    /// What `PEEK_TIMER` waits for.
    peek_at: Cell<Option<HWND>>,
    /// The last window of another program that was in front. The bar itself never is.
    last_window: Cell<HWND>,
    centered: Cell<bool>,
    audio: Option<Rc<Audio>>,
    /// The open card.
    flyout: RefCell<Option<Flyout>>,
    owner: Rc<Gate>,
    launcher_open: Cell<Option<LauncherPage>>,
    telemetry: Telemetry,
    load: Cell<Option<(u32, u32)>>,
    /// Minimized by "show desktop".
    minimized: RefCell<Vec<isize>>,
    clock: RefCell<(String, String)>,
    refresh_pending: Cell<bool>,
    switching: RefCell<Option<Switching>>,
    colors: Colors,
    /// Of the slideshow on the desktop.
    turn: Cell<u64>,
    notices: Rc<Notices>,
    orbit: Orbit,
    /// The newest last, which is next to the bar.
    toasts: RefCell<Vec<Shown>>,
    /// The number of the last notification of an app that was seen.
    /// The notification whose sound goes on.
    ringing: Cell<Option<u64>>,
    /// Only where explorer.exe does not make these sounds.
    devices: RefCell<Option<sounds::Devices>>,
    clips: Rc<Clips>,
    /// When the user last emptied the history in the settings.
    cleared: Cell<Option<Duration>>,
    /// Goes into the program behind as soon as it has the keyboard.
    typing: RefCell<Option<Typing>>,
    spaces: Rc<Spaces>,
    /// A space whose programs are still starting.
    opening: RefCell<Option<Opening>>,
    /// The volume, while its keys are pressed.
    level: RefCell<Option<ViewWindow<Level>>>,
    snip: RefCell<Option<Snip>>,
    desktops: RefCell<Desktops>,
    news: Receiver<News>,
    reporter: mpsc::Sender<News>,
    quitting: Cell<bool>,
}

enum Typing {
    Paste,
    Text(String),
}

/// Alt+Tab in progress.
struct Switching {
    entries: Vec<switcher::Entry>,
    chosen: usize,
    since: Instant,
    /// Ends when Alt is let go.
    held: bool,
    window: Option<Switcher>,
}

/// A card on the screen, whatever it shows.
trait Card {
    fn hwnd(&self) -> HWND;
    fn open(&self, from_top: bool);
    fn close(self: Box<Self>);
}

impl<V: View> Card for ViewWindow<V> {
    fn hwnd(&self) -> HWND {
        ViewWindow::hwnd(self)
    }

    fn open(&self, from_top: bool) {
        self.animate_in(from_top);
        self.show();
    }

    fn close(self: Box<Self>) {
        self.fade_out();
    }
}

struct Flyout {
    panel: Panel,
    anchor: POINT,
    card: Box<dyn Card>,
    /// Those that are told about changes.
    sound: Option<Rc<Sound>>,
    quick: Option<Rc<Quick>>,
}

/// What threads in the background have finished.
enum News {
    Copied(Content),
    /// The file, and a small copy.
    Screenshot(PathBuf, Icon),
    Playing(Option<Playing>),
    /// Notifications of apps.
    Toasts(Vec<Notice>),
    /// The letter and the name of a drive that was plugged in.
    Drive(char, String),
    /// Devices with a problem.
    Broken(BTreeSet<String>),
}

/// A notification on the screen.
struct Shown {
    window: ViewWindow<Toast>,
    until: Instant,
}

/// What the cards can reach of the app.
struct Gate {
    app: HWND,
    jobs: mpsc::Sender<Job>,
    acts: RefCell<Vec<Act>>,
}

impl Owner for Gate {
    fn dismiss(&self) {
        // Posted, because a card must not be destroyed while it handles a message.
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(self.app), WM_APP_DISMISS, WPARAM(0), LPARAM(0)) };
    }

    fn launch(&self, what: &str) {
        let _ = self.jobs.send(Job::Launch(what.to_owned()));
    }

    fn act(&self, act: Act) {
        self.acts.borrow_mut().push(act);
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(self.app), WM_APP_ACT, WPARAM(0), LPARAM(0)) };
    }
}

/// Colors and, while rs-desktop shows its own wallpaper, that one behind the glass.
fn apply_look(config: &Config, mode: RunMode) {
    if mode == RunMode::Shell {
        let color = config.desktop.color.map(|color| Color::rgb(color.0));
        let picture = slideshow::current(&config.desktop);
        backdrop::choose_wallpaper(picture.or_else(|| config.desktop.wallpaper.clone()), color);
    }
    theme::apply(&config.ui);
}

pub fn run(config: Config, mode: RunMode, pipe: &str) -> anyhow::Result<()> {
    apply_look(&config, mode);
    // SAFETY: COM for this thread, which lives as long as the process.
    // OLE is needed for files that are dragged onto the bar.
    if let Err(error) = unsafe { OleInitialize(None) } {
        tracing::warn!(%error, "no COM");
    }
    // The IPC thread starts before the window exists, so it learns the handle through this
    // cell. Events that arrive earlier wait in the inbox and are read once at startup.
    let target = std::sync::Arc::new(std::sync::atomic::AtomicIsize::new(0));
    let (sender, inbox) = mpsc::channel();
    let ipc_target = std::sync::Arc::clone(&target);
    let ipc = Client::start(pipe, Component::Bar, move |event| {
        let hwnd = ipc_target.load(std::sync::atomic::Ordering::Acquire);
        if sender.send(event).is_ok() && hwnd != 0 {
            // SAFETY: posting to a window from another thread is allowed; no pointers involved.
            let _ = unsafe {
                PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_IPC, WPARAM(0), LPARAM(0))
            };
        }
    })
    .context("could not connect to rs-shell-boot")?;

    // Hidden but top-level: message-only windows do not get WM_DISPLAYCHANGE or broadcasts.
    let router = Rc::new(Router::default());
    let window = Window::create(
        &WindowOptions {
            class: "rs-bar-app",
            title: "rs-bar",
            style: WS_POPUP,
            ex_style: WINDOW_EX_STYLE(0),
            rect: RECT::default(),
        },
        router.clone(),
    )
    .context("could not create the app window")?;
    let hwnd = window.hwnd();

    let (worker, answers) =
        Worker::start(hwnd, WM_APP_ICONS).context("could not start the icon thread")?;
    // SAFETY: the names are static NUL-terminated strings and `hwnd` is our live window.
    let (taskbar_created, shell_hook, button_created) = unsafe {
        if !RegisterShellHookWindow(hwnd).as_bool() {
            tracing::warn!("no notice of flashing windows and language changes");
        }
        (
            RegisterWindowMessageW(w!("TaskbarCreated")),
            RegisterWindowMessageW(w!("SHELLHOOK")),
            RegisterWindowMessageW(w!("TaskbarButtonCreated")),
        )
    };
    let audio = Audio::start(hwnd, WM_APP_VOLUME, WM_APP_DEVICE)
        .inspect_err(|error| tracing::warn!(%error, "no volume control"))
        .ok();
    let owner = Rc::new(Gate { app: hwnd, jobs: worker.sender(), acts: RefCell::default() });
    let (reporter, news) = mpsc::channel();
    let turn = Cell::new(slideshow::turn(&config.desktop));
    let app = Rc::new(App {
        mode,
        taskbar_created,
        ipc,
        inbox,
        config: RefCell::new(config),
        hooks: RefCell::default(),
        bars: RefCell::default(),
        screens: RefCell::default(),
        last_game: Cell::default(),
        windows: RefCell::default(),
        apps: RefCell::default(),
        pins: RefCell::default(),
        worker,
        answers,
        attention: RefCell::default(),
        shell_hook,
        button_created,
        tray: RefCell::default(),
        announcing: Cell::new(false),
        status: RefCell::default(),
        tooltip: Tooltip::default(),
        hover: RefCell::default(),
        preview: RefCell::default(),
        preview_anchor: Cell::default(),
        peek_at: Cell::default(),
        last_window: Cell::default(),
        centered: Cell::new(false),
        audio: audio.map(Rc::new),
        flyout: RefCell::default(),
        owner,
        launcher_open: Cell::new(None),
        telemetry: Telemetry::default(),
        load: Cell::new(None),
        minimized: RefCell::default(),
        clock: RefCell::default(),
        refresh_pending: Cell::new(false),
        switching: RefCell::default(),
        colors: Colors::default(),
        turn,
        notices: Rc::default(),
        orbit: Orbit::new(),
        toasts: RefCell::default(),
        ringing: Cell::new(None),
        devices: RefCell::default(),
        clips: Rc::default(),
        cleared: Cell::new(focus::clipboard_cleared()),
        typing: RefCell::default(),
        spaces: Rc::new(Spaces::load()),
        opening: RefCell::default(),
        level: RefCell::default(),
        snip: RefCell::default(),
        desktops: RefCell::default(),
        news,
        reporter,
        quitting: Cell::new(false),
    });
    router.app.replace(Some(Rc::clone(&app)));
    target.store(hwnd.0 as isize, std::sync::atomic::Ordering::Release);

    // Hooks first, then the snapshot, so nothing that happens in between is missed.
    app.hooks.replace(Some(
        Hooks::install(hwnd, WM_APP_WINEVENT).context("could not watch for window changes")?,
    ));
    let watch = Watch::start(hwnd, WM_APP_NETWORK);
    if mode == RunMode::Shell {
        toasts::skip_old();
    }
    let toasts = (mode == RunMode::Shell).then(|| toasts::Listener::start(hwnd, WM_APP_TOASTS));
    if let Some(Err(error)) = &toasts {
        tracing::warn!(%error, "no notifications of apps");
    }
    app.request_pins();
    app.windows.replace(windows_list::snapshot(&[]));
    app.identify_windows();
    app.follow_foreground();
    app.update_status();
    app.rebuild(hwnd);
    app.bars().iter().for_each(|bar| bar.draw_now());
    app.send(Request::Ready);
    if mode == RunMode::Shell {
        app.devices.replace(Some(sounds::Devices::listen(hwnd)));
        hotkeys::register(hwnd);
        app.watch_idle(hwnd);
        actions::hide_minimized(hwnd, &app.windows.borrow());
        let bars = Rc::downgrade(&app);
        genie::set_finder(move |window| bars.upgrade()?.place_of(window));
        // Left behind by a bar that ended without a word.
        if let Err(error) = rs_ipc::desktops::restore() {
            tracing::warn!(%error, "could not look for hidden windows");
        }
        // SAFETY: our own live window. Ends with it.
        if let Err(error) = unsafe { AddClipboardFormatListener(hwnd) } {
            tracing::warn!(%error, "no clipboard history");
        }
    }
    app.drain_inbox(hwnd);
    tracing::info!(
        bars = app.bars.borrow().len(),
        windows = app.windows.borrow().len(),
        age = ?rs_ui::view::process_age(),
        "bar ready"
    );
    run_message_loop().context("the message loop failed")?;
    drop(watch);
    drop(toasts);
    router.app.replace(None);
    tracing::info!("bar stopped");
    Ok(())
}

/// Receives messages from the moment the window exists. The app needs the window to be built,
/// so it moves in a little later.
#[derive(Default)]
struct Router {
    app: RefCell<Option<Rc<App>>>,
}

impl WindowHandler for Router {
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let app = self.app.borrow().clone();
        app?.message(hwnd, msg, w, l)
    }
}

impl App {
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        if msg == theme::changed_message() {
            set_timer(hwnd, TRIM_TIMER, TRIM_DELAY);
            return Some(LRESULT(0));
        }
        match msg {
            WM_APP_WINEVENT => self.on_changes(hwnd),
            WM_APP_COMMAND => self.run_commands(hwnd),
            WM_APP_IPC => self.drain_inbox(hwnd),
            WM_APP_APPBAR_MOVED => {
                let bar = self.bars().into_iter().find(|bar| bar.owns(HWND(w.0 as *mut _)));
                if let Some(bar) = bar {
                    bar.reposition();
                }
            }
            WM_APP_ICONS => self.take_answers(),
            WM_APP_TRAY => {
                self.take_balloons(hwnd);
                self.update_views();
                self.refresh_preview(hwnd);
                self.repaint_card(Panel::Overflow);
            }
            WM_APP_PREVIEW => self.on_preview(hwnd),
            WM_APP_NETWORK | WM_POWERBROADCAST => {
                let before = self.status.borrow().battery;
                self.update_status();
                self.watch_battery(hwnd, before);
                self.update_views();
            }
            WM_APP_VOLUME => {
                self.repaint_card(Panel::Sound);
                self.repaint_card(Panel::Quick);
                self.update_views();
            }
            WM_APP_DEVICE => {
                if let Some(audio) = &self.audio {
                    audio.reopen();
                }
                if let Some(sound) =
                    self.flyout.borrow().as_ref().and_then(|flyout| flyout.sound.as_ref())
                {
                    sound.refresh();
                }
                self.repaint_card(Panel::Sound);
                self.update_views();
            }
            WM_APP_DISMISS => self.close_flyout(),
            WM_APP_ACT => {
                for act in self.owner.acts.take() {
                    self.act(hwnd, act);
                }
            }
            WM_APP_NEWS => {
                while let Ok(news) = self.news.try_recv() {
                    self.hear(hwnd, news);
                }
            }
            WM_APP_TOASTS => {
                self.background(hwnd, || {
                    let notices = toasts::news();
                    (!notices.is_empty()).then_some(News::Toasts(notices))
                });
            }
            WM_APP_SNIP => self.finish_snip(hwnd),
            WM_CLIPBOARDUPDATE => set_timer(hwnd, COPY_TIMER, COPY_DELAY),
            WM_DEVICECHANGE => {
                if self.mode == RunMode::Shell {
                    if let Some(devices) = &*self.devices.borrow() {
                        devices.hear(w.0, l);
                    }
                    if w.0 == DBT_DEVNODES_CHANGED as usize {
                        set_timer(hwnd, DEVICE_TIMER, DEVICE_DELAY);
                    }
                    for letter in drives::arrived(w.0, l) {
                        self.background(hwnd, move || {
                            Some(News::Drive(letter, drives::name(letter)))
                        });
                    }
                }
                return None;
            }
            WM_APP_SWITCH => self.end_switching(hwnd),
            WM_HOTKEY => {
                self.send(Request::ShortcutUsed);
                if let Some(shortcut) = hotkeys::action(w.0 as i32) {
                    self.shortcut(hwnd, shortcut);
                }
            }
            WM_APP_REBUILD => set_timer(hwnd, REBUILD_TIMER, REBUILD_DELAY),
            WM_DISPLAYCHANGE => {
                self.center_switcher();
                set_timer(hwnd, DISPLAY_TIMER, REBUILD_DELAY);
            }
            WM_TIMER => match w.0 {
                SWITCH_TIMER => self.follow_alt(hwnd),
                CLOCK_TIMER => self.tick(hwnd),
                REFRESH_TIMER => {
                    stop_timer(hwnd, REFRESH_TIMER);
                    self.refresh_pending.set(false);
                    self.refresh(hwnd);
                }
                REBUILD_TIMER => {
                    stop_timer(hwnd, REBUILD_TIMER);
                    self.rebuild(hwnd);
                }
                DISPLAY_TIMER => {
                    stop_timer(hwnd, DISPLAY_TIMER);
                    self.check_screens(hwnd);
                }
                TOOLTIP_TIMER => {
                    stop_timer(hwnd, TOOLTIP_TIMER);
                    self.show_tooltip(hwnd);
                }
                PEEK_TIMER => {
                    stop_timer(hwnd, PEEK_TIMER);
                    let preview = self.preview.borrow().clone();
                    if let Some(preview) = preview {
                        preview.peek(self.peek_at.get());
                    }
                }
                PREVIEW_TIMER => {
                    stop_timer(hwnd, PREVIEW_TIMER);
                    self.leave_preview();
                }
                LANGUAGE_TIMER => {
                    set_timer(hwnd, LANGUAGE_TIMER, LANGUAGE_INTERVAL);
                    self.update_language();
                }
                FULLSCREEN_TIMER => {
                    stop_timer(hwnd, FULLSCREEN_TIMER);
                    self.update_fullscreen(hwnd);
                }
                SETTLE_TIMER => {
                    stop_timer(hwnd, SETTLE_TIMER);
                    self.bars().iter().for_each(|bar| bar.reposition());
                }
                LOAD_TIMER => {
                    self.load.set(Some(self.telemetry.read()));
                    self.update_views();
                }
                TOAST_TIMER => self.expire_toasts(hwnd),
                DEVICE_TIMER => {
                    stop_timer(hwnd, DEVICE_TIMER);
                    self.background(hwnd, || Some(News::Broken(sounds::broken())));
                }
                COPY_TIMER => {
                    stop_timer(hwnd, COPY_TIMER);
                    if clips::is_enabled() {
                        self.background(hwnd, || clips::read().map(News::Copied));
                    } else {
                        self.clips.forget();
                    }
                }
                SPACE_TIMER => self.go_on_opening(hwnd),
                IDLE_TIMER => self.watch_idle(hwnd),
                TYPE_TIMER => {
                    stop_timer(hwnd, TYPE_TIMER);
                    match self.typing.take() {
                        Some(Typing::Paste) => keys::paste(),
                        Some(Typing::Text(text)) => keys::write(&text),
                        None => {}
                    }
                }
                HIDE_TIMER => self.hide_bars(hwnd),
                SLIDE_TIMER => {
                    let moving = self.bars().iter().filter(|bar| bar.step()).count();
                    if moving == 0 {
                        stop_timer(hwnd, SLIDE_TIMER);
                    }
                }
                NOTICE_TIMER => {
                    stop_timer(hwnd, NOTICE_TIMER);
                    if let Some(level) = self.level.take() {
                        level.fade_out();
                    }
                }
                TRIM_TIMER => {
                    stop_timer(hwnd, TRIM_TIMER);
                    trim_working_set();
                }
                _ => return None,
            },
            _ if msg == self.shell_hook && w.0 as u32 == HSHELL_GETMINRECT => {
                return Some(self.answer_place(l));
            }
            _ if msg == self.shell_hook => self.on_shell_hook(w.0 as u32, l.0),
            _ if msg == self.orbit.message => match w.0 {
                1 => {
                    self.orbit.opened(HWND(l.0 as *mut _));
                    self.orbit.show(&self.notices, hwnd);
                }
                // Its icons were clicked.
                2 => self.shortcut(hwnd, Shortcut::Panel(Panel::Notices)),
                _ => {}
            },
            _ if msg == self.taskbar_created
                && self.mode == RunMode::DryRun
                && !self.announcing.get() =>
            {
                set_timer(hwnd, REBUILD_TIMER, REBUILD_DELAY);
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

impl App {
    /// The bars, without keeping them borrowed: most calls on a bar re-enter this window.
    fn bars(&self) -> Vec<Rc<Bar>> {
        self.bars.borrow().clone()
    }

    fn on_changes(&self, hwnd: HWND) {
        let changes = hooks::take_changes();
        let only_moved = Changes { location: true, ..Changes::default() };
        if changes == only_moved && hooks::is_dragging() {
            // Comes with every step of the pointer. The end of it is reported as well.
            return;
        }
        if changes.foreground {
            self.follow_foreground();
        }
        if (changes.windows || changes.foreground)
            && self.replaces_taskbar()
            && taskbar::keep_hidden()
        {
            // It also came to the front of the topmost windows.
            for bar in self.bars() {
                if bar.yielded_to.get().is_none() {
                    bar.show();
                }
            }
        }
        if let Some(tray) = self.tray() {
            tray.stay_first();
        }
        // At once: a game that just came up must not wait for the refresh delay.
        self.update_fullscreen(hwnd);
        if changes.foreground {
            self.on_activation();
            self.update_views();
        }
        if (changes.windows || changes.foreground) && !self.refresh_pending.replace(true) {
            set_timer(hwnd, REFRESH_TIMER, REFRESH_DELAY);
        }
    }

    fn follow_foreground(&self) {
        let front = Foreground::query();
        if let Some(front) = &front {
            self.last_window.set(front.hwnd);
        }
        if let Some(front) = front
            && let Some(hooks) = self.hooks.borrow_mut().as_mut()
        {
            hooks.follow(process_id(front.hwnd));
        }
    }

    fn refresh(&self, hwnd: HWND) {
        let windows = windows_list::snapshot(&self.windows.borrow());
        self.windows.replace(windows);
        // A window that came to the front by itself belongs to this desktop now.
        self.desktops.borrow_mut().found(&[actions::active_window().0 as isize]);
        self.identify_windows();
        self.update_fullscreen(hwnd);
        self.update_views();
        self.refresh_preview(hwnd);
    }

    fn update_views(&self) {
        let active = actions::active_window();
        for bar in self.bars() {
            let model = self.model_for(&bar.monitor, active);
            bar.set_model(model);
        }
        self.orbit.show(&self.notices, self.owner.app);
    }

    /// Opens the solar system when nobody has used the computer for as long as the user wants.
    fn watch_idle(&self, hwnd: HWND) {
        const AGAIN: Duration = Duration::from_secs(60);
        let OrbitConfig { enabled, after_minutes: minutes, .. } = self.config.borrow().orbit;
        if !enabled || minutes == 0 || self.mode != RunMode::Shell {
            return stop_timer(hwnd, IDLE_TIMER);
        }
        let wanted = Duration::from_secs(u64::from(minutes.min(24 * 60)) * 60);
        let left = wanted.saturating_sub(orbit::idle());
        if left.is_zero() {
            let covered = self.bars.borrow().iter().any(|bar| bar.yielded_to.get().is_some());
            if !covered && !self.orbit.is_open() && !orbit::is_screen_needed() {
                self.open_orbit(true);
            }
        }
        let wait = if left.is_zero() { AGAIN } else { left + Duration::from_millis(200) };
        set_timer(hwnd, IDLE_TIMER, wait.as_millis() as u32);
    }

    fn open_orbit(&self, rests: bool) {
        if self.orbit.is_open() {
            return self.orbit.close();
        }
        let Some(program) = shell::solar_system() else {
            return tracing::warn!("rs-orbit.exe is missing");
        };
        actions::share_foreground_right();
        let arguments = if rests { "--rest" } else { "" };
        if let Err(error) = shell::launch_with(&program, arguments) {
            tracing::warn!(%error, "the solar system did not open");
        }
    }

    fn model_for(&self, monitor: &monitors::Monitor, active: HWND) -> Model {
        let config = self.config.borrow();
        let windows = self.windows.borrow();
        // A single bar lists everything, otherwise some windows would be unreachable.
        let mine = windows
            .iter()
            .filter(|window| !config.bar.all_monitors || window.monitor == monitor.handle);
        let slots = build_slots(
            &self.pins.borrow(),
            mine,
            &self.apps.borrow(),
            &self.attention.borrow(),
            active,
            |window| self.tray().and_then(|tray| tray.mark(window)),
        );
        let (time, date) = self.clock.borrow().clone();
        let mut tray = self.tray().map(|tray| tray.icons()).unwrap_or_default();
        let all = tray.len();
        tray.retain(|icon| config.bar.tray_shown.contains(&icon.program));
        let hidden_icons = all - tray.len();
        Model {
            centered: self.centered.get(),
            search: config.bar.show_search,
            widgets: config.bar.show_widgets && host::is_there(),
            spaces: config.bar.spaces,
            launcher_open: self.launcher_open.get(),
            panel: self.flyout.borrow().as_ref().map(|flyout| flyout.panel),
            slots,
            tray,
            hidden_icons,
            status: self.status.borrow().clone(),
            volume: self.audio.as_ref().and_then(|audio| audio.volume()),
            load: self.load.get().filter(|_| config.bar.telemetry),
            unseen: (self.mode == RunMode::Shell && config.bar.show_bell)
                .then(|| self.notices.unseen()),
            borrowed: self.mode == RunMode::DryRun && shell::is_borrowed(),
            quiet: self.is_quiet(),
            desktops: {
                let desktops = self.desktops.borrow();
                (desktops.count() > 1).then(|| (desktops.current(), desktops.count()))
            },
            time,
            date,
        }
    }

    fn tray(&self) -> Option<Rc<Tray>> {
        self.tray.borrow().clone()
    }

    fn replaces_taskbar(&self) -> bool {
        self.mode == RunMode::DryRun && self.config.borrow().bar.replace_windows_taskbar
    }

    /// Looks up the program of every new window and forgets closed ones.
    fn identify_windows(&self) {
        let windows = self.windows.borrow();
        let mut apps = self.apps.borrow_mut();
        let is_open = |hwnd: isize| windows.iter().any(|window| window.hwnd.0 as isize == hwnd);
        apps.retain(|&hwnd, _| is_open(hwnd));
        if let Some(tray) = self.tray() {
            // A window behind the scenes, or on another desktop, keeps them.
            // SAFETY: only asks whether the handle is still a window.
            tray.keep_marks(|hwnd| unsafe { IsWindow(Some(HWND(hwnd as *mut _))) }.as_bool());
        }
        for window in windows.iter() {
            let hwnd = window.hwnd.0 as isize;
            apps.entry(hwnd).or_insert_with(|| {
                self.worker.request(Job::Window(hwnd));
                if self.mode == RunMode::Shell {
                    // Programs wait for this before they show progress or a badge.
                    // SAFETY: only numbers; does not wait for the window.
                    let _ = unsafe {
                        SendNotifyMessageW(window.hwnd, self.button_created, WPARAM(0), LPARAM(0))
                    };
                }
                (1, None)
            });
        }
    }

    fn on_activation(&self) {
        let active = actions::active_window().0 as isize;
        self.attention.borrow_mut().remove(&active);
        if let Some((asked, _)) = self.apps.borrow_mut().get_mut(&active)
            && *asked < MAX_ICON_REQUESTS
        {
            *asked += 1;
            self.worker.request(Job::Window(active));
        }
        self.status.borrow_mut().language = status::language(self.last_window.get());
    }

    fn update_language(&self) {
        let language = status::language(self.last_window.get());
        if self.status.borrow().language != language {
            self.status.borrow_mut().language = language;
            self.update_views();
        }
    }

    fn take_answers(&self) {
        while let Ok(answer) = self.answers.try_recv() {
            match answer {
                Answer::Pins(pins) => {
                    self.pins.replace(pins);
                }
                Answer::Window(hwnd, info) => {
                    if let Some((_, known)) = self.apps.borrow_mut().get_mut(&hwnd) {
                        *known = Some(info);
                    }
                }
            }
        }
        self.update_views();
    }

    /// Says once that the battery is getting empty.
    fn watch_battery(&self, hwnd: HWND, before: Option<status::Battery>) {
        let (Some(before), Some(now)) = (before, self.status.borrow().battery) else { return };
        let Some(alarm) = sounds::battery_alarm(before.percent, now.percent, now.charging) else {
            return;
        };
        if self.mode != RunMode::Shell {
            return;
        }
        sounds::play(alarm);
        let text = format!("{}% left. Plug in the charger.", now.percent);
        self.notify(
            hwnd,
            Notice { ring: Ring::Silent, ..own_notice("The battery is almost empty", &text) },
        );
    }

    fn update_status(&self) {
        self.status.replace(Status {
            network: status::network(),
            battery: status::battery(),
            language: status::language(self.last_window.get()),
        });
    }

    /// Windows asks where a window goes when it is minimized, to let it shrink into its button.
    fn answer_place(&self, l: LPARAM) -> LRESULT {
        if l.0 == 0 {
            return LRESULT(0);
        }
        // SAFETY: with this event `l` points to a SHELLHOOKINFO that Windows has copied into this
        // process and reads again after the answer.
        let info = unsafe { &mut *(l.0 as *mut SHELLHOOKINFO) };
        let Some((place, _)) = self.place_of(info.hwnd) else { return LRESULT(0) };
        info.rc = place;
        // It does not use the answer without explorer.exe.
        genie::went_down(info.hwnd);
        LRESULT(1)
    }

    /// Where the button of a window is, on the screen of the window if there is a bar.
    fn place_of(&self, window: HWND) -> Option<(RECT, Edge)> {
        // Windows may ask at any time, also while the bars are made anew.
        let bars = self.bars.try_borrow().ok()?;
        bars.iter().find_map(|bar| Some((bar.place_of(window)?, bar.edge())))
    }

    fn on_shell_hook(&self, event: u32, l: isize) {
        if event == HSHELL_FLASH {
            let bar = &self.config.borrow().bar;
            if !bar.show_flashing || focus::until().is_some() {
                return;
            }
            if bar.autohide {
                self.reveal(self.owner.app);
            }
        }
        match event {
            HSHELL_LANGUAGE => return self.update_language(),
            // Without explorer.exe nobody else handles the volume keys.
            HSHELL_APPCOMMAND if self.mode == RunMode::Shell => return self.app_command(l),
            HSHELL_FLASH if l != actions::active_window().0 as isize => {
                self.attention.borrow_mut().insert(l);
            }
            _ => return,
        }
        self.update_views();
    }

    fn app_command(&self, l: isize) {
        const MUTE: isize = 8;
        const DOWN: isize = 9;
        const UP: isize = 10;
        const NEXT: isize = 11;
        const PREVIOUS: isize = 12;
        const STOP: isize = 13;
        const PLAY_PAUSE: isize = 14;
        const BROWSER: isize = 7;
        const MAIL: isize = 15;
        let command = (l >> 16) & 0x0fff;
        let key = match command {
            NEXT => Some(Key::Next),
            PREVIOUS => Some(Key::Previous),
            STOP => Some(Key::Stop),
            PLAY_PAUSE => Some(Key::PlayPause),
            _ => None,
        };
        if let Some(key) = key {
            return self.press_media(key);
        }
        match command {
            BROWSER => return self.launch("https:".into()),
            MAIL => return self.launch("mailto:".into()),
            _ => {}
        }
        let Some(audio) = &self.audio else { return };
        match command {
            MUTE => audio.toggle_mute(),
            DOWN => audio.step(-1.0),
            UP => audio.step(1.0),
            _ => return,
        }
        if let Some(volume) = audio.volume() {
            self.show_level(volume.glyph(), if volume.muted { 0.0 } else { volume.level });
        }
    }

    /// A card with a level, for a moment.
    fn show_level(&self, glyph: char, value: f32) {
        set_timer(self.owner.app, NOTICE_TIMER, NOTICE_TIME);
        if let Some(window) = &*self.level.borrow() {
            window.view().glyph.set(glyph);
            window.view().level.set(value);
            return window.repaint();
        }
        let bars = self.bars();
        let Some(bar) = bars.first().filter(|bar| bar.yielded_to.get().is_none()) else { return };
        let RECT { left, right, .. } = bar.monitor.rect;
        let screen = bar.monitor.screen();
        let above = self.above();
        let work = Screen::of(bar.monitor.handle).work;
        let indicator = self.config.borrow().bar.indicator;
        let above = above && indicator == Indicator::Bar;
        let edge = if above { work.bottom } else { work.top };
        let side = if above { Edge::Bottom } else { Edge::Top };
        let x = if indicator == Indicator::Corner { left } else { (left + right) / 2 };
        let anchor = POINT { x, y: edge };
        let place = screen.beside(anchor, Level::WIDTH, Level::HEIGHT, side, CARD_GAP);
        let view = Level { glyph: Cell::new(glyph), level: Cell::new(value) };
        let options = ViewOptions::popup("rs-bar-level", place, screen.scale).round(23.0);
        match ViewWindow::create(&options, Rc::new(view)) {
            Ok(window) => {
                Card::open(&window, !above);
                self.level.replace(Some(window));
            }
            Err(error) => tracing::warn!(%error, "could not show the volume"),
        }
    }

    fn press_media(&self, key: Key) {
        self.background(self.owner.app, move || {
            if let Err(error) = media::press(key) {
                tracing::debug!(%error, ?key, "nothing took the media key");
            }
            None
        });
    }

    /// Does something that may take a while on a thread of its own.
    fn background(&self, hwnd: HWND, work: impl FnOnce() -> Option<News> + Send + 'static) {
        let reporter = self.reporter.clone();
        let target = hwnd.0 as isize;
        let started = std::thread::Builder::new().name("background".into()).spawn(move || {
            // SAFETY: COM for this thread, balanced below. `work` keeps no COM objects.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if let Some(news) = work()
                && reporter.send(news).is_ok()
            {
                // SAFETY: posting from another thread is allowed; no pointers involved.
                let _ = unsafe {
                    let target = HWND(target as *mut _);
                    PostMessageW(Some(target), WM_APP_NEWS, WPARAM(0), LPARAM(0))
                };
            }
            if com.is_ok() {
                // SAFETY: pairs with the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
        });
        if let Err(error) = started {
            tracing::error!(%error, "could not start a thread");
        }
    }

    fn hear(&self, hwnd: HWND, news: News) {
        match news {
            News::Copied(content) => self.clips.add(content),
            News::Screenshot(file, small) => {
                let path = file.display().to_string();
                self.notify(
                    hwnd,
                    Notice {
                        icon: Some(small),
                        open: Open::Launch(path),
                        ..own_notice("Screenshot", "It is on the clipboard and in Pictures.")
                    },
                );
            }
            News::Toasts(notices) => {
                // The host of Store apps shows them itself, with their buttons.
                let is_shown = host::is_owner(host::PROGRAM);
                for notice in notices {
                    if !is_shown {
                        self.notify(hwnd, notice);
                    } else if notices::is_wanted(&notice.sender) {
                        self.notices.add(notice);
                    }
                }
                self.update_views();
                self.repaint_card(Panel::Notices);
            }
            News::Broken(list) => {
                if let Some(devices) = &*self.devices.borrow() {
                    devices.compare(list);
                }
            }
            News::Playing(playing) => {
                if let Some(quick) =
                    self.flyout.borrow().as_ref().and_then(|flyout| flyout.quick.as_ref())
                {
                    quick.set_playing(playing);
                }
                self.repaint_card(Panel::Quick);
            }
            News::Drive(letter, name) => {
                let root = format!(r"{letter}:\");
                match drives::wanted() {
                    drives::Answer::Nothing => {}
                    drives::Answer::Open => self.launch(root),
                    drives::Answer::Ask => self.notify(
                        hwnd,
                        Notice {
                            open: Open::Launch(root),
                            // The device itself has made a sound.
                            ring: Ring::Silent,
                            ..own_notice(&name, "Click to see what is on it.")
                        },
                    ),
                }
            }
        }
    }

    // Notifications.

    fn is_quiet(&self) -> bool {
        let config = &self.config.borrow().notifications;
        let scheduled = match (config.quiet_from, config.quiet_to) {
            (Some(from), Some(to)) if from != to => is_between(clock::minute(), from, to),
            _ => false,
        };
        let covered = config.quiet_fullscreen
            && self.bars.borrow().iter().any(|bar| bar.yielded_to.get().is_some());
        config.do_not_disturb || scheduled || covered || focus::until().is_some()
    }

    fn take_balloons(&self, hwnd: HWND) {
        let Some(tray) = self.tray() else { return };
        for balloon in tray.take_balloons() {
            // Beside explorer.exe, which gets the same message, it is the one that shows them.
            if self.mode != RunMode::Shell {
                continue;
            }
            let file = balloon.program.rsplit('\\').next().unwrap_or_default();
            let app = file.strip_suffix(".exe").unwrap_or(file).to_owned();
            let notice = Notice {
                sender: balloon.program.clone(),
                app,
                icon: balloon.icon,
                open: Open::Tray(balloon.id),
                ..own_notice(&balloon.title, &balloon.text)
            };
            if self.notify_with(hwnd, notice, balloon.silent) {
                tray.answer(balloon.id, Heard::Shown);
            }
        }
    }

    fn notify(&self, hwnd: HWND, notice: Notice) {
        self.notify_with(hwnd, notice, false);
    }

    /// Returns whether it popped up.
    fn notify_with(&self, hwnd: HWND, notice: Notice, silent: bool) -> bool {
        if !notices::is_wanted(&notice.sender) {
            return false;
        }
        // Nobody wants to miss an alarm because of a game.
        let is_alarm = matches!(notice.ring, Ring::Loop(_));
        let quiet = (self.is_quiet() && !is_alarm) || !notices::may_pop_up(&notice.sender);
        let notice = self.notices.add(notice);
        self.update_views();
        self.repaint_card(Panel::Notices);
        // Whoever looks at the list sees it there.
        let reading =
            self.flyout.borrow().as_ref().is_some_and(|flyout| flyout.panel == Panel::Notices);
        if quiet || reading {
            return false;
        }
        if !silent {
            let rings = notices::play_sound(&notice.sender, &notice.ring);
            self.ringing.set(rings.then_some(notice.id));
        }
        let Some(bar) = self.bars().into_iter().next() else {
            self.stop_ringing(notice.id);
            return false;
        };
        let screen = Screen::of(bar.monitor.handle);
        let toast = Toast::new(Rc::clone(&self.owner) as _, notice);
        let size = (screen.px(Toast::WIDTH), screen.px(toast.height()));
        let gap = screen.px(CARD_GAP);
        let left = screen.work.right - gap - size.0;
        let edge = self.toast_edge(&bar, &screen);
        let top = if self.above() { edge - size.1 } else { edge };
        let place = RECT { left, top, right: left + size.0, bottom: top + size.1 };
        let options = ViewOptions::popup("rs-bar-toast", place, screen.scale).round(20.0);
        match ViewWindow::create(&options, Rc::new(toast)) {
            Ok(window) => {
                Card::open(&window, !self.above());
                let seconds = self.config.borrow().notifications.seconds.clamp(2, 300);
                // An alarm waits longer for an answer.
                let seconds = if self.ringing.get().is_some() { 60 } else { seconds };
                let until = Instant::now() + Duration::from_secs(u64::from(seconds));
                let old = {
                    let mut toasts = self.toasts.borrow_mut();
                    toasts.push(Shown { window, until });
                    (toasts.len() > MOST_TOASTS).then(|| toasts.remove(0))
                };
                if let Some(old) = old {
                    self.stop_ringing(old.window.view().notice.id);
                    old.window.fade_out();
                }
                self.place_toasts();
                set_timer(hwnd, TOAST_TIMER, 500);
                true
            }
            Err(error) => {
                tracing::warn!(%error, "could not show a notification");
                false
            }
        }
    }

    /// Where the first notification ends or begins. A bar that hides has no space of its own.
    fn toast_edge(&self, bar: &Bar, screen: &Screen) -> i32 {
        let (work, gap) = (screen.work, screen.px(CARD_GAP));
        if self.above() {
            let bar = if self.edge() == Edge::Bottom { bar.rect().top } else { work.bottom };
            work.bottom.min(bar) - gap
        } else {
            work.top.max(bar.rect().bottom) + gap
        }
    }

    /// One above the other, the newest next to the bar.
    fn place_toasts(&self) {
        let Some(bar) = self.bars().into_iter().next() else { return };
        let screen = Screen::of(bar.monitor.handle);
        let gap = screen.px(CARD_GAP);
        let above = self.above();
        let mut edge = self.toast_edge(&bar, &screen);
        for shown in self.toasts.borrow().iter().rev() {
            let width = screen.px(Toast::WIDTH);
            let height = screen.px(shown.window.view().height());
            let left = screen.work.right - gap - width;
            let top = if above { edge - height } else { edge };
            shown.window.place(RECT { left, top, right: left + width, bottom: top + height });
            edge = if above { top - gap / 2 } else { top + height + gap / 2 };
        }
    }

    fn expire_toasts(&self, hwnd: HWND) {
        let POINT { x, y } = rs_ui::monitor::cursor();
        let now = Instant::now();
        let gone: Vec<Shown> = {
            let mut toasts = self.toasts.borrow_mut();
            for shown in toasts.iter_mut() {
                let RECT { left, top, right, bottom } =
                    rs_ui::view::content_rect(shown.window.hwnd());
                if (left..right).contains(&x) && (top..bottom).contains(&y) {
                    // Somebody is reading it.
                    shown.until = shown.until.max(now + Duration::from_secs(2));
                }
            }
            let (gone, stay) = toasts.drain(..).partition(|shown| shown.until <= now);
            *toasts = stay;
            gone
        };
        if !gone.is_empty() {
            for shown in gone {
                if let (Open::Tray(id), Some(tray)) =
                    (&shown.window.view().notice.open, self.tray())
                {
                    tray.answer(*id, Heard::Gone);
                }
                self.stop_ringing(shown.window.view().notice.id);
                shown.window.fade_out();
            }
            self.place_toasts();
        }
        if self.toasts.borrow().is_empty() {
            stop_timer(hwnd, TOAST_TIMER);
        }
    }

    fn stop_ringing(&self, id: u64) {
        if self.ringing.get() == Some(id) {
            self.ringing.set(None);
            sounds::stop();
        }
    }

    fn hide_toast(&self, id: u64) {
        let found = {
            let mut toasts = self.toasts.borrow_mut();
            let at = toasts.iter().position(|shown| shown.window.view().notice.id == id);
            at.map(|at| toasts.remove(at))
        };
        if let Some(shown) = found {
            self.stop_ringing(id);
            shown.window.fade_out();
            self.place_toasts();
        }
    }

    // What cards ask for.

    fn act(&self, hwnd: HWND, act: Act) {
        match act {
            Act::DropIcon(program) => {
                let POINT { x, y } = rs_ui::monitor::cursor();
                let on_bar = self.bars().iter().any(|bar| {
                    let RECT { left, top, right, bottom } = bar.rect();
                    (left..right).contains(&x) && (top..bottom).contains(&y)
                });
                if on_bar {
                    self.close_flyout();
                    self.show_tray_icon(&program, true);
                }
            }
            Act::OpenNotice(id) => {
                let notice = self.notices.get(id);
                self.notices.remove(id);
                self.hide_toast(id);
                self.close_flyout();
                match notice.map(|notice| notice.open) {
                    Some(Open::Launch(what)) => self.launch(what),
                    Some(Open::Tray(id)) => {
                        if let Some(tray) = self.tray() {
                            tray.answer(id, Heard::Clicked);
                        }
                    }
                    Some(Open::Nothing) | None => {}
                }
                self.update_views();
            }
            Act::HideNotice(id) => self.hide_toast(id),
            Act::Quiet(on) => {
                self.config.borrow_mut().notifications.do_not_disturb = on;
                if !on && let Err(error) = focus::end() {
                    tracing::warn!(%error, "could not end the focus session");
                }
                save("notifications", "do_not_disturb", on);
                self.update_views();
            }
            Act::NightLight(on) => {
                self.config.borrow_mut().screen.night_light = on;
                save("screen", "night_light", on);
                self.apply_colors();
            }
            Act::RememberClips => {
                if let Err(error) = clips::enable() {
                    tracing::warn!(%error, "could not switch the clipboard history on");
                }
                self.close_flyout();
            }
            Act::Paste(id) => {
                let Some(content) = self.clips.get(id) else { return };
                match clips::restore(&content) {
                    Ok(()) => self.type_behind(hwnd, Typing::Paste),
                    Err(error) => tracing::warn!(%error, "could not use the clipboard"),
                }
            }
            Act::Type(text) => self.type_behind(hwnd, Typing::Text(text)),
            Act::Arrange(place) => {
                let target = self.last_window.get();
                self.close_flyout();
                actions::arrange(target, |work| layouts::place_in(place, work));
            }
            Act::Snip => {
                self.close_flyout();
                self.start_snip(hwnd);
            }
            Act::Open(panel) => {
                // Where the one before it was.
                let anchor = self.flyout.borrow().as_ref().map(|flyout| flyout.anchor);
                if let Some(anchor) = anchor.or_else(|| self.anchor_of(panel)) {
                    self.open_flyout(panel, anchor);
                }
            }
            Act::Media(key) => self.press_media(key),
            Act::OpenSpace(id) => {
                self.close_flyout();
                self.open_space(hwnd, id);
            }
            Act::SaveSpace(name) => {
                let windows = self.open_windows();
                self.spaces.put(&name, windows.iter().filter_map(spaces::remember).collect());
                // It comes back with the new one in it.
                let anchor = self.flyout.borrow().as_ref().map(|flyout| flyout.anchor);
                if let Some(anchor) = anchor {
                    self.close_flyout();
                    self.open_flyout(Panel::Spaces, anchor);
                }
            }
        }
    }

    /// Every window on this desktop with the program behind it.
    fn open_windows(&self) -> Vec<Running> {
        let slots = build_slots(
            &self.pins.borrow(),
            self.windows.borrow().iter(),
            &self.apps.borrow(),
            &HashSet::new(),
            HWND::default(),
            |_| None,
        );
        let each = |slot: Slot| {
            let Slot { key, name, launch, windows, .. } = slot;
            windows.into_iter().map(move |window| Running {
                hwnd: window.hwnd.0 as isize,
                key: key.clone(),
                launch: launch.clone(),
                name: name.clone(),
                title: window.title,
            })
        };
        slots.into_iter().flat_map(each).collect()
    }

    fn open_space(&self, hwnd: HWND, id: u32) {
        let Some(space) = self.spaces.get(id) else { return };
        let (opening, start) = Opening::new(space, &self.open_windows());
        tracing::info!(id, starts = start.len(), "a space opens");
        self.opening.replace(Some(opening));
        actions::share_foreground_right();
        start.into_iter().for_each(|what| self.launch(what));
        self.go_on_opening(hwnd);
    }

    /// Now and every second, until every window of the space is in its place.
    fn go_on_opening(&self, hwnd: HWND) {
        let open = self.open_windows();
        let goes_on = self.opening.borrow_mut().as_mut().is_some_and(|space| space.step(&open));
        if goes_on {
            set_timer(hwnd, SPACE_TIMER, SPACE_INTERVAL);
        } else {
            stop_timer(hwnd, SPACE_TIMER);
            self.opening.take();
        }
    }

    /// Gives the keyboard back to the window behind the card, and writes there.
    fn type_behind(&self, hwnd: HWND, what: Typing) {
        self.typing.replace(Some(what));
        let target = self.last_window.get();
        actions::bring_to_front(target);
        self.close_flyout();
        set_timer(hwnd, TYPE_TIMER, TYPE_DELAY);
    }

    fn apply_colors(&self) {
        if self.mode == RunMode::Shell {
            self.colors.apply(&self.config.borrow().screen, clock::minute());
        }
    }

    // Pictures of the screen.

    fn start_snip(&self, hwnd: HWND) {
        if self.snip.borrow().is_some() {
            return;
        }
        self.tooltip.hide();
        self.close_preview();
        self.close_flyout();
        let windows = windows_list::snapshot(&[]);
        let places = windows
            .iter()
            .filter(|window| !window.minimized)
            .map(|window| actions::visible_rect(window.hwnd))
            .collect();
        match Snip::start(hwnd, WM_APP_SNIP, places) {
            Ok(snip) => _ = self.snip.replace(Some(snip)),
            Err(error) => tracing::warn!(%error, "could not take a picture of the screen"),
        }
    }

    fn finish_snip(&self, hwnd: HWND) {
        let Some(snip) = self.snip.take() else { return };
        set_timer(hwnd, TRIM_TIMER, TRIM_DELAY);
        if let Some(image) = snip.finish() {
            self.keep_picture(hwnd, image);
        }
    }

    fn keep_picture(&self, hwnd: HWND, image: Image) {
        self.background(hwnd, move || match snip::keep(&image) {
            Ok((file, small)) => Some(News::Screenshot(file, small)),
            Err(error) => {
                tracing::warn!("could not keep the screenshot: {error:#}");
                None
            }
        });
    }

    // Virtual desktops.

    fn go_to_desktop(&self, hwnd: HWND, to: usize) {
        self.close_preview();
        self.close_flyout();
        // From front to back.
        let seen: Vec<isize> =
            windows_list::snapshot(&[]).iter().map(|window| window.hwnd.0 as isize).collect();
        let front = self.desktops.borrow_mut().show(to, seen);
        match front {
            Some(front) => actions::bring_to_front(front),
            // Nobody else should have the keyboard, least of all a hidden window.
            // SAFETY: our own live window.
            None => _ = unsafe { SetForegroundWindow(hwnd) },
        }
        set_timer(hwnd, REFRESH_TIMER, REFRESH_DELAY);
        self.update_views();
    }

    fn new_desktop(&self, hwnd: HWND) {
        let added = self.desktops.borrow_mut().add();
        if added {
            let last = self.desktops.borrow().count() - 1;
            self.go_to_desktop(hwnd, last);
        }
    }

    fn close_desktop(&self, hwnd: HWND, index: usize) {
        let (current, count) = {
            let desktops = self.desktops.borrow();
            (desktops.current(), desktops.count())
        };
        if count < 2 || index >= count {
            return;
        }
        if index == current {
            self.go_to_desktop(hwnd, if index == 0 { 1 } else { index - 1 });
        }
        self.desktops.borrow_mut().remove(index);
        set_timer(hwnd, REFRESH_TIMER, REFRESH_DELAY);
        self.update_views();
    }

    // Hiding by itself.

    fn slide_bars(&self, away: bool) {
        let bars = self.bars();
        let mut moves = false;
        for bar in bars.iter().filter(|bar| bar.is_away() != away) {
            bar.slide(away);
            moves = true;
        }
        if moves {
            set_timer(self.owner.app, SLIDE_TIMER, SLIDE_INTERVAL);
        }
    }

    fn reveal(&self, hwnd: HWND) {
        self.slide_bars(false);
        set_timer(hwnd, HIDE_TIMER, HIDE_INTERVAL);
    }

    /// Runs only while a bar that hides is on the screen.
    fn hide_bars(&self, hwnd: HWND) {
        if !self.config.borrow().bar.autohide {
            stop_timer(hwnd, HIDE_TIMER);
            return self.slide_bars(false);
        }
        let POINT { x, y } = rs_ui::monitor::cursor();
        let near = self.bars().iter().any(|bar| {
            let RECT { left, top, right, bottom } = bar.rect();
            let reach = 12;
            (left - reach..right + reach).contains(&x) && (top - reach..bottom + reach).contains(&y)
        });
        let used = self.flyout.borrow().is_some()
            || self.preview.borrow().is_some()
            || self.launcher_open.get().is_some()
            || menu::is_open()
            || !self.attention.borrow().is_empty();
        if !near && !used {
            stop_timer(hwnd, HIDE_TIMER);
            self.slide_bars(true);
        }
    }

    fn repaint_card(&self, panel: Panel) {
        if let Some(flyout) = self.flyout.borrow().as_ref().filter(|open| open.panel == panel) {
            rs_ui::view::request_repaint(flyout.card.hwnd());
        }
    }

    /// Cards and menus open above a bar at the bottom.
    fn above(&self) -> bool {
        self.edge() != Edge::Top
    }

    fn edge(&self) -> Edge {
        self.config.borrow().bar.edge
    }

    /// The point `at` moved to the inner edge of the bar at `bar`.
    fn at_edge(&self, at: POINT, bar: RECT) -> POINT {
        match self.edge() {
            Edge::Bottom => POINT { y: bar.top, ..at },
            Edge::Top => POINT { y: bar.bottom, ..at },
            Edge::Left => POINT { x: bar.right, ..at },
            Edge::Right => POINT { x: bar.left, ..at },
        }
    }

    /// The pointer has rested long enough.
    fn show_tooltip(&self, hwnd: HWND) {
        let Some(Hover { text, anchor, slot }) = self.hover.borrow().clone() else { return };
        match slot {
            Some(key) => self.show_preview(hwnd, &key, anchor),
            None => {
                self.tooltip.show(&text, anchor, self.edge());
            }
        }
    }

    fn on_hover(&self, hwnd: HWND, hover: Option<Hover>) {
        self.tooltip.hide();
        // An open card says more than a tooltip, and would lose the focus to a preview.
        let hover = hover.filter(|_| self.flyout.borrow().is_none());
        let previewing = self.preview.borrow().is_some();
        match &hover {
            // Moving along the bar with a preview open switches at once, as in Windows.
            Some(Hover { slot: Some(key), anchor, .. }) if previewing => {
                self.show_preview(hwnd, key, *anchor);
            }
            Some(_) => set_timer(hwnd, TOOLTIP_TIMER, TOOLTIP_DELAY),
            None => stop_timer(hwnd, TOOLTIP_TIMER),
        }
        self.hover.replace(hover);
        if previewing {
            set_timer(hwnd, PREVIEW_TIMER, PREVIEW_LEAVE_DELAY);
        }
    }

    fn show_preview(&self, hwnd: HWND, key: &str, anchor: POINT) {
        let bars = self.bars();
        let bar = bars.iter().find(|bar| {
            let RECT { left, right, top, bottom } = bar.monitor.rect;
            // The end of a bar can be the edge of the screen.
            (left..=right).contains(&anchor.x)
                && (top..=bottom).contains(&anchor.y)
                && bar.yielded_to.get().is_none()
        });
        let Some((bar, slot)) = bar.and_then(|bar| Some((bar, bar.slot(key)?))) else { return };
        let windows: Vec<PreviewWindow> = slot
            .windows
            .iter()
            .map(|window| PreviewWindow {
                hwnd: window.hwnd,
                title: window.title.clone(),
                buttons: self
                    .tray()
                    .and_then(|tray| tray.mark(window.hwnd))
                    .map(|mark| mark.buttons)
                    .unwrap_or_default(),
            })
            .collect();
        if windows.is_empty() {
            return self.close_preview();
        }
        let same = self
            .preview
            .borrow()
            .as_ref()
            .is_some_and(|preview| preview.key == key && preview.shows(&windows));
        if same {
            return;
        }
        let edge = self.edge();
        let key = key.to_owned();
        let monitor = &bar.monitor;
        match Preview::show(hwnd, WM_APP_PREVIEW, key, windows, slot.icon, monitor, anchor, edge) {
            Ok(preview) => {
                // The old one goes after the new one is up, so nothing flashes in between.
                let old = self.preview.replace(Some(Rc::new(preview)));
                self.preview_anchor.set(anchor);
                drop(old);
            }
            Err(error) => tracing::warn!(%error, "could not show the preview"),
        }
    }

    /// Where a preview goes if the pointer was not seen resting on a button before the click.
    fn pointer_anchor(&self) -> POINT {
        let mut cursor = POINT::default();
        // SAFETY: `cursor` is a valid out-pointer.
        let _ = unsafe { GetCursorPos(&mut cursor) };
        let bars = self.bars();
        let below = bars.iter().find(|bar| {
            let RECT { left, right, top, bottom } = bar.monitor.rect;
            (left..right).contains(&cursor.x) && (top..bottom).contains(&cursor.y)
        });
        if let Some(bar) = below.or(bars.first()) {
            let RECT { left, right, top, bottom } = bar.rect();
            cursor.x = cursor.x.clamp(left, right - 1);
            cursor.y = cursor.y.clamp(top, bottom - 1);
            cursor = self.at_edge(cursor, bar.rect());
        }
        cursor
    }

    fn close_preview(&self) {
        if let Some(old) = self.preview.take().and_then(Rc::into_inner) {
            old.close();
        }
    }

    /// Closes the preview unless the pointer is on it or on its button.
    fn leave_preview(&self) {
        let Some(preview) = self.preview.borrow().clone() else { return };
        let on_button = self
            .hover
            .borrow()
            .as_ref()
            .is_some_and(|hover| hover.slot.as_deref() == Some(preview.key.as_str()));
        if !on_button && !preview.contains_pointer() {
            self.close_preview();
        }
    }

    /// Follows windows that open, close or change their title while the preview is up.
    fn refresh_preview(&self, hwnd: HWND) {
        let key = self.preview.borrow().as_ref().map(|preview| preview.key.clone());
        if let Some(key) = key {
            let anchor = self.preview_anchor.get();
            if self
                .bars()
                .iter()
                .all(|bar| bar.slot(&key).is_none_or(|slot| slot.windows.is_empty()))
            {
                self.close_preview();
            } else {
                self.show_preview(hwnd, &key, anchor);
            }
        }
    }

    fn on_preview(&self, hwnd: HWND) {
        let Some(preview) = self.preview.borrow().clone() else { return };
        for action in preview.take_actions() {
            let result = match action {
                Action::Activate(window) => {
                    self.close_preview();
                    actions::bring_to_front(window);
                    Ok(())
                }
                Action::Close(window) => {
                    preview.peek(None);
                    actions::close(window)
                }
                Action::Peek(window) => {
                    self.peek_at.set(window);
                    // From one card to the next it switches at once.
                    if window.is_none() || preview.is_peeking() {
                        stop_timer(hwnd, PEEK_TIMER);
                        preview.peek(window);
                    } else {
                        set_timer(hwnd, PEEK_TIMER, PEEK_DELAY);
                    }
                    Ok(())
                }
                Action::Press(.., dismisses) => {
                    if dismisses {
                        self.close_preview();
                    }
                    Ok(())
                }
                Action::Menu(window) => {
                    self.close_preview();
                    let slot = self.bars().iter().find_map(|bar| bar.slot(&preview.key));
                    if let Some(mut slot) = slot {
                        slot.windows.retain(|known| known.hwnd == window);
                        self.slot_menu(&slot, self.preview_anchor.get());
                    }
                    Ok(())
                }
            };
            if let Err(error) = result {
                tracing::warn!(%error, "the action failed");
            }
        }
        // Also sent when the pointer leaves.
        if self.preview.borrow().is_some() {
            set_timer(hwnd, PREVIEW_TIMER, PREVIEW_LEAVE_DELAY);
        }
    }

    fn open_flyout(&self, panel: Panel, anchor: POINT) {
        let open = self.flyout.borrow().as_ref().map(|flyout| flyout.panel);
        self.close_flyout();
        self.close_preview();
        if open == Some(panel) {
            return;
        }
        match self.create_card(panel, anchor) {
            Ok(Some(flyout)) => {
                let hwnd = flyout.card.hwnd();
                flyout.card.open(!self.above());
                self.flyout.replace(Some(flyout));
                // SAFETY: our own live window. It has to be in front to notice a click elsewhere.
                let _ = unsafe { SetForegroundWindow(hwnd) };
            }
            Ok(None) => return,
            Err(error) => tracing::warn!(%error, ?panel, "could not open the card"),
        }
        self.update_views();
    }

    fn create_card(&self, panel: Panel, anchor: POINT) -> windows::core::Result<Option<Flyout>> {
        let screen = Screen::at(anchor);
        let edge = self.edge();
        let options = |(width, height): (f32, f32)| {
            let place = screen.beside(anchor, width, height, edge, CARD_GAP);
            ViewOptions::popup("rs-bar-card", place, screen.scale).round(26.0).focused()
        };
        let owner: Rc<dyn Owner> = Rc::clone(&self.owner) as _;
        let (mut kept_sound, mut kept_quick) = (None, None);
        let card: Box<dyn Card> = match panel {
            Panel::Sound => {
                let Some(audio) = &self.audio else { return Ok(None) };
                let card = Rc::new(Sound::new(Rc::clone(audio), owner));
                kept_sound = Some(Rc::clone(&card));
                Box::new(ViewWindow::create(&options((Sound::WIDTH, card.height())), card)?)
            }
            Panel::Network => {
                let card = NetworkCard::new(owner);
                let size = (NetworkCard::WIDTH, card.height());
                let window = ViewWindow::create(&options(size), Rc::new(card))?;
                window.view().watch(window.hwnd());
                Box::new(window)
            }
            Panel::Calendar => {
                let card = Calendar::new(owner, clock::elsewhere());
                let size = (calendar::WIDTH, card.height());
                let window = ViewWindow::create(&options(size), Rc::new(card))?;
                window.view().watch(window.hwnd());
                Box::new(window)
            }
            Panel::Overflow => {
                let Some(tray) = self.tray() else { return Ok(None) };
                let card = Overflow::new(tray, owner, self.config.borrow().bar.tray_shown.clone());
                Box::new(ViewWindow::create(&options(card.size()), Rc::new(card))?)
            }
            Panel::Quick => {
                let battery = self.status.borrow().battery.map(|battery| {
                    let state = if battery.charging { ", charging" } else { "" };
                    format!("Battery {}%{state}", battery.percent)
                });
                let config = self.config.borrow().clone();
                let (night, quiet) = (config.screen.night_light, self.is_quiet());
                let card = Rc::new(Quick::new(owner, self.audio.clone(), night, quiet, battery));
                kept_quick = Some(Rc::clone(&card));
                self.background(self.owner.app, || Some(News::Playing(media::playing())));
                Box::new(ViewWindow::create(&options((Quick::WIDTH, card.height())), card)?)
            }
            Panel::Notices => {
                let card = List::new(owner, Rc::clone(&self.notices), self.is_quiet());
                self.notices.see();
                for shown in self.toasts.take() {
                    shown.window.fade_out();
                }
                let size = (List::WIDTH, card.height());
                Box::new(ViewWindow::create(&options(size), Rc::new(card))?)
            }
            Panel::Clips => {
                let card = ClipsCard::new(owner, Rc::clone(&self.clips), clips::is_enabled());
                let size = (ClipsCard::WIDTH, ClipsCard::HEIGHT);
                Box::new(ViewWindow::create(&options(size), Rc::new(card))?)
            }
            Panel::Emoji => {
                let size = (EmojiCard::WIDTH, EmojiCard::HEIGHT);
                Box::new(ViewWindow::create(&options(size), Rc::new(EmojiCard::new(owner)))?)
            }
            Panel::Layouts => {
                let size = (Layouts::WIDTH, Layouts::HEIGHT);
                Box::new(ViewWindow::create(&options(size), Rc::new(Layouts(owner)))?)
            }
            Panel::Spaces => {
                if !self.config.borrow().bar.spaces {
                    return Ok(None);
                }
                let count = self.open_windows().len();
                let card = SpacesCard::new(owner, Rc::clone(&self.spaces), count);
                let size = (SpacesCard::WIDTH, card.height());
                Box::new(ViewWindow::create(&options(size), Rc::new(card))?)
            }
        };
        Ok(Some(Flyout { panel, anchor, card, sound: kept_sound, quick: kept_quick }))
    }

    fn close_flyout(&self) {
        // Not borrowed any more: closing sends messages.
        let Some(flyout) = self.flyout.take() else { return };
        flyout.card.close();
        self.update_views();
        // Pictures and fonts that only the card needed go back to Windows after a while.
        set_timer(self.owner.app, TRIM_TIMER, TRIM_DELAY);
    }

    /// Where a card opens that was asked for with the keyboard.
    fn anchor_of(&self, panel: Panel) -> Option<POINT> {
        let edge = self.status_anchor()?;
        Some(match panel {
            // In the middle, near what is being written.
            Panel::Clips | Panel::Emoji | Panel::Layouts | Panel::Spaces => {
                let bar = self.bars().first()?.rect();
                let middle = POINT { x: (bar.left + bar.right) / 2, y: (bar.top + bar.bottom) / 2 };
                self.at_edge(middle, bar)
            }
            _ => edge,
        })
    }

    /// Where a card opens that was not asked for with the mouse.
    fn status_anchor(&self) -> Option<POINT> {
        let bars = self.bars();
        let bar = bars.first()?.rect();
        Some(self.at_edge(POINT { x: bar.right, y: bar.bottom }, bar))
    }

    fn slot_menu(&self, slot: &Slot, anchor: POINT) {
        let desktops = {
            let desktops = self.desktops.borrow();
            (desktops.current(), desktops.count())
        };
        match actions::show_menu(slot, slot.pinned, desktops, anchor, self.edge()) {
            MenuChoice::Launch => self.launch(slot.launch.clone()),
            MenuChoice::LaunchElevated => {
                self.worker.request(Job::LaunchElevated(slot.launch.clone()));
            }
            MenuChoice::ShowFile => self.worker.request(Job::ShowFile(slot.launch.clone())),
            MenuChoice::TogglePin => self.toggle_pin(slot),
            MenuChoice::Jump(entry) => entry.start(),
            MenuChoice::ToDesktop(window, to) => {
                let mut desktops = self.desktops.borrow_mut();
                if to < desktops.count() || desktops.add() {
                    desktops.send(window.0 as isize, to);
                }
                drop(desktops);
                set_timer(self.owner.app, REFRESH_TIMER, REFRESH_DELAY);
            }
            MenuChoice::Nothing => {}
        }
    }

    fn toggle_pin(&self, slot: &Slot) {
        let mut paths = self.pinned_paths();
        if slot.pinned {
            let known = self.pins.borrow();
            if let Some(pin) = known.iter().find(|pin| pin.app.key == slot.key) {
                paths.retain(|path| *path != pin.path);
            }
        } else {
            paths.push(slot.launch.clone());
        }
        self.save_pins(paths);
    }

    fn pinned_paths(&self) -> Vec<String> {
        self.pins.borrow().iter().map(|pin| pin.path.clone()).collect()
    }

    fn save_pins(&self, paths: Vec<String>) {
        if let Err(error) = config::set("bar", "pinned", config::list(paths.iter().cloned())) {
            tracing::warn!(%error, "could not save the pinned programs");
        }
        self.config.borrow_mut().bar.pinned = Some(paths);
        self.request_pins();
    }

    fn request_pins(&self) {
        let config = self.config.borrow();
        shell::replace_explorer(config.files.replace_explorer);
        // While explorer.exe is the shell, its windows are wanted.
        takeover::enable(self.mode == RunMode::Shell && config.files.replace_explorer);
        let pins = config.bar.pinned.as_ref();
        let pins =
            pins.map(|pins| pins.iter().filter_map(|pin| programs::successor(pin)).collect());
        self.worker.request(Job::Pins(pins, config.files.replace_explorer));
    }

    fn reorder(&self, from: &str, to: &str) {
        let mut pins = self.pins.borrow().clone();
        let place = |key: &str| pins.iter().position(|pin| pin.app.key == key);
        let (Some(from), Some(to)) = (place(from), place(to)) else { return };
        let pin = pins.remove(from);
        pins.insert(to, pin);
        self.pins.replace(pins);
        self.update_views();
        self.save_pins(self.pinned_paths());
    }

    /// On the bar, or behind the arrow.
    fn show_tray_icon(&self, program: &str, shown: bool) {
        let list = {
            let mut config = self.config.borrow_mut();
            let list = &mut config.bar.tray_shown;
            list.retain(|known| known != program);
            if shown {
                list.push(program.to_owned());
            }
            list.clone()
        };
        self.update_views();
        if let Err(error) = config::set("bar", "tray_shown", config::list(list)) {
            tracing::error!(%error, "could not save the tray icons");
        }
    }

    fn files(&self) -> String {
        shell::file_manager().unwrap_or_else(|| "explorer.exe".into())
    }

    fn start_menu(&self, anchor: POINT) {
        const TOOLS: [(&str, char, &str); 9] = [
            ("Terminal", '\u{E756}', "powershell.exe"),
            ("Settings", '\u{E713}', "ms-settings:"),
            ("Installed apps", '\u{E74C}', "ms-settings:appsfeatures"),
            ("Device Manager", '\u{E950}', "devmgmt.msc"),
            ("Network connections", '\u{E839}', "ms-settings:network"),
            ("Disk Management", '\u{EDA2}', "diskmgmt.msc"),
            ("Power options", '\u{E945}', "ms-settings:powersleep"),
            ("Event Viewer", '\u{E7BA}', "eventvwr.msc"),
            ("Control Panel", '\u{E770}', "control.exe"),
        ];
        const FILES: u32 = 100;
        const RUN: u32 = 101;
        const SEARCH: u32 = 103;
        const TASKS: u32 = 102;
        let mut items = vec![Item::new(TASKS, "Task Manager").glyph('\u{E9D9}').hint("Win+Esc")];
        items.extend(
            TOOLS
                .iter()
                .enumerate()
                .map(|(index, (name, glyph, _))| Item::new(index as u32 + 1, *name).glyph(*glyph)),
        );
        items.push(Item::separator());
        items.push(Item::new(FILES, "Files").glyph('\u{E8B7}').hint("Win+E"));
        items.push(Item::new(SEARCH, "Search").glyph('\u{E721}').hint("Alt+Space"));
        items.push(Item::new(RUN, "Run").glyph('\u{E756}').hint("Win+R"));
        match menu::show_beside(items, anchor, self.edge()) {
            Some(FILES) => self.launch(self.files()),
            Some(RUN) => self.send(Request::ToggleLauncher(LauncherPage::Run)),
            Some(SEARCH) => self.send(Request::ToggleLauncher(LauncherPage::Search)),
            Some(TASKS) => self.launch(shell::task_manager()),
            Some(index) => self.launch(TOOLS[index as usize - 1].2.to_owned()),
            None => {}
        }
    }

    fn bar_menu(&self, hwnd: HWND, anchor: POINT) {
        const TASKS: u32 = 1;
        const FULL: u32 = 2;
        const FLOATING: u32 = 3;
        const LOAD: u32 = 4;
        const SEARCH: u32 = 5;
        const SECONDS: u32 = 6;
        const EDIT: u32 = 7;
        const RELOAD: u32 = 8;
        const DESKTOP: u32 = 9;
        const LEAVE: u32 = 10;
        const WIDGETS: u32 = 11;
        const SWITCH: u32 = 12;
        const SPACES: u32 = 13;
        const FEATURES: u32 = 14;
        const EDGES: u32 = 20;
        const SPACE: u32 = 100;
        let bar = self.config.borrow().bar.clone();
        let floating = bar.style == BarStyle::Floating;
        let mut spaces: Vec<Item> =
            self.spaces.names().into_iter().map(|(id, name)| Item::new(SPACE + id, name)).collect();
        if !spaces.is_empty() {
            spaces.push(Item::separator());
        }
        spaces.push(Item::new(SPACES, "Save and change...").hint("Win+Y"));
        let items = vec![
            Item::new(TASKS, "Task Manager").glyph('\u{E9D9}').hint("Win+Esc"),
            Item::new(DESKTOP, "Show desktop").glyph('\u{E8FC}'),
            Item::submenu("Spaces", spaces).glyph('\u{F246}').enabled(bar.spaces),
            Item::separator(),
            Item::submenu(
                "Style",
                vec![
                    Item::new(FULL, "Full width").checked(!floating),
                    Item::new(FLOATING, "Floating").checked(floating),
                ],
            )
            .glyph('\u{E790}'),
            Item::submenu(
                "Position",
                ["Bottom", "Top", "Left", "Right"]
                    .into_iter()
                    .zip(EDGES..)
                    .zip(Edge::ALL)
                    .map(|((name, id), edge)| Item::new(id, name).checked(edge == bar.edge))
                    .collect(),
            )
            .glyph('\u{E8AB}'),
            Item::new(SEARCH, "Search button").checked(bar.show_search),
            Item::new(WIDGETS, "Widgets").checked(bar.show_widgets),
            Item::new(LOAD, "Processor and memory").checked(bar.telemetry),
            Item::new(SECONDS, "Seconds in the clock").checked(bar.show_seconds),
            Item::separator(),
            Item::new(EDIT, "Taskbar settings").glyph('\u{E713}'),
            Item::new(FEATURES, "All WinnyRust settings").glyph('\u{E777}'),
            Item::new(RELOAD, "Reload settings").glyph('\u{E72C}'),
            Item::separator(),
            // Beside explorer.exe this only makes sense as the way back.
            Item::new(
                SWITCH,
                if shell::is_borrowed() {
                    "Back to rs-shell"
                } else {
                    "Windows Explorer for a while"
                },
            )
            .glyph('\u{E7A7}')
            .enabled(self.mode == RunMode::Shell || shell::is_borrowed()),
            Item::submenu(
                "Leave rs-shell",
                vec![Item::new(LEAVE, "Return to Windows Explorer").glyph('\u{E7A7}').danger()],
            )
            .glyph('\u{E7E8}'),
        ];
        let choice = menu::show_beside(items, anchor, self.edge());
        let saved = match choice {
            Some(TASKS) => return self.launch(shell::task_manager()),
            Some(DESKTOP) => return self.show_desktop(),
            Some(SPACES) => return self.open_flyout(Panel::Spaces, anchor),
            Some(id) if id > SPACE => return self.open_space(hwnd, id - SPACE),
            Some(EDIT) => return self.launch("ms-settings:taskbar".into()),
            Some(FEATURES) => return self.launch("ms-settings:winnyrust".into()),
            Some(RELOAD) => return self.reload(hwnd),
            Some(SWITCH) => return self.launch(shell::SWITCH.into()),
            Some(LEAVE) => return self.send(Request::Panic(PanicReason::UserRequest)),
            Some(FULL) => config::set("bar", "style", BarStyle::Full.as_str()),
            Some(FLOATING) => config::set("bar", "style", BarStyle::Floating.as_str()),
            Some(LOAD) => config::set("bar", "telemetry", !bar.telemetry),
            Some(SEARCH) => config::set("bar", "show_search", !bar.show_search),
            Some(WIDGETS) => config::set("bar", "show_widgets", !bar.show_widgets),
            Some(SECONDS) => config::set("bar", "show_seconds", !bar.show_seconds),
            Some(id) => match id.checked_sub(EDGES).and_then(|at| Edge::ALL.get(at as usize)) {
                Some(edge) => config::set("bar", "edge", edge.as_str()),
                None => return,
            },
            None => return,
        };
        match saved {
            Ok(()) => self.reload(hwnd),
            Err(error) => tracing::warn!(%error, "could not save the setting"),
        }
    }

    fn show_desktop(&self) {
        actions::show_desktop(&self.windows.borrow(), &mut self.minimized.borrow_mut());
    }

    fn shortcut(&self, hwnd: HWND, shortcut: Shortcut) {
        match shortcut {
            Shortcut::Files => self.launch(self.files()),
            Shortcut::Tasks => self.launch(shell::task_manager()),
            Shortcut::Run => {
                actions::share_foreground_right();
                self.send(Request::ToggleLauncher(LauncherPage::Run));
            }
            Shortcut::Search => {
                actions::share_foreground_right();
                self.send(Request::ToggleLauncher(LauncherPage::Search));
            }
            Shortcut::ShowDesktop => self.show_desktop(),
            Shortcut::Panel(panel) => {
                if let Some(anchor) = self.anchor_of(panel) {
                    self.open_flyout(panel, anchor);
                }
            }
            Shortcut::OnlyThis => actions::only_this(&self.windows.borrow()),
            Shortcut::NextMonitor => actions::active_to_next_monitor(),
            Shortcut::Launch(what) => self.launch(what.to_owned()),
            Shortcut::Snip => self.start_snip(hwnd),
            Shortcut::Orbit => {
                let orbit = self.config.borrow().orbit.clone();
                if orbit.enabled && orbit.shortcut {
                    self.open_orbit(false);
                }
            }
            Shortcut::Screenshot => match snip::whole_screen() {
                Ok(image) => self.keep_picture(hwnd, image),
                Err(error) => tracing::warn!(%error, "could not take a picture of the screen"),
            },
            Shortcut::NewDesktop => self.new_desktop(hwnd),
            Shortcut::CloseDesktop => {
                let current = self.desktops.borrow().current();
                self.close_desktop(hwnd, current);
            }
            Shortcut::Desktop(step) => {
                let to = self.desktops.borrow().current().checked_add_signed(step);
                if let Some(to) = to {
                    self.go_to_desktop(hwnd, to);
                }
            }
            Shortcut::PowerMenu => {
                let anchor = self.pointer_anchor();
                self.start_menu(anchor);
            }
            Shortcut::Snap(to) => actions::snap(to),
            Shortcut::Switch(how) => self.switch_windows(hwnd, how),
            Shortcut::Program(index) => {
                let bars = self.bars();
                let Some(bar) = bars.first() else { return };
                if let Some(slot) = bar.slot_at(index) {
                    let command = match slot.windows.as_slice() {
                        // Again and again: through all windows of the program.
                        [first, .., last] if first.active || last.active => {
                            let next = slot.windows.iter().position(|window| window.active);
                            let next = next.map_or(0, |at| (at + 1) % slot.windows.len());
                            return actions::bring_to_front(slot.windows[next].hwnd);
                        }
                        [first, _, ..] => return actions::bring_to_front(first.hwnd),
                        _ => Command::Open(slot),
                    };
                    self.run_command(hwnd, command);
                }
            }
        }
    }

    fn switch_windows(&self, hwnd: HWND, how: Switch) {
        let step = |at: usize, count: usize| match how {
            Switch::Previous => (at + count - 1) % count,
            _ => (at + 1) % count,
        };
        if let Some(switching) = &mut *self.switching.borrow_mut() {
            let now = switching.window.as_ref().map_or(switching.chosen, Switcher::chosen);
            switching.chosen = step(now, switching.entries.len().max(1));
            if let Some(window) = &switching.window {
                window.choose(switching.chosen);
            }
            return;
        }
        // Windows keeps them in the order of their last use.
        let windows = windows_list::snapshot(&[]);
        // The overview also shows the desktops.
        if windows.is_empty() && how != Switch::Stay {
            return;
        }
        self.close_preview();
        self.close_flyout();
        let apps = self.apps.borrow();
        let icon = |window: &WindowInfo| {
            let (_, app) = apps.get(&(window.hwnd.0 as isize))?;
            app.as_ref()?.icon.clone()
        };
        let entries: Vec<switcher::Entry> = windows
            .iter()
            .map(|window| switcher::Entry {
                hwnd: window.hwnd,
                title: window.title.clone(),
                icon: icon(window),
            })
            .collect();
        drop(apps);
        let first = entries.first().map(|entry| entry.hwnd);
        let front = Foreground::query().is_some_and(|front| Some(front.hwnd) == first);
        // From the desktop the first one is what the user was doing last.
        let chosen = match how {
            Switch::Previous => entries.len() - 1,
            _ => usize::from(front) % entries.len().max(1),
        };
        let held = how != Switch::Stay;
        let switching = Switching { entries, chosen, since: Instant::now(), held, window: None };
        self.switching.replace(Some(switching));
        if held {
            set_timer(hwnd, SWITCH_TIMER, SWITCH_INTERVAL);
        } else {
            self.show_switcher(hwnd);
        }
    }

    fn show_switcher(&self, hwnd: HWND) {
        let (entries, chosen, held) = match &*self.switching.borrow() {
            Some(switching) if switching.window.is_none() => {
                (switching.entries.clone(), switching.chosen, switching.held)
            }
            _ => return,
        };
        // On the screen where the user is working.
        let monitor = Foreground::query()
            .and_then(|front| front.monitor())
            .or_else(|| monitors::all().into_iter().next());
        let Some(monitor) = monitor else { return };
        // Nothing is borrowed: taking the focus sends messages.
        let desktops = {
            let desktops = self.desktops.borrow();
            (!held).then(|| (desktops.current(), desktops.count()))
        };
        match Switcher::show(hwnd, WM_APP_SWITCH, entries, chosen, desktops, &monitor) {
            Ok(window) => {
                if let Some(switching) = &mut *self.switching.borrow_mut() {
                    window.choose(switching.chosen);
                    switching.window = Some(window);
                }
            }
            Err(error) => tracing::error!(%error, "no window switcher"),
        }
    }

    /// Looks again and again whether Alt is still held.
    fn follow_alt(&self, hwnd: HWND) {
        let (held, waiting) = match &*self.switching.borrow() {
            Some(switching) => (
                switching.held,
                switching.window.is_none() && switching.since.elapsed() >= SWITCH_PATIENCE,
            ),
            None => (false, false),
        };
        if !held {
            stop_timer(hwnd, SWITCH_TIMER);
        } else if !switcher::alt_is_down() {
            let target = self.switching.borrow().as_ref().map(|switching| {
                let chosen = switching.window.as_ref().map(Switcher::chosen);
                switching.entries[chosen.unwrap_or(switching.chosen)].hwnd
            });
            self.finish_switching(hwnd, target);
        } else if waiting {
            self.show_switcher(hwnd);
        }
    }

    /// The user has decided inside the switcher.
    fn end_switching(&self, hwnd: HWND) {
        let outcome = {
            let switching = self.switching.borrow();
            let window = switching.as_ref().and_then(|switching| switching.window.as_ref());
            window.and_then(Switcher::take_outcome)
        };
        match outcome {
            Some(switcher::Outcome::Activate(window)) => self.finish_switching(hwnd, Some(window)),
            Some(switcher::Outcome::Cancel) => self.finish_switching(hwnd, None),
            Some(switcher::Outcome::Desktop(index)) => {
                self.finish_switching(hwnd, None);
                if index < self.desktops.borrow().count() {
                    self.go_to_desktop(hwnd, index);
                } else {
                    self.new_desktop(hwnd);
                }
            }
            Some(switcher::Outcome::CloseDesktop(index)) => {
                self.finish_switching(hwnd, None);
                self.close_desktop(hwnd, index);
            }
            Some(switcher::Outcome::Close(window)) => {
                self.finish_switching(hwnd, None);
                if let Err(error) = actions::close(window) {
                    tracing::warn!(%error, "could not close the window");
                }
            }
            None => {}
        }
    }

    fn finish_switching(&self, hwnd: HWND, target: Option<HWND>) {
        stop_timer(hwnd, SWITCH_TIMER);
        let Some(switching) = self.switching.take() else { return };
        if let Some(target) = target {
            actions::bring_to_front(target);
        }
        if let Some(window) = switching.window {
            window.close();
        }
    }

    /// Hides or restores explorer's taskbar and starts or stops our tray to match.
    fn claim_taskbar(&self, hwnd: HWND) {
        let replaces = self.replaces_taskbar();
        if replaces {
            // Before our own tray exists or behind its back: explorer has to answer this.
            if let Err(error) = with_explorer_tray(taskbar::hide) {
                tracing::error!(%error, "could not hide the Windows taskbar");
            }
        } else if self.mode == RunMode::DryRun {
            self.release_taskbar();
        }
        if (replaces || self.mode == RunMode::Shell) && self.tray.borrow().is_none() {
            match Tray::create(hwnd, WM_APP_TRAY) {
                Ok(tray) => {
                    let tray = Rc::new(tray);
                    self.tray.replace(Some(Rc::clone(&tray)));
                    // Our own windows get this broadcast before the call returns.
                    self.announcing.set(true);
                    tray.announce();
                    self.announcing.set(false);
                }
                Err(error) => tracing::error!(%error, "no tray icons"),
            }
        }
    }

    fn release_taskbar(&self) {
        // First our window, so that explorer's is the one that answers.
        self.tray.replace(None);
        match taskbar::restore() {
            Ok(true) => tracing::info!("the Windows taskbar is back"),
            Ok(false) => {}
            Err(error) => tracing::error!(%error, "could not restore the Windows taskbar"),
        }
    }

    fn update_fullscreen(&self, hwnd: HWND) {
        let foreground = Foreground::query();
        let mut returned = false;
        for bar in self.bars() {
            let before = bar.yielded_to.get();
            // A game may have changed the resolution, and the bar waits with that.
            let monitor = monitors::Monitor::query(bar.monitor.handle).unwrap_or(bar.monitor);
            let mut now = fullscreen::find(&monitor, foreground.as_ref(), before);
            if before.is_none()
                && let Some(window) = now
                && window != self.last_game.get()
            {
                let since = match bar.yield_candidate.get() {
                    Some((candidate, since)) if candidate == window => since,
                    _ => Instant::now(),
                };
                if since.elapsed() < FULLSCREEN_DELAY {
                    bar.yield_candidate.set(Some((window, since)));
                    set_timer(hwnd, FULLSCREEN_TIMER, FULLSCREEN_DELAY.as_millis() as u32 + 5);
                    now = None;
                }
            } else {
                bar.yield_candidate.set(None);
            }
            bar.yielded_to.set(now);
            match (before, now) {
                (None, Some(window)) => {
                    self.last_game.set(window);
                    let class = windows_list::class_name(window);
                    tracing::info!(?window, class, "yielding to a fullscreen window");
                    self.close_preview();
                    bar.hide();
                }
                (Some(_), None) => {
                    tracing::info!("fullscreen ended");
                    bar.show();
                    returned = true;
                }
                _ => {}
            }
        }
        if returned {
            self.tick(hwnd); // the clock stood still
            set_timer(hwnd, DISPLAY_TIMER, AFTER_GAME_DELAY);
        }
    }

    fn center_switcher(&self) {
        let switching = self.switching.borrow();
        let Some(window) = switching.as_ref().and_then(|switching| switching.window.as_ref())
        else {
            return;
        };
        // SAFETY: our own live window.
        let screen = unsafe { MonitorFromWindow(window.hwnd(), MONITOR_DEFAULTTONEAREST) };
        if let Some(monitor) = monitors::Monitor::query(screen) {
            window.center(&monitor);
        }
    }

    /// Games in exclusive fullscreen report a change of the screen every time they come and go,
    /// mostly without any. New bars would then flash over the game and take it out of fullscreen.
    fn check_screens(&self, hwnd: HWND) {
        let now = monitors::all();
        let bars = self.bars();
        let fits = {
            let before = self.screens.borrow();
            let is_same = |(old, new): (&monitors::Monitor, &monitors::Monitor)| {
                // Below a game nobody sees the bar. When the game goes, this is asked again.
                let waits = |bar: &Rc<Bar>| {
                    bar.monitor.handle == new.handle && bar.yielded_to.get().is_some()
                };
                old.is_same_screen(new) || (old.handle == new.handle && bars.iter().any(waits))
            };
            before.len() == now.len() && before.iter().zip(&now).all(is_same)
        };
        if !fits {
            return self.rebuild(hwnd);
        }
        let renewed =
            bars.iter().filter(|bar| bar.yielded_to.get().is_none() && bar.renew_space()).count();
        if renewed > 0 {
            tracing::info!("the work area was lost");
            actions::refit_maximized(&self.windows.borrow());
        }
    }

    fn tick(&self, hwnd: HWND) {
        if self.bars.borrow().iter().all(|bar| bar.yielded_to.get().is_some()) {
            // Nobody can see the clock: no wakeups at all while a game runs.
            stop_timer(hwnd, CLOCK_TIMER);
            stop_timer(hwnd, LANGUAGE_TIMER);
            stop_timer(hwnd, LOAD_TIMER);
            return;
        }
        self.apply_colors();
        let turn = slideshow::turn(&self.config.borrow().desktop);
        if self.turn.replace(turn) != turn && self.config.borrow().desktop.slideshow.is_some() {
            // Another wallpaper shines through the glass.
            apply_look(&self.config.borrow(), self.mode);
            set_timer(hwnd, REBUILD_TIMER, REBUILD_DELAY);
        }
        let clock = clock::now(self.config.borrow().bar.show_seconds);
        self.clock.replace((clock.time, clock.date));
        set_timer(hwnd, CLOCK_TIMER, clock.next_change);
        if self.config.borrow().bar.telemetry {
            if self.load.get().is_none() {
                self.load.set(Some(self.telemetry.read()));
            }
            set_timer(hwnd, LOAD_TIMER, LOAD_INTERVAL);
        } else {
            self.load.set(None);
            stop_timer(hwnd, LOAD_TIMER);
        }
        if self.status.borrow().language.is_some() {
            set_timer(hwnd, LANGUAGE_TIMER, LANGUAGE_INTERVAL);
        }
        self.update_views();
    }

    fn rebuild(&self, hwnd: HWND) {
        if self.quitting.get() {
            return;
        }
        self.close_preview();
        self.close_flyout();
        stop_timer(hwnd, DISPLAY_TIMER);
        let games: Vec<_> = self
            .bars()
            .iter()
            .filter_map(|bar| Some((bar.monitor.handle, bar.yielded_to.get()?)))
            .collect();
        self.remove_bars();
        let config = self.config.borrow().bar.clone();
        let clock = clock::now(config.show_seconds);
        self.clock.replace((clock.time, clock.date));
        self.centered.set(taskbar_is_centered());
        self.claim_taskbar(hwnd);
        let active = actions::active_window();
        let foreground = Foreground::query();
        let screens = monitors::all();
        self.screens.replace(screens.clone());
        for monitor in screens {
            if !config.all_monitors && !monitor.primary {
                continue;
            }
            let known = games.iter().find(|(screen, _)| *screen == monitor.handle);
            let known = known.map(|(_, game)| *game);
            let game = fullscreen::find(&monitor, foreground.as_ref(), known)
                .filter(|&window| known == Some(window) || window == self.last_game.get());
            let model = self.model_for(&monitor, active);
            let announce = |reservation| self.send(Request::Reserve(reservation));
            let created = Bar::create(
                hwnd,
                self.mode,
                monitor,
                config.edge,
                config.style,
                config.height,
                config.autohide,
                model,
                game,
                announce,
            );
            match created {
                Ok(bar) => {
                    tracing::info!(rect = ?monitor.rect, dpi = monitor.dpi, "bar created");
                    if let Some(tray) = self.tray()
                        && self.bars.borrow().is_empty()
                    {
                        tray.set_area(bar.rect());
                    }
                    self.bars.borrow_mut().push(Rc::new(bar));
                }
                Err(error) => tracing::error!("could not create a bar: {error:#}"),
            }
        }
        if self.mode == RunMode::Shell {
            actions::refit_maximized(&self.windows.borrow());
        }
        self.update_fullscreen(hwnd);
        self.tick(hwnd);
        if config.autohide {
            set_timer(hwnd, HIDE_TIMER, 12 * HIDE_INTERVAL);
        }
        set_timer(hwnd, SETTLE_TIMER, SETTLE_DELAY);
        // New bars leave a lot behind that is not needed again.
        set_timer(hwnd, TRIM_TIMER, TRIM_DELAY);
    }

    fn remove_bars(&self) {
        for bar in self.bars.take() {
            let reservation = bar.reservation();
            bar.retire();
            drop(bar);
            self.send(Request::Release(reservation));
        }
    }

    fn run_commands(&self, hwnd: HWND) {
        for command in self.bars().iter().flat_map(|bar| bar.take_commands()) {
            match command {
                Command::Hover(_) | Command::Reveal | Command::Raise(_) => {}
                Command::VolumeStep(_) | Command::Mute => {}
                _ => {
                    self.tooltip.hide();
                    stop_timer(hwnd, TOOLTIP_TIMER);
                    if !matches!(command, Command::Toggle(..)) {
                        self.close_flyout();
                    }
                }
            }
            self.run_command(hwnd, command);
        }
    }

    fn run_command(&self, hwnd: HWND, command: Command) {
        match command {
            Command::Open(slot) => match slot.windows.as_slice() {
                [] => self.launch(slot.launch),
                [window] => {
                    self.close_preview();
                    actions::toggle(window.hwnd);
                }
                _ => {
                    let anchor = self.hover.borrow().as_ref().map(|hover| hover.anchor);
                    let anchor = anchor.unwrap_or_else(|| self.pointer_anchor());
                    self.show_preview(hwnd, &slot.key, anchor);
                }
            },
            Command::Menu(slot, anchor) => {
                self.close_preview();
                self.slot_menu(&slot, anchor);
            }
            Command::Launch(what) => self.launch(what),
            Command::Reorder(from, to) => self.reorder(&from, &to),
            Command::Launcher(page) => {
                self.close_preview();
                // boot passes this right on to the launcher.
                actions::share_foreground_right();
                self.send(Request::ToggleLauncher(page));
            }
            Command::Widgets => {
                self.close_preview();
                actions::share_foreground_right();
                self.launch(shell::WIDGETS.into());
            }
            Command::StartMenu(anchor) => {
                self.close_preview();
                self.start_menu(anchor);
            }
            Command::BarMenu(anchor) => {
                self.close_preview();
                self.bar_menu(hwnd, anchor);
            }
            Command::Tray(id, click) => {
                if let Some(tray) = self.tray() {
                    tray.click(id, click);
                }
            }
            Command::HideTray(program) => self.show_tray_icon(&program, false),
            Command::Toggle(panel, anchor) => self.open_flyout(panel, anchor),
            Command::VolumeStep(notches) => {
                if let Some(audio) = &self.audio {
                    audio.step(notches);
                }
            }
            Command::Mute => {
                if let Some(audio) = &self.audio {
                    audio.toggle_mute();
                }
            }
            Command::Language => {
                status::next_language(self.last_window.get());
                // Shown as soon as the program has done it.
                set_timer(hwnd, LANGUAGE_TIMER, LANGUAGE_INTERVAL / 5);
            }
            Command::ShowDesktop => self.show_desktop(),
            Command::Overview => self.switch_windows(hwnd, Switch::Stay),
            Command::Reveal => self.reveal(hwnd),
            Command::Raise(slot) => {
                let active = slot.windows.iter().any(|window| window.active);
                if let Some(window) = slot.windows.last().filter(|_| !active) {
                    actions::raise(window.hwnd);
                }
            }
            Command::OpenWith(slot, files) => {
                self.worker.request(Job::Open(slot.launch, dragover::arguments(&files)));
            }
            Command::Pin(files) => {
                let mut paths = self.pinned_paths();
                paths.extend(
                    files.into_iter().filter(|file| !paths.contains(file)).collect::<Vec<_>>(),
                );
                self.save_pins(paths);
            }
            Command::Hover(hover) => self.on_hover(hwnd, hover),
        }
    }

    fn launch(&self, what: String) {
        if !what.is_empty() {
            self.worker.request(Job::Launch(what));
        }
    }

    fn drain_inbox(&self, hwnd: HWND) {
        while let Ok(event) = self.inbox.try_recv() {
            match event {
                ClientEvent::Event(Event::Ping) => self.send(Request::Pong),
                ClientEvent::Event(Event::ConfigChanged) => self.reload(hwnd),
                ClientEvent::Event(Event::Quit) => self.quit(),
                ClientEvent::Event(Event::Rejected(reason)) => {
                    tracing::error!(?reason, "rejected by rs-shell-boot");
                    self.quit();
                }
                ClientEvent::Event(Event::LauncherOpen(open)) => {
                    self.launcher_open.set(open);
                    if open.is_some() && self.config.borrow().bar.autohide {
                        self.reveal(hwnd);
                    }
                    self.update_views();
                }
                ClientEvent::Event(Event::Pin(path)) => {
                    let mut paths = self.pinned_paths();
                    if !paths.contains(&path) {
                        paths.push(path);
                        self.save_pins(paths);
                    }
                }
                ClientEvent::Event(Event::Welcome { .. } | Event::Ack | Event::Status { .. }) => {}
                ClientEvent::Disconnected => {
                    tracing::warn!("rs-shell-boot is gone");
                    self.quit();
                }
            }
        }
    }

    fn reload(&self, hwnd: HWND) {
        match Config::load() {
            Ok(config) => {
                tracing::info!(?config, "configuration reloaded");
                apply_look(&config, self.mode);
                let cleared = focus::clipboard_cleared();
                if self.cleared.replace(cleared) != cleared || !clips::is_enabled() {
                    self.clips.forget();
                }
                let old = self.config.replace(config.clone());
                if old.ui != config.ui {
                    theme::announce();
                }
                self.request_pins();
                self.watch_idle(hwnd);
                // Everything else can change without new windows.
                let shape = |config: &Config| {
                    let bar = &config.bar;
                    let taskbar = bar.replace_windows_taskbar;
                    let look = config.desktop.clone();
                    (bar.edge, bar.style, bar.height, bar.all_monitors, bar.autohide, taskbar, look)
                };
                // Of Windows, not in our own file.
                self.centered.set(taskbar_is_centered());
                if shape(&old) == shape(&config) {
                    self.tick(hwnd);
                } else {
                    self.rebuild(hwnd);
                }
            }
            Err(error) => tracing::error!(%error, "keeping the previous configuration"),
        }
    }

    fn quit(&self) {
        if self.quitting.replace(true) {
            return;
        }
        self.hooks.replace(None);
        self.close_preview();
        self.close_flyout();
        self.tooltip.hide();
        drop(self.toasts.take());
        drop(self.snip.take());
        self.colors.apply(&ScreenConfig::default(), 0);
        if let Err(error) = rs_ipc::desktops::restore() {
            tracing::error!(%error, "could not show the windows of other desktops");
        }
        self.remove_bars();
        self.release_taskbar();
        // SAFETY: no pointers are passed.
        unsafe { PostQuitMessage(0) };
    }

    fn send(&self, request: Request) {
        if let Err(error) = self.ipc.send(request) {
            tracing::warn!(%error, "could not reach rs-shell-boot");
        }
    }
}

fn save(section: &str, key: &str, on: bool) {
    if let Err(error) = config::set(section, key, on) {
        tracing::warn!(%error, section, key, "could not save the setting");
    }
}

/// From rs-shell itself, now.
fn own_notice(title: &str, text: &str) -> Notice {
    Notice {
        id: 0,
        sender: notices::OWN.into(),
        app: notices::OWN.into(),
        icon: None,
        title: title.to_owned(),
        text: text.to_owned(),
        time: clock::now(false).time,
        open: Open::Nothing,
        ring: Ring::default(),
    }
}

/// Pinned programs first, then the others in the order they were opened.
fn build_slots<'a>(
    pins: &[Pin],
    windows: impl Iterator<Item = &'a WindowInfo>,
    apps: &HashMap<isize, (u8, Option<AppInfo>)>,
    attention: &HashSet<isize>,
    active: HWND,
    mark: impl Fn(HWND) -> Option<Mark>,
) -> Vec<Slot> {
    let mut slots: Vec<(String, Slot)> = pins
        .iter()
        .map(|pin| {
            let slot = Slot {
                key: pin.app.key.clone(),
                name: pin.name.clone(),
                launch: pin.app.launch.clone(),
                icon: pin.app.icon.clone(),
                pinned: true,
                windows: Vec::new(),
                attention: false,
                progress: None,
                badge: None,
            };
            (pin.app.key.clone(), slot)
        })
        .collect();
    for window in windows {
        let hwnd = window.hwnd.0 as isize;
        // A window without an answer yet appears a few milliseconds later.
        let Some((_, Some(app))) = apps.get(&hwnd) else { continue };
        let index = slots.iter().position(|(key, _)| *key == app.key).unwrap_or_else(|| {
            let file = app.launch.rsplit('\\').next().unwrap_or_default();
            let name = file.strip_suffix(".exe").unwrap_or(file).to_owned();
            let slot = Slot {
                key: app.key.clone(),
                name,
                launch: app.launch.clone(),
                icon: app.icon.clone(),
                pinned: false,
                windows: Vec::new(),
                attention: false,
                progress: None,
                badge: None,
            };
            slots.push((app.key.clone(), slot));
            slots.len() - 1
        });
        let slot = &mut slots[index].1;
        slot.attention |= attention.contains(&hwnd);
        if let Some(mark) = mark(window.hwnd) {
            slot.progress = slot.progress.or(mark.progress());
            slot.badge = slot.badge.take().or(mark.badge);
        }
        slot.windows.push(SlotWindow {
            hwnd: window.hwnd,
            title: window.title.clone(),
            active: window.hwnd == active && !window.minimized,
        });
    }
    slots.into_iter().map(|(_, slot)| slot).collect()
}

/// The user's own Windows setting; centered is the default of Windows 11.
fn taskbar_is_centered() -> bool {
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: pointer and size describe `value`, which keeps the default on failure.
    unsafe {
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            w!("TaskbarAl"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        );
    }
    value != 0
}

/// Starts the timer, or restarts it if it is running.
fn set_timer(hwnd: HWND, id: usize, milliseconds: u32) {
    // SAFETY: `hwnd` is our live window and no callback is passed.
    if unsafe { SetTimer(Some(hwnd), id, milliseconds, None) } == 0 {
        tracing::error!(id, "SetTimer failed");
    }
}

fn stop_timer(hwnd: HWND, id: usize) {
    // SAFETY: `hwnd` is our live window. Fails harmlessly if the timer is not running.
    let _ = unsafe { KillTimer(Some(hwnd), id) };
}

/// Gives memory that only starting up needed back to Windows. What is still in use returns page
/// by page, without reading the disk.
fn trim_working_set() {
    // SAFETY: the pseudo-handle is always valid; the two maximum values mean "trim".
    let trimmed = unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
    if let Err(error) = trimmed {
        tracing::debug!(%error, "could not trim the working set");
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Gdi::HMONITOR;

    use super::*;

    #[test]
    fn windows_of_one_program_share_a_button() {
        let app =
            |key: &str| AppInfo { key: key.to_lowercase(), launch: key.to_owned(), icon: None };
        let window = |id: usize| WindowInfo {
            hwnd: HWND(id as *mut _),
            title: format!("window {id}"),
            minimized: false,
            monitor: HMONITOR::default(),
        };
        let pins = ["Browser", "Files"].map(|name| Pin {
            path: name.into(),
            name: name.into(),
            app: app(&format!(r"C:\{name}.exe")),
        });
        let windows = [window(1), window(2), window(3), window(4)];
        let apps = HashMap::from([
            (1, (1, Some(app(r"C:\game.exe")))),
            (2, (1, Some(app(r"C:\BROWSER.exe")))),
            (3, (1, Some(app(r"C:\Browser.exe")))),
            (4, (1, None)),
        ]);
        let slots = build_slots(
            &pins,
            windows.iter(),
            &apps,
            &HashSet::from([1]),
            HWND(3 as *mut _),
            |_| None,
        );

        let summary: Vec<(&str, usize)> =
            slots.iter().map(|slot| (slot.name.as_str(), slot.windows.len())).collect();
        assert_eq!(summary, [("Browser", 2), ("Files", 0), ("game", 1)]);
        assert!(slots[0].windows[1].active && slots[2].attention && !slots[0].attention);
    }
}
