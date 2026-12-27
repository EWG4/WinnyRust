//! App folders: several icons of the desktop in one, as on a phone.
//!
//! No file is moved. A folder only says which icons are shown together, so that switching it off
//! brings every icon back.

use std::path::{Path, PathBuf};

use rs_files::entry::Entry;
use serde::{Deserialize, Serialize};

use crate::layout::Cell;

const VERSION: u32 = 1;
const PREFIX: &str = "app-folder:";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Member {
    /// As in `Saved::cells`.
    pub key: String,
    /// Where the icon was before.
    pub home: Option<Cell>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppFolder {
    pub id: u32,
    pub name: String,
    pub members: Vec<Member>,
    pub cell: Option<Cell>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppFolders(pub Vec<AppFolder>);

/// What stands for the folder in the list of icons. No file can have such a path.
pub fn path_of(id: u32) -> PathBuf {
    PathBuf::from(format!("{PREFIX}{id}"))
}

pub fn id_of(path: &Path) -> Option<u32> {
    path.to_str()?.strip_prefix(PREFIX)?.parse().ok()
}

impl AppFolder {
    pub fn entry(&self) -> Entry {
        Entry {
            name: self.name.clone(),
            path: path_of(self.id),
            is_dir: false,
            hidden: false,
            size: 0,
            modified: 0,
            created: 0,
            origin: None,
            is_shell: true,
        }
    }
}

fn file() -> std::io::Result<PathBuf> {
    // Not in the cache: nobody could make this again.
    Ok(rs_ipc::paths::data_dir()?.join("app-folders.bin"))
}

impl AppFolders {
    pub fn load() -> Self {
        let read = || {
            let bytes = std::fs::read(file().ok()?).ok()?;
            let (version, rest) = postcard::take_from_bytes::<u32>(&bytes).ok()?;
            (version == VERSION).then(|| postcard::from_bytes(rest).ok()).flatten()
        };
        read().unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let file = file()?;
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut bytes = postcard::to_stdvec(&VERSION).map_err(std::io::Error::other)?;
        bytes.extend(postcard::to_stdvec(self).map_err(std::io::Error::other)?);
        let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(&temporary, &file)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut AppFolder> {
        self.0.iter_mut().find(|folder| folder.id == id)
    }

    /// A new folder in `cell`. Returns its id.
    pub fn make(&mut self, name: &str, cell: Cell, members: Vec<Member>) -> u32 {
        let id = self.0.iter().map(|folder| folder.id).max().map_or(1, |last| last + 1);
        self.0.push(AppFolder { id, name: name.to_owned(), members: Vec::new(), cell: Some(cell) });
        self.add(id, members);
        id
    }

    /// An icon is in one folder at most.
    pub fn add(&mut self, id: u32, members: Vec<Member>) {
        for folder in &mut self.0 {
            folder.members.retain(|old| members.iter().all(|new| new.key != old.key));
        }
        if let Some(folder) = self.get_mut(id) {
            folder.members.extend(members);
        }
        self.0.retain(|folder| !folder.members.is_empty());
    }

    /// Takes one icon out. A folder for a single icon makes no sense, so that one is returned
    /// too, with the place of the folder.
    pub fn take_out(&mut self, id: u32, key: &str) -> Option<Member> {
        let folder = self.get_mut(id)?;
        folder.members.retain(|member| member.key != key);
        if folder.members.len() > 1 {
            return None;
        }
        let cell = folder.cell;
        let last = folder.members.pop().map(|member| Member { home: cell, ..member });
        self.0.retain(|folder| folder.id != id);
        last
    }

    /// Takes a folder apart. The first icon gets its place, the others go where they were.
    pub fn dissolve(&mut self, id: u32) -> Vec<Member> {
        let Some(at) = self.0.iter().position(|folder| folder.id == id) else { return Vec::new() };
        let mut folder = self.0.remove(at);
        if let Some(first) = folder.members.first_mut() {
            first.home = folder.cell;
        }
        folder.members
    }

    /// Puts the icon `key` where `before` is, or at the end.
    pub fn reorder(&mut self, id: u32, key: &str, before: Option<&str>) {
        let Some(folder) = self.get_mut(id) else { return };
        let Some(from) = folder.members.iter().position(|member| member.key == key) else {
            return;
        };
        if before == Some(key) {
            return;
        }
        let member = folder.members.remove(from);
        let to = before.and_then(|key| folder.members.iter().position(|other| other.key == key));
        folder.members.insert(to.unwrap_or(folder.members.len()), member);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(key: &str) -> Member {
        Member { key: key.into(), home: Some((7, 7)) }
    }

    fn keys(folders: &AppFolders, id: u32) -> String {
        let folder = folders.0.iter().find(|folder| folder.id == id).unwrap();
        folder.members.iter().map(|member| member.key.as_str()).collect()
    }

    #[test]
    fn icons_go_in_and_out() {
        let mut folders = AppFolders::default();
        let first = folders.make("Games", (2, 1), vec![member("a"), member("b"), member("c")]);
        let second = folders.make("Work", (3, 1), vec![member("d"), member("a")]);
        assert_eq!((keys(&folders, first), keys(&folders, second)), ("bc".into(), "da".into()));
        folders.add(first, vec![member("d")]);
        assert_eq!((keys(&folders, first), keys(&folders, second)), ("bcd".into(), "a".into()));
        assert_eq!(folders.take_out(first, "c"), None);
        let last = folders.take_out(first, "b").unwrap();
        assert_eq!((last.key.as_str(), last.home), ("d", Some((2, 1))), "in place of the folder");
        assert_eq!(folders.0.len(), 1);
    }

    #[test]
    fn order_and_end() {
        let mut folders = AppFolders::default();
        let id = folders.make(
            "x",
            (0, 0),
            "abcd".split("").filter(|k| !k.is_empty()).map(member).collect(),
        );
        folders.reorder(id, "d", Some("b"));
        assert_eq!(keys(&folders, id), "adbc");
        folders.reorder(id, "a", None);
        folders.reorder(id, "b", Some("b"));
        assert_eq!(keys(&folders, id), "dbca");
        let all = folders.dissolve(id);
        assert_eq!((all[0].home, all[1].home), (Some((0, 0)), Some((7, 7))));
        assert!(folders.0.is_empty());
    }

    #[test]
    fn paths() {
        assert_eq!(id_of(&path_of(12)), Some(12));
        assert_eq!(id_of(Path::new(r"C:\app-folder")), None);
        assert!(!path_of(1).is_absolute(), "never taken for a file");
    }
}
