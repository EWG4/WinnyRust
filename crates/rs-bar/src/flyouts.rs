//! The cards that open from the status area: sound, network and hidden tray icons.

use std::{
    cell::{Cell, RefCell},
    hash::Hash,
    rc::Rc,
};

use rs_ui::{
    field::{Field, Reaction},
    geometry::{Rect, rect},
    ghost::Ghost,
    image::{self, Icon},
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Button, Input, View, request_repaint},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN},
        WindowsAndMessaging::{
            KillTimer, SetTimer, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_KEYDOWN, WM_TIMER,
        },
    },
};

use crate::{
    audio::{Audio, Device, Session, Volume},
    bar::Panel,
    icons::{description, process_path},
    netinfo::{Adapter, Wifi, WifiNetwork, adapters},
    sounds,
    tray::{Click, IconId, Tray, TrayIcon},
};

/// What a card can ask the bar to do.
pub trait Owner {
    /// Closes the card soon.
    fn dismiss(&self);
    fn launch(&self, what: &str);
    /// Carried out by the bar in a moment.
    fn act(&self, act: Act);
}

/// Things a card can ask for.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// A tray icon of this program was dropped where the pointer is.
    DropIcon(String),
    OpenNotice(u64),
    /// Off the screen. It stays in the list.
    HideNotice(u64),
    Quiet(bool),
    NightLight(bool),
    /// Something from the clipboard history, into the program behind.
    Paste(u64),
    /// Switches the clipboard history on.
    RememberClips,
    /// Writes this into the program behind.
    Type(String),
    Arrange(crate::layouts::Place),
    Snip,
    /// Another card in place of this one.
    Open(Panel),
    Media(crate::media::Key),
    OpenSpace(u32),
    /// Everything that is open now, under this name.
    SaveSpace(String),
}

/// Escape and a click elsewhere close every card.
pub fn dismissal(owner: &dyn Owner, msg: u32, w: WPARAM) -> Option<LRESULT> {
    match msg {
        WM_ACTIVATE if (w.0 & 0xffff) as u32 == WA_INACTIVE => {
            owner.dismiss();
            None
        }
        WM_KEYDOWN if VIRTUAL_KEY(w.0 as u16) == VK_ESCAPE => {
            owner.dismiss();
            Some(LRESULT(0))
        }
        _ => None,
    }
}

const PADDING: f32 = 20.0;

fn title<Id: Clone + PartialEq + Hash>(p: &mut Painter<'_, Id>, text: &str) {
    let area = rect(PADDING + 34.0, 14.0, p.area().w - 2.0 * PADDING - 34.0, 30.0);
    p.label(area, text, theme::SUBTITLE, theme::text(), Align::Left);
}

/// Back to the quick settings, at the top left.
fn back_button<Id: Clone + PartialEq + Hash>(p: &mut Painter<'_, Id>, id: Id) {
    let place = rect(12.0, 13.0, 34.0, 32.0);
    p.button(place, 16.0, id);
    p.glyph(place, '\u{E72B}', 13.0, theme::text());
}

/// A link at the bottom of a card.
fn footer<Id: Clone + PartialEq + Hash>(p: &mut Painter<'_, Id>, text: &str, id: Id) {
    let area = p.area();
    p.divider(0.0, area.h - 48.0, area.w);
    let row = rect(8.0, area.h - 42.0, area.w - 16.0, 36.0);
    p.button(row, 14.0, id);
    p.label(row.skip_left(12.0), text, theme::CAPTION, theme::muted(), Align::Left);
    p.glyph(rect(row.right() - 34.0, row.y, 28.0, row.h), '\u{E8A7}', 12.0, theme::muted());
}

// Sound.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundId {
    Mute,
    Slider,
    Device(usize),
    MuteProgram(usize),
    Program(usize),
    Quick,
    Settings,
}

pub struct Sound {
    audio: Rc<Audio>,
    owner: Rc<dyn Owner>,
    devices: RefCell<Vec<Device>>,
    programs: RefCell<Vec<Program>>,
}

/// One that plays something, or could.
struct Program {
    session: Session,
    name: String,
    icon: Option<Icon>,
}

/// More have to be looked up in the settings.
const PROGRAMS: usize = 6;
const PROGRAM_HEIGHT: f32 = 44.0;

