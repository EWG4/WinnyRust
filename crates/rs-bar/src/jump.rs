//! What a program offers in the menu of its button: its own tasks, and files it had open.
//!
//! Programs hand their tasks to Windows, which keeps them in a file per program: a few numbers,
//! then shortcuts one after the other. The name of the file is a checksum of the program's id.

use std::path::PathBuf;

use rs_ui::shell;
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Storage::EnhancedStorage::{
            PKEY_AppUserModel_ID, PKEY_AppUserModel_IsDestListSeparator, PKEY_Title,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistStream, IStream,
            STREAM_SEEK_CUR, StructuredStorage::PropVariantToStringAlloc,
        },
        UI::Shell::{
            ADLT_RECENT, ApplicationDocumentLists, Common::IObjectArray, IApplicationDocumentLists,
            IShellItem, IShellLinkW, PropertiesSystem::GPS_DEFAULT,
            PropertiesSystem::IPropertyStore, PropertiesSystem::SHGetPropertyStoreFromParsingName,
            SHCreateMemStream, SHLoadIndirectString, SIGDN_DESKTOPABSOLUTEPARSING,
            SIGDN_NORMALDISPLAY, ShellLink,
        },
    },
    core::{HSTRING, Interface, PWSTR},
};

use crate::{bar::Slot, icons::app_user_model_id};

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub title: String,
    program: String,
    arguments: String,
}

impl Entry {
    pub fn start(&self) {
        if let Err(error) = shell::launch_with(&self.program, &self.arguments) {
            tracing::warn!(%error, title = self.title, "could not start it");
        }
    }
}

#[derive(Debug, Default)]
pub struct Jumps {
    pub tasks: Vec<Entry>,
    pub recent: Vec<Entry>,
}

const MOST_TASKS: usize = 10;
const MOST_RECENT: u32 = 10;

/// Reads a few small files.
pub fn of(slot: &Slot) -> Jumps {
    let Some(id) = id_of(slot) else { return Jumps::default() };
    let tasks =
        tasks(&id).inspect_err(|error| tracing::debug!(%error, id, "no tasks")).unwrap_or_default();
    let recent = recent(&id, &slot.launch)
        .inspect_err(|error| tracing::debug!(%error, id, "no recent files"))
        .unwrap_or_default();
    Jumps { tasks, recent }
}

fn id_of(slot: &Slot) -> Option<String> {
    if let Some(id) = slot.windows.iter().find_map(|window| app_user_model_id(window.hwnd)) {
        return Some(id);
    }
    if let Some(id) = slot.launch.strip_prefix(r"shell:AppsFolder\") {
        return Some(id.to_owned());
    }
    // SAFETY: COM is initialized on this thread and the path outlives the call.
    let store: windows::core::Result<IPropertyStore> = unsafe {
        SHGetPropertyStoreFromParsingName(&HSTRING::from(&slot.launch), None, GPS_DEFAULT)
    };
    let own = store.ok().and_then(|store| text_of(&store, &PKEY_AppUserModel_ID));
    // Without an id of its own the path is the id, with the names of known folders replaced.
    own.or_else(|| {
        let is_program = slot.launch.to_lowercase().ends_with(".exe");
        is_program.then(|| generic_id(&slot.launch))
    })
}

fn generic_id(path: &str) -> String {
    const FOLDERS: [(&str, &str); 4] = [
        ("ProgramFiles(x86)", "{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}"),
        ("ProgramFiles", "{6D809377-6AF0-444B-8957-A3773F02200E}"),
        ("SystemRoot", "{F38BF404-1D43-42F2-9305-67DE0B28FC23}"),
        ("SystemRoot", "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}"),
    ];
    let system = |id: &str| id.starts_with("{1AC1");
    // System32 lies inside of Windows, so it has to be tried first.
    for (variable, id) in FOLDERS.iter().rev() {
        let Ok(mut folder) = std::env::var(variable) else { continue };
        if system(id) {
            folder += r"\System32";
        }
        folder.push('\\');
        if path.get(..folder.len()).is_some_and(|start| start.eq_ignore_ascii_case(&folder)) {
            return format!(r"{id}\{}", &path[folder.len()..]);
        }
    }
    path.to_owned()
}

