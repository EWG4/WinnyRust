//! How long copying takes, next to what comes with Windows. Everybody gets the same files on the
//! same drive, in turn, and nobody finds them in memory unless `warm` is given.
//!
//! `copyspeed <empty folder> [small=5000x32] [large=1024] [tree=<folder>] [to=<folder>] [rounds=3] [warm]
//! [flush=<folder with 300 MB of something else on the same drive>]
//! [only=explorer,ours,robocopy]`

use std::{
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::Context;
use rs_files::ops::{self, Operation};
use windows::{
    Win32::{
        System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx},
        UI::Shell::{
            FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI, FOF_SILENT, FileOperation,
            IFileOperation, IShellItem, SHCreateItemFromParsingName,
        },
    },
    core::HSTRING,
};

const NO_BUFFERING: u32 = 0x2000_0000;

/// The engine behind Ctrl+C and Ctrl+V in File Explorer, without its window.
fn explorer(from: &Path, to: &Path) -> anyhow::Result<()> {
    // SAFETY: COM is initialized on this thread, and the interfaces live to the end of the block.
    unsafe {
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(
            FOF_NOCONFIRMATION | FOF_NOCONFIRMMKDIR | FOF_NOERRORUI | FOF_SILENT,
        )?;
        let from: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(from), None)?;
        let to: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(to), None)?;
        work.CopyItem(&from, &to, None, None)?;
        work.PerformOperations()?;
    }
    Ok(())
}

fn ours(from: &Path, to: &Path) -> anyhow::Result<()> {
    let (sender, done) = mpsc::channel();
    let progress = std::sync::Arc::new(rs_files::transfer::Progress::new(
        rs_files::transfer::Work::Copy,
        to.into(),
    ));
    let items = vec![from.to_path_buf()];
    ops::start_watched(Operation::Copy { items, to: to.into() }, Some(progress), move |result| {
        let _ = sender.send(result.map(|_| ()));
    });
    Ok(done.recv()??)
}

fn robocopy(from: &Path, to: &Path) -> anyhow::Result<()> {
    let to = to.join(from.file_name().context("no name")?);
    let mut command = Command::new("robocopy.exe");
    command.arg(from).arg(to).args(["/E", "/MT:16", "/NFL", "/NDL", "/NP", "/NJH", "/NJS"]);
    command.creation_flags(0x0800_0000).stdout(Stdio::null()).status()?;
    Ok(())
}

fn files(folder: &Path, list: &mut Vec<(PathBuf, u64)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let facts = entry.metadata()?;
        if facts.is_dir() {
            files(&entry.path(), list)?
        } else {
            list.push((entry.path(), facts.len()))
        }
    }
    Ok(())
}

/// Opening a file past the cache throws what is cached of it away.
fn forget(folder: &Path) -> std::io::Result<()> {
    let mut list = Vec::new();
    files(folder, &mut list)?;
    for (file, _) in list {
        std::fs::File::options().read(true).custom_flags(NO_BUFFERING).open(file)?;
    }
    Ok(())
}

/// Drives have a memory of their own as well. Reading something else fills it.
fn fill_drive_memory(folder: &str) -> std::io::Result<()> {
    use std::io::Read;
    let mut list = Vec::new();
    files(Path::new(folder), &mut list)?;
    let mut room = vec![0u8; (4 << 20) + 4096];
    let start = room.as_ptr().align_offset(4096);
    let room = &mut room[start..start + (4 << 20)];
    let mut left = 300u64 << 20;
    for (file, size) in list {
        let mut file = std::fs::File::options().read(true).custom_flags(NO_BUFFERING).open(file)?;
        while file.read(room).is_ok_and(|length| length > 0) {}
        left = left.saturating_sub(size);
        if left == 0 {
            break;
        }
    }
    Ok(())
}

/// Until the last byte is on the drive.
fn settle(folder: &Path) -> std::io::Result<()> {
    let mut list = Vec::new();
    files(folder, &mut list)?;
    std::thread::scope(|scope| {
        for part in list.chunks(list.len().div_ceil(8).max(1)) {
            scope.spawn(move || {
                for (file, _) in part {
                    let _ =
                        std::fs::File::options().write(true).open(file).and_then(|f| f.sync_all());
                }
            });
        }
    });
    Ok(())
}

fn same(from: &Path, to: &Path) -> anyhow::Result<()> {
    let (mut a, mut b) = (Vec::new(), Vec::new());
    files(from, &mut a)?;
    files(to, &mut b)?;
    let sum =
        |list: &[(PathBuf, u64)]| (list.len(), list.iter().map(|(_, size)| size).sum::<u64>());
    anyhow::ensure!(sum(&a) == sum(&b), "not the same: {:?} {:?}", sum(&a), sum(&b));
    Ok(())
}