fn programs() -> Vec<Program> {
    let sessions = rs_system::audio::sessions()
        .inspect_err(|error| tracing::warn!(%error, "no list of programs with sound"))
        .unwrap_or_default();
    let known = sessions.into_iter().take(PROGRAMS).map(|session| {
        if session.system {
            return Program { session, name: "System sounds".into(), icon: None };
        }
        let path = process_path(session.process);
        let icon = path.as_deref().and_then(|path| {
            let own = rs_ui::shell::borrowed_icon(path);
            image::from_shell_item(own.as_deref().unwrap_or(path), 40).ok().map(Icon::from)
        });
        let name = path.as_deref().and_then(app_name);
        Program { session, name: name.unwrap_or_else(|| "Unknown program".into()), icon }
    });
    known.collect()
}

fn app_name(path: &str) -> Option<String> {
    description(path).or_else(|| Some(std::path::Path::new(path).file_stem()?.to_str()?.to_owned()))
}

impl Sound {
    pub const WIDTH: f32 = 340.0;

    pub fn new(audio: Rc<Audio>, owner: Rc<dyn Owner>) -> Self {
        let devices = RefCell::new(audio.list());
        Self { audio, owner, devices, programs: RefCell::new(programs()) }
    }

    pub fn height(&self) -> f32 {
        let programs = self.programs.borrow().len();
        let programs = if programs > 0 { 44.0 + programs as f32 * PROGRAM_HEIGHT } else { 0.0 };
        self.programs_top() + programs + 48.0
    }

    /// Below the devices.
    fn programs_top(&self) -> f32 {
        let count = self.devices.borrow().len();
        108.0 + if count > 0 { 38.0 + count as f32 * 40.0 } else { 0.0 }
    }

    /// The line of a program that its loudness is set on.
    fn program_track(&self, index: usize, width: f32) -> Rect {
        let y = self.programs_top() + 36.0 + index as f32 * PROGRAM_HEIGHT;
        rect(PADDING + 144.0, y, width - 2.0 * PADDING - 144.0 - 36.0, PROGRAM_HEIGHT)
    }

    fn slide_program(&self, hwnd: HWND, index: usize, x: f32) {
        let track = self.program_track(index, Self::WIDTH);
        let level = ((x - track.x - 9.0) / (track.w - 18.0)).clamp(0.0, 1.0);
        if let Some(program) = self.programs.borrow_mut().get_mut(index) {
            program.session.volume = Volume { level, muted: false };
            let change = rs_system::audio::set_session;
            if let Err(error) = change(program.session.process, Some(level), Some(false)) {
                tracing::warn!(%error, "could not change the volume of a program");
            }
        }
        request_repaint(hwnd);
    }

    fn mute_program(&self, index: usize) {
        if let Some(program) = self.programs.borrow_mut().get_mut(index) {
            let muted = !program.session.volume.muted;
            program.session.volume.muted = muted;
            let change = rs_system::audio::set_session;
            if let Err(error) = change(program.session.process, None, Some(muted)) {
                tracing::warn!(%error, "could not mute a program");
            }
        }
    }

    /// Icon, name, line and number of each program.
    fn draw_programs(&self, p: &mut Painter<'_, SoundId>) {
        let programs = self.programs.borrow();
        if programs.is_empty() {
            return;
        }
        let (width, top) = (p.area().w, self.programs_top());
        p.divider(0.0, top + 2.0, width);
        let head = rect(PADDING, top + 8.0, width, 28.0);
        p.label(head, "Volume mixer", theme::CAPTION_STRONG, theme::muted(), Align::Left);
        for (index, program) in programs.iter().enumerate() {
            let track = self.program_track(index, width);
            let Volume { level, muted } = program.session.volume;
            let icon = rect(PADDING - 4.0, track.y, 32.0, track.h).middle(32.0, 32.0);
            p.button(icon, 14.0, SoundId::MuteProgram(index));
            let faded = if muted { 0.35 } else { 1.0 };
            match &program.icon {
                Some(image) => p.icon(icon.middle(20.0, 20.0), image, faded),
                None => p.glyph(icon, '\u{E767}', 16.0, theme::accent().alpha(faded)),
            }
            let name = rect(icon.right() + 8.0, track.y, track.x - icon.right() - 14.0, track.h);
            let color = if muted { theme::faint() } else { theme::text() };
            p.label(name, &program.name, theme::CAPTION, color, Align::Left);
            let id = SoundId::Program(index);
            let line = rect(track.x, track.center().1 - 2.0, track.w, 4.0);
            p.zone(track, id);
            p.fill(line, 2.0, theme::disabled());
            let shown = p.spring(("program", index), level, Feel::SNAPPY);
            let x = track.x + 9.0 + (track.w - 18.0) * shown;
            let ink = if muted { theme::faint() } else { theme::accent() };
            p.fill(Rect { w: x - track.x, ..line }, 2.0, ink);
            let held = p.spring(("program knob", index), f32::from(p.is_held(&id)), Feel::BOUNCY);
            p.knob(rect(x, track.y, 0.0, track.h).middle(17.0 + 4.0 * held, 17.0), held);
            let number = rect(track.right() + 4.0, track.y, 32.0, track.h);
            let text = format!("{:.0}", if muted { 0.0 } else { level * 100.0 });
            p.label(number, &text, theme::CAPTION, theme::muted(), Align::Right);
        }
    }

