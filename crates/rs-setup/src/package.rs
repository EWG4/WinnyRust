//! The package at the end of this file: a ZIP, its length, and a mark.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, copy},
    path::Path,
};

/// Written by `scripts/package.ps1` as well.
const MARK: &[u8; 8] = b"WINNYRS1";
const TAIL: u64 = 16;

/// Copies the package of `program` to `target`. `false` if there is none.
pub fn unpack(program: &Path, target: &Path) -> io::Result<bool> {
    let mut file = File::open(program)?;
    let whole = file.metadata()?.len();
    let Some(place) = whole.checked_sub(TAIL) else { return Ok(false) };
    let (mut length, mut mark) = ([0u8; 8], [0u8; 8]);
    file.seek(SeekFrom::Start(place))?;
    file.read_exact(&mut length)?;
    file.read_exact(&mut mark)?;
    let length = u64::from_le_bytes(length);
    let start = place.checked_sub(length).filter(|_| mark == *MARK && length > 0);
    let Some(start) = start else { return Ok(false) };
    file.seek(SeekFrom::Start(start))?;
    let copied = copy(&mut file.take(length), &mut File::create(target)?)?;
    if copied == length { Ok(true) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_comes_out_as_it_went_in() {
        let folder = std::env::temp_dir().join(format!("rs-setup-package-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (program, target) = (folder.join("program.exe"), folder.join("package.zip"));
        let write = |parts: &[&[u8]]| std::fs::write(&program, parts.concat()).unwrap();
        write(&[b"program", b"package", &7u64.to_le_bytes(), MARK]);
        assert!(unpack(&program, &target).unwrap());
        assert_eq!(std::fs::read(&target).unwrap(), b"package");
        // Without one, cut off, or with nonsense at the end.
        write(&[b"short"]);
        assert!(!unpack(&program, &target).unwrap());
        write(&[b"a program without anything behind it"]);
        assert!(!unpack(&program, &target).unwrap());
        write(&[b"x", &700u64.to_le_bytes(), MARK]);
        assert!(!unpack(&program, &target).unwrap());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
