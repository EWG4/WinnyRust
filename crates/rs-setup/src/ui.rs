//! The window: what it looks like at the left, what one can choose at the right.

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
};

use anyhow::Context;
use rs_ipc::config::{Design, Palette, UiConfig};
use rs_ui::{
    frame::{self, Control},
    geometry::{Color, Rect, rect},
    glass::Edge,
    image::{self, Icon},
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Button, Input, View, ViewOptions, ViewWindow, fade, request_repaint},
    window::run_message_loop,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{
            GetKeyState, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB,
            VK_UP,
        },
        WindowsAndMessaging::{
            HTCAPTION, HTCLIENT, ICON_BIG, ICON_SMALL, KillTimer, PostMessageW, PostQuitMessage,
            SW_SHOW, SendMessageW, SetForegroundWindow, SetTimer, ShowWindow, WM_APP, WM_CLOSE,
            WM_DESTROY, WM_KEYDOWN, WM_NCHITTEST, WM_SETICON, WM_TIMER, WS_EX_APPWINDOW,
            WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
        },
    },
};

use crate::work::{self, Choice};

const SIZE: (f32, f32) = (880.0, 560.0);
const TITLE_BAR: f32 = 48.0;
const WM_APP_NEWS: u32 = WM_APP + 1;
const CLOSE_TIMER: usize = 1;
const PICTURE: &[u8] = include_bytes!("../icon.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Id {
    Control(Control),
    Option(usize),
    Install,
    Cancel,
}

enum News {
    Progress(f32, &'static str),
    Finished(Result<(), String>),
}

#[derive(Debug, Clone, PartialEq)]
enum Stage {
    Choosing,
    Working,
    Done,
    Failed(String),
}

struct Setup {
    hwnd: Cell<HWND>,
    choice: Cell<Choice>,
    /// An older version is the desktop right now.
    running: bool,
    stage: RefCell<Stage>,
    progress: Cell<(f32, &'static str)>,
    /// What the keyboard is on. `None` until somebody uses it.
    focus: Cell<Option<usize>>,
    controls: RefCell<[Rect; 2]>,
    logo: Option<Icon>,
    news: OnceCell<Receiver<News>>,
    sender: Sender<News>,
}

/// `HWND` in a message to our own window.
#[derive(Clone, Copy)]
struct Target(isize);

impl Target {
    fn tell(self) {
        let window = HWND(self.0 as *mut _);
        // SAFETY: posting from another thread is allowed; no pointers are passed.
        let _ = unsafe { PostMessageW(Some(window), WM_APP_NEWS, WPARAM(0), LPARAM(0)) };
    }
}

pub fn run() -> anyhow::Result<()> {
    // Always the calm black look, whatever the installed copy uses.
    let look = UiConfig { design: Design::Soft, palette: Palette::Graphite, ..Default::default() };
    theme::apply(&look);
    let screen = Screen::at(cursor());
    let (width, height) = (screen.px(SIZE.0), screen.px(SIZE.1));
    let left = screen.work.left + (screen.work.right - screen.work.left - width) / 2;
    let top = screen.work.top + (screen.work.bottom - screen.work.top - height) / 2;
    let options = ViewOptions {
        class: "rs-setup",
        title: "Install WinnyRust",
        rect: RECT { left, top, right: left + width, bottom: top + height },
        scale: screen.scale,
        style: WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU,
        ex_style: WS_EX_APPWINDOW,
        edge: Edge::Window,
    };
    let setup = Rc::new(Setup::new(work::current(), work::is_running()));
    let window =
        ViewWindow::create(&options, Rc::clone(&setup)).context("could not create the window")?;
    let hwnd = window.hwnd();
    setup.hwnd.set(hwnd);
    if let Ok(picture) = image::decode(PICTURE) {
        for (kind, size) in [(ICON_BIG, 48), (ICON_SMALL, 20)] {
            if let Ok(icon) = image::to_hicon(&picture.resize(size, size)) {
                let icon = Some(LPARAM(icon.0 as isize));
                // SAFETY: our own live window. The icon stays until the process ends.
                unsafe { SendMessageW(hwnd, WM_SETICON, Some(WPARAM(kind as usize)), icon) };
            }
        }
    }
    window.animate_in(false);
    // SAFETY: our own live window.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    run_message_loop().context("the message loop failed")?;
    Ok(())
}

impl Setup {
    fn new(choice: Choice, running: bool) -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            hwnd: Cell::default(),
            choice: Cell::new(choice),
            running,
            stage: RefCell::new(Stage::Choosing),
            progress: Cell::new((0.0, "")),
            focus: Cell::new(None),
            controls: RefCell::default(),
            logo: image::decode(PICTURE).ok().map(Icon::from),
            news: OnceCell::from(receiver),
            sender,
        }
    }

