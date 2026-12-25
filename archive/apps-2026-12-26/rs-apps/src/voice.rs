//! Writes what is said into the program behind, with the recognizer that is part of Windows and
//! works without the internet.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use anyhow::{Context, Result};
use rs_ui::{
    geometry::{Color, Rect, rect},
    monitor::{Screen, cursor},
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Button, Input, View, ViewOptions, ViewWindow, fade, request_repaint},
    window::run_message_loop,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Media::Speech::{
            ISpObjectToken, ISpObjectTokenCategory, ISpRecoContext, ISpRecoGrammar, ISpRecoResult,
            ISpRecognizer, SPEI_FALSE_RECOGNITION, SPEI_HYPOTHESIS, SPEI_RECOGNITION, SPEVENT,
            SPLO_STATIC, SPRS_ACTIVE, SpInprocRecognizer, SpObjectTokenCategory,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
                SendInput,
            },
            WindowsAndMessaging::{
                FindWindowW, PostMessageW, PostQuitMessage, WM_APP, WM_CLOSE, WM_DESTROY,
            },
        },
    },
    core::{HSTRING, Interface, PWSTR, w},
};

use crate::app::Id;

const WM_APP_SPEECH: u32 = WM_APP + 6;
const WIDTH: f32 = 420.0;
const HEIGHT: f32 = 92.0;

/// The recognizer. Everything in it lives as long as it.
struct Ear {
    recognizer: ISpRecognizer,
    context: ISpRecoContext,
    _grammar: ISpRecoGrammar,
}

fn default_token(category: &str) -> Result<ISpObjectToken> {
    // SAFETY: COM is initialized on this thread. The text is freed as documented.
    unsafe {
        let list: ISpObjectTokenCategory =
            CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)?;
        list.SetId(&HSTRING::from(category), false)?;
        let id: PWSTR = list.GetDefaultTokenId()?;
        let token: windows::core::Result<ISpObjectToken> =
            CoCreateInstance(&windows::Win32::Media::Speech::SpObjectToken, None, CLSCTX_ALL);
        let result = token.and_then(|token: ISpObjectToken| {
            token.SetId(windows::core::PCWSTR::null(), id, false)?;
            Ok(token)
        });
        CoTaskMemFree(Some(id.0.cast()));
        Ok(result?)
    }
}

impl Ear {
    fn open(hwnd: HWND) -> Result<Self> {
        let recognizers = r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Speech\Recognizers";
        let inputs = r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Speech\AudioInput";
        // SAFETY: COM is initialized on this thread, the window is ours, and it outlives this.
        unsafe {
            let recognizer: ISpRecognizer =
                CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_ALL)?;
            let engine = default_token(recognizers)
                .context("Windows has no speech recognition for its language")?;
            recognizer.SetRecognizer(&engine)?;
            let input = default_token(inputs).context("There is no microphone")?;
            recognizer.SetInput(&input, true).context("The microphone cannot be used")?;
            let context: ISpRecoContext = recognizer.CreateRecoContext()?;
            context.SetNotifyWindowMessage(hwnd, WM_APP_SPEECH, WPARAM(0), LPARAM(0))?;
            let events = [SPEI_RECOGNITION, SPEI_HYPOTHESIS, SPEI_FALSE_RECOGNITION]
                .into_iter()
                // Two bits have to be set in every such mask.
                .fold(1u64 << 30 | 1 << 33, |mask, event| mask | 1 << event.0);
            context.SetInterest(events, events)?;
            let grammar: ISpRecoGrammar = context.CreateGrammar(1)?;
            grammar.LoadDictation(windows::core::PCWSTR::null(), SPLO_STATIC)?;
            grammar.SetDictationState(SPRS_ACTIVE)?;
            Ok(Self { recognizer, context, _grammar: grammar })
        }
    }

    /// What was heard since the last time: text, and whether it is final.
    fn hear(&self) -> Vec<(String, bool)> {
        let mut heard = Vec::new();
        loop {
            let mut event = SPEVENT::default();
            let mut count = 0;
            // SAFETY: valid out-pointers. The result object of an event is owned by whoever
            // fetched it, so it is taken over and released here.
            unsafe {
                if self.context.GetEvents(1, &mut event, &mut count).is_err() || count == 0 {
                    return heard;
                }
                let kind = event._bitfield & 0xffff;
                let known = [SPEI_RECOGNITION.0, SPEI_HYPOTHESIS.0].contains(&kind);
                if event.lParam.0 == 0 || !(known || kind == SPEI_FALSE_RECOGNITION.0) {
                    continue;
                }
                let result = ISpRecoResult::from_raw(event.lParam.0 as *mut _);
                if known {
                    let mut text = PWSTR::null();
                    if result.GetText(u32::MAX, u32::MAX, true, &mut text, None).is_ok()
                        && !text.is_null()
                    {
                        let words = String::from_utf16_lossy(text.as_wide());
                        CoTaskMemFree(Some(text.0.cast()));
                        heard.push((words, kind == SPEI_RECOGNITION.0));
                    }
                }
            }
        }
    }

    fn listen(&self, on: bool) {
        use windows::Win32::Media::Speech::{SPRST_ACTIVE, SPRST_INACTIVE};
        // SAFETY: the interface is alive.
        let _ =
            unsafe { self.recognizer.SetRecoState(if on { SPRST_ACTIVE } else { SPRST_INACTIVE }) };
    }
}

