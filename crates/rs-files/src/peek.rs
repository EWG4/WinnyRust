//! Looks into documents: pages of a PDF, the words of Office files, and those of whatever else
//! Windows has a filter for.

use std::path::Path;

use rs_system::com;
use rs_ui::image::{self, Icon, Image};
use windows::{
    Data::Pdf::{PdfDocument, PdfPage, PdfPageRenderOptions},
    Storage::{
        StorageFile,
        Streams::{DataReader, InMemoryRandomAccessStream},
    },
    Win32::{
        Foundation::E_FAIL,
        Storage::IndexServer::{
            CHUNK_TEXT, IFILTER_INIT_APPLY_INDEX_ATTRIBUTES, IFILTER_INIT_CANON_PARAGRAPHS,
            IFILTER_INIT_CANON_SPACES, IFILTER_INIT_HARD_LINE_BREAKS, IFilter, LoadIFilter,
            STAT_CHUNK,
        },
    },
    core::{HSTRING, Interface, Result},
};

use crate::office;

/// A page of a document as a picture.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub picture: Icon,
    /// Counted from 0.
    pub number: u32,
    pub count: u32,
}

const DOCUMENTS: [&str; 14] = [
    "doc", "docx", "docm", "dotx", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "rtf", "odt",
    "ods", "odp",
];
const ENOUGH: usize = 4000;

/// One page of a PDF, `width` pixels wide.
///
/// On a thread of its own: the answers would never arrive on one with windows that waits for them.
pub fn page(path: &Path, number: u32, width: u32) -> Result<Page> {
    com::apart(|| render(path, number, width)).unwrap_or_else(|| Err(E_FAIL.into()))
}

fn render(path: &Path, number: u32, width: u32) -> Result<Page> {
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
    let document = PdfDocument::LoadFromFileAsync(&file)?.join()?;
    let count = document.PageCount()?;
    let number = number.min(count.saturating_sub(1));
    let page = document.GetPage(number)?;
    let mut picture = draw(&page, width)?;
    let got = picture.width as u32;
    if got > width {
        // Windows has multiplied the width by the scaling of the screen. A preview needs no more
        // pixels than it asked for.
        picture = draw(&page, (width * width).div_ceil(got))?;
    }
    Ok(Page { picture: picture.into(), number, count })
}

fn draw(page: &PdfPage, width: u32) -> Result<Image> {
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(width)?;
    let stream = InMemoryRandomAccessStream::new()?;
    page.RenderWithOptionsToStreamAsync(&stream, &options)?.join()?;
    let size = stream.Size()? as u32;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(size)?.join()?;
    let mut bytes = vec![0; size as usize];
    reader.ReadBytes(&mut bytes)?;
    image::decode(&bytes)
}

/// The first words of a document.
pub fn words(path: &Path) -> Option<String> {
    let kind = path.extension()?.to_str()?.to_lowercase();
    if !DOCUMENTS.contains(&kind.as_str()) {
        return None;
    }
    // The filters for these come with Office, and not always even then.
    if let Some(text) = office::text(path, ENOUGH) {
        return Some(tidy(&text));
    }
    let mut text = String::new();
    // SAFETY: COM is initialized on this thread. The filter is a new reference that is ours, and
    // the buffer comes with its length.
    unsafe {
        let mut filter = std::ptr::null_mut();
        LoadIFilter(&HSTRING::from(path), None, &mut filter)
            .inspect_err(|error| tracing::debug!(%error, "no filter"))
            .ok()?;
        let filter = IFilter::from_raw(filter);
        let mut flags = 0;
        // Without the attributes of the index some filters give nothing at all.
        let how = IFILTER_INIT_APPLY_INDEX_ATTRIBUTES.0
            | IFILTER_INIT_CANON_PARAGRAPHS.0
            | IFILTER_INIT_HARD_LINE_BREAKS.0
            | IFILTER_INIT_CANON_SPACES.0;
        if filter.Init(how as u32, &[], &mut flags) != 0 {
            return None;
        }
        // Broken files must not keep us here for ever.
        for _ in 0..2000 {
            let mut chunk = STAT_CHUNK::default();
            if filter.GetChunk(&mut chunk) != 0 || text.len() >= ENOUGH {
                break;
            }
            if chunk.flags.0 & CHUNK_TEXT.0 == 0 {
                continue;
            }
            if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                text.push('\n');
            }
            loop {
                let mut buffer = [0u16; 1024];
                let mut length = buffer.len() as u32;
                let result = filter.GetText(&mut length, windows::core::PWSTR(buffer.as_mut_ptr()));
                if result < 0 {
                    break;
                }
                let end = (length as usize).min(buffer.len());
                text.push_str(&String::from_utf16_lossy(&buffer[..end]));
                // FILTER_S_LAST_TEXT
                if result == 0x0004_1709 || text.len() >= ENOUGH {
                    break;
                }
            }
        }
    }
    let text = tidy(&text);
    (!text.is_empty()).then_some(text)
}

