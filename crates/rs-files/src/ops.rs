//! Copying, moving, deleting and the clipboard. What [`transfer`] cannot do without a question is
//! done with Windows' own machinery: its progress window, its questions about conflicts, its
//! Recycle Bin.

use std::{
    ffi::OsStr,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, atomic::Ordering},
};

use rs_ui::clipboard::Clipboard;
use windows::{
    Win32::{
        Storage::FileSystem::GetLongPathNameW,
        System::{
            Com::{
                CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile,
            },
            DataExchange::RegisterClipboardFormatW,
            Ole::{OleGetClipboard, OleInitialize, OleSetClipboard, OleUninitialize},
        },
        UI::Shell::{
            BHID_DataObject, BHID_EnumItems, BHID_SFUIObject, Common::ITEMIDLIST,
            FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR,
            FOF_RENAMEONCOLLISION, FOF_WANTNUKEWARNING, FOFX_ADDUNDORECORD,
            FOLDERID_RecycleBinFolder, FileOperation, IContextMenu, IEnumShellItems,
            IFileOperation, ILCreateFromPathW, ILFree, IShellItem, IShellItem2, IShellItemArray,
            IShellLinkW, KF_FLAG_DEFAULT, PropertiesSystem::PSGetPropertyKeyFromName,
            SHCreateShellItemArrayFromDataObject, SHCreateShellItemArrayFromIDLists,
            SHERB_NOCONFIRMATION, SHEmptyRecycleBinW, SHGetIDListFromObject, SHGetKnownFolderItem,
            SHParseDisplayName, SIGDN, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
            ShellLink,
        },
    },
    core::{HSTRING, Interface, PCWSTR, Result, w},
};

use crate::{
    entry::Entry,
    transfer::{self, Progress},
};

const CF_HDROP: u32 = 15;
const COPY: u32 = 1;
const MOVE: u32 = 2;

/// Something the user can take back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undo {
    Moved(Vec<(PathBuf, PathBuf)>),
    Created(Vec<PathBuf>),
    Recycled(Vec<PathBuf>),
}

#[derive(Debug, Clone)]
pub enum Operation {
    Copy {
        items: Vec<PathBuf>,
        to: PathBuf,
    },
    Move {
        items: Vec<PathBuf>,
        to: PathBuf,
    },
    Rename {
        item: PathBuf,
        name: String,
    },
    /// All of them get the same name and a number.
    RenameAll {
        items: Vec<PathBuf>,
        stem: String,
    },
    /// Things on the clipboard that are no files, such as those inside a ZIP file.
    PasteShell {
        to: PathBuf,
    },
    /// Shortcuts to `items`.
    Link {
        items: Vec<PathBuf>,
        to: PathBuf,
    },
    /// A new file with these contents.
    NewFrom {
        path: PathBuf,
        contents: Contents,
    },
    NewFolder(PathBuf),
    NewFile(PathBuf),
    Recycle(Vec<PathBuf>),
    /// Windows asks first.
    Delete(Vec<PathBuf>),
    Restore(Vec<PathBuf>),
    /// Out of the Recycle Bin for good. The user has already confirmed.
    Purge(Vec<PathBuf>),
    EmptyRecycleBin,
    Compress {
        items: Vec<PathBuf>,
        archive: PathBuf,
    },
    Extract {
        archive: PathBuf,
        to: PathBuf,
    },
    Undo(Undo),
}

impl Operation {
    /// What has to be free for it. Copies can be made of what is in use.
    pub fn needs(&self) -> &[PathBuf] {
        match self {
            Self::Move { items, .. } | Self::RenameAll { items, .. } => items,
            Self::Recycle(items) | Self::Delete(items) => items,
            Self::Rename { item, .. } => std::slice::from_ref(item),
            _ => &[],
        }
    }
}

/// What a new file starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contents {
    Bytes(Vec<u8>),
    CopyOf(PathBuf),
}

/// Runs on a thread of its own, because Windows shows its progress there and waits.
pub fn start(operation: Operation, done: impl FnOnce(Result<Option<Undo>>) + Send + 'static) {
    start_watched(operation, None, done);
}