    /// The default device or the list changed.
    pub fn refresh(&self) {
        self.devices.replace(self.audio.list());
    }

    fn track(width: f32) -> Rect {
        rect(PADDING + 44.0, 58.0, width - 2.0 * PADDING - 44.0 - 44.0, 36.0)
    }

    fn slide(&self, hwnd: HWND, x: f32) {
        let track = Self::track(Self::WIDTH);
        self.audio.set_level(((x - track.x - 9.0) / (track.w - 18.0)).clamp(0.0, 1.0));
        request_repaint(hwnd);
    }
}

impl View for Sound {
    type Id = SoundId;

    fn draw(&self, p: &mut Painter<'_, SoundId>) {
        p.background();
        let area = p.area();
        title(p, "Sound");
        back_button(p, SoundId::Quick);
        let volume = self.audio.volume();
        let shown = volume.unwrap_or(Volume { level: 0.0, muted: true });
        let mute = rect(PADDING - 4.0, 58.0, 36.0, 36.0);
        p.button(mute, 18.0, SoundId::Mute);
        p.glyph(mute, shown.glyph(), 18.0, theme::text());

        let track = Self::track(area.w);
        let touch = p.zone(track, SoundId::Slider);
        let line = rect(track.x, track.center().1 - 3.0, track.w, 6.0);
        p.fill(line, 3.0, theme::disabled());
        let x = track.x + 9.0 + (track.w - 18.0) * p.spring("level", shown.level, Feel::SNAPPY);
        let color = if shown.muted { theme::faint() } else { theme::accent() };
        p.fill(Rect { w: x - track.x, ..line }, 3.0, color);
        let held = f32::from(touch.pressed || p.is_held(&SoundId::Slider));
        let grown = p.spring("knob", held, Feel::BOUNCY);
        let size = (20.0 + 6.0 * grown, 20.0 - 2.0 * grown);
        let knob = rect(x, track.y, 0.0, track.h).middle(size.0, size.1);
        p.knob(knob, grown);
        let percent = rect(track.right() + 6.0, track.y, 38.0, track.h);
        let text = shown.percent().to_string();
        p.label(percent, &text, theme::BODY, theme::text(), Align::Right);

        let devices = self.devices.borrow();
        if !devices.is_empty() {
            p.divider(0.0, 106.0, area.w);
            let head = rect(PADDING, 112.0, area.w, 28.0);
            p.label(head, "Output device", theme::CAPTION_STRONG, theme::muted(), Align::Left);
        }
        for (index, device) in devices.iter().enumerate() {
            let row = rect(8.0, 142.0 + index as f32 * 40.0, area.w - 16.0, 38.0);
            p.button(row, 14.0, SoundId::Device(index));
            if device.current {
                p.glass(row, 14.0, 0.8);
                p.fill(rect(row.x, row.center().1 - 8.0, 3.0, 16.0), 1.5, theme::accent());
            }
            let glyph = if is_headset(&device.name) { '\u{E7F6}' } else { '\u{E7F5}' };
            p.glyph(rect(row.x + 10.0, row.y, 24.0, row.h), glyph, 15.0, theme::text());
            let name = row.skip_left(46.0).skip_right(10.0);
            p.label(name, &device.name, theme::BODY, theme::text(), Align::Left);
        }
        self.draw_programs(p);
        footer(p, "Sound settings", SoundId::Settings);
    }

