//! Quick settings (Win+A), and the card that shows a level while its keys are pressed.

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    rc::Rc,
};

use rs_ui::{
    geometry::{Rect, rect},
    motion::Feel,
    painter::{Align, Painter},
    shell, theme,
    view::{Input, View, request_repaint},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, GENERIC_READ, HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING,
        },
        System::IO::DeviceIoControl,
    },
    core::w,
};

use crate::{
    audio::{Audio, Volume},
    flyouts::{Act, Owner, dismissal},
    media::{Key, Playing},
    netinfo::{Wifi, adapters},
    sounds,
};

/// The brightness of the built-in screen of a laptop, from 0 to 100.
pub struct Panel(HANDLE);

const QUERY_BRIGHTNESS: u32 = 0x0023_0498;
const SET_BRIGHTNESS: u32 = 0x0023_049c;
/// For mains and battery alike.
const BOTH: u8 = 3;

impl Panel {
    pub fn open() -> Option<Self> {
        // SAFETY: a static name; the handle is closed by `Drop`.
        let handle = unsafe {
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
            let flags = FILE_FLAGS_AND_ATTRIBUTES(0);
            let access = GENERIC_READ.0;
            CreateFileW(w!(r"\\.\LCD"), access, share, None, OPEN_EXISTING, flags, None).ok()?
        };
        let panel = Self(handle);
        // On a computer without such a screen the device is there, but does not answer.
        panel.brightness().map(|_| panel)
    }

    pub fn brightness(&self) -> Option<u8> {
        let mut answer = [0u8; 3];
        self.call(QUERY_BRIGHTNESS, None, Some(&mut answer))?;
        let [policy, mains, battery] = answer;
        Some(if policy == 2 { battery } else { mains }.min(100))
    }

    pub fn set(&self, percent: u8) {
        let percent = percent.clamp(1, 100);
        if self.call(SET_BRIGHTNESS, Some(&[BOTH, percent, percent]), None).is_none() {
            tracing::warn!("could not change the brightness");
        }
    }

    fn call(&self, code: u32, send: Option<&[u8; 3]>, get: Option<&mut [u8; 3]>) -> Option<()> {
        let mut returned = 0;
        // SAFETY: both buffers come with their real sizes and outlive the call.
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                send.map(|bytes| bytes.as_ptr().cast::<c_void>()),
                send.map_or(0, |bytes| bytes.len() as u32),
                get.as_ref().map(|bytes| bytes.as_ptr().cast_mut().cast::<c_void>()),
                get.as_ref().map_or(0, |bytes| bytes.len() as u32),
                Some(&mut returned),
                None,
            )
        }
        .ok()
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        // SAFETY: opened by `open` and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Tile(usize),
    Mute,
    Volume,
    Brightness,
    Media(Key),
    /// The card with all networks.
    Networks,
    /// The card with devices and programs.
    Sounds,
    Settings,
    /// To explorer.exe for a while, or back.
    Switch,
}

enum Does {
    Wifi,
    Night,
    Quiet,
    Snip,
    /// Opens something and closes the card.
    Open(&'static str),
}

const TILES: [(char, &str, Does); 9] = [
    ('\u{E701}', "Wi-Fi", Does::Wifi),
    ('\u{E702}', "Bluetooth", Does::Open("ms-settings:bluetooth")),
    ('\u{F08C}', "Night light", Does::Night),
    ('\u{E708}', "Do not disturb", Does::Quiet),
    ('\u{F7ED}', "Screenshot", Does::Snip),
    ('\u{EBC6}', "Project", Does::Open("DisplaySwitch.exe")),
    ('\u{E88A}', "Hotspot", Does::Open("ms-settings:network-mobilehotspot")),
    ('\u{E945}', "Power", Does::Open("ms-settings:powersleep")),
    ('\u{E776}', "Accessibility", Does::Open("ms-settings:easeofaccess")),
];

pub struct Quick {
    owner: Rc<dyn Owner>,
    audio: Option<Rc<Audio>>,
    wifi: Option<Wifi>,
    /// Without Wi-Fi: whether a cable is connected.
    wired: bool,
    panel: Option<Panel>,
    brightness: Cell<u8>,
    night: Cell<bool>,
    quiet: Cell<bool>,
    battery: Option<String>,
    playing: RefCell<Option<Playing>>,
}

const TILE_HEIGHT: f32 = 78.0;
const SLIDER: f32 = 46.0;
const MEDIA: f32 = 66.0;

impl Quick {
    pub const WIDTH: f32 = 372.0;

