//! Folders that other programs open: with us, or with File Explorer. Only for this user, and
//! only by adding keys of our own, so that taking them away brings back what was there.

use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
            RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW,
            RegGetValueW, RegSetValueExW,
        },
        UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify},
    },
    core::{HSTRING, PCWSTR, Result},
};

const VERB: &str = "openinrsfiles";
const CLASSES: &str = r"Software\Classes";

fn write(path: &str, value: &str) -> Result<()> {
    let mut key = HKEY::default();
    let data: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    // SAFETY: strings outlive the calls, `key` is a valid out-pointer and closed once, and the
    // data comes with its length.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let result = RegSetValueExW(key, PCWSTR::null(), None, REG_SZ, Some(&data)).ok();
        let _ = RegCloseKey(key);
        result
    }
}

fn read(path: &str) -> Option<String> {
    let mut text = [0u16; 512];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: the buffer comes with its size.
    let result = unsafe {
        let out = Some(text.as_mut_ptr().cast());
        let path = HSTRING::from(path);
        let none = PCWSTR::null();
        RegGetValueW(HKEY_CURRENT_USER, &path, none, RRF_RT_REG_SZ, None, out, Some(&mut size))
    };
    let end = text.iter().position(|unit| *unit == 0).unwrap_or(0);
    (result == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&text[..end]))
}

fn shell(classes: &str, kind: &str) -> String {
    format!(r"{classes}\{kind}\shell")
}

pub fn is_ours() -> bool {
    read(&shell(CLASSES, "Directory")).as_deref() == Some(VERB)
}

/// Takes folders over, or gives them back.
pub fn set(ours: bool) -> Result<()> {
    set_for(&std::env::current_exe()?.display().to_string(), ours)
}

/// The same from another program, which knows where the file manager is.
pub fn set_for(program: &str, ours: bool) -> Result<()> {
    set_in(CLASSES, program, ours)?;
    // SAFETY: this event takes no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

fn set_in(classes: &str, program: &str, ours: bool) -> Result<()> {
    for kind in ["Directory", "Drive"] {
        let shell = shell(classes, kind);
        if ours {
            write(&format!(r"{shell}\{VERB}"), "Open in Files")?;
            write(&format!(r"{shell}\{VERB}\command"), &format!("\"{program}\" \"%1\""))?;
            // The default verb. Without it Windows uses the one for the whole computer.
            write(&shell, VERB)?;
            continue;
        }
        // Not if somebody else has taken over since.
        if read(&shell).as_deref() == Some(VERB) {
            let mut key = HKEY::default();
            // SAFETY: as in `write`.
            unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(shell.as_str()),
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_READ | KEY_WRITE,
                    None,
                    &mut key,
                    None,
                )
                .ok()?;
                let _ = RegDeleteValueW(key, PCWSTR::null());
                let _ = RegCloseKey(key);
            }
        }
        // SAFETY: the string outlives the call.
        let result = unsafe {
            RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(format!(r"{shell}\{VERB}")))
        };
        if result != ERROR_FILE_NOT_FOUND {
            result.ok()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In a key of its own, so that nothing on this computer changes.
    #[test]
    fn taking_over_and_giving_back() {
        let classes = format!(r"Software\rs-files-test-{}", std::process::id());
        let default = shell(&classes, "Drive");
        set_in(&classes, r"C:\a b\rs-files.exe", true).unwrap();
        assert_eq!(read(&default).as_deref(), Some(VERB));
        let command = read(&format!(r"{default}\{VERB}\command"));
        assert_eq!(command.as_deref(), Some(r#""C:\a b\rs-files.exe" "%1""#));
        set_in(&classes, "", false).unwrap();
        assert_eq!(read(&default), None);
        set_in(&classes, "", false).unwrap();
        // SAFETY: deletes the key made above.
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(classes)) };
    }
}