/// The same for one whose progress is shown.
pub fn start_watched(
    operation: Operation,
    progress: Option<Arc<Progress>>,
    done: impl FnOnce(Result<Option<Undo>>) + Send + 'static,
) {
    let spawned = std::thread::Builder::new().name("operation".into()).spawn(move || {
        // OLE rather than COM, for the clipboard.
        // SAFETY: for this thread; paired with OleUninitialize below.
        let com = unsafe { OleInitialize(None) };
        let result = match (&progress, operation) {
            (Some(progress), Operation::Copy { items, to } | Operation::Move { items, to }) => {
                transfer(items, to, progress, true)
            }
            (_, operation) => run(operation),
        };
        if let Some(progress) = &progress {
            progress.finished.store(true, Ordering::Relaxed);
        }
        if let Err(error) = &result {
            tracing::warn!(%error, "the operation failed");
        }
        done(result);
        if com.is_ok() {
            // SAFETY: pairs with the successful OleInitialize above.
            unsafe { OleUninitialize() };
        }
    });
    if let Err(error) = spawned {
        tracing::error!(%error, "could not start a thread");
    }
}

pub fn run(operation: Operation) -> Result<Option<Undo>> {
    match operation {
        Operation::Copy { items, to } => {
            let progress = Progress::new(false, to.clone());
            transfer(items, to, &progress, false)
        }
        Operation::Move { items, to } => {
            let progress = Progress::new(true, to.clone());
            transfer(items, to, &progress, false)
        }
        Operation::Rename { item: path, name } => {
            let target = path.with_file_name(&name);
            // SAFETY: as above.
            perform(FILEOPERATION_FLAGS(0), |work| unsafe {
                work.RenameItem(&item(&path)?, &HSTRING::from(name.as_str()), None)
            })?;
            Ok(target.exists().then(|| Undo::Moved(vec![(path, target)])))
        }
        Operation::RenameAll { items, stem } => {
            let pairs = numbered(&items, &stem);
            // SAFETY: as above.
            perform(FOF_RENAMEONCOLLISION, |work| unsafe {
                for (from, to) in &pairs {
                    let name = HSTRING::from(to.file_name().unwrap_or_default());
                    work.RenameItem(&item(from)?, &name, None)?;
                }
                Ok(())
            })?;
            let moved: Vec<_> =
                pairs.into_iter().filter(|(from, to)| !from.exists() && to.exists()).collect();
            Ok((!moved.is_empty()).then_some(Undo::Moved(moved)))
        }
        Operation::PasteShell { to } => {
            // SAFETY: OLE is initialized on this thread; all interfaces are alive.
            perform(FILEOPERATION_FLAGS(0), |work| unsafe {
                let items: IShellItemArray =
                    SHCreateShellItemArrayFromDataObject(&OleGetClipboard()?)?;
                work.CopyItems(&items, &item(&to)?)
            })?;
            Ok(None)
        }
        Operation::Link { items, to } => {
            let mut created = Vec::new();
            for target in items {
                let name = target.file_name().map_or_else(
                    || crate::places::folder_name(&target).replace(':', ""),
                    |name| name.to_string_lossy().into_owned(),
                );
                let link = crate::entry::free_name(&to, &format!("{name} - Shortcut"), ".lnk");
                // SAFETY: the strings outlive the calls.
                unsafe {
                    let new: IShellLinkW =
                        CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                    new.SetPath(&HSTRING::from(target.as_path()))?;
                    if let Some(folder) = target.parent() {
                        new.SetWorkingDirectory(&HSTRING::from(folder))?;
                    }
                    new.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_path()), true)?;
                }
                created.push(link);
            }
            Ok(Some(Undo::Created(created)))
        }
        Operation::NewFrom { path, contents } => {
            match contents {
                Contents::Bytes(bytes) => {
                    let mut file = std::fs::File::create_new(&path)?;
                    std::io::Write::write_all(&mut file, &bytes)?;
                }
                Contents::CopyOf(template) => _ = std::fs::copy(template, &path)?,
            }
            Ok(Some(Undo::Created(vec![path])))
        }
        Operation::NewFolder(path) => {
            std::fs::create_dir(&path)?;
            Ok(Some(Undo::Created(vec![path])))
        }
        Operation::NewFile(path) => {
            std::fs::File::create_new(&path)?;
            Ok(Some(Undo::Created(vec![path])))
        }
        Operation::Recycle(items) => {
            // The Recycle Bin remembers long names, whatever we were given.
            let known: Vec<PathBuf> = items.iter().map(|item| long_path(item)).collect();
            // SAFETY: as above.
            perform(FOF_WANTNUKEWARNING, |work| unsafe { work.DeleteItems(&array(&items)?) })?;
            let gone: Vec<_> = known
                .into_iter()
                .zip(items)
                .filter(|(_, item)| !item.exists())
                .map(|(known, _)| known)
                .collect();
            Ok((!gone.is_empty()).then_some(Undo::Recycled(gone)))
        }
        Operation::Delete(items) => {
            // Without FOF_ALLOWUNDO files are gone for good, so Windows asks.
            // SAFETY: as above.
            unsafe {
                let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
                work.SetOperationFlags(FILEOPERATION_FLAGS(0))?;
                work.DeleteItems(&array(&items)?)?;
                work.PerformOperations()?;
            }
            Ok(None)
        }
        Operation::Restore(items) => {
            restore(|entry| items.contains(&entry.path))?;
            Ok(None)
        }
        Operation::Purge(items) => {
            purge(|entry| items.contains(&entry.path))?;
            Ok(None)
        }
        Operation::EmptyRecycleBin => {
            // The user has confirmed in our own window.
            // SAFETY: a null path means all drives.
            unsafe {
                SHEmptyRecycleBinW(None, PCWSTR::null(), SHERB_NOCONFIRMATION)?;
            }
            Ok(None)
        }
        Operation::Compress { items, archive } => {
            let folder = items.first().and_then(|item| item.parent()).unwrap_or(Path::new("."));
            let mut tar = tar();
            tar.arg("-a").arg("-c").arg("-f").arg(&archive).arg("-C").arg(folder);
            // `tar` would interpret a dash or @ at the start of a name. Only then `./` goes in
            // front, since File Explorer finds nothing in archives with such names.
            tar.args(items.iter().filter_map(|item| item.file_name()).map(|name| {
                let special = matches!(name.encode_wide().next(), Some(0x2d | 0x40));
                let mut argument = std::ffi::OsString::from(if special { "./" } else { "" });
                argument.push(name);
                argument
            }));
            finish(tar)?;
            Ok(Some(Undo::Created(vec![archive])))
        }
        Operation::Extract { archive, to } => {
            std::fs::create_dir_all(&to)?;
            let mut tar = tar();
            tar.arg("-x").arg("-f").arg(&archive).arg("-C").arg(&to);
            finish(tar)?;
            Ok(Some(Undo::Created(vec![to])))
        }
        Operation::Undo(undo) => take_back(undo),
    }
}

