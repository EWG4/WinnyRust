//! What every small program needs: a window with a title, remembered places, threads that report
//! back, and pieces to draw with.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
};

use anyhow::Context;
use rs_ui::{
    frame::{self, Control},
    geometry::{Color, Rect, rect},
    glass::Edge,
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter, scroll_offset},
    programs::{self, Program},
    text::Type,
    theme,
    view::{Button, Input, View, ViewOptions, ViewWindow, content_rect, fade, request_repaint},
    window::run_message_loop,
};
use serde::{Serialize, de::DeserializeOwned};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Storage::EnhancedStorage::PKEY_AppUserModel_ID,
        System::{Com::StructuredStorage::PROPVARIANT, DataExchange::COPYDATASTRUCT},
        UI::{
            Input::KeyboardAndMouse::VIRTUAL_KEY,
            Shell::{
                DragAcceptFiles, DragFinish, DragQueryFileW, HDROP,
                PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
            },
            WindowsAndMessaging::{
                FindWindowW, IsIconic, KillTimer, MINMAXINFO, PostMessageW, PostQuitMessage,
                SIZE_MINIMIZED, SW_HIDE, SW_RESTORE, SW_SHOW, SendMessageW, SetForegroundWindow,
                SetTimer, SetWindowTextW, ShowWindow, WM_APP, WM_CHAR, WM_CLOSE, WM_COPYDATA,
                WM_DESTROY, WM_DROPFILES, WM_GETMINMAXINFO, WM_KEYDOWN, WM_NCCALCSIZE,
                WM_NCHITTEST, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WS_EX_APPWINDOW, WS_EX_TOPMOST,
            },
        },
    },
    core::HSTRING,
};

pub const WM_APP_NEWS: u32 = WM_APP + 1;
/// Height of the title bar.
pub const TITLE: f32 = 46.0;