    fn input(&self, hwnd: HWND, input: Input<SoundId>) {
        match input {
            Input::Click { id: SoundId::Mute, .. } => self.audio.toggle_mute(),
            Input::Click { id: SoundId::Device(index), .. } => {
                let id = self.devices.borrow().get(index).map(|device| device.id.clone());
                if let Some(Err(error)) = id.map(|id| self.audio.select(&id)) {
                    tracing::warn!(%error, "could not switch the sound device");
                }
            }
            Input::Click { id: SoundId::MuteProgram(index), .. } => self.mute_program(index),
            Input::Click { id: SoundId::Quick, .. } => self.owner.act(Act::Open(Panel::Quick)),
            Input::Click { id: SoundId::Settings, .. } => {
                self.owner.launch("ms-settings:sound");
                self.owner.dismiss();
            }
            Input::Press { id: Some(SoundId::Slider), at, .. }
            | Input::Move { held: Some(SoundId::Slider), at } => self.slide(hwnd, at.0),
            Input::Release { held: Some(SoundId::Slider), .. } => sounds::play(sounds::VOLUME),
            Input::Press { id: Some(SoundId::Program(index)), at, .. }
            | Input::Move { held: Some(SoundId::Program(index)), at } => {
                self.slide_program(hwnd, index, at.0);
            }
            Input::Wheel { notches, .. } => self.audio.step(notches),
            _ => return,
        }
        request_repaint(hwnd);
    }

    fn outside(&self, _: HWND) {
        self.owner.dismiss();
    }

    fn message(&self, _: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        dismissal(&*self.owner, msg, w)
    }
}

fn is_headset(name: &str) -> bool {
    let name = name.to_lowercase();
    ["head", "ear", "buds", "airpods"].iter().any(|word| name.contains(word))
}

// Network.

#[derive(Debug, Clone, PartialEq, Hash)]
pub enum NetworkId {
    Radio,
    Network(String),
    Connect,
    Disconnect,
    Password,
    Quick,
    /// Which programs use it.
    Users,
    Settings,
}

pub struct NetworkCard {
    owner: Rc<dyn Owner>,
    adapters: Vec<Adapter>,
    wifi: Option<Wifi>,
    networks: RefCell<Vec<WifiNetwork>>,
    /// The network that shows its buttons.
    open: RefCell<Option<String>>,
    password: Field,
    problem: Cell<bool>,
}

const ADAPTER_HEIGHT: f32 = 64.0;
const NETWORK_HEIGHT: f32 = 44.0;
const SHOWN_NETWORKS: usize = 7;
const SCAN_TIMER: usize = 1;

impl NetworkCard {
    pub const WIDTH: f32 = 340.0;

    pub fn new(owner: Rc<dyn Owner>) -> Self {
        let wifi = Wifi::open();
        if let Some(wifi) = &wifi {
            wifi.scan();
        }
        let networks = RefCell::new(wifi.as_ref().map(Wifi::networks).unwrap_or_default());
        Self {
            owner,
            adapters: adapters(),
            wifi,
            networks,
            open: RefCell::default(),
            password: {
                let field = Field::default();
                field.hide(true);
                field
            },
            problem: Cell::new(false),
        }
    }

    /// Follows new scan results. Only while the card is open.
    pub fn watch(&self, hwnd: HWND) {
        if self.wifi.is_some() {
            // SAFETY: our own live window; no callback is passed.
            unsafe { SetTimer(Some(hwnd), SCAN_TIMER, 2500, None) };
        }
    }

    pub fn height(&self) -> f32 {
        let adapters = self.adapters.len().clamp(1, 2) as f32 * ADAPTER_HEIGHT;
        let wifi = if self.wifi.is_some() {
            44.0 + SHOWN_NETWORKS as f32 * NETWORK_HEIGHT + 46.0
        } else {
            0.0
        };
        56.0 + adapters + wifi + 40.0 + 48.0
    }

