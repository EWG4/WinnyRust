//! Small things that several programs of rs-shell have to know at once, as files.
//!
//! - `focus`: until when nothing may pop up, in seconds since 1970
//! - `clear`: when the clipboard history was emptied

use std::{
    fs, io,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn file(name: &str) -> io::Result<PathBuf> {
    let folder = crate::paths::data_dir()?.join("cache");
    fs::create_dir_all(&folder)?;
    Ok(folder.join(name))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// How many seconds of the focus session are left.
pub fn until() -> Option<u64> {
    let text = fs::read_to_string(file("focus").ok()?).ok()?;
    let end: u64 = text.trim().parse().ok()?;
    // Nobody focuses for more than a day; the clock may have been changed.
    end.checked_sub(now()).filter(|left| (1..=86_400).contains(left))
}

pub fn start(seconds: u64) -> io::Result<()> {
    fs::write(file("focus")?, (now() + seconds).to_string())
}

pub fn end() -> io::Result<()> {
    match fs::remove_file(file("focus")?) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Tells the bar to forget the clipboard history.
pub fn clear_clipboard() -> io::Result<()> {
    fs::write(file("clear")?, now().to_string())
}

/// When that was asked for last.
pub fn clipboard_cleared() -> Option<Duration> {
    let text = fs::read_to_string(file("clear").ok()?).ok()?;
    text.trim().parse().ok().map(Duration::from_secs)
}
