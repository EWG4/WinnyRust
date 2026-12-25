//! The text of Word, Excel, PowerPoint and OpenDocument files, read without any other program.
//! They are zip archives with XML in them.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

/// Nobody reads more than this in a preview, and a broken file must not fill the memory.
const LARGEST: usize = 4 << 20;
/// The list of contents is at the end of the file, after a comment of at most 64 KB.
const TAIL: u64 = 66_000;
const MOST_SLIDES: usize = 60;

/// At least the first `enough` bytes, if there are that many.
pub fn text(path: &Path, enough: usize) -> Option<String> {
    let kind = path.extension()?.to_str()?.to_lowercase();
    let mut archive = Archive::open(path)?;
    let mut out = String::new();
    match kind.as_str() {
        "docx" | "docm" | "dotx" => paragraphs(&archive.read("word/document.xml")?, &mut out),
        "pptx" | "pptm" | "ppsx" => {
            for number in 1..=MOST_SLIDES {
                let Some(slide) = archive.read(&format!("ppt/slides/slide{number}.xml")) else {
                    break;
                };
                if !out.is_empty() {
                    out.push('\n');
                }
                paragraphs(&slide, &mut out);
                if out.len() >= enough {
                    break;
                }
            }
        }
        "xlsx" | "xlsm" => {
            let shared = archive.read("xl/sharedStrings.xml").map(|xml| strings(&xml));
            let sheet = archive.first("xl/worksheets/sheet")?;
            cells(&archive.read(&sheet)?, &shared.unwrap_or_default(), enough, &mut out);
        }
        "odt" | "ods" | "odp" => paragraphs(&archive.read("content.xml")?, &mut out),
        _ => return None,
    }
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_owned())
}

struct Entry {
    name: String,
    packed: bool,
    size: usize,
    at: u64,
}

struct Archive {
    file: File,
    entries: Vec<Entry>,
}

fn number(bytes: &[u8], at: usize, length: usize) -> Option<usize> {
    let bytes = bytes.get(at..at + length)?;
    Some(bytes.iter().rev().fold(0, |sum, byte| sum << 8 | usize::from(*byte)))
}

impl Archive {
    fn open(path: &Path) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let length = file.metadata().ok()?.len();
        let start = length.saturating_sub(TAIL);
        let mut tail = Vec::new();
        file.seek(SeekFrom::Start(start)).ok()?;
        file.by_ref().take(TAIL).read_to_end(&mut tail).ok()?;
        let end = tail.windows(4).rposition(|four| four == b"PK\x05\x06")?;
        let (size, at) = (number(&tail, end + 12, 4)?, number(&tail, end + 16, 4)?);
        file.seek(SeekFrom::Start(at as u64)).ok()?;
        let mut list = Vec::new();
        file.by_ref().take(size.min(LARGEST) as u64).read_to_end(&mut list).ok()?;
        let mut entries = Vec::new();
        let mut at = 0;
        while list.get(at..at + 4) == Some(b"PK\x01\x02") {
            let name = number(&list, at + 28, 2)?;
            entries.push(Entry {
                name: String::from_utf8_lossy(list.get(at + 46..at + 46 + name)?).into_owned(),
                packed: match number(&list, at + 10, 2)? {
                    0 => false,
                    8 => true,
                    _ => return None,
                },
                size: number(&list, at + 20, 4)?,
                at: number(&list, at + 42, 4)? as u64,
            });
            at += 46 + name + number(&list, at + 30, 2)? + number(&list, at + 32, 2)?;
        }
        Some(Self { file, entries })
    }

    fn read(&mut self, name: &str) -> Option<String> {
        let entry = self.entries.iter().find(|entry| entry.name == name)?;
        let mut head = [0; 30];
        self.file.seek(SeekFrom::Start(entry.at)).ok()?;
        self.file.read_exact(&mut head).ok()?;
        // The name and what else is there can be longer here than in the list.
        let skip = number(&head, 26, 2)? + number(&head, 28, 2)?;
        self.file.seek(SeekFrom::Current(skip as i64)).ok()?;
        let mut bytes = Vec::new();
        self.file.by_ref().take(entry.size.min(LARGEST) as u64).read_to_end(&mut bytes).ok()?;
        let bytes = if entry.packed { inflate(&bytes) } else { bytes };
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// `sheet1.xml` before `sheet2.xml` and `sheet10.xml`.
    fn first(&self, beginning: &str) -> Option<String> {
        let names = self.entries.iter().map(|entry| &entry.name);
        let names = names.filter(|name| name.starts_with(beginning) && name.ends_with(".xml"));
        names.min_by_key(|name| (name.len(), name.as_str())).cloned()
    }
}

