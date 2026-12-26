//! The pictures of a film. One thread reads and decodes them, and turns those that are due into
//! the size they are shown at. Decoders of Windows keep a picture or more for every processor
//! unless told otherwise, which is hundreds of megabytes for a large film. Ours is told.

use std::{
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, MutexGuard, mpsc::Sender},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use rs_ui::image::Image;
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND, LPARAM, WPARAM},
        Media::MediaFoundation::{
            CODECAPI_AVDecNumWorkerThreads, CODECAPI_AVLowLatencyMode, ICodecAPI, IMF2DBuffer2,
            IMFMediaBuffer, IMFMediaEngine, IMFMediaType, IMFSample, IMFSourceReader,
            MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE,
            MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE,
            MF_MT_VIDEO_ROTATION, MF_MT_YUV_MATRIX, MF_PD_DURATION, MF_SOURCE_READER_ALL_STREAMS,
            MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
            MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE,
            MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
            MF_SOURCE_READERF_ERROR, MF2DBuffer_LockFlags_Read, MFCreateAttributes,
            MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video,
            MFNominalRange_0_255, MFVideoArea, MFVideoFormat_NV12, MFVideoTransferMatrix_BT601,
        },
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            Variant::VARIANT,
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{Error, GUID, HSTRING, Interface, Result},
};

use crate::media::Event;

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// Time in Media Foundation counts tenths of a microsecond.
const SECOND: f64 = 1e7;
/// Later than this, a picture is left out.
const LATE: f64 = 0.06;
/// But one is shown this often, however slow the computer is.
const AT_LEAST: Duration = Duration::from_millis(120);
/// After resting so long, the decoder and its memory are given back.
const REST: Duration = Duration::from_secs(20);

/// What time it is in the film. The sound says so if there is one.
pub struct Clock {
    sound: IMFMediaEngine,
    own: Mutex<Option<Own>>,
}

#[derive(Clone, Copy)]
struct Own {
    at: f64,
    since: Option<Instant>,
    speed: f64,
}

// SAFETY: objects of Media Foundation are free-threaded: they may be called from any thread.
unsafe impl Send for Clock {}
// SAFETY: as above, and they lock what they share.
unsafe impl Sync for Clock {}

impl Own {
    fn time(&self) -> f64 {
        self.at + self.since.map_or(0.0, |since| since.elapsed().as_secs_f64() * self.speed)
    }

    fn change(&mut self, change: impl FnOnce(&mut Self)) {
        self.at = self.time();
        self.since = self.since.map(|_| Instant::now());
        change(self);
    }
}

impl Clock {
    pub fn new(sound: IMFMediaEngine) -> Self {
        Self { sound, own: Mutex::default() }
    }

    fn own<R>(&self, with: impl FnOnce(&mut Own) -> R) -> Option<R> {
        self.own.lock().ok()?.as_mut().map(with)
    }

    pub fn is_silent(&self) -> bool {
        self.own(|_| ()).is_some()
    }

    /// Without sound we count ourselves. `None` goes back to the sound.
    pub fn count(&self, playing: Option<bool>, speed: f64) {
        if let Ok(mut own) = self.own.lock() {
            let since = playing.filter(|playing| *playing).map(|_| Instant::now());
            *own = playing.map(|_| Own { at: 0.0, since, speed });
        }
    }

    pub fn play(&self, playing: bool) {
        self.own(|own| own.change(|own| own.since = playing.then(Instant::now)));
    }

    pub fn seek(&self, to: f64) {
        self.own(|own| own.change(|own| own.at = to));
    }

    pub fn set_speed(&self, speed: f64) {
        self.own(|own| own.change(|own| own.speed = speed));
    }

    pub fn is_playing(&self) -> bool {
        self.own(|own| own.since.is_some()).unwrap_or_else(|| {
            // SAFETY: the engine is alive.
            unsafe { !self.sound.IsPaused().as_bool() && !self.sound.IsEnded().as_bool() }
        })
    }

    /// In seconds.
    pub fn time(&self) -> f64 {
        // SAFETY: the engine is alive.
        let time =
            self.own(|own| own.time()).unwrap_or_else(|| unsafe { self.sound.GetCurrentTime() });
        if time.is_finite() { time.max(0.0) } else { 0.0 }
    }

