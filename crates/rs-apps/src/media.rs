//! Plays sound with the engine of Media Foundation, and films together with `film`. Everything is
//! decoded by the processor into ordinary memory, so no graphics memory is used.

use std::{
    cell::{Cell, RefCell},
    path::Path,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
};

use rs_ui::image::Image;
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND},
        Media::MediaFoundation::{
            CLSID_MFMediaEngineClassFactory, IMFMediaEngine, IMFMediaEngineClassFactory,
            IMFMediaEngineNotify, IMFMediaEngineNotify_Impl, MF_MEDIA_ENGINE_AUDIOONLY,
            MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_EVENT, MF_MEDIA_ENGINE_EVENT_CANPLAY,
            MF_MEDIA_ENGINE_EVENT_ENDED, MF_MEDIA_ENGINE_EVENT_ERROR,
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA, MF_MEDIA_ENGINE_EVENT_PAUSE,
            MF_MEDIA_ENGINE_EVENT_PLAYING, MF_MEDIA_ENGINE_EVENT_SEEKED, MF_VERSION,
            MFCreateAttributes, MFSTARTUP_FULL, MFShutdown, MFStartup,
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    },
    core::{BSTR, Error, Result, implement},
};

use crate::film::{Clock, Facts, Film, Reports};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Length and size are known.
    Loaded,
    Ready,
    Playing,
    Paused,
    Seeked,
    Ended,
    /// The sound cannot be played, or there is none.
    NoSound,
    /// The pictures cannot be shown, or there are none.
    NoFilm,
    /// Neither.
    Failed,
}

#[implement(IMFMediaEngineNotify)]
struct Listener(Reports);

impl IMFMediaEngineNotify_Impl for Listener_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        let event = match MF_MEDIA_ENGINE_EVENT(event as i32) {
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => Event::Loaded,
            MF_MEDIA_ENGINE_EVENT_CANPLAY => Event::Ready,
            MF_MEDIA_ENGINE_EVENT_PLAYING => Event::Playing,
            MF_MEDIA_ENGINE_EVENT_PAUSE => Event::Paused,
            MF_MEDIA_ENGINE_EVENT_SEEKED => Event::Seeked,
            MF_MEDIA_ENGINE_EVENT_ENDED => Event::Ended,
            MF_MEDIA_ENGINE_EVENT_ERROR => Event::NoSound,
            _ => return Ok(()),
        };
        self.0.send(event);
        Ok(())
    }
}

/// Media Foundation, for as long as this lives.
pub struct Foundation(());

impl Foundation {
    pub fn start() -> Result<Self> {
        // SAFETY: balanced by the call in `drop`.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        Ok(Self(()))
    }
}

impl Drop for Foundation {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful MFStartup.
        let _ = unsafe { MFShutdown() };
    }
}

pub struct Engine {
    sound: IMFMediaEngine,
    clock: Arc<Clock>,
    film: RefCell<Option<Film>>,
    events: Receiver<Event>,
    reports: Reports,
    speed: Cell<f64>,
    has_failed: Cell<bool>,
    // Dropped last.
    _foundation: Foundation,
}

