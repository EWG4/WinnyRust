//! Shared plumbing for every rs-shell process: configuration, logging, and the
//! named-pipe protocol between `rs-shell-boot` and its components.

pub mod client;
pub mod config;
pub mod desktops;
pub mod focus;
pub mod handle;
pub mod logging;
pub mod paths;
pub mod pipe;
pub mod protocol;
pub mod server;
pub mod slideshow;
pub mod taskbar;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("Windows call failed: {0}")]
    Windows(#[from] windows::core::Error),
    #[error("could not encode or decode a message: {0}")]
    Codec(#[from] postcard::Error),
    #[error("message is larger than {} bytes", protocol::MAX_MESSAGE_BYTES)]
    TooLarge,
    #[error("the other side closed the pipe")]
    Disconnected,
    #[error("timed out")]
    Timeout,
    #[error("the pipe already exists: another rs-shell-boot is running in this session")]
    AlreadyRunning,
    #[error("the IPC thread has stopped")]
    Stopped,
    #[error("could not start the IPC thread: {0}")]
    Thread(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, IpcError>;

/// The version as people see it, with up to four numbers. Cargo writes the last one after a plus sign.
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").replace('+', ".")
}