    pub fn new(
        owner: Rc<dyn Owner>,
        audio: Option<Rc<Audio>>,
        night: bool,
        quiet: bool,
        battery: Option<String>,
    ) -> Self {
        let panel = Panel::open();
        let brightness = panel.as_ref().and_then(Panel::brightness).unwrap_or(0);
        Self {
            owner,
            audio,
            wifi: Wifi::open(),
            wired: !adapters().is_empty(),
            panel,
            brightness: Cell::new(brightness),
            night: Cell::new(night),
            quiet: Cell::new(quiet),
            battery,
            playing: RefCell::default(),
        }
    }

    /// The answer about the music comes a moment after the card has opened.
    pub fn set_playing(&self, playing: Option<Playing>) {
        self.playing.replace(playing);
    }

    pub fn height(&self) -> f32 {
        let sliders = f32::from(self.audio.is_some()) + f32::from(self.panel.is_some());
        // Room for the music is always there, so that nothing jumps.
        14.0 + 3.0 * TILE_HEIGHT + 6.0 + sliders * SLIDER + MEDIA + 48.0
    }

    fn is_on(&self, tile: &Does) -> bool {
        match tile {
            Does::Wifi => self.wifi.as_ref().map_or(self.wired, Wifi::is_on),
            Does::Night => self.night.get(),
            Does::Quiet => self.quiet.get(),
            Does::Snip | Does::Open(_) => false,
        }
    }

    fn press(&self, tile: &Does) {
        match tile {
            Does::Wifi => match &self.wifi {
                Some(wifi) => {
                    if let Err(error) = wifi.switch(!wifi.is_on()) {
                        tracing::warn!(%error, "could not switch Wi-Fi");
                    }
                }
                None => self.owner.act(Act::Open(crate::bar::Panel::Network)),
            },
            Does::Night => {
                self.night.set(!self.night.get());
                self.owner.act(Act::NightLight(self.night.get()));
            }
            Does::Quiet => {
                self.quiet.set(!self.quiet.get());
                self.owner.act(Act::Quiet(self.quiet.get()));
            }
            Does::Snip => self.owner.act(Act::Snip),
            Does::Open(what) => {
                self.owner.launch(what);
                self.owner.dismiss();
            }
        }
    }

    fn slider(&self, p: &mut Painter<'_, Id>, y: f32, glyph: char, level: f32, id: Id) {
        let width = p.area().w;
        let icon = rect(14.0, y + 5.0, 36.0, 36.0);
        if id == Id::Volume {
            p.button(icon, 18.0, Id::Mute);
        }
        p.glyph(icon, glyph, 17.0, theme::text());
        let track = rect(track_left(), y + 5.0, width - track_left() - RIGHT, 36.0);
        p.zone(track, id);
        draw_level(p, track, level, id);
        let number = rect(width - RIGHT + 2.0, track.y, 32.0, track.h);
        let text = format!("{}", (level * 100.0).round());
        p.label(number, &text, theme::BODY, theme::text(), Align::Right);
        if id == Id::Volume {
            let more = rect(width - 48.0, track.y, 34.0, track.h);
            p.button(more, 14.0, Id::Sounds);
            p.glyph(more, '\u{E76C}', 11.0, theme::muted());
        }
    }

    fn draw_media(&self, p: &mut Painter<'_, Id>, y: f32) {
        let card = rect(14.0, y + 4.0, p.area().w - 28.0, MEDIA - 12.0);
        p.card(card, 16.0);
        let playing = self.playing.borrow();
        let Some(playing) = &*playing else {
            p.label(card, "Nothing is playing", theme::CAPTION, theme::faint(), Align::Center);
            return;
        };
        let text = card.skip_left(16.0).skip_right(118.0);
        let title = Rect { h: 20.0, y: card.y + 7.0, ..text };
        p.label(title, &playing.title, theme::STRONG, theme::text(), Align::Left);
        let artist = title.offset(0.0, 20.0);
        p.label(artist, &playing.artist, theme::CAPTION, theme::muted(), Align::Left);
        let middle = if playing.running { '\u{E769}' } else { '\u{E768}' };
        let keys = [(Key::Previous, '\u{E892}'), (Key::PlayPause, middle), (Key::Next, '\u{E893}')];
        for (index, (key, glyph)) in keys.into_iter().enumerate() {
            let x = card.right() - 114.0 + index as f32 * 36.0;
            let place = rect(x, card.center().1 - 16.0, 34.0, 32.0);
            p.button(place, 16.0, Id::Media(key));
            p.glyph(place, glyph, 13.0, theme::text());
        }
    }

