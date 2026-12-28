//! Our own windows for work on files: how far it is, and what the user has to decide. They belong to
//! the thread that does the work, so the desktop, the file manager and a drop get the same ones.

use std::{
    cell::Cell,
    hash::Hash,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
    time::Duration,
};

use rs_ipc::config::Config;
use rs_ui::{
    geometry::{Rect, rect},
    image::{self, Icon},
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter},
    text::{self, Text, Type},
    theme,
    view::{Input, View, ViewOptions, ViewWindow, fade, request_repaint},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{
            VIRTUAL_KEY, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB,
        },
        WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, MSG, PostQuitMessage, SetForegroundWindow, SetTimer,
            TranslateMessage, WM_DESTROY, WM_KEYDOWN, WM_TIMER,
        },
    },
};

use crate::{
    entry::size_text,
    places,
    transfer::{Progress, Work},
};

// Questions.

/// One of the files that a question is about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    pub path: PathBuf,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Main,
    Danger,
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub glyph: char,
    pub title: String,
    pub text: String,
    pub files: Vec<About>,
    /// The words beside a switch that lets the answer count for the others as well.
    pub rest: Option<String>,
    /// The last one is what Escape means.
    pub choices: Vec<(String, Look)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub choice: usize,
    /// It counts for the others as well.
    pub rest: bool,
}

/// Whoever can answer a question: the user, or a test.
pub trait Asks: Sync {
    fn ask(&self, question: &Question) -> Answer;
}

impl<F: Fn(&Question) -> Answer + Sync> Asks for F {
    fn ask(&self, question: &Question) -> Answer {
        self(question)
    }
}

/// Shows a window and waits.
pub struct User;

impl Asks for User {
    fn ask(&self, question: &Question) -> Answer {
        dress_thread();
        let refused = Answer { choice: question.choices.len().saturating_sub(1), rest: false };
        show(question).unwrap_or(refused)
    }
}

/// Colors are known to each thread by itself.
fn dress_thread() {
    theme::apply_all(&Config::load().unwrap_or_default());
}

const WIDTH: f32 = 468.0;
const PAD: f32 = 22.0;
const SIGN: f32 = 44.0;
const FILE: f32 = 62.0;
const KEY: f32 = 38.0;
const GAP: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    Choice(usize),
    Rest,
}

struct Dialog {
    question: Question,
    icons: Vec<Option<Icon>>,
    /// Heights of the title and the text.
    heights: (f32, f32),
    /// Which one Enter means, and whether somebody uses the keyboard to choose.
    chosen: Cell<usize>,
    by_keyboard: Cell<bool>,
    rest: Cell<bool>,
    answer: Cell<Option<usize>>,
}

fn height_of(words: &str, kind: Type, width: f32, scale: f32, lines: usize) -> f32 {
    if words.is_empty() {
        return 0.0;
    }
    let units: Vec<u16> = words.encode_utf16().collect();
    let layout =
        Text::get().and_then(|text| text.layout(&units, kind, scale, width * scale, lines));
    let height = layout.and_then(|layout| text::metrics(&layout));
    height.map_or(kind.size * 1.4, |metrics| (metrics.height / scale).ceil())
}

impl Dialog {
    fn new(question: &Question, scale: f32) -> Self {
        let width = WIDTH - 2.0 * PAD - SIGN - 14.0;
        let picture = |about: &About| {
            image::from_shell_item(&about.path.display().to_string(), (40.0 * scale) as u32)
                .ok()
                .map(Icon::from)
        };
        Self {
            icons: question.files.iter().map(picture).collect(),
            heights: (
                height_of(&question.title, theme::SUBTITLE, width, scale, 2),
                height_of(&question.text, theme::BODY, width, scale, 5),
            ),
            chosen: Cell::new(0),
            by_keyboard: Cell::new(false),
            rest: Cell::new(false),
            answer: Cell::new(None),
            question: question.clone(),
        }
    }

