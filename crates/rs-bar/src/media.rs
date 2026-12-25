//! What is playing, in whatever program, as Windows knows it.

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playing {
    pub title: String,
    pub artist: String,
    pub running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Previous,
    PlayPause,
    Next,
    Stop,
}

fn session() -> windows::core::Result<Session> {
    Manager::RequestAsync()?.join()?.GetCurrentSession()
}

/// Asks another process, so not on the thread of the bar.
pub fn playing() -> Option<Playing> {
    let session = session().ok()?;
    let facts = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = facts.Title().ok()?.to_string_lossy();
    let artist = facts.Artist().map(|artist| artist.to_string_lossy()).unwrap_or_default();
    let status = session.GetPlaybackInfo().and_then(|info| info.PlaybackStatus());
    let running = status.is_ok_and(|status| status == PlaybackStatus::Playing);
    (!title.is_empty()).then_some(Playing { title, artist, running })
}

/// Waits for the program, so not on the thread of the bar.
pub fn press(key: Key) -> windows::core::Result<()> {
    let session = session()?;
    match key {
        Key::Previous => session.TrySkipPreviousAsync()?,
        Key::PlayPause => session.TryTogglePlayPauseAsync()?,
        Key::Next => session.TrySkipNextAsync()?,
        Key::Stop => session.TryStopAsync()?,
    }
    .join()?;
    Ok(())
}