    fn speed(&self) -> f64 {
        // SAFETY: the engine is alive.
        let speed =
            self.own(|own| own.speed).unwrap_or_else(|| unsafe { self.sound.GetPlaybackRate() });
        speed.max(0.1)
    }
}

/// What the window wants.
#[derive(Default)]
struct Wish {
    /// In pixels.
    size: (u32, u32),
    hidden: bool,
    /// Another place in the film.
    seek: Option<f64>,
    stop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Facts {
    /// As it is seen, in pixels.
    pub size: (u32, u32),
    /// In seconds.
    pub length: f64,
    pub has_sound: bool,
}

struct Shared {
    clock: Arc<Clock>,
    wish: Mutex<Wish>,
    news: Condvar,
    facts: Mutex<Option<Facts>>,
    picture: Mutex<Option<Image>>,
}

/// Where the thread reports to: events with `message`, new pictures with the one after it.
#[derive(Clone)]
pub struct Reports {
    pub sender: Sender<Event>,
    pub target: isize,
    pub message: u32,
}

impl Reports {
    pub fn send(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            self.post(self.message);
        }
    }

    fn post(&self, message: u32) {
        // SAFETY: posting from another thread is allowed; no pointers involved.
        let _ = unsafe {
            PostMessageW(Some(HWND(self.target as *mut _)), message, WPARAM(0), LPARAM(0))
        };
    }
}