    fn head(&self) -> f32 {
        let (title, words) = self.heights;
        (title + if words > 0.0 { 4.0 + words } else { 0.0 }).max(SIGN)
    }

    fn height(&self) -> f32 {
        let files = self.question.files.len() as f32;
        let files = if files > 0.0 { GAP + files * (FILE + 8.0) - 8.0 } else { 0.0 };
        let rest = if self.question.rest.is_some() { GAP + 26.0 } else { 0.0 };
        PAD + self.head() + files + rest + GAP + 4.0 + KEY + PAD
    }

    fn step(&self, forward: bool) {
        let count = self.question.choices.len();
        let now = self.chosen.get();
        self.chosen.set(if forward { (now + 1) % count } else { (now + count - 1) % count });
        self.by_keyboard.set(true);
    }

    fn key(&self, key: VIRTUAL_KEY) {
        match key {
            VK_ESCAPE => self.answer.set(Some(self.question.choices.len().saturating_sub(1))),
            VK_RETURN => self.answer.set(Some(self.chosen.get())),
            VK_TAB | VK_RIGHT => self.step(true),
            VK_LEFT => self.step(false),
            VK_SPACE if self.question.rest.is_some() => self.rest.set(!self.rest.get()),
            _ => {}
        }
    }
}

impl View for Dialog {
    type Id = Part;

    fn draw(&self, p: &mut Painter<'_, Part>) {
        p.background();
        let danger = self.question.choices.iter().any(|(_, look)| *look == Look::Danger);
        let color = if danger { theme::danger() } else { theme::accent() };
        let sign = rect(PAD, PAD, SIGN, SIGN);
        p.fill(sign, SIGN / 2.0, color.alpha(0.16));
        let ink = if danger { theme::danger_text() } else { theme::accent() };
        p.glyph(sign, self.question.glyph, 19.0, ink);
        let (title, words) = self.heights;
        let x = PAD + SIGN + 14.0;
        let width = WIDTH - PAD - x;
        let mut y = PAD + (self.head() - title - if words > 0.0 { words + 4.0 } else { 0.0 }) / 2.0;
        let place = rect(x, y, width, title);
        p.paragraph(place, &self.question.title, theme::SUBTITLE, theme::text(), Align::Left, 2);
        y += title + 4.0;
        let place = rect(x, y, width, words);
        p.paragraph(place, &self.question.text, theme::BODY, theme::muted(), Align::Left, 5);
        y = PAD + self.head();
        if !self.question.files.is_empty() {
            y += GAP;
        }
        for (about, icon) in self.question.files.iter().zip(&self.icons) {
            let row = rect(PAD, y, WIDTH - 2.0 * PAD, FILE);
            p.well(row, 14.0, 0.35);
            if let Some(icon) = icon {
                p.icon(rect(row.x + 12.0, row.y + 11.0, 40.0, 40.0), icon, 1.0);
            }
            let text = rect(row.x + 64.0, row.y + 10.0, row.w - 78.0, 21.0);
            p.label(text, &about.title, theme::STRONG, theme::text(), Align::Left);
            let below = text.offset(0.0, 21.0);
            p.label(below, &about.detail, theme::CAPTION, theme::muted(), Align::Left);
            y += FILE + 8.0;
        }
        if let Some(words) = &self.question.rest {
            y += if self.question.files.is_empty() { GAP } else { GAP - 8.0 };
            let row = rect(PAD, y, WIDTH - 2.0 * PAD, 26.0);
            p.switch(rect(row.x, row.y, 42.0, 26.0), self.rest.get(), Part::Rest);
            p.label(row.skip_left(54.0), words, theme::BODY, theme::text(), Align::Left);
            p.zone(row, Part::Rest);
        }
        let mut right = WIDTH - PAD;
        let y = self.height() - PAD - KEY;
        // The most likely one is at the edge.
        for (index, (words, look)) in self.question.choices.iter().enumerate() {
            let width = (p.text_width(words, theme::STRONG) + 34.0).max(88.0);
            let key = rect(right - width, y, width, KEY);
            right -= width + 10.0;
            let ink = match look {
                Look::Main => {
                    p.fill(key, 13.0, theme::accent());
                    theme::on_accent()
                }
                Look::Danger => {
                    p.fill(key, 13.0, theme::danger());
                    theme::on(theme::danger())
                }
                Look::Plain => {
                    p.raised(key, 13.0, 0.75);
                    theme::text()
                }
            };
            p.button(key, 13.0, Part::Choice(index));
            p.label(key, words, theme::STRONG, ink, Align::Center);
            if self.by_keyboard.get() && self.chosen.get() == index {
                p.stroke(key.inset(-3.0, -3.0), 16.0, theme::text());
            }
        }
    }

