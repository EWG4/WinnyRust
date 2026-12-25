//! The columns of all lists, and numbers as text.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Page {
    Processes,
    Performance,
    History,
    Startup,
    Users,
    Details,
    Services,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Field {
    Name,
    Type,
    Status,
    Publisher,
    Pid,
    ProcessName,
    CommandLine,
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
    Engine,
    GpuMemory,
    Power,
    Trend,
    User,
    Architecture,
    Description,
    CpuTime,
    Threads,
    Handles,
    Priority,
    Session,
    Elevated,
    Path,
    WorkingSet,
    PeakWorkingSet,
    Commit,
    PagedPool,
    NonpagedPool,
    Faults,
    Reads,
    Writes,
    ReadBytes,
    WrittenBytes,
    Gdi,
    UserObjects,
    Started,
    Parent,
    Group,
    Received,
    Sent,
    Impact,
    StartupType,
    Station,
}

impl Field {
    /// Title, width in points, and whether it is a number, which stands at the right.
    fn facts(self) -> (&'static str, f32, bool) {
        match self {
            Self::Name => ("Name", 280.0, false),
            Self::Type => ("Type", 150.0, false),
            Self::Status => ("Status", 110.0, false),
            Self::Publisher => ("Publisher", 170.0, false),
            Self::Pid => ("PID", 70.0, true),
            Self::ProcessName => ("Process name", 160.0, false),
            Self::CommandLine => ("Command line", 320.0, false),
            Self::Cpu => ("CPU", 74.0, true),
            Self::Memory => ("Memory", 92.0, true),
            Self::Disk => ("Disk", 92.0, true),
            Self::Network => ("Network", 92.0, true),
            Self::Gpu => ("GPU", 74.0, true),
            Self::Engine => ("GPU engine", 150.0, false),
            Self::GpuMemory => ("Dedicated GPU memory", 160.0, true),
            Self::Power => ("Power usage", 104.0, false),
            Self::Trend => ("Power usage trend", 134.0, false),
            Self::User => ("User name", 130.0, false),
            Self::Architecture => ("Architecture", 96.0, false),
            Self::Description => ("Description", 270.0, false),
            Self::CpuTime => ("CPU time", 92.0, true),
            Self::Threads => ("Threads", 74.0, true),
            Self::Handles => ("Handles", 78.0, true),
            Self::Priority => ("Base priority", 104.0, false),
            Self::Session => ("Session ID", 84.0, true),
            Self::Elevated => ("Elevated", 78.0, false),
            Self::Path => ("Image path name", 320.0, false),
            Self::WorkingSet => ("Working set", 104.0, true),
            Self::PeakWorkingSet => ("Peak working set", 124.0, true),
            Self::Commit => ("Commit size", 104.0, true),
            Self::PagedPool => ("Paged pool", 92.0, true),
            Self::NonpagedPool => ("NP pool", 84.0, true),
            Self::Faults => ("Page faults", 100.0, true),
            Self::Reads => ("I/O reads", 92.0, true),
            Self::Writes => ("I/O writes", 92.0, true),
            Self::ReadBytes => ("Read from disk", 116.0, true),
            Self::WrittenBytes => ("Written to disk", 116.0, true),
            Self::Gdi => ("GDI objects", 92.0, true),
            Self::UserObjects => ("User objects", 96.0, true),
            Self::Started => ("Running for", 100.0, true),
            Self::Parent => ("Parent PID", 88.0, true),
            Self::Group => ("Group", 220.0, false),
            Self::Received => ("Downloaded", 104.0, true),
            Self::Sent => ("Uploaded", 104.0, true),
            Self::Impact => ("Startup impact", 122.0, false),
            Self::StartupType => ("Startup type", 110.0, false),
            Self::Station => ("Connection", 110.0, false),
        }
    }

    pub fn title(self) -> &'static str {
        self.facts().0
    }

    pub fn width(self) -> f32 {
        // Names may be cut off where there is no room, the rest should not be.
        let more = match self {
            Self::Name => 0.92,
            _ if self.is_number() => 1.07,
            _ => 1.2,
        };
        (self.facts().1 * more).round()
    }

    /// What it was when the letters were smaller. A column that was never changed has this.
    pub fn former_width(self) -> f32 {
        self.facts().1
    }

    pub fn is_number(self) -> bool {
        self.facts().2
    }
}

impl Page {
    pub const ALL: [(Self, &'static str, char); 8] = [
        (Self::Processes, "Processes", '\u{ECAA}'),
        (Self::Performance, "Performance", '\u{E9D9}'),
        (Self::History, "App history", '\u{E81C}'),
        (Self::Startup, "Startup apps", '\u{EC4A}'),
        (Self::Users, "Users", '\u{E716}'),
        (Self::Details, "Details", '\u{E8FD}'),
        (Self::Services, "Services", '\u{E81E}'),
        (Self::Settings, "Settings", '\u{E713}'),
    ];

    pub fn title(self) -> &'static str {
        Self::ALL.iter().find(|(page, ..)| *page == self).map_or("", |(_, title, _)| title)
    }

