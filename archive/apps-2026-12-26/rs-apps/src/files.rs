//! Finding songs, films and pictures, and what is written in them.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rs_ui::{image::Image, shell};
use windows::{
    Win32::{
        Foundation::{HWND, PROPERTYKEY},
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_ContainerFormatBmp, GUID_ContainerFormatJpeg,
            GUID_ContainerFormatPng, GUID_ContainerFormatTiff, GUID_WICPixelFormat24bppBGR,
            GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
            WICBitmapEncoderNoCache, WICConvertBitmapSource,
        },
        Storage::EnhancedStorage::{
            PKEY_Media_Duration, PKEY_Music_AlbumTitle, PKEY_Music_Artist, PKEY_Title,
        },
        System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOFX_RECYCLEONDELETE,
            FileOpenDialog, FileOperation, FileSaveDialog, IFileOpenDialog, IFileOperation,
            IFileSaveDialog, IShellItem2, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SIGDN_FILESYSPATH,
        },
    },
    core::{GUID, HSTRING, Interface, PCWSTR},
};

pub const SONGS: [&str; 9] = ["mp3", "flac", "wav", "m4a", "aac", "wma", "ogg", "opus", "aiff"];
pub const FILMS: [&str; 11] =
    ["mp4", "mkv", "avi", "mov", "wmv", "webm", "m4v", "mpg", "mpeg", "ts", "3gp"];
pub const PICTURES: [&str; 13] = [
    "jpg", "jpeg", "png", "gif", "bmp", "webp", "tif", "tiff", "heic", "heif", "avif", "ico", "jxl",
];

pub fn has_kind(path: &Path, kinds: &[&str]) -> bool {
    path.extension()
        .and_then(|kind| kind.to_str())
        .is_some_and(|kind| kinds.iter().any(|known| kind.eq_ignore_ascii_case(known)))
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the text is copied, then freed as documented.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = PathBuf::from(String::from_utf16_lossy(text.as_wide()));
        CoTaskMemFree(Some(text.0.cast()));
        Some(path)
    }
}

/// Files of these kinds below `folder`, sorted by name.
pub fn walk(folder: &Path, kinds: &[&str], most: usize) -> Vec<PathBuf> {
    fn into(folder: &Path, kinds: &[&str], most: usize, depth: usize, found: &mut Vec<PathBuf>) {
        let Ok(items) = std::fs::read_dir(folder) else { return };
        let mut folders = Vec::new();
        for item in items.flatten() {
            let Ok(kind) = item.file_type() else { continue };
            if kind.is_dir() {
                folders.push(item.path());
            } else if kind.is_file() && has_kind(&item.path(), kinds) && found.len() < most {
                found.push(item.path());
            }
        }
        if depth > 0 && found.len() < most {
            folders.iter().for_each(|folder| into(folder, kinds, most, depth - 1, found));
        }
    }
    let mut found = Vec::new();
    into(folder, kinds, most, 8, &mut found);
    found.sort_by_cached_key(|path| path.to_string_lossy().to_lowercase());
    found
}

/// What stands in a song or film.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tags {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// In seconds.
    pub length: f64,
}

/// Needs COM.
pub fn tags(path: &Path) -> Tags {
    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let item = shell::item(&path.display().to_string()).and_then(|item| item.cast::<IShellItem2>());
    let Ok(item) = item else { return Tags { title: name, ..Default::default() } };
    let text = |key: &PROPERTYKEY| {
        // SAFETY: the interface is alive. The text is copied, then freed as documented.
        unsafe {
            let text = item.GetString(key).ok()?;
            let value = String::from_utf16_lossy(text.as_wide());
            CoTaskMemFree(Some(text.0.cast()));
            Some(value.trim().to_owned()).filter(|value| !value.is_empty())
        }
    };
    // SAFETY: the interface is alive.
    let length = unsafe { item.GetUInt64(&PKEY_Media_Duration) }.unwrap_or(0);
    Tags {
        title: text(&PKEY_Title).unwrap_or(name),
        artist: text(&PKEY_Music_Artist).unwrap_or_default(),
        album: text(&PKEY_Music_AlbumTitle).unwrap_or_default(),
        // In tenths of a microsecond.
        length: length as f64 / 1e7,
    }
}

/// Asks for files to open. `kinds` is a name and patterns such as `*.mp3;*.wav`.
pub fn ask_open(owner: HWND, name: &str, patterns: &str, folder: bool) -> Vec<String> {
    use windows::Win32::UI::Shell::{
        FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    };
    let (name, patterns) = (HSTRING::from(name), HSTRING::from(patterns));
    // SAFETY: COM is initialized on this thread; strings outlive the dialog.
    let ask = || unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
        let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM;
        if folder {
            options |= FOS_PICKFOLDERS;
        } else {
            options |= FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST;
            let kinds = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(name.as_ptr()),
                pszSpec: PCWSTR(patterns.as_ptr()),
            }];
            dialog.SetFileTypes(&kinds)?;
        }
        dialog.SetOptions(options)?;
        // Closing it without a choice is an error, too.
        dialog.Show(Some(owner))?;
        let items = dialog.GetResults()?;
        let mut files = Vec::new();
        for index in 0..items.GetCount()? {
            let text = items.GetItemAt(index)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            files.push(String::from_utf16_lossy(text.as_wide()));
            CoTaskMemFree(Some(text.0.cast()));
        }
        windows::core::Result::Ok(files)
    };
    ask().unwrap_or_default()
}