/// Ours as far as it goes, and then Windows for what is left.
fn transfer(
    items: Vec<PathBuf>,
    to: PathBuf,
    progress: &Progress,
    watched: bool,
) -> Result<Option<Undo>> {
    // A copy next to the original gets another name.
    let beside = !progress.moving && items.iter().all(|item| item.parent() == Some(&to));
    let outcome = if beside {
        transfer::Outcome { left: items, ..Default::default() }
    } else {
        transfer::run(&items, &to, progress, watched)
    };
    let mut pairs = outcome.done;
    let left = outcome.left;
    if !left.is_empty() && !progress.cancelled.load(Ordering::Relaxed) {
        progress.elsewhere.store(true, Ordering::Relaxed);
        let targets = new_targets(&left, &to);
        let flags = if beside { FOF_RENAMEONCOLLISION } else { FILEOPERATION_FLAGS(0) };
        // SAFETY: all interfaces are alive.
        perform(flags, |work| unsafe {
            if progress.moving {
                work.MoveItems(&array(&left)?, &item(&to)?)
            } else {
                work.CopyItems(&array(&left)?, &item(&to)?)
            }
        })?;
        pairs.extend(targets);
    }
    Ok(if progress.moving {
        pairs.retain(|(from, to)| !from.exists() && to.exists());
        (!pairs.is_empty()).then_some(Undo::Moved(pairs))
    } else {
        let created: Vec<PathBuf> =
            pairs.into_iter().map(|(_, to)| to).filter(|to| to.exists()).collect();
        (!created.is_empty()).then_some(Undo::Created(created))
    })
}

