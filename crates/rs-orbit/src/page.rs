//! The page itself: a window over the whole screen, the way the eye flies, and how often it is drawn.
//!
//! Nothing runs without a reason. While something moves there is a frame for every refresh of the
//! screen or every second or third one, whatever the processor can do without effort. When nobody
//! has touched the computer for a while the picture comes to rest and is drawn once in a second. When
//! the screen is off, nothing is drawn at all.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

use rs_ipc::config::{Config, OrbitConfig, StartView};
use rs_ui::{
    emoji,
    geometry::Color,
    image::Image,
    monitor::{Screen, cursor},
    shell,
    surface::Surface,
    window::{Window, WindowHandler, WindowOptions},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{
                DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetDC,
                HDC, HMONITOR, ReleaseDC, ValidateRect,
            },
        },
        System::{
            DataExchange::COPYDATASTRUCT,
            Power::{
                GetSystemPowerStatus, HPOWERNOTIFY, POWERBROADCAST_SETTING,
                RegisterPowerSettingNotification, SYSTEM_POWER_STATUS,
                UnregisterPowerSettingNotification,
            },
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
            Shutdown::LockWorkStation,
            SystemServices::GUID_CONSOLE_DISPLAY_STATE,
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetLastInputInfo, LASTINPUTINFO, ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY,
                VK_0, VK_9, VK_BACK, VK_E, VK_ESCAPE, VK_HOME, VK_LEFT, VK_M, VK_RIGHT, VK_S,
                VK_SPACE,
            },
            WindowsAndMessaging::{
                DEVICE_NOTIFY_WINDOW_HANDLE, DispatchMessageW, FindWindowW, GetForegroundWindow,
                HWND_BROADCAST, IDC_ARROW, IDC_HAND, LWA_ALPHA, LoadCursorW, MSG,
                MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PBT_POWERSETTINGCHANGE,
                PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT, RegisterWindowMessageW,
                SW_SHOWNOACTIVATE, SetCursor, SetForegroundWindow, SetLayeredWindowAttributes,
                ShowWindow, TranslateMessage, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CLOSE,
                WM_COPYDATA, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
                WM_MOUSEWHEEL, WM_PAINT, WM_POWERBROADCAST, WM_QUIT, WM_RBUTTONUP, WM_SETCURSOR,
                WM_SYSKEYDOWN, WM_WTSSESSION_CHANGE, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
            },
        },
    },
    core::{BOOL, w},
};

use crate::{
    bodies::{self, BODIES, Course, EARTH, MOON, SATURN, SUN, URANUS},
    clock::{self, Home},
    draw::Eye,
    face::{Act, Card, Face, Show},
    globe::{self, Globe, Look},
    maps::{self, Detail},
    math::{Axes, V3, mix, smooth, v3},
    net::{self, News, Weather},
    scene::{self, Maps, Moment, Path, Shot, Sight, Target, World},
    sky::{self, Satellite},
    station::Station,
};

pub const CLASS: &str = "rs-orbit";
const WM_APP_NEWS: u32 = WM_APP + 1;
/// The taskbar sends the icons of those who have written with this number.
const ICONS: usize = 0x5253_4F31;

/// The picture swings slowly to both sides: by how much, and how fast.
const SWING: f32 = 0.17;
const SWING_SPEED: f32 = std::f32::consts::TAU / 140.0;
/// One flight takes this long.
const FLIGHT: f32 = 1.9;
const FADE: f32 = 0.35;
/// Buttons and pointer go away when nobody uses them.
const QUIET: Duration = Duration::from_secs(5);
/// With a battery or few processors, the picture comes to rest.
const REST: Duration = Duration::from_secs(90);
/// Others draw fewer frames from then on.
const LONG: Duration = Duration::from_secs(120);
/// How fast it still moves then.
const TEMPO: f32 = 0.42;

#[derive(Debug)]
enum Event {
    Move(f32, f32),
    Down(f32, f32),
    Up(f32, f32),
    Back,
    Wheel(f32),
    Key(VIRTUAL_KEY),
    Icons(Vec<Image>),
    Screen(bool),
    Locked(bool),
    Left,
    News,
    Close,
}

/// Only collects what happens. The loop deals with it between two frames.
#[derive(Default)]
struct Ears {
    events: RefCell<Vec<Event>>,
    /// 0: none, 1: arrow, 2: hand.
    pointer: Cell<u8>,
}

impl Ears {
    fn hear(&self, event: Event) -> Option<LRESULT> {
        self.events.borrow_mut().push(event);
        Some(LRESULT(0))
    }

    fn show_pointer(&self) {
        // SAFETY: system cursors need no cleanup.
        unsafe {
            let shape = match self.pointer.get() {
                0 => None,
                1 => LoadCursorW(None, IDC_ARROW).ok(),
                _ => LoadCursorW(None, IDC_HAND).ok(),
            };
            SetCursor(shape);
        }
    }
}

fn position(l: LPARAM) -> (f32, f32) {
    (f32::from(l.0 as i16), f32::from((l.0 >> 16) as i16))
}

impl WindowHandler for Ears {
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let (x, y) = position(l);
        match msg {
            WM_MOUSEMOVE => self.hear(Event::Move(x, y)),
            WM_LBUTTONDOWN => {
                // SAFETY: our own live window.
                unsafe { SetCapture(hwnd) };
                self.hear(Event::Down(x, y))
            }
            WM_LBUTTONUP => {
                // SAFETY: no arguments.
                let _ = unsafe { ReleaseCapture() };
                self.hear(Event::Up(x, y))
            }
            WM_RBUTTONUP => self.hear(Event::Back),
            WM_MOUSEWHEEL => self.hear(Event::Wheel(f32::from((w.0 >> 16) as i16) / 120.0)),
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                self.events.borrow_mut().push(Event::Key(VIRTUAL_KEY(w.0 as u16)));
                None
            }
            WM_SETCURSOR => {
                self.show_pointer();
                Some(LRESULT(1))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_PAINT => {
                // SAFETY: our own window. The next frame covers it anyway.
                let _ = unsafe { ValidateRect(Some(hwnd), None) };
                Some(LRESULT(0))
            }
            WM_ACTIVATE if w.0 as u32 & 0xffff == WA_INACTIVE => self.hear(Event::Left),
            WM_CLOSE => self.hear(Event::Close),
            WM_APP_NEWS => self.hear(Event::News),
            WM_WTSSESSION_CHANGE if w.0 as u32 == WTS_SESSION_LOCK => {
                self.hear(Event::Locked(true))
            }
            WM_WTSSESSION_CHANGE if w.0 as u32 == WTS_SESSION_UNLOCK => {
                self.hear(Event::Locked(false))
            }
            WM_POWERBROADCAST if w.0 as u32 == PBT_POWERSETTINGCHANGE && l.0 != 0 => {
                // SAFETY: with this event `l` points to such a structure while the message lasts.
                let (kind, state) = unsafe {
                    let setting = &*(l.0 as *const POWERBROADCAST_SETTING);
                    (setting.PowerSetting, setting.Data[0])
                };
                if kind == GUID_CONSOLE_DISPLAY_STATE {
                    self.events.borrow_mut().push(Event::Screen(state != 0));
                }
                Some(LRESULT(1))
            }
            WM_COPYDATA if l.0 != 0 => {
                // SAFETY: with this message `l` points to such a structure, and Windows has copied
                // what it names into this process while the message lasts.
                let bytes = unsafe {
                    let data = &*(l.0 as *const COPYDATASTRUCT);
                    if data.dwData != ICONS || data.lpData.is_null() {
                        return Some(LRESULT(0));
                    }
                    std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize)
                };
                self.events.borrow_mut().push(Event::Icons(read_icons(bytes)));
                Some(LRESULT(1))
            }
            _ => None,
        }
    }
}

