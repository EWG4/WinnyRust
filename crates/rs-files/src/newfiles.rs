//! Kinds of files that programs offer under "New".

use windows::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumKeyExW,
            RegOpenKeyExW, RegQueryValueExW,
        },
    },
    core::{HSTRING, PWSTR},
};

use crate::{entry, ops::Contents};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// With the dot.
    pub extension: String,
    /// Such as "Microsoft Word Document".
    pub title: String,
    pub contents: Contents,
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn open(parent: HKEY, path: &str) -> Option<Key> {
    let mut key = HKEY::default();
    // SAFETY: the string outlives the call and `key` is a valid out-pointer.
    let result = unsafe { RegOpenKeyExW(parent, &HSTRING::from(path), None, KEY_READ, &mut key) };
    (result == ERROR_SUCCESS).then_some(Key(key))
}

fn names(key: &Key) -> Vec<String> {
    let mut found = Vec::new();
    for index in 0.. {
        let mut name = [0u16; 256];
        let mut length = name.len() as u32;
        // SAFETY: the buffer comes with its size.
        let result = unsafe {
            let name = Some(PWSTR(name.as_mut_ptr()));
            RegEnumKeyExW(key.0, index, name, &mut length, None, None, None, None)
        };
        if result != ERROR_SUCCESS {
            break;
        }
        found.push(String::from_utf16_lossy(&name[..length as usize]));
    }
    found
}

fn value(key: &Key, name: &str) -> Option<Vec<u8>> {
    let name = HSTRING::from(name);
    let mut size = 0;
    // SAFETY: the first call only asks for the size; the second gets a buffer of it.
    unsafe {
        if RegQueryValueExW(key.0, &name, None, None, None, Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        let out = Some(data.as_mut_ptr());
        let result = RegQueryValueExW(key.0, &name, None, None, out, Some(&mut size));
        (result == ERROR_SUCCESS).then_some(data)
    }
}

fn text(data: Vec<u8>) -> String {
    let units: Vec<u16> = data.as_chunks().0.iter().map(|two| u16::from_le_bytes(*two)).collect();
    let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// What a `ShellNew` key promises. Some only run a program, which is not a file.
fn contents(key: &Key) -> Option<Contents> {
    if value(key, "NullFile").is_some() {
        return Some(Contents::Bytes(Vec::new()));
    }
    if let Some(data) = value(key, "Data") {
        return Some(Contents::Bytes(data));
    }
    let name = text(value(key, "FileName")?);
    let windows = std::env::var_os("SystemRoot").unwrap_or_default();
    let shared = std::env::var_os("ProgramData").unwrap_or_default();
    let places = [
        std::path::PathBuf::from(&name),
        std::path::Path::new(&windows).join("ShellNew").join(&name),
        std::path::Path::new(&shared).join(r"Microsoft\Windows\Templates").join(&name),
    ];
    places.into_iter().find(|path| path.is_file()).map(Contents::CopyOf)
}

/// Goes through all registered kinds of files, which takes a moment.
pub fn list() -> Vec<Template> {
    // Folders, shortcuts and text files are always offered.
    const KNOWN: [&str; 4] = [".lnk", ".txt", ".library-ms", ".contact"];
    let mut found: Vec<Template> = Vec::new();
    // What HKEY_CLASSES_ROOT puts together from both, only much slower.
    let roots = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE];
    let roots = roots.map(|hive| open(hive, r"Software\Classes"));
    let all =
        roots.iter().flatten().flat_map(|root| names(root).into_iter().map(move |n| (root, n)));
    for (root, extension) in all.filter(|(_, name)| name.starts_with('.')) {
        if KNOWN.contains(&extension.to_lowercase().as_str())
            || found.iter().any(|known| known.extension.eq_ignore_ascii_case(&extension))
        {
            continue;
        }
        let Some(key) = open(root.0, &extension) else { continue };
        // Directly below, or below the name of one of the programs.
        let here = open(key.0, "ShellNew").and_then(|new| contents(&new));
        let below = || {
            names(&key).into_iter().find_map(|program| {
                open(key.0, &format!(r"{program}\ShellNew")).and_then(|new| contents(&new))
            })
        };
        if let Some(contents) = here.or_else(below) {
            let title = entry::kind_text(extension.trim_start_matches('.'), false);
            found.push(Template { extension, title, contents });
        }
    }
    found.sort_by_key(|template| template.title.to_lowercase());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_of_this_computer() {
        let found = list();
        println!("{found:?}");
        assert!(found.iter().all(|new| new.extension.starts_with('.') && !new.title.is_empty()));
        // Everything Windows knows is there.
        let Some(root) = open(windows::Win32::System::Registry::HKEY_CLASSES_ROOT, "") else {
            return;
        };
        for extension in names(&root).into_iter().filter(|name| name.starts_with('.')) {
            let new = open(root.0, &format!(r"{extension}\ShellNew"));
            let is_offered = new.and_then(|new| contents(&new)).is_some();
            let is_found = found.iter().any(|new| new.extension.eq_ignore_ascii_case(&extension));
            let is_known = [".lnk", ".txt", ".library-ms", ".contact"]
                .contains(&extension.to_lowercase().as_str());
            assert!(!is_offered || is_found || is_known, "{extension}");
        }
    }
}
