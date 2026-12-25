//! How often something was opened from here. Only on this computer, and only a number.

use std::{collections::HashMap, fs, io, path::PathBuf};

const VERSION: u32 = 1;
/// From here on everything is halved, so that old habits fade.
const MOST: u32 = 60;

#[derive(Debug, Default)]
pub struct Usage(HashMap<String, u32>);

fn file() -> io::Result<PathBuf> {
    Ok(rs_ipc::paths::data_dir()?.join("cache").join("usage.bin"))
}

impl Usage {
    /// Empty if there is nothing yet.
    pub fn load() -> Self {
        let read = || {
            let bytes = fs::read(file().ok()?).ok()?;
            let (version, rest) = postcard::take_from_bytes::<u32>(&bytes).ok()?;
            (version == VERSION).then(|| postcard::from_bytes(rest).ok()).flatten()
        };
        Self(read().unwrap_or_default())
    }

    pub fn count(&self, item: &str) -> u32 {
        self.0.get(&item.to_lowercase()).copied().unwrap_or(0)
    }

    pub fn add(&mut self, item: &str) {
        let count = self.0.entry(item.to_lowercase()).or_default();
        *count += 1;
        if *count > MOST {
            self.0.values_mut().for_each(|count| *count /= 2);
            self.0.retain(|_, count| *count > 0);
        }
    }

    pub fn save(&self) -> io::Result<()> {
        // Tests must not change what the user has.
        if cfg!(test) {
            return Ok(());
        }
        let file = file()?;
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut bytes = postcard::to_stdvec(&VERSION).map_err(io::Error::other)?;
        bytes.extend(postcard::to_stdvec(&self.0).map_err(io::Error::other)?);
        let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&temporary, bytes)?;
        fs::rename(&temporary, &file)
    }

    /// The most used first, then what is in `others`.
    pub fn favorites(&self, known: &[String], others: &[String], count: usize) -> Vec<String> {
        let mut used: Vec<&String> = known.iter().filter(|item| self.count(item) > 0).collect();
        used.sort_by_key(|item| std::cmp::Reverse(self.count(item)));
        let mut list: Vec<String> = Vec::new();
        for item in used.into_iter().chain(others) {
            if !list.iter().any(|known| known.eq_ignore_ascii_case(item)) {
                list.push(item.clone());
            }
        }
        list.truncate(count);
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_used_most_comes_first() {
        let mut usage = Usage::default();
        for item in ["b", "C", "c", "gone"] {
            usage.add(item);
        }
        let list = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        let found = usage.favorites(&list(&["a", "b", "c"]), &list(&["d", "b", "e"]), 4);
        assert_eq!(found, ["c", "b", "d", "e"]);
    }

    #[test]
    fn habits_fade() {
        let mut usage = Usage::default();
        usage.add("once");
        (0..=MOST).for_each(|_| usage.add("often"));
        assert_eq!(usage.count("once"), 0);
        assert_eq!(usage.count("OFTEN"), MOST.div_ceil(2));
    }
}