impl Engine {
    /// `message` is posted to `target` when [`Self::event`] has something, and the one after it
    /// when there is another picture. Needs COM.
    pub fn new(target: HWND, message: u32) -> Result<Self> {
        let foundation = Foundation::start()?;
        let (sender, events) = mpsc::channel();
        let reports = Reports { sender, target: target.0 as isize, message };
        let listener: IMFMediaEngineNotify = Listener(reports.clone()).into();
        // SAFETY: COM is initialized on this thread, and all pointers are valid for their calls.
        // Media Foundation keeps the listener alive.
        let sound = unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            let attributes = attributes.ok_or_else(|| Error::from(E_FAIL))?;
            attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &listener)?;
            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            factory.CreateInstance(MF_MEDIA_ENGINE_AUDIOONLY.0 as u32, &attributes)?
        };
        Ok(Self {
            clock: Arc::new(Clock::new(sound.clone())),
            sound,
            film: RefCell::default(),
            events,
            reports,
            speed: Cell::new(1.0),
            has_failed: Cell::default(),
            _foundation: foundation,
        })
    }

    /// The next thing that has happened.
    pub fn event(&self) -> Option<Event> {
        loop {
            match self.events.try_recv().ok()? {
                Event::NoSound => {
                    self.has_failed.set(true);
                    let has_film = self.film.borrow().is_some();
                    if !has_film {
                        return Some(Event::Failed);
                    }
                    self.go_on_without_sound();
                }
                Event::NoFilm => {
                    self.film.replace(None);
                    let failed = self.has_failed.get();
                    return Some(if failed { Event::Failed } else { Event::NoFilm });
                }
                Event::Loaded => {
                    self.go_on_without_sound();
                    return Some(Event::Loaded);
                }
                event => return Some(event),
            }
        }
    }

    /// As soon as it is clear that there are only pictures.
    fn go_on_without_sound(&self) {
        let silent = self.facts().is_some_and(|facts| !facts.has_sound || self.has_failed.get());
        if silent && !self.clock.is_silent() {
            self.clock.count(Some(true), self.speed.get());
            self.wake();
        }
    }

    fn facts(&self) -> Option<Facts> {
        self.film.borrow().as_ref()?.facts()
    }

    fn wake(&self) {
        if let Some(film) = &*self.film.borrow() {
            film.wake();
        }
    }

    pub fn open(&self, file: &Path, is_film: bool) -> Result<()> {
        // The one before gives back its memory first.
        self.film.replace(None);
        while self.events.try_recv().is_ok() {}
        self.has_failed.set(false);
        self.clock.count(None, 1.0);
        // SAFETY: the engine is alive and the string outlives the call.
        unsafe {
            self.sound.SetSource(&BSTR::from(file.display().to_string()))?;
            self.sound.Load()?;
        }
        if is_film {
            let film = Film::open(file.to_owned(), Arc::clone(&self.clock), self.reports.clone())?;
            self.film.replace(Some(film));
        }
        Ok(())
    }

    pub fn play(&self) {
        if self.clock.is_silent() {
            if self.length() - self.time() < 0.05 {
                self.seek(0.0);
            }
            self.clock.play(true);
        } else {
            // SAFETY: the engine is alive.
            if let Err(error) = unsafe { self.sound.Play() } {
                tracing::warn!(%error, "cannot play");
            }
        }
        self.wake();
    }

    pub fn pause(&self) {
        self.clock.play(false);
        // SAFETY: the engine is alive.
        let _ = unsafe { self.sound.Pause() };
        self.wake();
    }

    pub fn is_playing(&self) -> bool {
        self.clock.is_playing()
    }

    /// In seconds.
    pub fn time(&self) -> f64 {
        let time = self.clock.time();
        if self.clock.is_silent() { time.min(self.length()) } else { time }
    }

    /// 0 until it is known.
    pub fn length(&self) -> f64 {
        // SAFETY: the engine is alive.
        let length = unsafe { self.sound.GetDuration() };
        match self.facts() {
            Some(facts) if self.clock.is_silent() || !length.is_finite() => facts.length,
            _ if length.is_finite() => length.max(0.0),
            _ => 0.0,
        }
    }

    pub fn seek(&self, seconds: f64) {
        let to = seconds.clamp(0.0, self.length());
        self.clock.seek(to);
        // SAFETY: the engine is alive.
        let _ = unsafe { self.sound.SetCurrentTime(to) };
        if let Some(film) = &*self.film.borrow() {
            film.seek(to);
        }
    }

    pub fn set_volume(&self, volume: f64) {
        // SAFETY: the engine is alive.
        let _ = unsafe { self.sound.SetVolume(volume.clamp(0.0, 1.0)) };
    }

    pub fn set_speed(&self, speed: f64) {
        self.speed.set(speed);
        self.clock.set_speed(speed);
        // SAFETY: the engine is alive.
        unsafe {
            let _ = self.sound.SetDefaultPlaybackRate(speed);
            let _ = self.sound.SetPlaybackRate(speed);
        }
        self.wake();
    }

    /// Width and height of a film. `None` for sound.
    pub fn film(&self) -> Option<(u32, u32)> {
        self.facts().map(|facts| facts.size)
    }

    /// Without anybody watching, only the sound goes on.
    pub fn hide(&self, hidden: bool) {
        if let Some(film) = &*self.film.borrow() {
            film.hide(hidden);
        }
    }

    /// The picture of this moment. Those that follow will have this size in pixels.
    pub fn picture<R>(&self, size: (u32, u32), with: impl FnOnce(Option<&Image>) -> R) -> R {
        match &*self.film.borrow() {
            Some(film) => {
                film.set_size(size);
                film.with_picture(with)
            }
            None => with(None),
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // The film asks the engine for the time.
        self.film.replace(None);
        // SAFETY: the engine is alive. After this it does not call the listener any more.
        let _ = unsafe { self.sound.Shutdown() };
    }
}

/// The largest size with the shape of `source` that fits.
pub fn fit(source: (u32, u32), width: f32, height: f32) -> (u32, u32) {
    let ratio = (width / source.0.max(1) as f32).min(height / source.1.max(1) as f32);
    ((source.0 as f32 * ratio) as u32, (source.1 as f32 * ratio) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_fit() {
        assert_eq!(fit((1920, 1080), 960.0, 960.0), (960, 540));
        assert_eq!(fit((100, 200), 400.0, 400.0), (200, 400));
    }

    /// A sound of Windows, without playing it aloud.
    #[test]
    fn opens_a_sound() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let engine = Engine::new(HWND::default(), 0).unwrap();
        engine.set_volume(0.0);
        engine.open(Path::new(r"C:\Windows\Media\Alarm01.wav"), false).unwrap();
        let mut events = Vec::new();
        for _ in 0..100 {
            events.extend(engine.event());
            if events.contains(&Event::Ready) || events.contains(&Event::Failed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        assert!(events.contains(&Event::Ready), "{events:?}");
        assert!(engine.length() > 1.0 && engine.film().is_none());
    }
}
