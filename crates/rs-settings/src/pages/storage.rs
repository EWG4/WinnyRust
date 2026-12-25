use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use windows::{
    Win32::{
        Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
            SetVolumeLabelW,
        },
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
            FOLDERID_Pictures, FOLDERID_Videos, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI,
            SHERB_NOSOUND, SHEmptyRecycleBinW, SHQUERYRBINFO, SHQueryRecycleBinW,
            SHSetKnownFolderPath,
        },
    },
    core::{GUID, HSTRING, PCWSTR},
};

use super::{Flag, Hive, number_choice, size_text, system::open_folder};
use crate::{
    admin::{self, Task},
    model::{After, Page, Row},
    sys, wmi,
};

const POLICY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy";
const FIXED: u32 = 3;
const REMOVABLE: u32 = 2;

struct Drive {
    /// `C:\`
    root: String,
    label: String,
    system: String,
    free: u64,
    total: u64,
    removable: bool,
}

fn drives() -> Vec<Drive> {
    // SAFETY: no pointers are passed.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|letter| mask & (1 << letter) != 0)
        .filter_map(|letter| {
            let root = format!("{}:\\", char::from(b'A' + letter));
            let path = HSTRING::from(&root);
            let (mut free, mut total) = (0, 0);
            let (mut label, mut system) = ([0u16; 64], [0u16; 32]);
            // SAFETY: strings, numbers and buffers outlive the calls.
            let kind = unsafe {
                let kind = GetDriveTypeW(&path);
                if kind != FIXED && kind != REMOVABLE {
                    return None;
                }
                GetDiskFreeSpaceExW(&path, None, Some(&mut total), Some(&mut free)).ok()?;
                let names = (Some(&mut label[..]), Some(&mut system[..]));
                let _ = GetVolumeInformationW(&path, names.0, None, None, None, names.1);
                kind
            };
            let text = |buffer: &[u16]| {
                let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
                String::from_utf16_lossy(&buffer[..end])
            };
            let (label, system) = (text(&label), text(&system));
            Some(Drive { root, label, system, free, total, removable: kind == REMOVABLE })
        })
        .collect()
}

/// `C:\` and so on.
pub fn roots() -> Vec<String> {
    drives().into_iter().map(|drive| drive.root).collect()
}

/// Adds up a folder, but not for longer than `time`. The second part tells whether it is all.
fn measure(folder: &Path, time: Duration) -> (u64, bool) {
    let started = Instant::now();
    let mut folders = vec![folder.to_owned()];
    let mut size = 0;
    while let Some(folder) = folders.pop() {
        if started.elapsed() > time {
            return (size, false);
        }
        let Ok(items) = std::fs::read_dir(folder) else { continue };
        for item in items.flatten() {
            // Links are not followed.
            match item.metadata() {
                Ok(facts) if facts.is_dir() => folders.push(item.path()),
                Ok(facts) => size += facts.len(),
                Err(_) => {}
            }
        }
    }
    (size, true)
}

fn measured(folder: &Path, time: Duration) -> String {
    let (size, all) = measure(folder, time);
    if all { size_text(size) } else { format!("More than {}", size_text(size)) }
}

const FOLDERS: [(&str, char, GUID); 6] = [
    ("Desktop", '\u{E8FC}', FOLDERID_Desktop),
    ("Documents", '\u{E8A5}', FOLDERID_Documents),
    ("Downloads", '\u{E896}', FOLDERID_Downloads),
    ("Music", '\u{E8D6}', FOLDERID_Music),
    ("Pictures", '\u{E8B9}', FOLDERID_Pictures),
    ("Videos", '\u{E714}', FOLDERID_Videos),
];