    /// Title, explanation and state of each option.
    fn options(&self) -> [(char, &'static str, &'static str, bool); 3] {
        let choice = self.choice.get();
        let now = if self.running {
            ("Restart it right away", "The new version takes over. Open programs stay")
        } else {
            ("Start it right away", "Instead of Windows Explorer. Folder windows close")
        };
        [
            (
                '\u{E7E8}',
                "Start with Windows",
                "Your desktop from the next sign-in on",
                choice.sign_in,
            ),
            (
                '\u{E708}',
                "Solar system",
                "A quiet 3D page for a computer that rests",
                choice.solar_system,
            ),
            ('\u{E768}', now.0, now.1, choice.start_now),
        ]
    }

    fn toggle(&self, index: usize) {
        let mut choice = self.choice.get();
        match index {
            0 => choice.sign_in = !choice.sign_in,
            1 => choice.solar_system = !choice.solar_system,
            _ => choice.start_now = !choice.start_now,
        }
        self.choice.set(choice);
        self.repaint();
    }

    fn repaint(&self) {
        request_repaint(self.hwnd.get());
    }

    fn close(&self) {
        // Half an installation helps nobody.
        if *self.stage.borrow() != Stage::Working {
            fade(self.hwnd.get());
        }
    }

    fn install(&self) {
        if *self.stage.borrow() == Stage::Working {
            return;
        }
        self.stage.replace(Stage::Working);
        self.progress.set((0.0, "Unpacking"));
        self.repaint();
        let (choice, sender) = (self.choice.get(), self.sender.clone());
        let target = Target(self.hwnd.get().0 as isize);
        let started = std::thread::Builder::new().name("install".into()).spawn(move || {
            let report = |share, step| {
                let _ = sender.send(News::Progress(share, step));
                target.tell();
            };
            let mut result = work::install(choice, &report);
            if result.is_ok() && choice.start_now {
                result = work::start();
            }
            if let Err(error) = &result {
                tracing::error!("{error:#}");
            }
            let _ = sender.send(News::Finished(result.map_err(|error| format!("{error:#}"))));
            target.tell();
        });
        if let Err(error) = started {
            self.stage.replace(Stage::Failed(error.to_string()));
        }
    }

    fn take_news(&self) {
        let Some(news) = self.news.get() else { return };
        for news in news.try_iter() {
            match news {
                News::Progress(share, step) => self.progress.set((share, step)),
                News::Finished(Ok(())) => {
                    self.stage.replace(Stage::Done);
                    if self.choice.get().start_now {
                        // Long enough to be read. The new desktop is there by then.
                        // SAFETY: our own live window; no callback is passed.
                        unsafe { SetTimer(Some(self.hwnd.get()), CLOSE_TIMER, 2600, None) };
                    }
                }
                News::Finished(Err(text)) => _ = self.stage.replace(Stage::Failed(text)),
            }
        }
        self.repaint();
    }

    fn key(&self, key: VIRTUAL_KEY) -> bool {
        // SAFETY: only reads the state of a key.
        let back = key == VK_UP || key == VK_TAB && unsafe { GetKeyState(VK_SHIFT.0.into()) } < 0;
        let is_choosing = *self.stage.borrow() == Stage::Choosing;
        match key {
            VK_ESCAPE => self.close(),
            VK_TAB | VK_DOWN | VK_UP if is_choosing => {
                let next = match self.focus.get() {
                    None => 0,
                    Some(now) if back => (now + 3) % 4,
                    Some(now) => (now + 1) % 4,
                };
                self.focus.set(Some(next));
            }
            VK_SPACE if is_choosing && self.focus.get().is_some_and(|index| index < 3) => {
                self.toggle(self.focus.get().unwrap_or(0));
            }
            VK_RETURN | VK_SPACE => self.press(Id::Install),
            _ => return false,
        }
        self.repaint();
        true
    }

