//! Finding songs and films, and what is written in them.

use std::path::{Path, PathBuf};

use rs_ui::shell;
use windows::{
    Win32::{
        Foundation::{HWND, PROPERTYKEY},
        Storage::EnhancedStorage::{
            PKEY_Media_Duration, PKEY_Music_AlbumTitle, PKEY_Music_Artist, PKEY_Title,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FileOpenDialog, IFileOpenDialog, IShellItem2,
            KF_FLAG_DEFAULT, SHGetKnownFolderPath, SIGDN_FILESYSPATH,
        },
    },
    core::{GUID, HSTRING, Interface, PCWSTR},
};

pub const SONGS: [&str; 9] = ["mp3", "flac", "wav", "m4a", "aac", "wma", "ogg", "opus", "aiff"];
pub const FILMS: [&str; 11] =
    ["mp4", "mkv", "avi", "mov", "wmv", "webm", "m4v", "mpg", "mpeg", "ts", "3gp"];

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn songs_are_found_in_folders() {
        let folder = std::env::temp_dir().join(format!("rs-apps-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("أغاني")).unwrap();
        for name in ["a.mp3", "أغاني/b.FLAC", "c.wav", "d.txt"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        assert_eq!(walk(&folder, &SONGS, 10).len(), 3);
        assert_eq!(walk(&folder, &SONGS, 2).len(), 2);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn songs_have_a_name() {
        // SAFETY: COM for this test thread.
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
