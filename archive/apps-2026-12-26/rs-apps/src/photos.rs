//! Looks at pictures: one after the other or all of a folder, and changes them a little.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use rs_ipc::config;
use rs_ui::{
    clipboard,
    field::ctrl_down,
    geometry::{Color, Rect, rect},
    image::{self, Icon, Image},
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::Align,
    shell, theme,
    view::{Button, Input},
};
use windows::Win32::{
    Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapFrameDecode,
        IWICImagingFactory, IWICMetadataQueryReader, WICConvertBitmapSource,
        WICDecodeMetadataCacheOnDemand,
    },
    System::{
        Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, StructuredStorage::PropVariantToUInt32},
        Variant::VT_EMPTY,
    },
    UI::{
        Input::KeyboardAndMouse::{
            VIRTUAL_KEY, VK_0, VK_ADD, VK_C, VK_DELETE, VK_END, VK_ESCAPE, VK_F5, VK_HOME, VK_LEFT,
            VK_O, VK_OEM_MINUS, VK_OEM_PLUS, VK_P, VK_R, VK_RIGHT, VK_S, VK_SPACE, VK_SUBTRACT,
        },
        Shell::FOLDERID_Pictures,
    },
};

use crate::{
    app::{self, App, Id, Mailbox, P, Scroll, Ui, button, empty, main_button, size_text},
    files::{self, PICTURES},
    player::slider,
};

const SHOW_TIMER: usize = 1;
const MOVIE_TIMER: usize = 2;
const SHOW_TIME: u32 = 4000;
/// More would not fit into memory comfortably.
const MOST_PIXELS: u64 = 120_000_000;

/// A picture in several sizes, each half as large as the one before.
struct Loaded {
    levels: Vec<Arc<Image>>,
    /// Of a moving picture: the frames and how long each stays, in milliseconds.
    movie: Vec<(Arc<Image>, u32)>,
    bytes: u64,
}

fn halves(image: Image) -> Vec<Arc<Image>> {
    let mut levels = vec![Arc::new(image)];
    while let Some(last) = levels.last().filter(|last| last.width.min(last.height) > 400) {
        let (width, height) = (last.width / 2, last.height / 2);
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            let rows = [2 * y, 2 * y + 1].map(|y| &last.pixels[y * last.width..][..last.width]);
            for x in 0..width {
                let four = [rows[0][2 * x], rows[0][2 * x + 1], rows[1][2 * x], rows[1][2 * x + 1]];
                // Two channels at a time.
                let half = |shift: u32| {
                    four.iter().map(|pixel| pixel >> shift & 0x00ff_00ff).sum::<u32>() >> 2
                        & 0x00ff_00ff
                };
                pixels.push(half(0) | half(8) << 8);
            }
        }
        let half = Arc::new(Image::new(width, height, pixels));
        levels.push(half);
    }
    levels
}

/// Reads a picture upright, and all frames if it moves. Needs COM.
fn load(path: &Path) -> windows::core::Result<Loaded> {
    let bytes = std::fs::read(path)?;
    // SAFETY: COM is initialized on this thread, `bytes` outlives everything that reads it, and
    // every target has exactly as many bytes as its pixels.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(&bytes)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        let read = |frame: &IWICBitmapFrameDecode| -> windows::core::Result<Image> {
            let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, frame)?;
            let (mut width, mut height) = (0, 0);
            source.GetSize(&mut width, &mut height)?;
            if u64::from(width) * u64::from(height) > MOST_PIXELS {
                return Err(windows::Win32::Foundation::E_OUTOFMEMORY.into());
            }
            let mut pixels = vec![0u32; (width * height) as usize];
            let target = std::slice::from_raw_parts_mut(
                pixels.as_mut_ptr().cast::<u8>(),
                size_of_val(pixels.as_slice()),
            );
            source.CopyPixels(std::ptr::null(), width * 4, target)?;
            Ok(Image::new(width as usize, height as usize, pixels))
        };
        let count = decoder.GetFrameCount()?;
        let first = decoder.GetFrame(0)?;
        let is_gif = files::has_kind(path, &["gif"]);
        let mut movie = Vec::new();
        if is_gif && count > 1 {
            let meta = decoder.GetMetadataQueryReader().ok();
            let size = |name| meta.as_ref().and_then(|meta| number(meta, name));
            let head = read(&first)?;
            let width = size(windows::core::w!("/logscrdesc/Width")).unwrap_or(head.width as u32);
            let height =
                size(windows::core::w!("/logscrdesc/Height")).unwrap_or(head.height as u32);
            let mut canvas = Image::new(
                width as usize,
                height as usize,
                vec![0; width as usize * height as usize],
            );
            let most =
                (MOST_PIXELS / (u64::from(width) * u64::from(height)).max(1)).min(600) as u32;
            for index in 0..count.min(most) {
                let frame = decoder.GetFrame(index)?;
                let meta = frame.GetMetadataQueryReader().ok();
                let value = |name| meta.as_ref().and_then(|meta| number(meta, name)).unwrap_or(0);
                let (left, top) = (
                    value(windows::core::w!("/imgdesc/Left")) as usize,
                    value(windows::core::w!("/imgdesc/Top")) as usize,
                );
                let delay = value(windows::core::w!("/grctlext/Delay")) * 10;
                let disposal = value(windows::core::w!("/grctlext/Disposal"));
                let part = read(&frame)?;
                let before = canvas.clone();
                lay(&mut canvas, &part, left, top, false);
                movie.push((Arc::new(canvas.clone()), if delay < 20 { 100 } else { delay }));
                match disposal {
                    2 => lay(&mut canvas, &part, left, top, true),
                    3 => canvas = before,
                    _ => {}
                }
            }
        }
        let orientation = first
            .GetMetadataQueryReader()
            .ok()
            .and_then(|meta| {
                number(&meta, windows::core::w!("/app1/ifd/{ushort=274}"))
                    .or_else(|| number(&meta, windows::core::w!("/ifd/{ushort=274}")))
            })
            .unwrap_or(1);
        let image = match movie.first() {
            Some((image, _)) => image.as_ref().clone(),
            None => upright(read(&first)?, orientation),
        };
        Ok(Loaded { levels: halves(image), movie, bytes: bytes.len() as u64 })
    }
}