fn text_of(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    // SAFETY: the key is static. The string is copied, then freed as documented.
    unsafe {
        let value = store.GetValue(key).ok()?;
        let text = PropVariantToStringAlloc(&value).ok()?;
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        (!copy.is_empty()).then_some(copy)
    }
}

/// The checksum in the names of the files: CRC-64 over the id in capitals, as UTF-16.
fn checksum(id: &str) -> u64 {
    let mut value = u64::MAX;
    for byte in id.to_uppercase().encode_utf16().flat_map(u16::to_le_bytes) {
        value ^= u64::from(byte);
        for _ in 0..8 {
            value = if value & 1 == 1 { value >> 1 ^ 0x92c6_4265_d321_39a4 } else { value >> 1 };
        }
    }
    value
}

fn file_of(id: &str) -> Option<PathBuf> {
    let roaming = PathBuf::from(std::env::var_os("APPDATA")?);
    let folder = roaming.join(r"Microsoft\Windows\Recent\CustomDestinations");
    Some(folder.join(format!("{:x}.customDestinations-ms", checksum(id))))
}

fn tasks(id: &str) -> anyhow::Result<Vec<Entry>> {
    let Some(file) = file_of(id).filter(|file| file.exists()) else { return Ok(Vec::new()) };
    parse(&std::fs::read(file)?)
}

fn parse(bytes: &[u8]) -> anyhow::Result<Vec<Entry>> {
    /// A category Windows fills itself, one with a name, and the tasks.
    const NAMED: u32 = 0;
    const KNOWN: u32 = 1;
    const TASKS: u32 = 2;
    // SAFETY: copies `bytes`.
    let stream =
        unsafe { SHCreateMemStream(Some(bytes)) }.ok_or_else(|| anyhow::anyhow!("no memory"))?;
    let number = || -> windows::core::Result<u32> {
        let mut data = [0u8; 4];
        read(&stream, &mut data)?;
        Ok(u32::from_le_bytes(data))
    };
    let _version = number()?;
    let categories = number()?;
    let _reserved = number()?;
    let (mut named, mut own) = (Vec::new(), Vec::new());
    for _ in 0..categories.min(20) {
        let kind = number()?;
        let count = match kind {
            NAMED => {
                let mut length = [0u8; 2];
                read(&stream, &mut length)?;
                let skip = i64::from(u16::from_le_bytes(length)) * 2;
                // SAFETY: no pointers but the interface itself.
                unsafe { stream.Seek(skip, STREAM_SEEK_CUR, None)? };
                number()?
            }
            KNOWN => {
                let _which = number()?;
                0
            }
            TASKS => number()?,
            _ => break,
        };
        for _ in 0..count.min(200) {
            let entry = entry(&stream)?;
            if kind == TASKS { own.extend(entry) } else { named.extend(entry) }
        }
        let _end = number()?;
    }
    own.extend(named);
    own.truncate(MOST_TASKS);
    Ok(own)
}

fn read(stream: &IStream, data: &mut [u8]) -> windows::core::Result<()> {
    let mut count = 0;
    // SAFETY: the buffer comes with its length.
    unsafe {
        stream.Read(data.as_mut_ptr().cast(), data.len() as u32, Some(&mut count)).ok()?;
    }
    if count as usize == data.len() {
        Ok(())
    } else {
        Err(windows::Win32::Foundation::E_UNEXPECTED.into())
    }
}

