//! What someone is looking for: words, and conditions such as `kind:image size:>10mb`.

use std::path::Path;

use crate::entry::{Entry, now};

const DAY: u64 = 24 * 60 * 60 * 10_000_000;
/// Larger files are not read when looking for words inside.
const MAX_READ: u64 = 8 << 20;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter {
    /// All of them have to be in the name.
    words: Vec<String>,
    extensions: Vec<String>,
    folders_only: bool,
    at_least: u64,
    at_most: Option<u64>,
    /// Changed after this moment.
    since: u64,
    /// Has to be inside the file.
    content: Option<String>,
}

const KINDS: [(&str, &[&str]); 5] = [
    (
        "image",
        &["jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "avif", "tif", "tiff", "svg", "ico"],
    ),
    ("video", &["mp4", "mkv", "avi", "mov", "webm", "wmv", "m4v", "ts"]),
    ("music", &["mp3", "flac", "m4a", "wav", "ogg", "opus", "wma", "aac"]),
    (
        "document",
        &["pdf", "doc", "docx", "txt", "md", "rtf", "xls", "xlsx", "ppt", "pptx", "odt", "csv"],
    ),
    ("program", &["exe", "msi", "bat", "cmd", "ps1", "lnk"]),
];

/// "10mb" in bytes.
fn size(text: &str) -> Option<u64> {
    let digits = text.trim_end_matches(|letter: char| letter.is_alphabetic());
    let unit = match &text[digits.len()..] {
        "" | "b" => 1.0,
        "kb" | "k" => 1024.0,
        "mb" | "m" => 1024.0 * 1024.0,
        "gb" | "g" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    digits.parse::<f64>().ok().filter(|number| *number >= 0.0).map(|number| (number * unit) as u64)
}

impl Filter {
    pub fn new(query: &str) -> Self {
        let mut filter = Self::default();
        let query = query.to_lowercase();
        // `content:` takes the rest, so that it can have spaces.
        let (query, content) = match query.split_once("content:") {
            Some((before, content)) => (before, content.trim().trim_matches('"')),
            None => (query.as_str(), ""),
        };
        filter.content = (!content.is_empty()).then(|| content.to_owned());
        for word in query.split_whitespace() {
            if !filter.condition(word) {
                filter.words.push(word.replace('*', ""));
            }
        }
        filter
    }

    /// Whether the word was a condition and not part of a name.
    fn condition(&mut self, word: &str) -> bool {
        let Some((name, value)) = word.split_once(':') else { return false };
        match name {
            "ext" => self.extensions.push(value.trim_start_matches(['.', '*']).to_owned()),
            "kind" if value == "folder" => self.folders_only = true,
            "kind" => match KINDS.iter().find(|(kind, _)| *kind == value) {
                Some((_, all)) => self.extensions.extend(all.iter().map(|&one| one.to_owned())),
                None => return false,
            },
            "size" => {
                let less = value.strip_prefix('<');
                let more = value.trim_start_matches(['<', '>']);
                let Some(bytes) = size(more) else { return false };
                if less.is_some() { self.at_most = Some(bytes) } else { self.at_least = bytes }
            }
            "date" => {
                let days = match value {
                    "today" => 1,
                    "week" => 7,
                    "month" => 31,
                    "year" => 366,
                    _ => return false,
                };
                self.since = now().saturating_sub(days * DAY);
            }
            _ => return false,
        }
        true
    }

    /// What a name must have in it, as alternatives of several words each. `None` if nothing is
    /// known about the name.
    pub fn names(&self) -> Option<Vec<Vec<&str>>> {
        let words: Vec<&str> =
            self.words.iter().map(String::as_str).filter(|word| !word.is_empty()).collect();
        if self.extensions.is_empty() {
            return (!words.is_empty()).then(|| vec![words]);
        }
        let all = self.extensions.iter().filter(|kind| !kind.is_empty());
        Some(all.map(|kind| words.iter().copied().chain([kind.as_str()]).collect()).collect())
    }

    pub fn matches(&self, entry: &Entry) -> bool {
        let name = entry.name.to_lowercase();
        let files_only = !self.extensions.is_empty()
            || self.at_least > 0
            || self.at_most.is_some()
            || self.content.is_some();
        self.words.iter().all(|word| name.contains(word.as_str()))
            && (!files_only || !entry.is_dir)
            && (!self.folders_only || entry.is_dir)
            && (self.extensions.is_empty() || self.extensions.contains(&entry.extension()))
            && entry.size >= self.at_least
            && self.at_most.is_none_or(|most| entry.size <= most)
            && entry.modified >= self.since
            && self.content.as_ref().is_none_or(|text| contains(&entry.path, entry.size, text))
    }
}

/// Looks into text files, whatever their case.
fn contains(path: &Path, size: u64, text: &str) -> bool {
    if size == 0 || size > MAX_READ {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else { return false };
    decode(&bytes).is_some_and(|content| content.to_lowercase().contains(text))
}

/// The text in a file. `None` if it is something else, such as a picture.
pub fn decode(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let units: Vec<u16> =
            rest.as_chunks().0.iter().map(|two| u16::from_le_bytes(*two)).collect();
        return Some(String::from_utf16_lossy(&units));
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let sample = &bytes[..bytes.len().min(4096)];
    (!sample.contains(&0)).then(|| String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, size: u64) -> Entry {
        Entry {
            name: name.into(),
            path: name.into(),
            is_dir: false,
            hidden: false,
            size,
            modified: now(),
            created: 0,
            origin: None,
            is_shell: false,
        }
    }

    #[test]
    fn conditions() {
        let finds =
            |query: &str, name: &str, size: u64| Filter::new(query).matches(&entry(name, size));
        assert!(finds("trip kind:image", "My Trip.JPG", 5) && !finds("kind:image", "trip.txt", 5));
        assert!(finds("ext:pdf size:>1mb", "a.pdf", 2 << 20) && !finds("size:>1mb", "a.pdf", 9));
        assert!(finds("size:<1.5kb", "a", 1500) && !finds("size:<1kb", "a", 1500));
        assert!(finds("date:today", "new", 1) && !finds("kind:folder", "file", 1));
        assert!(finds("a:b", "x a:b", 1), "unknown conditions are words");
        let old = Entry { modified: 5, ..entry("old", 1) };
        assert!(!Filter::new("date:year").matches(&old));
    }

    #[test]
    fn words_inside_files() {
        let path = std::env::temp_dir().join(format!("rs-files-text-{}.txt", std::process::id()));
        std::fs::write(&path, "One\nTwo Words here").unwrap();
        let file = Entry { path: path.clone(), ..entry("x.txt", 18) };
        assert!(Filter::new("content:two words").matches(&file));
        assert!(!Filter::new("content:three").matches(&file));
        std::fs::remove_file(path).unwrap();
        assert_eq!(decode(&[1, 0, 2]), None);
        assert_eq!(decode(&[0xff, 0xfe, b'a', 0]).as_deref(), Some("a"));
    }
}