// Unpacking.

struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<usize> {
        let bit = self.bytes.get(self.at / 8)? >> (self.at % 8) & 1;
        self.at += 1;
        Some(bit.into())
    }

    fn take(&mut self, count: u32) -> Option<usize> {
        (0..count).try_fold(0, |sum, index| Some(sum | self.bit()? << index))
    }
}

/// How many codes there are of each length, and what they stand for, shortest first.
struct Codes {
    counts: [usize; 16],
    symbols: Vec<usize>,
}

impl Codes {
    fn new(lengths: &[usize]) -> Self {
        let mut counts = [0; 16];
        lengths.iter().for_each(|length| counts[*length] += 1);
        counts[0] = 0;
        let mut symbols: Vec<usize> = (0..lengths.len()).filter(|at| lengths[*at] > 0).collect();
        symbols.sort_by_key(|symbol| (lengths[*symbol], *symbol));
        Self { counts, symbols }
    }

    fn next(&self, bits: &mut Bits<'_>) -> Option<usize> {
        let (mut code, mut first, mut index) = (0, 0, 0);
        for count in &self.counts[1..] {
            code |= bits.bit()?;
            if code < first + count {
                return self.symbols.get(index + code - first).copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

/// "Deflate", RFC 1951. Gives what it got before an error or the limit.
fn inflate(bytes: &[u8]) -> Vec<u8> {
    let mut bits = Bits { bytes, at: 0 };
    let mut out = Vec::new();
    while let Some(last) = bits.bit() {
        if block(&mut bits, &mut out).is_none() || last == 1 {
            break;
        }
    }
    out
}

fn block(bits: &mut Bits<'_>, out: &mut Vec<u8>) -> Option<()> {
    let (literals, distances) = match bits.take(2)? {
        0 => {
            let at = bits.at.div_ceil(8);
            let length = number(bits.bytes, at, 2)?;
            out.extend(bits.bytes.get(at + 4..at + 4 + length)?);
            bits.at = (at + 4 + length) * 8;
            return (out.len() < LARGEST).then_some(());
        }
        1 => {
            let mut lengths = vec![8; 144];
            lengths.extend([9; 112]);
            lengths.extend([7; 24]);
            lengths.extend([8; 8]);
            (Codes::new(&lengths), Codes::new(&[5; 30]))
        }
        2 => dictionary(bits)?,
        _ => return None,
    };
    loop {
        match literals.next(bits)? {
            literal @ 0..=255 => out.push(literal as u8),
            256 => return Some(()),
            long => {
                let (base, extra) = match long - 257 {
                    code @ 0..=7 => (code + 3, 0),
                    28 => (258, 0),
                    code @ 8..=27 => {
                        let extra = code / 4 - 1;
                        (((4 + code % 4) << extra) + 3, extra as u32)
                    }
                    _ => return None,
                };
                let length = base + bits.take(extra)?;
                let (base, extra) = match distances.next(bits)? {
                    code @ 0..=3 => (code + 1, 0),
                    code @ 4..=29 => {
                        let extra = code / 2 - 1;
                        (((2 + code % 2) << extra) + 1, extra as u32)
                    }
                    _ => return None,
                };
                let from = out.len().checked_sub(base + bits.take(extra)?)?;
                // It may repeat what it is just writing.
                for at in from..from + length {
                    out.push(out[at]);
                }
            }
        }
        if out.len() >= LARGEST {
            return None;
        }
    }
}

fn dictionary(bits: &mut Bits<'_>) -> Option<(Codes, Codes)> {
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let (literals, distances) = (bits.take(5)? + 257, bits.take(5)? + 1);
    let count = bits.take(4)? + 4;
    let mut lengths = [0; 19];
    for place in &ORDER[..count] {
        lengths[*place] = bits.take(3)?;
    }
    let codes = Codes::new(&lengths);
    let mut lengths = Vec::new();
    while lengths.len() < literals + distances {
        let (length, times) = match codes.next(bits)? {
            16 => (*lengths.last()?, 3 + bits.take(2)?),
            17 => (0, 3 + bits.take(3)?),
            18 => (0, 11 + bits.take(7)?),
            length => (length, 1),
        };
        lengths.extend(std::iter::repeat_n(length, times));
    }
    let (first, second) = lengths.split_at(literals);
    Some((Codes::new(first), Codes::new(second.get(..distances)?)))
}

// XML, as far as it is needed.

enum Part<'a> {
    /// The name without what is before the colon, and everything after it.
    Open(&'a str, &'a str),
    Close(&'a str),
    Text(&'a str),
}

fn parts(xml: &str) -> impl Iterator<Item = Part<'_>> {
    let mut rest = xml;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let Some(inside) = rest.strip_prefix('<') else {
            let end = rest.find('<').unwrap_or(rest.len());
            let (text, after) = rest.split_at(end);
            rest = after;
            return Some(Part::Text(text));
        };
        let end = inside.find('>').unwrap_or(inside.len());
        let tag = &inside[..end];
        rest = inside.get(end + 1..).unwrap_or("");
        let name = |tag: &'_ str| -> (usize, usize) {
            let end = tag.find([' ', '/', '\n', '\r', '\t']).unwrap_or(tag.len());
            (tag[..end].find(':').map_or(0, |colon| colon + 1), end)
        };
        Some(match tag.strip_prefix('/') {
            Some(tag) => {
                let (from, to) = name(tag);
                Part::Close(&tag[from..to])
            }
            None => {
                let (from, to) = name(tag);
                Part::Open(&tag[from..to], &tag[to..])
            }
        })
    })
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    tag[at..].split('"').next()
}

/// Text with its signs instead of `&amp;` and the like.
fn plain(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';').filter(|end| *end < 12) else { break };
        let sign = match &rest[1..end] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            code => {
                let code = code.strip_prefix('#');
                code.and_then(|code| match code.strip_prefix('x') {
                    Some(digits) => u32::from_str_radix(digits, 16).ok(),
                    None => code.parse().ok(),
                })
                .and_then(char::from_u32)
            }
        };
        out.extend(sign);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
}