pub struct Film {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Film {
    /// Tells `Loaded` or `NoFilm`. Media Foundation has to run until this is dropped.
    pub fn open(file: PathBuf, clock: Arc<Clock>, reports: Reports) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            clock,
            wish: Mutex::default(),
            news: Condvar::new(),
            facts: Mutex::default(),
            picture: Mutex::default(),
        });
        let own = Arc::clone(&shared);
        let thread = std::thread::Builder::new().name("film".into()).spawn(move || {
            // SAFETY: COM for this thread, balanced below.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if let Err(error) = Projector::new(&file, &own, &reports).and_then(|mut it| it.run()) {
                tracing::warn!(%error, "no pictures");
                reports.send(Event::NoFilm);
            }
            if com.is_ok() {
                // SAFETY: pairs with the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
        })?;
        Ok(Self { shared, thread: Some(thread) })
    }

    fn wish(&self, change: impl FnOnce(&mut Wish)) {
        if let Ok(mut wish) = self.shared.wish.lock() {
            change(&mut wish);
        }
        self.shared.news.notify_all();
    }

    pub fn facts(&self) -> Option<Facts> {
        *self.shared.facts.lock().ok()?
    }

    /// How large pictures shall be, in pixels.
    pub fn set_size(&self, size: (u32, u32)) {
        if self.shared.wish.lock().is_ok_and(|wish| wish.size != size) {
            self.wish(|wish| wish.size = size);
        }
    }

    pub fn hide(&self, hidden: bool) {
        self.wish(|wish| wish.hidden = hidden);
    }

    pub fn seek(&self, to: f64) {
        self.wish(|wish| wish.seek = Some(to));
    }

    /// It plays or rests, or runs faster.
    pub fn wake(&self) {
        self.wish(|_| ());
    }

    /// The picture of this moment.
    pub fn with_picture<R>(&self, with: impl FnOnce(Option<&Image>) -> R) -> R {
        match self.shared.picture.lock() {
            Ok(picture) => with(picture.as_ref()),
            Err(_) => with(None),
        }
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.wish(|wish| wish.stop = true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The thread.
struct Projector<'a> {
    file: &'a PathBuf,
    shared: &'a Shared,
    reports: &'a Reports,
    /// `None` while it rests.
    reader: Option<Reader>,
    /// Read, but not due yet.
    next: Option<Frame>,
    /// On the screen.
    current: Option<Frame>,
    shown: Instant,
    /// After going elsewhere: everything before this is only decoded.
    goal: Option<f64>,
    ended: bool,
    scaler: Scaler,
    spare: Vec<u32>,
    drawn: (u32, u32),
}

struct Frame {
    sample: IMFSample,
    time: f64,
    layout: Layout,
}

impl<'a> Projector<'a> {
    fn new(file: &'a PathBuf, shared: &'a Shared, reports: &'a Reports) -> Result<Self> {
        let reader = Reader::open(file, true)?;
        if let Ok(mut facts) = shared.facts.lock() {
            *facts = Some(reader.facts);
        }
        reports.send(Event::Loaded);
        Ok(Self {
            file,
            shared,
            reports,
            reader: Some(reader),
            next: None,
            current: None,
            shown: Instant::now(),
            goal: Some(0.0),
            ended: false,
            scaler: Scaler::default(),
            spare: Vec::new(),
            drawn: (0, 0),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'a, Wish>> {
        self.shared.wish.lock().map_err(|_| Error::from(E_FAIL))
    }

    /// Until something changes, or for so long. Returns whether the time is over.
    fn rest(&self, wish: MutexGuard<'a, Wish>, time: Duration) -> bool {
        self.shared.news.wait_timeout(wish, time).is_ok_and(|(_, result)| result.timed_out())
    }

    fn go(&mut self, to: f64) -> Result<()> {
        if let Some(reader) = &mut self.reader {
            reader.seek(to)?;
        }
        self.next = None;
        self.goal = Some(to);
        self.ended = false;
        Ok(())
    }

    fn run(&mut self) -> Result<()> {
        let clock = &*self.shared.clock;
        let mut was_hidden = false;
        loop {
            let mut wish = self.lock()?;
            if wish.stop {
                return Ok(());
            }
            if wish.hidden || wish.size.0 == 0 || wish.size.1 == 0 {
                was_hidden = true;
                if self.rest(wish, REST) {
                    self.give_back();
                }
                continue;
            }
            let (size, seek) = (wish.size, wish.seek.take());
            let playing = clock.is_playing();
            if let Some(to) = seek {
                drop(wish);
                self.go(to)?;
                was_hidden = false;
                continue;
            }
            if std::mem::take(&mut was_hidden) && self.current.is_some() {
                drop(wish);
                self.go(clock.time())?;
                continue;
            }
            if self.current.is_some() && self.drawn != size {
                drop(wish);
                self.show(size)?;
                continue;
            }
            // Nothing to do: at the end, or while it is paused.
            if self.goal.is_none() && (self.ended || !playing) {
                if self.rest(wish, REST) {
                    self.give_back();
                }
                continue;
            }
            drop(wish);
            if self.reader.is_none() {
                self.reader = Some(Reader::open(self.file, true)?);
                self.go(clock.time())?;
            }
            if self.next.is_none() && !self.ended {
                self.read()?;
            }
            let Some(next) = &self.next else {
                // The last one, if the goal lies behind it.
                if self.goal.take().is_some() && self.current.is_some() {
                    self.show(size)?;
                }
                if self.ended && clock.is_silent() {
                    self.reports.send(Event::Ended);
                }
                continue;
            };
            let (time, now) = (next.time, clock.time());
            let step = self.reader.as_ref().map_or(0.04, |reader| reader.step);
            if let Some(goal) = self.goal {
                let there = time + step > goal;
                self.current = self.next.take();
                if there {
                    self.goal = None;
                    self.show(size)?;
                } else if playing && self.shown.elapsed() > AT_LEAST {
                    self.show(size)?;
                }
                continue;
            }
            let early = (time - now) / clock.speed();
            if early > 0.001 {
                // The clock may change meanwhile, and waiting on a condition is less exact.
                if early > 0.03 {
                    let wish = self.lock()?;
                    self.rest(wish, Duration::from_secs_f64((early - 0.02).min(0.25)));
                } else {
                    std::thread::sleep(Duration::from_secs_f64(early));
                }
                continue;
            }
            self.current = self.next.take();
            if now - time < LATE || self.shown.elapsed() > AT_LEAST {
                self.show(size)?;
            }
        }
    }

    fn give_back(&mut self) {
        if self.reader.take().is_some() {
            // Samples belong to the decoder. The picture on the screen stays.
            self.next = None;
            self.current = None;
            self.spare = Vec::new();
            self.scaler = Scaler::default();
        }
    }

    fn read(&mut self) -> Result<()> {
        const MANY: u32 = 5;
        let Some(reader) = &mut self.reader else { return Ok(()) };
        match reader.read()? {
            Some(frame) => {
                let last = self.current.as_ref().map(|frame| frame.time);
                // With little memory, some decoders give a picture too late for its place.
                if self.goal.is_none() && last.is_some_and(|last| frame.time <= last) {
                    reader.wrong += 1;
                    if reader.is_small && reader.wrong > MANY {
                        tracing::info!("this film needs a decoder with more memory");
                        self.reader = Some(Reader::open(self.file, false)?);
                        self.go(self.shared.clock.time())?;
                    }
                    return Ok(());
                }
                self.next = Some(frame);
            }
            None => self.ended = reader.is_over,
        }
        Ok(())
    }

    /// Puts the current picture on the screen.
    fn show(&mut self, size: (u32, u32)) -> Result<()> {
        let Some(frame) = &self.current else { return Ok(()) };
        let mut pixels = std::mem::take(&mut self.spare);
        let (width, height) = (size.0 as usize, size.1 as usize);
        pixels.resize(width * height, 0);
        self.scaler.draw(frame, width, height, &mut pixels)?;
        if let Ok(mut picture) = self.shared.picture.lock() {
            let before = picture.replace(Image::new(width, height, pixels));
            self.spare = before.map(|image| image.pixels).unwrap_or_default();
        }
        self.drawn = size;
        self.shown = Instant::now();
        self.reports.post(self.reports.message + 1);
        Ok(())
    }
}

/// How a picture lies in memory: brightness for every pixel, then colors for every four.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    /// With everything that is not shown.
    stored: (usize, usize),
    /// Left, top, width and height of what is shown.
    seen: (usize, usize, usize, usize),
    /// How often it is to be turned to the right.
    turns: u32,
    /// Of an older standard.
    is_old: bool,
    /// Brightness from 0 to 255 instead of 16 to 235.
    is_full: bool,
}

struct Reader {
    reader: IMFSourceReader,
    layout: Layout,
    facts: Facts,
    /// Between two pictures, in seconds.
    step: f64,
    is_small: bool,
    wrong: u32,
    is_over: bool,
}

fn pair(value: u64) -> (u32, u32) {
    ((value >> 32) as u32, value as u32)
}

impl Reader {
    /// `small`: with as little memory as possible.
    fn open(file: &std::path::Path, small: bool) -> Result<Self> {
        // Some kinds of pictures have to be converted by Windows first.
        Self::open_as(file, small, false).or_else(|_| Self::open_as(file, small, true))
    }

    fn open_as(file: &std::path::Path, small: bool, convert: bool) -> Result<Self> {
        // SAFETY: COM and Media Foundation run on this thread, and all pointers are valid for
        // their calls.
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            let attributes = attributes.ok_or_else(|| Error::from(E_FAIL))?;
            if convert {
                attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            }
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(file), &attributes)?;
            let sound = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
            let has_sound = reader.GetNativeMediaType(sound, 0).is_ok();
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO, true)?;
            let wanted = MFCreateMediaType()?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(VIDEO, None, &wanted)?;
            let native = reader.GetNativeMediaType(VIDEO, 0)?;
            let layout = layout(&reader.GetCurrentMediaType(VIDEO)?, &native)?;
            Self::tune(&reader, layout.stored, small);

            let rate = native.GetUINT64(&MF_MT_FRAME_RATE).map_or((25, 1), pair);
            let step = f64::from(rate.1.max(1)) / f64::from(rate.0.max(1));
            let length = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .and_then(|value| u64::try_from(&value))
                .unwrap_or(0);
            // Some pixels are not square.
            let shape = native.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).map_or((1, 1), pair);
            let (.., width, height) = layout.seen;
            let wide = width as u64 * u64::from(shape.0.max(1)) / u64::from(shape.1.max(1));
            let (wide, height) = (wide.max(1) as u32, height as u32);
            let size = if layout.turns % 2 == 1 { (height, wide) } else { (wide, height) };
            Ok(Self {
                reader,
                layout,
                facts: Facts { size, length: length as f64 / SECOND, has_sound },
                step: step.clamp(0.004, 0.5),
                is_small: small,
                wrong: 0,
                is_over: false,
            })
        }
    }

    /// Not every decoder listens, and all work without.
    fn tune(reader: &IMFSourceReader, (width, height): (usize, usize), small: bool) {
        let threads = if width * height > 4_000_000 { 6 } else { 4 };
        let tune = || -> Result<()> {
            // SAFETY: the reader is alive, and gives a reference that is ours.
            let decoder: ICodecAPI = unsafe {
                let mut decoder = std::ptr::null_mut();
                reader.GetServiceForStream(
                    VIDEO,
                    &GUID::zeroed(),
                    &ICodecAPI::IID,
                    &mut decoder,
                )?;
                ICodecAPI::from_raw(decoder)
            };
            // SAFETY: the values outlive the calls.
            unsafe {
                let _ = decoder.SetValue(&CODECAPI_AVDecNumWorkerThreads, &VARIANT::from(threads));
                if small {
                    decoder.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(1u32))?;
                }
            }
            Ok(())
        };
        if let Err(error) = tune() {
            tracing::debug!(%error, "this decoder takes as much memory as it likes");
        }
    }

    fn seek(&mut self, to: f64) -> Result<()> {
        self.is_over = false;
        let to = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(
            (to.max(0.0) * SECOND) as i64,
        );
        // SAFETY: the reader is alive and the value outlives the call.
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &to) }
    }

    /// `None` if there was none this time, or at the end.
    fn read(&mut self) -> Result<Option<Frame>> {
        let (mut flags, mut time, mut sample) = (0, 0, None);
        // SAFETY: the reader is alive and the pointers are valid.
        unsafe {
            self.reader.ReadSample(
                VIDEO,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )?;
        }
        let has = |flag: i32| flags & flag as u32 != 0;
        if has(MF_SOURCE_READERF_ERROR.0) {
            return Err(E_FAIL.into());
        }
        if has(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0) {
            // SAFETY: the reader is alive.
            self.layout = unsafe {
                let native = self.reader.GetNativeMediaType(VIDEO, 0)?;
                layout(&self.reader.GetCurrentMediaType(VIDEO)?, &native)?
            };
        }
        self.is_over = has(MF_SOURCE_READERF_ENDOFSTREAM.0);
        let layout = self.layout;
        Ok(sample.map(|sample| Frame { sample, time: time as f64 / SECOND, layout }))
    }
}

