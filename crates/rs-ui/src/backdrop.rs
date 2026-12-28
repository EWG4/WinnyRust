//! What lies behind a window, made small and soft. Glass bends and colors it.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};

use windows::{
    Win32::{
        Foundation::{GENERIC_READ, RECT},
        Graphics::{
            Gdi::{
                BitBlt, CAPTUREBLT, COLOR_DESKTOP, GetDC, GetSysColor, ROP_CODE, ReleaseDC, SRCCOPY,
            },
            Imaging::{
                CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGR, IWICImagingFactory,
                WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
                WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand, WICRect,
            },
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
        },
        UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN, SPI_GETDESKWALLPAPER, SystemParametersInfoW,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

use crate::{gdi::Canvas, geometry::Color, surface::Surface};

/// `0x00RRGGBB` pixels, each covering `step` x `step` pixels of the screen.
pub struct Backdrop {
    left: i32,
    top: i32,
    step: usize,
    width: usize,
    height: usize,
    pixels: Vec<u32>,
}

impl Backdrop {
    /// The screen as it is now, including `reach` pixels around `area`.
    pub fn capture(area: RECT, reach: i32) -> Option<Self> {
        const STEP: usize = 2;
        let (left, top) = (area.left - reach, area.top - reach);
        let width = (area.right - area.left + 2 * reach).max(2) as usize;
        let height = (area.bottom - area.top + 2 * reach).max(2) as usize;
        let mut surface = Surface::new(width, height).ok()?;
        // SAFETY: the screen DC is released again; both DCs are valid for the call.
        unsafe {
            let screen = GetDC(None);
            let how = ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0);
            let (w, h) = (width as i32, height as i32);
            let result = BitBlt(surface.dc(), 0, 0, w, h, Some(screen), left, top, how);
            ReleaseDC(None, screen);
            result.ok()?;
        }
        let (small, w, h) = shrink(surface.pixels(), width, height, STEP);
        let mut backdrop = Self { left, top, step: STEP, width: w, height: h, pixels: small };
        backdrop.soften(3, 3);
        Some(backdrop)
    }

    /// [`Self::picture`], from a file if any of our programs has made it before. Decoding a large
    /// wallpaper takes longer than all the rest of opening a window.
    fn kept(monitor: RECT, path: &Path, color: Color) -> windows::core::Result<Self> {
        let Some(file) = cache_file(monitor, path, color) else {
            return Self::picture(monitor, path, color);
        };
        if let Some(known) = std::fs::read(&file).ok().and_then(|bytes| Self::parse(&bytes)) {
            return Ok(known);
        }
        let backdrop = Self::picture(monitor, path, color)?;
        if let Err(error) = backdrop.keep(&file) {
            tracing::debug!(%error, "the soft wallpaper is not kept");
        }
        Ok(backdrop)
    }

    fn keep(&self, file: &Path) -> std::io::Result<()> {
        /// One for each screen and each of the last wallpapers.
        const MOST: usize = 8;
        let Some(folder) = file.parent() else { return Ok(()) };
        std::fs::create_dir_all(folder)?;
        let mut old: Vec<_> = std::fs::read_dir(folder)?
            .flatten()
            .filter(|item| item.file_name().to_string_lossy().starts_with("glass-"))
            .filter_map(|item| Some((item.metadata().ok()?.modified().ok()?, item.path())))
            .collect();
        old.sort();
        let extra = (old.len() + 1).saturating_sub(MOST);
        old.into_iter().take(extra).for_each(|(_, path)| _ = std::fs::remove_file(path));
        let head = [self.left, self.top, self.step as i32, self.width as i32, self.height as i32];
        let mut bytes: Vec<u8> = head.iter().flat_map(|part| part.to_le_bytes()).collect();
        bytes.extend(self.pixels.iter().flat_map(|pixel| pixel.to_le_bytes()));
        let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(temporary, file)
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let words = bytes.as_chunks::<4>();
        let (words, []) = words else { return None };
        let (head, pixels) = words.split_first_chunk::<5>()?;
        let [left, top, step, width, height] = head.map(i32::from_le_bytes);
        let size = |length: i32| usize::try_from(length).ok().filter(|length| *length >= 2);
        let (step, width, height) = (usize::try_from(step).ok()?, size(width)?, size(height)?);
        let pixels: Vec<u32> = pixels.iter().map(|word| u32::from_le_bytes(*word)).collect();
        let whole = step > 0 && width.checked_mul(height) == Some(pixels.len());
        whole.then_some(Self { left, top, step, width, height, pixels })
    }

    #[cfg(test)]
    pub fn test(screen: RECT, color: impl Fn(usize, usize) -> u32) -> Self {
        let (width, height) = (screen.right as usize, screen.bottom as usize);
        let pixels = (0..width * height).map(|i| color(i % width, i / width)).collect();
        Self { left: 0, top: 0, step: 1, width, height, pixels }
    }

    fn plain(monitor: RECT, color: Color) -> Self {
        let pixels = vec![color.0 & 0x00ff_ffff; 4];
        let step = (monitor.right - monitor.left).max(monitor.bottom - monitor.top).max(2) as usize;
        Self { left: monitor.left, top: monitor.top, step, width: 2, height: 2, pixels }
    }

    fn picture(monitor: RECT, path: &Path, color: Color) -> windows::core::Result<Self> {
        const STEP: usize = 4;
        let width = ((monitor.right - monitor.left) as usize / STEP).max(2);
        let height = ((monitor.bottom - monitor.top) as usize / STEP).max(2);
        let mut canvas = load_wallpaper(path, monitor, STEP, Fit::chosen(), color)?;
        let pixels = canvas.pixels().to_vec();
        let (left, top) = (monitor.left, monitor.top);
        let mut backdrop = Self { left, top, step: STEP, width, height, pixels };
        backdrop.soften(3, 3);
        Ok(backdrop)
    }

    /// Several box blurs are as good as a Gaussian one.
    fn soften(&mut self, radius: usize, passes: usize) {
        let mut other = vec![0; self.pixels.len()];
        for _ in 0..passes {
            blur_rows(&self.pixels, &mut other, self.width, radius);
            transpose(&other, &mut self.pixels, self.width);
            blur_rows(&self.pixels, &mut other, self.height, radius);
            transpose(&other, &mut self.pixels, self.height);
        }
    }

    /// Of a part of the screen, 0 to 1.
    pub fn brightness(&self, area: RECT) -> f32 {
        const STEPS: i32 = 12;
        let mut sum = 0.0;
        for row in 0..STEPS {
            for column in 0..STEPS {
                let at = |from: i32, to: i32, step: i32| {
                    from as f32 + (to - from) as f32 * (step as f32 + 0.5) / STEPS as f32
                };
                let [r, g, b] =
                    self.sample(at(area.left, area.right, column), at(area.top, area.bottom, row));
                sum += 0.3 * r + 0.59 * g + 0.11 * b;
            }
        }
        sum / (STEPS * STEPS) as f32 / 255.0
    }

    /// The color at a point of the screen, between the pixels. Beyond the edge it repeats.
    pub fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let place = |at: f32, start: i32, size: usize| {
            let at = (at - start as f32) / self.step as f32 - 0.5;
            let at = at.clamp(0.0, (size - 1) as f32);
            let index = (at as usize).min(size - 2);
            (index, at - index as f32)
        };
        let (x, fx) = place(x, self.left, self.width);
        let (y, fy) = place(y, self.top, self.height);
        let at = y * self.width + x;
        let pick = |index: usize| {
            let pixel = self.pixels[index];
            [(pixel >> 16 & 255) as f32, (pixel >> 8 & 255) as f32, (pixel & 255) as f32]
        };
        let (a, b) = (pick(at), pick(at + 1));
        let (c, d) = (pick(at + self.width), pick(at + self.width + 1));
        std::array::from_fn(|i| {
            let above = a[i] + (b[i] - a[i]) * fx;
            let below = c[i] + (d[i] - c[i]) * fx;
            above + (below - above) * fy
        })
    }
}