/// "Trip (1).jpg", "Trip (2).jpg" and so on.
fn numbered(items: &[PathBuf], stem: &str) -> Vec<(PathBuf, PathBuf)> {
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let extension = item.extension().filter(|_| !item.is_dir());
            let extension = extension.map_or_else(String::new, |e| format!(".{}", e.display()));
            (item.clone(), item.with_file_name(format!("{stem} ({}){extension}", index + 1)))
        })
        .collect()
}

/// Returns what would do it again.
fn take_back(undo: Undo) -> Result<Option<Undo>> {
    match undo {
        Undo::Moved(pairs) => {
            // SAFETY: all interfaces are alive.
            perform(FILEOPERATION_FLAGS(0), |work| unsafe {
                for (from, to) in &pairs {
                    let (Some(folder), Some(name)) = (from.parent(), from.file_name()) else {
                        continue;
                    };
                    work.MoveItem(&item(to)?, &item(folder)?, &HSTRING::from(name), None)?;
                }
                Ok(())
            })?;
            Ok(Some(Undo::Moved(pairs.into_iter().map(|(from, to)| (to, from)).collect())))
        }
        // To the Recycle Bin: something may have been added since.
        Undo::Created(items) => run(Operation::Recycle(items)),
        Undo::Recycled(items) => {
            let wanted: Vec<String> =
                items.iter().map(|item| item.display().to_string().to_lowercase()).collect();
            restore(|entry| {
                let origin = entry.origin.as_deref().unwrap_or_default();
                let path = Path::new(origin).join(&entry.name).display().to_string();
                wanted.contains(&path.to_lowercase())
            })?;
            Ok(Some(Undo::Created(items)))
        }
    }
}

fn perform(
    flags: FILEOPERATION_FLAGS,
    queue: impl FnOnce(&IFileOperation) -> Result<()>,
) -> Result<()> {
    // SAFETY: plain COM calls with valid arguments.
    unsafe {
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(flags | FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR | FOFX_ADDUNDORECORD)?;
        queue(&work)?;
        // Windows has already told the user about problems, and "cancelled" is not an error.
        if let Err(error) = work.PerformOperations() {
            tracing::info!(%error, "stopped early");
        }
        Ok(())
    }
}

/// Without shortened names such as `PROGRA~1`.
pub fn long_path(path: &Path) -> PathBuf {
    let mut buffer = [0u16; 1024];
    // SAFETY: the string outlives the call, and the buffer length is passed with the buffer.
    let length = unsafe { GetLongPathNameW(&HSTRING::from(path), Some(&mut buffer)) } as usize;
    if length == 0 || length > buffer.len() {
        return path.to_owned();
    }
    PathBuf::from(String::from_utf16_lossy(&buffer[..length]))
}

/// Where each item will be, leaving out those that would meet something with the same name.
fn new_targets(items: &[PathBuf], to: &Path) -> Vec<(PathBuf, PathBuf)> {
    items
        .iter()
        .filter_map(|item| Some((item.clone(), to.join(item.file_name()?))))
        .filter(|(_, target)| !target.exists())
        .collect()
}

pub fn item(path: &Path) -> Result<IShellItem> {
    rs_ui::shell::item(&path.display().to_string())
}

/// Owned shell ids of files.
struct Ids(Vec<*mut ITEMIDLIST>);

/// Null if it does not exist. The caller frees it.
fn id_of(path: &Path) -> *mut ITEMIDLIST {
    let name = HSTRING::from(path);
    let mut id = std::ptr::null_mut();
    // SAFETY: the string outlives the calls, and `id` is a valid out-pointer.
    unsafe {
        let files = ILCreateFromPathW(&name);
        // The insides of archives and devices are no paths, but have a name all the same.
        if !files.is_null() || SHParseDisplayName(&name, None, &mut id, 0, None).is_ok() {
            return if files.is_null() { id } else { files };
        }
        item(path).and_then(|item| SHGetIDListFromObject(&item)).unwrap_or(std::ptr::null_mut())
    }
}