fn layout(kind: &IMFMediaType, native: &IMFMediaType) -> Result<Layout> {
    // SAFETY: both are alive, and the buffer is as large as stated.
    unsafe {
        let (width, height) = pair(kind.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let stored = (width as usize, height as usize);
        let mut area = MFVideoArea::default();
        let bytes =
            std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>());
        let known = kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).is_ok();
        let (left, top) = (area.OffsetX.value.max(0) as usize, area.OffsetY.value.max(0) as usize);
        let (w, h) = (area.Area.cx.max(0) as usize, area.Area.cy.max(0) as usize);
        let fits = known && w > 0 && h > 0 && left + w <= stored.0 && top + h <= stored.1;
        let seen = if fits { (left, top, w, h) } else { (0, 0, stored.0, stored.1) };
        let either = |key| kind.GetUINT32(key).or_else(|_| native.GetUINT32(key)).ok();
        let matrix = either(&MF_MT_YUV_MATRIX).filter(|matrix| *matrix != 0);
        Ok(Layout {
            stored,
            seen,
            turns: native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) / 90 % 4,
            is_old: matrix.map_or(seen.3 < 720, |m| m == MFVideoTransferMatrix_BT601.0 as u32),
            is_full: either(&MF_MT_VIDEO_NOMINAL_RANGE) == Some(MFNominalRange_0_255.0 as u32),
        })
    }
}

