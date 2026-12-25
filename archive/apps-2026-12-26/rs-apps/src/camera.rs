//! Pictures and films from a camera.

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use anyhow::{Context, Result, bail};
use rs_ui::{
    geometry::{Color, Rect, rect},
    image::{self, Icon, Image},
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::Align,
    shell,
    text::Type,
    theme,
    view::{Button, Input},
};
use windows::{
    Win32::{
        Media::MediaFoundation::{
            IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSample, IMFSinkWriter,
            IMFSourceReader, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
            MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_AUDCAP_GUID,
            MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
            MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
            MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
            MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS,
            MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
            MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM,
            MF_SOURCE_READERF_ERROR, MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes,
            MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
            MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Audio,
            MFMediaType_Video, MFVideoFormat_H264, MFVideoFormat_RGB32,
            MFVideoInterlace_Progressive,
        },
        System::Com::CoTaskMemFree,
        UI::{
            Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_RETURN, VK_SPACE},
            Shell::{FOLDERID_Pictures, FOLDERID_Videos},
        },
    },
    core::{GUID, HSTRING, PWSTR},
};

use crate::{
    app::{self, App, Id, Mailbox, P, Post, Ui, button, empty, tabs, time_text},
    dates, files,
    media::{Foundation, fit},
};

const COUNT_TIMER: usize = 1;
const RATE: u32 = 44_100;

fn attributes(count: u32) -> Result<IMFAttributes> {
    let mut attributes = None;
    // SAFETY: a valid out-pointer.
    unsafe { MFCreateAttributes(&mut attributes, count)? };
    attributes.context("no attributes")
}

/// Two numbers in one, as Media Foundation packs sizes and rates.
fn pack(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

fn devices(kind: &GUID) -> Result<Vec<(String, IMFActivate)>> {
    let wanted = attributes(1)?;
    // SAFETY: Media Foundation has been started. The list and the names are copied, then freed as
    // documented.
    unsafe {
        wanted.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, kind)?;
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        MFEnumDeviceSources(&wanted, &mut list, &mut count)?;
        let mut found = Vec::new();
        for index in 0..count as usize {
            let Some(device) = std::ptr::read(list.add(index)) else { continue };
            let (mut name, mut length) = (PWSTR::null(), 0);
            let known = device.GetAllocatedString(
                &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                &mut name,
                &mut length,
            );
            let text = if known.is_ok() {
                let text = String::from_utf16_lossy(name.as_wide());
                CoTaskMemFree(Some(name.0.cast()));
                text
            } else {
                format!("Camera {}", index + 1)
            };
            found.push((text, device));
        }
        CoTaskMemFree(Some(list.cast()));
        Ok(found)
    }
}

/// Writes an MP4 file with H.264 and AAC.
struct Film {
    writer: IMFSinkWriter,
    video: u32,
    audio: Option<u32>,
    size: (u32, u32),
}

