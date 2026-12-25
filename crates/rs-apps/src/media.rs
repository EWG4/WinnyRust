//! Plays sound and films with Media Foundation. Frames are decoded and scaled by the processor
//! into ordinary memory, so no graphics memory is used.

use std::{
    cell::{Cell, RefCell},
    sync::mpsc::{self, Receiver, Sender},
};

use rs_ui::image::Image;
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND, LPARAM, RECT, WPARAM},
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmap, IWICImagingFactory,
            WICBitmapCacheOnLoad,
        },
        Media::MediaFoundation::{
            CLSID_MFMediaEngineClassFactory, IMFMediaEngine, IMFMediaEngineClassFactory,
            IMFMediaEngineNotify, IMFMediaEngineNotify_Impl, MF_MEDIA_ENGINE_CALLBACK,
            MF_MEDIA_ENGINE_EVENT, MF_MEDIA_ENGINE_EVENT_CANPLAY, MF_MEDIA_ENGINE_EVENT_ENDED,
            MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA,
            MF_MEDIA_ENGINE_EVENT_PAUSE, MF_MEDIA_ENGINE_EVENT_PLAYING,
            MF_MEDIA_ENGINE_EVENT_SEEKED, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION,
            MFCreateAttributes, MFSTARTUP_FULL, MFShutdown, MFStartup,
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{BSTR, Error, Result, implement},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Length and size are known.
    Loaded,
    Ready,
    Playing,
    Paused,
    Seeked,
    Ended,
    Failed,
}

#[implement(IMFMediaEngineNotify)]
struct Listener {
    sender: Sender<Event>,
    target: isize,
    message: u32,
}

impl IMFMediaEngineNotify_Impl for Listener_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        let event = match MF_MEDIA_ENGINE_EVENT(event as i32) {
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => Event::Loaded,
            MF_MEDIA_ENGINE_EVENT_CANPLAY => Event::Ready,
            MF_MEDIA_ENGINE_EVENT_PLAYING => Event::Playing,
            MF_MEDIA_ENGINE_EVENT_PAUSE => Event::Paused,
            MF_MEDIA_ENGINE_EVENT_SEEKED => Event::Seeked,
            MF_MEDIA_ENGINE_EVENT_ENDED => Event::Ended,
            MF_MEDIA_ENGINE_EVENT_ERROR => Event::Failed,
            _ => return Ok(()),
        };
        if self.sender.send(event).is_ok() {
            // SAFETY: posting from another thread is allowed; no pointers involved.
            let _ = unsafe {
                let target = HWND(self.target as *mut _);
                PostMessageW(Some(target), self.message, WPARAM(0), LPARAM(0))
            };
        }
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
    engine: IMFMediaEngine,
    events: Receiver<Event>,
    imaging: IWICImagingFactory,
    /// The last frame, at the size it was asked for.
    bitmap: RefCell<Option<(IWICBitmap, u32, u32)>>,
    volume: Cell<f64>,
    // Dropped last.
    _foundation: Foundation,
}