/// One shortcut. `None` for the line between two groups.
fn entry(stream: &IStream) -> windows::core::Result<Option<Entry>> {
    // The class of what follows. It is always a shortcut.
    read(stream, &mut [0u8; 16])?;
    // SAFETY: COM is initialized on this thread; buffers come with their lengths.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistStream>()?.Load(stream)?;
        let store: IPropertyStore = link.cast()?;
        if text_of(&store, &PKEY_AppUserModel_IsDestListSeparator).is_some_and(|it| it != "0") {
            return Ok(None);
        }
        let mut buffer = [0u16; 1024];
        let text = |buffer: &[u16]| {
            let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
            String::from_utf16_lossy(&buffer[..end])
        };
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0)?;
        let program = text(&buffer);
        buffer.fill(0);
        link.GetArguments(&mut buffer)?;
        let arguments = text(&buffer);
        let title = text_of(&store, &PKEY_Title).map(|title| resolved(&title)).or_else(|| {
            buffer.fill(0);
            link.GetDescription(&mut buffer).ok()?;
            Some(text(&buffer)).filter(|text| !text.is_empty())
        });
        let title = title.unwrap_or_else(|| {
            let file = program.rsplit('\\').next().unwrap_or_default();
            file.trim_end_matches(".exe").to_owned()
        });
        Ok((!program.is_empty()).then_some(Entry { title, program, arguments }))
    }
}

/// `@file,-number` names a text inside of a file.
fn resolved(title: &str) -> String {
    if !title.starts_with('@') {
        return title.to_owned();
    }
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer comes with its length.
    match unsafe { SHLoadIndirectString(&HSTRING::from(title), &mut buffer, None) } {
        Ok(()) => {
            let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(0);
            String::from_utf16_lossy(&buffer[..end])
        }
        Err(_) => title.to_owned(),
    }
}

fn recent(id: &str, program: &str) -> windows::core::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    // SAFETY: COM is initialized on this thread; the strings are copied, then freed.
    unsafe {
        let lists: IApplicationDocumentLists =
            CoCreateInstance(&ApplicationDocumentLists, None, CLSCTX_INPROC_SERVER)?;
        lists.SetAppID(&HSTRING::from(id))?;
        let list: IObjectArray = lists.GetList(ADLT_RECENT, MOST_RECENT)?;
        let copy = |text: PWSTR| {
            let copy = String::from_utf16_lossy(text.as_wide());
            CoTaskMemFree(Some(text.0.cast()));
            copy
        };
        for index in 0..list.GetCount()? {
            let Ok(item) = list.GetAt::<IShellItem>(index) else { continue };
            let title = copy(item.GetDisplayName(SIGDN_NORMALDISPLAY)?);
            let path = copy(item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)?);
            // Opened by the same program, not by whichever is the default.
            let entry = if program.to_lowercase().ends_with(".exe") {
                Entry { title, program: program.into(), arguments: format!("\"{path}\"") }
            } else {
                Entry { title, program: path, arguments: String::new() }
            };
            entries.push(entry);
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn com() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
    }

    #[test]
    fn checksums_match_those_of_windows() {
        assert_eq!(checksum("Microsoft.Windows.Explorer"), 0xf01b_4d95_cf55_d32a);
    }

    #[test]
    fn broken_files_are_refused() {
        com();
        assert!(parse(b"").is_err());
        assert!(parse(&[1; 40]).is_ok_and(|list| list.is_empty()) || parse(&[1; 40]).is_err());
        // SAFETY: copies the bytes.
        let stream = unsafe { SHCreateMemStream(Some(&[1, 2, 3])) }.unwrap();
        assert!(read(&stream, &mut [0; 4]).is_err());
        // SAFETY: no pointers but the interface itself.
        unsafe { stream.Seek(0, windows::Win32::System::Com::STREAM_SEEK_SET, None).unwrap() };
        assert!(read(&stream, &mut [0; 3]).is_ok());
    }

    /// Every list of this computer can be read. Changes nothing.
    #[test]
    fn real_lists() {
        com();
        let Some(roaming) = std::env::var_os("APPDATA") else { return };
        let folder = PathBuf::from(roaming).join(r"Microsoft\Windows\Recent\CustomDestinations");
        for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let bytes = std::fs::read(file.path()).unwrap();
            if bytes.len() > 24 {
                let list = parse(&bytes);
                assert!(list.is_ok(), "{:?}: {list:?}", file.path());
            }
        }
    }

    #[test]
    fn paths_become_ids() {
        assert_eq!(
            generic_id(r"C:\Windows\System32\mspaint.exe"),
            r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\mspaint.exe"
        );
        assert_eq!(generic_id(r"D:\x\y.exe"), r"D:\x\y.exe");
    }
}