fn main() -> anyhow::Result<()> {
    // SAFETY: COM for this thread, until the program ends.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        arguments
            .iter()
            .find_map(|text| text.strip_prefix(name)?.strip_prefix('=').map(String::from))
    };
    let base = PathBuf::from(arguments.first().context("which folder?")?.replace('/', "\\"));
    let to = value("to").map_or_else(|| base.clone(), PathBuf::from);
    let rounds: u32 = value("rounds").and_then(|text| text.parse().ok()).unwrap_or(3);
    let warm = arguments.iter().any(|text| text == "warm");
    let methods = value("only").unwrap_or_else(|| "explorer,ours,robocopy".into());
    let mut seed = 1u64;
    let mut noise = |length: usize| -> Vec<u8> {
        let mut bytes = Vec::with_capacity(length + 8);
        while bytes.len() < length {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            bytes.extend(seed.to_le_bytes());
        }
        bytes.truncate(length);
        bytes
    };
    let mut sets: Vec<(&str, PathBuf, bool)> = Vec::new();
    if let Some((count, size)) = value("small").as_deref().and_then(|text| text.split_once('x')) {
        let (count, size): (usize, usize) = (count.parse()?, size.parse()?);
        let folder = base.join("small");
        for index in 0..count {
            let folder = folder.join(format!("part {:02}", index / 250));
            if index % 250 == 0 {
                std::fs::create_dir_all(&folder)?;
            }
            // From half to one and a half times the size, as real files differ.
            let length = (size << 10) / 2 + (size << 10) * (index * 7919 % 101) / 100;
            std::fs::write(folder.join(format!("{index}.bin")), noise(length))?;
        }
        sets.push(("small", folder, true));
    }
    if let Some(megabytes) = value("large").and_then(|text| text.parse::<usize>().ok()) {
        let folder = base.join("large");
        std::fs::create_dir_all(&folder)?;
        let mut out = std::fs::File::create(folder.join("one.bin"))?;
        for _ in 0..megabytes.div_ceil(16) {
            std::io::Write::write_all(&mut out, &noise(16 << 20))?;
        }
        sets.push(("large", folder, true));
    }
    if let Some(folder) = value("tree") {
        sets.push(("tree", folder.into(), false));
    }
    for (_, folder, _) in &sets {
        settle(folder)?;
    }
    for (name, from, made) in &sets {
        let mut list = Vec::new();
        files(from, &mut list)?;
        let (count, bytes) = (list.len(), list.iter().map(|(_, size)| size).sum::<u64>());
        println!("{name}: {count} files, {} MB", bytes >> 20);
        let mut times: Vec<(String, Vec<f64>, Vec<f64>)> = Vec::new();
        for round in 0..rounds {
            let mut order: Vec<&str> = methods.split(',').collect();
            let length = order.len();
            order.rotate_left(round as usize % length);
            for method in order {
                let target = to.join(format!("copy-{name}-{method}-{round}"));
                std::fs::create_dir_all(&target)?;
                if !warm {
                    forget(from)?;
                    if let Some(folder) = value("flush") {
                        fill_drive_memory(&folder)?;
                    }
                }
                std::thread::sleep(Duration::from_millis(300));
                let start = Instant::now();
                match method {
                    "ours" => ours(from, &target)?,
                    "explorer" => explorer(from, &target)?,
                    _ => robocopy(from, &target)?,
                }
                let done = start.elapsed().as_secs_f64();
                settle(&target)?;
                let safe = start.elapsed().as_secs_f64();
                same(from, &target.join(from.file_name().context("no name")?))?;
                std::fs::remove_dir_all(&target)?;
                match times.iter_mut().find(|(known, ..)| known == method) {
                    Some((_, a, b)) => {
                        a.push(done);
                        b.push(safe);
                    }
                    None => times.push((method.into(), vec![done], vec![safe])),
                }
            }
        }
        for (method, mut done, mut safe) in times {
            done.sort_by(f64::total_cmp);
            safe.sort_by(f64::total_cmp);
            let (middle, best, worst) = (done[done.len() / 2], done[0], done[done.len() - 1]);
            println!(
                "  {method:9} {middle:7.2} s ({best:.2}-{worst:.2})  {:7.0} files/s {:6.0} MB/s   on the drive after {:.2} s",
                count as f64 / middle,
                bytes as f64 / middle / 1048576.0,
                safe[safe.len() / 2]
            );
        }
        if *made {
            std::fs::remove_dir_all(from)?;
        }
    }
    Ok(())
}
