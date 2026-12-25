//! Buttons and progress on the taskbar, and the media keys, for programs that play something.

use std::cell::RefCell;

use rs_ui::{
    canvas::Canvas,
    geometry::Color,
    image::{Image, to_hicon},
    text::{Text, Type},
};
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton as Key,
        SystemMediaTransportControlsButtonPressedEventArgs,
    },
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            WinRT::ISystemMediaTransportControlsInterop,
        },
        UI::{
            Shell::{
                ITaskbarList3, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED, THB_FLAGS, THB_ICON,
                THB_TOOLTIP, THBF_ENABLED, THUMBBUTTON, TaskbarList,
            },
            WindowsAndMessaging::{
                HICON, PostMessageW, RegisterWindowMessageW, WM_APP, WM_COMMAND,
            },
        },
    },
    core::{HSTRING, factory, w},
};

/// Posted for a button or a media key, with the [`Press`] in `wParam`.
pub const WM_APP_PRESS: u32 = WM_APP + 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Previous = 1,
    PlayPause = 2,
    Next = 3,
    Stop = 4,
}

impl Press {
    pub fn of(number: usize) -> Option<Self> {
        [Self::Previous, Self::PlayPause, Self::Next, Self::Stop]
            .into_iter()
            .find(|press| *press as usize == number)
    }
}

/// The message that says that the taskbar has a button for the window.
pub fn created() -> u32 {
    // SAFETY: a static string.
    unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) }
}

#[derive(Default)]
pub struct Buttons {
    list: RefCell<Option<ITaskbarList3>>,
    controls: RefCell<Option<SystemMediaTransportControls>>,
}

fn sign(glyph: char) -> HICON {
    const SIZE: usize = 32;
    let mut pixels = vec![0u32; SIZE * SIZE];
    if let Ok(mask) = Text::get()
        .and_then(|text| text.render(&glyph.to_string(), Type::icons(20.0), 1.0, 99.0, 1, false))
    {
        let mut canvas = Canvas::new(&mut pixels, SIZE, SIZE);
        let x = ((SIZE as f32 - mask.text_width) / 2.0) as i32 + mask.left;
        let y = ((SIZE as f32 - mask.text_height) / 2.0) as i32 + mask.top;
        canvas.mask(x, y, mask.width, mask.height, &mask.coverage, Color::WHITE);
    }
    to_hicon(&Image::new(SIZE, SIZE, pixels)).unwrap_or_default()
}

fn button(press: Press, glyph: char, tip: &str) -> THUMBBUTTON {
    let mut text = [0u16; 260];
    for (to, from) in text.iter_mut().zip(tip.encode_utf16().take(259)) {
        *to = from;
    }
    THUMBBUTTON {
        dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
        iId: press as u32,
        // Kept by the taskbar; a few small icons until the program ends.
        hIcon: sign(glyph),
        szTip: text,
        dwFlags: THBF_ENABLED,
        ..Default::default()
    }
}

fn buttons(playing: bool) -> [THUMBBUTTON; 3] {
    let (glyph, tip) = if playing { ('\u{E769}', "Pause") } else { ('\u{E768}', "Play") };
    [
        button(Press::Previous, '\u{E892}', "Previous"),
        button(Press::PlayPause, glyph, tip),
        button(Press::Next, '\u{E893}', "Next"),
    ]
}

impl Buttons {
    /// The taskbar has a button for the window now.
    pub fn add(&self, hwnd: HWND, playing: bool) {
        // SAFETY: COM is initialized on this thread and the window is ours.
        let list = unsafe {
            CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER).and_then(
                |list| {
                    list.HrInit()?;
                    list.ThumbBarAddButtons(hwnd, &buttons(playing))?;
                    Ok(list)
                },
            )
        };
        match list {
            Ok(list) => _ = self.list.replace(Some(list)),
            Err(error) => tracing::debug!(%error, "no buttons on the taskbar"),
        }
    }

    /// Joins the media keys and the player in the quick settings.
    pub fn listen(&self, hwnd: HWND) {
        let target = hwnd.0 as isize;
        let connect = || -> windows::core::Result<SystemMediaTransportControls> {
            let interop: ISystemMediaTransportControlsInterop =
                factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
            // SAFETY: our own live window.
            let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd)? };
            controls.SetIsPlayEnabled(true)?;
            controls.SetIsPauseEnabled(true)?;
            controls.SetIsNextEnabled(true)?;
            controls.SetIsPreviousEnabled(true)?;
            controls.SetIsStopEnabled(true)?;
            controls.ButtonPressed(&TypedEventHandler::new(
                move |_,
                      args: windows::core::Ref<
                    SystemMediaTransportControlsButtonPressedEventArgs,
                >| {
                    let Some(args) = args.as_ref() else { return Ok(()) };
                    let press = match args.Button()? {
                        Key::Play | Key::Pause => Press::PlayPause,
                        Key::Next => Press::Next,
                        Key::Previous => Press::Previous,
                        Key::Stop => Press::Stop,
                        _ => return Ok(()),
                    };
                    // SAFETY: posting from another thread is allowed; no pointers involved.
                    let _ = unsafe {
                        let target = Some(HWND(target as *mut _));
                        PostMessageW(target, WM_APP_PRESS, WPARAM(press as usize), LPARAM(0))
                    };
                    Ok(())
                },
            ))?;
            Ok(controls)
        };
        match connect() {
            Ok(controls) => _ = self.controls.replace(Some(controls)),
            Err(error) => tracing::debug!(%error, "no media keys"),
        }
    }

    pub fn show(&self, hwnd: HWND, playing: bool, title: &str, artist: &str) {
        if let Some(list) = &*self.list.borrow() {
            // SAFETY: the interface is alive and the window is ours.
            let _ = unsafe { list.ThumbBarUpdateButtons(hwnd, &buttons(playing)) };
        }
        if let Some(controls) = &*self.controls.borrow() {
            let tell = || -> windows::core::Result<()> {
                let status = if playing {
                    MediaPlaybackStatus::Playing
                } else {
                    MediaPlaybackStatus::Paused
                };
                controls.SetPlaybackStatus(status)?;
                let updater = controls.DisplayUpdater()?;
                updater.SetType(MediaPlaybackType::Music)?;
                let music = updater.MusicProperties()?;
                music.SetTitle(&HSTRING::from(title))?;
                music.SetArtist(&HSTRING::from(artist))?;
                updater.Update()
            };
            if let Err(error) = tell() {
                tracing::debug!(%error, "could not tell what is playing");
            }
        }
    }

    /// `None` takes the bar away.
    pub fn progress(&self, hwnd: HWND, share: Option<f64>, playing: bool) {
        if let Some(list) = &*self.list.borrow() {
            // SAFETY: the interface is alive and the window is ours.
            unsafe {
                let Some(share) = share else {
                    let _ = list.SetProgressState(hwnd, TBPF_NOPROGRESS);
                    return;
                };
                let _ = list.SetProgressValue(hwnd, (share * 1000.0) as u64, 1000);
                let state = if playing { TBPF_NORMAL } else { TBPF_PAUSED };
                let _ = list.SetProgressState(hwnd, state);
            }
        }
    }
}

/// The press in a message, if there is one.
pub fn pressed(msg: u32, w: WPARAM) -> Option<Press> {
    const CLICKED: usize = 0x1800;
    match msg {
        WM_APP_PRESS => Press::of(w.0),
        WM_COMMAND if w.0 >> 16 == CLICKED => Press::of(w.0 & 0xffff),
        _ => None,
    }
}
