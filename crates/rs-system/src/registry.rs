//! Reading single values.

use windows::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{
            HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
            REG_ROUTINE_FLAGS, RRF_RT_ANY, RRF_RT_REG_DWORD, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ,
            RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
        },
    },
    core::{HSTRING, PWSTR},
};

pub fn machine_text(key: &str, name: &str) -> Option<String> {
    text(HKEY_LOCAL_MACHINE, key, name)
}

pub fn user_text(key: &str, name: &str) -> Option<String> {
    text(HKEY_CURRENT_USER, key, name)
}

fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_MULTI_SZ;
    let mut data = [0u16; 1024];
    read(root, key, name, flags, &mut data)?;
    let end = data.iter().position(|unit| *unit == 0).unwrap_or(data.len());
    (end > 0).then(|| String::from_utf16_lossy(&data[..end]))
}

pub fn machine_number(key: &str, name: &str) -> Option<u32> {
    number(HKEY_LOCAL_MACHINE, key, name)
}

pub fn number(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let mut data = [0u16; 2];
    read(root, key, name, RRF_RT_REG_DWORD, &mut data)?;
    Some(u32::from(data[0]) | u32::from(data[1]) << 16)
}

fn read(
    root: HKEY,
    key: &str,
    name: &str,
    kind: REG_ROUTINE_FLAGS,
    data: &mut [u16],
) -> Option<()> {
    let mut size = size_of_val(data) as u32;
    // SAFETY: the strings outlive the call; pointer and size describe `data`.
    let result = unsafe {
        let data = Some(data.as_mut_ptr().cast());
        RegGetValueW(
            root,
            &HSTRING::from(key),
            &HSTRING::from(name),
            kind,
            None,
            data,
            Some(&mut size),
        )
    };
    (result == ERROR_SUCCESS).then_some(())
}

/// A text below HKEY_CLASSES_ROOT, where the file types are.
pub fn class_text(key: &str, name: &str) -> Option<String> {
    text(HKEY_CLASSES_ROOT, key, name)
}

/// Whether a value is there, whatever it holds.
pub fn class_has(key: &str, name: &str) -> bool {
    has(HKEY_CLASSES_ROOT, key, name)
}

pub fn has(root: HKEY, key: &str, name: &str) -> bool {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    // SAFETY: the strings outlive the call, and nothing is returned.
    unsafe { RegGetValueW(root, &key, &name, RRF_RT_ANY, None, None, None) == ERROR_SUCCESS }
}

/// The names of the keys inside a key below HKEY_CLASSES_ROOT.
pub fn class_keys(key: &str) -> Vec<String> {
    let mut opened = HKEY::default();
    let mut names = Vec::new();
    // SAFETY: the string outlives the call, the key is closed below, and every length is that of
    // its buffer.
    unsafe {
        let key = HSTRING::from(key);
        if RegOpenKeyExW(HKEY_CLASSES_ROOT, &key, None, KEY_READ, &mut opened) != ERROR_SUCCESS {
            return names;
        }
        loop {
            // The longest name a key can have.
            let mut name = [0u16; 256];
            let mut length = name.len() as u32;
            let index = names.len() as u32;
            let text = Some(PWSTR(name.as_mut_ptr()));
            let found = RegEnumKeyExW(opened, index, text, &mut length, None, None, None, None);
            if found != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&name[..length as usize]));
        }
        let _ = RegCloseKey(opened);
    }
    names
}
