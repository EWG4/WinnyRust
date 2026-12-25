//! Drives and memory cards that are plugged in.

use windows::{
    Win32::{
        Foundation::LPARAM, Storage::FileSystem::GetVolumeInformationW,
        System::Registry::HKEY_CURRENT_USER, UI::WindowsAndMessaging::DBT_DEVICEARRIVAL,
    },
    core::HSTRING,
};

const VOLUME: u32 = 2;
/// A network drive that was connected.
const NETWORK: u16 = 2;

/// The letters of the drives a `WM_DEVICECHANGE` tells about.
pub fn arrived(event: usize, l: LPARAM) -> Vec<char> {
    if event != DBT_DEVICEARRIVAL as usize || l.0 == 0 {
        return Vec::new();
    }
    // SAFETY: for this event Windows passes a structure that begins with its size and kind.
    // More is read only when both say that it is there.
    unsafe {
        let header = l.0 as *const u32;
        if *header < 18 || *header.add(1) != VOLUME {
            return Vec::new();
        }
        let flags = *header.add(4).cast::<u16>();
        if flags & NETWORK != 0 { Vec::new() } else { letters(*header.add(3)) }
    }
}

fn letters(mask: u32) -> Vec<char> {
    (0..26u8).filter(|bit| mask & 1 << bit != 0).map(|bit| char::from(b'A' + bit)).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Nothing,
    Ask,
    Open,
}

/// What the user wants to happen, from the settings of Windows.
pub fn wanted() -> Answer {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\AutoplayHandlers";
    if rs_system::registry::number(HKEY_CURRENT_USER, KEY, "DisableAutoplay") == Some(1) {
        return Answer::Nothing;
    }
    let chosen = format!(r"{KEY}\UserChosenExecuteHandlers\StorageOnArrival");
    match rs_system::registry::user_text(&chosen, "").as_deref() {
        Some("MSOpenFolder") => Answer::Open,
        Some("MSTakeNoAction") => Answer::Nothing,
        _ => Answer::Ask,
    }
}

/// Such as `Photos (E:)`. May wait for the drive.
pub fn name(letter: char) -> String {
    let mut buffer = [0u16; 64];
    // SAFETY: the root is a valid string and the buffer comes with its length.
    let read = unsafe {
        let root = HSTRING::from(format!(r"{letter}:\"));
        GetVolumeInformationW(&root, Some(&mut buffer), None, None, None, None)
    };
    let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(0);
    let label = String::from_utf16_lossy(&buffer[..end]);
    match read {
        Ok(()) if !label.is_empty() => format!("{label} ({letter}:)"),
        _ => format!("Drive ({letter}:)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_about_drives() {
        assert_eq!(letters(0b1_0001), ['A', 'E']);
        let message = |kind: u32, flags: u32| [18u32, kind, 0, 1 << 4, flags];
        let read = |data: &[u32; 5]| arrived(0x8000, LPARAM(data.as_ptr() as isize));
        assert_eq!(read(&message(2, 0)), ['E']);
        assert!(read(&message(2, 2)).is_empty(), "network");
        assert!(read(&message(5, 0)).is_empty(), "not a drive");
        assert!(arrived(0x8004, LPARAM(0)).is_empty());
    }
}
