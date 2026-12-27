//! Icons and other pictures from Windows.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use windows::{
    Win32::{
        Foundation::{HGLOBAL, SIZE},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits, GetObjectW, HBITMAP,
        },
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
            GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA,
            GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapEncoderNoCache,
            WICConvertBitmapSource, WICDecodeMetadataCacheOnDemand,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CoCreateInstance, STREAM_SEEK_CUR,
                StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream},
            },
            Memory::{GlobalLock, GlobalUnlock},
        },
        UI::{
            Shell::{
                IShellItemImageFactory, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
                SIIGBF_THUMBNAILONLY,
            },
            WindowsAndMessaging::{
                CreateIconIndirect, DI_NORMAL, DrawIconEx, GetIconInfo, HICON, ICONINFO,
            },
        },
    },
    core::Interface,
};

use crate::{programs, surface::Surface};

/// Icons larger than this are drawn at this size.
const MAX_SIZE: usize = 256;

/// Premultiplied `0xAARRGGBB`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

/// A picture with an identity, so comparing two is cheap.
#[derive(Debug, Clone)]
pub struct Icon {
    pub id: u64,
    pub image: Arc<Image>,
}

impl PartialEq for Icon {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl From<Image> for Icon {
    fn from(image: Image) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self { id: NEXT.fetch_add(1, Ordering::Relaxed), image: Arc::new(image) }
    }
}

/// Converts an icon at its own size. The handle may belong to another process.
pub fn from_hicon(icon: HICON) -> Option<Image> {
    let size = icon_size(icon)?.min(MAX_SIZE);
    // Old icons have a 1-bit mask, new ones an alpha channel. Drawing on black and on white
    // handles both: where the results are equal the icon is opaque.
    let black = draw(icon, size, 0x0000_0000)?;
    let white = draw(icon, size, 0x00ff_ffff)?;
    let pixels = black.iter().zip(&white).map(|(&b, &w)| unblend(b, w)).collect();
    Some(Image::new(size, size, pixels))
}

fn icon_size(icon: HICON) -> Option<usize> {
    let mut info = ICONINFO::default();
    let mut bitmap = BITMAP::default();
    // SAFETY: the out-pointers are valid. GetIconInfo returns copies of the bitmaps, which are
    // ours to delete; deleting a null handle fails harmlessly.
    unsafe {
        GetIconInfo(icon, &mut info).ok()?;
        let monochrome = info.hbmColor.is_invalid();
        let source = if monochrome { info.hbmMask } else { info.hbmColor };
        GetObjectW(source.into(), size_of::<BITMAP>() as i32, Some((&raw mut bitmap).cast()));
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
    }
    usize::try_from(bitmap.bmWidth).ok().filter(|&size| size > 0)
}

fn draw(icon: HICON, size: usize, background: u32) -> Option<Vec<u32>> {
    let mut surface = Surface::new(size, size).ok()?;
    surface.pixels().fill(background);
    // SAFETY: the DC is valid while `surface` lives; a stale icon handle only fails the call.
    unsafe {
        DrawIconEx(surface.dc(), 0, 0, icon, size as i32, size as i32, 0, None, DI_NORMAL).ok()?;
    }
    Some(surface.pixels().to_vec())
}

/// Recovers a premultiplied color from the same pixel drawn over black and over white.
fn unblend(black: u32, white: u32) -> u32 {
    let [_, r, g, b] = black.to_be_bytes();
    let [_, wr, wg, wb] = white.to_be_bytes();
    // Over white each channel gains 255 - alpha. Rounding differs a little between channels.
    let gain = [(wr, r), (wg, g), (wb, b)]
        .into_iter()
        .map(|(on_white, on_black)| on_white.saturating_sub(on_black))
        .min()
        .unwrap_or(0);
    let alpha = 255 - gain;
    u32::from_be_bytes([alpha, r.min(alpha), g.min(alpha), b.min(alpha)])
}