    fn input(&self, hwnd: HWND, input: Input<Part>) {
        match input {
            Input::Click { id: Part::Choice(index), .. } => self.answer.set(Some(index)),
            Input::Click { id: Part::Rest, .. } => {
                self.rest.set(!self.rest.get());
                request_repaint(hwnd);
            }
            _ => {}
        }
    }
}

fn window(question: &Question, at: POINT) -> windows::core::Result<ViewWindow<Dialog>> {
    let screen = Screen::at(at);
    let dialog = Dialog::new(question, screen.scale);
    let (width, height) = (screen.px(WIDTH), screen.px(dialog.height()));
    let work = screen.work;
    let left = work.left + (work.right - work.left - width) / 2;
    // A little above the middle, where one looks.
    let top = work.top + (work.bottom - work.top - height) * 2 / 5;
    let place = RECT { left, top, right: left + width, bottom: top + height };
    let options = ViewOptions {
        title: &question.title,
        ..ViewOptions::popup("rs-question", place, screen.scale).round(22.0).focused()
    };
    ViewWindow::create(&options, Rc::new(dialog))
}

fn show(question: &Question) -> Option<Answer> {
    let window = window(question, cursor())
        .inspect_err(|error| tracing::error!(%error, "could not ask"))
        .ok()?;
    window.animate_in(true);
    window.show();
    let hwnd = window.hwnd();
    // SAFETY: our own live window.
    let _ = unsafe { SetForegroundWindow(hwnd) };
    let dialog = Rc::clone(window.view());
    let mut msg = MSG::default();
    while dialog.answer.get().is_none() {
        // SAFETY: `msg` is a valid out-pointer; dispatching a message we just received is sound.
        unsafe {
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                return None;
            }
            if msg.message == WM_KEYDOWN && msg.hwnd == hwnd {
                dialog.key(VIRTUAL_KEY(msg.wParam.0 as u16));
                request_repaint(hwnd);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // This thread goes back to work and would not let it fade.
    drop(window);
    let choice = dialog.answer.get()?;
    Some(Answer { choice, rest: dialog.rest.get() })
}

// Progress.

pub const CARD: (f32, f32) = (372.0, 92.0);
/// Most is over before anybody could read about it.
pub const PATIENCE: Duration = Duration::from_millis(350);

/// What can be pressed on a card, from the right.
pub struct Keys<Id> {
    pub stop: Id,
    /// Not everything can wait.
    pub pause: Id,
    pub hide: Option<Id>,
}

fn noun(files: usize) -> &'static str {
    if files == 1 { "file" } else { "files" }
}

fn time_left(seconds: f32) -> String {
    match seconds as u64 {
        0..=4 => "A few seconds left".into(),
        seconds @ 5..=59 => format!("{seconds} seconds left"),
        seconds @ 60..=3599 => format!("{} min left", seconds.div_ceil(60)),
        seconds => format!("{} h {} min left", seconds / 3600, seconds % 3600 / 60),
    }
}

fn title(progress: &Progress) -> String {
    let files = progress.files.load(Relaxed);
    let to = || places::folder_name(&progress.to);
    let count = match files {
        0 => "files".to_owned(),
        files => format!("{files} {}", noun(files)),
    };
    match progress.work {
        Work::Copy => format!("Copying {count} to {}", to()),
        Work::Move => format!("Moving {count} to {}", to()),
        Work::Recycle => format!("Moving {count} to the Recycle Bin"),
        Work::Delete => format!("Deleting {count}"),
        Work::Restore => format!("Putting {count} back"),
    }
}

/// How far something is. The same in the file manager and in a window of its own.
pub fn draw<Id: Clone + PartialEq + Hash>(
    p: &mut Painter<'_, Id>,
    card: Rect,
    progress: &Progress,
    keys: Keys<Id>,
) {
    let elapsed = progress.working().as_secs_f32();
    let paused = progress.paused.load(Relaxed);
    let files = progress.files.load(Relaxed);
    let done = progress.files_done.load(Relaxed);
    let share = progress.share();
    let is_transfer = matches!(progress.work, Work::Copy | Work::Move);
    let mut from_right = 40.0;
    let mut key = |p: &mut Painter<'_, Id>, id: Id, glyph: char| {
        let key = rect(card.right() - from_right, card.y + 6.0, 30.0, 30.0);
        p.button(key, 10.0, id);
        p.glyph(key, glyph, 12.0, theme::text());
        from_right += 34.0;
    };
    key(p, keys.stop, '\u{E711}');
    if is_transfer {
        key(p, keys.pause, if paused { '\u{E768}' } else { '\u{E769}' });
    }
    if let Some(hide) = keys.hide {
        key(p, hide, '\u{E70D}');
    }
    let text = rect(card.x + 16.0, card.y + 10.0, card.w - from_right + 10.0, 22.0);
    p.label(text, &title(progress), theme::STRONG, theme::text(), Align::Left);
    let line = rect(card.x + 16.0, card.y + 46.0, card.w - 32.0, 6.0);
    p.fill(line, 3.0, theme::line());
    let shown = p.spring(("share", progress.started), share, Feel::SMOOTH).clamp(0.0, 1.0);
    let color = if paused { theme::faint() } else { theme::accent() };
    p.fill(Rect { w: (line.w * shown).max(6.0), ..line }, 3.0, color);
    let below = rect(line.x, line.bottom() + 8.0, line.w, 20.0);
    let bytes = progress.bytes_done.load(Relaxed) as f32;
    let state = if progress.asking.load(Relaxed) {
        "Waiting for your answer".to_owned()
    } else if paused {
        "Paused".to_owned()
    } else if is_transfer && bytes > 0.0 {
        let speed = size_text((bytes / elapsed.max(0.1)) as u64);
        format!("{:.0}%   {speed}/s   {done} of {files}", share * 100.0)
    } else {
        format!("{:.0}%", share * 100.0)
    };
    p.label(below, &state, theme::CAPTION, theme::muted(), Align::Left);
    if !paused && !progress.asking.load(Relaxed) && share > 0.02 {
        let left = time_left(elapsed / share * (1.0 - share));
        p.label(below, &left, theme::CAPTION, theme::muted(), Align::Right);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Pause,
    Stop,
    Hide,
}

struct Card(Arc<Progress>);

impl View for Card {
    type Id = Key;

    fn draw(&self, p: &mut Painter<'_, Key>) {
        p.background();
        let keys = Keys { stop: Key::Stop, pause: Key::Pause, hide: Some(Key::Hide) };
        draw(p, rect(0.0, 0.0, CARD.0, CARD.1), &self.0, keys);
    }

    fn input(&self, hwnd: HWND, input: Input<Key>) {
        if let Input::Click { id, .. } = input {
            match id {
                Key::Pause => _ = self.0.paused.fetch_xor(true, Relaxed),
                Key::Stop => self.0.cancelled.store(true, Relaxed),
                // It goes on.
                Key::Hide => fade(hwnd),
            }
            request_repaint(hwnd);
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_TIMER => {
                if self.0.finished.load(Relaxed) {
                    fade(hwnd);
                } else {
                    request_repaint(hwnd);
                }
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                // SAFETY: no pointers are passed.
                unsafe { PostQuitMessage(0) };
                None
            }
            _ => None,
        }
    }
}

/// Which places on the screen are taken. Cards are above each other.
static TAKEN: Mutex<Vec<bool>> = Mutex::new(Vec::new());

struct Seat(usize);

impl Seat {
    fn take() -> Self {
        let Ok(mut taken) = TAKEN.lock() else { return Self(0) };
        let free = taken.iter().position(|taken| !taken).unwrap_or(taken.len());
        if free == taken.len() {
            taken.push(true);
        } else {
            taken[free] = true;
        }
        Self(free)
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        if let Ok(mut taken) = TAKEN.lock()
            && let Some(place) = taken.get_mut(self.0)
        {
            *place = false;
        }
    }
}

/// Shows how far it is in the corner of the screen, on a thread of its own, if it takes long enough
/// for that.
pub fn watch(progress: &Arc<Progress>) {
    let progress = Arc::clone(progress);
    let work = move || {
        while progress.started.elapsed() < PATIENCE || progress.asking.load(Relaxed) {
            if progress.finished.load(Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if progress.finished.load(Relaxed) {
            return;
        }
        dress_thread();
        let seat = Seat::take();
        if let Err(error) = follow(&progress, seat.0) {
            tracing::warn!(%error, "nobody sees how far it is");
        }
    };
    if let Err(error) = std::thread::Builder::new().name("progress".into()).spawn(work) {
        tracing::warn!(%error, "could not start a thread");
    }
}

fn follow(progress: &Arc<Progress>, seat: usize) -> windows::core::Result<()> {
    const TICK: u32 = 80;
    let screen = Screen::at(cursor());
    let (width, height, gap) = (screen.px(CARD.0), screen.px(CARD.1), screen.px(14.0));
    let right = screen.work.right - gap;
    let bottom = screen.work.bottom - gap - seat as i32 * (height + gap);
    let place = RECT { left: right - width, top: bottom - height, right, bottom };
    let options = ViewOptions::popup("rs-progress", place, screen.scale).round(18.0);
    let window = ViewWindow::create(&options, Rc::new(Card(Arc::clone(progress))))?;
    window.animate_in(false);
    window.show();
    // SAFETY: our own live window; no callback is passed.
    unsafe { SetTimer(Some(window.hwnd()), 1, TICK, None) };
    // `fade` destroys it, which ends the loop.
    let _ = rs_ui::window::run_message_loop()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> Question {
        let file = |title: &str, detail: &str| About {
            path: r"C:\Windows\notepad.exe".into(),
            title: title.into(),
            detail: detail.into(),
        };
        Question {
            glyph: '\u{E8C8}',
            title: "\u{201c}report.docx\u{201d} is already there".into(),
            text: "Documents has a file with the same name.".into(),
            files: vec![
                file("The one you copy", "1.4 MB   28/12/2026 18:03   newer"),
                file("The one that is there", "1.2 MB   21/11/2026 09:40"),
            ],
            rest: Some("The same for the other 5".into()),
            choices: vec![
                ("Replace".into(), Look::Main),
                ("Keep both".into(), Look::Plain),
                ("Skip".into(), Look::Plain),
                ("Stop".into(), Look::Plain),
            ],
        }
    }

    #[test]
    fn keys_choose_an_answer() {
        let dialog = Dialog::new(&question(), 1.0);
        dialog.key(VK_RIGHT);
        dialog.key(VK_SPACE);
        dialog.key(VK_RETURN);
        assert_eq!((dialog.answer.get(), dialog.rest.get()), (Some(1), true));
        dialog.key(VK_LEFT);
        dialog.key(VK_LEFT);
        dialog.key(VK_RETURN);
        assert_eq!(dialog.answer.get(), Some(3), "round the corner");
        dialog.key(VK_ESCAPE);
        assert_eq!(dialog.answer.get(), Some(3), "Escape is the last one");
    }

    /// The real windows, answered by a key.
    #[test]
    #[ignore = "shows windows on the screen for a moment"]
    fn the_user_is_asked() {
        use windows::{
            Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW},
            core::{PCWSTR, w},
        };
        let presses = std::thread::spawn(|| {
            for _ in 0..200 {
                std::thread::sleep(Duration::from_millis(20));
                // SAFETY: static strings; posting takes no pointers.
                let found = unsafe { FindWindowW(w!("rs-question"), PCWSTR::null()) };
                if let Ok(hwnd) = found {
                    std::thread::sleep(Duration::from_millis(400));
                    for key in [VK_RIGHT, VK_RETURN] {
                        // SAFETY: as above.
                        let _ = unsafe {
                            PostMessageW(
                                Some(hwnd),
                                WM_KEYDOWN,
                                WPARAM(usize::from(key.0)),
                                LPARAM(0),
                            )
                        };
                    }
                    return true;
                }
            }
            false
        });
        let progress = Arc::new(Progress::new(Work::Copy, r"C:\Users".into()));
        watch(&progress);
        assert_eq!(User.ask(&question()), Answer { choice: 1, rest: false });
        assert!(presses.join().unwrap());
        let card = || {
            // SAFETY: static strings.
            unsafe { FindWindowW(w!("rs-progress"), PCWSTR::null()) }.is_ok()
        };
        let becomes = |wanted: bool| {
            (0..150).any(|_| {
                std::thread::sleep(Duration::from_millis(20));
                card() == wanted
            })
        };
        assert!(becomes(true), "it tells how far it is");
        std::thread::sleep(Duration::from_millis(300));
        progress.finished.store(true, Relaxed);
        assert!(becomes(false), "and goes");
    }

    #[test]
    fn seats_are_given_back() {
        let (one, two) = (Seat::take(), Seat::take());
        assert_ne!(one.0, two.0);
        let first = one.0;
        drop(one);
        assert_eq!(Seat::take().0, first);
    }

    /// Set `RS_FILES_PICTURES` to a folder to get pictures.
    #[test]
    fn cards_draw() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
        let folder = std::env::var("RS_FILES_PICTURES").ok();
        let delete = Question {
            glyph: '\u{E74D}',
            title: "Delete 3 items for good?".into(),
            text: "They will not go to the Recycle Bin, so nothing brings them back.".into(),
            files: Vec::new(),
            rest: None,
            choices: vec![("Delete".into(), Look::Danger), ("Cancel".into(), Look::Plain)],
        };
        for (name, question) in [("replace", question()), ("delete", delete)] {
            let window = window(&question, POINT::default()).unwrap();
            window.draw_now();
            let (width, height, pixels) = window.snapshot().unwrap();
            assert!(width > 400 && height > 120 && pixels.iter().any(|pixel| *pixel != 0));
            if let Some(folder) = &folder {
                let file = format!(r"{folder}\card-{name}.png");
                window.save_picture(std::path::Path::new(&file)).unwrap();
            }
        }
        let progress = Progress::new(Work::Copy, r"C:\Users".into());
        progress.files.store(420, Relaxed);
        progress.bytes.store(4 << 30, Relaxed);
        progress.files_done.store(180, Relaxed);
        progress.bytes_done.store(17 << 27, Relaxed);
        let options = ViewOptions::popup(
            "rs-progress",
            RECT { right: 372, bottom: 92, ..RECT::default() },
            1.0,
        );
        let window = ViewWindow::create(&options, Rc::new(Card(Arc::new(progress)))).unwrap();
        window.draw_now();
        if let Some(folder) = &folder {
            let file = format!(r"{folder}\card-progress.png");
            window.save_picture(std::path::Path::new(&file)).unwrap();
        }
    }
}
