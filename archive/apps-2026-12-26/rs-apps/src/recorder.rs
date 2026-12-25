//! Records from the microphone into WAV files, and plays and cuts them.

use std::{
    cell::{Cell, OnceCell, RefCell},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result, bail, ensure};
use rs_ui::{
    field::{Field, Reaction},
    geometry::{Color, Rect, rect},
    menu::{self, Item},
    monitor::cursor,
    painter::Align,
    shell,
    text::Type,
    theme,
    view::{Button, Input},
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, LPARAM, LRESULT, WAIT_OBJECT_0, WPARAM},
    Media::Audio::{
        CALLBACK_EVENT, HWAVEIN, WAVE_FORMAT_PCM, WAVEFORMATEX, WAVEHDR, WAVEINCAPSW, WHDR_DONE,
        waveInAddBuffer, waveInClose, waveInGetDevCapsW, waveInGetNumDevs, waveInOpen,
        waveInPrepareHeader, waveInReset, waveInStart, waveInUnprepareHeader,
    },
    System::Threading::{CreateEventW, WaitForSingleObject},
    UI::{
        Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_DELETE, VK_ESCAPE, VK_RETURN, VK_SPACE},
        Shell::FOLDERID_Documents,
        WindowsAndMessaging::WM_APP,
    },
};

use crate::{
    app::{self, App, Id, Mailbox, P, Post, Scroll, Ui, button, empty, main_button, time_text},
    dates, files,
    media::{Engine, Event},
};

const WM_APP_MEDIA: u32 = WM_APP + 4;
const TICK: usize = 1;
const RATE: u32 = 44_100;
/// Samples in one buffer: a twentieth of a second.
const CHUNK: usize = 2205;
const HEAD: u64 = 44;

