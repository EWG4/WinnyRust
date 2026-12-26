//! What a search shows: the best match, then groups.

use crate::{
    files::Found,
    index::{Entry, Kind},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Scope {
    #[default]
    All,
    Apps,
    Settings,
    Files,
}

impl Scope {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::All, "All"),
        (Self::Apps, "Apps"),
        (Self::Settings, "Settings"),
        (Self::Files, "Files"),
    ];

    pub fn next(self) -> Self {
        let at = Self::ALL.iter().position(|(scope, _)| *scope == self).unwrap_or(0);
        Self::ALL[(at + 1) % Self::ALL.len()].0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Hit {
    /// Index into the entries.
    Entry(usize),
    File(Found),
    /// The result of a calculation.
    Sum(String),
    /// Exactly what was typed, as a command.
    Run(String),
    /// Opens the browser. Nothing is sent before that.
    Web(String),
}

/// A hit, and the title of the group that starts with it.
pub type Row = (Option<&'static str>, Hit);

/// `found` are indexes into `entries`, best first.
pub fn arrange(
    query: &str,
    scope: Scope,
    entries: &[Entry],
    found: &[usize],
    files: &[Found],
) -> Vec<Row> {
    let query = query.trim();
    if let Some(command) = query.strip_prefix('>') {
        return vec![(Some("Command"), Hit::Run(command.trim().to_owned()))];
    }
    let of = |wanted: &dyn Fn(&Entry) -> bool| -> Vec<Hit> {
        let fits = found.iter().filter(|&&index| wanted(&entries[index]));
        fits.map(|&index| Hit::Entry(index)).collect()
    };
    let is_app = |entry: &Entry| matches!(entry.kind, Kind::App | Kind::Store);
    let files = || files.iter().cloned().map(Hit::File).collect::<Vec<_>>();
    let mut rows: Vec<Row> = Vec::new();
    let mut add = |title: &'static str, hits: Vec<Hit>, most: usize| {
        for (index, hit) in hits.into_iter().take(most).enumerate() {
            rows.push(((index == 0).then_some(title), hit));
        }
    };
    match scope {
        Scope::Apps => add("Apps", of(&|entry| entry.kind != Kind::Tool), 60),
        Scope::Settings => add("Settings and tools", of(&|entry| entry.kind == Kind::Tool), 60),
        Scope::Files => add("Files and folders", files(), 60),
        Scope::All => {
            let sum = calculate(query).map(Hit::Sum);
            let best = sum.or_else(|| found.first().map(|&index| Hit::Entry(index)));
            // A file with this name is meant more likely than a program that only has the letters.
            let lowercase = query.to_lowercase();
            let is_weak = match &best {
                Some(Hit::Entry(index)) => {
                    let entry = &entries[*index];
                    !is_app(entry) && !entry.name.to_lowercase().contains(&lowercase)
                }
                other => other.is_none(),
            };
            let fits = |file: &Found| {
                !file.dull && !file.inside && file.name.to_lowercase().starts_with(&lowercase)
            };
            let named = files()
                .into_iter()
                .next()
                .filter(|hit| matches!(hit, Hit::File(file) if fits(file)));
            let best = if is_weak { named.or(best) } else { best };
            let best =
                best.or_else(|| looks_like_command(query, entries).then(|| Hit::Run(query.into())));
            let rest = |hits: Vec<Hit>| -> Vec<Hit> {
                hits.into_iter().filter(|hit| Some(hit) != best.as_ref()).collect()
            };
            let (apps, tools) = (rest(of(&is_app)), rest(of(&|entry| entry.kind == Kind::Tool)));
            let commands = rest(of(&|entry| entry.kind == Kind::Command));
            add("Best match", best.clone().into_iter().collect(), 1);
            add("Apps", apps, 5);
            add("Settings and tools", tools, 4);
            add("Files and folders", rest(files()), 6);
            add("Commands", commands, 3);
            add("Web", vec![Hit::Web(query.to_owned())], 1);
        }
    }
    rows
}

/// "ping example.com" or a path, but not "how to cook rice".
fn looks_like_command(query: &str, entries: &[Entry]) -> bool {
    let first = query.split_whitespace().next().unwrap_or_default().to_lowercase();
    let first = first.strip_suffix(".exe").unwrap_or(&first);
    let known = |entry: &Entry| entry.kind == Kind::Command && entry.name.to_lowercase() == first;
    first.contains(['\\', ':']) || entries.iter().any(known)
}

/// The address of a web search.
pub fn web_address(query: &str) -> String {
    let mut address = "https://www.google.com/search?q=".to_owned();
    for byte in query.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            address.push(byte as char);
        } else {
            address += &format!("%{byte:02X}");
        }
    }
    address
}

/// `None` unless it is a calculation, such as `12 * (3 + 4.5)` or `15% * 80`.
pub fn calculate(text: &str) -> Option<String> {
    let text: Vec<char> = text.chars().filter(|sign| !sign.is_whitespace()).collect();
    // A number alone, or a date, is not a question.
    let has_operator = text.iter().skip(1).any(|sign| "+-*/^×÷%".contains(*sign));
    if !has_operator || text.len() > 200 {
        return None;
    }
    let mut sum = Sum { text: &text, at: 0, depth: 0 };
    let value = sum.add()?;
    if sum.at != text.len() || !value.is_finite() {
        return None;
    }
    // Without the noise of binary fractions: 0.1 + 0.2 is 0.3.
    let text = if value.abs() >= 1e15 { format!("{value:e}") } else { format!("{value:.10}") };
    let text = if text.contains('.') && !text.contains('e') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    };
    Some(if text == "-0" { "0".into() } else { text })
}