    fn press(&self, id: Id) {
        let stage = self.stage.borrow().clone();
        match (id, stage) {
            (Id::Control(Control::Close) | Id::Cancel, _) => self.close(),
            (Id::Control(control), _) => frame::press(self.hwnd.get(), control),
            (Id::Option(index), Stage::Choosing) => self.toggle(index),
            (Id::Install, Stage::Choosing | Stage::Failed(_)) => self.install(),
            (Id::Install, Stage::Done) => self.close(),
            _ => {}
        }
    }

    // Drawing.

    fn draw_controls(&self, p: &mut Painter<'_, Id>) {
        let buttons = [(Control::Minimize, '\u{E921}'), (Control::Close, '\u{E8BB}')];
        let mut places = [Rect::default(); 2];
        for (index, (control, glyph)) in buttons.into_iter().enumerate() {
            let place = rect(SIZE.0 - 92.0 + index as f32 * 42.0, 10.0, 38.0, 30.0);
            let touch = p.button(place, 9.0, Id::Control(control));
            let color = if touch.hovered { theme::text() } else { theme::muted() };
            p.glyph(place, glyph, 10.0, color);
            places[index] = place;
        }
        self.controls.replace(places);
    }

    /// A small desktop that follows what is chosen.
    fn draw_scene(&self, p: &mut Painter<'_, Id>, area: Rect) {
        let choice = self.choice.get();
        p.shade(area, 14.0, Color::rgb(0x2c2d32), Color::rgb(0x101012));
        let sky = p.spring("sky", f32::from(choice.solar_system), Feel::SMOOTH).clamp(0.0, 1.0);
        let light = Color::rgb(0xe9e9ec);
        p.clipped(area.inset(1.0, 1.0), |p| {
            // Orbits around a sun in the corner.
            let (x, y) = (area.right() - 74.0, area.y + 58.0);
            let circle = |size: f32| rect(x - size / 2.0, y - size / 2.0, size, size);
            for (index, size) in [58.0, 104.0, 162.0, 236.0].into_iter().enumerate() {
                let size = size * (0.86 + 0.14 * sky);
                p.stroke(circle(size), size / 2.0, light.alpha(0.17 * sky));
                let angle = [2.3f32, 0.5, 2.75, 2.1][index];
                let ball = [5.0, 7.0, 6.0, 10.0][index];
                let at = (x + angle.cos() * size / 2.0, y + angle.sin() * size / 2.0);
                let place = rect(at.0 - ball / 2.0, at.1 - ball / 2.0, ball, ball);
                p.fill(place, ball / 2.0, light.alpha([0.55, 0.8, 0.6, 0.7][index] * sky));
            }
            p.fill(circle(38.0), 19.0, light.alpha(0.10 * sky));
            p.fill(circle(20.0), 10.0, light.alpha(0.95 * sky));
        });
        // A window.
        let window = rect(area.x + 24.0, area.y + 42.0, 146.0, 98.0);
        p.fill(window.offset(0.0, 5.0).inset(-3.0, -2.0), 13.0, Color(0x5000_0000));
        p.fill(window, 10.0, Color::rgb(0x1d1d20));
        p.stroke(window, 10.0, Color::rgb(0x3a3a40));
        for index in 0..3 {
            let dot = rect(window.x + 11.0 + index as f32 * 10.0, window.y + 10.0, 5.0, 5.0);
            p.fill(dot, 2.5, light.alpha(0.35));
        }
        for (index, width) in [92.0, 116.0, 70.0, 104.0].into_iter().enumerate() {
            let line = rect(window.x + 12.0, window.y + 30.0 + index as f32 * 15.0, width, 5.0);
            p.fill(line, 2.5, light.alpha(if index == 1 { 0.5 } else { 0.18 }));
        }
        // The taskbar in three islands.
        let bar = area.bottom() - 34.0;
        let middle = area.center().0;
        for (left, width, dots) in
            [(area.x + 14.0, 40.0, 1), (middle - 58.0, 116.0, 5), (area.right() - 74.0, 60.0, 2)]
        {
            let island = rect(left, bar, width, 24.0);
            p.fill(island, 9.0, Color::rgb(0x101012).alpha(0.92));
            p.stroke(island, 9.0, Color::rgb(0x3a3a40));
            let step = width / dots as f32;
            for index in 0..dots {
                let x = left + step * (index as f32 + 0.5);
                let bright = if index == 1 { 0.95 } else { 0.42 };
                p.fill(rect(x - 5.0, bar + 7.0, 10.0, 10.0), 3.0, light.alpha(bright));
            }
        }
        p.stroke(area, 14.0, Color::rgb(0x3a3a40));
    }

