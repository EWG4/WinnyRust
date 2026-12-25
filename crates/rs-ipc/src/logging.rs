//! File logging. Writes go straight to the file, with no buffering thread, so the last
//! lines survive an abort or a job-object kill.

use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::fmt::time::SystemTime;

use crate::{config::LogLevel, paths};

const KEEP_DAYS: usize = 7;

/// Logs to `%LOCALAPPDATA%\rs-shell\logs\<component>.<date>.log`. Times are UTC.
pub fn init(component: &'static str, level: LogLevel) -> std::io::Result<()> {
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(component)
        .filename_suffix("log")
        .max_log_files(KEEP_DAYS)
        .build(paths::log_dir()?)
        .map_err(std::io::Error::other)?;

    tracing_subscriber::fmt()
        .with_writer(appender)
        .with_ansi(false)
        .with_timer(SystemTime)
        .with_max_level(tracing::Level::from(level))
        .try_init()
        .map_err(std::io::Error::other)?;

    std::panic::set_hook(Box::new(|info| tracing::error!(%info, "panic")));
    tracing::info!(pid = std::process::id(), version = env!("CARGO_PKG_VERSION"), "started");
    Ok(())
}