/// Names of what can be clicked. Short words instead of one type for every program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Control(Control),
    Act(&'static str),
    /// One of many.
    Item(&'static str, usize),
    Blank,
}

pub type P<'a> = Painter<'a, Id>;

/// The window, for the program in it.
#[derive(Clone, Copy)]
pub struct Ui {
    pub hwnd: HWND,
}

impl Ui {
    pub fn repaint(&self) {
        request_repaint(self.hwnd);
    }

    pub fn close(&self) {
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    pub fn timer(&self, id: usize, milliseconds: u32) {
        // SAFETY: our own live window, and no callback.
        unsafe { SetTimer(Some(self.hwnd), id, milliseconds, None) };
    }

    pub fn stop_timer(&self, id: usize) {
        // SAFETY: as above. Fails harmlessly if it is not running.
        let _ = unsafe { KillTimer(Some(self.hwnd), id) };
    }

    pub fn is_minimized(&self) -> bool {
        // SAFETY: the handle is passed by value.
        unsafe { IsIconic(self.hwnd) }.as_bool()
    }

    pub fn set_title(&self, title: &str) {
        // SAFETY: the string outlives the call.
        let _ = unsafe { SetWindowTextW(self.hwnd, &HSTRING::from(title)) };
    }

    pub fn come_forward(&self) {
        // SAFETY: our own live window.
        unsafe {
            let show = if self.is_minimized() { SW_RESTORE } else { SW_SHOW };
            let _ = ShowWindow(self.hwnd, show);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }
}

#[allow(unused_variables)]
pub trait App: 'static {
    /// In points.
    fn size(&self) -> (f32, f32);

    /// The window is there but not yet on the screen.
    fn opened(&self, ui: Ui) {}

    /// Files or words from the command line, or from a second start.
    fn arguments(&self, ui: Ui, words: Vec<String>) {}

    /// `area` is what lies below the title.
    fn draw(&self, p: &mut P<'_>, area: Rect);

    fn input(&self, ui: Ui, input: Input<Id>);

    /// Returns whether the key was used.
    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        false
    }

    fn character(&self, ui: Ui, unit: u16) -> bool {
        false
    }

    fn timer(&self, ui: Ui, id: usize) {}

    /// A thread has something in the mailbox.
    fn news(&self, ui: Ui) {}

    fn minimized(&self, ui: Ui, minimized: bool) {}

    fn message(&self, ui: Ui, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        None
    }

    /// The window is about to go. With `false` it only hides, because others still need it.
    fn closing(&self, ui: Ui) -> bool {
        true
    }

    /// Without title and glass sheet, for games and films.
    fn is_bare(&self) -> bool {
        false
    }

    /// Accepts files that are dropped on the window.
    fn takes_files(&self) -> bool {
        false
    }
}

struct Frame<A> {
    app: Rc<A>,
    id: &'static str,
    title: &'static str,
    title_zones: RefCell<Vec<Rect>>,
}

impl<A: App> View for Frame<A> {
    type Id = Id;

    fn draw(&self, p: &mut P<'_>) {
        let area = p.area();
        if self.app.is_bare() {
            p.background();
            self.app.draw(p, area);
            self.title_zones.borrow_mut().clear();
            return;
        }
        p.background_with((area.w.to_bits(), area.h.to_bits()), |p| {
            let sheet = sheet(area);
            p.well(sheet, 18.0, 0.22);
            p.glass(sheet, 18.0, 0.30);
        });
        p.zone(sheet(area), Id::Blank);
        self.app.draw(p, sheet(area));
        let hwnd = self.hwnd();
        let zones = frame::draw_controls(p, frame::is_maximized(hwnd), Id::Control);
        let mut title = rect(18.0, 0.0, area.w - frame::BUTTONS - 30.0, TITLE - 2.0);
        if let Some(icon) = programs::drawn(self.id) {
            p.icon(Rect { w: 20.0, ..title }.middle(20.0, 20.0), &icon, 1.0);
            title = title.skip_left(28.0);
        }
        p.label(title, self.title, theme::CAPTION_STRONG, theme::muted(), Align::Left);
        self.title_zones.replace(zones.to_vec());
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        let ui = Ui { hwnd };
        if let Input::Click { id: Id::Control(control), button: Button::Left, .. } = input {
            if control == Control::Close {
                return ui.close();
            }
            return frame::press(hwnd, control);
        }
        self.app.input(ui, input);
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let ui = Ui { hwnd };
        if let Some(result) = self.app.message(ui, msg, w, l) {
            return Some(result);
        }
        match msg {
            WM_NCCALCSIZE => return frame::calculate(),
            WM_GETMINMAXINFO if self.app.is_bare() && l.0 != 0 => {
                // With its shadow the window is larger than the screen it fills.
                // SAFETY: Windows passes a valid structure with this message.
                unsafe {
                    (*(l.0 as *mut MINMAXINFO)).ptMaxTrackSize = POINT { x: 0x7fff, y: 0x7fff }
                };
            }
            WM_NCHITTEST => {
                let height = if self.app.is_bare() { 0.0 } else { TITLE };
                return Some(frame::hit_test(hwnd, l, height, &self.title_zones.borrow()));
            }
            WM_SIZE => {
                self.app.minimized(ui, w.0 as u32 == SIZE_MINIMIZED);
                return None;
            }
            WM_APP_NEWS => {
                self.app.news(ui);
                ui.repaint();
            }
            WM_TIMER => {
                // The rest belongs to the view itself.
                if w.0 >= 0x1000 {
                    return None;
                }
                self.app.timer(ui, w.0);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if !self.app.key(ui, VIRTUAL_KEY(w.0 as u16)) {
                    return None;
                }
                ui.repaint();
            }
            WM_CHAR => {
                if self.app.character(ui, w.0 as u16) {
                    ui.repaint();
                }
            }
            WM_COPYDATA if l.0 != 0 => {
                // SAFETY: Windows has copied the structure and its data into this process, and
                // both stay valid until the message returns.
                let words = unsafe {
                    let copy = &*(l.0 as *const COPYDATASTRUCT);
                    let bytes = if copy.lpData.is_null() {
                        &[][..]
                    } else {
                        std::slice::from_raw_parts(copy.lpData.cast::<u8>(), copy.cbData as usize)
                    };
                    String::from_utf8_lossy(bytes).into_owned()
                };
                ui.come_forward();
                let words: Vec<String> =
                    words.split('\0').filter(|word| !word.is_empty()).map(str::to_owned).collect();
                self.app.arguments(ui, words);
                ui.repaint();
                return Some(LRESULT(1));
            }
            WM_DROPFILES => {
                self.app.arguments(ui, dropped(HDROP(w.0 as *mut _)));
                ui.repaint();
            }
            WM_CLOSE => {
                if self.app.closing(ui) {
                    fade(hwnd);
                } else {
                    // SAFETY: our own live window.
                    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                }
            }
            WM_DESTROY => gone(),
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

thread_local! {
    static MAIN: Cell<isize> = const { Cell::new(0) };
    /// Windows of this program. It ends with the last one.
    static OPEN: Cell<usize> = const { Cell::new(0) };
}

/// Another window of this program is there.
pub fn came() {
    OPEN.set(OPEN.get() + 1);
}

/// A window has been destroyed.
pub fn gone() {
    OPEN.set(OPEN.get().saturating_sub(1));
    if OPEN.get() == 0 {
        // SAFETY: no pointers are passed.
        unsafe { PostQuitMessage(0) };
    }
}

impl<A: App> Frame<A> {
    fn hwnd(&self) -> HWND {
        HWND(MAIN.get() as *mut _)
    }
}

/// The pane everything lies on.
fn sheet(area: Rect) -> Rect {
    rect(8.0, TITLE, area.w - 16.0, area.h - TITLE - 8.0)
}

fn dropped(list: HDROP) -> Vec<String> {
    // SAFETY: Windows passes a valid list, which is ours to finish. The buffer has room for
    // the length Windows asks for.
    unsafe {
        let count = DragQueryFileW(list, u32::MAX, None);
        let files = (0..count)
            .map(|index| {
                let mut buffer = vec![0u16; DragQueryFileW(list, index, None) as usize + 1];
                let length = DragQueryFileW(list, index, Some(&mut buffer)) as usize;
                String::from_utf16_lossy(&buffer[..length])
            })
            .collect();
        DragFinish(list);
        files
    }
}

/// Hands the words to an instance that already runs.
fn pass_on(class: &str, words: &[String]) -> bool {
    let text = words.join("\0");
    let copy =
        COPYDATASTRUCT { dwData: 1, cbData: text.len() as u32, lpData: text.as_ptr() as *mut _ };
    // SAFETY: the structure and its data outlive the call, which waits for the answer.
    unsafe {
        let Ok(hwnd) = FindWindowW(&HSTRING::from(class), None) else { return false };
        // This process was started by the user and may give that right away.
        let _ = SetForegroundWindow(hwnd);
        let answer = SendMessageW(hwnd, WM_COPYDATA, None, Some(LPARAM(&raw const copy as isize)));
        answer.0 == 1
    }
}

/// Opens the window and stays until it is closed.
pub fn run<A: App>(program: &'static Program, app: A, words: Vec<String>) -> anyhow::Result<()> {
    run_as(program.id, program, app, words, false)
}

/// The same under another name, so that it is not taken for the main window.
pub fn run_as<A: App>(
    name: &str,
    program: &'static Program,
    app: A,
    words: Vec<String>,
    on_top: bool,
) -> anyhow::Result<()> {
    let class = format!("rs-app-{name}");
    if pass_on(&class, &words) {
        return Ok(());
    }
    let screen = Screen::at(cursor());
    let app = Rc::new(app);
    let rect = place(name, app.size(), &screen);
    let frame = Frame {
        app: Rc::clone(&app),
        id: program.id,
        title: program.name,
        title_zones: RefCell::default(),
    };
    let options = ViewOptions {
        class: &class,
        title: program.name,
        rect,
        scale: screen.scale,
        style: frame::STYLE,
        ex_style: if on_top { WS_EX_APPWINDOW | WS_EX_TOPMOST } else { WS_EX_APPWINDOW },
        edge: Edge::Window,
    };
    let window =
        ViewWindow::create(&options, Rc::new(frame)).context("could not create the window")?;
    came();
    let ui = Ui { hwnd: window.hwnd() };
    MAIN.set(ui.hwnd.0 as isize);
    dress(ui.hwnd, program);
    if app.takes_files() {
        // SAFETY: our own live window.
        unsafe { DragAcceptFiles(ui.hwnd, true) };
    }
    app.opened(ui);
    if !words.is_empty() {
        app.arguments(ui, words);
    }
    window.animate_in(false);
    ui.come_forward();
    run_message_loop().context("the message loop failed")?;
    Ok(())
}

/// Icon and identity for the taskbar.
pub fn dress(hwnd: HWND, program: &Program) {
    programs::dress(hwnd, program.id);
    let id = format!("rs-apps.{}", program.id);
    // SAFETY: COM is initialized on this thread and the window is ours.
    let named = unsafe {
        SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd).and_then(|store| {
            store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(id.as_str()))
        })
    };
    if let Err(error) = named {
        tracing::warn!(%error, "no identity for the taskbar");
    }
}

/// Where the window was last, if that is still on a screen.
fn place(id: &str, (width, height): (f32, f32), screen: &Screen) -> RECT {
    #[derive(serde::Deserialize, Default)]
    struct Places(std::collections::BTreeMap<String, [i32; 4]>);
    let work = screen.work;
    if let Some([left, top, width, height]) = load::<Places>("places").0.get(id).copied()
        && width > 100
        && height > 100
        && left >= work.left - width / 2
        && top >= work.top
        && left < work.right - 60
        && top < work.bottom - 60
    {
        return RECT { left, top, right: left + width, bottom: top + height };
    }
    let width = screen.px(width).min(work.right - work.left);
    let height = screen.px(height).min(work.bottom - work.top);
    let left = work.left + (work.right - work.left - width) / 2;
    let top = work.top + (work.bottom - work.top - height) / 2;
    RECT { left, top, right: left + width, bottom: top + height }
}

pub fn remember_place(id: &str, ui: Ui) {
    if frame::is_maximized(ui.hwnd) || ui.is_minimized() {
        return;
    }
    let RECT { left, top, right, bottom } = content_rect(ui.hwnd);
    let mut places: std::collections::BTreeMap<String, [i32; 4]> = load("places");
    places.insert(id.to_owned(), [left, top, right - left, bottom - top]);
    save("places", &places);
}

// Files.

pub fn file(name: &str) -> std::io::Result<PathBuf> {
    let folder = rs_ipc::paths::data_dir()?.join("apps");
    std::fs::create_dir_all(&folder)?;
    Ok(folder.join(name))
}

/// What was saved, or the default.
pub fn load<T: DeserializeOwned + Default>(name: &str) -> T {
    if cfg!(test) {
        return T::default();
    }
    let Ok(file) = file(&format!("{name}.toml")) else { return T::default() };
    let Ok(text) = std::fs::read_to_string(&file) else { return T::default() };
    toml::from_str(&text).unwrap_or_else(|error| {
        tracing::error!(%error, name, "the file is damaged");
        // Kept, because the next save would overwrite it.
        let _ = std::fs::copy(&file, file.with_extension("damaged"));
        T::default()
    })
}

pub fn save<T: Serialize>(name: &str, value: &T) {
    if cfg!(test) {
        return;
    }
    let written = toml::to_string(value).map_err(std::io::Error::other).and_then(|text| {
        let file = file(&format!("{name}.toml"))?;
        // Renamed into place, so that it is never half a file.
        let new = file.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&new, text)?;
        std::fs::rename(&new, &file)
    });
    if let Err(error) = written {
        tracing::error!(%error, name, "could not save");
    }
}

// Threads.

/// Results of threads, read in [`App::news`].
pub struct Mailbox<T> {
    sender: Sender<T>,
    receiver: Receiver<T>,
}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self { sender, receiver }
    }
}

