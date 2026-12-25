//! Processes the way people think of them: one entry per program, however many processes it has.

use std::collections::HashMap;

use crate::{
    services::Service,
    system::Process,
    worker::{Details, Windows},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    /// Has a window.
    Apps,
    Background,
    /// Part of Windows.
    Windows,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Self::Apps => "Apps",
            Self::Background => "Background processes",
            Self::Windows => "Windows processes",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// The program file in lowercase, or the process name if Windows does not tell.
    pub key: String,
    pub name: String,
    pub path: Option<String>,
    pub section: Section,
    pub members: Vec<Process>,
    /// Titles of the services inside.
    pub services: Vec<String>,
    /// The sum over all members.
    pub total: Process,
}

/// Ending one of these takes Windows down with it.
pub fn is_critical(name: &str) -> bool {
    const CRITICAL: [&str; 10] = [
        "system",
        "secure system",
        "registry",
        "memory compression",
        "smss.exe",
        "csrss.exe",
        "wininit.exe",
        "services.exe",
        "lsass.exe",
        "winlogon.exe",
    ];
    CRITICAL.contains(&name.to_lowercase().as_str())
}

pub type Known = HashMap<(u32, i64), Details>;

pub fn build(
    processes: &[Process],
    known: &Known,
    windows: &Windows,
    services: &[Service],
    search: &str,
) -> Vec<Group> {
    let system = std::env::var("SystemRoot").unwrap_or_default().to_lowercase();
    let mut services_in: HashMap<u32, Vec<&Service>> = HashMap::new();
    for service in services.iter().filter(|service| service.pid != 0) {
        services_in.entry(service.pid).or_default().push(service);
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    for process in processes {
        let details = known.get(&(process.pid, process.created));
        let path = details.and_then(|details| details.path.clone());
        let own = services_in.get(&process.pid).map_or(&[][..], Vec::as_slice);
        // Each of these hosts does something else, so each is an entry of its own.
        let is_host = process.name.eq_ignore_ascii_case("svchost.exe");
        let key = if is_host {
            format!("svchost {}", process.pid)
        } else {
            path.as_deref().unwrap_or(&process.name).to_lowercase()
        };
        let index = *places.entry(key.clone()).or_insert_with(|| {
            let of_windows = path.is_none() || is_host || key.starts_with(&system);
            let name = match own {
                [service] if is_host => format!("Service Host: {}", service.title),
                [service, ..] if is_host => format!("Service Host: {}", service.group),
                _ => details
                    .and_then(|details| details.title.clone())
                    .unwrap_or_else(|| process.name.trim_end_matches(".exe").to_owned()),
            };
            groups.push(Group {
                key,
                name,
                path,
                section: if of_windows { Section::Windows } else { Section::Background },
                members: Vec::new(),
                services: Vec::new(),
                total: Process { suspended: true, efficient: true, ..Process::default() },
            });
            groups.len() - 1
        });
        let group = &mut groups[index];
        if windows.contains_key(&process.pid) {
            group.section = Section::Apps;
        }
        group.services.extend(own.iter().map(|service| service.title.clone()));
        add(&mut group.total, process);
        group.members.push(process.clone());
    }
    let search = search.trim().to_lowercase();
    if !search.is_empty() {
        groups.retain(|group| {
            let has = |text: &str| text.to_lowercase().contains(&search);
            has(&group.name)
                || group.services.iter().any(|service| has(service))
                || group.members.iter().any(|process| {
                    let details = known.get(&(process.pid, process.created));
                    let publisher = details.and_then(|details| details.publisher.as_deref());
                    has(&process.name)
                        || process.pid.to_string() == search
                        || publisher.is_some_and(has)
                })
        });
    }
    for group in &mut groups {
        // What there is only one of can be told for the group as well.
        if let [only] = &group.members[..] {
            group.total = only.clone();
        }
        group.members.sort_by(|a, b| b.memory.cmp(&a.memory).then(a.pid.cmp(&b.pid)));
        group.services.sort();
    }
    groups
}

/// Sums what can be added up.
pub fn add(total: &mut Process, process: &Process) {
    if process.gpu > total.gpu || total.engine.is_empty() {
        total.engine.clone_from(&process.engine);
    }
    total.cpu += process.cpu;
    total.gpu = (total.gpu + process.gpu).min(100.0);
    total.gpu_memory += process.gpu_memory;
    total.memory += process.memory;
    total.disk += process.disk;
    total.network += process.network;
    total.suspended &= process.suspended;
    total.efficient &= process.efficient;
}

/// `pid` and everything it started, the children first.
pub fn tree(pid: u32, processes: &[Process]) -> Vec<u32> {
    let mut found = Vec::new();
    let mut waiting = vec![pid];
    while let Some(next) = waiting.pop() {
        // Ids are used again, so a "parent" may be younger than its child.
        let born = processes.iter().find(|process| process.pid == next).map_or(0, |p| p.created);
        found.push(next);
        waiting.extend(
            processes
                .iter()
                .filter(|p| p.parent == next && p.created >= born && !found.contains(&p.pid))
                .map(|p| p.pid),
        );
    }
    found.reverse();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, name: &str, memory: u64) -> Process {
        Process {
            pid,
            parent,
            name: name.into(),
            created: pid.into(),
            memory: memory << 20,
            cpu: 1.0,
            ..Process::default()
        }
    }

    fn sample() -> (Vec<Process>, Known) {
        let processes = vec![
            process(4, 0, "System", 1),
            process(10, 4, "browser.exe", 100),
            process(11, 10, "browser.exe", 300),
            process(12, 11, "helper.exe", 5),
            process(13, 4, "tool.exe", 50),
        ];
        let known = processes
            .iter()
            .filter(|process| process.pid != 4)
            .map(|p| {
                let details =
                    Details { path: Some(format!(r"C:\Apps\{}", p.name)), ..Details::default() };
                ((p.pid, p.created), details)
            })
            .collect();
        (processes, known)
    }

    fn windows(pid: u32) -> Windows {
        [(pid, Vec::new())].into()
    }

    fn named<'a>(groups: &'a [Group], name: &str) -> &'a Group {
        groups.iter().find(|group| group.name == name).unwrap()
    }

    #[test]
    fn one_entry_per_program() {
        let (processes, known) = sample();
        let groups = build(&processes, &known, &windows(10), &[], "");
        assert_eq!(groups.len(), 4);
        let browser = named(&groups, "browser");
        assert_eq!((browser.section, browser.total.memory), (Section::Apps, 400 << 20));
        assert_eq!((browser.total.cpu, browser.members[0].pid), (2.0, 11), "the largest first");
        assert_eq!(named(&groups, "tool").section, Section::Background);
        assert_eq!(named(&groups, "System").section, Section::Windows);
    }

    #[test]
    fn hosts_are_named_after_their_services() {
        let processes = vec![
            process(20, 4, "svchost.exe", 1),
            process(21, 4, "svchost.exe", 1),
            process(22, 4, "svchost.exe", 1),
        ];
        let service = |pid: u32, title: &str| Service {
            pid,
            title: title.into(),
            group: "netsvcs".into(),
            ..Service::default()
        };
        let services = [service(20, "Themes"), service(21, "B"), service(21, "A")];
        let groups = build(&processes, &Known::new(), &Windows::new(), &services, "");
        assert_eq!(named(&groups, "Service Host: Themes").members[0].pid, 20);
        assert_eq!(named(&groups, "Service Host: netsvcs").services, ["A", "B"]);
        assert_eq!(named(&groups, "svchost").members[0].pid, 22);
    }

    #[test]
    fn searching_finds_names_and_ids() {
        let (processes, known) = sample();
        let find = |text: &str| {
            let groups = build(&processes, &known, &Windows::new(), &[], text);
            groups.into_iter().map(|group| group.name).collect::<Vec<_>>()
        };
        assert_eq!(find("HELP"), ["helper"]);
        assert_eq!(find("13"), ["tool"]);
    }

    #[test]
    fn trees_end_with_their_root() {
        let (processes, _) = sample();
        assert_eq!(tree(10, &processes), [12, 11, 10]);
        assert_eq!(tree(13, &processes), [13]);
        assert!(is_critical("csrss.exe") && !is_critical("tool.exe"));
    }
}
