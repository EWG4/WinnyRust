//! What programs have used over time.
//!
//! The counters of Windows start with each process. So what a process did before this program was
//! opened still counts; only one that began and ended in the meantime is missed.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{groups::Known, system::Process};

const VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// In units of 100 nanoseconds.
    pub cpu_time: i64,
    pub received: u64,
    pub sent: u64,
    pub read: u64,
    pub written: u64,
}

impl Usage {
    fn of(process: &Process) -> Self {
        let counts = &process.counts;
        Self {
            cpu_time: counts.cpu_time,
            received: counts.received,
            sent: counts.sent,
            read: counts.read,
            written: counts.written,
        }
    }

    fn add(&mut self, now: &Self, before: &Self) {
        self.cpu_time += (now.cpu_time - before.cpu_time).max(0);
        self.received += now.received.saturating_sub(before.received);
        self.sent += now.sent.saturating_sub(before.sent);
        self.read += now.read.saturating_sub(before.read);
        self.written += now.written.saturating_sub(before.written);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub usage: Usage,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct History {
    /// Seconds since 1970.
    pub since: u64,
    /// By program file in lowercase.
    pub programs: HashMap<String, Entry>,
    /// What has been counted already, by id and start time.
    counted: HashMap<(u32, i64), Usage>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs()
}

impl History {
    pub fn load() -> Self {
        load("tasks-history.bin", VERSION)
            .unwrap_or_else(|| Self { since: now(), ..Self::default() })
    }

    pub fn save(&self) {
        if let Err(error) = save("tasks-history.bin", VERSION, self) {
            tracing::warn!(%error, "could not save the usage history");
        }
    }

    /// Processes that nobody knows the file of yet are counted next time.
    pub fn count(&mut self, processes: &[Process], known: &Known) {
        let mut counted = HashMap::with_capacity(processes.len());
        for process in processes {
            let id = (process.pid, process.created);
            let before = self.counted.get(&id).copied();
            let Some(details) = known.get(&id) else {
                counted.extend(before.map(|usage| (id, usage)));
                continue;
            };
            let Some(path) = &details.path else { continue };
            let usage = Usage::of(process);
            let entry = self.programs.entry(path.to_lowercase()).or_insert_with(|| Entry {
                name: details.title.clone().unwrap_or_else(|| process.name.clone()),
                path: path.clone(),
                usage: Usage::default(),
            });
            entry.usage.add(&usage, &before.unwrap_or_default());
            counted.insert(id, usage);
        }
        self.counted = counted;
    }

    /// Starts again from now on.
    pub fn clear(&mut self) {
        self.programs.clear();
        self.since = now();
    }
}

fn file(name: &str) -> std::io::Result<PathBuf> {
    Ok(rs_ipc::paths::data_dir()?.join("cache").join(name))
}

/// `None` if there is nothing usable. That is normal the first time.
pub fn load<T: DeserializeOwned>(name: &str, version: u32) -> Option<T> {
    let bytes = std::fs::read(file(name).ok()?).ok()?;
    let (known, rest) = postcard::take_from_bytes::<u32>(&bytes).ok()?;
    (known == version).then(|| postcard::from_bytes(rest).ok()).flatten()
}

pub fn save<T: Serialize>(name: &str, version: u32, data: &T) -> std::io::Result<()> {
    let file = file(name)?;
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut bytes = postcard::to_stdvec(&version).map_err(std::io::Error::other)?;
    bytes.extend(postcard::to_stdvec(data).map_err(std::io::Error::other)?);
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, &file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{system::Counts, worker::Details};

    #[test]
    fn everything_counts_once() {
        let at = |pid: u32, received: u64| Process {
            pid,
            created: 7,
            counts: Counts { received, cpu_time: 10, ..Counts::default() },
            ..Process::default()
        };
        let details = Details { path: Some(r"C:\A.exe".into()), ..Details::default() };
        let known: Known = [((1, 7), details.clone()), ((2, 7), details)].into();
        let mut history = History::default();
        history.count(&[at(1, 100)], &Known::new());
        assert!(history.programs.is_empty(), "nobody knows yet what it is");
        history.count(&[at(1, 100)], &known);
        history.count(&[at(1, 150), at(2, 5)], &known);
        // Saved and loaded in between.
        let mut history: History =
            postcard::from_bytes(&postcard::to_stdvec(&history).unwrap()).unwrap();
        history.count(&[at(1, 160)], &known);
        let entry = &history.programs[r"c:\a.exe"];
        assert_eq!((entry.usage.received, entry.usage.cpu_time), (165, 20));
        history.clear();
        history.count(&[at(1, 170)], &known);
        assert_eq!(history.programs[r"c:\a.exe"].usage.received, 10);
    }
}
