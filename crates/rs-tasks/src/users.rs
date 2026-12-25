//! Who is signed in.

use windows::{
    Win32::System::RemoteDesktop::{
        WTS_CONNECTSTATE_CLASS, WTS_INFO_CLASS, WTS_SESSION_INFOW, WTSActive, WTSDisconnectSession,
        WTSEnumerateSessionsW, WTSFreeMemory, WTSLogoffSession, WTSQuerySessionInformationW,
        WTSUserName, WTSWinStationName,
    },
    core::{PWSTR, Result},
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct User {
    pub session: u32,
    pub name: String,
    pub active: bool,
    /// Such as "Console".
    pub station: String,
}

pub fn list() -> Vec<User> {
    let mut sessions: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: Windows allocates the list with `count` entries, and it is freed after copying.
    let sessions: Vec<(u32, WTS_CONNECTSTATE_CLASS)> = unsafe {
        if let Err(error) = WTSEnumerateSessionsW(None, 0, 1, &mut sessions, &mut count) {
            tracing::warn!(%error, "cannot list the users");
            return Vec::new();
        }
        let list = std::slice::from_raw_parts(sessions, count as usize)
            .iter()
            .map(|session| (session.SessionId, session.State))
            .collect();
        WTSFreeMemory(sessions.cast());
        list
    };
    sessions
        .into_iter()
        .map(|(session, state)| User {
            session,
            name: ask(session, WTSUserName),
            active: state == WTSActive,
            station: ask(session, WTSWinStationName),
        })
        // Services and the sign-in screen have sessions too.
        .filter(|user| !user.name.is_empty())
        .collect()
}

fn ask(session: u32, what: WTS_INFO_CLASS) -> String {
    let (mut text, mut size) = (PWSTR::null(), 0);
    // SAFETY: Windows allocates a NUL-terminated string, which is freed after copying.
    unsafe {
        if WTSQuerySessionInformationW(None, session, what, &mut text, &mut size).is_err()
            || text.is_null()
        {
            return String::new();
        }
        let copy = String::from_utf16_lossy(text.as_wide());
        WTSFreeMemory(text.0.cast());
        copy
    }
}

/// Programs go on running.
pub fn disconnect(session: u32) -> Result<()> {
    // SAFETY: only numbers are passed.
    unsafe { WTSDisconnectSession(None, session, false) }
}

/// Ends all programs of the session.
pub fn sign_off(session: u32) -> Result<()> {
    // SAFETY: only numbers are passed.
    unsafe { WTSLogoffSession(None, session, false) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn somebody_is_signed_in() {
        let users = list();
        assert!(users.iter().any(|user| !user.name.is_empty()), "{users:?}");
    }
}