struct Sum<'a> {
    text: &'a [char],
    at: usize,
    depth: u32,
}

impl Sum<'_> {
    fn take(&mut self, signs: &str) -> Option<char> {
        let sign = *self.text.get(self.at).filter(|sign| signs.contains(**sign))?;
        self.at += 1;
        Some(sign)
    }

    fn add(&mut self) -> Option<f64> {
        let mut value = self.multiply()?;
        while let Some(sign) = self.take("+-") {
            let right = self.multiply()?;
            value = if sign == '+' { value + right } else { value - right };
        }
        Some(value)
    }

    fn multiply(&mut self) -> Option<f64> {
        let mut value = self.power()?;
        while let Some(sign) = self.take("*/×÷") {
            let right = self.power()?;
            value = if "*×".contains(sign) { value * right } else { value / right };
        }
        Some(value)
    }

    fn power(&mut self) -> Option<f64> {
        // Each level is a function call, and nobody needs hundreds.
        self.depth += 1;
        if self.depth > 100 {
            return None;
        }
        if self.take("-").is_some() {
            return self.power().map(|value| -value);
        }
        let mut value = if self.take("(").is_some() {
            let inner = self.add()?;
            self.take(")")?;
            inner
        } else {
            let start = self.at;
            while self.text.get(self.at).is_some_and(|c| c.is_ascii_digit() || *c == '.') {
                self.at += 1;
            }
            self.text[start..self.at].iter().collect::<String>().parse().ok()?
        };
        if self.take("%").is_some() {
            value /= 100.0;
        }
        if self.take("^").is_some() {
            value = f64::powf(value, self.power()?);
        }
        self.depth -= 1;
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculations() {
        for (text, result) in [
            ("2+2*3", "8"),
            ("(2+2)*3", "12"),
            ("0.1 + 0.2", "0.3"),
            ("-4 + 1", "-3"),
            ("2^3^2", "512"),
            ("15% * 80", "12"),
            ("10 ÷ 4 × 2", "5"),
            ("7 - 7", "0"),
        ] {
            assert_eq!(calculate(text).as_deref(), Some(result), "{text}");
        }
        for text in ["", "5", "c++", "7-zip", "1/0", "(2+3", "2+", "-5", "notepad++", "1..2+3"] {
            assert_eq!(calculate(text), None, "{text}");
        }
        assert_eq!(calculate(&"(".repeat(190)), None);
        assert_eq!(calculate(&format!("1{}", "+1".repeat(99))).as_deref(), Some("100"));
    }

    #[test]
    fn web_addresses_are_encoded() {
        assert_eq!(web_address("a b&c"), "https://www.google.com/search?q=a%20b%26c");
        assert_eq!(web_address("م"), "https://www.google.com/search?q=%D9%85");
    }

    #[test]
    fn groups() {
        let entry = |name: &str, kind| Entry {
            name: name.into(),
            launch: name.into(),
            kind,
            hidden: false,
            needs_explorer: false,
            program: None,
        };
        let entries = [
            entry("Sound", Kind::Tool),
            entry("SoundCloud", Kind::App),
            entry("ping", Kind::Command),
        ];
        let titles = |query: &str, scope, found: &[usize]| -> Vec<&str> {
            let rows = arrange(query, scope, &entries, found, &[]);
            rows.iter().filter_map(|(title, _)| *title).collect()
        };
        assert_eq!(titles("sound", Scope::All, &[0, 1]), ["Best match", "Apps", "Web"]);
        assert_eq!(titles("sound", Scope::Settings, &[0, 1]), ["Settings and tools"]);
        assert_eq!(titles("sound", Scope::Files, &[0, 1]), Vec::<&str>::new());
        let first = |query: &str| arrange(query, Scope::All, &entries, &[], &[]).remove(0).1;
        assert_eq!(first("ping 1.1.1.1"), Hit::Run("ping 1.1.1.1".into()));
        assert_eq!(first(r"D:\x"), Hit::Run(r"D:\x".into()));
        assert_eq!(first("how to cook"), Hit::Web("how to cook".into()));
        assert_eq!(first("> dir"), Hit::Run("dir".into()));
        assert_eq!(first("6*7"), Hit::Sum("42".into()));

        let file = |name: &str, dull| Found {
            name: name.into(),
            path: name.into(),
            is_dir: false,
            size: 0,
            modified: std::time::SystemTime::UNIX_EPOCH,
            inside: false,
            dull,
        };
        let best = |query: &str, found: &[usize], dull| {
            let files = [file("sketch.png", dull)];
            arrange(query, Scope::All, &entries, found, &files).remove(0)
        };
        let is_file =
            |(title, hit): &Row| *title == Some("Best match") && matches!(hit, Hit::File(_));
        assert!(is_file(&best("ske", &[], false)), "nothing else has this name");
        assert!(!is_file(&best("ske", &[], true)), "part of a program");
        assert!(is_file(&best("ske", &[0], false)), "a tool that only has the letters");
        assert!(!is_file(&best("s", &[0], false)), "the name of a tool");
        assert!(!is_file(&best("ske", &[1], false)), "short forms of apps are common");
    }
}
