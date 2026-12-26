//! How fast the index of names is: `names <file> <drives, or -> <query>...`. With drives they are
//! read and written to the file, with `-` the file is loaded and stays as it is.

use std::{path::Path, time::Instant};

use rs_system::names::{CatchUp, Names};

/// Searching once says little: how long it takes varies.
const TIMES: usize = 25;

fn main() -> std::io::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, roots, queries @ ..] = arguments.as_slice() else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    let file = Path::new(file);
    let mut start = Instant::now();
    let mut lap = |what: &str| {
        println!("{what:28} {:9.2} ms", start.elapsed().as_secs_f64() * 1e3);
        start = Instant::now();
    };
    let mut names = if roots == "-" {
        Names::load(file)?
    } else {
        let roots: Vec<String> = roots.chars().map(|letter| format!("{letter}:\\")).collect();
        let names = Names::build(&roots);
        lap("read the drives");
        names.save(file)?;
        names
    };
    lap(if roots == "-" { "load" } else { "save" });
    names.prepare();
    lap("prepare");
    let mut catch_up = CatchUp::begin(&mut names);
    lap("read the journals");
    catch_up.finish(&mut names);
    lap(&format!("read {} folders again", catch_up.folders));
    println!("{} names, without a journal: {:?}", names.len(), catch_up.lost);
    for query in queries {
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut hits = Vec::new();
        let mut times: Vec<f64> = (0..TIMES)
            .map(|_| {
                let start = Instant::now();
                hits = names.find(&words, None, 240, &|| false);
                start.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let (best, middle, worst) = (times[0], times[TIMES / 2], times[TIMES - 1]);
        println!("{query:14} {middle:6.2} ms ({best:.2} to {worst:.2}), {} hits", hits.len());
        hits.iter().take(3).for_each(|hit| println!("    {}", hit.path.display()));
    }
    Ok(())
}