/// Makes pictures of the size that is needed, and keeps what that takes for the next one.
#[derive(Default)]
struct Scaler {
    known: Option<(Layout, usize, usize)>,
    /// For every column: two places and how much of the second.
    bright: Vec<(u32, u32, i32)>,
    colors: Vec<(u32, u32, i32)>,
    line: Vec<u8>,
    tint: Vec<u8>,
    turned: Vec<u32>,
}

/// The two places in the source that make up the `index`th of `count`, and how much of the second.
fn taps(index: usize, count: usize, from: usize, length: usize) -> (u32, u32, i32) {
    let ratio = length as f32 / count as f32;
    let middle = (index as f32 + 0.5) * ratio - 0.5;
    let last = (length - 1) as f32;
    if ratio >= 2.0 {
        // Much smaller: two that stand for their halves.
        let place = |at: f32| from as u32 + at.round().clamp(0.0, last) as u32;
        return (place(middle - ratio / 4.0), place(middle + ratio / 4.0), 128);
    }
    let middle = middle.clamp(0.0, last);
    let first = middle.floor();
    let second = (first + 1.0).min(last);
    (from as u32 + first as u32, from as u32 + second as u32, ((middle - first) * 256.0) as i32)
}

fn mix(a: &[u8], b: &[u8], share: i32, to: &mut [u8]) {
    let share = share as u16;
    if share == 0 {
        return to.copy_from_slice(a);
    }
    for ((to, a), b) in to.iter_mut().zip(a).zip(b) {
        *to = ((u16::from(*a) * (256 - share) + u16::from(*b) * share) >> 8) as u8;
    }
}