/// Reports from a thread, as often as it likes.
pub struct Post<T> {
    sender: Sender<T>,
    target: isize,
}

impl<T> Clone for Post<T> {
    fn clone(&self) -> Self {
        Self { sender: self.sender.clone(), target: self.target }
    }
}

impl<T> Post<T> {
    /// `false` when nobody listens any more.
    pub fn send(&self, news: T) -> bool {
        let sent = self.sender.send(news).is_ok();
        // SAFETY: posting from another thread is allowed; no pointers involved.
        let posted = unsafe {
            PostMessageW(Some(HWND(self.target as *mut _)), WM_APP_NEWS, WPARAM(0), LPARAM(0))
        };
        sent && posted.is_ok()
    }
}

impl<T: Send + 'static> Mailbox<T> {
    pub fn post(&self, ui: Ui) -> Post<T> {
        Post { sender: self.sender.clone(), target: ui.hwnd.0 as isize }
    }

    pub fn take(&self) -> Option<T> {
        self.receiver.try_recv().ok()
    }

    /// Does something that takes a while on a thread of its own, with COM.
    pub fn work(&self, ui: Ui, work: impl FnOnce(&Post<T>) + Send + 'static) {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
        let post = self.post(ui);
        let started = std::thread::Builder::new().name("work".into()).spawn(move || {
            // SAFETY: COM for this thread, balanced below.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            work(&post);
            if com.is_ok() {
                // SAFETY: pairs with the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
        });
        if let Err(error) = started {
            tracing::error!(%error, "could not start a thread");
        }
    }
}