    fn draw_adapter(&self, p: &mut Painter<'_, NetworkId>, adapter: &Adapter, y: f32) {
        let card = rect(12.0, y, p.area().w - 24.0, ADAPTER_HEIGHT - 8.0);
        p.card(card, 14.0);
        let glyph = if adapter.wifi { '\u{E701}' } else { '\u{E839}' };
        p.glyph(rect(card.x + 12.0, card.y, 28.0, card.h), glyph, 20.0, theme::accent());
        let text = card.skip_left(52.0).skip_right(12.0);
        let line = |index: f32, h: f32| Rect { y: card.y + 8.0 + index, h, ..text };
        p.label(line(0.0, 20.0), &adapter.name, theme::STRONG, theme::text(), Align::Left);
        let state = if adapter.gateway.is_some() { "Connected" } else { "No internet route" };
        let state = match adapter.speed.as_str() {
            "" => state.to_owned(),
            speed => format!("{state}, {speed}"),
        };
        p.label(line(19.0, 18.0), &state, theme::CAPTION, theme::muted(), Align::Left);
    }

    fn draw_wifi(&self, p: &mut Painter<'_, NetworkId>, wifi: &Wifi, top: f32) {
        let width = p.area().w;
        let head = rect(PADDING, top, width - 2.0 * PADDING, 36.0);
        p.label(head, "Wi-Fi", theme::STRONG, theme::text(), Align::Left);
        let on = wifi.is_on();
        let switch = rect(head.right() - 42.0, top, 42.0, 36.0);
        p.switch(switch, on, NetworkId::Radio);

        let mut y = top + 40.0;
        let open = self.open.borrow();
        for network in self.networks.borrow().iter().take(SHOWN_NETWORKS) {
            let row = rect(8.0, y, width - 16.0, NETWORK_HEIGHT - 2.0);
            y += NETWORK_HEIGHT;
            p.button(row, 14.0, NetworkId::Network(network.name.clone()));
            let glyph = match network.signal {
                0..=25 => '\u{E872}',
                26..=50 => '\u{E873}',
                51..=75 => '\u{E874}',
                _ => '\u{E701}',
            };
            let color = if network.connected { theme::accent() } else { theme::text() };
            p.glyph(rect(row.x + 10.0, row.y, 24.0, row.h), glyph, 16.0, color);
            let state = match (network.connected, network.known, network.secured) {
                (true, ..) => "Connected",
                (_, true, _) => "Saved",
                (_, _, true) => "Secured",
                _ => "Open",
            };
            let text = row.skip_left(46.0).skip_right(12.0);
            p.label(text, state, theme::CAPTION, theme::faint(), Align::Right);
            p.label(text.skip_right(76.0), &network.name, theme::BODY, theme::text(), Align::Left);
            if open.as_deref() == Some(network.name.as_str()) {
                self.draw_connect(p, network, rect(8.0, y, width - 16.0, 42.0));
                y += 46.0;
            }
        }
    }

    fn draw_connect(&self, p: &mut Painter<'_, NetworkId>, network: &WifiNetwork, row: Rect) {
        let (id, label) = if network.connected {
            (NetworkId::Disconnect, "Disconnect")
        } else {
            (NetworkId::Connect, "Connect")
        };
        let button = rect(row.right() - 100.0, row.y + 4.0, 96.0, 32.0);
        let color = p.plain(button, id, theme::accent());
        p.label(button, label, theme::BODY, color, Align::Center);
        if network.secured && !network.known {
            let field = rect(row.x + 4.0, row.y + 4.0, row.w - 112.0, 32.0);
            p.card(field, 14.0);
            p.zone(field, NetworkId::Password);
            let hint = if self.problem.get() { "Check the password" } else { "Password" };
            self.password.draw(p, field.inset(10.0, 0.0), theme::BODY, hint, true);
        }
    }

    fn connect(&self) {
        let open = self.open.borrow().clone();
        let network =
            self.networks.borrow().iter().find(|known| Some(&known.name) == open.as_ref()).cloned();
        let (Some(wifi), Some(network)) = (&self.wifi, network) else { return };
        let password = self.password.text();
        let password = (network.secured && !network.known).then_some(password.as_str());
        if password.is_some_and(|password| password.len() < 8) {
            self.password.set("");
            return self.problem.set(true);
        }
        match wifi.connect(&network, password) {
            Ok(()) => _ = self.open.take(),
            Err(error) => {
                tracing::warn!(%error, "could not connect");
                self.password.set("");
                self.problem.set(true);
            }
        }
    }
}

impl View for NetworkCard {
    type Id = NetworkId;