impl Film {
    fn start(path: &Path, (width, height): (u32, u32), sound: bool) -> Result<Self> {
        // SAFETY: Media Foundation has been started, and all interfaces are alive.
        unsafe {
            let url = HSTRING::from(path);
            let writer =
                MFCreateSinkWriterFromURL(&url, None, None).context("could not create the film")?;
            let kind = |major: &GUID, sub: &GUID| -> Result<IMFMediaType> {
                let kind = MFCreateMediaType()?;
                kind.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
                kind.SetGUID(&MF_MT_SUBTYPE, sub)?;
                Ok(kind)
            };
            let picture = |sub: &GUID| -> Result<IMFMediaType> {
                let kind = kind(&MFMediaType_Video, sub)?;
                kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                kind.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
                kind.SetUINT64(&MF_MT_FRAME_RATE, pack(30, 1))?;
                kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
                Ok(kind)
            };
            let out = picture(&MFVideoFormat_H264)?;
            let bits = (width * height * 5).clamp(1_000_000, 16_000_000);
            out.SetUINT32(&MF_MT_AVG_BITRATE, bits)?;
            let video = writer.AddStream(&out)?;
            let input = picture(&MFVideoFormat_RGB32)?;
            // Rows from top to bottom.
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?;
            writer.SetInputMediaType(video, &input, None).context("no encoder for films")?;
            let audio = if sound {
                let voice = |sub: &GUID| -> Result<IMFMediaType> {
                    let kind = kind(&MFMediaType_Audio, sub)?;
                    kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 1)?;
                    kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
                    kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    Ok(kind)
                };
                let out = voice(&MFAudioFormat_AAC)?;
                out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)?;
                let audio = writer.AddStream(&out)?;
                writer.SetInputMediaType(audio, &pcm()?, None)?;
                Some(audio)
            } else {
                None
            };
            writer.BeginWriting()?;
            Ok(Self { writer, video, audio, size: (width, height) })
        }
    }

    /// `time` and `length` in tenths of a microsecond.
    fn write(&self, stream: u32, bytes: &[u8], time: i64, length: i64) -> Result<()> {
        // SAFETY: the buffer has room for exactly the bytes that are copied while it is locked.
        unsafe {
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut start = std::ptr::null_mut();
            buffer.Lock(&mut start, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), start, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(length)?;
            self.writer.WriteSample(stream, &sample)?;
        }
        Ok(())
    }

    fn picture(&self, image: &Image, time: i64) -> Result<()> {
        if (image.width as u32, image.height as u32) != self.size {
            bail!("the camera changed its size");
        }
        // SAFETY: the slice covers exactly the pixels.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                image.pixels.as_ptr().cast::<u8>(),
                size_of_val(image.pixels.as_slice()),
            )
        };
        self.write(self.video, bytes, time, 333_333)
    }

    fn sound(&self, bytes: &[u8], time: i64) -> Result<()> {
        let Some(stream) = self.audio else { return Ok(()) };
        let length = bytes.len() as i64 / 2 * 10_000_000 / i64::from(RATE);
        self.write(stream, bytes, time, length)
    }

    fn finish(self) -> Result<()> {
        // SAFETY: the interface is alive.
        unsafe { self.writer.Finalize() }.context("could not finish the film")
    }
}

/// Sound as it comes from the microphone.
fn pcm() -> Result<IMFMediaType> {
    // SAFETY: Media Foundation has been started.
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        kind.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 1)?;
        kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        kind.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 2)?;
        kind.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 2)?;
        Ok(kind)
    }
}

fn bytes_of(sample: &IMFSample) -> Result<Vec<u8>> {
    // SAFETY: the memory is valid while it is locked, and is copied before that ends.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut start, mut length) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut start, None, Some(&mut length))?;
        let bytes = std::slice::from_raw_parts(start, length as usize).to_vec();
        buffer.Unlock()?;
        Ok(bytes)
    }
}

/// What the window tells the thread that reads the camera.
#[derive(Default)]
struct Orders {
    stop: AtomicBool,
    recording: AtomicBool,
    /// Pictures that were asked for.
    photos: AtomicUsize,
    /// The newest frame. Older ones that nobody has fetched are dropped.
    frame: Mutex<Option<Image>>,
}

enum News {
    Devices(Vec<String>),
    Frame,
    Photo(PathBuf, Image),
    /// How long the film is, in seconds.
    Filming(f64),
    Filmed(PathBuf),
    Failed(String),
}

fn target(film: bool) -> Result<PathBuf> {
    let id = if film { FOLDERID_Videos } else { FOLDERID_Pictures };
    let folder = files::known_folder(&id).context("no folder")?.join("Camera Roll");
    std::fs::create_dir_all(&folder)?;
    let (day, second) = dates::now();
    let time = format!("{:02}{:02}{:02}", second / 3600, second / 60 % 60, second % 60);
    let kind = if film { "mp4" } else { "jpg" };
    Ok(files::free_name(&folder.join(format!("{} {time}.{kind}", day.code()))))
}

struct Reader {
    reader: IMFSourceReader,
    source: IMFMediaSource,
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: the interface is alive. Switches the light of the camera off.
        let _ = unsafe { self.source.Shutdown() };
    }
}