    fn draw_left(&self, p: &mut Painter<'_, Id>) {
        let pane = rect(12.0, 12.0, 368.0, SIZE.1 - 24.0);
        p.fill(pane, 18.0, Color::rgb(0x151517));
        p.stroke(pane, 18.0, Color::rgb(0x27272b));
        if let Some(logo) = &self.logo {
            p.icon(rect(38.0, 38.0, 54.0, 54.0), logo, 1.0);
        }
        p.label(
            rect(106.0, 38.0, 250.0, 32.0),
            "WinnyRust",
            theme::TITLE,
            theme::text(),
            Align::Left,
        );
        let version = format!("Version {}", rs_ipc::version());
        let line = rect(107.0, 70.0, 250.0, 20.0);
        p.label(line, &version, theme::CAPTION, theme::muted(), Align::Left);
        self.draw_scene(p, rect(36.0, 122.0, 320.0, 200.0));
        let facts = [
            ('\u{E945}', "Light", "About 30 MB of memory, no video memory"),
            ('\u{EA18}', "Clean", "No drivers, nothing inside other programs"),
            ('\u{E7A7}', "Way back", "Ctrl+Alt+Shift+Backspace goes back to Windows"),
        ];
        for (index, (glyph, title, text)) in facts.into_iter().enumerate() {
            let row = rect(40.0, 350.0 + index as f32 * 58.0, 320.0, 44.0);
            p.glyph(rect(row.x, row.y, 26.0, row.h), glyph, 17.0, theme::accent());
            let words = row.skip_left(42.0);
            p.label(Rect { h: 22.0, ..words }, title, theme::STRONG, theme::text(), Align::Left);
            let lower = Rect { y: row.y + 21.0, h: 18.0, ..words };
            p.label(lower, text, theme::CAPTION, theme::muted(), Align::Left);
        }
    }

    fn draw_choices(&self, p: &mut Painter<'_, Id>, area: Rect) {
        for (index, (glyph, title, text, on)) in self.options().into_iter().enumerate() {
            let card = rect(area.x, area.y + index as f32 * 86.0, area.w, 76.0);
            let touch = p.button(card, 15.0, Id::Option(index));
            let light = p.spring(("card", index), f32::from(touch.hovered), Feel::SNAPPY);
            p.fill(card, 15.0, theme::blend(theme::surface(), Color::rgb(0x29292d), light));
            let is_chosen = self.focus.get() == Some(index);
            p.stroke(card, 15.0, if is_chosen { theme::accent() } else { theme::line() });
            p.glyph(rect(card.x + 16.0, card.y, 30.0, card.h), glyph, 19.0, theme::accent());
            let words = card.skip_left(62.0).skip_right(76.0);
            let upper = Rect { y: card.y + 16.0, h: 22.0, ..words };
            p.label(upper, title, theme::STRONG, theme::text(), Align::Left);
            let lower = Rect { y: card.y + 38.0, h: 20.0, ..words };
            p.label(lower, text, theme::CAPTION, theme::muted(), Align::Left);
            let switch = rect(card.right() - 62.0, card.y, 44.0, card.h);
            p.switch(switch, on, Id::Option(index));
        }
    }