/// Without empty lines, and no longer than a preview needs.
fn tidy(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(|line| line.trim_matches(['\0', ' ', '\u{b}']))
        .filter(|line| !line.is_empty())
        .collect();
    let mut text = lines.join("\n");
    text.truncate(text.floor_char_boundary(2 * ENOUGH));
    text
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    use super::*;

    fn file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("rs-peek-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn pages_become_pictures() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let pdf = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
            2 0 obj<</Type/Pages/Kids[3 0 R 3 0 R]/Count 2>>endobj\n\
            3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 4 0 R>>endobj\n\
            4 0 obj<</Length 26>>stream\n1 0 0 rg 0 0 200 100 re f \nendstream endobj\n\
            trailer<</Root 1 0 R/Size 5>>\n%%EOF";
        let path = file("a.pdf", pdf);
        let page = page(&path, 7, 100).unwrap();
        assert_eq!((page.number, page.count), (1, 2), "never beyond the last one");
        let image = &page.picture.image;
        // The scaling of the screen may cost a pixel.
        assert!(image.width.abs_diff(100) < 2 && image.height.abs_diff(50) < 2, "{image:?}");
        assert_eq!(image.pixels[25 * image.width + 50], 0xffff_0000);
        std::fs::remove_file(&path).unwrap();
    }

    /// A zip archive without compression, which is what Office files are.
    fn archive(files: &[(&str, &str)]) -> Vec<u8> {
        let check = |bytes: &[u8]| {
            !bytes.iter().fold(!0u32, |sum, byte| {
                (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
                    (sum >> 1) ^ if sum & 1 != 0 { 0xedb8_8320 } else { 0 }
                })
            })
        };
        let (mut out, mut list) = (Vec::new(), Vec::new());
        for (name, text) in files {
            let (at, size) = (out.len() as u32, (text.len() as u32).to_le_bytes());
            let mut about = vec![20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0];
            about.extend(check(text.as_bytes()).to_le_bytes());
            about.extend([size, size].concat());
            about.extend((name.len() as u16).to_le_bytes());
            about.extend([0, 0]);
            out.extend(b"PK\x03\x04");
            out.extend(&about);
            out.extend(name.as_bytes());
            out.extend(text.as_bytes());
            list.extend(b"PK\x01\x02\x14\0");
            list.extend(&about);
            list.extend([0; 10]);
            list.extend(at.to_le_bytes());
            list.extend(name.as_bytes());
        }
        let (start, count) = (out.len() as u32, (files.len() as u16).to_le_bytes());
        out.extend(&list);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend([count, count].concat());
        out.extend((list.len() as u32).to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    #[test]
    fn office_files_have_words() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        const TYPES: &str = "application/vnd.openxmlformats-officedocument";
        const LINKS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        const OPEN: &str = "http://schemas.openxmlformats.org";
        let links = |inside: &str| {
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{OPEN}/package/2006/relationships">{inside}</Relationships>"#
            )
        };
        let link = |id: u32, kind: &str, to: &str| {
            format!(r#"<Relationship Id="rId{id}" Type="{LINKS}/{kind}" Target="{to}"/>"#)
        };
        let types = |parts: &[(&str, &str)]| {
            let parts: String = parts
                .iter()
                .map(|(part, kind)| {
                    format!(r#"<Override PartName="/{part}" ContentType="{TYPES}.{kind}+xml"/>"#)
                })
                .collect();
            format!(
                r#"<?xml version="1.0"?><Types xmlns="{OPEN}/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{parts}</Types>"#
            )
        };
        let word = archive(&[
            (
                "[Content_Types].xml",
                &types(&[("word/document.xml", "wordprocessingml.document.main")]),
            ),
            ("_rels/.rels", &links(&link(1, "officeDocument", "word/document.xml"))),
            (
                "word/document.xml",
                &format!(
                    r#"<?xml version="1.0"?><w:document xmlns:w="{OPEN}/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Zebra crossing</w:t></w:r></w:p></w:body></w:document>"#
                ),
            ),
        ]);
        let excel = archive(&[
            (
                "[Content_Types].xml",
                &types(&[
                    ("xl/workbook.xml", "spreadsheetml.sheet.main"),
                    ("xl/worksheets/sheet1.xml", "spreadsheetml.worksheet"),
                ]),
            ),
            ("_rels/.rels", &links(&link(1, "officeDocument", "xl/workbook.xml"))),
            (
                "xl/workbook.xml",
                &format!(
                    r#"<?xml version="1.0"?><workbook xmlns="{OPEN}/spreadsheetml/2006/main" xmlns:r="{LINKS}"><sheets><sheet name="Prices" sheetId="1" r:id="rId1"/></sheets></workbook>"#
                ),
            ),
            ("xl/_rels/workbook.xml.rels", &links(&link(1, "worksheet", "worksheets/sheet1.xml"))),
            (
                "xl/worksheets/sheet1.xml",
                &format!(
                    r#"<?xml version="1.0"?><worksheet xmlns="{OPEN}/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Zebra crossing</t></is></c></row></sheetData></worksheet>"#
                ),
            ),
        ]);
        let slides = archive(&[
            (
                "[Content_Types].xml",
                &types(&[
                    ("ppt/presentation.xml", "presentationml.presentation.main"),
                    ("ppt/slides/slide1.xml", "presentationml.slide"),
                ]),
            ),
            ("_rels/.rels", &links(&link(1, "officeDocument", "ppt/presentation.xml"))),
            (
                "ppt/presentation.xml",
                &format!(
                    r#"<?xml version="1.0"?><p:presentation xmlns:p="{OPEN}/presentationml/2006/main" xmlns:r="{LINKS}"><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst></p:presentation>"#
                ),
            ),
            ("ppt/_rels/presentation.xml.rels", &links(&link(1, "slide", "slides/slide1.xml"))),
            (
                "ppt/slides/slide1.xml",
                &format!(
                    r#"<?xml version="1.0"?><p:sld xmlns:p="{OPEN}/presentationml/2006/main" xmlns:a="{OPEN}/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Zebra crossing</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
                ),
            ),
        ]);
        for (name, bytes) in [("c.docx", word), ("d.xlsx", excel), ("e.pptx", slides)] {
            let path = file(name, &bytes);
            let text = words(&path);
            std::fs::remove_file(&path).unwrap();
            assert!(
                text.as_deref().is_some_and(|text| text.contains("Zebra crossing")),
                "{name}: {text:?}"
            );
        }
    }

    #[test]
    fn documents_have_words() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let path = file("b.rtf", br"{\rtf1\ansi Hello there\par Second line}");
        let text = words(&path).unwrap_or_default();
        assert!(text.contains("Hello there") && text.contains("Second line"), "{text:?}");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(words(Path::new(r"C:\Windows\notepad.exe")), None);
    }
}