impl Ids {
    /// Leaves out what no longer exists.
    fn new(paths: &[PathBuf]) -> Self {
        let ids = paths.iter().map(|path| id_of(path)).filter(|id| !id.is_null()).collect();
        Self(ids)
    }

    fn as_slice(&self) -> Vec<*const ITEMIDLIST> {
        self.0.iter().map(|id| id.cast_const()).collect()
    }
}

impl Drop for Ids {
    fn drop(&mut self) {
        for id in &self.0 {
            // SAFETY: created by ILCreateFromPathW and freed once.
            unsafe { ILFree(Some(*id)) };
        }
    }
}

pub fn array(paths: &[PathBuf]) -> Result<IShellItemArray> {
    let ids = Ids::new(paths);
    // SAFETY: the ids are alive during the call, which copies them.
    unsafe { SHCreateShellItemArrayFromIDLists(&ids.as_slice()) }
}

// The Recycle Bin.

pub fn name_of(item: &IShellItem, kind: SIGDN) -> Result<String> {
    // SAFETY: the string is copied, then released as GetDisplayName requires.
    unsafe {
        let text = item.GetDisplayName(kind)?;
        let name = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Ok(name)
    }
}

fn recycled() -> Result<Vec<(IShellItem, Entry)>> {
    let mut found = Vec::new();
    // SAFETY: COM is initialized on this thread, and every out-pointer is valid for its call.
    unsafe {
        let (mut origin, mut deleted) = Default::default();
        PSGetPropertyKeyFromName(w!("System.Recycle.DeletedFrom"), &mut origin)?;
        PSGetPropertyKeyFromName(w!("System.Recycle.DateDeleted"), &mut deleted)?;
        let bin: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = bin.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut next = [None];
            if items.Next(&mut next, None).is_err() {
                break;
            }
            let [Some(item)] = next else { break };
            let path = PathBuf::from(name_of(&item, SIGDN_DESKTOPABSOLUTEPARSING)?);
            let details: IShellItem2 = windows::core::Interface::cast(&item)?;
            let origin = details.GetString(&origin).map(|text| {
                let copy = String::from_utf16_lossy(text.as_wide());
                CoTaskMemFree(Some(text.0.cast()));
                copy
            });
            let when = details.GetFileTime(&deleted).unwrap_or_default();
            let metadata = std::fs::metadata(&path).ok();
            let entry = Entry {
                name: with_extension(name_of(&item, SIGDN_NORMALDISPLAY)?, &path),
                is_dir: metadata.as_ref().is_some_and(|metadata| metadata.is_dir()),
                size: metadata.map_or(0, |metadata| metadata.len()),
                modified: u64::from(when.dwHighDateTime) << 32 | u64::from(when.dwLowDateTime),
                created: 0,
                is_shell: false,
                hidden: false,
                origin: origin.ok(),
                path,
            };
            found.push((item, entry));
        }
    }
    Ok(found)
}

/// Windows may hide the extension in the name, but not in the path.
fn with_extension(name: String, path: &Path) -> String {
    // Some versions of Windows give the whole original path.
    let name = name.rsplit('\\').next().unwrap_or(&name).to_owned();
    match path.extension().and_then(OsStr::to_str) {
        Some(extension)
            if !name.to_lowercase().ends_with(&format!(".{}", extension.to_lowercase())) =>
        {
            format!("{name}.{extension}")
        }
        _ => name,
    }
}

pub fn recycle_bin() -> Result<Vec<Entry>> {
    Ok(recycled()?.into_iter().map(|(_, entry)| entry).collect())
}

/// Puts the chosen entries back where they came from.
fn restore(wanted: impl Fn(&Entry) -> bool) -> Result<()> {
    for (item, entry) in recycled()? {
        let origin = entry.origin.as_deref().filter(|origin| !origin.is_empty());
        let Some(origin) = origin.filter(|_| wanted(&entry)) else { continue };
        std::fs::create_dir_all(origin)?;
        // SAFETY: the interface is alive.
        let menu: IContextMenu = unsafe { item.BindToHandler(None, &BHID_SFUIObject)? };
        crate::shellmenu::invoke_verb(&menu, "undelete")?;
    }
    Ok(())
}