    fn draw_progress(&self, p: &mut Painter<'_, Id>, area: Rect) {
        let (share, step) = self.progress.get();
        let card = rect(area.x, area.y, area.w, 118.0);
        p.fill(card, 15.0, theme::surface());
        p.stroke(card, 15.0, theme::line());
        let share = p.spring_from("progress", 0.0, share, Feel::SMOOTH).clamp(0.0, 1.0);
        let line = rect(card.x + 24.0, card.y + 28.0, card.w - 48.0, 24.0);
        p.label(line, step, theme::STRONG, theme::text(), Align::Left);
        let percent = format!("{:.0}%", share * 100.0);
        p.label(line, &percent, theme::BODY, theme::muted(), Align::Right);
        let track = rect(line.x, card.y + 74.0, line.w, 8.0);
        p.fill(track, 4.0, theme::well(1.0));
        p.fill(Rect { w: (track.w * share).max(8.0), ..track }, 4.0, theme::accent());
    }

    fn draw_result(&self, p: &mut Painter<'_, Id>, area: Rect, stage: &Stage) {
        let card = rect(area.x, area.y, area.w, 160.0);
        p.fill(card, 15.0, theme::surface());
        p.stroke(card, 15.0, theme::line());
        let (glyph, color, text) = match stage {
            Stage::Failed(text) => ('\u{E783}', theme::danger_text(), text.clone()),
            _ if self.choice.get().start_now => {
                ('\u{E73E}', theme::accent(), "Your new desktop is on its way.".to_owned())
            }
            _ => (
                '\u{E73E}',
                theme::accent(),
                "Open Start and choose Start WinnyRust whenever you like.".to_owned(),
            ),
        };
        let grown = p.spring_from("result", 0.4, 1.0, Feel::BOUNCY);
        p.glyph(rect(card.x, card.y + 22.0, card.w, 44.0), glyph, 34.0 * grown, color);
        let words = rect(card.x + 28.0, card.y + 84.0, card.w - 56.0, 60.0);
        p.paragraph(words, &text, theme::BODY, theme::text(), Align::Center, 3);
    }

    fn draw_button(&self, p: &mut Painter<'_, Id>, place: Rect, text: &str, id: Id, main: bool) {
        let touch = p.zone(place, id);
        let light = f32::from(touch.hovered) - 0.6 * f32::from(touch.pressed);
        let light = p.spring(("button", id), light, Feel::SNAPPY);
        if main {
            let color = theme::blend(theme::accent(), Color::WHITE, 0.25 + 0.5 * light);
            p.fill(place, 14.0, color);
            if self.focus.get() == Some(3) {
                p.stroke(place.inset(-3.0, -3.0), 17.0, theme::accent());
            }
            p.label(place, text, theme::STRONG, Color::rgb(0x101012), Align::Center);
        } else {
            p.fill(place, 14.0, theme::highlight().alpha(0.04 + 0.05 * light));
            p.label(place, text, theme::BODY, theme::muted(), Align::Center);
        }
    }
}