fn open(device: &IMFActivate, video: bool) -> Result<Reader> {
    // SAFETY: Media Foundation has been started, and all interfaces are alive.
    unsafe {
        let source: IMFMediaSource = device.ActivateObject()?;
        let wishes = attributes(1)?;
        wishes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromMediaSource(&source, &wishes)?;
        let first = if video {
            MF_SOURCE_READER_FIRST_VIDEO_STREAM.0
        } else {
            MF_SOURCE_READER_FIRST_AUDIO_STREAM.0
        } as u32;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(first, true)?;
        if video {
            choose_size(&reader, first)?;
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(first, None, &kind)?;
        } else {
            reader.SetCurrentMediaType(first, None, &pcm()?)?;
        }
        Ok(Reader { reader, source })
    }
}

/// The largest picture up to 1080 rows that comes at least 24 times a second.
unsafe fn choose_size(reader: &IMFSourceReader, stream: u32) -> Result<()> {
    let mut best: Option<(u64, IMFMediaType)> = None;
    for index in 0..500 {
        // SAFETY: the interface is alive. Ends with an error after the last type.
        let Ok(kind) = (unsafe { reader.GetNativeMediaType(stream, index) }) else { break };
        // SAFETY: as above.
        let (size, rate) = unsafe {
            (
                kind.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0),
                kind.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(1),
            )
        };
        let (width, height) = (size >> 32, size & 0xffff_ffff);
        let fluent = (rate >> 32) >= 24 * (rate & 0xffff_ffff).max(1);
        if height > 1080 || height == 0 {
            continue;
        }
        let worth = width * height * if fluent { 100 } else { 1 };
        if best.as_ref().is_none_or(|(known, _)| worth > *known) {
            best = Some((worth, kind));
        }
    }
    if let Some((_, kind)) = best {
        // SAFETY: as above.
        unsafe { reader.SetCurrentMediaType(stream, None, &kind)? };
    }
    Ok(())
}

/// One sample, or `None` if there is none right now.
fn next(reader: &IMFSourceReader, video: bool) -> Result<Option<(IMFSample, i64)>> {
    let stream = if video {
        MF_SOURCE_READER_FIRST_VIDEO_STREAM.0
    } else {
        MF_SOURCE_READER_FIRST_AUDIO_STREAM.0
    } as u32;
    let (mut flags, mut time, mut sample) = (0, 0, None);
    // SAFETY: all out-pointers are valid.
    unsafe {
        reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
    }
    if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
        bail!("the camera was disconnected");
    }
    Ok(sample.map(|sample| (sample, time)))
}

/// Reads the microphone while a film is recorded, on a thread of its own.
fn listen(stop: &AtomicBool, sender: &std::sync::mpsc::Sender<(Vec<u8>, i64)>) -> Result<()> {
    let _foundation = Foundation::start()?;
    let found = devices(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_AUDCAP_GUID)?;
    let (_, device) = found.first().context("no microphone")?;
    let Reader { reader, .. } = &open(device, false)?;
    let mut first = None;
    while !stop.load(Ordering::Relaxed) {
        if let Some((sample, time)) = next(reader, false)? {
            let first = *first.get_or_insert(time);
            if sender.send((bytes_of(&sample)?, time - first)).is_err() {
                break;
            }
        }
    }
    Ok(())
}

struct Filming {
    film: Film,
    path: PathBuf,
    first: i64,
    voice: std::sync::mpsc::Receiver<(Vec<u8>, i64)>,
    silent: Arc<AtomicBool>,
}

