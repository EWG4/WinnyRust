//! Messages exchanged with `rs-shell-boot`. Later phases add components and requests here.

use serde::{Deserialize, Serialize};

/// Bump on ANY change to the types below: postcard encodes enum variants by index.
pub const PROTOCOL_VERSION: u16 = 8;

/// One message per pipe write (`PIPE_TYPE_MESSAGE`). Larger messages are a protocol error.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Component {
    Bar,
    Desktop,
    /// Runs only while it is on screen.
    Launcher,
    /// A short-lived `rs-shell-boot --status` style client.
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LauncherPage {
    Start,
    Search,
    /// Win+R.
    Run,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunMode {
    /// explorer.exe owns the session: no registry writes and no global work-area ownership.
    DryRun,
    /// `rs-shell-boot` is the session's shell.
    Shell,
}

impl RunMode {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::DryRun => "dry-run",
            Self::Shell => "shell",
        }
    }

    pub fn from_arg(arg: &str) -> Option<Self> {
        [Self::DryRun, Self::Shell].into_iter().find(|mode| mode.as_arg() == arg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Screen space the bar has taken. It outlives a crashed bar, so boot must be able to undo it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Reservation {
    /// Registered with explorer through `SHAppBarMessage` (dry run).
    AppBar { hwnd: u64 },
    /// Set through `SPI_SETWORKAREA` (shell mode). `original` is what to put back.
    WorkArea { original: Rect },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PanicReason {
    UserRequest,
    CrashLoop(Component),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComponentState {
    Running,
    WaitingToRestart {
        delay_ms: u32,
    },
    /// Started when needed.
    Idle,
    /// Crashed too often and was given up.
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentStatus {
    pub component: Component,
    pub pid: Option<u32>,
    pub state: ComponentState,
    pub recent_crashes: u32,
}

/// Component or CLI -> `rs-shell-boot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Must be the first message. boot checks `pid` against the pipe's real client.
    Hello {
        protocol: u16,
        component: Component,
        pid: u32,
    },
    /// Sent from the component's UI thread, so it proves that thread is alive.
    Pong,
    /// The component has drawn itself for the first time. At the sign-in, Windows keeps its own
    /// screen until the desktop and the bar have said so.
    Ready,
    /// Queued before the space is taken.
    Reserve(Reservation),
    Release(Reservation),
    /// Open the launcher, or close it if it is open.
    ToggleLauncher(LauncherPage),
    /// A shortcut with the Windows key was pressed, so that key does not mean Start.
    ShortcutUsed,
    /// Start the part of Windows that shows Store apps. The shell window has to be free.
    HostStoreApps,
    /// Passed on to the bar, which owns the list of pinned programs.
    PinToBar(String),
    ReloadConfig,
    GetStatus,
    /// Return to explorer.exe and exit.
    Panic(PanicReason),
}

/// `rs-shell-boot` -> component or CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    Welcome {
        mode: RunMode,
    },
    Rejected(RejectReason),
    Ping,
    /// Re-read config.toml; the config itself never crosses the pipe.
    ConfigChanged,
    /// Tells the bar what the launcher shows. `None` when it is closed.
    LauncherOpen(Option<LauncherPage>),
    Pin(String),
    Status {
        mode: RunMode,
        components: Vec<ComponentStatus>,
    },
    /// Release reserved space and exit. The job is terminated shortly after.
    Quit,
    Ack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RejectReason {
    ProtocolMismatch { expected: u16 },
    UnknownProcess,
    HelloRequired,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let original = Rect { left: -1920, top: 0, right: 0, bottom: 1080 };
        for message in [
            Request::Hello { protocol: PROTOCOL_VERSION, component: Component::Bar, pid: 42 },
            Request::Reserve(Reservation::WorkArea { original }),
            Request::Panic(PanicReason::CrashLoop(Component::Bar)),
        ] {
            let bytes = postcard::to_stdvec(&message).unwrap();
            assert_eq!(postcard::from_bytes::<Request>(&bytes).unwrap(), message);
        }
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(postcard::from_bytes::<Request>(&[0xff, 0xff]).is_err());
        assert!(postcard::from_bytes::<Request>(&[]).is_err());
    }
}
