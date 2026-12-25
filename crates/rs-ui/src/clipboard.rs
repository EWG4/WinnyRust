//! Text and pictures on the clipboard.

use windows::{
    Win32::{
        Foundation::{HANDLE, HGLOBAL},
        Graphics::Gdi::HBITMAP,
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
                OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        },
    },
    core::HSTRING,
};

use crate::image::{self, Image};

const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

/// Open until dropped.
pub struct Clipboard(());

impl Clipboard {
    pub fn open() -> windows::core::Result<Self> {
        // Another program may be using it for a moment.
        let mut attempts = 0;
        loop {
            // SAFETY: no pointers are passed; closed by `Drop`.
            match unsafe { OpenClipboard(None) } {
                Ok(()) => return Ok(Self(())),
                Err(error) if attempts == 10 => return Err(error),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
            attempts += 1;
        }
    }

    pub fn clear(&self) -> windows::core::Result<()> {
        // SAFETY: the clipboard is open.
        unsafe { EmptyClipboard() }
    }

    pub fn put(&self, format: u32, bytes: &[u8]) -> windows::core::Result<()> {
        // SAFETY: the block has room for `bytes`. On success it belongs to the clipboard. On
        // failure these few bytes leak, which is better than freeing them twice.
        unsafe {
            let block: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
            let target = GlobalLock(block);
            if target.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len());
            let _ = GlobalUnlock(block);
            SetClipboardData(format, Some(HANDLE(block.0)))?;
        }
        Ok(())
    }

    pub fn take(&self, format: u32) -> Option<Vec<u8>> {
        // SAFETY: the block belongs to the clipboard, which stays open while we copy it.
        unsafe {
            let block = HGLOBAL(GetClipboardData(format).ok()?.0);
            let source = GlobalLock(block);
            if source.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(source.cast::<u8>(), GlobalSize(block)).to_vec();
            let _ = GlobalUnlock(block);
            Some(bytes)
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: opened by `open`.
        let _ = unsafe { CloseClipboard() };
    }
}

/// The number of a format with a name.
pub fn format(name: &str) -> u32 {
    // SAFETY: the string outlives the call.
    unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
}

pub fn has(format: u32) -> bool {
    // SAFETY: no pointers are passed.
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

pub fn has_text() -> bool {
    has(CF_UNICODETEXT)
}

pub fn has_picture() -> bool {
    has(CF_BITMAP)
}

pub fn picture() -> Option<Image> {
    let _open = Clipboard::open().ok()?;
    // SAFETY: the bitmap belongs to the clipboard, which stays open while it is copied. Windows
    // makes one from every other kind of picture.
    unsafe {
        let bitmap = HBITMAP(GetClipboardData(CF_BITMAP).ok()?.0);
        image::from_bitmap(bitmap).ok()
    }
}

/// `png` is the same picture as a file, for programs that want transparency.
pub fn set_picture(image: &Image, png: &[u8]) -> windows::core::Result<()> {
    let mut bytes = Vec::with_capacity(40 + image.pixels.len() * 4);
    let size = image.pixels.len() as u32 * 4;
    for value in [40, image.width as u32, image.height as u32, 1 | 32 << 16, 0, size, 0, 0, 0, 0] {
        bytes.extend(value.to_le_bytes());
    }
    // From the bottom up.
    for row in image.pixels.chunks_exact(image.width.max(1)).rev() {
        bytes.extend(row.iter().flat_map(|pixel| pixel.to_le_bytes()));
    }
    let clipboard = Clipboard::open()?;
    clipboard.clear()?;
    clipboard.put(CF_DIB, &bytes)?;
    clipboard.put(format("PNG"), png)
}

pub fn text() -> Option<String> {
    let bytes = Clipboard::open().ok()?.take(CF_UNICODETEXT)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|&unit| unit != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

pub fn set_text(text: &str) -> windows::core::Result<()> {
    let bytes: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let clipboard = Clipboard::open()?;
    clipboard.clear()?;
    clipboard.put(CF_UNICODETEXT, &bytes)
}