impl Engine {
    /// `message` is posted to `target` when [`Self::event`] has something. Needs COM.
    pub fn new(target: HWND, message: u32) -> Result<Self> {
        const BGRA: u32 = 87;
        let foundation = Foundation::start()?;
        let (sender, events) = mpsc::channel();
        let listener = Listener { sender, target: target.0 as isize, message };
        let listener: IMFMediaEngineNotify = listener.into();
        // SAFETY: COM is initialized on this thread, and all pointers are valid for their calls.
        // Media Foundation keeps the listener alive.
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)?;
            let attributes = attributes.ok_or_else(|| Error::from(E_FAIL))?;
            attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &listener)?;
            attributes.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, BGRA)?;
            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let engine = factory.CreateInstance(0, &attributes)?;
            let imaging = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            Ok(Self {
                engine,
                events,
                imaging,
                bitmap: RefCell::default(),
                volume: Cell::new(1.0),
                _foundation: foundation,
            })
        }
    }

    pub fn event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub fn open(&self, file: &str) -> Result<()> {
        self.bitmap.replace(None);
        // SAFETY: the engine is alive and the string outlives the call.
        unsafe {
            self.engine.SetSource(&BSTR::from(file))?;
            self.engine.Load()
        }
    }

    pub fn play(&self) {
        // SAFETY: the engine is alive.
        if let Err(error) = unsafe { self.engine.Play() } {
            tracing::warn!(%error, "cannot play");
        }
    }

    pub fn pause(&self) {
        // SAFETY: the engine is alive.
        let _ = unsafe { self.engine.Pause() };
    }

    pub fn is_playing(&self) -> bool {
        // SAFETY: the engine is alive.
        unsafe { !self.engine.IsPaused().as_bool() && !self.engine.IsEnded().as_bool() }
    }

    /// In seconds.
    pub fn time(&self) -> f64 {
        // SAFETY: the engine is alive.
        let time = unsafe { self.engine.GetCurrentTime() };
        if time.is_finite() { time.max(0.0) } else { 0.0 }
    }

    /// 0 until it is known.
    pub fn length(&self) -> f64 {
        // SAFETY: the engine is alive.
        let length = unsafe { self.engine.GetDuration() };
        if length.is_finite() { length.max(0.0) } else { 0.0 }
    }

    pub fn seek(&self, seconds: f64) {
        let to = seconds.clamp(0.0, self.length());
        // SAFETY: the engine is alive.
        let _ = unsafe { self.engine.SetCurrentTime(to) };
    }

    pub fn set_volume(&self, volume: f64) {
        self.volume.set(volume);
        // SAFETY: the engine is alive.
        let _ = unsafe { self.engine.SetVolume(volume.clamp(0.0, 1.0)) };
    }

    pub fn set_speed(&self, speed: f64) {
        // SAFETY: the engine is alive.
        unsafe {
            let _ = self.engine.SetDefaultPlaybackRate(speed);
            let _ = self.engine.SetPlaybackRate(speed);
        }
    }

    /// Width and height of a film. `None` for sound.
    pub fn film(&self) -> Option<(u32, u32)> {
        let (mut width, mut height) = (0, 0);
        // SAFETY: the engine is alive and the pointers are valid.
        unsafe {
            if !self.engine.HasVideo().as_bool() {
                return None;
            }
            self.engine.GetNativeVideoSize(Some(&mut width), Some(&mut height)).ok()?;
        }
        (width > 0 && height > 0).then_some((width, height))
    }

    /// The current frame at this size, if there is a new one or `again` asks for the same.
    pub fn frame(&self, width: u32, height: u32, again: bool) -> Option<Image> {
        if width == 0 || height == 0 {
            return None;
        }
        // SAFETY: all objects are alive, the rectangle is valid for the call, and the copied
        // bytes cover exactly the pixels.
        unsafe {
            let fresh = self.engine.OnVideoStreamTick().is_ok_and(|time| time >= 0);
            if !fresh && !again {
                return None;
            }
            let mut kept = self.bitmap.borrow_mut();
            if kept.as_ref().is_none_or(|(_, w, h)| (*w, *h) != (width, height)) {
                let format = &GUID_WICPixelFormat32bppBGRA;
                let bitmap =
                    self.imaging.CreateBitmap(width, height, format, WICBitmapCacheOnLoad).ok()?;
                *kept = Some((bitmap, width, height));
            }
            let (bitmap, ..) = kept.as_ref()?;
            let area = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
            self.engine
                .TransferVideoFrame(bitmap, None, &area, None)
                .inspect_err(|error| tracing::debug!(%error, "no frame"))
                .ok()?;
            let mut pixels = vec![0u32; (width * height) as usize];
            let bytes = std::slice::from_raw_parts_mut(
                pixels.as_mut_ptr().cast::<u8>(),
                size_of_val(pixels.as_slice()),
            );
            bitmap.CopyPixels(std::ptr::null(), width * 4, bytes).ok()?;
            pixels.iter_mut().for_each(|pixel| *pixel |= 0xff00_0000);
            Some(Image::new(width as usize, height as usize, pixels))
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: the engine is alive. After this it does not call the listener any more.
        let _ = unsafe { self.engine.Shutdown() };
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
        engine.open(r"C:\Windows\Media\Alarm01.wav").unwrap();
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