impl Filming {
    fn start(size: (u32, u32), first: i64) -> Result<Self> {
        let path = target(true)?;
        // SAFETY: only asks for the number of devices.
        let sound = unsafe { windows::Win32::Media::Audio::waveInGetNumDevs() } > 0;
        let film = Film::start(&path, size, sound)?;
        let (sender, voice) = std::sync::mpsc::channel();
        let silent = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&silent);
        std::thread::Builder::new().name("microphone".into()).spawn(move || {
            use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
            // SAFETY: COM for this thread, which ends with it.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if let Err(error) = listen(&stop, &sender) {
                tracing::warn!("the film has no sound: {error:#}");
            }
        })?;
        Ok(Self { film, path, first, voice, silent })
    }

    fn hear(&self) -> Result<()> {
        while let Ok((bytes, time)) = self.voice.try_recv() {
            self.film.sound(&bytes, time)?;
        }
        Ok(())
    }

    fn finish(self) -> Result<PathBuf> {
        self.silent.store(true, Ordering::Relaxed);
        self.hear()?;
        self.film.finish()?;
        Ok(self.path)
    }
}

/// Reads frames until told to stop. Runs on a thread of its own.
fn watch(index: usize, orders: &Orders, post: &Post<News>) -> Result<()> {
    let _foundation = Foundation::start()?;
    let found = devices(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
    post.send(News::Devices(found.iter().map(|(name, _)| name.clone()).collect()));
    let Some((_, device)) = found.get(index).or(found.first()) else { return Ok(()) };
    let Reader { reader, .. } =
        &open(device, true).context("The camera cannot be used. Is it allowed in the privacy settings, or used by another program?")?;
    // SAFETY: the interface is alive.
    let (size, stride) = unsafe {
        let kind = reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)?;
        (
            kind.GetUINT64(&MF_MT_FRAME_SIZE)?,
            kind.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(0) as i32,
        )
    };
    let (width, height) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
    let mut filming: Option<Filming> = None;
    while !orders.stop.load(Ordering::Relaxed) {
        let Some((sample, time)) = next(reader, true)? else { continue };
        let bytes = bytes_of(&sample)?;
        let image = frame(&bytes, width, height, stride < 0).context("a strange frame")?;
        if orders.photos.load(Ordering::Relaxed) > 0 {
            orders.photos.fetch_sub(1, Ordering::Relaxed);
            let path = target(false)?;
            files::save_picture(&image, &path)?;
            post.send(News::Photo(
                path,
                image.resize(width.min(160), (height * width.min(160) / width).max(1)),
            ));
        }
        let wanted = orders.recording.load(Ordering::Relaxed);
        match (&filming, wanted) {
            (None, true) => filming = Some(Filming::start((width as u32, height as u32), time)?),
            (Some(_), false) => {
                if let Some(done) = filming.take() {
                    post.send(News::Filmed(done.finish()?));
                }
            }
            _ => {}
        }
        if let Some(filming) = &filming {
            let time = time - filming.first;
            filming.film.picture(&image, time)?;
            filming.hear()?;
            post.send(News::Filming(time as f64 / 1e7));
        }
        let fetched =
            orders.frame.lock().map(|mut frame| frame.replace(image).is_none()).unwrap_or(false);
        if fetched && !post.send(News::Frame) {
            break;
        }
    }
    if let Some(done) = filming {
        done.finish()?;
    }
    Ok(())
}

fn frame(bytes: &[u8], width: usize, height: usize, upside_down: bool) -> Option<Image> {
    let row = width * 4;
    if row == 0 || bytes.len() < row * height {
        return None;
    }
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        let y = if upside_down { height - 1 - y } else { y };
        let line = &bytes[y * row..][..row];
        pixels.extend(
            line.as_chunks::<4>().0.iter().map(|four| u32::from_le_bytes(*four) | 0xff00_0000),
        );
    }
    Some(Image::new(width, height, pixels))
}

pub struct Camera {
    orders: RefCell<Arc<Orders>>,
    devices: RefCell<Option<Vec<String>>>,
    device: Cell<usize>,
    picture: RefCell<Option<Image>>,
    last: RefCell<Option<(PathBuf, Icon)>>,
    filming: Cell<bool>,
    seconds: Cell<Option<f64>>,
    /// Seconds to wait before a picture.
    delay: Cell<u32>,
    waiting: Cell<u32>,
    mirrored: Cell<bool>,
    failed: RefCell<Option<String>>,
    mail: Mailbox<News>,
}