pub fn rows() -> Vec<Row> {
    let mut rows: Vec<Row> = drives()
        .into_iter()
        .map(|drive| {
            let name = if drive.label.is_empty() { "Drive".to_owned() } else { drive.label };
            let used = drive.total.saturating_sub(drive.free);
            let free = format!("{} free of {}", size_text(drive.free), size_text(drive.total));
            Row::new(
                if drive.removable { '\u{E88E}' } else { '\u{EDA2}' },
                format!("{name} ({})", drive.root.trim_end_matches('\\')),
            )
            .about(free)
            .meter(used as f32 / drive.total.max(1) as f32)
        })
        .collect();
    if let Some(first) = rows.first_mut() {
        first.group = Some("Drives");
    }
    for (index, (name, glyph, id)) in FOLDERS.into_iter().enumerate() {
        let Some(path) = sys::known_folder(&id) else { continue };
        let own = path.clone();
        let mut row = Row::new(glyph, name)
            .about(format!(
                "{}  ·  {}",
                measured(&path, Duration::from_millis(250)),
                path.display()
            ))
            .button("Open", move || open_folder(&own));
        if index == 0 {
            row = row.group("Your folders");
        }
        rows.push(row);
    }
    rows.push(
        Row::new('\u{E74D}', "Temporary files")
            .group("Management")
            .about("See what can go, and delete it")
            .go(Page::Cleanup),
    );
    rows.push(
        Row::new('\u{EDA2}', "Storage Sense").about("Cleans up by itself").go(Page::StorageSense),
    );
    rows.push(Row::new('\u{E74C}', "Installed apps").go(Page::Installed));
    rows.push(Row::new('\u{E8B7}', "Where new content is saved").go(Page::SaveLocations));
    rows.push(Row::new('\u{EDA2}', "Disks & volumes").go(Page::Disks));
    rows.push(
        Row::new('\u{EDA2}', "Storage Spaces").open("control.exe", "/name Microsoft.StorageSpaces"),
    );
    rows.push(
        Row::new('\u{E9F5}', "Drive optimization")
            .about("Defragment and TRIM")
            .open("dfrgui.exe", ""),
    );
    rows.push(Row::new('\u{E753}', "Backup").go(Page::Backup));
    rows
}

pub fn sense_rows() -> Vec<Row> {
    let days: [(u32, &str); 5] =
        [(0, "Never"), (1, "1 day"), (14, "14 days"), (30, "30 days"), (60, "60 days")];
    vec![
        Flag::user(POLICY, "01").row(
            Row::new('\u{EDA2}', "Storage Sense")
                .about("Windows deletes what nobody needs any more"),
        ),
        Flag::user(POLICY, "04")
            .on_by_default()
            .row(Row::new('\u{E74D}', "Temporary files of the system and of apps")),
        number_choice(
            Row::new('\u{E787}', "Run Storage Sense").group("When"),
            Hive::User,
            POLICY,
            "2048",
            &[(0, "When space gets low"), (1, "Every day"), (7, "Every week"), (30, "Every month")],
            0,
        ),
        number_choice(
            Row::new('\u{E74D}', "Empty the Recycle Bin")
                .about("Of what has been in it for")
                .group("What"),
            Hive::User,
            POLICY,
            "256",
            &days,
            30,
        ),
        number_choice(
            Row::new('\u{E896}', "Clean up Downloads").about("Of what nobody has opened for"),
            Hive::User,
            POLICY,
            "512",
            &days,
            0,
        ),
        Row::new('\u{E74D}', "Clean up now").group("Now").go(Page::Cleanup),
    ]
}

/// Something that can be deleted without losing anything.
struct Junk {
    name: &'static str,
    about: &'static str,
    folder: PathBuf,
    /// Only files that start like this.
    prefix: &'static str,
    /// Belongs to the system.
    admin: bool,
}

fn junk() -> Vec<Junk> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default());
    let entry = |name, about, folder, prefix, admin| Junk { name, about, folder, prefix, admin };
    let all = vec![
        entry("Temporary files", "Left behind by programs", std::env::temp_dir(), "", false),
        entry(
            "Previews of pictures",
            "Windows makes them again when they are needed",
            local.join(r"Microsoft\Windows\Explorer"),
            "thumbcache_",
            false,
        ),
        entry(
            "Shader cache",
            "Games may take longer to load once",
            local.join("D3DSCache"),
            "",
            false,
        ),
        entry("Crash reports", "Of programs", local.join("CrashDumps"), "", false),
        entry(
            "Error reports",
            "Waiting to be sent",
            local.join(r"Microsoft\Windows\WER"),
            "",
            false,
        ),
        entry("Temporary files of Windows", "", windows.join("Temp"), "", true),
        entry(
            "Downloaded updates",
            "Already installed, or fetched again",
            windows.join(r"SoftwareDistribution\Download"),
            "",
            true,
        ),
    ];
    // A folder that is missing in the environment would mean the current one.
    all.into_iter().filter(|junk| junk.folder.is_absolute() && junk.folder.is_dir()).collect()
}