fn number(meta: &IWICMetadataQueryReader, name: windows::core::PCWSTR) -> Option<u32> {
    let mut value = Default::default();
    // SAFETY: the name is a constant and `value` a valid out-pointer.
    unsafe {
        meta.GetMetadataByName(name, &mut value).ok()?;
        if value.vt() == VT_EMPTY {
            return None;
        }
        PropVariantToUInt32(&value).ok()
    }
}

/// Puts a frame onto the canvas, or clears its place.
fn lay(canvas: &mut Image, part: &Image, left: usize, top: usize, clear: bool) {
    for y in 0..part.height.min(canvas.height.saturating_sub(top)) {
        let width = part.width.min(canvas.width.saturating_sub(left));
        let to = &mut canvas.pixels[(top + y) * canvas.width + left..][..width];
        let from = &part.pixels[y * part.width..][..width];
        for (to, from) in to.iter_mut().zip(from) {
            if clear {
                *to = 0;
            } else if from >> 24 != 0 {
                *to = *from;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Left,
    Right,
    Mirror,
    Flip,
}

pub fn turned(image: &Image, turn: Turn) -> Image {
    let (w, h) = (image.width, image.height);
    let (width, height) = if matches!(turn, Turn::Left | Turn::Right) { (h, w) } else { (w, h) };
    let mut pixels = Vec::with_capacity(w * h);
    for y in 0..height {
        for x in 0..width {
            let (from_x, from_y) = match turn {
                Turn::Left => (w - 1 - y, x),
                Turn::Right => (y, h - 1 - x),
                Turn::Mirror => (w - 1 - x, y),
                Turn::Flip => (x, h - 1 - y),
            };
            pixels.push(image.pixels[from_y * w + from_x]);
        }
    }
    Image::new(width, height, pixels)
}

/// By the number cameras write into their pictures.
fn upright(image: Image, orientation: u32) -> Image {
    match orientation {
        2 => turned(&image, Turn::Mirror),
        3 => turned(&turned(&image, Turn::Right), Turn::Right),
        4 => turned(&image, Turn::Flip),
        5 => turned(&turned(&image, Turn::Right), Turn::Mirror),
        6 => turned(&image, Turn::Right),
        7 => turned(&turned(&image, Turn::Left), Turn::Mirror),
        8 => turned(&image, Turn::Left),
        _ => image,
    }
}

/// Brightness, contrast, saturation and warmth, each from -1 to 1.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Look([f32; 4]);

const LOOKS: [&str; 4] = ["Brightness", "Contrast", "Saturation", "Warmth"];

impl Look {
    fn apply(self, image: &mut Image) {
        if self == Self::default() {
            return;
        }
        let [light, contrast, color, warm] = self.0;
        let gain = if contrast < 0.0 { 1.0 + contrast * 0.8 } else { 1.0 + contrast * 1.5 };
        for pixel in &mut image.pixels {
            let [a, r, g, b] = pixel.to_be_bytes();
            if a == 0 {
                continue;
            }
            let most = f32::from(a);
            let mut parts = [r, g, b].map(|c| {
                let c = f32::from(c) / most;
                (c - 0.5) * gain + 0.5 + light * 0.5
            });
            let gray = 0.299 * parts[0] + 0.587 * parts[1] + 0.114 * parts[2];
            parts = parts.map(|c| gray + (c - gray) * (1.0 + color));
            parts[0] += warm * 0.12;
            parts[2] -= warm * 0.12;
            let [r, g, b] = parts.map(|c| (c.clamp(0.0, 1.0) * most) as u8);
            *pixel = u32::from_be_bytes([a, r, g, b]);
        }
    }
}

fn cropped(image: &Image, area: [f32; 4]) -> Image {
    let edge = |share: f32, size: usize| (share.clamp(0.0, 1.0) * size as f32).round() as usize;
    let (left, right) = (edge(area[0], image.width), edge(area[2], image.width));
    let (top, bottom) = (edge(area[1], image.height), edge(area[3], image.height));
    let (width, height) = (
        (right.max(left + 1) - left).min(image.width - left.min(image.width - 1)),
        (bottom.max(top + 1) - top).min(image.height - top.min(image.height - 1)),
    );
    let (left, top) = (left.min(image.width - width), top.min(image.height - height));
    let pixels = (top..top + height)
        .flat_map(|y| image.pixels[y * image.width + left..][..width].iter().copied())
        .collect();
    Image::new(width, height, pixels)
}

/// What is seen of a picture through a window of `width` x `height` pixels. `zoom` is pixels of
/// the screen for each pixel of the picture, and the middle of the window shows `middle`.
fn view(
    levels: &[Arc<Image>],
    width: usize,
    height: usize,
    zoom: f32,
    middle: (f32, f32),
) -> Image {
    let mut level = 0;
    let mut zoom = zoom;
    let mut middle = middle;
    while zoom <= 0.55 && level + 1 < levels.len() {
        let (from, to) = (&levels[level], &levels[level + 1]);
        let (sx, sy) = (to.width as f32 / from.width as f32, to.height as f32 / from.height as f32);
        middle = (middle.0 * sx, middle.1 * sy);
        zoom /= sx;
        level += 1;
    }
    let image = &levels[level];
    let mut pixels = vec![0u32; width * height];
    let sharp = zoom >= 3.0;
    // In 1/256 of a pixel.
    let place = |at: usize, size: usize, middle: f32| {
        ((at as f32 + 0.5 - size as f32 / 2.0) / zoom + middle - if sharp { 0.0 } else { 0.5 })
            * 256.0
    };
    let columns: Vec<i32> = (0..width).map(|x| place(x, width, middle.0).floor() as i32).collect();
    let (w, h) = (image.width as i32, image.height as i32);
    let mix = |a: u32, b: u32, f: u32| {
        let half = |a: u32, b: u32| {
            ((a & 0x00ff_00ff) * (256 - f) + (b & 0x00ff_00ff) * f) >> 8 & 0x00ff_00ff
        };
        half(a, b) | half(a >> 8, b >> 8) << 8
    };
    for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
        let y = place(y, height, middle.1).floor() as i32;
        let line = y >> 8;
        if y < -128 || line >= h {
            continue;
        }
        let (upper, lower) = (line.clamp(0, h - 1), (line + 1).clamp(0, h - 1));
        let upper = &image.pixels[(upper * w) as usize..][..w as usize];
        let lower = &image.pixels[(lower * w) as usize..][..w as usize];
        let fy = (y & 255) as u32;
        for (pixel, &x) in row.iter_mut().zip(&columns) {
            let column = x >> 8;
            if x < -128 || column >= w {
                continue;
            }
            let left = column.clamp(0, w - 1) as usize;
            if sharp {
                *pixel = upper[left];
                continue;
            }
            let right = (column + 1).clamp(0, w - 1) as usize;
            let fx = (x & 255) as u32;
            *pixel =
                mix(mix(upper[left], upper[right], fx), mix(lower[left], lower[right], fx), fy);
        }
    }
    Image::new(width, height, pixels)
}

enum News {
    Loaded(PathBuf, Result<Loaded, String>),
    Folder(Vec<PathBuf>),
    Gallery(Vec<PathBuf>),
    Small(PathBuf, Option<Image>),
    Saved(PathBuf, Result<(), String>),
}

#[derive(Clone)]
struct Edit {
    /// Turned, but not cut or colored yet.
    image: Rc<Vec<Arc<Image>>>,
    turns: usize,
    look: Look,
    /// Left, top, right and bottom as shares.
    crop: [f32; 4],
}

pub struct Photos {
    path: RefCell<Option<PathBuf>>,
    levels: RefCell<Vec<Arc<Image>>>,
    movie: RefCell<Vec<(Arc<Image>, u32)>>,
    frame: Cell<usize>,
    bytes: Cell<u64>,
    failed: RefCell<Option<String>>,
    folder: RefCell<Vec<PathBuf>>,
    gallery: RefCell<Vec<PathBuf>>,
    searching: Cell<bool>,
    small: RefCell<HashMap<PathBuf, Option<Icon>>>,
    /// `None` fits the window.
    zoom: Cell<Option<f32>>,
    middle: Cell<(f32, f32)>,
    grip: Cell<Option<(f32, f32)>>,
    stage: Cell<(Rect, f32)>,
    edit: RefCell<Option<Edit>>,
    /// The side of the crop that is dragged.
    side: Cell<Option<usize>>,
    slides: Cell<bool>,
    notice: RefCell<Option<String>>,
    list: Scroll,
    mail: Mailbox<News>,
}

impl Photos {
    pub fn new() -> Self {
        Self {
            path: RefCell::default(),
            levels: RefCell::default(),
            movie: RefCell::default(),
            frame: Cell::default(),
            bytes: Cell::default(),
            failed: RefCell::default(),
            folder: RefCell::default(),
            gallery: RefCell::default(),
            searching: Cell::default(),
            small: RefCell::default(),
            zoom: Cell::default(),
            middle: Cell::default(),
            grip: Cell::default(),
            stage: Cell::default(),
            edit: RefCell::default(),
            side: Cell::default(),
            slides: Cell::default(),
            notice: RefCell::default(),
            list: Scroll::default(),
            mail: Mailbox::default(),
        }
    }

    fn open(&self, ui: Ui, path: PathBuf) {
        self.edit.take();
        self.failed.take();
        self.notice.take();
        self.zoom.set(None);
        ui.stop_timer(MOVIE_TIMER);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        ui.set_title(&format!("{name} - Photos"));
        let known = self.folder.borrow().contains(&path);
        self.path.replace(Some(path.clone()));
        self.mail.work(ui, move |post| {
            let loaded = load(&path).map_err(|error| error.message());
            post.send(News::Loaded(path.clone(), loaded));
            if !known && let Some(folder) = path.parent() {
                let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
                    .map(|items| items.flatten().map(|item| item.path()).collect())
                    .unwrap_or_default();
                files.retain(|file| files::has_kind(file, &PICTURES));
                files.sort_by_cached_key(|file| natural(&file.to_string_lossy()));
                post.send(News::Folder(files));
            }
        });
    }

    fn step(&self, ui: Ui, forward: bool) {
        let next = {
            let folder = self.folder.borrow();
            let path = self.path.borrow();
            let at = folder.iter().position(|file| Some(file) == path.as_ref());
            let Some(at) = at.filter(|_| folder.len() > 1) else { return };
            let count = folder.len();
            folder[(at + if forward { 1 } else { count - 1 }) % count].clone()
        };
        self.open(ui, next);
    }

    fn show_gallery(&self, ui: Ui) {
        self.path.take();
        self.edit.take();
        self.levels.borrow_mut().clear();
        self.movie.borrow_mut().clear();
        self.set_slides(ui, false);
        ui.set_title("Photos");
        if self.gallery.borrow().is_empty() && !self.searching.replace(true) {
            self.mail.work(ui, |post| {
                let folder = files::known_folder(&FOLDERID_Pictures);
                let mut files =
                    folder.map(|folder| files::walk(&folder, &PICTURES, 4000)).unwrap_or_default();
                files.sort_by_cached_key(|file| {
                    let time = std::fs::metadata(file).and_then(|meta| meta.modified()).ok();
                    std::cmp::Reverse(time)
                });
                post.send(News::Gallery(files.clone()));
                for file in files {
                    let small = image::thumbnail(&file.display().to_string(), 256).ok();
                    if !post.send(News::Small(file, small)) {
                        break;
                    }
                }
            });
        }
    }

    fn set_slides(&self, ui: Ui, on: bool) {
        self.slides.set(on);
        if on {
            ui.timer(SHOW_TIMER, SHOW_TIME);
        } else {
            ui.stop_timer(SHOW_TIMER);
        }
    }

    fn size(&self) -> Option<(f32, f32)> {
        let image = self.current()?;
        image.first().map(|image| (image.width as f32, image.height as f32))
    }

    fn current(&self) -> Option<Vec<Arc<Image>>> {
        if let Some(edit) = &*self.edit.borrow() {
            return Some(edit.image.to_vec());
        }
        let levels = self.levels.borrow();
        (!levels.is_empty()).then(|| levels.clone())
    }

    /// Pixels of the screen for each pixel of the picture.
    fn actual_zoom(&self) -> f32 {
        let (stage, scale) = self.stage.get();
        let Some((width, height)) = self.size() else { return 1.0 };
        let fit = (stage.w * scale / width).min(stage.h * scale / height);
        // A small picture is not blown up.
        self.zoom.get().unwrap_or(fit.min(1.0))
    }

    fn zoom_by(&self, factor: f32, at: Option<(f32, f32)>) {
        let Some((width, height)) = self.size() else { return };
        let old = self.actual_zoom();
        let new = (old * factor).clamp(0.02, 40.0);
        let (stage, scale) = self.stage.get();
        if self.zoom.get().is_none() {
            self.middle.set((width / 2.0, height / 2.0));
        }
        if let Some(at) = at {
            let (cx, cy) = stage.center();
            let (dx, dy) = ((at.0 - cx) * scale, (at.1 - cy) * scale);
            let (x, y) = self.middle.get();
            self.middle.set((x + dx / old - dx / new, y + dy / old - dy / new));
        }
        self.zoom.set(Some(new));
        self.hold();
    }

    /// Keeps the picture in the window.
    fn hold(&self) {
        let Some((width, height)) = self.size() else { return };
        let (stage, scale) = self.stage.get();
        let zoom = self.actual_zoom();
        let keep = |at: f32, size: f32, window: f32| {
            let half = window * scale / zoom / 2.0;
            if half * 2.0 >= size { size / 2.0 } else { at.clamp(half, size - half) }
        };
        let (x, y) = self.middle.get();
        self.middle.set((keep(x, width, stage.w), keep(y, height, stage.h)));
    }

    fn turn(&self, turn: Turn) {
        self.start_edit();
        if let Some(edit) = &mut *self.edit.borrow_mut()
            && let Some(first) = edit.image.first()
        {
            edit.image = Rc::new(halves(turned(first, turn)));
            edit.turns += 1;
            edit.crop = [0.0, 0.0, 1.0, 1.0];
        }
        self.zoom.set(None);
    }

    fn start_edit(&self) {
        if self.edit.borrow().is_none() && !self.levels.borrow().is_empty() {
            let image = Rc::new(self.levels.borrow().clone());
            let edit = Edit { image, turns: 0, look: Look::default(), crop: [0.0, 0.0, 1.0, 1.0] };
            self.edit.replace(Some(edit));
            self.zoom.set(None);
        }
    }

    fn save(&self, ui: Ui, copy: bool) {
        let Some(path) = self.path.borrow().clone() else { return };
        let Some(edit) = self.edit.borrow().clone() else { return };
        let Some(first) = edit.image.first().cloned() else { return };
        let writable = files::has_kind(&path, &["png", "jpg", "jpeg", "bmp", "tif", "tiff"]);
        let target = if copy || !writable {
            let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let kind = if writable {
                path.extension().unwrap_or_default().to_string_lossy().into_owned()
            } else {
                "png".into()
            };
            let kinds = [
                ("PNG", "*.png"),
                ("JPEG", "*.jpg;*.jpeg"),
                ("BMP", "*.bmp"),
                ("TIFF", "*.tif;*.tiff"),
            ];
            let name = files::free_name(&path.with_file_name(format!("{name}.{kind}")));
            let name = name.file_name().unwrap_or_default().to_string_lossy().into_owned();
            match files::ask_save(ui.hwnd, &name, &kinds) {
                Some(target) => target,
                None => return,
            }
        } else {
            path
        };
        self.mail.work(ui, move |post| {
            let mut image = cropped(&first, edit.crop);
            edit.look.apply(&mut image);
            let saved = files::save_picture(&image, &target).map_err(|error| format!("{error:#}"));
            post.send(News::Saved(target, saved));
        });
    }

    fn delete(&self, ui: Ui) {
        let Some(path) = self.path.borrow().clone() else { return };
        if let Err(error) = files::recycle(&path) {
            tracing::warn!("could not delete the picture: {error:#}");
            self.notice.replace(Some("The picture could not be deleted".into()));
            return;
        }
        let next = {
            let mut folder = self.folder.borrow_mut();
            let at = folder.iter().position(|file| *file == path);
            if let Some(at) = at {
                folder.remove(at);
            }
            at.and_then(|at| folder.get(at).or(folder.last()).cloned())
        };
        self.gallery.borrow_mut().retain(|file| *file != path);
        match next {
            Some(next) => self.open(ui, next),
            None => self.show_gallery(ui),
        }
        self.notice.replace(Some("Moved to the recycle bin".into()));
    }

    fn copy(&self) {
        let Some(image) = self.current().and_then(|levels| levels.first().cloned()) else { return };
        let copied = image.to_png().and_then(|png| clipboard::set_picture(&image, &png));
        let text = match copied {
            Ok(()) => "Copied",
            Err(error) => {
                tracing::warn!(%error, "could not copy the picture");
                "The picture could not be copied"
            }
        };
        self.notice.replace(Some(text.into()));
    }

    fn more(&self, ui: Ui) {
        let Some(path) = self.path.borrow().clone() else { return };
        let name = path.display().to_string();
        let items = vec![
            Item::new(1, "Copy").glyph('\u{E8C8}').hint("Ctrl+C"),
            Item::new(2, "Print").glyph('\u{E749}').hint("Ctrl+P"),
            Item::new(3, "Set as wallpaper").glyph('\u{E91B}'),
            Item::new(4, "Show in folder").glyph('\u{E8B7}'),
            Item::new(5, "Open with…").glyph('\u{E7AC}'),
            Item::separator(),
            Item::new(6, "Slideshow").glyph('\u{E786}').hint("F5"),
        ];
        let done = match menu::show(items, cursor(), false) {
            Some(1) => return self.copy(),
            Some(2) => shell::invoke(&name, "print"),
            Some(3) => {
                if let Err(error) = config::set("desktop", "wallpaper", name) {
                    tracing::warn!(%error, "could not set the wallpaper");
                } else {
                    self.notice.replace(Some("This is your wallpaper now".into()));
                }
                return;
            }
            Some(4) => shell::show_in_folder(&name),
            Some(5) => shell::invoke(&name, "openas"),
            Some(6) => return self.set_slides(ui, true),
            _ => return,
        };
        if let Err(error) = done {
            tracing::warn!(%error, "the action failed");
        }
    }

    fn draw_gallery(&self, p: &mut P<'_>, area: Rect) {
        let area = area.inset(12.0, 12.0);
        let head = rect(area.x + 4.0, area.y, area.w, 36.0);
        p.label(head, "Pictures", theme::SUBTITLE, theme::text(), Align::Left);
        let open = rect(area.right() - 100.0, area.y, 100.0, 34.0);
        button(p, open, Some('\u{E8E5}'), "Open", Id::Act("open"));
        let list = rect(area.x, area.y + 46.0, area.w, area.h - 46.0);
        let gallery = self.gallery.borrow();
        if gallery.is_empty() {
            let (title, text) = if self.searching.get() {
                ("Searching…", "Looking through your Pictures folder.")
            } else {
                ("No pictures", "Those in your Pictures folder appear here.")
            };
            return empty(p, list, '\u{E91B}', title, text);
        }
        let columns = (list.w / 170.0).floor().max(1.0);
        let side = (list.w - 12.0) / columns;
        let rows = gallery.len().div_ceil(columns as usize);
        let small = self.small.borrow();
        self.list.draw(p, list, rows as f32 * side, "list", |p, top| {
            for (index, path) in gallery.iter().enumerate() {
                let (column, row) = (index % columns as usize, index / columns as usize);
                let tile = rect(list.x + column as f32 * side, top + row as f32 * side, side, side)
                    .inset(4.0, 4.0);
                if tile.bottom() < list.y || tile.y > list.bottom() {
                    continue;
                }
                p.well(tile, 12.0, 0.28);
                match small.get(path) {
                    Some(Some(icon)) => p.icon(tile.inset(5.0, 5.0), icon, 1.0),
                    Some(None) => p.glyph(tile, '\u{E91B}', 26.0, theme::faint()),
                    None => {}
                }
                p.button(tile, 12.0, Id::Item("tile", index));
            }
        });
    }

    fn draw_picture(&self, p: &mut P<'_>, area: Rect) {
        let editing = self.edit.borrow().is_some();
        let mut stage = rect(area.x + 8.0, area.y + 48.0, area.w - 16.0, area.h - 56.0);
        if editing {
            stage = stage.skip_right(212.0);
        }
        self.stage.set((stage, p.scale()));
        self.hold();
        p.zone(stage, Id::Act("stage"));
        let edit = self.edit.borrow();
        if let Some(text) = &*self.failed.borrow() {
            empty(p, stage, '\u{E783}', "This picture cannot be shown", text);
        } else if let Some(levels) = self.current() {
            let (width, height) = ((stage.w * p.scale()) as usize, (stage.h * p.scale()) as usize);
            let zoom = self.actual_zoom();
            let middle = match self.zoom.get() {
                Some(_) => self.middle.get(),
                None => (levels[0].width as f32 / 2.0, levels[0].height as f32 / 2.0),
            };
            let movie = self.movie.borrow();
            let one;
            let levels = match movie.get(self.frame.get()).filter(|_| edit.is_none()) {
                Some((frame, _)) => {
                    one = [Arc::clone(frame)];
                    &one[..]
                }
                None => &levels[..],
            };
            let mut image = view(levels, width.max(1), height.max(1), zoom, middle);
            if let Some(edit) = &*edit {
                edit.look.apply(&mut image);
            }
            p.picture(stage, &image, 1.0);
        }
        if let Some(edit) = &*edit {
            self.draw_crop(p, edit);
            self.draw_edit(p, rect(stage.right() + 10.0, stage.y, 202.0, stage.h), edit);
        }
        self.draw_bar(p, rect(area.x + 8.0, area.y + 6.0, area.w - 16.0, 36.0));
        if self.folder.borrow().len() > 1 && !editing {
            for (forward, glyph) in [(false, '\u{E76B}'), (true, '\u{E76C}')] {
                let x = if forward { stage.right() - 48.0 } else { stage.x + 8.0 };
                let place = rect(x, stage.center().1 - 30.0, 40.0, 60.0);
                let id = Id::Act(if forward { "next" } else { "previous" });
                let near = p.pointer().is_some_and(|at| stage.contains(at));
                let light = p.spring(("arrow", forward), f32::from(near), Feel::SMOOTH);
                p.faded(light.clamp(0.0, 1.0), |p| {
                    p.fill(place, 20.0, theme::sheet().alpha(0.7));
                    p.button(place, 20.0, id);
                    p.glyph(place, glyph, 14.0, theme::text());
                });
            }
        }
        if let Some(text) = &*self.notice.borrow() {
            let width = p.text_width(text, theme::CAPTION) + 36.0;
            let place = rect(stage.center().0 - width / 2.0, stage.bottom() - 48.0, width, 32.0);
            p.fill(place, 16.0, theme::sheet().alpha(0.85));
            p.label(place, text, theme::CAPTION, theme::text(), Align::Center);
        }
    }

    fn draw_bar(&self, p: &mut P<'_>, bar: Rect) {
        let mut x = bar.x;
        let mut sign = |p: &mut P<'_>, glyph: char, name: &'static str| {
            let place = rect(x, bar.y, 38.0, 34.0);
            p.button(place, 13.0, Id::Act(name));
            p.glyph(place, glyph, 15.0, theme::text());
            x += 42.0;
        };
        sign(p, '\u{F0E2}', "gallery");
        sign(p, '\u{E8E5}', "open");
        sign(p, '\u{E7AD}', "rotate");
        sign(p, '\u{E70F}', "edit");
        sign(p, '\u{E74D}', "delete");
        sign(p, '\u{E712}', "more");
        let path = self.path.borrow();
        let name = path.as_ref().and_then(|path| path.file_name()).unwrap_or_default();
        let mut text = name.to_string_lossy().into_owned();
        if let Some((width, height)) = self.size() {
            text += &format!("  ·  {width} × {height}");
        }
        if self.bytes.get() > 0 {
            text += &format!("  ·  {}", size_text(self.bytes.get()));
        }
        let right = bar.right() - 150.0;
        let middle = rect(x + 10.0, bar.y, (right - x - 20.0).max(0.0), 34.0);
        p.label(middle, &text, theme::CAPTION, theme::muted(), Align::Center);
        for (index, (glyph, name)) in
            [('\u{E71F}', "smaller"), ('\u{E8A3}', "larger")].into_iter().enumerate()
        {
            let place = rect(right + index as f32 * 112.0, bar.y, 38.0, 34.0);
            p.button(place, 13.0, Id::Act(name));
            p.glyph(place, glyph, 15.0, theme::text());
        }
        let percent = rect(right + 40.0, bar.y, 70.0, 34.0);
        p.button(percent, 13.0, Id::Act("fit"));
        let text = format!("{}%", (self.actual_zoom() * 100.0).round());
        p.label(percent, &text, theme::CAPTION_STRONG, theme::text(), Align::Center);
    }

    /// Where the picture is on the screen, while it fits.
    fn picture_place(&self) -> Option<Rect> {
        let (stage, scale) = self.stage.get();
        let (width, height) = self.size()?;
        let zoom = self.actual_zoom();
        Some(stage.middle(width * zoom / scale, height * zoom / scale))
    }

    fn draw_crop(&self, p: &mut P<'_>, edit: &Edit) {
        let Some(place) = self.picture_place().filter(|_| self.zoom.get().is_none()) else {
            return;
        };
        let [left, top, right, bottom] = edit.crop;
        let inner = rect(
            place.x + left * place.w,
            place.y + top * place.h,
            (right - left) * place.w,
            (bottom - top) * place.h,
        );
        let dark = Color::rgb(0).alpha(0.55);
        for side in [
            rect(place.x, place.y, place.w, inner.y - place.y),
            rect(place.x, inner.bottom(), place.w, place.bottom() + 1.0 - inner.bottom()),
            rect(place.x, inner.y, inner.x - place.x, inner.h),
            rect(inner.right(), inner.y, place.right() - inner.right(), inner.h),
        ] {
            p.fill(side, 0.0, dark);
        }
        p.stroke(inner, 0.0, Color::WHITE);
        let (cx, cy) = inner.center();
        // Left, top, right, bottom, and the corners between them.
        let grips = [
            (inner.x, cy),
            (cx, inner.y),
            (inner.right(), cy),
            (cx, inner.bottom()),
            (inner.x, inner.y),
            (inner.right(), inner.y),
            (inner.right(), inner.bottom()),
            (inner.x, inner.bottom()),
        ];
        for (index, (x, y)) in grips.into_iter().enumerate() {
            p.zone(rect(x - 12.0, y - 12.0, 24.0, 24.0), Id::Item("grip", index));
            p.fill(rect(x - 6.0, y - 6.0, 12.0, 12.0), 6.0, Color::WHITE);
        }
    }

    fn drag_crop(&self, grip: usize, at: (f32, f32)) {
        let Some(place) = self.picture_place() else { return };
        let mut edit = self.edit.borrow_mut();
        let Some(edit) = &mut *edit else { return };
        let x = ((at.0 - place.x) / place.w).clamp(0.0, 1.0);
        let y = ((at.1 - place.y) / place.h).clamp(0.0, 1.0);
        let least = 0.03;
        let [left, top, right, bottom] = &mut edit.crop;
        if matches!(grip, 0 | 4 | 7) {
            *left = x.min(*right - least);
        }
        if matches!(grip, 2 | 5 | 6) {
            *right = x.max(*left + least);
        }
        if matches!(grip, 1 | 4 | 5) {
            *top = y.min(*bottom - least);
        }
        if matches!(grip, 3 | 6 | 7) {
            *bottom = y.max(*top + least);
        }
    }

    fn draw_edit(&self, p: &mut P<'_>, area: Rect, edit: &Edit) {
        p.card(area, 18.0);
        let inner = area.inset(14.0, 14.0);
        p.label(
            rect(inner.x, inner.y, inner.w, 22.0),
            "Edit",
            theme::STRONG,
            theme::text(),
            Align::Left,
        );
        let turns = [
            ('\u{E7A7}', "turn left"),
            ('\u{E7A6}', "turn right"),
            ('\u{E8AB}', "mirror"),
            ('\u{E8CB}', "flip"),
        ];
        let w = inner.w / 4.0;
        for (index, (glyph, name)) in turns.into_iter().enumerate() {
            let place = rect(inner.x + index as f32 * w, inner.y + 30.0, w, 36.0).inset(3.0, 0.0);
            button(p, place, Some(glyph), "", Id::Act(name));
        }
        for (index, name) in LOOKS.into_iter().enumerate() {
            let y = inner.y + 84.0 + index as f32 * 46.0;
            let line = rect(inner.x, y, inner.w, 18.0);
            p.label(line, name, theme::CAPTION, theme::muted(), Align::Left);
            let value = edit.look.0[index];
            let text = format!("{:+}", (value * 100.0).round());
            p.label(line, &text, theme::CAPTION, theme::muted(), Align::Right);
            slider(
                p,
                rect(inner.x, y + 20.0, inner.w, 14.0),
                (value + 1.0) / 2.0,
                Id::Item("look", index),
            );
        }
        let y = inner.bottom() - 34.0;
        button(p, rect(inner.x, y, inner.w, 34.0), None, "Cancel", Id::Act("cancel"));
        button(
            p,
            rect(inner.x, y - 42.0, inner.w, 34.0),
            Some('\u{E792}'),
            "Save a copy",
            Id::Act("save copy"),
        );
        main_button(
            p,
            rect(inner.x, y - 84.0, inner.w, 34.0),
            Some('\u{E74E}'),
            "Save",
            Id::Act("save"),
        );
    }

    fn drag_look(&self, index: usize, x: f32) {
        let (stage, _) = self.stage.get();
        let left = stage.right() + 24.0;
        let share = ((x - left) / 174.0).clamp(0.0, 1.0) * 2.0 - 1.0;
        if let Some(edit) = &mut *self.edit.borrow_mut() {
            edit.look.0[index] = if share.abs() < 0.04 { 0.0 } else { share };
        }
    }

    fn click(&self, ui: Ui, id: Id) {
        self.notice.take();
        match id {
            Id::Item("tile", index) => {
                let gallery = self.gallery.borrow().clone();
                if let Some(path) = gallery.get(index).cloned() {
                    self.folder.replace(gallery);
                    self.open(ui, path);
                }
            }
            Id::Act("gallery") => self.show_gallery(ui),
            Id::Act("open") => {
                let patterns =
                    PICTURES.iter().map(|kind| format!("*.{kind}")).collect::<Vec<_>>().join(";");
                let files = files::ask_open(ui.hwnd, "Pictures", &patterns, false);
                if !files.is_empty() {
                    self.arguments(ui, files);
                }
            }
            Id::Act("next") => self.step(ui, true),
            Id::Act("previous") => self.step(ui, false),
            Id::Act("rotate" | "turn right") => self.turn(Turn::Right),
            Id::Act("turn left") => self.turn(Turn::Left),
            Id::Act("mirror") => self.turn(Turn::Mirror),
            Id::Act("flip") => self.turn(Turn::Flip),
            Id::Act("edit") => {
                if self.edit.borrow().is_some() {
                    self.edit.take();
                } else {
                    self.start_edit();
                }
            }
            Id::Act("cancel") => _ = self.edit.take(),
            Id::Act("save") => self.save(ui, false),
            Id::Act("save copy") => self.save(ui, true),
            Id::Act("delete") => self.delete(ui),
            Id::Act("more") => self.more(ui),
            Id::Act("smaller") => self.zoom_by(1.0 / 1.25, None),
            Id::Act("larger") => self.zoom_by(1.25, None),
            Id::Act("fit") => {
                if self.zoom.get().is_some() {
                    self.zoom.set(None);
                } else {
                    let now = self.actual_zoom();
                    self.zoom_by(1.0 / now, None);
                }
            }
            _ => {}
        }
    }
}

/// So that `10.jpg` comes after `9.jpg`.
fn natural(name: &str) -> Vec<(String, u64)> {
    let mut parts = Vec::new();
    let mut rest = name.to_lowercase();
    while !rest.is_empty() {
        let digits = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let words: String = rest.drain(..digits).collect();
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let number: String = rest.drain(..end).collect();
        parts.push((words, number.parse().unwrap_or(0)));
    }
    parts
}

impl App for Photos {
    fn size(&self) -> (f32, f32) {
        (1000.0, 700.0)
    }

    fn opened(&self, ui: Ui) {
        self.show_gallery(ui);
    }

    fn takes_files(&self) -> bool {
        true
    }

    fn arguments(&self, ui: Ui, words: Vec<String>) {
        let files: Vec<PathBuf> = words.into_iter().map(PathBuf::from).collect();
        let Some(first) = files.first().cloned() else { return };
        self.folder.replace(if files.len() > 1 { files } else { Vec::new() });
        self.open(ui, first);
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        if self.path.borrow().is_some() {
            self.draw_picture(p, area);
        } else {
            self.draw_gallery(p, area);
        }
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        match input {
            Input::Click { id: Id::Act("stage"), button: Button::Right, .. } => self.more(ui),
            Input::Click { id, button: Button::Left, .. } => self.click(ui, id),
            Input::Press { id: Some(Id::Act("stage")), at, count, button: Button::Left } => {
                if count == 2 {
                    if self.zoom.get().is_some() {
                        self.zoom.set(None);
                    } else {
                        let now = self.actual_zoom();
                        self.zoom_by(if now < 0.95 { 1.0 / now } else { 2.0 }, Some(at));
                    }
                }
                self.grip.set(Some(at));
            }
            Input::Move { held: Some(Id::Act("stage")), at } => {
                if let Some(from) = self.grip.replace(Some(at))
                    && self.zoom.get().is_some()
                {
                    let (_, scale) = self.stage.get();
                    let zoom = self.actual_zoom() / scale;
                    let (x, y) = self.middle.get();
                    self.middle.set((x - (at.0 - from.0) / zoom, y - (at.1 - from.1) / zoom));
                    self.hold();
                }
            }
            Input::Press { id: Some(Id::Item("grip", grip)), .. } => self.side.set(Some(grip)),
            Input::Move { held: Some(Id::Item("grip", grip)), at } => self.drag_crop(grip, at),
            Input::Press { id: Some(Id::Item("look", index)), at, .. }
            | Input::Move { held: Some(Id::Item("look", index)), at } => {
                self.drag_look(index, at.0);
            }
            Input::Move { held: Some(Id::Act("list")), at } => self.list.drag(at.1),
            Input::Move { .. } if self.path.borrow().is_some() => return,
            Input::Hover(_) => {}
            Input::Wheel { notches, .. } => {
                if self.path.borrow().is_none() {
                    self.list.wheel(notches);
                } else {
                    let at = rs_ui::view::from_screen(ui.hwnd, cursor());
                    self.zoom_by(1.2f32.powf(notches), Some(at));
                }
            }
            Input::Release { button: Button::Back, .. } => self.step(ui, false),
            Input::Release { button: Button::Forward, .. } => self.step(ui, true),
            _ => return,
        }
        ui.repaint();
    }

    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        if self.path.borrow().is_none() {
            if ctrl_down() && key == VK_O {
                self.click(ui, Id::Act("open"));
                return true;
            }
            return false;
        }
        let editing = self.edit.borrow().is_some();
        match key {
            VK_LEFT if !editing => self.step(ui, false),
            VK_RIGHT | VK_SPACE if !editing => self.step(ui, true),
            VK_HOME | VK_END if !editing => {
                let folder = self.folder.borrow().clone();
                let to = if key == VK_HOME { folder.first() } else { folder.last() };
                if let Some(to) = to.cloned() {
                    self.open(ui, to);
                }
            }
            VK_ESCAPE if self.slides.get() => self.set_slides(ui, false),
            VK_ESCAPE if editing => _ = self.edit.take(),
            VK_ESCAPE => self.show_gallery(ui),
            VK_DELETE if !editing => self.delete(ui),
            VK_F5 => self.set_slides(ui, !self.slides.get()),
            VK_ADD | VK_OEM_PLUS => self.zoom_by(1.25, None),
            VK_SUBTRACT | VK_OEM_MINUS => self.zoom_by(0.8, None),
            VK_0 if ctrl_down() => self.zoom.set(None),
            VK_C if ctrl_down() => self.copy(),
            VK_S if ctrl_down() && editing => self.save(ui, false),
            VK_O if ctrl_down() => self.click(ui, Id::Act("open")),
            VK_R if ctrl_down() => self.turn(Turn::Right),
            VK_P if ctrl_down() => {
                if let Some(path) = &*self.path.borrow()
                    && let Err(error) = shell::invoke(&path.display().to_string(), "print")
                {
                    tracing::warn!(%error, "could not print");
                }
            }
            _ => return false,
        }
        true
    }

    fn timer(&self, ui: Ui, id: usize) {
        if id == SHOW_TIMER {
            return self.step(ui, true);
        }
        let movie = self.movie.borrow();
        if movie.is_empty() || ui.is_minimized() {
            return ui.stop_timer(MOVIE_TIMER);
        }
        let next = (self.frame.get() + 1) % movie.len();
        self.frame.set(next);
        ui.timer(MOVIE_TIMER, movie[next].1);
        ui.repaint();
    }

    fn minimized(&self, ui: Ui, minimized: bool) {
        if !minimized && !self.movie.borrow().is_empty() {
            ui.timer(MOVIE_TIMER, 50);
        }
    }

    fn news(&self, ui: Ui) {
        while let Some(news) = self.mail.take() {
            match news {
                News::Loaded(path, loaded) => {
                    // The user may have gone on already.
                    if self.path.borrow().as_ref() != Some(&path) {
                        continue;
                    }
                    self.frame.set(0);
                    match loaded {
                        Ok(Loaded { levels, movie, bytes }) => {
                            if let Some((_, delay)) = movie.first() {
                                ui.timer(MOVIE_TIMER, *delay);
                            }
                            self.levels.replace(levels);
                            self.movie.replace(movie);
                            self.bytes.set(bytes);
                        }
                        Err(error) => {
                            self.levels.borrow_mut().clear();
                            self.movie.borrow_mut().clear();
                            self.failed.replace(Some(error));
                        }
                    }
                }
                News::Folder(files) => {
                    if self.folder.borrow().is_empty() {
                        self.folder.replace(files);
                    }
                }
                News::Gallery(files) => {
                    self.searching.set(false);
                    self.gallery.replace(files);
                }
                News::Small(path, small) => {
                    self.small.borrow_mut().insert(path, small.map(Icon::from));
                }
                News::Saved(path, result) => match result {
                    Ok(()) => {
                        self.edit.take();
                        self.small.borrow_mut().remove(&path);
                        self.open(ui, path);
                        self.notice.replace(Some("Saved".into()));
                    }
                    Err(error) => {
                        tracing::warn!(error, "could not save the picture");
                        self.notice.replace(Some("The picture could not be saved".into()));
                    }
                },
            }
        }
    }

    fn closing(&self, ui: Ui) -> bool {
        app::remember_place("photos", ui);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(width: usize, height: usize) -> Image {
        Image::new(width, height, (0..width * height).map(|n| 0xff00_0000 | n as u32).collect())
    }

    #[test]
    fn turning() {
        let image = numbered(3, 2);
        let low = |image: &Image| image.pixels.iter().map(|p| p & 255).collect::<Vec<_>>();
        assert_eq!(low(&turned(&image, Turn::Right)), [3, 0, 4, 1, 5, 2]);
        assert_eq!(low(&turned(&image, Turn::Left)), [2, 5, 1, 4, 0, 3]);
        assert_eq!(low(&turned(&image, Turn::Mirror)), [2, 1, 0, 5, 4, 3]);
        assert_eq!(low(&upright(image.clone(), 3)), [5, 4, 3, 2, 1, 0]);
        assert_eq!(upright(image.clone(), 6), turned(&image, Turn::Right));
    }

    #[test]
    fn cutting_and_coloring() {
        let image = numbered(10, 10);
        let part = cropped(&image, [0.2, 0.3, 0.7, 0.5]);
        assert_eq!((part.width, part.height, part.pixels[0] & 255), (5, 2, 32));
        let one = cropped(&image, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!((one.width, one.height), (1, 1), "never empty");
        let mut gray = Image::new(1, 1, vec![0xff80_4020]);
        Look([0.0, 0.0, -1.0, 0.0]).apply(&mut gray);
        let [_, r, g, b] = gray.pixels[0].to_be_bytes();
        assert!(r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1);
    }

    #[test]
    fn views_show_the_right_part() {
        let mut image = Image::new(1000, 1000, vec![0xff00_0000; 1_000_000]);
        for y in 500..1000 {
            image.pixels[y * 1000 + 500..(y + 1) * 1000].fill(0xffff_ffff);
        }
        let levels = halves(image);
        assert_eq!(levels.len(), 3);
        let small = view(&levels, 100, 100, 0.1, (500.0, 500.0));
        assert_eq!(small.pixels[20 * 100 + 20], 0xff00_0000);
        assert_eq!(small.pixels[80 * 100 + 80], 0xffff_ffff);
        let far = view(&levels, 100, 100, 0.05, (500.0, 500.0));
        assert_eq!(far.pixels[0], 0, "nothing around it");
        let large = view(&levels, 100, 100, 8.0, (900.0, 900.0));
        assert!(large.pixels.iter().all(|pixel| *pixel == 0xffff_ffff));
    }

    #[test]
    fn names_with_numbers() {
        let mut names = ["b10.jpg", "b9.jpg", "a.jpg", "b9 copy.jpg"];
        names.sort_by_key(|name| natural(name));
        assert_eq!(names, ["a.jpg", "b9 copy.jpg", "b9.jpg", "b10.jpg"]);
    }

    #[test]
    fn can_be_drawn() {
        let photos = Photos::new();
        let (w, h) = (800, 500);
        let pixels = (0..w * h).map(|n| {
            let (x, y) = (n % w, n / w);
            u32::from_be_bytes([255, (x * 255 / w) as u8, (y * 255 / h) as u8, 140])
        });
        photos.levels.replace(halves(Image::new(w, h, pixels.collect())));
        photos.path.replace(Some(PathBuf::from("Sunset.jpg")));
        photos.bytes.set(2_345_678);
        photos.start_edit();
        if let Some(edit) = &mut *photos.edit.borrow_mut() {
            edit.crop = [0.1, 0.2, 0.9, 0.8];
        }
        app::picture(photos, "photos", (1000.0, 700.0), 1.0);
    }
}