/// Makes an icon handle of a picture, for windows of our own. It is the caller's to destroy.
pub fn to_hicon(image: &Image) -> windows::core::Result<HICON> {
    let (width, height) = (image.width as i32, image.height as i32);
    // Colors of icons are not premultiplied.
    let plain: Vec<u32> = image
        .pixels
        .iter()
        .map(|pixel| {
            let [a, r, g, b] = pixel.to_be_bytes();
            let part = |c: u8| (u32::from(c) * 255 / u32::from(a.max(1))).min(255) as u8;
            u32::from_be_bytes([a, part(r), part(g), part(b)])
        })
        .collect();
    let mask = vec![0u8; ((width + 15) / 16 * 2 * height) as usize];
    // SAFETY: both bitmaps are as large as their data, and are deleted after Windows copied them.
    unsafe {
        let color = CreateBitmap(width, height, 1, 32, Some(plain.as_ptr().cast()));
        let mask = CreateBitmap(width, height, 1, 1, Some(mask.as_ptr().cast()));
        let info =
            ICONINFO { fIcon: true.into(), hbmColor: color, hbmMask: mask, ..Default::default() };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

/// The icon Windows shows for a file or shell item, such as `shell:AppsFolder\<app id>`.
/// At least `size` pixels large. Needs COM, and may read from disk.
pub fn from_shell_item(name: &str, size: u32) -> windows::core::Result<Image> {
    if let Some(id) = name.strip_prefix(programs::SCHEME) {
        let image = programs::picture(id, size as usize);
        return image.ok_or_else(|| {
            windows::core::Error::from_hresult(windows::Win32::Foundation::E_INVALIDARG)
        });
    }
    shell_image(name, size, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
}

/// A preview of the contents if there is one, otherwise the icon.
pub fn thumbnail(name: &str, size: u32) -> windows::core::Result<Image> {
    shell_image(name, size, SIIGBF_BIGGERSIZEOK)
}

/// Only a picture of the contents, such as the cover of a song. Never an icon.
pub fn cover(name: &str, size: u32) -> windows::core::Result<Image> {
    shell_image(name, size, SIIGBF_THUMBNAILONLY)
}

fn shell_image(name: &str, size: u32, flags: SIIGBF) -> windows::core::Result<Image> {
    let size = SIZE { cx: size as i32, cy: size as i32 };
    // SAFETY: the name is a valid string. GetImage returns a bitmap that is ours to delete.
    unsafe {
        let factory: IShellItemImageFactory = crate::shell::item(name)?.cast()?;
        let bitmap = factory.GetImage(size, flags)?;
        let image = from_bitmap(bitmap);
        let _ = DeleteObject(bitmap.into());
        image
    }
}

/// Reads a 32-bit bitmap with premultiplied alpha.
pub fn from_bitmap(bitmap: HBITMAP) -> windows::core::Result<Image> {
    let mut info = BITMAP::default();
    // SAFETY: pointer and size describe `info`.
    unsafe {
        GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some((&raw mut info).cast()));
    }
    let (width, height) = (info.bmWidth.unsigned_abs(), info.bmHeight.unsigned_abs());
    let mut pixels = vec![0u32; (width * height) as usize];
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `pixels` has room for every row that is requested, at 4 bytes per pixel.
    let rows = unsafe {
        let dc = CreateCompatibleDC(None);
        let buffer = Some(pixels.as_mut_ptr().cast());
        let rows = GetDIBits(dc, bitmap, 0, height, buffer, &mut header, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        rows
    };
    if rows == 0 || pixels.is_empty() {
        return Err(windows::core::Error::from_thread());
    }
    let opaque = pixels.iter().all(|pixel| pixel >> 24 == 0);
    for pixel in &mut pixels {
        let [a, r, g, b] = pixel.to_be_bytes();
        let a = if opaque { 255 } else { a };
        *pixel = u32::from_be_bytes([a, r.min(a), g.min(a), b.min(a)]);
    }
    Ok(Image::new(width as usize, height as usize, pixels))
}

/// Reads a picture file of any kind from memory. Needs COM.
pub fn decode(bytes: &[u8]) -> windows::core::Result<Image> {
    // SAFETY: COM is initialized on this thread. `bytes` outlives everything that reads it, and
    // the target has `height` rows of `width` 4-byte pixels.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let frame = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?;
        let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &frame)?;
        let (mut width, mut height) = (0, 0);
        source.GetSize(&mut width, &mut height)?;
        let mut pixels = vec![0u32; (width * height) as usize];
        let target = std::slice::from_raw_parts_mut(
            pixels.as_mut_ptr().cast::<u8>(),
            size_of_val(pixels.as_slice()),
        );
        source.CopyPixels(std::ptr::null(), width * 4, target)?;
        Ok(Image::new(width as usize, height as usize, pixels))
    }
}

impl Image {
    /// As the contents of a PNG file. Needs COM.
    pub fn to_png(&self) -> windows::core::Result<Vec<u8>> {
        self.encode(&GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA)
    }

    /// As the contents of a JPEG file, without what is seen through. Needs COM.
    pub fn to_jpeg(&self) -> windows::core::Result<Vec<u8>> {
        self.encode(&GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR)
    }

    fn encode(
        &self,
        container: &windows::core::GUID,
        mut format: windows::core::GUID,
    ) -> windows::core::Result<Vec<u8>> {
        let (width, height) = (self.width as u32, self.height as u32);
        // SAFETY: COM is initialized on this thread and all objects live until the end. The
        // slice covers exactly the pixels. The stream's memory is copied while it is locked.
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let bytes = std::slice::from_raw_parts(
                self.pixels.as_ptr().cast::<u8>(),
                size_of_val(self.pixels.as_slice()),
            );
            let bitmap = factory.CreateBitmapFromMemory(
                width,
                height,
                &GUID_WICPixelFormat32bppPBGRA,
                width * 4,
                bytes,
            )?;
            let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
            let encoder = factory.CreateEncoder(container, std::ptr::null())?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
            let frame = frame.ok_or_else(windows::core::Error::empty)?;
            frame.Initialize(None)?;
            frame.SetSize(width, height)?;
            frame.SetPixelFormat(&mut format)?;
            frame.WriteSource(&WICConvertBitmapSource(&format, &bitmap)?, std::ptr::null())?;
            frame.Commit()?;
            encoder.Commit()?;
            let mut length = 0;
            stream.Seek(0, STREAM_SEEK_CUR, Some(&mut length))?;
            let memory = GetHGlobalFromStream(&stream)?;
            let start = GlobalLock(memory);
            if start.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            let file = std::slice::from_raw_parts(start.cast::<u8>(), length as usize).to_vec();
            let _ = GlobalUnlock(memory);
            Ok(file)
        }
    }

    pub fn new(width: usize, height: usize, pixels: Vec<u32>) -> Self {
        debug_assert_eq!(pixels.len(), width * height);
        Self { width, height, pixels }
    }

    /// Without the empty border that many icons have, so that all look equally large.
    pub fn trimmed(&self) -> Self {
        // Shadows are pale and should not count.
        let seen = |at: usize| self.pixels[at] >> 24 > 40;
        let row = |y: usize| (0..self.width).any(|x| seen(y * self.width + x));
        let column = |x: usize| (0..self.height).any(|y| seen(y * self.width + x));
        let ends = |count: usize, is_seen: &dyn Fn(usize) -> bool| {
            let first = (0..count).find(|at| is_seen(*at))?;
            Some((first, (first..count).rfind(|at| is_seen(*at))? + 1))
        };
        let (Some((left, right)), Some((top, bottom))) =
            (ends(self.width, &column), ends(self.height, &row))
        else {
            return self.clone();
        };
        let pixels = (top..bottom)
            .flat_map(|y| &self.pixels[y * self.width + left..y * self.width + right])
            .copied()
            .collect();
        Self::new(right - left, bottom - top, pixels)
    }

    /// The size that fits into a square of `size` and keeps the shape.
    pub fn fitted(&self, size: usize) -> (usize, usize) {
        let longest = self.width.max(self.height).max(1);
        (
            (self.width * size).div_ceil(longest).max(1),
            (self.height * size).div_ceil(longest).max(1),
        )
    }

    /// Resamples by averaging the covered area. Working on premultiplied colors keeps
    /// transparent pixels from darkening the edges.
    pub fn resize(&self, width: usize, height: usize) -> Self {
        if (self.width, self.height) == (width, height) || self.pixels.is_empty() {
            return self.clone();
        }
        let columns = coverage(self.width, width);
        let rows = coverage(self.height, height);
        // First every row, then every column of the result.
        let mut narrow = vec![[0.0f32; 4]; width * self.height];
        for (source, target) in
            self.pixels.chunks_exact(self.width).zip(narrow.chunks_exact_mut(width))
        {
            for (sum, column) in target.iter_mut().zip(&columns) {
                for &(x, weight) in column {
                    add(sum, source[x].to_be_bytes().map(f32::from), weight);
                }
            }
        }
        let mut pixels = Vec::with_capacity(width * height);
        for row in &rows {
            for x in 0..width {
                let mut sum = [0.0f32; 4];
                for &(y, weight) in row {
                    add(&mut sum, narrow[y * width + x], weight);
                }
                pixels.push(u32::from_be_bytes(sum.map(|value| value.round() as u8)));
            }
        }
        Self::new(width, height, pixels)
    }
}

