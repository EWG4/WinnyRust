//! Copying, moving, deleting and the clipboard. What [`transfer`] cannot do is done with Windows'
//! own machinery, such as its Recycle Bin, but without its windows: questions and progress are ours.

use std::{
    ffi::OsStr,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, atomic::Ordering},
};

use rs_ui::clipboard::Clipboard;
use windows::{
    Win32::{
        Foundation::E_ABORT,
        Storage::FileSystem::{GetDriveTypeW, GetLongPathNameW},
        System::{
            Com::{
                CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile,
            },
            DataExchange::RegisterClipboardFormatW,
            Ole::{OleGetClipboard, OleInitialize, OleSetClipboard, OleUninitialize},
        },
        UI::Shell::{
            BHID_DataObject, BHID_EnumItems, COPYENGINE_E_USER_CANCELLED, Common::ITEMIDLIST,
            FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR,
            FOF_NOERRORUI, FOF_RENAMEONCOLLISION, FOF_SILENT, FOFX_ADDUNDORECORD,
            FOFX_RECYCLEONDELETE, FOFX_REQUIREELEVATION, FOFX_SHOWELEVATIONPROMPT,
            FOLDERID_RecycleBinFolder, FileOperation, IEnumShellItems, IFileOperation,
            IFileOperationProgressSink, IFileOperationProgressSink_Impl, ILCreateFromPathW, ILFree,
            IShellItem, IShellItem2, IShellItemArray, IShellLinkW, KF_FLAG_DEFAULT,
            PropertiesSystem::PSGetPropertyKeyFromName, SHCreateShellItemArrayFromDataObject,
            SHCreateShellItemArrayFromIDLists, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI,
            SHEmptyRecycleBinW, SHGetIDListFromObject, SHGetKnownFolderItem, SHParseDisplayName,
            SIGDN, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY, ShellLink,
            TSF_DELETE_RECYCLE_IF_POSSIBLE,
        },
    },
    core::{Error, HRESULT, HSTRING, Interface, PCWSTR, Ref, Result, implement, w},
};

use crate::{
    cards::{self, Asks, Look, Question, User},
    entry::Entry,
    transfer::{self, Left, Progress, Trouble, Work, ask_about_trouble},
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
    /// For good, after a question.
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

    /// What tells how far it is, if it may take a while.
    pub fn progress(&self) -> Option<Arc<Progress>> {
        let new = |work, to: &Path, files: usize| {
            let progress = Progress::new(work, to.into());
            progress.files.store(files, Ordering::Relaxed);
            Some(Arc::new(progress))
        };
        let nowhere = Path::new("");
        match self {
            Self::Copy { to, .. } | Self::PasteShell { to } => new(Work::Copy, to, 0),
            Self::Move { to, .. } => new(Work::Move, to, 0),
            Self::Recycle(items) => new(Work::Recycle, nowhere, items.len()),
            Self::Delete(items) | Self::Purge(items) => new(Work::Delete, nowhere, items.len()),
            Self::EmptyRecycleBin => new(Work::Delete, nowhere, 0),
            Self::Restore(items) => new(Work::Restore, nowhere, items.len()),
            Self::Undo(Undo::Moved(pairs)) => {
                new(Work::Move, pairs.first()?.0.parent().unwrap_or(nowhere), 0)
            }
            Self::Undo(Undo::Created(items)) => new(Work::Recycle, nowhere, items.len()),
            Self::Undo(Undo::Recycled(items)) => new(Work::Restore, nowhere, items.len()),
            _ => None,
        }
    }
}

/// What a new file starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contents {
    Bytes(Vec<u8>),
    CopyOf(PathBuf),
}

/// Runs on a thread of its own, with a card in the corner of the screen that tells how far it is.
pub fn start(
    operation: Operation,
    done: impl FnOnce(Result<Option<Undo>>) + Send + 'static,
) -> Option<Arc<Progress>> {
    let progress = operation.progress();
    if let Some(progress) = &progress {
        cards::watch(progress);
    }
    start_watched(operation, progress.clone(), move |result| {
        if let Err(error) = &result {
            // Nobody else has a place to say it.
            User.ask(&Question {
                glyph: '\u{E7BA}',
                title: "That did not work".into(),
                text: error.message().trim().to_owned(),
                files: Vec::new(),
                rest: None,
                choices: vec![("OK".into(), Look::Main)],
            });
        }
        done(result);
    });
    progress
}