impl View for Setup {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        self.draw_left(p);
        self.draw_controls(p);
        let stage = self.stage.borrow().clone();
        let area = rect(408.0, 0.0, SIZE.0 - 408.0 - 28.0, SIZE.1);
        let (title, text) = match &stage {
            Stage::Choosing if self.running => ("A new version", "Your settings stay as they are."),
            Stage::Choosing => ("Make it yours", "Everything can be changed later in Settings."),
            Stage::Working => ("Installing", "This takes a few seconds."),
            Stage::Done => ("Ready", "WinnyRust is installed."),
            Stage::Failed(_) => ("That did not work", "Something stopped the installation."),
        };
        p.label(rect(area.x, 60.0, area.w, 40.0), title, theme::TITLE, theme::text(), Align::Left);
        let below = rect(area.x + 1.0, 102.0, area.w, 24.0);
        p.label(below, text, theme::BODY, theme::muted(), Align::Left);
        let body = rect(area.x, 152.0, area.w, 260.0);
        match &stage {
            Stage::Choosing => self.draw_choices(p, body),
            Stage::Working => self.draw_progress(p, body),
            other => self.draw_result(p, body, other),
        }
        let buttons = rect(area.x, SIZE.1 - 74.0, area.w, 46.0);
        let main = Rect { x: buttons.right() - 150.0, w: 150.0, ..buttons };
        let other = Rect { x: main.x - 122.0, w: 110.0, ..buttons };
        match &stage {
            Stage::Choosing => {
                let word = if self.running { "Update" } else { "Install" };
                self.draw_button(p, main, word, Id::Install, true);
                self.draw_button(p, other, "Cancel", Id::Cancel, false);
                let words = rect(area.x + 1.0, buttons.y, 165.0, buttons.h);
                let note = "Only for you. No administrator needed.";
                p.paragraph(words, note, theme::CAPTION, theme::faint(), Align::Left, 2);
            }
            Stage::Working => {}
            Stage::Done => self.draw_button(p, main, "Close", Id::Install, true),
            Stage::Failed(_) => {
                self.draw_button(p, main, "Try again", Id::Install, true);
                self.draw_button(p, other, "Close", Id::Cancel, false);
            }
        }
    }

    fn input(&self, _: HWND, input: Input<Id>) {
        match input {
            Input::Click { id, button: Button::Left, .. } => self.press(id),
            Input::Press { .. } => self.focus.set(None),
            Input::Hover(_) => self.repaint(),
            _ => {}
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_NCHITTEST => {
                let hit = frame::hit_test(hwnd, l, TITLE_BAR, &*self.controls.borrow());
                // It has one size, so the edges do nothing.
                let is_title = hit.0 == HTCAPTION as isize;
                return Some(if is_title { hit } else { LRESULT(HTCLIENT as isize) });
            }
            WM_APP_NEWS => self.take_news(),
            WM_KEYDOWN if self.key(VIRTUAL_KEY(w.0 as u16)) => {}
            WM_TIMER if w.0 == CLOSE_TIMER => {
                // SAFETY: our own live window.
                let _ = unsafe { KillTimer(Some(hwnd), CLOSE_TIMER) };
                self.close();
            }
            WM_CLOSE => self.close(),
            // SAFETY: no pointers are passed.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(running: bool) -> (Rc<Setup>, ViewWindow<Setup>) {
        theme::apply(&UiConfig::default());
        // SAFETY: COM for this test thread, for the pictures.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let choice = Choice { sign_in: true, solar_system: true, start_now: true };
        let setup = Rc::new(Setup::new(choice, running));
        let options = ViewOptions {
            class: "rs-setup-test",
            title: "",
            rect: RECT { left: 0, top: 0, right: SIZE.0 as i32, bottom: SIZE.1 as i32 },
            scale: 1.0,
            style: WS_POPUP,
            ex_style: Default::default(),
            edge: Edge::Window,
        };
        let window = ViewWindow::create(&options, Rc::clone(&setup)).unwrap();
        setup.hwnd.set(window.hwnd());
        (setup, window)
    }

    #[test]
    fn choices_with_mouse_and_keyboard() {
        let (setup, window) = window(false);
        window.snapshot().unwrap();
        setup.press(Id::Option(1));
        assert!(!setup.choice.get().solar_system && setup.choice.get().sign_in);
        for key in [VK_TAB, VK_SPACE, VK_DOWN, VK_SPACE] {
            assert!(setup.key(key));
        }
        assert_eq!(
            setup.choice.get(),
            Choice { sign_in: false, solar_system: true, start_now: true }
        );
        setup.key(VK_UP);
        setup.key(VK_UP);
        assert_eq!(setup.focus.get(), Some(3), "around the end");
        // While it works nothing can be changed.
        setup.stage.replace(Stage::Working);
        setup.press(Id::Option(0));
        assert!(!setup.choice.get().sign_in);
    }

    /// `RS_PICTURES=folder cargo test -p rs-setup -- --ignored pictures`
    #[test]
    #[ignore = "needs a folder for the pictures"]
    fn pictures() {
        let folder = std::path::PathBuf::from(std::env::var("RS_PICTURES").unwrap());
        let save = |window: &ViewWindow<Setup>, name: &str| {
            for _ in 0..60 {
                window.snapshot().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            window.save_picture(&folder.join(format!("setup-{name}.bmp"))).unwrap();
        };
        let (setup, window) = window(false);
        save(&window, "choices");
        setup.press(Id::Option(1));
        save(&window, "without");
        setup.stage.replace(Stage::Working);
        setup.progress.set((0.62, "Copying the programs"));
        save(&window, "working");
        setup.stage.replace(Stage::Done);
        save(&window, "done");
        setup
            .stage
            .replace(Stage::Failed("The package is damaged. Please download it again.".into()));
        save(&window, "failed");
    }
}
