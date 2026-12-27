//! Gives the program its icon, without a resource compiler: the linker reads `.res` files, and
//! they are only headers in front of the pictures.

use std::{env, fs, path::Path};

const ICON: u16 = 3;
const ICON_GROUP: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let Ok(folder) = env::var("OUT_DIR") else { return };
    let file = Path::new(&folder).join("icon.res");
    let written = fs::read("icon.ico").map(|icon| resources(&icon));
    match written.and_then(|bytes| fs::write(&file, bytes)) {
        Ok(()) => println!("cargo:rustc-link-arg-bins={}", file.display()),
        Err(error) => println!("cargo:warning=no icon: {error}"),
    }
}

fn resources(icon: &[u8]) -> Vec<u8> {
    let short = |at: usize| u16::from_le_bytes([icon[at], icon[at + 1]]);
    let long = |at: usize| u32::from(short(at)) | u32::from(short(at + 2)) << 16;
    let mut out = Vec::new();
    // Every file begins with an empty one.
    add(&mut out, 0, 0, &[]);
    let count = short(4);
    let mut group = icon[..6].to_vec();
    for index in 0..count {
        let entry = 6 + 16 * usize::from(index);
        let (size, place) = (long(entry + 8) as usize, long(entry + 12) as usize);
        add(&mut out, ICON, index + 1, &icon[place..place + size]);
        // The same as in the file, with a number instead of a place.
        group.extend(&icon[entry..entry + 12]);
        group.extend((index + 1).to_le_bytes());
    }
    add(&mut out, ICON_GROUP, 1, &group);
    out
}

fn add(out: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    const ENGLISH: u16 = 0x409;
    let memory: u16 = if kind == 0 { 0 } else { 0x1010 };
    let language = if kind == 0 { 0 } else { ENGLISH };
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for number in [0xffff, kind, 0xffff, name, 0, 0, memory, language, 0, 0, 0, 0] {
        out.extend(number.to_le_bytes());
    }
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}