/// The same for one whose progress the caller shows.
pub fn start_watched(
    operation: Operation,
    progress: Option<Arc<Progress>>,
    done: impl FnOnce(Result<Option<Undo>>) + Send + 'static,
) {
    let spawned = std::thread::Builder::new().name("operation".into()).spawn(move || {
        // OLE rather than COM, for the clipboard.
        // SAFETY: for this thread; paired with OleUninitialize below.
        let com = unsafe { OleInitialize(None) };
        let known = progress.clone().or_else(|| operation.progress());
        let known = known.unwrap_or_else(|| Arc::new(Progress::new(Work::Copy, PathBuf::new())));
        let result = run_with(operation, &known, &User);
        known.finished.store(true, Ordering::Relaxed);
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
    let progress = operation.progress();
    let progress = progress.unwrap_or_else(|| Arc::new(Progress::new(Work::Copy, PathBuf::new())));
    run_with(operation, &progress, &User)
}

fn problem(text: impl Into<String>) -> Error {
    std::io::Error::other(text.into()).into()
}

pub fn run_with(
    operation: Operation,
    progress: &Arc<Progress>,
    asker: &dyn Asks,
) -> Result<Option<Undo>> {
    match operation {
        Operation::Copy { items, to } => {
            let target = |item: &PathBuf| {
                let target = to.join(item.file_name()?);
                // A copy next to the original gets another name.
                let beside = item.parent() == Some(&to);
                Some((item.clone(), if beside { transfer::copy_name(&target) } else { target }))
            };
            let plan = items.iter().filter_map(target).collect();
            let created: Vec<_> =
                transfer(plan, progress, asker)?.into_iter().map(|(_, to)| to).collect();
            Ok((!created.is_empty()).then_some(Undo::Created(created)))
        }
        Operation::Move { items, to } => {
            let target = |item: &PathBuf| Some((item.clone(), to.join(item.file_name()?)));
            let moved = transfer(items.iter().filter_map(target).collect(), progress, asker)?;
            Ok((!moved.is_empty()).then_some(Undo::Moved(moved)))
        }
        Operation::Rename { item: path, name } => {
            let target = path.with_file_name(&name);
            let same = path.as_os_str().to_string_lossy().to_lowercase()
                == target.as_os_str().to_string_lossy().to_lowercase();
            if !same && is_there(&target) {
                return Err(problem(format!("There is already something called {name} here")));
            }
            let progress = Arc::new(Progress::new(Work::Move, PathBuf::new()));
            let moved = transfer(vec![(path, target)], &progress, asker)?;
            Ok((!moved.is_empty()).then_some(Undo::Moved(moved)))
        }
        Operation::RenameAll { items, stem } => {
            let pairs = numbered(&items, &stem);
            // SAFETY: as above.
            perform(FOF_RENAMEONCOLLISION, progress, |work| unsafe {
                for (from, to) in &pairs {
                    let name = HSTRING::from(to.file_name().unwrap_or_default());
                    work.RenameItem(&item(from)?, &name, None)?;
                }
                Ok(())
            })?
            .into_result()?;
            let moved: Vec<_> =
                pairs.into_iter().filter(|(from, to)| !from.exists() && to.exists()).collect();
            Ok((!moved.is_empty()).then_some(Undo::Moved(moved)))
        }
        Operation::PasteShell { to } => {
            // SAFETY: OLE is initialized on this thread; all interfaces are alive.
            perform(FOF_RENAMEONCOLLISION, progress, |work| unsafe {
                let items: IShellItemArray =
                    SHCreateShellItemArrayFromDataObject(&OleGetClipboard()?)?;
                work.CopyItems(&items, &item(&to)?)
            })?
            .into_result()?;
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
        Operation::Recycle(items) => recycle(items, progress, asker),
        Operation::Delete(items) => {
            if ask_to_delete(&items, "Nothing brings it back.", progress, asker) {
                delete(items, progress, asker)?;
            }
            Ok(None)
        }
        Operation::Restore(items) => {
            restore(progress, |entry| items.contains(&entry.path))?;
            Ok(None)
        }
        Operation::Purge(items) => {
            purge(progress, |entry| items.contains(&entry.path))?;
            Ok(None)
        }
        Operation::EmptyRecycleBin => {
            // The user has confirmed in our own window.
            // SAFETY: a null path means all drives.
            unsafe {
                SHEmptyRecycleBinW(
                    None,
                    PCWSTR::null(),
                    SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI,
                )?;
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
        Operation::Undo(undo) => take_back(undo, progress, asker),
    }
}

/// Ours as far as it goes, and then Windows for what is left. Returns what can be taken back.
fn transfer(
    plan: Vec<(PathBuf, PathBuf)>,
    progress: &Arc<Progress>,
    asker: &dyn Asks,
) -> Result<Vec<(PathBuf, PathBuf)>> {
    let moving = progress.work == Work::Move;
    let outcome = transfer::run(plan, progress, asker);
    let mut pairs = outcome.done;
    for (replace, admin) in [(false, false), (true, false), (false, true), (true, true)] {
        let wanted = |left: &&Left| left.replace == replace && left.admin == admin;
        let mut rest: Vec<Left> = outcome.left.iter().filter(wanted).cloned().collect();
        let new: Vec<_> = rest.iter().filter(|left| !is_there(&left.to)).cloned().collect();
        let mut with_rights = admin;
        while !rest.is_empty() && !progress.cancelled.load(Ordering::Relaxed) {
            let mut flags = if replace { FILEOPERATION_FLAGS(0) } else { FOF_RENAMEONCOLLISION };
            if with_rights {
                flags |= FOFX_REQUIREELEVATION | FOFX_SHOWELEVATIONPROMPT;
            }
            // SAFETY: all interfaces are alive.
            let found = perform(flags | FOF_ALLOWUNDO, progress, |work| unsafe {
                for Left { from, to, .. } in &rest {
                    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
                        continue;
                    };
                    let (folder, name) = (item(folder)?, HSTRING::from(name));
                    if moving {
                        work.MoveItem(&item(from)?, &folder, &name, None)?;
                    } else {
                        work.CopyItem(&item(from)?, &folder, &name, None)?;
                    }
                }
                Ok(())
            });
            let failed = match found {
                Ok(found) => found.failed,
                Err(error) => vec![(rest[0].from.clone(), error)],
            };
            if failed.is_empty() {
                break;
            }
            match ask_about_trouble(&failed, progress, asker) {
                Trouble::Retry => {}
                Trouble::Admin => with_rights = true,
                Trouble::Skip => break,
            }
            rest.retain(|left| failed.iter().any(|(path, _)| path.starts_with(&left.from)));
        }
        pairs.extend(new.into_iter().map(|left| (left.from, left.to)));
    }
    pairs.retain(|(from, to)| is_there(to) && !(moving && is_there(from) && !same_file(from, to)));
    Ok(pairs)
}

/// After a change from small to large letters, both names lead to the same file.
fn same_file(from: &Path, to: &Path) -> bool {
    let lower = |path: &Path| path.as_os_str().to_string_lossy().to_lowercase();
    lower(from) == lower(to)
}

/// Also a link that leads nowhere.
fn is_there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn ask_to_delete(items: &[PathBuf], why: &str, progress: &Progress, asker: &dyn Asks) -> bool {
    let title = match items {
        [one] => {
            let name = one.file_name().unwrap_or(one.as_os_str());
            format!("Delete \u{201c}{}\u{201d} for good?", name.display())
        }
        _ => format!("Delete {} items for good?", items.len()),
    };
    let question = Question {
        glyph: '\u{E74D}',
        title,
        text: why.into(),
        files: Vec::new(),
        rest: None,
        choices: vec![("Delete".into(), Look::Danger), ("Cancel".into(), Look::Plain)],
    };
    progress.ask(asker, &question).choice == 0
}

/// For good. The user has agreed.
fn delete(mut items: Vec<PathBuf>, progress: &Arc<Progress>, asker: &dyn Asks) -> Result<()> {
    let mut rights = FILEOPERATION_FLAGS(0);
    loop {
        // SAFETY: all interfaces are alive.
        let found = perform(rights, progress, |work| unsafe { work.DeleteItems(&array(&items)?) })?;
        items.retain(|item| is_there(item));
        if items.is_empty() || progress.cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        rights = match ask_about_trouble(&found.or_all(&items), progress, asker) {
            Trouble::Retry => FILEOPERATION_FLAGS(0),
            Trouble::Admin => FOFX_REQUIREELEVATION | FOFX_SHOWELEVATIONPROMPT,
            Trouble::Skip => return Ok(()),
        };
    }
}

/// Drives in the network have no Recycle Bin. Which files are too large for one, Windows tells.
fn has_bin(path: &Path) -> bool {
    const REMOTE: u32 = 4;
    let Some(std::path::Component::Prefix(prefix)) = path.components().next() else { return true };
    let root = format!("{}\\", prefix.as_os_str().display());
    // SAFETY: the string outlives the call.
    !root.starts_with(r"\\") && unsafe { GetDriveTypeW(&HSTRING::from(root)) } != REMOTE
}

fn recycle(
    items: Vec<PathBuf>,
    progress: &Arc<Progress>,
    asker: &dyn Asks,
) -> Result<Option<Undo>> {
    // The Recycle Bin remembers long names, whatever we were given.
    let (fit, mut unfit): (Vec<PathBuf>, Vec<PathBuf>) =
        items.into_iter().partition(|item| has_bin(item));
    let known: Vec<(PathBuf, PathBuf)> =
        fit.iter().map(|item| (long_path(item), item.clone())).collect();
    let mut rest = fit;
    let mut rights = FILEOPERATION_FLAGS(0);
    let mut why = "There is no Recycle Bin for this place, so nothing brings it back.";
    while !rest.is_empty() && !progress.cancelled.load(Ordering::Relaxed) {
        let flags = rights | FOF_ALLOWUNDO | FOFX_ADDUNDORECORD | FOFX_RECYCLEONDELETE;
        // SAFETY: all interfaces are alive.
        let found = perform(flags, progress, |work| unsafe { work.DeleteItems(&array(&rest)?) })?;
        rest.retain(|item| is_there(item));
        if !found.unfit.is_empty() {
            why = "It does not fit into the Recycle Bin, so nothing brings it back.";
            let named =
                |item: &PathBuf| found.unfit.iter().any(|path| same_file(path, &long_path(item)));
            let (too_large, others): (Vec<_>, Vec<_>) = rest.into_iter().partition(named);
            // Whatever it is, it does not go there by asking again.
            let nothing = too_large.is_empty();
            unfit.extend(too_large);
            rest = others;
            if nothing {
                unfit.append(&mut rest);
            }
            continue;
        }
        if rest.is_empty() {
            break;
        }
        rights = match ask_about_trouble(&found.or_all(&rest), progress, asker) {
            Trouble::Retry => FILEOPERATION_FLAGS(0),
            Trouble::Admin => FOFX_REQUIREELEVATION | FOFX_SHOWELEVATIONPROMPT,
            Trouble::Skip => break,
        };
    }
    let kept = |item: &PathBuf| is_there(item) || unfit.contains(item);
    let gone: Vec<PathBuf> =
        known.into_iter().filter(|(_, item)| !kept(item)).map(|(known, _)| known).collect();
    if !unfit.is_empty() && ask_to_delete(&unfit, why, progress, asker) {
        delete(unfit, progress, asker)?;
    }
    Ok((!gone.is_empty()).then_some(Undo::Recycled(gone)))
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
fn take_back(undo: Undo, progress: &Arc<Progress>, asker: &dyn Asks) -> Result<Option<Undo>> {
    match undo {
        Undo::Moved(pairs) => {
            let plan = pairs.into_iter().map(|(from, to)| (to, from)).collect();
            let moved = transfer(plan, progress, asker)?;
            Ok((!moved.is_empty()).then_some(Undo::Moved(moved)))
        }
        // To the Recycle Bin: something may have been added since.
        Undo::Created(items) => recycle(items, progress, asker),
        Undo::Recycled(items) => {
            let wanted: Vec<String> =
                items.iter().map(|item| item.display().to_string().to_lowercase()).collect();
            restore(progress, |entry| {
                let origin = entry.origin.as_deref().unwrap_or_default();
                let path = Path::new(origin).join(&entry.name).display().to_string();
                wanted.contains(&path.to_lowercase())
            })?;
            Ok(Some(Undo::Created(items)))
        }
    }
}

/// What Windows tells while it works.
#[derive(Default)]
struct Found {
    failed: Vec<(PathBuf, Error)>,
    /// What would not go to the Recycle Bin but be lost.
    unfit: Vec<PathBuf>,
    /// The whole thing.
    result: Option<Error>,
}

impl Found {
    fn into_result(self) -> Result<()> {
        let first = self.failed.into_iter().next().map(|(_, error)| error);
        first.or(self.result).map_or(Ok(()), Err)
    }

    /// What failed, or everything that is left if Windows says nothing.
    fn or_all(self, left: &[PathBuf]) -> Vec<(PathBuf, Error)> {
        if !self.failed.is_empty() {
            return self.failed;
        }
        let error = self.result.unwrap_or_else(|| problem("Windows does not say why."));
        left.iter().map(|path| (path.clone(), error.clone())).collect()
    }
}

/// Hears of every step.
#[implement(IFileOperationProgressSink)]
struct Sink {
    progress: Arc<Progress>,
    found: Arc<Mutex<Found>>,
    recycles: bool,
}

fn path_of(item: Ref<IShellItem>) -> PathBuf {
    let name = item.ok().and_then(|item| name_of(item, SIGDN_DESKTOPABSOLUTEPARSING));
    name.map(PathBuf::from).unwrap_or_default()
}

impl Sink {
    fn before(&self) -> Result<()> {
        if self.progress.go_on() { Ok(()) } else { Err(COPYENGINE_E_USER_CANCELLED.into()) }
    }

    fn after(&self, item: Ref<IShellItem>, result: HRESULT) -> Result<()> {
        if result.is_err() && result != COPYENGINE_E_USER_CANCELLED && result != E_ABORT {
            let path = path_of(item);
            if let Ok(mut found) = self.found.lock() {
                found.failed.push((path, result.into()));
            }
        }
        Ok(())
    }
}

impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }

    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }

    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        self.before()
    }

    fn PostRenameItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: &PCWSTR,
        result: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        self.after(item, result)
    }

    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        self.before()
    }

    fn PostMoveItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        result: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        self.after(item, result)
    }

    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        self.before()
    }

    fn PostCopyItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        result: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        self.after(item, result)
    }

    fn PreDeleteItem(&self, flags: u32, item: Ref<IShellItem>) -> Result<()> {
        if self.recycles && flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            // It would be gone for good, and nobody has agreed to that.
            let path = path_of(item);
            if let Ok(mut found) = self.found.lock() {
                found.unfit.push(path);
            }
            return Err(E_ABORT.into());
        }
        self.before()
    }

    fn PostDeleteItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        result: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        self.after(item, result)
    }

    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }

    fn UpdateProgress(&self, total: u32, done: u32) -> Result<()> {
        if total > 0 {
            let share = (u64::from(done) * 1000 / u64::from(total)).min(1000);
            self.progress.windows.store(share as u32, Ordering::Relaxed);
        }
        Ok(())
    }

    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