/// Word and PowerPoint keep text in `t` inside of `p`, OpenDocument right in `p` and `h`.
fn paragraphs(xml: &str, out: &mut String) {
    let (mut inside, mut open_document) = (0usize, false);
    for part in parts(xml) {
        match part {
            Part::Open("document-content", _) => open_document = true,
            Part::Open("t", rest) if !rest.ends_with('/') => inside += 1,
            Part::Close("t") => inside = inside.saturating_sub(1),
            Part::Open("p" | "h", rest) if open_document && !rest.ends_with('/') => inside += 1,
            Part::Close("p" | "h") => {
                if open_document {
                    inside = inside.saturating_sub(1);
                }
                out.push('\n');
            }
            Part::Open("tab", _) => out.push('\t'),
            Part::Open("br" | "line-break", _) => out.push('\n'),
            Part::Open("s", _) if open_document => out.push(' '),
            Part::Text(text) if inside > 0 => plain(text, out),
            _ => {}
        }
    }
}

/// Texts that the cells of a workbook refer to by number.
fn strings(xml: &str) -> Vec<String> {
    let mut all = Vec::new();
    let (mut inside, mut sound) = (false, false);
    for part in parts(xml) {
        match part {
            Part::Open("si", rest) => {
                all.push(String::new());
                inside = !rest.ends_with('/') && inside;
            }
            Part::Open("t", rest) => inside = !rest.ends_with('/') && !sound,
            Part::Close("t") => inside = false,
            // How something is pronounced, in Japanese.
            Part::Open("rPh", _) => sound = true,
            Part::Close("rPh") => sound = false,
            Part::Text(text) if inside => {
                if let Some(last) = all.last_mut() {
                    plain(text, last);
                }
            }
            _ => {}
        }
    }
    all
}