/// Each is its width, its height and its pixels.
fn read_icons(bytes: &[u8]) -> Vec<Image> {
    let words: Vec<u32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|part| u32::from_le_bytes([part[0], part[1], part[2], part[3]]))
        .collect();
    let mut icons = Vec::new();
    let mut rest = words.as_slice();
    while let [width, height, pixels @ ..] = rest {
        let (width, height) = (*width as usize, *height as usize);
        if !(1..=256).contains(&width)
            || !(1..=256).contains(&height)
            || pixels.len() < width * height
        {
            break;
        }
        let (own, more) = pixels.split_at(width * height);
        icons.push(Image::new(width, height, own.to_vec()));
        rest = more;
    }
    icons
}

struct Flight {
    from: Shot,
    began: Instant,
}

/// How the user has turned what is looked at.
#[derive(Clone, Copy)]
struct Hand {
    around: f32,
    above: f32,
    zoom: f32,
    /// Where the zoom is going.
    zoom_goal: f32,
    speed: (f32, f32),
}

type Loaded = (Target, Detail, Maps);
/// Where the button went down, where the pointer was last, and whether it has moved.
type Held = ((f32, f32), (f32, f32), bool);

const STILL: Hand = Hand { around: 0.0, above: 0.0, zoom: 1.0, zoom_goal: 1.0, speed: (0.0, 0.0) };

struct Page {
    config: OrbitConfig,
    /// It opened by itself, so that any key leaves it.
    rests: bool,
    world: World,
    face: Face,
    show: Show,
    surface: Surface,
    small: Vec<u32>,
    size: (usize, usize),
    /// Of the drawn picture, compared to the screen.
    quality: f32,
    threads: usize,
    refresh: f32,
    /// Milliseconds for a frame, lately.
    cost: f32,
    maps: Maps,
    loading: (Sender<Loaded>, Receiver<Loaded>),
    satellite: Option<Satellite>,
    home: Option<Home>,
    news: Option<Receiver<News>>,
    weather: Option<Weather>,
    target: Target,
    /// Around the whole system, the side it was first seen from.
    side: Option<V3>,
    /// The flight along the blue line, and how far it has come.
    path: Option<Path>,
    way: f32,
    /// Seconds that count for what moves by itself.
    life: f64,
    /// What was asked for last.
    asked: Option<(Target, Detail)>,
    flight: Option<Flight>,
    hand: Hand,
    /// Where the slow swing is, and how strong.
    swing: f32,
    calm: f32,
    /// How fast everything moves by itself, compared to the beginning.
    tempo: f32,
    /// Days that time is ahead, and whether it runs.
    ahead: f64,
    runs: bool,
    sights: Vec<Sight>,
    over: Option<Target>,
    pointer: Option<(f32, f32)>,
    held: Option<Held>,
    began: Instant,
    last_frame: Instant,
    last_input: Instant,
    /// It is on its way out since then.
    leaving: Option<Instant>,
    minute: u64,
    second: u64,
    is_dirty: bool,
}

fn screens() -> Vec<RECT> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, area: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: Windows passes a valid rectangle, and the list from below.
        unsafe { (*(list.0 as *mut Vec<RECT>)).push(*area) };
        true.into()
    }
    let mut list: Vec<RECT> = Vec::new();
    // SAFETY: the list outlives the call, which ends before this function does.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM((&raw mut list) as isize)) };
    list
}

fn refresh_rate() -> f32 {
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: the structure knows its size.
    let known = unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool();
    if known && (24..1000).contains(&mode.dmDisplayFrequency) {
        mode.dmDisplayFrequency as f32
    } else {
        60.0
    }
}

fn on_battery() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: a valid out-pointer.
    unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.ACLineStatus == 0
}

/// Milliseconds since anybody touched mouse or keyboard.
fn idle() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: the structure knows its size.
    unsafe {
        let _ = GetLastInputInfo(&mut info);
        windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(info.dwTime)
    }
}

fn message() -> u32 {
    // SAFETY: a static string.
    unsafe { RegisterWindowMessageW(w!("rs-shell solar system")) }
}

/// Tells the taskbar that this page is there (1), or that its notifications are wanted (2).
fn tell_bar(what: usize, hwnd: HWND) {
    // SAFETY: posting takes no pointers.
    let _ = unsafe {
        PostMessageW(Some(HWND_BROADCAST), message(), WPARAM(what), LPARAM(hwnd.0 as isize))
    };
}

