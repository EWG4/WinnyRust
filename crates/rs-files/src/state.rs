//! What the window remembers between runs.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::entry::{Column, Group, Order};

const VERSION: u32 = 2;
/// Folders whose view is remembered.
const MAX_VIEWS: usize = 400;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Details,
    List,
    Tiles,
    Icons,
    Large,
    Huge,
}

impl Mode {
    pub const ALL: [(Self, &'static str); 6] = [
        (Self::Huge, "Extra large icons"),
        (Self::Large, "Large icons"),
        (Self::Icons, "Medium icons"),
        (Self::List, "List"),
        (Self::Details, "Details"),
        (Self::Tiles, "Tiles"),
    ];
}

/// How a folder is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub mode: Mode,
    pub order: Order,
    pub group: Group,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// In points.
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
    /// For folders that nobody has changed.
    pub look: Look,
    /// The newest last.
    pub looks: Vec<(PathBuf, Look)>,
    pub details: bool,
    /// Folders the user added to the sidebar.
    pub pinned: Vec<PathBuf>,
    /// Columns after the name, with their widths in points.
    pub columns: Vec<(Column, f32)>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            width: 1120.0,
            height: 720.0,
            maximized: false,
            look: Look::default(),
            looks: Vec::new(),
            details: false,
            pinned: Vec::new(),
            columns: vec![(Column::Modified, 160.0), (Column::Kind, 170.0), (Column::Size, 90.0)],
        }
    }
}

impl Saved {
    pub fn look_of(&self, folder: Option<&Path>) -> Look {
        let known = self.looks.iter().find(|(path, _)| Some(path.as_path()) == folder);
        known.map_or(self.look, |(_, look)| *look)
    }

    pub fn remember(&mut self, folder: Option<&Path>, look: Look) {
        let Some(folder) = folder else { return };
        self.looks.retain(|(path, _)| path != folder);
        if look != self.look {
            self.looks.push((folder.to_owned(), look));
        }
        if self.looks.len() > MAX_VIEWS {
            self.looks.remove(0);
        }
    }
}

fn file() -> std::io::Result<PathBuf> {
    Ok(rs_ipc::paths::data_dir()?.join("cache").join("files.bin"))
}

pub fn load() -> Saved {
    let read = || {
        let bytes = std::fs::read(file().ok()?).ok()?;
        let (version, rest) = postcard::take_from_bytes::<u32>(&bytes).ok()?;
        (version == VERSION).then(|| postcard::from_bytes(rest).ok()).flatten()
    };
    read().unwrap_or_default()
}

pub fn save(saved: &Saved) -> std::io::Result<()> {
    let file = file()?;
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut bytes = postcard::to_stdvec(&VERSION).map_err(std::io::Error::other)?;
    bytes.extend(postcard::to_stdvec(saved).map_err(std::io::Error::other)?);
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, &file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_keep_their_look() {
        let mut saved = Saved::default();
        let folder = Path::new(r"C:\Pictures");
        let large = Look { mode: Mode::Large, ..Look::default() };
        saved.remember(Some(folder), large);
        saved.remember(None, large);
        assert_eq!(saved.look_of(Some(folder)), large);
        assert_eq!(saved.look_of(Some(Path::new(r"C:\"))), Look::default());
        saved.remember(Some(folder), Look::default());
        assert!(saved.looks.is_empty(), "nothing special any more");
    }
}