    fn draw(&self, p: &mut Painter<'_, NetworkId>) {
        p.background();
        title(p, "Network");
        back_button(p, NetworkId::Quick);
        let mut y = 54.0;
        for adapter in self.adapters.iter().take(2) {
            self.draw_adapter(p, adapter, y);
            y += ADAPTER_HEIGHT;
        }
        if self.adapters.is_empty() {
            let area = rect(12.0, y, p.area().w - 24.0, ADAPTER_HEIGHT - 8.0);
            p.card(area, 14.0);
            p.label(area, "Not connected", theme::BODY, theme::muted(), Align::Center);
            y += ADAPTER_HEIGHT;
        }
        if let Some(wifi) = &self.wifi {
            self.draw_wifi(p, wifi, y);
        }
        let area = p.area();
        let row = rect(8.0, area.h - 86.0, area.w - 16.0, 36.0);
        p.button(row, 14.0, NetworkId::Users);
        p.glyph(rect(row.x + 8.0, row.y, 24.0, row.h), '\u{E9D9}', 15.0, theme::text());
        let text = "Who uses the network?";
        p.label(row.skip_left(40.0), text, theme::BODY, theme::text(), Align::Left);
        footer(p, "Network settings", NetworkId::Settings);
    }

    fn input(&self, hwnd: HWND, input: Input<NetworkId>) {
        let Input::Click { id, .. } = input else { return };
        match id {
            NetworkId::Users => {
                crate::actions::share_foreground_right();
                let program = rs_ui::shell::task_manager();
                // That of Windows cannot be told what to show.
                let arguments = if program.ends_with("rs-tasks.exe") { "--network" } else { "" };
                if let Err(error) = rs_ui::shell::launch_with(&program, arguments) {
                    tracing::warn!(%error, "no task manager");
                }
                self.owner.dismiss();
            }
            NetworkId::Settings => {
                self.owner.launch("ms-settings:network");
                self.owner.dismiss();
            }
            NetworkId::Quick => self.owner.act(Act::Open(Panel::Quick)),
            NetworkId::Radio => {
                if let Some(wifi) = &self.wifi
                    && let Err(error) = wifi.switch(!wifi.is_on())
                {
                    tracing::warn!(%error, "could not switch Wi-Fi");
                }
            }
            NetworkId::Network(name) => {
                self.password.set("");
                self.problem.set(false);
                let mut open = self.open.borrow_mut();
                *open = if open.as_ref() == Some(&name) { None } else { Some(name) };
            }
            NetworkId::Connect => self.connect(),
            NetworkId::Disconnect => {
                if let Some(Err(error)) = self.wifi.as_ref().map(Wifi::disconnect) {
                    tracing::warn!(%error, "could not disconnect");
                }
                self.open.replace(None);
            }
            NetworkId::Password => {}
        }
        request_repaint(hwnd);
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if let Some(result) = dismissal(&*self.owner, msg, w) {
            // SAFETY: our own window.
            let _ = unsafe { KillTimer(Some(hwnd), SCAN_TIMER) };
            return Some(result);
        }
        match msg {
            WM_TIMER if w.0 == SCAN_TIMER => {
                if let Some(wifi) = &self.wifi {
                    self.networks.replace(wifi.networks());
                }
            }
            WM_KEYDOWN if VIRTUAL_KEY(w.0 as u16) == VK_RETURN => self.connect(),
            WM_KEYDOWN if self.password.key(VIRTUAL_KEY(w.0 as u16)) != Reaction::Ignored => {}
            WM_CHAR => _ = self.password.character(w.0 as u16),
            _ => return None,
        }
        request_repaint(hwnd);
        Some(LRESULT(0))
    }
}

// Hidden tray icons.

pub struct Overflow {
    tray: Rc<Tray>,
    owner: Rc<dyn Owner>,
    /// Programs whose icons are on the bar itself.
    shown: Vec<String>,
    hovered: Cell<Option<IconId>>,
    pressed: Cell<Option<(f32, f32)>>,
    /// An icon on its way to the bar.
    ghost: RefCell<Option<Ghost>>,
}

const TRAY_COLUMNS: usize = 5;
const TRAY_CELL: f32 = 36.0;
const TRAY_IMAGE: f32 = 16.0;
const TRAY_FOOTER: f32 = 26.0;