pub fn run(rests: bool) -> anyhow::Result<()> {
    // SAFETY: static strings and a handle passed by value.
    unsafe {
        if let Ok(open) = FindWindowW(w!("rs-orbit"), None) {
            let _ = SetForegroundWindow(open);
            return Ok(());
        }
    }
    let config = Config::load().unwrap_or_default().orbit;
    let screen = Screen::at(cursor());
    let area = screen.rect;
    let (width, height) = ((area.right - area.left) as usize, (area.bottom - area.top) as usize);
    let ears = Rc::new(Ears::default());
    let create = |class: &str, rect: RECT, ears: Rc<Ears>| {
        let options = WindowOptions {
            class,
            title: "Solar system",
            style: WS_POPUP,
            ex_style: WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            rect,
        };
        Window::create(&options, ears)
    };
    // The other screens only get dark.
    let others: Vec<Window> = screens()
        .into_iter()
        .filter(|other| *other != area)
        .filter_map(|other| create("rs-orbit-side", other, Rc::default()).ok())
        .collect();
    let window = create(CLASS, area, Rc::clone(&ears))?;
    let hwnd = window.hwnd();
    let fade = |light: f32| {
        for window in others.iter().chain([&window]) {
            // SAFETY: our own live windows.
            let _ = unsafe {
                SetLayeredWindowAttributes(
                    window.hwnd(),
                    COLORREF(0),
                    (light * 255.0) as u8,
                    LWA_ALPHA,
                )
            };
        }
    };
    fade(0.0);
    let mut page = Page::new(config, rests, (width, height), screen.scale)?;
    // SAFETY: our own live windows, for all of these. The registrations are undone below.
    let power = unsafe {
        for other in &others {
            let _ = ShowWindow(other.hwnd(), SW_SHOWNOACTIVATE);
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        RegisterPowerSettingNotification(
            hwnd.into(),
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
    };
    if page.config.online {
        page.news = Some(net::start(page.home.clone(), hwnd, WM_APP_NEWS));
    }
    tell_bar(1, hwnd);
    page.follow(hwnd, &ears, fade);
    // SAFETY: as above.
    unsafe {
        let _ = WTSUnRegisterSessionNotification(hwnd);
        if let Ok(power) = power {
            let _ = UnregisterPowerSettingNotification(HPOWERNOTIFY(power.0));
        }
    }
    Ok(())
}

impl Page {
    fn new(
        config: OrbitConfig,
        rests: bool,
        size: (usize, usize),
        dpi: f32,
    ) -> anyhow::Result<Self> {
        let now = Instant::now();
        let home = clock::home(&config);
        let show = Show { offer: !config.online && home.is_some(), ..Show::default() };
        let cores = std::thread::available_parallelism().map_or(2, |count| count.get());
        // Screens with many more pixels are drawn a little coarser from the start.
        let quality = (3.0e6 / (size.0 * size.1) as f32).sqrt().min(1.0);
        let mut page = Self {
            rests,
            world: World::load()?,
            face: Face::new(size.0, size.1, dpi)?,
            show,
            surface: Surface::new(size.0, size.1)?,
            small: Vec::new(),
            size,
            quality,
            threads: cores.clamp(1, 8),
            refresh: refresh_rate(),
            cost: 8.0,
            maps: Maps::default(),
            loading: mpsc::channel(),
            // Without the Internet its real place is not known, and it would only be a guess.
            satellite: config.online.then(net::known_station).flatten(),
            home,
            news: None,
            weather: None,
            target: if config.start == StartView::Earth { Target::Horizon } else { Target::System },
            side: None,
            path: None,
            way: 0.0,
            life: 0.0,
            asked: None,
            flight: None,
            hand: STILL,
            swing: 0.0,
            calm: 1.0,
            tempo: 1.0,
            ahead: 0.0,
            runs: false,
            sights: Vec::new(),
            over: None,
            pointer: None,
            held: None,
            began: now,
            last_frame: now,
            last_input: now,
            leaving: None,
            minute: 0,
            second: 0,
            is_dirty: true,
            config,
        };
        page.make_thumbs();
        // It opens with a slow move toward the Sun.
        let moment = page.moment();
        let goal = page.goal(&moment);
        let from = goal.from.turned(v3(0.0, 0.0, 1.0), -0.35);
        page.flight =
            Some(Flight { from: Shot { distance: goal.distance * 1.5, from, ..goal }, began: now });
        Ok(page)
    }

    fn follow(&mut self, hwnd: HWND, ears: &Ears, fade: impl Fn(f32)) {
        let mut is_on = true;
        let mut is_locked = false;
        let mut faded = 0.0;
        let mut was = Pace::Lively;
        loop {
            let mut msg = MSG::default();
            // SAFETY: a valid out-pointer, and messages that were just received.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                // SAFETY: as above.
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let events = ears.events.take();
            let is_quiet = events.is_empty();
            for event in events {
                match event {
                    Event::Screen(on) => is_on = on,
                    Event::Locked(locked) => is_locked = locked,
                    event => self.hear(event, hwnd),
                }
            }
            let light = match self.leaving {
                Some(since) => 1.0 - since.elapsed().as_secs_f32() / FADE,
                None => (self.began.elapsed().as_secs_f32() / FADE).min(1.0),
            };
            if light <= 0.0 {
                return;
            }
            if (light - faded).abs() > 0.002 {
                fade(light);
                faded = light;
            }
            if !is_on || is_locked {
                wait(u32::MAX);
                self.last_frame = Instant::now();
                continue;
            }
            let started = Instant::now();
            let pace = self.pace();
            if pace != was {
                tracing::debug!(?pace, "the picture changes its pace");
                was = pace;
            }
            if let Pace::Still(every) = pace {
                // Windows wakes it for many reasons, and most of them change nothing.
                let left = u128::from(every).saturating_sub(self.last_frame.elapsed().as_millis());
                if is_quiet && left > 0 {
                    wait(left as u32);
                    continue;
                }
            }
            self.frame(hwnd);
            self.set_pointer(ears, hwnd);
            let spent = started.elapsed();
            self.judge(spent.as_secs_f32() * 1000.0, pace);
            match pace {
                Pace::Lively | Pace::Slow => {
                    let steps = self.steps(pace);
                    let whole =
                        Duration::from_secs_f32((steps as f32 - 0.7).max(0.0) / self.refresh);
                    if whole > spent {
                        std::thread::sleep(whole - spent);
                    }
                    // SAFETY: no arguments. Waits for the next frame of the screen.
                    if unsafe { DwmFlush() }.is_err() {
                        std::thread::sleep(Duration::from_millis(8));
                    }
                }
                Pace::Still(every) => wait(every),
            }
        }
    }

    fn time(&self) -> f64 {
        clock::unix() + self.ahead * 86_400.0
    }

    fn moment(&self) -> Moment {
        Moment::new(sky::days(self.time()), self.life, self.satellite.as_ref())
    }

    /// Around the station the eye moves more slowly, because its picture is the most work.
    fn swing_share(&self) -> f32 {
        if self.target == Target::Station { 0.5 } else { 1.0 }
    }

    /// How often it has to be drawn.
    fn pace(&self) -> Pace {
        let busy = self.flight.is_some()
            || self.held.is_some_and(|(.., moved)| moved)
            || self.leaving.is_some()
            || self.began.elapsed() < Duration::from_secs(2)
            || (self.hand.zoom / self.hand.zoom_goal - 1.0).abs() > 1e-3
            || self.hand.speed.0.abs() + self.hand.speed.1.abs() > 1e-3
            || self.is_changing()
            || self.runs
            || self.ahead != 0.0;
        if busy {
            Pace::Lively
        } else if self.calm > 0.0 {
            Pace::Slow
        } else {
            Pace::Still(1000)
        }
    }

    /// Something on the glass fades in or out.
    fn is_changing(&self) -> bool {
        let tools = f32::from(self.wants_tools());
        let card = f32::from(self.wants_card());
        (self.show.tools_light - tools).abs() > 0.01 || (self.show.card_light - card).abs() > 0.01
    }

    fn wants_tools(&self) -> bool {
        self.pointer.is_some() && self.last_input.elapsed() < QUIET
    }

    fn wants_card(&self) -> bool {
        !matches!(self.target, Target::System | Target::Horizon)
            && self
                .flight
                .as_ref()
                .is_none_or(|flight| flight.began.elapsed().as_secs_f32() > FLIGHT * 0.62)
    }

    /// Frames of the screen for one of ours.
    fn steps(&self, pace: Pace) -> u32 {
        let own = 1000.0 / self.refresh;
        // What moves by itself gets a quarter of the time of a slow computer at most.
        let share = if matches!(pace, Pace::Lively) { 1.35 } else { 4.0 };
        let least = (self.cost * share / own).ceil().max(1.0);
        let wanted = match pace {
            // More than 90 in a second look the same and only cost power.
            Pace::Lively => (self.refresh / 90.0).round().max(1.0),
            _ => {
                // The stars move the most, by so many pixels in a second. Less than a pixel at a
                // time looks even. Clouds and fire need a few frames as well.
                let speed = SWING * SWING_SPEED * self.swing.cos().abs() * self.calm;
                let speed = speed * self.swing_share();
                let speed = speed * self.size.1 as f32 * 0.5 / scene::VIEW;
                let (speed, jump) =
                    if self.target == Target::Horizon { (11.0, 0.72) } else { (speed, 0.5) };
                let few = mix(6.0, 15.0, smooth(TEMPO, 1.0, self.tempo));
                (self.refresh / (speed * self.tempo / jump).clamp(few, 30.0)).round().max(1.0)
            }
        };
        least.max(wanted) as u32
    }

    /// Draws coarser if the processor has trouble, and finer when it has time.
    fn judge(&mut self, spent: f32, pace: Pace) {
        self.cost += (spent - self.cost) * 0.12;
        if !matches!(pace, Pace::Lively | Pace::Slow)
            || self.began.elapsed() < Duration::from_millis(900)
        {
            return;
        }
        let most = (3.0e6 / (self.size.0 * self.size.1) as f32).sqrt().min(1.0);
        let old = self.quality;
        // What moves slowly may take its time, and is looked at more closely.
        let (limit, share) = if matches!(pace, Pace::Lively) { (24.0, 2.2) } else { (42.0, 1.35) };
        if self.cost > limit && old > 0.42 {
            self.quality = (old * 0.84).max(0.42);
        } else if self.cost * share < limit && old < most {
            self.quality = (old * 1.12).min(most);
        }
        if (self.quality - old).abs() > 1e-3 {
            self.cost *= (self.quality / old).powi(2);
            tracing::debug!(
                quality = self.quality,
                cost = self.cost,
                "the picture gets another size"
            );
        }
    }

    fn set_pointer(&self, ears: &Ears, hwnd: HWND) {
        let shape = if self.pointer.is_some() && self.last_input.elapsed() > QUIET {
            0
        } else if self.show.hovered.is_some() || self.over.is_some() {
            2
        } else {
            1
        };
        if ears.pointer.replace(shape) != shape {
            // SAFETY: no pointers.
            if unsafe { GetForegroundWindow() } == hwnd {
                ears.show_pointer();
            }
        }
    }

    fn hear(&mut self, event: Event, hwnd: HWND) {
        if !matches!(event, Event::Icons(_) | Event::News | Event::Left) {
            // Windows also tells about a pointer that has not moved.
            let same = matches!(event, Event::Move(x, y) if self.pointer == Some((x, y)));
            if !same {
                self.last_input = Instant::now();
            }
        }
        match event {
            Event::Move(x, y) => self.moved(x, y),
            Event::Down(x, y) => {
                self.moved(x, y);
                self.held = Some(((x, y), (x, y), false));
            }
            Event::Up(x, y) => {
                let was = self.held.take();
                self.moved(x, y);
                if was.is_some_and(|(.., moved)| !moved) {
                    self.click(hwnd);
                }
            }
            Event::Back => self.back(),
            Event::Wheel(notches) => {
                let most = if self.target == Target::System { 1.6 } else { 5.0 };
                let goal = self.hand.zoom_goal * 0.86f32.powf(notches);
                if goal > 3.6 && self.target != Target::System {
                    self.go(Target::System);
                } else {
                    self.hand.zoom_goal = goal.clamp(self.nearest(), most);
                }
            }
            Event::Key(key) => self.key(key, hwnd),
            Event::Icons(icons) => {
                let size = (30.0 * self.face.scale()) as usize;
                self.show.icons = icons
                    .iter()
                    .take(9)
                    .map(|icon| {
                        let (width, height) = icon.fitted(size);
                        Rc::new(icon.resize(width, height))
                    })
                    .collect();
                self.is_dirty = true;
            }
            Event::News => self.take_news(),
            Event::Left => {
                // Somebody chose another window. A window that only came up by itself changes nothing.
                if idle() < 1000 && self.began.elapsed() > Duration::from_secs(1) {
                    self.leave(false);
                }
            }
            Event::Close => self.leave(true),
            Event::Screen(_) | Event::Locked(_) => {}
        }
    }

    fn take_news(&mut self) {
        let Some(news) = &self.news else { return };
        let mut has_clouds = false;
        for news in news.try_iter() {
            match news {
                News::Weather(weather) => self.weather = Some(weather),
                News::Station(station) => self.satellite = Some(station),
                News::Clouds => has_clouds = true,
            }
        }
        if has_clouds {
            self.asked = None;
            self.want_maps();
        }
        if let Some(weather) = self.weather {
            let (picture, words) = weather.look();
            let degrees = if self.home.as_ref().is_some_and(clock::is_fahrenheit) {
                format!("{:.0} °F", weather.degrees * 1.8 + 32.0)
            } else {
                format!("{:.0} °C", weather.degrees)
            };
            let place =
                self.home.as_ref().map(|home| home.name.as_str()).filter(|name| !name.is_empty());
            let words = match place {
                Some(place) => format!("{degrees}   {words}   {place}"),
                None => format!("{degrees}   {words}"),
            };
            self.show.weather = emoji::picture(picture, (28.0 * self.face.scale()) as usize)
                .inspect_err(|error| tracing::info!(%error, "no picture for the weather"))
                .ok()
                .map(|picture| (Rc::new(picture), words));
        }
        self.is_dirty = true;
    }

    fn moved(&mut self, x: f32, y: f32) {
        if let Some((start, last, moved)) = &mut self.held {
            let far = (x - start.0).hypot(y - start.1) > 5.0;
            if far || *moved {
                *moved = true;
                let turn = 2.6 / self.size.1 as f32;
                let (dx, dy) = ((last.0 - x) * turn, (y - last.1) * turn);
                self.hand.around += dx;
                self.hand.above += dy;
                self.hand.speed = (dx * 30.0, dy * 30.0);
                *last = (x, y);
            }
        }
        self.pointer = Some((x, y));
        let act = self.face.at(x, y);
        if act != self.show.hovered {
            self.show.hovered = act;
            self.is_dirty = true;
        }
        self.over = if act.is_some() || self.held.is_some_and(|(.., moved)| moved) {
            None
        } else {
            self.sight_at(x, y)
        };
    }

    /// Whether this one can be chosen in the picture.
    fn counts(&self, sight: &Sight) -> bool {
        match (self.target, sight.target) {
            _ if sight.is_hidden => false,
            (own, other) if own == other => false,
            (Target::System, Target::Body(index)) => index < MOON,
            (Target::System, _) => false,
            (_, Target::Station) => {
                matches!(self.target, Target::Body(EARTH | MOON) | Target::Horizon)
            }
            (_, Target::Horizon) => false,
            (_, Target::Body(index)) => sight.radius > 1.2 || index < MOON,
            (_, Target::System) => false,
        }
    }

    fn sight_at(&self, x: f32, y: f32) -> Option<Target> {
        let least = 15.0 * self.face.scale();
        self.sights
            .iter()
            .filter(|sight| self.counts(sight))
            .map(|sight| ((sight.at.0 - x).hypot(sight.at.1 - y) - sight.radius.max(least), sight))
            .filter(|(away, _)| *away < 0.0)
            // Small ones in front of a large one win.
            .min_by(|(_, a), (_, b)| a.radius.total_cmp(&b.radius))
            .map(|(_, sight)| sight.target)
    }

    fn click(&mut self, hwnd: HWND) {
        match (self.show.hovered, self.over) {
            (Some(act), _) => self.act(act, hwnd),
            (None, Some(target)) => self.go(target),
            (None, None) if self.show.asking => self.act(Act::Refuse, hwnd),
            (None, None) if self.rests => self.leave(true),
            _ => {}
        }
    }

    fn act(&mut self, act: Act, hwnd: HWND) {
        self.is_dirty = true;
        match act {
            Act::Go(target) if target == self.target => self.go(Target::System),
            Act::Go(target) => self.go(target),
            Act::Time => self.runs = !self.runs,
            Act::Settings => {
                let program = shell::settings().unwrap_or_default();
                if let Err(error) = shell::launch_with(&program, "ms-settings:winnyrust") {
                    tracing::warn!(%error, "no settings");
                }
                self.leave(false);
            }
            Act::Close => self.leave(true),
            Act::Offer => self.show.asking = true,
            Act::Refuse => self.show.asking = false,
            Act::Allow => {
                self.show.asking = false;
                self.show.offer = false;
                self.config.online = true;
                if let Err(error) = rs_ipc::config::set("orbit", "online", true) {
                    tracing::warn!(%error, "the choice was not kept");
                }
                self.satellite = net::known_station();
                self.news = Some(net::start(self.home.clone(), hwnd, WM_APP_NEWS));
            }
            Act::Notices => {
                tell_bar(2, hwnd);
                self.leave(true);
            }
        }
    }

    fn key(&mut self, key: VIRTUAL_KEY, hwnd: HWND) {
        let digits = VK_0.0..=VK_9.0;
        match key {
            VK_ESCAPE if self.show.asking => self.act(Act::Refuse, hwnd),
            VK_ESCAPE | VK_BACK => self.back(),
            _ if self.rests && self.began.elapsed() > Duration::from_secs(1) => self.leave(true),
            VK_HOME => self.go(Target::System),
            VK_LEFT => self.step(-1),
            VK_RIGHT => self.step(1),
            VK_SPACE => self.act(Act::Time, hwnd),
            VK_M => self.go(Target::Body(MOON)),
            VK_S => self.go(Target::Station),
            VK_E => self.go(Target::Horizon),
            VIRTUAL_KEY(digit) if digits.contains(&digit) => {
                self.go(Target::Body((digit - VK_0.0) as usize));
            }
            _ => {}
        }
    }

    /// To the next planet, or the one before.
    fn step(&mut self, by: i32) {
        let now = match self.target {
            Target::Body(index) => match BODIES[index].course {
                Course::Moon { of, .. } => of as i32,
                _ => index as i32,
            },
            Target::Station | Target::Horizon => EARTH as i32,
            Target::System => {
                if by > 0 {
                    -1
                } else {
                    MOON as i32
                }
            }
        };
        self.go(Target::Body((now + by).rem_euclid(MOON as i32) as usize));
    }

    /// From a moon to its planet, from there to the whole system, and from there away.
    fn back(&mut self) {
        match self.target {
            Target::System if self.config.start == StartView::Earth => self.go(Target::Horizon),
            Target::System => self.leave(true),
            Target::Station => self.go(Target::Body(EARTH)),
            // Whoever begins there also ends there.
            Target::Horizon if self.config.start == StartView::Earth => self.leave(true),
            Target::Horizon => self.go(Target::System),
            Target::Body(index) => match BODIES[index].course {
                Course::Moon { of, .. } => self.go(Target::Body(of)),
                _ => self.go(Target::System),
            },
        }
    }

    fn leave(&mut self, by_choice: bool) {
        if self.leaving.is_some() {
            return;
        }
        if by_choice && self.config.lock {
            // SAFETY: no arguments. The lock screen covers this window.
            if let Err(error) = unsafe { LockWorkStation() } {
                tracing::warn!(%error, "the computer could not be locked");
            }
        }
        self.leaving = Some(Instant::now());
    }

    fn go(&mut self, target: Target) {
        if target == self.target {
            return;
        }
        if target == Target::Station && self.satellite.is_none() {
            // Nobody knows where it is before the Internet was asked.
            self.show.asking = !self.config.online;
            self.is_dirty = true;
            return;
        }
        let moment = self.moment();
        let from = self.shot(&moment);
        self.target = target;
        self.side = None;
        self.hand = STILL;
        self.swing = 0.0;
        self.calm = 1.0;
        self.over = None;
        self.show.card_light = 0.0;
        self.flight = Some(Flight { from, began: Instant::now() });
        self.is_dirty = true;
        self.path = None;
        self.way = 0.0;
        self.want_maps();
    }

    /// Asks for the maps of what is looked at, if they are not there or not fine enough.
    fn want_maps(&mut self) {
        let detail = match self.target {
            Target::Horizon | Target::Station => Detail::Near,
            // As soon as the map would be stretched. Screens with more lines need it earlier.
            Target::Body(EARTH) if self.hand.zoom_goal * 1080.0 < 0.66 * self.size.1 as f32 => {
                Detail::Near
            }
            _ => Detail::Whole,
        };
        let known = self.asked.is_some_and(|(target, had)| target == self.target && had >= detail);
        if known || self.target == Target::System {
            return;
        }
        self.asked = Some((self.target, detail));
        let (sender, target, online) = (self.loading.0.clone(), self.target, self.config.online);
        let work = move || {
            // SAFETY: COM for this thread, which ends right after.
            let _ = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                )
            };
            let _ = sender.send((target, detail, maps::load(target, detail, online)));
        };
        if let Err(error) = std::thread::Builder::new().name("maps".into()).spawn(work) {
            tracing::error!(%error, "could not start a thread");
        }
    }

    fn nearest(&self) -> f32 {
        match self.target {
            Target::System => 0.35,
            Target::Station => 0.55,
            Target::Horizon => 0.42,
            Target::Body(SATURN | URANUS) => 0.22,
            Target::Body(SUN) => 0.35,
            Target::Body(_) => 0.27,
        }
    }

    /// Where the eye wants to be.
    fn goal(&mut self, moment: &Moment) -> Shot {
        let place = self.home.as_ref().map(|home| (home.latitude, home.longitude));
        if self.target == Target::Horizon {
            let path = *self.path.get_or_insert_with(|| Path::new(moment, place));
            let hand = &self.hand;
            let above = hand.above.clamp(-0.9, 0.9);
            return scene::horizon(moment, &path, self.way, (hand.around, above), hand.zoom);
        }
        let mut shot = scene::shot(moment, self.target, place);
        if self.target == Target::System {
            shot.from = *self.side.get_or_insert(shot.from);
        }
        let hand = &self.hand;
        let around = hand.around + SWING * self.swing.sin();
        let from = shot.from.turned(shot.up, around);
        // Not over the pole, or everything would turn over.
        let now = from.dot(shot.up).clamp(-1.0, 1.0).asin();
        let above = (now + hand.above).clamp(-1.45, 1.45) - now;
        let side = from.cross(shot.up).unit();
        shot.from = from.turned(side, above).unit();
        shot.distance *= hand.zoom;
        shot
    }

    /// Where it is now.
    fn shot(&mut self, moment: &Moment) -> Shot {
        let goal = self.goal(moment);
        match &self.flight {
            Some(flight) => {
                flight.from.toward(&goal, flight.began.elapsed().as_secs_f32() / FLIGHT)
            }
            None => goal,
        }
    }

    /// Moves everything on by the time since the last frame.
    fn pass(&mut self) {
        let step = self.last_frame.elapsed().as_secs_f32().min(0.1);
        self.last_frame = Instant::now();
        if self.flight.as_ref().is_some_and(|flight| flight.began.elapsed().as_secs_f32() > FLIGHT)
        {
            self.flight = None;
        }
        // A small computer comes to rest, a strong one goes on more slowly.
        let is_small = self.threads <= 4 || on_battery();
        let is_resting =
            is_small && self.last_input.elapsed() > REST && self.flight.is_none() && !self.runs;
        self.calm = (self.calm + if is_resting { -step / 5.0 } else { step / 1.5 }).clamp(0.0, 1.0);
        // Nobody notices that it gets slower, and it needs fewer frames then.
        let is_long = self.last_input.elapsed() > LONG && !self.runs;
        self.tempo =
            (self.tempo + if is_long { -step / 20.0 } else { step / 2.0 }).clamp(TEMPO, 1.0);
        let step_on = step * smooth(0.0, 1.0, self.calm) * self.tempo;
        self.swing += step_on * SWING_SPEED * self.swing_share();
        let going = f64::from(step_on);
        self.life += going;
        // Some three times as fast as the space station.
        self.way += going as f32 * 0.0036;
        self.want_maps();
        let hand = &mut self.hand;
        hand.zoom *= (hand.zoom_goal / hand.zoom).powf(1.0 - (-step * 9.0).exp());
        if self.held.is_none() {
            hand.around += hand.speed.0 * step;
            hand.above += hand.speed.1 * step;
            let less = (-step * 3.2).exp();
            hand.speed = (hand.speed.0 * less, hand.speed.1 * less);
        } else {
            // A hand that stops leaves nothing to go on with.
            let less = (-step * 18.0).exp();
            hand.speed = (hand.speed.0 * less, hand.speed.1 * less);
        }
        if self.runs {
            self.ahead += f64::from(step)
                * match self.target {
                    Target::System => 9.0,
                    Target::Station => 0.004,
                    Target::Horizon => 0.012,
                    Target::Body(SUN) => 2.0,
                    Target::Body(index) if index >= MOON => 0.4,
                    Target::Body(_) => 0.09,
                };
        } else if self.ahead != 0.0 {
            // Back to now, quickly but not at once.
            self.ahead *= f64::from((-step * 4.0).exp());
            if self.ahead.abs() < 2e-4 {
                self.ahead = 0.0;
            }
            self.is_dirty = true;
        }
        let (tools, card) = (f32::from(self.wants_tools()), f32::from(self.wants_card()));
        for (light, goal, speed) in
            [(&mut self.show.tools_light, tools, 5.0), (&mut self.show.card_light, card, 3.2)]
        {
            if (*light - goal).abs() > 1e-3 {
                *light = if *light < goal {
                    (*light + step * speed).min(goal)
                } else {
                    (*light - step * speed).max(goal)
                };
                self.is_dirty = true;
            }
        }
    }

    /// The texts, if a new second or minute has begun.
    fn read_clock(&mut self, moment: &Moment) {
        let unix = clock::unix();
        if self.minute != (unix / 60.0) as u64 {
            self.minute = (unix / 60.0) as u64;
            let time = clock::local(unix);
            self.show.time = clock::time_text(&time);
            self.show.date = clock::date_text(&time);
            self.show.globe = self.globe();
            self.is_dirty = true;
        }
        let far =
            (self.runs || self.ahead != 0.0).then(|| clock::far_date(&clock::local(self.time())));
        if self.show.far != far {
            self.show.far = far;
            self.is_dirty = true;
        }
        // The card has numbers that change.
        let quick = self.target == Target::Station || self.runs;
        let second = if quick { (unix * 4.0) as u64 } else { unix as u64 };
        if self.second != second || self.show.target != Some(self.target) {
            self.second = second;
            self.show.target = Some(self.target);
            let card = self.card(moment);
            if self.show.card != card {
                self.show.card = card;
                self.is_dirty = true;
            }
        }
    }

    fn card(&self, moment: &Moment) -> Option<Card> {
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
        };
        let color = |color: V3| {
            let part = |value: f32| (value.clamp(0.0, 1.0) * 255.0) as u32;
            part(color.x) << 16 | part(color.y) << 8 | part(color.z)
        };
        match self.target {
            Target::System | Target::Horizon => None,
            Target::Station => {
                let station = moment.station.as_ref()?;
                let (title, kind, about) = bodies::STATION;
                let speed = self.satellite.as_ref()?.speed() * 3600.0;
                let (latitude, longitude) = station.over;
                let light =
                    if station.day > 0.5 { "In sunlight" } else { "In the shadow of the Earth" };
                Some(Card {
                    title: title.into(),
                    kind: kind.into(),
                    about: about.into(),
                    now: vec![
                        ("Height".into(), format!("{:.0} km", station.height)),
                        ("Speed".into(), format!("{} km/h", thousands(speed.round()))),
                        ("Above".into(), coordinates(latitude, longitude)),
                        ("Now".into(), light.into()),
                    ],
                    facts: pairs(&[
                        ("Once around the Earth", "93 minutes"),
                        ("Width", "109 m"),
                        ("Weight", "420 tons"),
                    ]),
                    color: 0x8f_b8_ff,
                    moons: Vec::new(),
                })
            }
            Target::Body(index) => {
                let body = &BODIES[index];
                let (from_sun, from_earth) = moment.distances(index);
                let mut now = Vec::new();
                if index == EARTH {
                    if let Some(home) = &self.home {
                        if !home.name.is_empty() {
                            now.push(("Your place".into(), home.name.clone()));
                        }
                        let unix = self.time();
                        if let Some((rise, set)) =
                            sky::daylight(unix, home.latitude, home.longitude)
                        {
                            let text = |at: f64| clock::time_text(&clock::local(at));
                            now.push((
                                "Sunrise and sunset".into(),
                                format!("{} – {}", text(rise), text(set)),
                            ));
                        }
                    }
                } else if index != SUN {
                    now.push(("From the Earth now".into(), distance(from_earth)));
                }
                if index == MOON {
                    let lit = moon_light(moment);
                    now.push(("Lit side we see".into(), format!("{:.0}%", lit * 100.0)));
                }
                if !matches!(body.course, Course::Moon { .. }) && index != SUN {
                    now.push(("From the Sun now".into(), distance(from_sun)));
                    now.push(("Sunlight takes".into(), light_time(from_sun)));
                }
                if index == SUN {
                    now.push(("From the Earth now".into(), distance(from_earth)));
                    now.push(("Its light takes".into(), light_time(from_earth)));
                }
                let moons = BODIES
                    .iter()
                    .enumerate()
                    .filter(
                        |(_, other)| matches!(other.course, Course::Moon { of, .. } if of == index),
                    )
                    .map(|(moon, other)| (moon, other.name.to_owned()))
                    .collect();
                Some(Card {
                    title: body.name.into(),
                    kind: body.kind.into(),
                    about: body.about.into(),
                    now,
                    facts: pairs(body.facts),
                    color: color(body.color.mix(v3(1.0, 1.0, 1.0), 0.25)),
                    moons,
                })
            }
        }
    }

    /// Small pictures for the buttons.
    fn make_thumbs(&mut self) {
        let size = (38.0 * self.face.scale()) as usize;
        let light = v3(0.72, -0.52, 0.46).unit();
        let moment = Moment::new(sky::days(clock::unix()), 0.0, None);
        let mut thumbs = Vec::new();
        for (index, body) in BODIES.iter().enumerate() {
            let share = match index {
                SATURN => 0.205,
                URANUS => 0.36,
                _ if index > MOON => 0.30,
                _ => 0.42,
            };
            let axes = leaning(match index {
                SATURN => 0.42,
                URANUS => 0.0,
                _ => 0.18,
            });
            let mut look = self.world.look(index, &self.maps, &moment);
            look.glimmer = 0.05;
            if index == URANUS {
                look.ring = None;
            }
            let picture = still(&look, size, share, &axes, light);
            thumbs.push((Target::Body(index), body.name, Rc::new(picture)));
        }
        thumbs
            .insert(0, (Target::Horizon, "Earth mode", Rc::new(self.line_picture(size, &moment))));
        let picture = station_picture(&self.world.station, size, light);
        if self.satellite.is_some() || !self.config.online {
            thumbs.insert(MOON + 2, (Target::Station, "Station", Rc::new(picture)));
        }
        self.face.thumbs = thumbs;
    }

    /// The blue line, for its button: a round piece of the edge of the Earth.
    fn line_picture(&self, size: usize, moment: &Moment) -> Image {
        let none = Maps::default();
        let mut look = self.world.look(EARTH, &none, moment);
        look.glimmer = 0.05;
        let half = size as f32 / 2.0;
        let eye = Eye { middle: (half * 0.9, half * 3.1), ..front_eye(size, 1.12) };
        let light = v3(0.55, -0.45, 0.72).unit();
        let globe = Globe::new(&eye, look, v3(-20.0, 0.0, 0.0), 1.0, &leaning(-0.5), light);
        let mut pixels =
            globe.map_or_else(|| vec![0; size * size], |globe| globe::portrait(&globe, size));
        for (index, pixel) in pixels.iter_mut().enumerate() {
            let (x, y) = ((index % size) as f32 + 0.5 - half, (index / size) as f32 + 0.5 - half);
            let inside = (half * 0.86 - x.hypot(y) + 0.5).clamp(0.0, 1.0);
            // Night sky behind it.
            let [alpha, red, green, blue] = pixel.to_be_bytes().map(f32::from);
            let part =
                |value: f32, sky: f32| ((value + sky * (1.0 - alpha / 255.0)) * inside) as u8;
            *pixel = u32::from_be_bytes([
                (255.0 * inside) as u8,
                part(red, 10.0),
                part(green, 14.0),
                part(blue, 26.0),
            ]);
        }
        Image::new(size, size, pixels)
    }

    /// The Earth above the clock, with day and night as they are, seen from above the user.
    fn globe(&self) -> Option<Rc<Image>> {
        let home = self.home.as_ref()?;
        let days = sky::days(clock::unix());
        let earth = sky::earth_axes(days);
        let light = -sky::direction(sky::planet(2, days, 0.0));
        // Straight above a place far in the north there would be little to see.
        let above = earth.outward(sky::on_globe(home.latitude * 0.7, home.longitude));
        let right = (-above).cross(earth.z).unit();
        let size = (104.0 * self.face.scale()) as usize;
        let eye = Eye {
            right,
            down: (-above).cross(right),
            ahead: -above,
            focal: size as f32 * 2.0,
            middle: (size as f32 / 2.0, size as f32 / 2.0),
        };
        let none = Maps::default();
        let mut look = self.world.look(EARTH, &none, &self.moment());
        look.glimmer = 0.035;
        // Bright enough to be read at a glance.
        let at = -above * 4.9;
        let globe = Globe::new(&eye, look, at, 1.0, &earth, light)?;
        let mut pixels = globe::portrait(&globe, size);
        let place = earth.outward(sky::on_globe(home.latitude, home.longitude));
        if let Some((x, y, _)) = eye.project(at + place) {
            let mut canvas = rs_ui::canvas::Canvas::new(&mut pixels, size, size);
            let mut dot = |radius: f32, color: Color| {
                let radius = radius * self.face.scale();
                let area = RECT {
                    left: (x - radius).round() as i32,
                    top: (y - radius).round() as i32,
                    right: (x + radius).round() as i32,
                    bottom: (y + radius).round() as i32,
                };
                canvas.fill(area, radius, color);
            };
            dot(5.2, Color(0x70_ff_5a_3c));
            dot(2.7, Color(0xff_ff_f4_ec));
        }
        Some(Rc::new(Image::new(size, size, pixels)))
    }

    fn frame(&mut self, hwnd: HWND) {
        self.pass();
        while let Ok((target, detail, maps)) = self.loading.1.try_recv() {
            // Somebody may have gone on in the meantime.
            if self.asked == Some((target, detail)) {
                self.maps = maps;
            }
        }
        let moment = self.moment();
        self.read_clock(&moment);
        let shot = self.shot(&moment);
        let (width, height) = self.size;
        let small = (
            ((width as f32 * self.quality) as usize).clamp(64, width),
            ((height as f32 * self.quality) as usize).clamp(64, height),
        );
        let light = smooth(0.0, 1.1, self.began.elapsed().as_secs_f32());
        // At rest there is time, and fewer threads wake up fewer cores.
        let threads = if matches!(self.pace(), Pace::Lively) {
            self.threads
        } else {
            self.threads.div_ceil(2)
        };
        let (picture, sights) =
            self.world.compose(&moment, &self.maps, &shot, small, self.target, light, threads);
        let pixels = self.surface.pixels();
        if small == self.size {
            picture.draw(pixels, threads);
        } else {
            self.small.resize(small.0 * small.1, 0);
            picture.draw(&mut self.small, threads);
            enlarge(&self.small, small, pixels, self.size, threads);
        }
        drop(picture);
        self.sights = sights;
        for sight in &mut self.sights {
            let by = width as f32 / small.0 as f32;
            sight.at = (sight.at.0 * by, sight.at.1 * by);
            sight.radius *= by;
        }
        self.sign(&moment, light);
        if self.is_dirty {
            self.is_dirty = false;
            self.face.draw(&self.show);
        }
        let pixels = self.surface.pixels();
        self.face.lay_over(pixels, light);
        // SAFETY: our own live window. The DC is given back.
        unsafe {
            let target = GetDC(Some(hwnd));
            if let Err(error) = self.surface.present(target) {
                tracing::debug!(%error, "a frame was not shown");
            }
            ReleaseDC(Some(hwnd), target);
        }
    }

    /// Names, the ring around what the pointer is on, and the place of the user.
    fn sign(&mut self, moment: &Moment, light: f32) {
        let scale = self.face.scale();
        let flying = self
            .flight
            .as_ref()
            .map_or(1.0, |flight| smooth(0.75, 1.0, flight.began.elapsed().as_secs_f32() / FLIGHT));
        let mut names: Vec<(&str, (f32, f32), f32)> = Vec::new();
        let mut taken: Vec<(f32, f32)> = Vec::new();
        for sight in self.sights.iter().rev().filter(|sight| self.counts(sight)) {
            let is_over = self.over == Some(sight.target);
            let name = match sight.target {
                Target::Body(index) => {
                    let near = match (self.target, &BODIES[index].course) {
                        (Target::System, _) => true,
                        (Target::Horizon, _) => index == MOON,
                        (Target::Body(own), Course::Moon { of, .. }) => {
                            own == *of
                                || matches!(BODIES[own].course, Course::Moon { of: other, .. } if other == *of)
                        }
                        _ => false,
                    };
                    if !near && !is_over {
                        continue;
                    }
                    BODIES[index].name
                }
                Target::Station => "Space Station",
                Target::System | Target::Horizon => continue,
            };
            let at = (sight.at.0, sight.at.1 + sight.radius + 7.0 * scale);
            let close = |other: &(f32, f32)| {
                (at.0 - other.0).abs() < 58.0 * scale && (at.1 - other.1).abs() < 17.0 * scale
            };
            if !is_over && taken.iter().any(close) {
                continue;
            }
            taken.push(at);
            names.push((name, at, light * if is_over { 1.0 } else { 0.66 * flying }));
        }
        let over = self
            .over
            .and_then(|over| self.sights.iter().find(|sight| sight.target == over))
            .copied();
        let home = self.home_mark(moment);
        let pixels = self.surface.pixels();
        self.face.names(pixels, &names);
        if let Some(over) = over {
            self.face.ring(pixels, over.at, over.radius + 6.0 * scale, 0.75 * light);
        }
        if let Some((at, strength)) = home {
            let strength = strength * flying * light;
            self.face.dot(pixels, at, 7.0 * scale, Color(0xffff_5a3c).alpha(0.42 * strength));
            self.face.dot(pixels, at, 3.2 * scale, Color(0xffff_f4ec).alpha(strength));
        }
    }

    /// Where the user is on the large globe, if that side is seen.
    fn home_mark(&self, moment: &Moment) -> Option<((f32, f32), f32)> {
        if !matches!(self.target, Target::Body(EARTH) | Target::Horizon)
            || self.flight.as_ref().is_some_and(|f| f.began.elapsed().as_secs_f32() < FLIGHT * 0.7)
        {
            return None;
        }
        let home = self.home.as_ref()?;
        let earth = &moment.spots[EARTH];
        let place = earth.axes.outward(sky::on_globe(home.latitude, home.longitude));
        self.world
            .where_is(self.sights.iter().find(|sight| sight.target == Target::Body(EARTH))?, place)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Pace {
    /// Something moves quickly.
    Lively,
    /// Only the slow swing.
    Slow,
    /// One frame after so many milliseconds.
    Still(u32),
}

/// Until something happens, or so many milliseconds.
fn wait(milliseconds: u32) {
    // SAFETY: no handles are passed.
    unsafe { MsgWaitForMultipleObjectsEx(None, milliseconds, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
}

/// Stretches the picture to the size of the screen.
fn enlarge(
    from: &[u32],
    small: (usize, usize),
    to: &mut [u32],
    size: (usize, usize),
    threads: usize,
) {
    let step = |small: usize, size: usize| ((small as u64) << 16) / size as u64;
    let (across, down) = (step(small.0, size.0), step(small.1, size.1));
    let columns: Vec<(u32, u32)> = (0..size.0 as u64)
        .map(|x| {
            let at = (x * across + across / 2)
                .saturating_sub(1 << 15)
                .min(((small.0 as u64 - 1) << 16) - 1);
            ((at >> 16) as u32, (at >> 8 & 255) as u32)
        })
        .collect();
    let lines = size.1.div_ceil(threads.max(1));
    std::thread::scope(|scope| {
        for (index, part) in to.chunks_mut(lines * size.0).enumerate() {
            let columns = &columns;
            scope.spawn(move || {
                for (offset, row) in part.chunks_exact_mut(size.0).enumerate() {
                    let y = (index * lines + offset) as u64;
                    let at = (y * down + down / 2)
                        .saturating_sub(1 << 15)
                        .min(((small.1 as u64 - 1) << 16) - 1);
                    let (line, share) = ((at >> 16) as usize, (at >> 8 & 255) as u32);
                    let upper = &from[line * small.0..][..small.0];
                    let lower = &from[(line + 1) * small.0..][..small.0];
                    for (pixel, (x, on)) in row.iter_mut().zip(columns) {
                        let x = *x as usize;
                        let blend = |a: u32, b: u32, share: u32| {
                            let half = |a: u32, b: u32| {
                                ((a & 0x00ff_00ff) * (256 - share) + (b & 0x00ff_00ff) * share) >> 8
                                    & 0x00ff_00ff
                            };
                            half(a, b) | half(a >> 8, b >> 8) << 8
                        };
                        *pixel = blend(
                            blend(upper[x], upper[x + 1], *on),
                            blend(lower[x], lower[x + 1], *on),
                            share,
                        );
                    }
                }
            });
        }
    });
}

/// A body whose pole leans toward the eye.
fn leaning(angle: f32) -> Axes {
    let (sin, cos) = angle.sin_cos();
    let roll = 0.22f32;
    let front = v3(1.0, 0.0, 0.0);
    let axes = Axes { x: v3(cos, 0.0, -sin), y: v3(0.0, 1.0, 0.0), z: v3(sin, 0.0, cos) };
    Axes {
        x: axes.x.turned(front, roll),
        y: axes.y.turned(front, roll),
        z: axes.z.turned(front, roll),
    }
}

/// A small picture of a globe, whose radius is a share of the picture.
fn still(look: &Look<'_>, size: usize, share: f32, axes: &Axes, light: V3) -> Image {
    let eye = front_eye(size, share);
    let pixels = Globe::new(&eye, *look, v3(-20.0, 0.0, 0.0), 1.0, axes, light)
        .map_or_else(|| vec![0; size * size], |globe| globe::portrait(&globe, size));
    Image::new(size, size, pixels)
}

fn front_eye(size: usize, share: f32) -> Eye {
    Eye {
        right: v3(0.0, 1.0, 0.0),
        down: v3(0.0, 0.0, -1.0),
        ahead: v3(-1.0, 0.0, 0.0),
        focal: size as f32 * share * 20.0,
        middle: (size as f32 / 2.0, size as f32 / 2.0),
    }
}

fn station_picture(station: &Station, size: usize, light: V3) -> Image {
    let axes = Axes {
        x: v3(0.45, 0.86, 0.22).unit(),
        y: v3(-0.86, 0.50, -0.14).unit(),
        z: v3(-0.24, -0.12, 0.96).unit(),
    };
    let eye = front_eye(size, 0.5);
    let sight = crate::station::Sight {
        eye: &eye,
        size: (size, size),
        at: v3(-20.0, 0.0, 0.0),
        span: 1.9,
        axes: &axes,
        sun: light,
        day: 1.0,
        moon: light,
        fine: 3,
    };
    let sprite = station.draw(&sight, 1);
    let mut pixels = vec![0u32; size * size];
    if let Some(sprite) = sprite {
        for (index, [red, green, blue, cover]) in sprite.pixels.iter().enumerate() {
            let x = sprite.left as usize + index % sprite.width;
            let y = sprite.top as usize + index / sprite.width;
            // Thin parts would vanish.
            let more = (cover * 1.5).min(1.0);
            let part = |light: f32| {
                ((light / cover.max(0.01) * 1.5).min(1.0).sqrt() * more * 255.0) as u32
            };
            if x < size && y < size {
                pixels[y * size + x] = ((more * 255.0) as u32) << 24
                    | part(*red) << 16
                    | part(*green) << 8
                    | part(*blue);
            }
        }
    }
    Image::new(size, size, pixels)
}

fn thousands(number: f64) -> String {
    let digits = format!("{number:.0}");
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn distance(kilometers: f64) -> String {
    if kilometers < 1e6 {
        format!("{} km", thousands(kilometers))
    } else if kilometers < 1e9 {
        format!("{:.1} million km", kilometers / 1e6)
    } else {
        format!("{:.2} billion km", kilometers / 1e9)
    }
}

fn light_time(kilometers: f64) -> String {
    let seconds = kilometers / 299_792.458;
    if seconds < 3600.0 {
        format!("{} min {} s", (seconds / 60.0) as u32, (seconds % 60.0) as u32)
    } else {
        format!("{} h {} min", (seconds / 3600.0) as u32, (seconds % 3600.0 / 60.0) as u32)
    }
}

fn coordinates(latitude: f64, longitude: f64) -> String {
    let side = |value: f64, plus: char, minus: char| if value < 0.0 { minus } else { plus };
    format!(
        "{:.1}° {}, {:.1}° {}",
        latitude.abs(),
        side(latitude, 'N', 'S'),
        longitude.abs(),
        side(longitude, 'E', 'W')
    )
}

/// How much of the side of the Moon that we see is bright.
fn moon_light(moment: &Moment) -> f32 {
    let sun = -sky::direction(sky::planet(2, moment.days, 0.0));
    0.5 - 0.5 * sky::moon(moment.days).0.dot(sun)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_as_text() {
        assert_eq!(thousands(1_391_400.0), "1,391,400");
        assert_eq!(thousands(12.0), "12");
        assert_eq!(distance(384_400.0), "384,400 km");
        assert_eq!(distance(147_100_000.0), "147.1 million km");
        assert_eq!(light_time(149_597_870.7), "8 min 19 s");
        assert_eq!(coordinates(-33.86, 151.2), "33.9° S, 151.2° E");
    }

    #[test]
    fn icons_from_another_program_are_checked() {
        let bytes =
            |words: &[u32]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
        let good = read_icons(&bytes(&[2, 1, 7, 8, 1, 1, 9]));
        assert_eq!(good.len(), 2);
        assert_eq!(good[0].pixels, [7, 8]);
        assert_eq!(read_icons(&bytes(&[4000, 4000, 1])).len(), 0);
        assert_eq!(read_icons(&bytes(&[2, 2, 1])).len(), 0);
        assert_eq!(read_icons(&[1, 2, 3]).len(), 0);
    }

    #[test]
    fn a_small_picture_fills_the_screen() {
        let from: Vec<u32> = (0..12).map(|index| 0xff00_0000 | (index * 10)).collect();
        let mut to = vec![0; 8 * 7];
        enlarge(&from, (4, 3), &mut to, (8, 7), 3);
        assert!(to.iter().all(|pixel| pixel >> 24 == 255 || pixel >> 24 == 254));
        assert_eq!(to[0] & 0xff, 0);
        assert!(to[55] & 0xff >= 105);
    }
}
