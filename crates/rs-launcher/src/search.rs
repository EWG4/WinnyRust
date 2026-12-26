//! Fuzzy search with a preference for real apps.

use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};

use crate::index::{Entry, Kind};

const MAX_RESULTS: usize = 60;

pub struct Search {
    matcher: Matcher,
}

impl Search {
    pub fn new() -> Self {
        Self { matcher: Matcher::new(Config::DEFAULT) }
    }

    /// Indexes into `entries`, best first.
    /// `habit` is added to the score, for what is used often.
    pub fn find(
        &mut self,
        entries: &[Entry],
        query: &str,
        habit: impl Fn(&Entry) -> i64,
    ) -> Vec<usize> {
        let query = query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let lowercase = query.to_lowercase();
        let mut buffer = Vec::new();
        let mut found: Vec<(i64, usize)> = entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let haystack = Utf32Str::new(&entry.name, &mut buffer);
                let score = pattern.score(haystack, &mut self.matcher)?;
                if is_scattered(entry, &lowercase) {
                    return None;
                }
                Some((i64::from(score) + bonus(entry, &lowercase) + habit(entry), index))
            })
            .collect();
        // Equal scores: shorter names are closer to what was typed.
        found.sort_by_key(|&(score, index)| (-score, entries[index].name.len(), index));
        found.truncate(MAX_RESULTS);
        found.into_iter().map(|(_, index)| index).collect()
    }
}

/// Rows of the settings are whole sentences, in which nearly every word can be found letter by
/// letter. There the words themselves have to be in it. "trip" is not a question for "Internet
/// Options|proxy" either, but "contrl" is one for "Control Panel": other tools and commands need a
/// word that begins the same way.
fn is_scattered(entry: &Entry, query: &str) -> bool {
    if query.chars().count() <= 3 || matches!(entry.kind, Kind::App | Kind::Store) {
        return false;
    }
    let name = entry.name.to_lowercase();
    if query.split_whitespace().all(|word| name.contains(word)) {
        return false;
    }
    let is_sentence = entry.launch.starts_with("ms-settings:") && entry.hidden;
    let start: String = query.chars().take(3).collect();
    let mut words = name.split(|sign: char| !sign.is_alphanumeric());
    is_sentence || !words.any(|word| word.starts_with(&start))
}

/// On the scale of the matcher, where each matched character is worth about 16 to 26.
fn bonus(entry: &Entry, query: &str) -> i64 {
    let name = entry.display_name().to_lowercase();
    let mut bonus = 0;
    if name == query {
        bonus += 60;
    } else if name.starts_with(query) {
        bonus += 30;
    }
    bonus += match entry.kind {
        Kind::App | Kind::Store if !entry.hidden => 40,
        Kind::Tool => 34,
        Kind::App | Kind::Store => 20,
        Kind::Command => 0,
    };
    if name.contains("uninstall") && !query.contains("uninst") {
        bonus -= 100;
    }
    bonus
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_need_whole_words() {
        let row = Entry {
            name: "Resize the neighbor as well|settings".into(),
            launch: "ms-settings:multitasking".into(),
            kind: Kind::Tool,
            hidden: true,
            needs_explorer: false,
            program: None,
        };
        let entries = [row];
        let find = |query: &str| Search::new().find(&entries, query, |_| 0).len();
        assert_eq!((find("zebras"), find("neighb"), find("resize well")), (0, 1, 1));
    }

    fn search(query: &str) -> Vec<&'static str> {
        const NAMES: [(&str, Kind); 11] = [
            ("Steam", Kind::App),
            ("Uninstall Steam", Kind::App),
            ("Visual Studio Code", Kind::App),
            ("Notepad", Kind::Store),
            ("notepad", Kind::Command),
            ("cmd", Kind::Command),
            ("cmdkey", Kind::Command),
            ("الحاسبة", Kind::Store),
            ("Windows Update|updates", Kind::Tool),
            ("Internet Options|proxy inetcpl", Kind::Tool),
            ("Control Panel", Kind::Tool),
        ];
        let entries: Vec<Entry> = NAMES
            .iter()
            .map(|(name, kind)| Entry {
                name: (*name).into(),
                launch: String::new(),
                kind: *kind,
                hidden: false,
                needs_explorer: false,
                program: None,
            })
            .collect();
        Search::new().find(&entries, query, |_| 0).into_iter().map(|index| NAMES[index].0).collect()
    }

    #[test]
    fn ranking() {
        assert_eq!(search("steam"), ["Steam", "Uninstall Steam"]);
        assert_eq!(search("vsc")[0], "Visual Studio Code");
        assert_eq!(search("code")[0], "Visual Studio Code");
        assert_eq!(search("NOTEPAD"), ["Notepad", "notepad"]);
        assert_eq!(search("cmd"), ["cmd", "cmdkey"]);
        assert_eq!(search("حاسبة"), ["الحاسبة"]);
        assert_eq!(search("updates"), ["Windows Update|updates"], "by a hidden word");
        assert_eq!(search("contrl"), ["Control Panel"]);
        assert!(search("trip").is_empty(), "the letters alone are not enough");
        assert!(search("zzz").is_empty() && search(" ").is_empty());
    }
}