fn shrink(pixels: &[u32], width: usize, height: usize, step: usize) -> (Vec<u32>, usize, usize) {
    let (w, h) = ((width / step).max(2), (height / step).max(2));
    let mut small = Vec::with_capacity(w * h);
    let count = (step * step) as u32;
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 3];
            for dy in 0..step {
                let row = (y * step + dy).min(height - 1) * width;
                for dx in 0..step {
                    let pixel = pixels[row + (x * step + dx).min(width - 1)];
                    sum[0] += pixel >> 16 & 255;
                    sum[1] += pixel >> 8 & 255;
                    sum[2] += pixel & 255;
                }
            }
            small.push(((sum[0] / count) << 16) | ((sum[1] / count) << 8) | (sum[2] / count));
        }
    }
    (small, w, h)
}

fn blur_rows(from: &[u32], to: &mut [u32], width: usize, radius: usize) {
    let count = (2 * radius + 1) as u32;
    for (source, target) in from.chunks_exact(width).zip(to.chunks_exact_mut(width)) {
        let at = |x: isize| source[x.clamp(0, width as isize - 1) as usize];
        let split = |pixel: u32| [pixel >> 16 & 255, pixel >> 8 & 255, pixel & 255];
        let mut sum = [0u32; 3];
        for x in -(radius as isize)..=radius as isize {
            for (total, channel) in sum.iter_mut().zip(split(at(x))) {
                *total += channel;
            }
        }
        for (x, pixel) in target.iter_mut().enumerate() {
            *pixel = ((sum[0] / count) << 16) | ((sum[1] / count) << 8) | (sum[2] / count);
            let (new, old) = (
                split(at(x as isize + radius as isize + 1)),
                split(at(x as isize - radius as isize)),
            );
            for i in 0..3 {
                sum[i] = sum[i] + new[i] - old[i];
            }
        }
    }
}