/// Deletes entries of the Recycle Bin for good, without asking again.
fn purge(wanted: impl Fn(&Entry) -> bool) -> Result<()> {
    let chosen: Vec<_> = recycled()?.into_iter().filter(|(_, entry)| wanted(entry)).collect();
    if chosen.is_empty() {
        return Ok(());
    }
    // SAFETY: all interfaces are alive.
    unsafe {
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(FOF_NOCONFIRMATION)?;
        for (item, _) in &chosen {
            work.DeleteItem(item, None)?;
        }
        work.PerformOperations()
    }
}

// Archives.

/// Windows brings its own `tar`, which also reads and writes ZIP.
fn tar() -> Command {
    const NO_WINDOW: u32 = 0x0800_0000;
    let windows = std::env::var_os("SystemRoot").unwrap_or_default();
    let mut command = Command::new(Path::new(&windows).join(r"System32\tar.exe"));
    command.creation_flags(NO_WINDOW);
    command
}

fn finish(mut command: Command) -> Result<()> {
    let output = command.output()?;
    if output.status.success() {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(std::io::Error::other(message).into())
}

// The clipboard.

/// Files on the clipboard, and whether they were cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    pub items: Vec<PathBuf>,
    pub cut: bool,
}

fn effect_format() -> u32 {
    // SAFETY: a static string.
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
}

/// Puts files on the clipboard the way File Explorer does, for every program that takes files.
pub fn set_clipboard(clip: &Clip) -> Result<()> {
    let clipboard = Clipboard::open()?;
    clipboard.clear()?;
    clipboard.put(CF_HDROP, &encode_files(&clip.items))?;
    let effect = if clip.cut { MOVE } else { COPY };
    clipboard.put(effect_format(), &effect.to_le_bytes())
}

pub fn clipboard() -> Option<Clip> {
    let clipboard = Clipboard::open().ok()?;
    let items = decode_files(&clipboard.take(CF_HDROP)?)?;
    let effect = clipboard.take(effect_format());
    let cut = effect
        .and_then(|bytes| bytes.first_chunk::<4>().map(|bytes| u32::from_le_bytes(*bytes)))
        .is_some_and(|effect| effect & MOVE != 0);
    (!items.is_empty()).then_some(Clip { items, cut })
}

/// Puts things on the clipboard that are no files.
pub fn copy_shell(items: &[PathBuf]) -> Result<()> {
    // SAFETY: OLE is initialized on this thread, and the interface is alive.
    unsafe {
        let data: windows::Win32::System::Com::IDataObject =
            array(items)?.BindToHandler(None, &BHID_DataObject)?;
        OleSetClipboard(&data)
    }
}

/// Whether [`copy_shell`], or File Explorer, has put something there.
pub fn shell_on_clipboard() -> bool {
    // SAFETY: a constant string.
    unsafe {
        let format = RegisterClipboardFormatW(w!("Shell IDList Array"));
        windows::Win32::System::DataExchange::IsClipboardFormatAvailable(format).is_ok()
    }
}

pub fn clear_clipboard() {
    if let Err(error) = Clipboard::open().and_then(|clipboard| clipboard.clear()) {
        tracing::debug!(%error, "could not clear the clipboard");
    }
}

/// `DROPFILES`: a header of 20 bytes, then names ending in NUL, then one more NUL.
fn encode_files(items: &[PathBuf]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for value in [20u32, 0, 0, 0, 1] {
        bytes.extend(value.to_le_bytes());
    }
    for item in items {
        bytes.extend(item.as_os_str().encode_wide().chain([0]).flat_map(u16::to_le_bytes));
    }
    bytes.extend([0, 0]);
    bytes
}

