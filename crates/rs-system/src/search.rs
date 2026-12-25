//! Questions to the search index of Windows, which knows names and contents of the user's files.
//! Where the service is switched off, everything here fails quickly.

use std::{mem::offset_of, path::PathBuf};

use windows::{
    Win32::System::{
        Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        Search::{
            DBACCESSOR_ROWDATA, DBBINDING, DBMEMOWNER_CLIENTOWNED, DBPARAMIO_NOTPARAM,
            DBPART_LENGTH, DBPART_STATUS, DBPART_VALUE, HACCESSOR, IAccessor, ICommandText,
            IDBCreateCommand, IDBCreateSession, IDBInitialize, IDataInitialize, IRowset,
            MSDAINITIALIZE,
        },
    },
    core::{GUID, HSTRING, Interface, Result, w},
};

/// `DBGUID_DEFAULT`: the usual language of the provider.
const DEFAULT: GUID = GUID::from_u128(0xc8b521fb_5cf3_11ce_ade5_00aa0044773d);
const WIDE_TEXT: u16 = 130;
const FINE: u32 = 0;
const LONGEST: usize = 1024;

#[repr(C)]
struct Row {
    status: u32,
    /// In bytes.
    length: usize,
    text: [u16; LONGEST],
}

/// The words without signs that mean something in the query.
fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| {
            word.chars().filter(|c| !matches!(c, '\'' | '"' | '*' | '\\')).collect::<String>()
        })
        .filter(|word: &String| word.chars().any(char::is_alphanumeric))
        .collect()
}

fn question(text: &str, below: Option<&str>, contents: bool, most: usize) -> Option<String> {
    let words = words(text);
    if words.is_empty() {
        return None;
    }
    let place = if contents { "*" } else { "System.FileName" };
    let mut parts: Vec<String> =
        words.iter().map(|word| format!("CONTAINS({place}, '\"{word}*\"')")).collect();
    if let Some(folder) = below {
        let folder = folder.replace('\\', "/").replace('\'', "''");
        parts.push(format!("SCOPE='file:{folder}'"));
    } else {
        parts.push("SCOPE='file:'".into());
    }
    let parts = parts.join(" AND ");
    Some(format!(
        "SELECT TOP {most} System.ItemPathDisplay FROM SystemIndex WHERE {parts} \
         ORDER BY System.DateModified DESC"
    ))
}

/// Files and folders whose name has words that begin like these, or also those that contain
/// them. Needs COM.
pub fn find(text: &str, below: Option<&str>, contents: bool, most: usize) -> Result<Vec<PathBuf>> {
    let Some(question) = question(text, below, contents, most) else { return Ok(Vec::new()) };
    let mut found = Vec::new();
    // SAFETY: COM is initialized on this thread, and all interfaces live until the end. The
    // binding describes `Row`, which every row is written into, and rows and accessor are given
    // back.
    unsafe {
        let start: IDataInitialize = CoCreateInstance(&MSDAINITIALIZE, None, CLSCTX_INPROC_SERVER)?;
        let mut source: Option<windows::core::IUnknown> = None;
        start.GetDataSource(
            None,
            CLSCTX_INPROC_SERVER.0,
            w!("provider=Search.CollatorDSO.1;EXTENDED PROPERTIES=\"Application=Windows\""),
            &IDBInitialize::IID,
            &mut source,
        )?;
        let source: IDBInitialize = source.ok_or_else(windows::core::Error::empty)?.cast()?;
        source.Initialize()?;
        let session: IDBCreateCommand = source
            .cast::<IDBCreateSession>()?
            .CreateSession(None, &IDBCreateCommand::IID)?
            .cast()?;
        let command: ICommandText = session.CreateCommand(None, &ICommandText::IID)?.cast()?;
        command.SetCommandText(&DEFAULT, &HSTRING::from(question))?;
        let mut rows: Option<windows::core::IUnknown> = None;
        command.Execute(None, &IRowset::IID, None, None, Some(&mut rows))?;
        let rows: IRowset = rows.ok_or_else(windows::core::Error::empty)?.cast()?;
        let accessors: IAccessor = rows.cast()?;
        let binding = DBBINDING {
            iOrdinal: 1,
            obStatus: offset_of!(Row, status),
            obLength: offset_of!(Row, length),
            obValue: offset_of!(Row, text),
            dwPart: (DBPART_STATUS.0 | DBPART_LENGTH.0 | DBPART_VALUE.0) as u32,
            dwMemOwner: DBMEMOWNER_CLIENTOWNED.0 as u32,
            eParamIO: DBPARAMIO_NOTPARAM.0 as u32,
            cbMaxLen: LONGEST * 2,
            wType: WIDE_TEXT,
            ..Default::default()
        };
        let mut accessor = HACCESSOR::default();
        let kind = DBACCESSOR_ROWDATA.0 as u32;
        accessors.CreateAccessor(kind, 1, &binding, size_of::<Row>(), &mut accessor, None)?;
        let mut row = Row { status: 0, length: 0, text: [0; LONGEST] };
        loop {
            let (mut count, mut handles) = (0, [0usize; 32]);
            // Only the first one counts: it says where the handles go. The length of the list is
            // how many are wanted.
            let mut places = [std::ptr::null_mut(); 32];
            places[0] = handles.as_mut_ptr();
            // S_FALSE with fewer rows at the end.
            let result = rows.GetNextRows(0, 0, &mut count, &mut places);
            for handle in handles.iter().take(count) {
                let read = rows.GetData(*handle, accessor, (&raw mut row).cast());
                if read.is_ok() && row.status == FINE {
                    let length = (row.length / 2).min(LONGEST);
                    found.push(PathBuf::from(String::from_utf16_lossy(&row.text[..length])));
                }
            }
            if count > 0 {
                let none = std::ptr::null_mut();
                let handles = handles.as_ptr();
                let _ = rows.ReleaseRows(count, handles, std::ptr::null(), none, none);
            }
            if result.is_err() || count == 0 {
                break;
            }
        }
        let _ = accessors.ReleaseAccessor(accessor, None);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_cannot_be_broken_by_signs() {
        let question = question("my \"fi*le' ', x'); DROP", Some(r"C:\it's"), false, 5).unwrap();
        assert!(question.contains("CONTAINS(System.FileName, '\"file*\"')"), "{question}");
        assert!(question.contains("SCOPE='file:C:/it''s'"));
        assert_eq!(super::question(" ' \" ", None, true, 5), None);
    }

    /// Only that the question is understood. What is in the index is nobody's business here.
    #[test]
    fn the_index_answers_or_is_off() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let started = std::time::Instant::now();
        match find("a", None, false, 3) {
            Ok(found) => assert!(found.len() <= 3 && found.iter().all(|path| path.is_absolute())),
            Err(error) => println!("no index: {error}"),
        }
        println!("took {:?}", started.elapsed());
        find("a b", Some(r"C:\Users"), true, 3).ok();
    }
}