/// The beginning of a WAV file with one channel of 16 bits.
fn head(bytes: u32, rate: u32) -> [u8; HEAD as usize] {
    let mut head = [0; HEAD as usize];
    head[0..4].copy_from_slice(b"RIFF");
    head[4..8].copy_from_slice(&(36 + bytes).to_le_bytes());
    head[8..16].copy_from_slice(b"WAVEfmt ");
    head[16..20].copy_from_slice(&16u32.to_le_bytes());
    head[20..22].copy_from_slice(&1u16.to_le_bytes());
    head[22..24].copy_from_slice(&1u16.to_le_bytes());
    head[24..28].copy_from_slice(&rate.to_le_bytes());
    head[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    head[32..34].copy_from_slice(&2u16.to_le_bytes());
    head[34..36].copy_from_slice(&16u16.to_le_bytes());
    head[36..40].copy_from_slice(b"data");
    head[40..44].copy_from_slice(&bytes.to_le_bytes());
    head
}

struct Wave {
    rate: u32,
    samples: Vec<i16>,
}

/// Reads what this program writes.
fn read_wave(path: &Path) -> Result<Wave> {
    let mut file = std::fs::File::open(path)?;
    let mut start = [0; HEAD as usize];
    file.read_exact(&mut start)?;
    ensure!(
        &start[0..4] == b"RIFF" && &start[36..40] == b"data" && start[34] == 16 && start[22] == 1,
        "not one of our recordings"
    );
    let rate = u32::from_le_bytes([start[24], start[25], start[26], start[27]]);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let samples = bytes.as_chunks::<2>().0.iter().map(|two| i16::from_le_bytes(*two)).collect();
    Ok(Wave { rate, samples })
}

fn write_wave(path: &Path, rate: u32, samples: &[i16]) -> Result<()> {
    let mut bytes = head(samples.len() as u32 * 2, rate).to_vec();
    bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    std::fs::write(path, bytes)?;
    Ok(())
}

/// The loudest sample in each of `count` equal parts, from 0 to 1.
fn peaks(samples: &[i16], count: usize) -> Vec<f32> {
    (0..count)
        .map(|part| {
            let (from, to) = (part * samples.len() / count, (part + 1) * samples.len() / count);
            let loudest = samples[from..to].iter().map(|sample| sample.unsigned_abs()).max();
            f32::from(loudest.unwrap_or(0)) / 32768.0
        })
        .collect()
}

enum News {
    /// Seconds so far, and how loud it is.
    Level(f64, f32),
    Done(Result<PathBuf>),
    List(Vec<Recording>),
    Shape(PathBuf, Vec<f32>),
}

struct Session {
    stop: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
}

struct Event0(HANDLE);

impl Drop for Event0 {
    fn drop(&mut self) {
        // SAFETY: our own handle, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn check(code: u32) -> Result<()> {
    match code {
        0 => Ok(()),
        2 => bail!("no microphone"),
        4 => bail!("the microphone is used by another program"),
        code => bail!("the microphone does not work (error {code})"),
    }
}

/// Records until told to stop. Runs on a thread of its own.
fn record(
    path: &Path,
    device: u32,
    stop: &AtomicBool,
    pause: &AtomicBool,
    post: &Post<News>,
) -> Result<()> {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let mut file = std::fs::File::create(path).context("could not create the file")?;
    file.write_all(&head(0, RATE))?;
    let mut total = 0u64;
    // SAFETY: the format, the buffers and their headers outlive the device, which is reset and
    // closed before they go. A buffer is only read while Windows has marked it as done.
    unsafe {
        let ready = Event0(CreateEventW(None, false, false, None)?);
        let mut input = HWAVEIN::default();
        let callback = Some(ready.0.0 as usize);
        check(waveInOpen(Some(&mut input), device, &format, callback, None, CALLBACK_EVENT))?;
        let mut buffers: Vec<Vec<i16>> = vec![vec![0; CHUNK]; 6];
        let mut headers: Vec<WAVEHDR> = buffers
            .iter_mut()
            .map(|buffer| WAVEHDR {
                lpData: windows::core::PSTR(buffer.as_mut_ptr().cast()),
                dwBufferLength: (CHUNK * 2) as u32,
                ..Default::default()
            })
            .collect();
        let size = size_of::<WAVEHDR>() as u32;
        let mut run = || -> Result<()> {
            for header in &mut headers {
                check(waveInPrepareHeader(input, header, size))?;
                check(waveInAddBuffer(input, header, size))?;
            }
            check(waveInStart(input))?;
            let mut next = 0;
            while !stop.load(Ordering::Relaxed) {
                if WaitForSingleObject(ready.0, 500) != WAIT_OBJECT_0 {
                    continue;
                }
                while std::ptr::read_volatile(&raw const headers[next].dwFlags) & WHDR_DONE != 0 {
                    let count = headers[next].dwBytesRecorded as usize / 2;
                    let samples = &buffers[next][..count.min(CHUNK)];
                    if !pause.load(Ordering::Relaxed) {
                        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
                        file.write_all(&bytes).context("could not write the file")?;
                        total += bytes.len() as u64;
                        let loud = peaks(samples, 1)[0];
                        post.send(News::Level(total as f64 / f64::from(RATE * 2), loud));
                    }
                    headers[next].dwFlags &= !WHDR_DONE;
                    check(waveInAddBuffer(input, &mut headers[next], size))?;
                    next = (next + 1) % headers.len();
                    // Four gigabytes are the end of the format.
                    ensure!(total < 0xf000_0000, "the recording is too long");
                }
            }
            Ok(())
        };
        let result = run();
        waveInReset(input);
        for header in &mut headers {
            waveInUnprepareHeader(input, header, size);
        }
        waveInClose(input);
        result?;
    }
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&head(total as u32, RATE))?;
    file.flush()?;
    ensure!(total > 0, "nothing was recorded");
    Ok(())
}

fn microphones() -> Vec<String> {
    // SAFETY: the pointer and the size describe `caps`.
    unsafe {
        (0..waveInGetNumDevs() as usize)
            .map(|index| {
                let mut caps = WAVEINCAPSW::default();
                waveInGetDevCapsW(index, &mut caps, size_of::<WAVEINCAPSW>() as u32);
                let name = caps.szPname;
                let end = name.iter().position(|unit| *unit == 0).unwrap_or(name.len());
                String::from_utf16_lossy(&name[..end])
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Recording {
    path: PathBuf,
    length: f64,
    when: String,
}

impl Recording {
    fn name(&self) -> String {
        self.path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
    }
}

fn folder() -> Result<PathBuf> {
    let folder = files::known_folder(&FOLDERID_Documents).context("no documents folder")?;
    let folder = folder.join("Sound Recordings");
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

fn list() -> Vec<Recording> {
    let Ok(folder) = folder() else { return Vec::new() };
    let mut found: Vec<(std::time::SystemTime, Recording)> =
        files::walk(&folder, &["wav", "m4a", "mp3"], 1000)
            .into_iter()
            .filter_map(|path| {
                let time = std::fs::metadata(&path).and_then(|meta| meta.modified()).ok()?;
                let days = time.elapsed().map_or(0, |age| age.as_secs() / 86_400) as i64;
                let when = dates::Date(dates::now().0.0 - days).text("d MMM yyyy");
                let length = files::tags(&path).length;
                Some((time, Recording { path, length, when }))
            })
            .collect();
    found.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    found.into_iter().map(|(_, recording)| recording).collect()
}

pub struct Recorder {
    engine: OnceCell<Engine>,
    session: RefCell<Option<Session>>,
    seconds: Cell<f64>,
    levels: RefCell<Vec<f32>>,
    recordings: RefCell<Vec<Recording>>,
    chosen: Cell<Option<usize>>,
    shape: RefCell<Vec<f32>>,
    /// Beginning and end of what stays when cutting, as shares.
    cut: Cell<Option<(f32, f32)>>,
    wave: Cell<Rect>,
    device: Cell<u32>,
    name: Field,
    naming: Cell<bool>,
    notice: RefCell<Option<String>>,
    list: Scroll,
    mail: Mailbox<News>,
}

impl Recorder {
    pub fn new() -> Self {
        Self {
            engine: OnceCell::new(),
            session: RefCell::default(),
            seconds: Cell::default(),
            levels: RefCell::default(),
            recordings: RefCell::default(),
            chosen: Cell::default(),
            shape: RefCell::default(),
            cut: Cell::default(),
            wave: Cell::default(),
            // WAVE_MAPPER: the one chosen in Windows.
            device: Cell::new(u32::MAX),
            name: Field::default(),
            naming: Cell::default(),
            notice: RefCell::default(),
            list: Scroll::default(),
            mail: Mailbox::default(),
        }
    }

    fn refresh(&self, ui: Ui) {
        self.mail.work(ui, |post| _ = post.send(News::List(list())));
    }

    fn start(&self, ui: Ui) {
        self.stop_playing();
        self.notice.take();
        self.chosen.set(None);
        self.levels.borrow_mut().clear();
        self.seconds.set(0.0);
        let session = Session { stop: Arc::default(), pause: Arc::default() };
        let (stop, pause) = (Arc::clone(&session.stop), Arc::clone(&session.pause));
        let device = self.device.get();
        self.session.replace(Some(session));
        self.mail.work(ui, move |post| {
            let (day, second) = dates::now();
            let run = || {
                let time = format!("{:02}.{:02}", second / 3600, second / 60 % 60);
                let path = folder()?.join(format!("Recording {} {time}.wav", day.code()));
                let path = files::free_name(&path);
                let result = record(&path, device, &stop, &pause, post);
                if result.is_err() && std::fs::metadata(&path).is_ok_and(|m| m.len() <= HEAD) {
                    let _ = std::fs::remove_file(&path);
                }
                result.map(|()| path)
            };
            post.send(News::Done(run()));
        });
    }

    fn stop(&self) {
        if let Some(session) = &*self.session.borrow() {
            session.stop.store(true, Ordering::Relaxed);
        }
    }

    fn stop_playing(&self) {
        if let Some(engine) = self.engine.get() {
            engine.pause();
        }
    }

    fn recording(&self) -> Option<Recording> {
        self.recordings.borrow().get(self.chosen.get()?).cloned()
    }

    fn choose(&self, ui: Ui, index: usize) {
        self.chosen.set(Some(index));
        self.cut.set(None);
        self.naming.set(false);
        self.shape.borrow_mut().clear();
        let Some(recording) = self.recording() else { return };
        if let Some(engine) = self.engine.get()
            && let Err(error) = engine.open(&recording.path.display().to_string())
        {
            tracing::warn!(%error, "cannot open the recording");
        }
        let path = recording.path;
        self.mail.work(ui, move |post| {
            if let Ok(wave) = read_wave(&path) {
                post.send(News::Shape(path, peaks(&wave.samples, 240)));
            }
        });
    }

    fn toggle(&self, ui: Ui) {
        let Some(engine) = self.engine.get() else { return };
        if engine.is_playing() {
            engine.pause();
        } else {
            if let Some((from, _)) = self.cut.get() {
                engine.seek(f64::from(from) * engine.length());
            }
            engine.play();
            ui.timer(TICK, 50);
        }
    }

    fn rename(&self, ui: Ui) {
        self.naming.set(false);
        let Some(recording) = self.recording() else { return };
        let bad = |c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c);
        let name: String = self.name.text().trim().chars().filter(|c| !bad(*c)).collect();
        if name.is_empty() || name == recording.name() {
            return;
        }
        self.stop_playing();
        let kind = recording.path.extension().unwrap_or_default().to_string_lossy().into_owned();
        let to = files::free_name(&recording.path.with_file_name(format!("{name}.{kind}")));
        // The player still holds the file open for a moment.
        self.chosen.set(None);
        if let Err(error) = std::fs::rename(&recording.path, to) {
            tracing::warn!(%error, "could not rename the recording");
            self.notice.replace(Some("The name could not be changed".into()));
        }
        self.refresh(ui);
    }

    fn save_cut(&self, ui: Ui) {
        let (Some(recording), Some((from, to))) = (self.recording(), self.cut.take()) else {
            return;
        };
        self.stop_playing();
        self.mail.work(ui, move |post| {
            let cut = || {
                let Wave { rate, samples } = read_wave(&recording.path)?;
                let at = |share: f32| (share * samples.len() as f32) as usize;
                let part = samples.get(at(from)..at(to).min(samples.len())).unwrap_or_default();
                ensure!(!part.is_empty(), "nothing is left");
                let path = files::free_name(&recording.path);
                write_wave(&path, rate, part)?;
                Ok(path)
            };
            post.send(News::Done(cut()));
        });
    }

    fn draw_recording(&self, p: &mut P<'_>, area: Rect, session: &Session) {
        let paused = session.pause.load(Ordering::Relaxed);
        let line = rect(area.x, area.y + 20.0, area.w, 70.0);
        let text = time_text(self.seconds.get() as u64);
        p.label(line, &text, Type::display(52.0, 600), theme::text(), Align::Center);
        let text = if paused { "Paused" } else { "Recording…" };
        p.label(line.offset(0.0, 52.0), text, theme::BODY, theme::muted(), Align::Center);
        let wave = rect(area.x + 16.0, area.y + 130.0, area.w - 32.0, area.h - 230.0);
        let levels = self.levels.borrow();
        let count = (wave.w / 5.0) as usize;
        let shown = &levels[levels.len().saturating_sub(count)..];
        for (index, level) in shown.iter().enumerate() {
            let x = wave.right() - (shown.len() - index) as f32 * 5.0;
            let h = (level.sqrt() * wave.h).max(3.0);
            p.fill(rect(x, wave.center().1 - h / 2.0, 3.0, h), 1.5, theme::accent());
        }
        let y = area.bottom() - 66.0;
        let middle = area.center().0;
        let text = if paused { "Go on" } else { "Pause" };
        let glyph = if paused { '\u{E720}' } else { '\u{E769}' };
        button(p, rect(middle - 126.0, y, 120.0, 44.0), Some(glyph), text, Id::Act("pause"));
        main_button(
            p,
            rect(middle + 6.0, y, 120.0, 44.0),
            Some('\u{E71A}'),
            "Stop",
            Id::Act("stop"),
        );
    }

    fn draw_chosen(&self, p: &mut P<'_>, area: Rect, recording: &Recording) {
        let engine = self.engine.get();
        let head = rect(area.x + 8.0, area.y + 6.0, area.w - 60.0, 34.0);
        if self.naming.get() {
            app::field(p, head, &self.name, "Name", true, Id::Act("name"));
        } else {
            p.label(head, &recording.name(), theme::SUBTITLE, theme::text(), Align::Left);
        }
        let more = rect(area.right() - 44.0, area.y + 6.0, 38.0, 34.0);
        p.button(more, 13.0, Id::Act("more"));
        p.glyph(more, '\u{E712}', 15.0, theme::text());
        let wave = rect(area.x + 14.0, area.y + 64.0, area.w - 28.0, (area.h - 210.0).max(60.0));
        self.wave.set(wave);
        p.zone(wave.inset(-6.0, 0.0), Id::Act("wave"));
        let shape = self.shape.borrow();
        let length = engine.map_or(0.0, Engine::length).max(0.01);
        let time = engine.map_or(0.0, Engine::time);
        let at = (time / length) as f32;
        let step = wave.w / shape.len().max(1) as f32;
        let cut = self.cut.get();
        for (index, level) in shape.iter().enumerate() {
            let share = index as f32 / shape.len() as f32;
            let h = (level.sqrt() * wave.h).max(2.0);
            let out = cut.is_some_and(|(from, to)| share < from || share > to);
            let color = match () {
                () if out => theme::disabled(),
                () if share <= at => theme::accent(),
                () => theme::muted(),
            };
            let x = wave.x + index as f32 * step;
            p.fill(rect(x, wave.center().1 - h / 2.0, (step - 1.0).max(1.0), h), 1.0, color);
        }
        if let Some((from, to)) = cut {
            for (index, share) in [from, to].into_iter().enumerate() {
                let x = wave.x + share * wave.w;
                p.fill(rect(x - 1.5, wave.y, 3.0, wave.h), 1.5, theme::text());
                p.fill(rect(x - 7.0, wave.center().1 - 14.0, 14.0, 28.0), 7.0, theme::text());
                p.zone(rect(x - 12.0, wave.y, 24.0, wave.h), Id::Item("cut", index));
            }
        }
        let line = rect(wave.x, wave.bottom() + 10.0, wave.w, 20.0);
        p.label(line, &time_text(time as u64), theme::CAPTION, theme::muted(), Align::Left);
        p.label(
            line,
            &time_text(recording.length.round() as u64),
            theme::CAPTION,
            theme::muted(),
            Align::Right,
        );
        let y = area.bottom() - 66.0;
        let middle = area.center().0;
        let playing = engine.is_some_and(Engine::is_playing);
        let glyph = if playing { '\u{E769}' } else { '\u{E768}' };
        main_button(p, rect(middle - 28.0, y, 56.0, 46.0), Some(glyph), "", Id::Act("play"));
        if cut.is_some() {
            button(
                p,
                rect(middle - 148.0, y + 4.0, 110.0, 38.0),
                None,
                "Cancel",
                Id::Act("end cut"),
            );
            button(
                p,
                rect(middle + 38.0, y + 4.0, 120.0, 38.0),
                Some('\u{E74E}'),
                "Save part",
                Id::Act("save cut"),
            );
        } else if !shape.is_empty() {
            button(
                p,
                rect(middle + 38.0, y + 4.0, 100.0, 38.0),
                Some('\u{E8C6}'),
                "Cut",
                Id::Act("start cut"),
            );
        }
    }

    fn click(&self, ui: Ui, id: Id) {
        match id {
            Id::Act("record") => self.start(ui),
            Id::Act("stop") => self.stop(),
            Id::Act("pause") => {
                if let Some(session) = &*self.session.borrow() {
                    session.pause.fetch_xor(true, Ordering::Relaxed);
                }
            }
            Id::Act("play") => self.toggle(ui),
            Id::Act("start cut") => self.cut.set(Some((0.0, 1.0))),
            Id::Act("end cut") => self.cut.set(None),
            Id::Act("save cut") => self.save_cut(ui),
            Id::Item("recording", index) => {
                if self.session.borrow().is_none() {
                    self.choose(ui, index);
                }
            }
            Id::Act("device") => {
                let mut items = vec![
                    Item::new(1, "The one chosen in Windows")
                        .checked(self.device.get() == u32::MAX),
                ];
                items.extend(microphones().into_iter().enumerate().map(|(index, name)| {
                    Item::new(index as u32 + 2, name).checked(self.device.get() == index as u32)
                }));
                match menu::show(items, cursor(), false) {
                    Some(1) => self.device.set(u32::MAX),
                    Some(index) => self.device.set(index - 2),
                    None => {}
                }
            }
            Id::Act("more") => self.more(ui),
            _ => {}
        }
    }

    fn more(&self, ui: Ui) {
        let Some(recording) = self.recording() else { return };
        let items = vec![
            Item::new(1, "Rename").glyph('\u{E8AC}'),
            Item::new(2, "Show in folder").glyph('\u{E8B7}'),
            Item::separator(),
            Item::new(3, "Delete").glyph('\u{E74D}').danger(),
        ];
        match menu::show(items, cursor(), false) {
            Some(1) => {
                self.name.set(&recording.name());
                self.name.select_all();
                self.naming.set(true);
            }
            Some(2) => {
                if let Err(error) = shell::show_in_folder(&recording.path.display().to_string()) {
                    tracing::warn!(%error, "could not show the folder");
                }
            }
            Some(3) => self.delete(ui),
            _ => {}
        }
    }

    fn delete(&self, ui: Ui) {
        let Some(recording) = self.recording() else { return };
        self.stop_playing();
        self.chosen.set(None);
        if let Err(error) = files::recycle(&recording.path) {
            tracing::warn!("could not delete the recording: {error:#}");
            self.notice.replace(Some("The recording could not be deleted".into()));
        }
        self.refresh(ui);
    }
}

impl App for Recorder {
    fn size(&self) -> (f32, f32) {
        (820.0, 540.0)
    }

    fn opened(&self, ui: Ui) {
        match Engine::new(ui.hwnd, WM_APP_MEDIA) {
            Ok(engine) => _ = self.engine.set(engine),
            Err(error) => tracing::error!(%error, "no Media Foundation"),
        }
        self.refresh(ui);
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        let area = area.inset(12.0, 12.0);
        let side = 240.0f32.min(area.w * 0.42);
        let recordings = self.recordings.borrow();
        let list = rect(area.x, area.y, side, area.h - 50.0);
        let row = 54.0;
        self.list.draw(p, list, recordings.len() as f32 * row, "list", |p, top| {
            for (index, recording) in recordings.iter().enumerate() {
                let line = rect(list.x, top + index as f32 * row, list.w - 12.0, row - 4.0);
                if self.chosen.get() == Some(index) {
                    p.glass(line, 12.0, 0.9);
                }
                p.button(line, 12.0, Id::Item("recording", index));
                let text = line.inset(12.0, 0.0);
                p.label(
                    Rect { h: 24.0, y: line.y + 4.0, ..text },
                    &recording.name(),
                    theme::BODY,
                    theme::text(),
                    Align::Left,
                );
                let small = Rect { h: 18.0, y: line.y + 27.0, ..text };
                p.label(small, &recording.when, theme::CAPTION, theme::muted(), Align::Left);
                let length = time_text(recording.length.round() as u64);
                p.label(small, &length, theme::CAPTION, theme::muted(), Align::Right);
            }
        });
        button(
            p,
            rect(area.x, area.bottom() - 40.0, side - 12.0, 38.0),
            Some('\u{E720}'),
            "Microphone",
            Id::Act("device"),
        );
        let page = area.skip_left(side + 6.0);
        p.well(page, 18.0, 0.16);
        if let Some(session) = &*self.session.borrow() {
            return self.draw_recording(p, page, session);
        }
        let bottom = page.bottom() - 66.0;
        if let Some(recording) = self.chosen.get().and_then(|index| recordings.get(index)) {
            self.draw_chosen(p, page, recording);
            let place = rect(page.x + 14.0, bottom + 4.0, 44.0, 38.0);
            button(p, place, Some('\u{E7C8}'), "", Id::Act("record"));
        } else {
            let place = page.middle(110.0, 110.0).offset(0.0, -20.0);
            let touch = p.zone(place, Id::Act("record"));
            let grow = p.spring(
                "record",
                if touch.hovered { 1.0 } else { 0.0 },
                rs_ui::motion::Feel::BOUNCY,
            );
            let size = 92.0 + 8.0 * grow;
            p.fill(place.middle(size, size), size / 2.0, Color::rgb(0xe5484d));
            p.glyph(place, '\u{E720}', 36.0, Color::WHITE);
            let line = rect(page.x, place.bottom() + 8.0, page.w, 24.0);
            p.label(line, "Press to record", theme::BODY, theme::muted(), Align::Center);
        }
        if let Some(text) = &*self.notice.borrow() {
            let line = rect(page.x + 10.0, page.y + 10.0, page.w - 20.0, 40.0);
            p.paragraph(line, text, theme::CAPTION, theme::attention(), Align::Center, 2);
        }
        if recordings.is_empty() {
            empty(p, list, '\u{E720}', "No recordings", "They are kept in Documents.");
        }
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        match input {
            Input::Click { id: Id::Item("recording", index), button: Button::Right, .. } => {
                self.choose(ui, index);
                self.more(ui);
            }
            Input::Click { id, button: Button::Left, .. } => self.click(ui, id),
            Input::Press { id: Some(Id::Act("wave")), at, .. }
            | Input::Move { held: Some(Id::Act("wave")), at } => {
                let wave = self.wave.get();
                let share = f64::from(((at.0 - wave.x) / wave.w).clamp(0.0, 1.0));
                if let Some(engine) = self.engine.get() {
                    engine.seek(share * engine.length());
                }
            }
            Input::Move { held: Some(Id::Item("cut", index)), at } => {
                let wave = self.wave.get();
                let share = ((at.0 - wave.x) / wave.w).clamp(0.0, 1.0);
                if let Some((from, to)) = self.cut.get() {
                    self.cut.set(Some(if index == 0 {
                        (share.min(to - 0.01), to)
                    } else {
                        (from, share.max(from + 0.01))
                    }));
                }
            }
            Input::Move { held: Some(Id::Act("list")), at } => self.list.drag(at.1),
            Input::Wheel { notches, .. } => self.list.wheel(notches),
            _ => return,
        }
        ui.repaint();
    }

    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        if self.naming.get() {
            match key {
                VK_RETURN => self.rename(ui),
                VK_ESCAPE => self.naming.set(false),
                _ => return self.name.key(key) != Reaction::Ignored,
            }
            return true;
        }
        match key {
            VK_SPACE if self.session.borrow().is_some() => self.click(ui, Id::Act("pause")),
            VK_SPACE => self.toggle(ui),
            VK_DELETE => self.delete(ui),
            VK_ESCAPE => self.cut.set(None),
            _ => return false,
        }
        true
    }

    fn character(&self, _: Ui, unit: u16) -> bool {
        self.naming.get() && self.name.character(unit)
    }

    fn timer(&self, ui: Ui, _: usize) {
        let Some(engine) = self.engine.get() else { return };
        if let Some((_, to)) = self.cut.get()
            && engine.time() >= f64::from(to) * engine.length()
        {
            engine.pause();
        }
        if !engine.is_playing() {
            ui.stop_timer(TICK);
        }
        ui.repaint();
    }

    fn news(&self, ui: Ui) {
        while let Some(news) = self.mail.take() {
            match news {
                News::Level(seconds, level) => {
                    self.seconds.set(seconds);
                    let mut levels = self.levels.borrow_mut();
                    levels.push(level);
                    if levels.len() > 4000 {
                        levels.drain(..2000);
                    }
                }
                News::Done(result) => {
                    self.session.take();
                    if let Err(error) = result {
                        tracing::warn!("recording failed: {error:#}");
                        self.notice.replace(Some(format!("{error:#}")));
                    }
                    self.refresh(ui);
                }
                News::List(list) => _ = self.recordings.replace(list),
                News::Shape(path, shape) => {
                    if self.recording().is_some_and(|recording| recording.path == path) {
                        self.shape.replace(shape);
                    }
                }
            }
        }
    }

    fn message(&self, ui: Ui, msg: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg != WM_APP_MEDIA {
            return None;
        }
        while let Some(event) = self.engine.get().and_then(Engine::event) {
            if event == Event::Ended
                && let Some(engine) = self.engine.get()
            {
                engine.seek(0.0);
            }
        }
        ui.repaint();
        Some(LRESULT(0))
    }

    fn closing(&self, ui: Ui) -> bool {
        app::remember_place("recorder", ui);
        self.stop_playing();
        if self.session.borrow().is_some() {
            // The thread still writes the length into the file.
            self.stop();
            for _ in 0..100 {
                match self.mail.take() {
                    Some(News::Done(_)) => break,
                    Some(_) => {}
                    None => std::thread::sleep(std::time::Duration::from_millis(20)),
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waves_survive_being_a_file() {
        let path = std::env::temp_dir().join(format!("rs-wave-{}.wav", std::process::id()));
        let samples: Vec<i16> =
            (0..RATE as i32).map(|n| ((n as f32 / 20.0).sin() * 16_000.0) as i16).collect();
        write_wave(&path, RATE, &samples).unwrap();
        let wave = read_wave(&path).unwrap();
        assert_eq!((wave.rate, wave.samples), (RATE, samples.clone()));
        let shape = peaks(&samples, 10);
        assert!(shape.iter().all(|peak| (0.45..0.52).contains(peak)), "{shape:?}");
        assert!((files::tags(&path).length - 1.0).abs() < 0.05, "Windows reads it, too");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(peaks(&[], 3), [0.0; 3]);
    }

    #[test]
    fn can_be_drawn() {
        let recorder = Recorder::new();
        let recording = |name: &str, length| Recording {
            path: PathBuf::from(format!("{name}.wav")),
            length,
            when: "25 Dec 2026".into(),
        };
        recorder.recordings.replace(vec![recording("Lecture", 1834.0), recording("محاضرة", 75.0)]);
        recorder.chosen.set(Some(0));
        recorder
            .shape
            .replace((0..240).map(|n| ((n as f32 / 9.0).sin().abs() * 0.6).powi(2)).collect());
        recorder.cut.set(Some((0.2, 0.8)));
        app::picture(recorder, "recorder", (820.0, 540.0), 1.0);
    }
}
