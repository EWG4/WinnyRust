//! How fast the index of names is: `names <file> <drives, or -> <words...>`

use std::{path::Path, time::Instant};

use rs_system::names::Names;

fn main() -> std::io::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, roots, words @ ..] = arguments.as_slice() else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    let file = Path::new(file);
    let start = Instant::now();
    let mut names = if roots == "-" {
        Names::load(file)?
    } else {
        let roots: Vec<String> = roots.chars().map(|letter| format!("{letter}:\\")).collect();
        Names::build(&roots)
    };
    println!("{} names in {:?}", names.len(), start.elapsed());
    let start = Instant::now();
    let (lost, new) = names.update();
    println!("caught up in {:?}, without a journal: {lost:?}, news: {new}", start.elapsed());
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    for _ in 0..2 {
        let start = Instant::now();
        let found = names.find(&words, None, 200, &|| false);
        println!("{} hits in {:?}", found.len(), start.elapsed());
        found.iter().take(6).for_each(|found| println!("  {}", found.path.display()));
    }
    let start = Instant::now();
    names.save(file)?;
    println!("saved in {:?}, {} MB", start.elapsed(), std::fs::metadata(file)?.len() >> 20);
    Ok(())
}