impl Overflow {
    pub fn new(tray: Rc<Tray>, owner: Rc<dyn Owner>, shown: Vec<String>) -> Self {
        Self {
            tray,
            owner,
            shown,
            hovered: Cell::new(None),
            pressed: Cell::new(None),
            ghost: RefCell::default(),
        }
    }

    fn icons(&self) -> Vec<TrayIcon> {
        let mut icons = self.tray.icons();
        icons.retain(|icon| !self.shown.contains(&icon.program));
        icons
    }

    pub fn size(&self) -> (f32, f32) {
        let count = self.icons().len().max(1);
        let columns = count.clamp(4, TRAY_COLUMNS);
        let rows = count.div_ceil(TRAY_COLUMNS);
        (columns as f32 * TRAY_CELL + 16.0, rows as f32 * TRAY_CELL + 10.0 + TRAY_FOOTER)
    }
}

impl View for Overflow {
    type Id = IconId;

    fn draw(&self, p: &mut Painter<'_, IconId>) {
        p.background();
        let area = p.area();
        let icons = self.icons();
        // A few icons stand in the middle.
        let columns = icons.len().clamp(1, TRAY_COLUMNS);
        let left = (area.w - columns as f32 * TRAY_CELL) / 2.0;
        for (index, icon) in icons.iter().enumerate() {
            let (column, row) = ((index % TRAY_COLUMNS) as f32, (index / TRAY_COLUMNS) as f32);
            let cell = rect(left + column * TRAY_CELL, 6.0 + row * TRAY_CELL, TRAY_CELL, TRAY_CELL)
                .inset(2.0, 2.0);
            let touch = p.button(cell, 10.0, icon.id);
            let late = 0.2 + 0.08 * (column + row * 1.5);
            let pop = p.spring_from(("pop", &icon.id), -late, 1.0, Feel::BOUNCY).max(0.0);
            let lift = f32::from(touch.hovered) - 1.5 * f32::from(touch.pressed);
            let lift = p.spring(("lift", &icon.id), lift, Feel::BOUNCY);
            let size = TRAY_IMAGE * pop * (1.0 + 0.12 * lift);
            if let Some(image) = &icon.icon {
                p.icon(cell.middle(size, size), image, pop.min(1.0));
            }
        }
        let bottom = area.h - TRAY_FOOTER;
        p.divider(10.0, bottom, area.w - 20.0);
        let name = rect(8.0, bottom, area.w - 16.0, TRAY_FOOTER);
        let hovered = self.hovered.get();
        let tip = icons.iter().find(|icon| Some(icon.id) == hovered).map(|icon| icon.tip.as_str());
        let text = match tip.and_then(|tip| tip.lines().next()) {
            Some(text) if !text.is_empty() => text,
            _ if icons.is_empty() => "No hidden icons",
            _ => "Drag one to the taskbar",
        };
        p.label(name, text, theme::SMALL, theme::muted(), Align::Center);
    }

    fn input(&self, hwnd: HWND, input: Input<IconId>) {
        match input {
            Input::Hover(id) => {
                self.hovered.set(id);
                request_repaint(hwnd);
            }
            Input::Press { id: Some(id), button: Button::Left, at, count } => {
                self.pressed.set(Some(at));
                if count == 2 {
                    self.tray.click(id, Click::Double);
                }
            }
            Input::Move { at, held: Some(id) } => {
                if let Some(ghost) = &*self.ghost.borrow() {
                    return ghost.follow();
                }
                let far = self
                    .pressed
                    .get()
                    .is_some_and(|from| (at.0 - from.0).hypot(at.1 - from.1) > 8.0);
                if far && let Some(icon) = self.icons().into_iter().find(|icon| icon.id == id) {
                    self.ghost.replace(Ghost::new(icon.icon, '\u{E712}', "").ok());
                }
            }
            Input::Release { held: Some(id), button: Button::Left, .. } => {
                self.pressed.set(None);
                if self.ghost.take().is_some()
                    && let Some(icon) = self.icons().into_iter().find(|icon| icon.id == id)
                {
                    self.owner.act(Act::DropIcon(icon.program));
                }
            }
            // One that was dragged is not opened.
            Input::Click { .. } if self.ghost.borrow().is_some() => {}
            Input::Click { id, button: Button::Left, .. } => self.tray.click(id, Click::Left),
            Input::Click { id, button: Button::Right, .. } => self.tray.click(id, Click::Right),
            _ => {}
        }
    }

