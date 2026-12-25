//! How long copying takes, next to what comes with Windows:
//! `copyspeed <empty folder> [megabytes of the large file] [number of small files]`

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::Instant,
};

use rs_files::ops::{self, Operation};

fn ours(items: Vec<PathBuf>, to: &Path) -> anyhow::Result<()> {
    let (sender, done) = mpsc::channel();
    let progress = std::sync::Arc::new(rs_files::transfer::Progress::new(false, to.into()));
    ops::start_watched(Operation::Copy { items, to: to.into() }, Some(progress), move |result| {
        let _ = sender.send(result.map(|_| ()));
    });
    Ok(done.recv()??)
}

fn robocopy(from: &Path, to: &Path) -> anyhow::Result<()> {
    let mut command = Command::new("robocopy.exe");
    command.arg(from).arg(to).args(["/E", "/NFL", "/NDL", "/NP"]).stdout(Stdio::null());
    command.status()?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let mut arguments = std::env::args().skip(1);
    let base = PathBuf::from(arguments.next().unwrap_or_else(|| "copyspeed".into()));
    let megabytes: usize = arguments.next().and_then(|text| text.parse().ok()).unwrap_or(1024);
    let count: usize = arguments.next().and_then(|text| text.parse().ok()).unwrap_or(2000);
    let (large, small) = (base.join("large"), base.join("small"));
    std::fs::create_dir_all(&large)?;
    std::fs::create_dir_all(&small)?;
    let mut seed = 1u64;
    let mut noise = |length: usize| -> Vec<u8> {
        std::iter::repeat_with(|| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 56) as u8
        })
        .take(length)
        .collect()
    };
    std::fs::write(large.join("one.bin"), noise(megabytes << 20))?;
    for index in 0..count {
        std::fs::write(small.join(format!("{index}.bin")), noise(16 << 10))?;
    }
    for round in 1..=3 {
        for (name, from) in [("large", &large), ("small", &small)] {
            for method in ["ours", "robocopy"] {
                let to = base.join(format!("{name}-{method}-{round}"));
                std::fs::create_dir_all(&to)?;
                let start = Instant::now();
                match method {
                    "ours" => ours(vec![from.clone()], &to)?,
                    _ => robocopy(from, &to)?,
                }
                let time = start.elapsed().as_secs_f64();
                let speed = match name {
                    "large" => format!("{:.0} MB/s", megabytes as f64 / time),
                    _ => format!("{:.0} files/s", count as f64 / time),
                };
                println!("{round} {name:6} {method:9} {time:6.2} s  {speed}");
                std::fs::remove_dir_all(&to)?;
            }
        }
    }
    std::fs::remove_dir_all(&large)?;
    std::fs::remove_dir_all(&small)?;
    Ok(())
}