/// Rows become columns. `width` is that of `from`.
fn transpose(from: &[u32], to: &mut [u32], width: usize) {
    let height = from.len() / width;
    for (y, row) in from.chunks_exact(width).enumerate() {
        for (x, &pixel) in row.iter().enumerate() {
            to[x * height + y] = pixel;
        }
    }
}

/// Where the soft picture of this wallpaper is kept. `None` in development, so that tests leave
/// nothing behind.
fn cache_file(monitor: RECT, path: &Path, color: Color) -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        return None;
    }
    let facts = std::fs::metadata(path).ok()?;
    let place = (monitor.left, monitor.top, monitor.right, monitor.bottom);
    let key = (path, facts.len(), facts.modified().ok()?, place, color.0, Fit::chosen() as u8);
    let key = crate::motion::key(key);
    let folder = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"rs-shell\cache");
    Some(folder.join(format!("glass-{key:016x}.bin")))
}

// The wallpaper.

thread_local! {
    static CHOSEN: RefCell<(Option<PathBuf>, Option<Color>)> = const { RefCell::new((None, None)) };
    /// One per monitor, for as long as the wallpaper stays the same.
    static KNOWN: RefCell<Vec<(RECT, Rc<Backdrop>)>> = const { RefCell::new(Vec::new()) };
}

/// The desktop of one monitor. Needs COM.
pub fn desktop(monitor: RECT) -> Rc<Backdrop> {
    let known = KNOWN.with_borrow(|known| {
        known.iter().find(|(area, _)| *area == monitor).map(|(_, backdrop)| Rc::clone(backdrop))
    });
    known.unwrap_or_else(|| {
        let (path, color) = CHOSEN.with_borrow(Clone::clone);
        let color = color.unwrap_or_else(desktop_color);
        let backdrop = path
            .or_else(wallpaper_path)
            .and_then(|path| {
                Backdrop::kept(monitor, &path, color)
                    .inspect_err(|error| tracing::debug!(%error, "no wallpaper to look through"))
                    .ok()
            })
            .unwrap_or_else(|| Backdrop::plain(monitor, color));
        let backdrop = Rc::new(backdrop);
        KNOWN.with_borrow_mut(|known| {
            known.truncate(7);
            known.insert(0, (monitor, Rc::clone(&backdrop)));
        });
        backdrop
    })
}