// Pieces.

/// A list that is longer than its place.
#[derive(Default)]
pub struct Scroll {
    offset: Cell<f32>,
    /// Area and content of the last frame.
    shape: Cell<(Rect, f32)>,
}

impl Scroll {
    pub fn to(&self, offset: f32) {
        let (area, content) = self.shape.get();
        self.offset.set(offset.min(content - area.h).max(0.0));
    }

    pub fn wheel(&self, notches: f32) {
        self.to(self.offset.get() - notches * 90.0);
    }

    pub fn drag(&self, y: f32) {
        let (area, content) = self.shape.get();
        self.to(scroll_offset(area, y, content));
    }

    /// Draws `body` with the top of the list at the `y` it gets.
    pub fn draw(
        &self,
        p: &mut P<'_>,
        area: Rect,
        content: f32,
        name: &'static str,
        body: impl FnOnce(&mut P<'_>, f32),
    ) {
        self.shape.set((area, content));
        self.to(self.offset.get());
        let offset = p.spring((name, "scroll"), self.offset.get(), Feel::SNAPPY);
        p.clipped(area, |p| body(p, area.y - offset));
        p.scroll_bar(area, offset, content, Id::Act(name));
    }
}

/// A button with a sign, words, or both.
pub fn button(p: &mut P<'_>, area: Rect, glyph: Option<char>, text: &str, id: Id) {
    let color = p.plain(area, id, theme::text());
    words(p, area, glyph, text, color);
}

/// The one that matters most.
pub fn main_button(p: &mut P<'_>, area: Rect, glyph: Option<char>, text: &str, id: Id) {
    let color = p.plain(area, id, theme::accent());
    words(p, area, glyph, text, color);
}

fn words(p: &mut P<'_>, area: Rect, glyph: Option<char>, text: &str, color: Color) {
    let kind = theme::CAPTION_STRONG;
    let width = p.text_width(text, kind);
    match glyph {
        Some(glyph) if text.is_empty() => p.glyph(area, glyph, 14.0, color),
        Some(glyph) => {
            let all = width + 22.0;
            let left = area.center().0 - all / 2.0;
            p.glyph(rect(left, area.y, 14.0, area.h), glyph, 13.0, color);
            p.label(rect(left + 22.0, area.y, width + 2.0, area.h), text, kind, color, Align::Left);
        }
        None => _ = p.label(area, text, kind, color, Align::Center),
    }
}

/// A row of choices, one of which is chosen.
pub fn tabs(p: &mut P<'_>, area: Rect, names: &[&str], chosen: usize, name: &'static str) {
    let width = area.w / names.len().max(1) as f32;
    let place =
        |index: usize| rect(area.x + index as f32 * width, area.y, width, area.h).inset(3.0, 3.0);
    let drop = p.glide(name, place(chosen));
    let line = rect(drop.x, drop.bottom() - 1.0, drop.w, 2.0).middle(28.0, 2.0);
    p.fill(line, 1.0, theme::accent());
    for (index, text) in names.iter().enumerate() {
        let touch = p.zone(place(index), Id::Item(name, index));
        let bright = index == chosen || touch.hovered;
        let color = if bright { theme::text() } else { theme::muted() };
        p.label(place(index), text, theme::CAPTION_STRONG, color, Align::Center);
    }
}

/// A place at the side of a window for one of its pages.
pub fn side_row(p: &mut P<'_>, area: Rect, glyph: char, text: &str, chosen: bool, id: Id) {
    let light = p.spring(("side", id), f32::from(chosen), Feel::SMOOTH);
    p.glass(area, 12.0, 0.9 * light);
    p.button(area, 12.0, id);
    p.glyph(rect(area.x + 8.0, area.y, 24.0, area.h), glyph, 15.0, theme::text());
    p.label(area.skip_left(40.0).skip_right(8.0), text, theme::BODY, theme::text(), Align::Left);
}

/// In the middle, where there is nothing else to show.
pub fn empty(p: &mut P<'_>, area: Rect, glyph: char, title: &str, text: &str) {
    let (x, y) = area.center();
    p.glyph(rect(x - 40.0, y - 80.0, 80.0, 60.0), glyph, 42.0, theme::faint());
    let line = rect(area.x + 20.0, y - 10.0, area.w - 40.0, 26.0);
    p.label(line, title, theme::STRONG, theme::muted(), Align::Center);
    let line = rect(area.x + 20.0, y + 16.0, area.w - 40.0, 44.0);
    p.paragraph(line, text, theme::CAPTION, theme::faint(), Align::Center, 2);
}

/// A field to write in.
pub fn field(
    p: &mut P<'_>,
    area: Rect,
    field: &rs_ui::field::Field,
    placeholder: &str,
    focused: bool,
    id: Id,
) {
    p.well(area, area.h / 2.0, 0.25);
    p.zone(area, id);
    let glow = p.spring(("field", id), f32::from(focused), Feel::SMOOTH);
    if glow > 0.01 {
        p.stroke(area, area.h / 2.0, theme::accent().alpha(0.8 * glow.clamp(0.0, 1.0)));
    }
    field.draw(p, area.inset(area.h / 2.0, 0.0), FIELD, placeholder, focused);
}

pub const FIELD: Type = theme::BODY;

/// `3 GB`, `12.5 MB`.
pub fn size_text(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["bytes", "KB", "MB", "GB"] {
        if value < 1024.0 {
            let digits = usize::from(unit != "bytes" && value < 100.0);
            return format!("{value:.digits$} {unit}");
        }
        value /= 1024.0;
    }
    format!("{value:.1} TB")
}

/// `1:02:03`, or `2:03`.
pub fn time_text(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Draws an app in a window nobody sees, for tests.
#[cfg(test)]
pub fn picture<A: App>(app: A, name: &str, size: (f32, f32), scale: f32) -> Rc<A> {
    // SAFETY: COM for this test thread.
    let _ = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        )
    };
    let app = Rc::new(app);
    let frame = Frame {
        app: Rc::clone(&app),
        id: "calculator",
        title: "Test",
        title_zones: RefCell::default(),
    };
    let options = ViewOptions {
        class: "rs-app-test",
        title: "Test",
        rect: RECT {
            left: 0,
            top: 0,
            right: (size.0 * scale) as i32,
            bottom: (size.1 * scale) as i32,
        },
        scale,
        style: frame::STYLE,
        ex_style: WS_EX_APPWINDOW,
        edge: Edge::Window,
    };
    let window = ViewWindow::create(&options, Rc::new(frame)).unwrap();
    let still = std::env::var_os("RS_PICTURES");
    for _ in 0..if still.is_some() { 70 } else { 2 } {
        window.snapshot().unwrap();
        if still.is_some() {
            std::thread::sleep(std::time::Duration::from_millis(7));
        }
    }
    if let Some(folder) = still {
        let file = PathBuf::from(folder).join(format!("{name}.bmp"));
        window.save_picture(&file).unwrap();
    }
    app
}