    fn slide(&self, id: Id, x: f32) {
        let width = Self::WIDTH - track_left() - RIGHT;
        let level = ((x - track_left() - 9.0) / (width - 18.0)).clamp(0.0, 1.0);
        match (id, &self.audio, &self.panel) {
            (Id::Volume, Some(audio), _) => audio.set_level(level),
            (Id::Brightness, _, Some(panel)) => {
                let percent = (level * 100.0).round() as u8;
                if self.brightness.replace(percent) != percent {
                    panel.set(percent);
                }
            }
            _ => {}
        }
    }
}

/// Next to a line: its number, and the way to more.
const RIGHT: f32 = 84.0;

fn track_left() -> f32 {
    60.0
}

/// A line that is filled up to a knob of glass.
fn draw_level<Id: Clone + PartialEq + std::hash::Hash>(
    p: &mut Painter<'_, Id>,
    track: Rect,
    level: f32,
    name: Id,
) {
    let line = rect(track.x, track.center().1 - 3.0, track.w, 6.0);
    p.fill(line, 3.0, theme::disabled());
    let x = track.x + 9.0 + (track.w - 18.0) * p.spring(("level", &name), level, Feel::SNAPPY);
    p.fill(Rect { w: x - track.x, ..line }, 3.0, theme::accent());
    let held = p.spring(("knob", &name), f32::from(p.is_held(&name)), Feel::BOUNCY);
    let knob = rect(x, track.y, 0.0, track.h).middle(20.0 + 6.0 * held, 20.0 - 2.0 * held);
    p.knob(knob, held);
}

impl View for Quick {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let area = p.area();
        let width = (area.w - 28.0) / 3.0;
        for (index, (glyph, name, does)) in TILES.iter().enumerate() {
            let (column, row) = ((index % 3) as f32, (index / 3) as f32);
            let place = rect(14.0 + column * width, 14.0 + row * TILE_HEIGHT, width, TILE_HEIGHT);
            let key = Rect { h: 44.0, ..place }.inset(4.0, 0.0);
            let on = p.spring(("on", index), f32::from(self.is_on(does)), Feel::SMOOTH);
            p.card(key, 16.0);
            p.tinted_glass(key, 16.0, theme::accent().alpha(0.85), on.clamp(0.0, 1.0));
            p.button(key, 16.0, Id::Tile(index));
            let color = if on > 0.5 { theme::on_accent() } else { theme::text() };
            let wire = matches!(does, Does::Wifi) && self.wifi.is_none();
            let (glyph, name) = if wire { ('\u{E839}', "Ethernet") } else { (*glyph, *name) };
            let mut face = key;
            if matches!(does, Does::Wifi) && self.wifi.is_some() {
                // One half switches, the other one shows the networks.
                face.w = key.w - 34.0;
                let more = Rect { x: face.right(), w: 34.0, ..key };
                p.button(more, 16.0, Id::Networks);
                p.fill(rect(more.x, key.y + 12.0, 1.0, key.h - 24.0), 0.0, color.alpha(0.25));
                p.glyph(more, '\u{E76C}', 10.0, color);
            }
            p.glyph(face, glyph, 17.0, color);
            let text = Rect { y: key.bottom() + 2.0, h: 20.0, ..place };
            p.label(text, name, theme::SMALL, theme::muted(), Align::Center);
        }
        let mut y = 14.0 + 3.0 * TILE_HEIGHT + 6.0;
        if let Some(audio) = &self.audio {
            let volume = audio.volume().unwrap_or(Volume { level: 0.0, muted: true });
            self.slider(p, y, volume.glyph(), volume.level, Id::Volume);
            y += SLIDER;
        }
        if self.panel.is_some() {
            let level = f32::from(self.brightness.get()) / 100.0;
            self.slider(p, y, '\u{E706}', level, Id::Brightness);
            y += SLIDER;
        }
        self.draw_media(p, y);
        p.divider(0.0, area.h - 48.0, area.w);
        if let Some(battery) = &self.battery {
            let text = rect(22.0, area.h - 42.0, 100.0, 36.0);
            p.label(text, battery, theme::CAPTION, theme::muted(), Align::Left);
        }
        // Beside an explorer.exe that is always the shell there is nothing to switch.
        if shell::is_borrowed() || !shell::explorer_is_running() {
            let text = if shell::is_borrowed() { "Back to rs-shell" } else { "Windows Explorer" };
            let width = p.text_width(text, theme::CAPTION) + 42.0;
            let place = rect(area.right() - 56.0 - width, area.h - 42.0, width, 36.0);
            p.button(place, 14.0, Id::Switch);
            p.glyph(rect(place.x + 12.0, place.y, 14.0, place.h), '\u{E7A7}', 13.0, theme::text());
            let words = place.skip_left(32.0);
            p.label(words, text, theme::CAPTION, theme::text(), Align::Left);
        }
        let place = rect(area.right() - 50.0, area.h - 42.0, 40.0, 36.0);
        p.button(place, 14.0, Id::Settings);
        p.glyph(place, '\u{E713}', 14.0, theme::text());
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        match input {
            Input::Click { id, .. } => match id {
                Id::Tile(index) => self.press(&TILES[index].2),
                Id::Mute => {
                    if let Some(audio) = &self.audio {
                        audio.toggle_mute();
                    }
                }
                Id::Media(key) => {
                    if key == Key::PlayPause
                        && let Some(playing) = &mut *self.playing.borrow_mut()
                    {
                        playing.running = !playing.running;
                    }
                    self.owner.act(Act::Media(key));
                }
                Id::Networks => self.owner.act(Act::Open(crate::bar::Panel::Network)),
                Id::Sounds => self.owner.act(Act::Open(crate::bar::Panel::Sound)),
                Id::Settings => {
                    self.owner.launch("ms-settings:");
                    self.owner.dismiss();
                }
                Id::Switch => {
                    self.owner.launch(shell::SWITCH);
                    self.owner.dismiss();
                }
                Id::Volume | Id::Brightness => {}
            },
            Input::Press { id: Some(id @ (Id::Volume | Id::Brightness)), at, .. }
            | Input::Move { held: Some(id @ (Id::Volume | Id::Brightness)), at } => {
                self.slide(id, at.0);
            }
            Input::Release { held: Some(Id::Volume), .. } => sounds::play(sounds::VOLUME),
            Input::Wheel { notches, over: Some(Id::Volume | Id::Mute), .. } => {
                if let Some(audio) = &self.audio {
                    audio.step(notches);
                }
            }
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

/// Shown for a moment while the volume keys are pressed.
pub struct Level {
    pub glyph: Cell<char>,
    pub level: Cell<f32>,
}

impl Level {
    pub const WIDTH: f32 = 236.0;
    pub const HEIGHT: f32 = 46.0;
}

impl View for Level {
    type Id = ();

    fn draw(&self, p: &mut Painter<'_, ()>) {
        p.background();
        let area = p.area();
        p.glyph(rect(10.0, 0.0, 32.0, area.h), self.glyph.get(), 16.0, theme::text());
        let track = rect(48.0, 0.0, area.w - 48.0 - 54.0, area.h);
        let line = rect(track.x, track.center().1 - 2.5, track.w, 5.0);
        p.fill(line, 2.5, theme::disabled());
        let level = p.spring("level", self.level.get(), Feel::SNAPPY).clamp(0.0, 1.0);
        p.fill(Rect { w: line.w * level, ..line }, 2.5, theme::accent());
        let text = format!("{}", (self.level.get() * 100.0).round());
        let number = rect(area.right() - 50.0, 0.0, 34.0, area.h);
        p.label(number, &text, theme::BODY, theme::text(), Align::Right);
    }

    fn input(&self, _: HWND, _: Input<()>) {}
}