impl Camera {
    pub fn new() -> Self {
        Self {
            orders: RefCell::default(),
            devices: RefCell::default(),
            device: Cell::default(),
            picture: RefCell::default(),
            last: RefCell::default(),
            filming: Cell::default(),
            seconds: Cell::default(),
            delay: Cell::default(),
            waiting: Cell::default(),
            mirrored: Cell::new(true),
            failed: RefCell::default(),
            mail: Mailbox::default(),
        }
    }

    fn start(&self, ui: Ui) {
        self.stop();
        self.failed.take();
        self.picture.take();
        let orders = Arc::new(Orders::default());
        self.orders.replace(Arc::clone(&orders));
        let device = self.device.get();
        self.mail.work(ui, move |post| {
            if let Err(error) = watch(device, &orders, post) {
                tracing::warn!("the camera stopped: {error:#}");
                if !orders.stop.load(Ordering::Relaxed) {
                    post.send(News::Failed(error.to_string()));
                }
            }
        });
    }

    fn stop(&self) {
        self.orders.borrow().stop.store(true, Ordering::Relaxed);
    }

    fn shoot(&self, ui: Ui) {
        if self.picture.borrow().is_none() {
            return;
        }
        let orders = self.orders.borrow();
        if self.filming.get() {
            orders.recording.fetch_xor(true, Ordering::Relaxed);
        } else if self.waiting.get() > 0 {
            self.waiting.set(0);
            ui.stop_timer(COUNT_TIMER);
        } else if self.delay.get() > 0 {
            self.waiting.set(self.delay.get());
            ui.timer(COUNT_TIMER, 1000);
        } else {
            orders.photos.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl App for Camera {
    fn size(&self) -> (f32, f32) {
        (900.0, 640.0)
    }

    fn opened(&self, ui: Ui) {
        self.start(ui);
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        let stage = rect(area.x + 8.0, area.y + 8.0, area.w - 16.0, area.h - 100.0);
        p.fill(stage, 16.0, Color::rgb(0).alpha(0.55));
        if let Some(text) = &*self.failed.borrow() {
            empty(p, stage, '\u{E783}', "The camera does not work", text);
            button(
                p,
                rect(stage.center().0 - 70.0, stage.center().1 + 66.0, 140.0, 36.0),
                Some('\u{E72C}'),
                "Try again",
                Id::Act("again"),
            );
        } else if self.devices.borrow().as_ref().is_some_and(Vec::is_empty) {
            empty(p, stage, '\u{E722}', "No camera", "Connect one, then try again.");
            button(
                p,
                rect(stage.center().0 - 70.0, stage.center().1 + 66.0, 140.0, 36.0),
                Some('\u{E72C}'),
                "Try again",
                Id::Act("again"),
            );
        } else if let Some(image) = &*self.picture.borrow() {
            let size = (image.width as u32, image.height as u32);
            let (width, height) = fit(size, stage.w * p.scale(), stage.h * p.scale());
            p.picture(
                stage,
                &quick(image, width as usize, height as usize, self.mirrored.get()),
                1.0,
            );
        } else {
            empty(p, stage, '\u{E722}', "Starting the camera…", "");
        }
        let waiting = self.waiting.get();
        if waiting > 0 {
            p.label(
                stage,
                &waiting.to_string(),
                Type::display(120.0, 600),
                Color::WHITE,
                Align::Center,
            );
        }
        if let Some(seconds) = self.seconds.get() {
            let place = rect(stage.center().0 - 44.0, stage.y + 12.0, 88.0, 30.0);
            p.fill(place, 15.0, Color::rgb(0xc42b1c));
            p.label(place, &time_text(seconds as u64), theme::STRONG, Color::WHITE, Align::Center);
        }
        let bar = rect(area.x + 16.0, stage.bottom() + 12.0, area.w - 32.0, 72.0);
        let (x, y) = bar.center();
        let shutter = rect(x - 32.0, y - 32.0, 64.0, 64.0);
        let touch = p.zone(shutter, Id::Act("shoot"));
        let press = p.spring("press", f32::from(touch.pressed), Feel::BOUNCY);
        p.stroke(shutter, 32.0, Color::WHITE);
        let recording = self.seconds.get().is_some();
        let size = 52.0 - 8.0 * press - if recording { 22.0 } else { 0.0 };
        let color = if self.filming.get() { Color::rgb(0xe5484d) } else { Color::WHITE };
        p.fill(shutter.middle(size, size), if recording { 7.0 } else { size / 2.0 }, color);
        let modes = rect(bar.x, y - 17.0, 190.0, 34.0);
        tabs(p, modes, &["Photo", "Video"], usize::from(self.filming.get()), "mode");
        let last = rect(bar.right() - 64.0, y - 24.0, 64.0, 48.0);
        if let Some((_, icon)) = &*self.last.borrow() {
            p.button(last, 12.0, Id::Act("last"));
            p.icon(last.inset(3.0, 3.0), icon, 1.0);
        }
        for (index, (glyph, name)) in
            [('\u{E89E}', "camera"), ('\u{E8AB}', "mirror"), ('\u{E916}', "delay")]
                .into_iter()
                .enumerate()
        {
            let place = rect(bar.right() - 212.0 + index as f32 * 46.0, y - 18.0, 42.0, 36.0);
            p.button(place, 14.0, Id::Act(name));
            let on = name == "delay" && self.delay.get() > 0;
            p.glyph(place, glyph, 16.0, if on { theme::accent() } else { theme::text() });
        }
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        let Input::Click { id, button: Button::Left, .. } = input else { return };
        match id {
            Id::Act("shoot") => self.shoot(ui),
            Id::Act("again") => self.start(ui),
            Id::Act("mirror") => self.mirrored.set(!self.mirrored.get()),
            Id::Act("delay") => self.delay.set(match self.delay.get() {
                0 => 3,
                3 => 10,
                _ => 0,
            }),
            Id::Act("camera") => {
                let names = self.devices.borrow().clone().unwrap_or_default();
                let items = names
                    .iter()
                    .enumerate()
                    .map(|(index, name)| {
                        Item::new(index as u32 + 1, name.as_str())
                            .checked(index == self.device.get())
                    })
                    .collect::<Vec<_>>();
                if !items.is_empty()
                    && let Some(index) = menu::show(items, cursor(), true)
                {
                    self.device.set(index as usize - 1);
                    self.start(ui);
                }
            }
            Id::Act("last") => {
                if let Some((path, _)) = &*self.last.borrow()
                    && let Err(error) = shell::launch(&path.display().to_string())
                {
                    tracing::warn!(%error, "could not open the picture");
                }
            }
            Id::Item("mode", index) if self.seconds.get().is_none() => self.filming.set(index == 1),
            _ => {}
        }
        ui.repaint();
    }

    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        let known = matches!(key, VK_SPACE | VK_RETURN);
        if known {
            self.shoot(ui);
        }
        known
    }

    fn timer(&self, ui: Ui, _: usize) {
        let left = self.waiting.get().saturating_sub(1);
        self.waiting.set(left);
        if left == 0 {
            ui.stop_timer(COUNT_TIMER);
            self.orders.borrow().photos.fetch_add(1, Ordering::Relaxed);
        }
        ui.repaint();
    }

    fn news(&self, ui: Ui) {
        while let Some(news) = self.mail.take() {
            match news {
                News::Devices(names) => _ = self.devices.replace(Some(names)),
                News::Frame => {
                    let frame =
                        self.orders.borrow().frame.lock().ok().and_then(|mut frame| frame.take());
                    if frame.is_some() {
                        self.picture.replace(frame);
                    }
                }
                News::Photo(path, small) => _ = self.last.replace(Some((path, Icon::from(small)))),
                News::Filming(seconds) => {
                    let still = self.orders.borrow().recording.load(Ordering::Relaxed);
                    self.seconds.set(still.then_some(seconds));
                }
                News::Filmed(path) => {
                    self.seconds.set(None);
                    if let Ok(small) = image::thumbnail(&path.display().to_string(), 128) {
                        self.last.replace(Some((path, Icon::from(small))));
                    }
                }
                News::Failed(text) => {
                    self.seconds.set(None);
                    self.failed.replace(Some(text));
                }
            }
        }
        ui.repaint();
    }

    fn minimized(&self, ui: Ui, minimized: bool) {
        // The camera does not watch while nobody sees it, except for a film.
        if minimized && self.seconds.get().is_none() {
            self.stop();
        } else if !minimized && self.orders.borrow().stop.load(Ordering::Relaxed) {
            self.start(ui);
        }
    }

    fn closing(&self, ui: Ui) -> bool {
        app::remember_place("camera", ui);
        let filming = self.seconds.get().is_some();
        self.stop();
        if filming {
            // The film has to be finished, or nobody can play it.
            std::thread::sleep(std::time::Duration::from_millis(900));
        }
        true
    }
}

/// Resizes without care for the last bit of quality, 30 times a second.
fn quick(image: &Image, width: usize, height: usize, mirrored: bool) -> Image {
    let (width, height) = (width.max(1), height.max(1));
    let columns: Vec<usize> = (0..width)
        .map(|x| {
            let x = if mirrored { width - 1 - x } else { x };
            x * image.width / width
        })
        .collect();
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        let row = &image.pixels[y * image.height / height * image.width..][..image.width];
        pixels.extend(columns.iter().map(|x| row[*x]));
    }
    Image::new(width, height, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Engine, Event};

    #[test]
    fn frames_can_stand_on_their_head() {
        let bytes: Vec<u8> = (0..16).collect();
        assert_eq!(frame(&bytes, 2, 2, false).unwrap().pixels[0], 0xff02_0100);
        assert_eq!(frame(&bytes, 2, 2, true).unwrap().pixels[0], 0xff0a_0908);
        assert!(frame(&bytes, 3, 2, false).is_none());
        let image = Image::new(2, 1, vec![1, 2]);
        assert_eq!(quick(&image, 4, 1, true).pixels, [2, 2, 1, 1]);
    }

    /// Writes a film with sound, as the camera does, and reads it again with the player.
    #[test]
    fn films_can_be_played() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let _foundation = Foundation::start().unwrap();
        let path = std::env::temp_dir().join(format!("rs-film-{}.mp4", std::process::id()));
        let film = Film::start(&path, (320, 240), true).unwrap();
        for index in 0..45u32 {
            // Red above, blue below.
            let pixels =
                (0..320 * 240).map(|n| if n < 320 * 120 { 0xffff_0000 } else { 0xff00_00ff });
            film.picture(&Image::new(320, 240, pixels.collect()), i64::from(index) * 333_333)
                .unwrap();
            film.sound(&vec![0; RATE as usize / 30 * 2], i64::from(index) * 333_333).unwrap();
        }
        film.finish().unwrap();
        let engine = Engine::new(Default::default(), 0).unwrap();
        engine.set_volume(0.0);
        engine.open(&path.display().to_string()).unwrap();
        let mut events = Vec::new();
        for _ in 0..200 {
            events.extend(engine.event());
            if events.contains(&Event::Ready) || events.contains(&Event::Failed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(events.contains(&Event::Ready), "{events:?}");
        assert_eq!(engine.film(), Some((320, 240)));
        assert!((engine.length() - 1.5).abs() < 0.2, "{}", engine.length());
        engine.play();
        let mut image = None;
        for _ in 0..100 {
            image = engine.frame(160, 120, false);
            if image.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let image = image.expect("no frame");
        let [_, r, _, b] = image.pixels[20 * 160 + 80].to_be_bytes();
        assert!(r > 180 && b < 80, "the upper half is red");
        let [_, r, _, b] = image.pixels[100 * 160 + 80].to_be_bytes();
        assert!(b > 180 && r < 80, "the lower half is blue");
        drop(engine);
        if let Some(folder) = std::env::var_os("RS_PICTURES") {
            std::fs::copy(&path, PathBuf::from(folder).join("film.mp4")).unwrap();
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn can_be_drawn() {
        let camera = Camera::new();
        camera.devices.replace(Some(Vec::new()));
        app::picture(camera, "camera", (900.0, 640.0), 1.0);
    }
}