    /// Every column the page can show, and how many of the first ones it shows at the start.
    fn columns(self) -> (&'static [Field], usize) {
        use Field::*;
        match self {
            Self::Processes => (
                &[
                    Name,
                    Pid,
                    Status,
                    Cpu,
                    Memory,
                    Disk,
                    Network,
                    Gpu,
                    Engine,
                    Power,
                    Trend,
                    Type,
                    Publisher,
                    ProcessName,
                    CommandLine,
                ],
                11,
            ),
            Self::Details => (
                &[
                    Name,
                    Pid,
                    Status,
                    User,
                    Cpu,
                    Memory,
                    Architecture,
                    Description,
                    CpuTime,
                    Threads,
                    Handles,
                    Priority,
                    Session,
                    Elevated,
                    Path,
                    CommandLine,
                    Publisher,
                    WorkingSet,
                    PeakWorkingSet,
                    Commit,
                    PagedPool,
                    NonpagedPool,
                    Faults,
                    Reads,
                    Writes,
                    ReadBytes,
                    WrittenBytes,
                    Disk,
                    Network,
                    Gpu,
                    Engine,
                    GpuMemory,
                    Gdi,
                    UserObjects,
                    Started,
                    Parent,
                ],
                8,
            ),
            Self::Services => (&[Name, Pid, Description, Status, Group], 5),
            Self::Users => (&[Name, Status, Cpu, Memory, Disk, Network, Gpu, Session, Station], 7),
            Self::History => {
                (&[Name, CpuTime, Network, Received, Sent, ReadBytes, WrittenBytes], 7)
            }
            Self::Startup => (&[Name, Publisher, Status, Impact, StartupType, CommandLine], 4),
            Self::Performance | Self::Settings => (&[], 0),
        }
    }

    pub fn all_columns(self) -> &'static [Field] {
        self.columns().0
    }

    pub fn first_columns(self) -> &'static [Field] {
        let (all, count) = self.columns();
        &all[..count]
    }

    pub fn is_list(self) -> bool {
        !self.all_columns().is_empty()
    }

    /// The load of the whole computer stands above the titles.
    pub fn has_totals(self) -> bool {
        matches!(self, Self::Processes | Self::Users)
    }
}

pub fn share(part: u64, whole: u64) -> f32 {
    if whole == 0 { 0.0 } else { (100.0 * part as f64 / whole as f64) as f32 }
}

/// "1.4 GB"
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let (mut value, mut unit) = (bytes as f64 / 1024.0, 0);
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if value < 100.0 && unit > 0 { 1 } else { 0 };
    format!("{value:.digits$} {}", UNITS[unit])
}

pub fn rate_text(bytes: u64) -> String {
    format!("{}/s", size_text(bytes))
}

/// "0.1 MB/s", as in the list of Windows.
pub fn disk_text(bytes: u64) -> String {
    let value = bytes as f64 / 1024.0 / 1024.0;
    match value {
        ..0.05 => "0 MB/s".into(),
        ..99.95 => format!("{value:.1} MB/s"),
        _ => format!("{value:.0} MB/s"),
    }
}

/// Networks count in bits.
pub fn bits_text(bytes: u64) -> String {
    let bits = bytes as f64 * 8.0;
    match bits {
        ..1e3 => "0 Kbps".into(),
        ..1e6 => format!("{:.0} Kbps", bits / 1e3),
        ..1e8 => format!("{:.1} Mbps", bits / 1e6),
        ..1e9 => format!("{:.0} Mbps", bits / 1e6),
        _ => format!("{:.1} Gbps", bits / 1e9),
    }
}

/// "0.1 Mbps", as in the list of Windows.
pub fn network_text(bytes: u64) -> String {
    let value = bytes as f64 * 8.0 / 1e6;
    match value {
        ..0.05 => "0 Mbps".into(),
        ..99.95 => format!("{value:.1} Mbps"),
        _ => format!("{value:.0} Mbps"),
    }
}

/// "123,456"
pub fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// "123,456 K"
pub fn kilobytes(bytes: u64) -> String {
    format!("{} K", thousands(bytes / 1024))
}

pub fn percent_text(percent: f32) -> String {
    match percent {
        ..0.05 => "0%".into(),
        ..9.95 => format!("{percent:.1}%"),
        _ => format!("{percent:.0}%"),
    }
}

/// "1:02:03" from units of 100 nanoseconds.
pub fn time_text(time: i64) -> String {
    let seconds = time / 10_000_000;
    format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// "0:22:07:45" with days, as Windows shows the up time.
pub fn uptime_text(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60);
    format!("{days}:{hours:02}:{minutes:02}:{:02}", seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_as_text() {
        assert_eq!(size_text(900 << 10), "900 KB");
        assert_eq!(size_text(1536 << 20), "1.5 GB");
        assert_eq!([0.0, 3.12, 42.4].map(percent_text), ["0%", "3.1%", "42%"]);
        assert_eq!(uptime_text(90_061), "1:01:01:01");
        assert_eq!(time_text(37_230_000_000), "1:02:03");
        assert_eq!([0, 999, 1000, 1_234_567].map(thousands), ["0", "999", "1,000", "1,234,567"]);
        assert_eq!([100, 50_000, 2_000_000].map(bits_text), ["0 Kbps", "400 Kbps", "16.0 Mbps"]);
        assert_eq!([0, 110_000].map(disk_text), ["0 MB/s", "0.1 MB/s"]);
    }

    #[test]
    fn every_list_starts_with_the_name() {
        for (page, ..) in Page::ALL.into_iter().filter(|(page, ..)| page.is_list()) {
            assert_eq!(page.first_columns()[0], Field::Name);
            let mut seen = std::collections::HashSet::new();
            assert!(page.all_columns().iter().all(|field| seen.insert(field)), "{page:?}");
        }
    }
}