/// Lets Windows do it without any window of its own. The error is only about what was asked for;
/// what became of it is in the answer.
fn perform(
    flags: FILEOPERATION_FLAGS,
    progress: &Arc<Progress>,
    queue: impl FnOnce(&IFileOperation) -> Result<()>,
) -> Result<Found> {
    let quiet = FOF_SILENT | FOF_NOERRORUI | FOF_NOCONFIRMATION | FOF_NOCONFIRMMKDIR;
    let found = Arc::new(Mutex::new(Found::default()));
    let sink: IFileOperationProgressSink = Sink {
        progress: Arc::clone(progress),
        found: Arc::clone(&found),
        recycles: flags.contains(FOFX_RECYCLEONDELETE),
    }
    .into();
    // SAFETY: plain COM calls with valid arguments.
    let result = unsafe {
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(flags | quiet)?;
        let cookie = work.Advise(&sink)?;
        queue(&work)?;
        let result = work.PerformOperations();
        let _ = work.Unadvise(cookie);
        result
    };
    let mut found = found.lock().map(|mut found| std::mem::take(&mut *found)).unwrap_or_default();
    found.result = result.err().filter(|_| !progress.cancelled.load(Ordering::Relaxed));
    if let Some(error) = &found.result {
        tracing::info!(%error, "stopped early");
    }
    Ok(found)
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
fn restore(progress: &Arc<Progress>, wanted: impl Fn(&Entry) -> bool) -> Result<()> {
    let chosen: Vec<_> = recycled()?.into_iter().filter(|(_, entry)| wanted(entry)).collect();
    if chosen.is_empty() {
        return Ok(());
    }
    // SAFETY: all interfaces are alive.
    let found = perform(FOF_RENAMEONCOLLISION, progress, |work| unsafe {
        for (found, entry) in &chosen {
            let origin = entry.origin.as_deref().filter(|origin| !origin.is_empty());
            let Some(origin) = origin else { continue };
            std::fs::create_dir_all(origin)?;
            work.MoveItem(found, &item(Path::new(origin))?, &HSTRING::from(&*entry.name), None)?;
        }
        Ok(())
    })?;
    found.into_result()
}

/// Deletes entries of the Recycle Bin for good, without asking again.
fn purge(progress: &Arc<Progress>, wanted: impl Fn(&Entry) -> bool) -> Result<()> {
    let chosen: Vec<_> = recycled()?.into_iter().filter(|(_, entry)| wanted(entry)).collect();
    if chosen.is_empty() {
        return Ok(());
    }
    // SAFETY: all interfaces are alive.
    let found = perform(FILEOPERATION_FLAGS(0), progress, |work| unsafe {
        chosen.iter().try_for_each(|(found, _)| work.DeleteItem(found, None))
    })?;
    found.into_result()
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

pub fn decode_files(bytes: &[u8]) -> Option<Vec<PathBuf>> {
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

    /// Nothing is gone for good without a yes, and nothing overwrites what came in between.
    #[test]
    fn deleting_and_restoring_ask_or_step_aside() {
        let sandbox = Sandbox::new("delete");
        let file = sandbox.file("gone.txt");
        let say = |choice| move |_: &Question| cards::Answer { choice, rest: false };
        let go = |answer: &dyn Asks| {
            let operation = Operation::Delete(vec![file.clone()]);
            let progress = operation.progress().unwrap();
            run_with(operation, &progress, answer).unwrap();
            file.exists()
        };
        assert!(go(&say(1)), "the user said no");
        assert!(!go(&say(0)));

        std::fs::write(&file, "old").unwrap();
        let undo = run(Operation::Recycle(vec![file.clone()])).unwrap().unwrap();
        std::fs::write(&file, "new").unwrap();
        run(Operation::Undo(undo)).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        let count = std::fs::read_dir(&sandbox.0).unwrap().count();
        assert_eq!(count, 3, "the folder, the new file and the old one with another name");
        assert!(run(Operation::Rename { item: file, name: "to".into() }).is_err());
        assert!(!has_bin(Path::new(r"\\server\share\a.txt")) && has_bin(&sandbox.0));
    }

    /// A folder with a link in it goes through Windows, which must not show anything.
    #[test]
    fn windows_helps_without_a_word() {
        let sandbox = Sandbox::new("link");
        let tree = sandbox.0.join("tree");
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(tree.join("a.txt"), "a").unwrap();
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([tree.join("link"), sandbox.0.join("to")])
            .output();
        assert!(made.unwrap().status.success());
        let to = sandbox.0.join("to");
        run(Operation::Move { items: vec![tree.clone()], to: to.clone() }).unwrap();
        assert!(!tree.exists() && to.join(r"tree\a.txt").exists());
        let copy = sandbox.0.join("copy");
        std::fs::create_dir(&copy).unwrap();
        run(Operation::Copy { items: vec![to.join("tree")], to: copy.clone() }).unwrap();
        assert_eq!(std::fs::read_to_string(copy.join(r"tree\a.txt")).unwrap(), "a");
        std::fs::remove_dir(to.join(r"tree\link")).unwrap();
        let _ = std::fs::remove_dir(copy.join(r"tree\link"));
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