/// Another wallpaper than that of Windows. Applies to this thread.
pub fn choose_wallpaper(path: Option<PathBuf>, color: Option<Color>) {
    CHOSEN.set((path, color));
    forget();
}

/// The wallpaper has changed.
pub fn forget() {
    KNOWN.with_borrow_mut(Vec::clear);
}

/// The wallpaper chosen in Windows.
pub fn wallpaper_path() -> Option<PathBuf> {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is writable and its length in characters is passed with it.
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buffer.len() as u32,
            Some(buffer.as_mut_ptr().cast()),
            Default::default(),
        )
    }
    .ok()?;
    let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
    (end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..end])))
}

pub fn desktop_color() -> Color {
    // SAFETY: no pointers are passed.
    let [_, b, g, r] = unsafe { GetSysColor(COLOR_DESKTOP) }.to_be_bytes();
    Color(u32::from_be_bytes([255, r, g, b]))
}

/// The size `source` needs to cover `target` completely, and the part of it to show.
fn cover(source: (u32, u32), target: (u32, u32)) -> ((u32, u32), (u32, u32)) {
    let (sw, sh) = (f64::from(source.0.max(1)), f64::from(source.1.max(1)));
    let scale = (f64::from(target.0) / sw).max(f64::from(target.1) / sh);
    let width = ((sw * scale).round() as u32).max(target.0);
    let height = ((sh * scale).round() as u32).max(target.1);
    ((width, height), ((width - target.0) / 2, (height - target.1) / 2))
}

/// How a wallpaper fills the screen, as chosen in Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Covers everything and loses the edges.
    Fill,
    /// Shows all of it, with bars in the color of the desktop.
    Whole,
    Stretch,
    /// At its own size, again and again.
    Tile,
    Center,
    /// One picture across all screens.
    Span,
}

impl Fit {
    pub fn chosen() -> Self {
        let read = |name: PCWSTR| {
            let mut buffer = [0u16; 16];
            let mut size = size_of_val(&buffer) as u32;
            // SAFETY: static strings; pointer and size describe the buffer.
            let result = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    w!("Control Panel\\Desktop"),
                    name,
                    RRF_RT_REG_SZ,
                    None,
                    Some(buffer.as_mut_ptr().cast()),
                    Some(&mut size),
                )
            };
            let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(0);
            result.is_ok().then(|| String::from_utf16_lossy(&buffer[..end]))
        };
        let tiled = read(w!("TileWallpaper")).as_deref() == Some("1");
        match read(w!("WallpaperStyle")).as_deref() {
            Some("0") if tiled => Self::Tile,
            Some("0") => Self::Center,
            Some("2") => Self::Stretch,
            Some("6") => Self::Whole,
            Some("22") => Self::Span,
            _ => Self::Fill,
        }
    }
}

/// The size of the picture, and where its corner lies on a screen of size `target`. `whole` is
/// the size of all screens together and `at` the place of this one among them. One pixel of
/// `target` is `step` pixels of the real screen.
fn arrange(
    fit: Fit,
    source: (u32, u32),
    target: (u32, u32),
    (whole, at): ((u32, u32), (i32, i32)),
    step: f64,
) -> ((u32, u32), (i32, i32)) {
    let own = |side: u32| ((f64::from(side) / step).round() as u32).max(1);
    let middle = |size: (u32, u32)| {
        ((target.0 as i32 - size.0 as i32) / 2, (target.1 as i32 - size.1 as i32) / 2)
    };
    match fit {
        Fit::Fill => {
            let (size, (left, top)) = cover(source, target);
            (size, (-(left as i32), -(top as i32)))
        }
        Fit::Span => {
            let (size, (left, top)) = cover(source, whole);
            (size, (-(left as i32) - at.0, -(top as i32) - at.1))
        }
        Fit::Whole => {
            let (sw, sh) = (f64::from(source.0.max(1)), f64::from(source.1.max(1)));
            let scale = (f64::from(target.0) / sw).min(f64::from(target.1) / sh);
            let part = |side: f64, most: u32| ((side * scale).round() as u32).clamp(1, most);
            let size = (part(sw, target.0), part(sh, target.1));
            (size, middle(size))
        }
        Fit::Stretch => (target, (0, 0)),
        Fit::Tile => ((own(source.0), own(source.1)), (0, 0)),
        Fit::Center => {
            let size = (own(source.0), own(source.1));
            (size, middle(size))
        }
    }
}

