//! Where rs-shell keeps its files.

use std::path::PathBuf;

/// `%LOCALAPPDATA%\rs-shell`
pub fn data_dir() -> std::io::Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(|value| PathBuf::from(value).join("rs-shell"))
        .ok_or_else(|| std::io::Error::other("LOCALAPPDATA is not set"))
}

/// The names of all files, see `rs_system::names`.
pub fn names_file() -> std::io::Result<PathBuf> {
    Ok(data_dir()?.join("cache").join("names.idx"))
}

pub fn log_dir() -> std::io::Result<PathBuf> {
    Ok(data_dir()?.join("logs"))
}

pub fn config_file() -> std::io::Result<PathBuf> {
    Ok(data_dir()?.join("config.toml"))
}