impl Scaler {
    fn draw(&mut self, frame: &Frame, width: usize, height: usize, to: &mut [u32]) -> Result<()> {
        // SAFETY: the sample is alive, and is only read between locking and unlocking. The start
        // and length are those Windows gives for the locked memory.
        unsafe {
            let buffer = frame.sample.GetBufferByIndex(0)?;
            if let Ok(flat) = buffer.cast::<IMF2DBuffer2>() {
                let (mut first, mut pitch) = (std::ptr::null_mut(), 0);
                let (mut start, mut length) = (std::ptr::null_mut(), 0);
                flat.Lock2DSize(
                    MF2DBuffer_LockFlags_Read,
                    &mut first,
                    &mut pitch,
                    &mut start,
                    &mut length,
                )?;
                let offset = (first as usize).wrapping_sub(start as usize);
                let bytes = std::slice::from_raw_parts(start, length as usize);
                let done = bytes
                    .get(offset..)
                    .filter(|_| pitch > 0)
                    .and_then(|bytes| {
                        self.convert(bytes, pitch as usize, frame.layout, width, height, to)
                    })
                    .ok_or_else(|| Error::from(E_FAIL));
                flat.Unlock2D()?;
                return done;
            }
            let buffer: IMFMediaBuffer = frame.sample.ConvertToContiguousBuffer()?;
            let (mut start, mut length) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut start, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(start, length as usize);
            let pitch = frame.layout.stored.0;
            let done = self.convert(bytes, pitch, frame.layout, width, height, to);
            buffer.Unlock()?;
            done.ok_or_else(|| Error::from(E_FAIL))
        }
    }

    /// `None` if there are fewer bytes than there should be.
    fn convert(
        &mut self,
        bytes: &[u8],
        pitch: usize,
        layout: Layout,
        width: usize,
        height: usize,
        to: &mut [u32],
    ) -> Option<()> {
        if layout.turns == 0 {
            return self.upright(bytes, pitch, layout, width, height, to);
        }
        let mut turned = std::mem::take(&mut self.turned);
        let (w, h) = if layout.turns % 2 == 1 { (height, width) } else { (width, height) };
        turned.resize(w * h, 0);
        let done = self.upright(bytes, pitch, layout, w, h, &mut turned);
        turn(&turned, w, h, layout.turns, to);
        self.turned = turned;
        done
    }