/// The wallpaper as one monitor shows it, `step` times smaller. Needs COM.
///
/// Scaling happens while decoding, so the picture is never in memory at its full size.
pub fn load_wallpaper(
    path: &Path,
    monitor: RECT,
    step: usize,
    fit: Fit,
    color: Color,
) -> windows::core::Result<Canvas> {
    let (width, height) = shrunk(monitor, step);
    let mut canvas = Canvas::new(width as i32, height as i32)?;
    draw_wallpaper(canvas.pixels(), path, monitor, step, fit, color)?;
    Ok(canvas)
}

fn shrunk(monitor: RECT, step: usize) -> (u32, u32) {
    let small = |length: i32| (length.max(0) as usize / step).max(2) as u32;
    (small(monitor.right - monitor.left), small(monitor.bottom - monitor.top))
}

/// The same for a thread of its own: only the pixels, as `0x00RRGGBB` and as many as the monitor
/// has. COM has to be initialized there.
pub fn wallpaper_pixels(
    path: &Path,
    monitor: RECT,
    fit: Fit,
    color: Color,
) -> windows::core::Result<Vec<u32>> {
    let (width, height) = shrunk(monitor, 1);
    let mut pixels = vec![0; (width * height) as usize];
    draw_wallpaper(&mut pixels, path, monitor, 1, fit, color)?;
    Ok(pixels)
}