/// Deletes what is in a folder. What somebody still uses stays.
fn clean(folder: &Path, prefix: &str) -> u64 {
    let Ok(items) = std::fs::read_dir(folder) else { return 0 };
    let mut freed = 0;
    for item in items.flatten() {
        if !item.file_name().to_string_lossy().to_lowercase().starts_with(prefix) {
            continue;
        }
        let Ok(facts) = item.metadata() else { continue };
        let path = item.path();
        if facts.is_dir() {
            freed += clean(&path, "");
            let _ = std::fs::remove_dir(&path);
        } else if facts.is_symlink() {
            // Leads somewhere else, which is not ours to clean.
        } else if std::fs::remove_file(&path).is_ok() {
            freed += facts.len();
        }
    }
    freed
}

fn bin() -> (u64, u64) {
    let mut info =
        SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: the structure tells its size. No path means all drives.
    if unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.is_err() {
        return (0, 0);
    }
    (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64)
}

pub fn cleanup_rows() -> Vec<Row> {
    let mut rows = Vec::new();
    for junk in junk() {
        let folder = junk.folder.clone();
        let size = if junk.prefix.is_empty() {
            measured(&folder, Duration::from_millis(400))
        } else {
            let files = std::fs::read_dir(&folder).into_iter().flatten().flatten();
            let ours = files.filter(|file| {
                file.file_name().to_string_lossy().to_lowercase().starts_with(junk.prefix)
            });
            size_text(ours.filter_map(|file| Some(file.metadata().ok()?.len())).sum())
        };
        let about = [size.as_str(), junk.about].into_iter().filter(|text| !text.is_empty());
        let row = Row::new('\u{E74D}', junk.name).about(about.collect::<Vec<_>>().join("  ·  "));
        let (prefix, admin) = (junk.prefix, junk.admin);
        let row = if admin { row.admin() } else { row };
        rows.push(row.confirm(
            "Delete",
            &format!("Delete: {}?", junk.name),
            "They do not go to the Recycle Bin. Files that are in use stay.",
            move || {
                if admin {
                    let path = folder.display().to_string();
                    admin::ask(&[Task::Clean(path)])?;
                    return Ok(After::Tell("Done".into()));
                }
                Ok(After::Tell(format!("{} are free again", size_text(clean(&folder, prefix)))))
            },
        ));
    }
    if let Some(first) = rows.first_mut() {
        first.group = Some("Can go");
    }
    let (size, count) = bin();
    let row = Row::new('\u{E74D}', "Recycle Bin")
        .group("Look first")
        .about(format!("{count} things, {}", size_text(size)));
    rows.push(row.confirm(
        "Empty",
        "Empty the Recycle Bin?",
        "Everything in it is gone for good.",
        || {
            let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
            // SAFETY: no path means all drives.
            unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), flags)? };
            Ok(After::Reload)
        },
    ));
    rows.push(
        Row::new('\u{E90F}', "Disk Cleanup of Windows")
            .about("Also old versions of Windows")
            .open("cleanmgr.exe", ""),
    );
    rows
}

/// Used by the copy of this program with administrator rights. Only for places from the list.
pub fn clean_as_admin(folder: &str) -> Result<()> {
    if !junk().iter().any(|junk| junk.admin && junk.folder == Path::new(folder)) {
        bail!("{folder} is not a place to clean");
    }
    let freed = clean(Path::new(folder), "");
    tracing::info!(folder, freed, "cleaned");
    Ok(())
}