    fn upright(
        &mut self,
        bytes: &[u8],
        pitch: usize,
        layout: Layout,
        width: usize,
        height: usize,
        to: &mut [u32],
    ) -> Option<()> {
        let (left, top, w, h) = layout.seen;
        if self.known != Some((layout, width, height)) {
            self.known = Some((layout, width, height));
            self.bright = (0..width).map(|x| taps(x, width, left, w)).collect();
            let half = |x| taps(x, width, left / 2, w.div_ceil(2));
            self.colors = (0..width).map(half).collect();
            self.line = vec![0; layout.stored.0];
            self.tint = vec![0; layout.stored.0.next_multiple_of(2)];
        }
        let colors = bytes.get(pitch * layout.stored.1..)?;
        // How much of each color there is in the two color values, times 1024.
        let (gain, floor) = if layout.is_full { (1024, 0) } else { (1192, 16) };
        let (rv, gu, gv, bu) = match (layout.is_old, layout.is_full) {
            (true, false) => (1634, 401, 833, 2066),
            (true, true) => (1436, 352, 731, 1815),
            (false, false) => (1836, 218, 546, 2163),
            (false, true) => (1613, 192, 479, 1900),
        };
        for (y, row) in to.chunks_exact_mut(width).take(height).enumerate() {
            let line =
                |plane: &'_ [u8], at: u32, length: usize| -> Option<std::ops::Range<usize>> {
                    let start = at as usize * pitch;
                    (start + length <= plane.len()).then_some(start..start + length)
                };
            let (a, b, share) = taps(y, height, top, h);
            let length = self.line.len();
            let (a, b) = (line(bytes, a, length)?, line(bytes, b, length)?);
            mix(&bytes[a], &bytes[b], share, &mut self.line);
            let (a, b, share) = taps(y, height, top / 2, h.div_ceil(2));
            let length = self.tint.len();
            let (a, b) = (line(colors, a, length)?, line(colors, b, length)?);
            mix(&colors[a], &colors[b], share, &mut self.tint);

            let (bright, tint) = (&self.line, self.tint.as_chunks::<2>().0);
            for ((pixel, &(a, b, s)), &(c, d, t)) in
                row.iter_mut().zip(&self.bright).zip(&self.colors)
            {
                let (a, b) = (i32::from(bright[a as usize]), i32::from(bright[b as usize]));
                let light = (a * 256 + (b - a) * s) >> 8;
                let (c, d) = (tint[c as usize], tint[d as usize]);
                let part = |index: usize| {
                    let (c, d) = (i32::from(c[index]), i32::from(d[index]));
                    ((c * 256 + (d - c) * t) >> 8) - 128
                };
                let (u, v) = (part(0), part(1));
                let light = (light - floor) * gain + 512;
                let color = |value: i32| (value >> 10).clamp(0, 255) as u32;
                let red = color(light + rv * v);
                let green = color(light - gu * u - gv * v);
                let blue = color(light + bu * u);
                *pixel = 0xff00_0000 | red << 16 | green << 8 | blue;
            }
        }
        Some(())
    }
}

/// Turns a picture of `w` times `h` to the right, `turns` times a quarter.
fn turn(from: &[u32], w: usize, h: usize, turns: u32, to: &mut [u32]) {
    let width = if turns % 2 == 1 { h } else { w };
    for (y, row) in to.chunks_exact_mut(width).enumerate() {
        for (x, pixel) in row.iter_mut().enumerate() {
            let (x, y) = match turns {
                1 => (y, h - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            *pixel = from[y * w + x];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout_of(width: usize, height: usize) -> Layout {
        Layout {
            stored: (width, height),
            seen: (0, 0, width, height),
            turns: 0,
            is_old: false,
            is_full: false,
        }
    }

    /// Red, in the numbers of a film.
    fn red(width: usize, height: usize) -> Vec<u8> {
        let mut bytes = vec![63u8; width * height];
        bytes.extend([102u8, 240].repeat(width * height / 4));
        bytes
    }

    #[test]
    fn colors_are_right_at_every_size() {
        for size in [(4, 2), (8, 4), (40, 20), (3, 1)] {
            let mut to = vec![0; size.0 * size.1];
            let layout = layout_of(16, 8);
            let red = red(16, 8);
            Scaler::default().convert(&red, 16, layout, size.0, size.1, &mut to).unwrap();
            for pixel in to {
                let [a, r, g, b] = pixel.to_be_bytes();
                assert!(a == 255 && r > 250 && g < 6 && b < 6, "{pixel:x} at {size:?}");
            }
        }
        let mut to = vec![0; 32];
        let short = &red(16, 8)[..100];
        assert!(Scaler::default().convert(short, 16, layout_of(16, 8), 8, 4, &mut to).is_none());
    }

    #[test]
    fn places_stay_inside() {
        for (count, length) in [(1, 1), (7, 3), (3, 100), (100, 100), (50, 100)] {
            for index in 0..count {
                let (a, b, share) = taps(index, count, 5, length);
                assert!(
                    a >= 5 && a <= b && (b as usize) < 5 + length && (0..=256).contains(&share)
                );
            }
        }
        assert_eq!(taps(3, 10, 0, 10), (3, 4, 0), "nothing is mixed at its own size");
    }

    #[test]
    fn films_of_phones_stand_upright() {
        let from = [1, 2, 3, 4, 5, 6];
        let mut to = [0; 6];
        turn(&from, 3, 2, 1, &mut to);
        assert_eq!(to, [4, 1, 5, 2, 6, 3]);
        turn(&from, 3, 2, 2, &mut to);
        assert_eq!(to, [6, 5, 4, 3, 2, 1]);
        turn(&from, 3, 2, 3, &mut to);
        assert_eq!(to, [3, 6, 2, 5, 1, 4]);
    }
}
