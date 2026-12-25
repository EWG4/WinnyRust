//! Lock, sleep, sign out, restart, shut down.

use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, LUID},
    Security::{
        AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
        SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    },
    System::{
        Power::SetSuspendState,
        Shutdown::{
            EWX_HYBRID_SHUTDOWN, EWX_LOGOFF, EWX_POWEROFF, EWX_REBOOT, EXIT_WINDOWS_FLAGS,
            ExitWindowsEx, LockWorkStation, SHTDN_REASON_FLAG_PLANNED,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Power {
    Lock,
    Sleep,
    SignOut,
    Restart,
    ShutDown,
}

impl Power {
    pub const ALL: [Self; 5] =
        [Self::Lock, Self::Sleep, Self::SignOut, Self::Restart, Self::ShutDown];

    pub fn glyph(self) -> char {
        match self {
            Self::Lock => '\u{E72E}',
            Self::Sleep => '\u{E708}',
            Self::SignOut => '\u{F3B1}',
            Self::Restart => '\u{E777}',
            Self::ShutDown => '\u{E7E8}',
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Lock => "Lock",
            Self::Sleep => "Sleep",
            Self::SignOut => "Sign out",
            Self::Restart => "Restart",
            Self::ShutDown => "Shut down",
        }
    }

    /// Closes programs, so it asks first.
    pub fn needs_confirmation(self) -> bool {
        matches!(self, Self::SignOut | Self::Restart | Self::ShutDown)
    }

    /// Programs with unsaved work can still stop it, as in Windows.
    pub fn run(self) -> windows::core::Result<()> {
        tracing::info!(action = self.name(), "power");
        // SAFETY: no pointers are passed.
        unsafe {
            match self {
                Self::Lock => LockWorkStation(),
                Self::Sleep => {
                    enable_shutdown_privilege()?;
                    if SetSuspendState(0, 0, 0) != 0 {
                        Ok(())
                    } else {
                        Err(windows::core::Error::from_thread())
                    }
                }
                Self::SignOut => exit_windows(EWX_LOGOFF),
                Self::Restart => exit_windows(EWX_REBOOT),
                Self::ShutDown => {
                    exit_windows(EXIT_WINDOWS_FLAGS(EWX_POWEROFF.0 | EWX_HYBRID_SHUTDOWN.0))
                }
            }
        }
    }
}

fn exit_windows(how: EXIT_WINDOWS_FLAGS) -> windows::core::Result<()> {
    if how != EWX_LOGOFF {
        enable_shutdown_privilege()?;
    }
    // SAFETY: no pointers are passed.
    unsafe { ExitWindowsEx(how, SHTDN_REASON_FLAG_PLANNED) }
}

/// Every user has this right, but it is switched off until asked for.
fn enable_shutdown_privilege() -> windows::core::Result<()> {
    let mut token = HANDLE::default();
    let mut luid = LUID::default();
    // SAFETY: all pointers are valid for the calls, and the token is closed on every path.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)?;
        let result = LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut luid).and_then(|()| {
            let wanted = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
            };
            AdjustTokenPrivileges(token, false, Some(&wanted), 0, None, None)
        });
        let _ = CloseHandle(token);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_privilege_can_be_enabled() {
        enable_shutdown_privilege().unwrap();
    }
}