fn add(sum: &mut [f32; 4], color: [f32; 4], weight: f32) {
    for (total, channel) in sum.iter_mut().zip(color) {
        *total += channel * weight;
    }
}

/// For each target pixel, the source pixels it covers with weights that add up to 1.
fn coverage(from: usize, to: usize) -> Vec<Vec<(usize, f32)>> {
    let scale = from as f32 / to as f32;
    (0..to)
        .map(|index| {
            if scale < 1.0 {
                // Enlarging: between the two nearest pixels.
                let at = ((index as f32 + 0.5) * scale - 0.5).clamp(0.0, (from - 1) as f32);
                let next = (at as usize + 1).min(from - 1);
                return vec![(at as usize, 1.0 - at.fract()), (next, at.fract())];
            }
            let (start, end) = (index as f32 * scale, (index + 1) as f32 * scale);
            (start as usize..from.min(end.ceil() as usize))
                .map(|x| {
                    let overlap = end.min((x + 1) as f32) - start.max(x as f32);
                    (x, overlap.max(0.0) / scale)
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW};

    use super::*;

    #[test]
    fn empty_borders_are_removed() {
        let mut pixels = vec![0u32; 6 * 5];
        pixels[6 + 2] = 0xff11_1111;
        pixels[3 * 6 + 4] = 0xff22_2222;
        pixels[0] = 0x1000_0000;
        let image = Image::new(6, 5, pixels).trimmed();
        assert_eq!((image.width, image.height), (3, 3));
        assert_eq!((image.pixels[0], image.pixels[8]), (0xff11_1111, 0xff22_2222));
        let empty = Image::new(2, 2, vec![0; 4]);
        assert_eq!(empty.trimmed(), empty);
    }

    #[test]
    fn unblend_recovers_alpha() {
        assert_eq!(unblend(0x0000_0000, 0x00ff_ffff), 0);
        assert_eq!(unblend(0x0012_3456, 0x0012_3456), 0xff12_3456);
        assert_eq!(unblend(0x0080_0000, 0x00ff_7f7f), 0x8080_0000);
    }

    #[test]
    fn resize_keeps_flat_color_and_total_alpha() {
        let color = 0xc864_3219u32;
        for size in [16, 20, 24, 30, 48, 64] {
            let image = Image::new(32, 32, vec![color; 1024]).resize(size, size);
            assert_eq!(image.pixels.len(), size * size);
            for pixel in image.pixels {
                for (got, want) in pixel.to_be_bytes().into_iter().zip(color.to_be_bytes()) {
                    assert!(got.abs_diff(want) <= 1);
                }
            }
        }
    }

    #[test]
    fn pictures_survive_being_a_file() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let image =
            Image::new(2, 3, vec![0xff10_2030, 0, 0xffff_ffff, 0xff00_0000, 0, 0xff01_0203]);
        let png = image.to_png().unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        assert_eq!(decode(&png).unwrap(), image);
        assert!(decode(b"nothing").is_err());
    }

    #[test]
    fn shapes_survive_fitting() {
        let wide = Image::new(200, 100, vec![0; 20_000]);
        assert_eq!(wide.fitted(50), (50, 25));
    }

    #[test]
    fn system_icon_has_opaque_and_transparent_pixels() {
        // SAFETY: loads a shared system icon that needs no cleanup.
        let icon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap();
        let image = from_hicon(icon).unwrap();
        assert!(image.pixels.iter().any(|pixel| pixel >> 24 == 255));
        assert!(image.pixels.iter().any(|pixel| pixel >> 24 == 0));
    }
}