    fn outside(&self, _: HWND) {
        self.owner.dismiss();
    }

    fn message(&self, _: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        dismissal(&*self.owner, msg, w)
    }
}

#[cfg(test)]
mod tests {
    use rs_ui::view::{ViewOptions, ViewWindow};
    use windows::Win32::Foundation::RECT;

    use super::*;
    use crate::{
        calendar::{self, Calendar},
        clips::{Clips, ClipsCard, Content},
        emoji::EmojiCard,
        layouts::Layouts,
        notices::{List, Notices, Toast, tests::sample},
        quick::Quick,
    };

    struct Nobody;

    impl Owner for Nobody {
        fn dismiss(&self) {}

        fn launch(&self, _: &str) {}

        fn act(&self, _: Act) {}
    }

    fn picture<V: View>(view: V, size: (f32, f32), file: &std::path::Path) {
        let place = RECT { left: 0, top: 0, right: size.0 as i32, bottom: size.1 as i32 };
        let options = ViewOptions::popup("rs-bar-card-test", place, 1.0);
        let window = ViewWindow::create(&options, Rc::new(view)).unwrap();
        window.save_picture(file).unwrap();
    }

    /// Reads the real sound devices and adapters, and changes nothing.
    #[test]
    #[ignore = "needs a folder for the pictures"]
    fn pictures() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let folder = std::path::PathBuf::from(std::env::var("RS_PICTURES").unwrap());
        let owner: Rc<dyn Owner> = Rc::new(Nobody);
        let audio = Rc::new(Audio::start(HWND::default(), 0, 0).unwrap());
        let sound = Sound::new(audio, Rc::clone(&owner));
        let size = (Sound::WIDTH, sound.height());
        picture(sound, size, &folder.join("card-sound.bmp"));
        let network = NetworkCard::new(Rc::clone(&owner));
        let size = (NetworkCard::WIDTH, network.height());
        picture(network, size, &folder.join("card-network.bmp"));
        let calendar = Calendar::new(Rc::clone(&owner), vec![("London".into(), "6:41 PM".into())]);
        let size = (calendar::WIDTH, calendar.height());
        picture(calendar, size, &folder.join("card-calendar.bmp"));
        let audio = Rc::new(Audio::start(HWND::default(), 0, 0).unwrap());
        let quick = Quick::new(Rc::clone(&owner), Some(audio), true, false, Some("80%".into()));
        quick.set_playing(Some(crate::media::Playing {
            title: "A song".into(),
            artist: "Somebody".into(),
            running: true,
        }));
        let size = (Quick::WIDTH, quick.height());
        picture(quick, size, &folder.join("card-quick.bmp"));
        let size = (Layouts::WIDTH, Layouts::HEIGHT);
        picture(Layouts(Rc::clone(&owner)), size, &folder.join("card-layouts.bmp"));
        let size = (EmojiCard::WIDTH, EmojiCard::HEIGHT);
        picture(EmojiCard::new(Rc::clone(&owner)), size, &folder.join("card-emoji.bmp"));
        let clips = Rc::new(Clips::default());
        let picture_of = rs_ui::image::Image::new(400, 200, vec![0xff20_80c0; 80_000]);
        clips.add(crate::clips::remember(&picture_of).unwrap());
        clips.add(Content::Text("مرحبا، هذا نص منسوخ".into()));
        clips.add(Content::Text("cargo build --release\ncargo test".into()));
        let size = (ClipsCard::WIDTH, ClipsCard::HEIGHT);
        picture(
            ClipsCard::new(Rc::clone(&owner), clips, true),
            size,
            &folder.join("card-clips.bmp"),
        );
        let notices = Rc::new(Notices::default());
        notices.add(sample("Omar", "Did you see the new version? It looks great."));
        let toast = notices.add(sample(
            "Download finished",
            "setup.zip is in your folder. Click \
            to open it, or keep on working and find it later.",
        ));
        let toast = Toast::new(Rc::clone(&owner), toast);
        let size = (Toast::WIDTH, toast.height());
        picture(toast, size, &folder.join("card-toast.bmp"));
        let list = List::new(owner, notices, false);
        let size = (List::WIDTH, list.height());
        picture(list, size, &folder.join("card-notices.bmp"));
    }
}