/// Types into whatever has the keyboard.
fn write(text: &str) {
    let events: Vec<INPUT> = text
        .encode_utf16()
        .flat_map(|unit| {
            [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP].map(|flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wScan: unit, dwFlags: flags, ..Default::default() },
                },
            })
        })
        .collect();
    // SAFETY: the slice is initialized, and the size is that of its elements.
    unsafe { SendInput(&events, size_of::<INPUT>() as i32) };
}

struct Bar {
    ear: RefCell<Option<Ear>>,
    text: RefCell<String>,
    listening: Cell<bool>,
    failed: RefCell<Option<String>>,
}

impl View for Bar {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let area = p.area();
        p.zone(area, Id::Blank);
        let round = rect(16.0, area.center().1 - 27.0, 54.0, 54.0);
        let on = self.listening.get();
        let touch = p.zone(round, Id::Act("listen"));
        let size = p.spring("mic", if touch.hovered { 54.0 } else { 50.0 }, Feel::BOUNCY);
        let color = if on { Color::rgb(0xe5484d) } else { theme::accent() };
        p.fill(round.middle(size, size), size / 2.0, color);
        p.glyph(round, '\u{E720}', 22.0, Color::WHITE);
        let text = rect(86.0, 14.0, area.w - 140.0, area.h - 28.0);
        let words = self.text.borrow();
        let failed = self.failed.borrow();
        let (words, color) = match (&*failed, words.as_str()) {
            (Some(failed), _) => (failed.as_str(), theme::attention()),
            (_, "") if on => ("Say something. It is written where the cursor is.", theme::muted()),
            (_, "") => ("Paused", theme::muted()),
            (_, words) => (words, theme::text()),
        };
        p.paragraph(text, words, theme::BODY, color, Align::Left, 3);
        let close: Rect = rect(area.w - 42.0, 10.0, 32.0, 30.0);
        p.button(close, 13.0, Id::Act("close"));
        p.glyph(close, '\u{E8BB}', 10.0, theme::muted());
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        if let Input::Click { id: Id::Act(name), button: Button::Left, .. } = input {
            if name == "close" {
                return fade(hwnd);
            }
            if let Some(ear) = &*self.ear.borrow() {
                self.listening.set(!self.listening.get());
                ear.listen(self.listening.get());
            }
            request_repaint(hwnd);
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_APP_SPEECH => {
                let heard = self.ear.borrow().as_ref().map(Ear::hear).unwrap_or_default();
                for (words, done) in heard {
                    if done {
                        write(&format!("{} ", words.trim()));
                    }
                    self.text.replace(words);
                }
                request_repaint(hwnd);
            }
            WM_CLOSE => fade(hwnd),
            // SAFETY: no pointers are passed.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

/// Shows the bar, or closes it if it is there already.
pub fn run() -> Result<()> {
    // SAFETY: static strings; posting takes no pointers.
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("rs-app-voice"), None) {
            PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))?;
            return Ok(());
        }
    }
    let screen = Screen::at(cursor());
    let (width, height) = (screen.px(WIDTH), screen.px(HEIGHT));
    let left = (screen.work.left + screen.work.right - width) / 2;
    let top = screen.work.top + screen.px(24.0);
    let place = RECT { left, top, right: left + width, bottom: top + height };
    let bar = Rc::new(Bar {
        ear: RefCell::default(),
        text: RefCell::default(),
        listening: Cell::default(),
        failed: RefCell::default(),
    });
    // It never takes the keyboard from the program that is written into.
    let options = ViewOptions::popup("rs-app-voice", place, screen.scale).round(24.0);
    let window =
        ViewWindow::create(&options, Rc::clone(&bar)).context("could not create the window")?;
    window.animate_in(true);
    window.show();
    match Ear::open(window.hwnd()) {
        Ok(ear) => {
            bar.ear.replace(Some(ear));
            bar.listening.set(true);
        }
        Err(error) => {
            tracing::warn!("no voice typing: {error:#}");
            bar.failed.replace(Some(error.to_string()));
        }
    }
    window.repaint();
    run_message_loop().context("the message loop failed")?;
    bar.ear.take();
    Ok(())
}
