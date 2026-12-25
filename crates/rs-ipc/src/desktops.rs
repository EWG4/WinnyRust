//! Windows that wait on another virtual desktop are hidden. Their list is also in a file, so
//! that whoever cleans up after a crash can bring them back.

use std::{fs, io, path::PathBuf};

use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow, SW_SHOWNA, ShowWindowAsync},
};

fn file() -> io::Result<PathBuf> {
    Ok(crate::paths::data_dir()?.join("hidden-windows"))
}

fn process_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: a valid out-pointer; a stale handle leaves it at 0.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// Written before anything is hidden.
pub fn remember(windows: impl IntoIterator<Item = isize>) -> io::Result<()> {
    let text: String = windows
        .into_iter()
        .map(|window| format!("{window} {}\n", process_of(HWND(window as *mut _))))
        .collect();
    let file = file()?;
    if text.is_empty() {
        return match fs::remove_file(file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    fs::write(file, text)
}

fn parse(text: &str) -> Vec<(isize, u32)> {
    let entry = |line: &str| {
        let (window, process) = line.split_once(' ')?;
        Some((window.parse().ok()?, process.parse().ok()?))
    };
    text.lines().filter_map(entry).collect()
}

/// Shows all of them again. Returns how many there were.
pub fn restore() -> io::Result<usize> {
    let text = match fs::read_to_string(file()?) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        text => text?,
    };
    let mut count = 0;
    for (window, process) in parse(&text) {
        let hwnd = HWND(window as *mut _);
        // The number may belong to a window of another program by now.
        // SAFETY: handles are passed by value; stale ones fail.
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() && process != 0 && process_of(hwnd) == process {
                let _ = ShowWindowAsync(hwnd, SW_SHOWNA);
                count += 1;
            }
        }
    }
    remember([])?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_lines_are_skipped() {
        assert_eq!(parse("12 34\n\nx 1\n5\n-7 8\n"), [(12, 34), (-7, 8)]);
    }
}