/// Asks where to save. `kinds` are names with patterns; the first extension is the default one.
pub fn ask_save(owner: HWND, file: &str, kinds: &[(&str, &str)]) -> Option<PathBuf> {
    let kinds: Vec<(HSTRING, HSTRING)> =
        kinds.iter().map(|(name, spec)| (HSTRING::from(*name), HSTRING::from(*spec))).collect();
    let specs: Vec<COMDLG_FILTERSPEC> = kinds
        .iter()
        .map(|(name, spec)| COMDLG_FILTERSPEC {
            pszName: PCWSTR(name.as_ptr()),
            pszSpec: PCWSTR(spec.as_ptr()),
        })
        .collect();
    let extension = Path::new(file).extension().unwrap_or_default().to_string_lossy().into_owned();
    // SAFETY: COM is initialized on this thread; strings outlive the dialog.
    let ask = || unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL)?;
        dialog.SetFileTypes(&specs)?;
        dialog.SetFileName(&HSTRING::from(file))?;
        dialog.SetDefaultExtension(&HSTRING::from(extension.as_str()))?;
        dialog.Show(Some(owner))?;
        let text = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(String::from_utf16_lossy(text.as_wide()));
        CoTaskMemFree(Some(text.0.cast()));
        windows::core::Result::Ok(path)
    };
    ask().ok()
}

/// Into the recycle bin.
pub fn recycle(path: &Path) -> Result<()> {
    // SAFETY: COM is initialized on this thread, and the interfaces are alive.
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOFX_RECYCLEONDELETE)?;
        operation.DeleteItem(&shell::item(&path.display().to_string())?, None)?;
        operation.PerformOperations()?;
    }
    Ok(())
}

/// Writes a picture in the format its name asks for. Needs COM.
pub fn save_picture(image: &Image, path: &Path) -> Result<()> {
    let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let (container, clear) = match kind.as_str() {
        "png" => (GUID_ContainerFormatPng, true),
        "tif" | "tiff" => (GUID_ContainerFormatTiff, true),
        "bmp" => (GUID_ContainerFormatBmp, false),
        "jpg" | "jpeg" => (GUID_ContainerFormatJpeg, false),
        _ => anyhow::bail!("pictures cannot be saved as {kind}"),
    };
    // Written beside it and renamed, so that a full disk does not destroy the old picture.
    let new = path.with_extension(format!("{}.tmp", std::process::id()));
    let (width, height) = (image.width as u32, image.height as u32);
    // SAFETY: COM is initialized on this thread, all objects live until the end, and the slice
    // covers exactly the pixels.
    let write = || unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bytes = std::slice::from_raw_parts(
            image.pixels.as_ptr().cast::<u8>(),
            size_of_val(image.pixels.as_slice()),
        );
        let format = &GUID_WICPixelFormat32bppPBGRA;
        let bitmap = factory.CreateBitmapFromMemory(width, height, format, width * 4, bytes)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(new.as_path()), 0x4000_0000)?;
        let encoder = factory.CreateEncoder(&container, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(windows::core::Error::empty)?;
        frame.Initialize(None)?;
        frame.SetSize(width, height)?;
        let mut format =
            if clear { GUID_WICPixelFormat32bppBGRA } else { GUID_WICPixelFormat24bppBGR };
        frame.SetPixelFormat(&mut format)?;
        frame.WriteSource(&WICConvertBitmapSource(&format, &bitmap)?, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()
    };
    let written: windows::core::Result<()> = write();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&new);
        return Err(error).context("could not write the picture");
    }
    std::fs::rename(&new, path).context("could not replace the picture")?;
    Ok(())
}

/// A name that is still free: `a (2).png`.
pub fn free_name(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let kind = path.extension().unwrap_or_default().to_string_lossy().into_owned();
    (1..10_000)
        .map(|n| {
            let name = if n == 1 { stem.clone() } else { format!("{stem} ({n})") };
            path.with_file_name(format!("{name}.{kind}"))
        })
        .find(|path| !path.exists())
        .unwrap_or_else(|| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_can_be_saved_and_found() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let folder = std::env::temp_dir().join(format!("rs-apps-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("صور")).unwrap();
        let image = Image::new(3, 2, vec![0xff20_4060; 6]);
        for name in ["a.png", "صور/b.jpg", "c.bmp"] {
            let file = folder.join(name);
            save_picture(&image, &file).unwrap();
            let read = rs_ui::image::decode(&std::fs::read(&file).unwrap()).unwrap();
            assert_eq!((read.width, read.height), (3, 2));
        }
        assert!(save_picture(&image, &folder.join("d.txt")).is_err());
        assert_eq!(walk(&folder, &PICTURES, 10).len(), 3);
        assert_eq!(walk(&folder, &PICTURES, 2).len(), 2);
        assert_eq!(free_name(&folder.join("a.png")), folder.join("a (2).png"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn songs_have_a_name() {
        // SAFETY: as above.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let tags = tags(Path::new(r"C:\Windows\Media\Alarm01.wav"));
        assert!(!tags.title.is_empty() && tags.length > 1.0, "{tags:?}");
    }
}