fn decode_files(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let start = u32::from_le_bytes(*bytes.first_chunk::<4>()?) as usize;
    let wide = bytes.get(16..20)? != [0; 4];
    let names = bytes.get(start..)?;
    if !wide {
        return None; // programs from before Windows NT
    }
    let units: Vec<u16> =
        names.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    let items = units
        .split(|&unit| unit == 0)
        .take_while(|name| !name.is_empty())
        .map(|name| {
            PathBuf::from(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(
                name,
            ))
        })
        .collect();
    Some(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder in the temporary directory, removed at the end.
    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(name: &str) -> Self {
            // SAFETY: COM for this test thread.
            let _ = unsafe { OleInitialize(None) };
            let path = std::env::temp_dir().join(format!("rs-files-{name}-{}", std::process::id()));
            std::fs::create_dir_all(path.join("to")).unwrap();
            Self(path)
        }

        fn file(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, name).unwrap();
            path
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn files_survive_the_clipboard_format() {
        let items = vec![PathBuf::from(r"C:\a b\c.txt"), PathBuf::from(r"D:\صور\é.png")];
        assert_eq!(decode_files(&encode_files(&items)), Some(items));
        assert_eq!(decode_files(&[1, 2, 3]), None);
    }

    #[test]
    fn copy_move_rename_and_undo() {
        let sandbox = Sandbox::new("move");
        let to = sandbox.0.join("to");
        let first = sandbox.file("مرحبا.txt");

        let undo = run(Operation::Copy { items: vec![first.clone()], to: to.clone() }).unwrap();
        assert!(first.exists() && to.join("مرحبا.txt").exists());
        assert_eq!(undo, Some(Undo::Created(vec![to.join("مرحبا.txt")])));

        let second = sandbox.file("b.txt");
        let undo = run(Operation::Move { items: vec![second.clone()], to: to.clone() }).unwrap();
        assert!(!second.exists() && to.join("b.txt").exists());
        run(Operation::Undo(undo.unwrap())).unwrap();
        assert!(second.exists() && !to.join("b.txt").exists());

        let undo = run(Operation::Rename { item: second.clone(), name: "c.txt".into() }).unwrap();
        assert!(sandbox.0.join("c.txt").exists() && !second.exists());
        run(Operation::Undo(undo.unwrap())).unwrap();
        assert!(second.exists());

        // A copy into the same folder gets a new name.
        let folder = sandbox.0.clone();
        run(Operation::Copy { items: vec![second.clone()], to: folder.clone() }).unwrap();
        let copies = std::fs::read_dir(&folder).unwrap().flatten();
        let copies = copies.filter(|item| item.file_name().to_string_lossy().starts_with("b"));
        assert_eq!(copies.count(), 2);
    }

    /// Puts one small file of its own into the Recycle Bin and takes it out again.
    #[test]
    fn recycle_and_restore() {
        let sandbox = Sandbox::new("recycle");
        let file = sandbox.file("back again.txt");
        let undo = run(Operation::Recycle(vec![file.clone()])).unwrap().unwrap();
        assert!(!file.exists());
        run(Operation::Undo(undo)).unwrap();
        assert!(file.exists(), "not restored");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "back again.txt");
        // And once more, for good this time.
        run(Operation::Recycle(vec![file.clone()])).unwrap();
        let folder = long_path(&sandbox.0).display().to_string();
        let ours = |entry: &Entry| entry.origin.as_deref() == Some(folder.as_str());
        let paths: Vec<PathBuf> =
            recycle_bin().unwrap().into_iter().filter(ours).map(|entry| entry.path).collect();
        assert_eq!(paths.len(), 1);
        run(Operation::Purge(paths)).unwrap();
        assert!(!recycle_bin().unwrap().iter().any(ours));
    }

    #[test]
    fn archives_round_trip() {
        let sandbox = Sandbox::new("zip");
        let files = vec![sandbox.file("one.txt"), sandbox.file("-two.txt")];
        let archive = sandbox.0.join("x.zip");
        run(Operation::Compress { items: files, archive: archive.clone() }).unwrap();
        let out = sandbox.0.join("out");
        run(Operation::Extract { archive, to: out.clone() }).unwrap();
        assert_eq!(std::fs::read_to_string(out.join("one.txt")).unwrap(), "one.txt");
        assert!(out.join("-two.txt").exists());
    }
}