fn draw_wallpaper(
    target: &mut [u32],
    path: &Path,
    monitor: RECT,
    step: usize,
    fit: Fit,
    color: Color,
) -> windows::core::Result<()> {
    let small = |length: i32| (length.max(0) as usize / step).max(2) as u32;
    let (width, height) = shrunk(monitor, step);
    // SAFETY: no pointers are passed.
    let metric = |index| unsafe { GetSystemMetrics(index) };
    let whole = (small(metric(SM_CXVIRTUALSCREEN)), small(metric(SM_CYVIRTUALSCREEN)));
    let place = |at: i32, start| (at - metric(start)) / step as i32;
    let at = (place(monitor.left, SM_XVIRTUALSCREEN), place(monitor.top, SM_YVIRTUALSCREEN));

    let background = color.0 & 0x00ff_ffff;
    target.fill(background);
    // SAFETY: COM is initialized on this thread, the strings and GUIDs outlive their calls, and
    // the buffer has room for the rows of 4-byte pixels that the rectangle asks for.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let frame = factory
            .CreateDecoderFromFilename(
                &HSTRING::from(path),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )?
            .GetFrame(0)?;
        let mut source = (0, 0);
        frame.GetSize(&mut source.0, &mut source.1)?;
        let (size, (left, top)) = arrange(fit, source, (width, height), (whole, at), step as f64);

        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&frame, size.0, size.1, WICBitmapInterpolationModeFant)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppBGR,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        // The part of the picture that is on this screen.
        let (x, y) = (left.max(0), top.max(0));
        let part = WICRect {
            X: x - left,
            Y: y - top,
            Width: (size.0 as i32 - (x - left)).min(width as i32 - x),
            Height: (size.1 as i32 - (y - top)).min(height as i32 - y),
        };
        if part.Width <= 0 || part.Height <= 0 {
            return Ok(());
        }
        let mut pixels = vec![0u32; (part.Width * part.Height) as usize];
        let bytes = std::slice::from_raw_parts_mut(
            pixels.as_mut_ptr().cast::<u8>(),
            size_of_val(pixels.as_slice()),
        );
        converter.CopyPixels(&part, part.Width as u32 * 4, bytes)?;
        let (columns, rows) = (part.Width as usize, part.Height as usize);
        for (index, line) in target.chunks_exact_mut(width as usize).enumerate() {
            let Some(row) = index.checked_sub(y as usize) else { continue };
            if fit == Fit::Tile {
                let from = &pixels[row % rows * columns..][..columns];
                for piece in line.chunks_mut(columns) {
                    piece.copy_from_slice(&from[..piece.len()]);
                }
            } else if row < rows {
                line[x as usize..][..columns].copy_from_slice(&pixels[row * columns..][..columns]);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_cover_every_shape_of_monitor() {
        let sizes = [(1920, 1080), (1080, 1920), (3440, 1440), (100, 100), (5000, 10)];
        for source in sizes {
            for target in sizes {
                let ((width, height), (left, top)) = cover(source, target);
                assert!(left + target.0 <= width && top + target.1 <= height);
                assert!(width == target.0 || height == target.1, "scaled more than needed");
            }
        }
        assert_eq!(cover((4000, 2000), (1000, 1000)), ((2000, 1000), (500, 0)));
    }

    #[test]
    fn a_kept_picture_is_the_same_or_nothing() {
        let screen = RECT { left: 0, top: 0, right: 60, bottom: 50 };
        let mut backdrop = Backdrop::test(screen, |x, y| (x * 1000 + y) as u32);
        backdrop.left = -40;
        let folder = std::env::temp_dir().join(format!("rs-glass-{}", std::process::id()));
        let file = folder.join("glass-1.bin");
        backdrop.keep(&file).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let again = Backdrop::parse(&bytes).unwrap();
        assert_eq!((again.left, again.step, again.width), (-40, backdrop.step, backdrop.width));
        assert_eq!(again.pixels, backdrop.pixels);
        for wrong in [&bytes[..bytes.len() - 4], &bytes[1..], &[]] {
            assert!(Backdrop::parse(wrong).is_none());
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn ways_to_fill_the_screen() {
        let screen = (1920, 1080);
        let alone = (screen, (0, 0));
        let place = |fit, source| arrange(fit, source, screen, alone, 1.0);
        assert_eq!(place(Fit::Whole, (1000, 1000)), ((1080, 1080), (420, 0)));
        assert_eq!(place(Fit::Stretch, (10, 10)), (screen, (0, 0)));
        assert_eq!(place(Fit::Center, (100, 80)), ((100, 80), (910, 500)));
        assert_eq!(place(Fit::Center, (4000, 80)).1, (-1040, 500));
        assert_eq!(place(Fit::Fill, (1920, 1920)), ((1920, 1920), (0, -420)));
        // The right one of two screens shows the right half.
        let right = ((3840, 1080), (1920, 0));
        assert_eq!(
            arrange(Fit::Span, (3840, 1080), screen, right, 1.0),
            ((3840, 1080), (-1920, 0))
        );
        // Four times smaller, a picture of its own size is smaller as well.
        assert_eq!(arrange(Fit::Tile, (400, 200), (480, 270), alone, 4.0).0, (100, 50));
    }

    #[test]
    fn blurring_spreads_and_keeps_the_brightness() {
        let mut pixels = vec![0u32; 40 * 20];
        for row in pixels.as_chunks_mut::<40>().0.iter_mut() {
            row[20..].fill(0x00ff_ffff);
        }
        let mut backdrop = Backdrop { left: 0, top: 0, step: 1, width: 40, height: 20, pixels };
        backdrop.soften(3, 2);
        let at = |x: f32| backdrop.sample(x, 10.0)[0];
        assert!(at(5.0) < 1.0 && at(35.0) > 253.0);
        assert!((at(20.0) - 127.0).abs() < 20.0, "{}", at(20.0));
        assert_eq!(backdrop.sample(-900.0, 9000.0)[0] as u32, 0, "outside is safe");
    }
}