pub fn location_rows() -> Vec<Row> {
    let mut rows: Vec<Row> = FOLDERS
        .into_iter()
        .filter_map(|(name, glyph, id)| {
            let path = sys::known_folder(&id)?;
            Some(Row::new(glyph, name).about(path.display().to_string()).button(
                "Change",
                move || {
                    let title = format!("New place for {name}");
                    let Some(folder) = sys::choose(&title, None)? else { return Ok(After::Stay) };
                    // A whole drive would mix with everything else on it.
                    if Path::new(&folder).parent().is_none() {
                        bail!("Choose or make a folder on the drive, not the drive itself");
                    }
                    // SAFETY: the id and the string outlive the call.
                    unsafe { SHSetKnownFolderPath(&id, 0, None, &HSTRING::from(folder))? };
                    Ok(After::Tell(
                        "New files go there. The old ones stayed where they were".into(),
                    ))
                },
            ))
        })
        .collect();
    if let Some(first) = rows.first_mut() {
        first.group = Some("New files go to");
    }
    if rows.is_empty() {
        rows.push(Row::new('\u{E8B7}', "Windows does not tell where they are"));
    }
    rows
}

pub fn disk_rows() -> Vec<Row> {
    let disks = wmi::list(
        r"ROOT\Microsoft\Windows\Storage",
        "MSFT_PhysicalDisk",
        &["FriendlyName", "MediaType", "BusType", "Size", "HealthStatus", "DeviceId"],
        "",
    );
    let mut rows: Vec<Row> = disks
        .iter()
        .map(|disk| {
            let kind = match disk["MediaType"].as_str() {
                "3" => "Hard disk",
                "4" => "Solid state drive",
                _ => "Drive",
            };
            let bus = match disk["BusType"].as_str() {
                "7" => "USB",
                "11" => "SATA",
                "17" => "NVMe",
                _ => "",
            };
            let health = match disk["HealthStatus"].as_str() {
                "0" => "Healthy",
                "1" => "Warning",
                "2" => "Failing",
                _ => "Unknown",
            };
            let size = size_text(disk["Size"].parse().unwrap_or(0));
            Row::new('\u{EDA2}', disk["FriendlyName"].trim())
                .about(
                    [kind, bus, &size]
                        .into_iter()
                        .filter(|t| !t.is_empty())
                        .collect::<Vec<_>>()
                        .join("  ·  "),
                )
                .text(health)
        })
        .collect();
    if let Some(first) = rows.first_mut() {
        first.group = Some("Disks");
    }
    for (index, drive) in drives().into_iter().enumerate() {
        let root = drive.root.clone();
        let title = format!(
            "{} ({})",
            if drive.label.is_empty() { "No name" } else { &drive.label },
            root.trim_end_matches('\\')
        );
        let mut row = Row::new('\u{EDA2}', title)
            .about(format!("{}, {}", drive.system, size_text(drive.total)))
            .ask("Rename", "Name of the drive", "Name", move |name| {
                // SAFETY: the strings outlive the call.
                let done =
                    unsafe { SetVolumeLabelW(&HSTRING::from(&root), &HSTRING::from(name.trim())) };
                if done.is_err() {
                    // The drive of Windows belongs to the administrator.
                    let letter = root.trim_end_matches('\\');
                    admin::ask(&[Task::run(&["label.exe", letter, name.trim()])])?;
                }
                Ok(After::Reload)
            });
        if index == 0 {
            row = row.group("Volumes");
        }
        rows.push(row);
    }
    rows.push(
        Row::new('\u{EDA2}', "Disk Management")
            .group("More")
            .about("Create, resize, format, change letters, virtual disks")
            .open("diskmgmt.msc", ""),
    );
    rows.push(Row::new('\u{E8D7}', "Device encryption").go(Page::Encryption));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_starts_right_is_cleaned() {
        let folder = std::env::temp_dir().join(format!("rs-clean-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("thumbcache_dir")).unwrap();
        for name in ["thumbcache_1.db", "keep.db", r"thumbcache_dir\x"] {
            std::fs::write(folder.join(name), "12345").unwrap();
        }
        assert_eq!(measure(&folder, Duration::from_secs(5)), (15, true));
        assert_eq!(clean(&folder, "thumbcache_"), 10);
        assert!(folder.join("keep.db").exists() && !folder.join("thumbcache_dir").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_administrator_cleans_only_known_places() {
        assert!(clean_as_admin(r"C:\Users").is_err());
        assert!(clean_as_admin("").is_err());
    }
}
