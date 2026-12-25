//! The per-user shell setting.
//!
//! `userinit.exe` reads `HKCU\...\Winlogon\Shell` first and falls back to HKLM, so deleting the
//! user's value is all it takes to get explorer.exe back. HKLM is never written.

use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW,
            RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
        },
    },
    core::{HSTRING, w},
};

pub const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";

fn check(code: WIN32_ERROR) -> windows::core::Result<()> {
    if code == ERROR_SUCCESS { Ok(()) } else { Err(code.to_hresult().into()) }
}

/// `None` if the key or the value does not exist.
pub fn read_string(root: HKEY, subkey: &str, name: &str) -> windows::core::Result<Option<String>> {
    let (subkey, name) = (HSTRING::from(subkey), HSTRING::from(name));
    let mut buffer = vec![0u16; 512];
    loop {
        let mut bytes = (buffer.len() * 2) as u32;
        // SAFETY: the buffer is writable and `bytes` holds its size in bytes. RegGetValueW
        // guarantees NUL termination for REG_SZ.
        let code = unsafe {
            RegGetValueW(
                root,
                &subkey,
                &name,
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        match code {
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA => buffer.resize((bytes as usize).div_ceil(2) + 1, 0),
            code => {
                check(code)?;
                let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
                return Ok(Some(String::from_utf16_lossy(&buffer[..end])));
            }
        }
    }
}

fn read_shell(subkey: &str) -> windows::core::Result<Option<String>> {
    read_string(HKEY_CURRENT_USER, subkey, "Shell")
}

/// Writes below HKCU, and creates the key if necessary.
pub fn write_string(subkey: &str, name: &str, value: &str) -> windows::core::Result<()> {
    let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
    // SAFETY: the names are valid strings; pointer and size describe `data`.
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(subkey),
            &HSTRING::from(name),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    })
}

/// The same for a number.
pub fn write_number(subkey: &str, name: &str, value: u32) -> windows::core::Result<()> {
    // SAFETY: the names are valid strings; pointer and size describe `value`.
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(subkey),
            &HSTRING::from(name),
            REG_DWORD.0,
            Some((&raw const value).cast()),
            size_of::<u32>() as u32,
        )
    })
}

/// Deletes a key below HKCU with everything in it. It may be gone already.
pub fn delete_key(subkey: &str) -> windows::core::Result<()> {
    // SAFETY: the name is a valid string.
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(subkey)) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        code => check(code),
    }
}

/// Deletes the user's shell override if it is ours. Returns whether it was.
pub fn restore_explorer(subkey: &str) -> windows::core::Result<bool> {
    let ours = read_shell(subkey)?
        .is_some_and(|shell| shell.to_ascii_lowercase().contains("rs-shell-boot"));
    if ours {
        // SAFETY: both names are valid NUL-terminated strings.
        check(unsafe {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(subkey), w!("Shell"))
        })?;
    }
    Ok(ours)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_shell(subkey: &str, value: &str) {
        write_string(subkey, "Shell", value).unwrap();
    }

    #[test]
    fn only_our_own_override_is_removed() {
        let subkey = format!(r"Software\rs-shell-test-{}", std::process::id());
        assert!(!restore_explorer(&subkey).unwrap(), "missing key is fine");

        write_shell(&subkey, r"C:\Kiosk\kiosk.exe");
        assert!(!restore_explorer(&subkey).unwrap());
        assert_eq!(read_shell(&subkey).unwrap().unwrap(), r"C:\Kiosk\kiosk.exe");

        let long = format!(r"C:\{}\RS-Shell-Boot.exe", "x".repeat(600));
        write_shell(&subkey, &long);
        assert!(restore_explorer(&subkey).unwrap());
        assert_eq!(read_shell(&subkey).unwrap(), None);

        write_number(&subkey, "Number", 1).unwrap();
        delete_key(&subkey).unwrap();
        delete_key(&subkey).unwrap();
    }
}