/// One line per row, with tabs between the cells.
fn cells(xml: &str, shared: &[String], enough: usize, out: &mut String) {
    let (mut refers, mut inside, mut filled) = (false, false, false);
    for part in parts(xml) {
        match part {
            Part::Open("c", rest) => {
                refers = attribute(rest, "t") == Some("s");
                if filled {
                    out.push('\t');
                }
                filled = true;
            }
            Part::Open("v" | "t", rest) => inside = !rest.ends_with('/'),
            Part::Close("v" | "t") => inside = false,
            Part::Close("row") => {
                out.push('\n');
                filled = false;
                if out.len() >= enough {
                    return;
                }
            }
            Part::Text(text) if inside => {
                let known = refers.then(|| shared.get(text.trim().parse::<usize>().ok()?));
                match known.flatten() {
                    Some(text) => out.push_str(text),
                    None if refers => {}
                    None => plain(text, out),
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_bytes_come_back() {
        // Made with zlib: fixed codes with a repetition, and nothing but stored bytes.
        assert_eq!(inflate(&[0x4b, 0x4c, 0x4a, 0x4e, 0x04, 0x23, 0]), b"abcabcabc");
        assert_eq!(inflate(&[1, 2, 0, 0xfd, 0xff, b'h', b'i']), b"hi");
        // With codes of its own.
        let squares: Vec<String> = (0..60).map(|n: u32| (n * n).to_string()).collect();
        let fox = "the quick brown fox";
        let text = format!("{} {fox} jumps over the lazy dog, {fox}", squares.join(" "));
        let packed = [
            109, 142, 201, 97, 67, 49, 8, 68, 91, 153, 2, 124, 16, 8, 33, 81, 142, 237, 56, 241,
            254, 189, 196, 91, 170, 207, 224, 179, 79, 72, 240, 24, 94, 129, 192, 16, 16, 135, 54,
            84, 135, 5, 220, 48, 4, 82, 10, 68, 89, 205, 56, 37, 17, 68, 200, 104, 99, 29, 129,
            170, 70, 158, 219, 228, 204, 88, 135, 161, 105, 160, 117, 135, 147, 115, 214, 206, 127,
            103, 127, 112, 30, 228, 194, 51, 151, 139, 82, 152, 32, 194, 40, 201, 76, 81, 134, 75,
            205, 43, 150, 231, 90, 222, 245, 20, 240, 52, 233, 52, 146, 97, 233, 64, 67, 45, 105,
            33, 105, 172, 37, 160, 181, 24, 212, 138, 208, 140, 27, 234, 249, 234, 217, 27, 57, 13,
            114, 53, 55, 42, 243, 83, 154, 230, 149, 121, 213, 152, 252, 187, 94, 225, 124, 219,
            44, 119, 88, 92, 166, 199, 17, 223, 211, 19, 219, 219, 225, 116, 197, 116, 95, 93, 222,
            227, 253, 252, 239, 133, 175, 233, 103, 246, 9, 254, 7,
        ];
        assert_eq!(String::from_utf8(inflate(&packed)).unwrap(), text);
        // Broken ones end, with whatever came before.
        assert!(inflate(&[0x4b, 0x4c]).len() <= 2);
        assert!(inflate(&[0xff; 40]).is_empty());
    }

    #[test]
    fn signs_and_lines() {
        let mut out = String::new();
        paragraphs(
            "<w:p><w:r><w:t>a &amp; b &#x41;</w:t><w:tab/><w:t/></w:r>no</w:p><w:p><w:t>c</w:t></w:p>",
            &mut out,
        );
        assert_eq!(out, "a & b A\t\nc\n");
        out.clear();
        let xml = "<office:document-content><text:h>One</text:h><text:p>T<text:span>w</text:span>o</text:p>";
        paragraphs(xml, &mut out);
        assert_eq!(out, "One\nTwo\n");
    }

    #[test]
    fn rows_of_a_sheet() {
        let shared =
            strings("<sst><si><t>Name</t></si><si><r><t>Pr</t></r><r><t>ice</t></r></si></sst>");
        assert_eq!(shared, ["Name", "Price"]);
        let mut out = String::new();
        let xml = r#"<row><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>
            <row><c r="A2" t="inlineStr"><is><t>Tea</t></is></c><c r="B2"><v>2.5</v></c></row>"#;
        cells(xml, &shared, 1000, &mut out);
        assert_eq!(out, "Name\tPrice\nTea\t2.5\n");
    }
}
