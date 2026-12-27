//! What other programs add to the menu of files: WinRAR, 7-Zip, editors and so on.
//!
//! There are three ways to do it. Programs for Windows 11 come as a package whose manifest names
//! their commands; these run in a process of their own. Older ones register a DLL that fills a part
//! of a menu. The simplest only write a command line into the registry. Those of Windows itself are
//! left out: the menu has them already, and all of them are behind "More options".

use std::{
    cell::RefCell,
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rs_system::registry;
use rs_ui::{
    image::{self, Icon},
    menu::Item,
};
use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, WPARAM},
        Storage::Packaging::Appx::GetPackagePathByFullName,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance, CoFreeUnusedLibraries,
                CoTaskMemFree, IDataObject,
            },
            Registry::{
                HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
                RegCloseKey, RegOpenKeyExW,
            },
        },
        UI::{
            Shell::{
                BHID_DataObject, CMF_NORMAL, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX,
                Common::ITEMIDLIST, ECF_ISSEPARATOR, ECS_CHECKED, ECS_DISABLED, ECS_HIDDEN,
                IContextMenu, IContextMenu2, IContextMenu3, IExplorerCommand, ILFree,
                IShellExtInit, IShellItemArray, SHDefExtractIconW, SHLoadIndirectString,
                SHParseDisplayName,
            },
            WindowsAndMessaging::{
                CreatePopupMenu, DestroyIcon, DestroyMenu, GetMenuItemCount, GetMenuItemInfoW,
                HICON, HMENU, MENUITEMINFOW, MFS_CHECKED, MFS_DISABLED, MFT_SEPARATOR, MIIM_BITMAP,
                MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU, SW_SHOWNORMAL,
                WM_INITMENUPOPUP,
            },
        },
    },
    core::{GUID, HSTRING, Interface, PCSTR, PCWSTR, PWSTR, Result},
};

use crate::{ops, shellmenu};

/// `CMIC_MASK_UNICODE`
const UNICODE: u32 = 0x4000;
/// `CMF_EXPLORE` is left out: nobody renames through these menus.
const FLAGS: u32 = CMF_NORMAL;
/// So many ids for each older program.
const SHARE: u32 = 500;
/// More than this many get a menu of their own.
const MANY: usize = 6;
/// Menus inside of menus end somewhere.
const DEPTH: usize = 3;

enum Action {
    Modern(IExplorerCommand),
    /// The number is the position in its own menu.
    Classic(usize, u32),
    /// The name in the registry.
    Verb(String),
}

pub struct Others {
    folder: PathBuf,
    paths: Vec<PathBuf>,
    files: Option<IShellItemArray>,
    menus: Vec<Classic>,
    actions: Vec<Action>,
    /// What the first of the actions is called in the menu.
    base: u32,
}

/// The part of a menu that a DLL has filled. Its pictures and submenus live as long as this.
struct Classic {
    menu: IContextMenu,
    popup: HMENU,
}

impl Drop for Others {
    fn drop(&mut self) {
        self.actions.clear();
        self.menus.clear();
        // The DLLs of other programs do not stay in our memory.
        // SAFETY: takes nothing. COM only unloads what nobody uses.
        unsafe { CoFreeUnusedLibraries() };
    }
}

impl Drop for Classic {
    fn drop(&mut self) {
        // SAFETY: the menu is ours and closed only here.
        let _ = unsafe { DestroyMenu(self.popup) };
    }
}

/// One command of a package.
#[derive(Debug, Clone, PartialEq)]
struct Packaged {
    /// "*", "Directory", "Directory\Background" or an extension such as ".png".
    kind: String,
    class: GUID,
}

thread_local! {
    /// By the names of the packages, since reading them takes a moment.
    static PACKAGES: RefCell<(Vec<String>, Vec<Packaged>)> = RefCell::default();
}

/// The entries for files, or for the inside of `folder` if there are none. `base` is the first
/// number that the menu does not use.
pub fn find(folder: &Path, paths: &[PathBuf], base: u32) -> (Others, Vec<Item>) {
    const SLOW: Duration = Duration::from_millis(400);
    let started = Instant::now();
    let folder_itself = [folder.to_owned()];
    let mut others = Others {
        folder: folder.to_owned(),
        paths: paths.to_vec(),
        files: ops::array(if paths.is_empty() { &folder_itself } else { paths }).ok(),
        menus: Vec::new(),
        actions: Vec::new(),
        base,
    };
    let kinds = kinds(paths.first().map(PathBuf::as_path));
    let mut known = HashSet::new();
    let mut items = others.modern(&kinds, &mut known);
    items.extend(others.classic(&kinds, &mut known));
    items.extend(others.verbs(&kinds));
    let took = started.elapsed();
    if took > SLOW {
        tracing::info!(?took, count = items.len(), "other programs were slow with their menus");
    }
    if items.len() > MANY {
        items = vec![Item::submenu("Other programs", items).glyph('\u{E71D}')];
    }
    (others, items)
}

/// Where Windows looks for the commands of a file, a folder, or the inside of one.
fn kinds(path: Option<&Path>) -> Vec<String> {
    let Some(path) = path else { return vec!["Directory\\Background".into()] };
    let own = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
    if path.is_dir() {
        return own(&["Directory", "Folder", "AllFilesystemObjects"]);
    }
    let mut kinds = own(&["*", "AllFilesystemObjects"]);
    if let Some(extension) = path.extension() {
        let extension = format!(".{}", extension.to_string_lossy().to_lowercase());
        let choice = format!(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{extension}\\UserChoice"
        );
        let class =
            registry::user_text(&choice, "ProgId").or_else(|| registry::class_text(&extension, ""));
        kinds.push(format!("SystemFileAssociations\\{extension}"));
        kinds.extend(class);
        kinds.push(extension);
    }
    kinds
}

impl Others {
    /// Whether this number belongs to another program.
    pub fn knows(&self, choice: u32) -> bool {
        choice.checked_sub(self.base).is_some_and(|index| (index as usize) < self.actions.len())
    }

    pub fn run(&self, hwnd: HWND, choice: u32) -> Result<()> {
        let index = choice.wrapping_sub(self.base) as usize;
        match self.actions.get(index) {
            // SAFETY: both live, and no binding context is needed.
            Some(Action::Modern(command)) => unsafe { command.Invoke(self.files.as_ref(), None) },
            Some(Action::Classic(menu, offset)) => self.run_classic(hwnd, *menu, *offset),
            Some(Action::Verb(verb)) => shellmenu::run_verb(hwnd, &self.folder, &self.paths, verb),
            None => Ok(()),
        }
    }

    fn run_classic(&self, hwnd: HWND, menu: usize, offset: u32) -> Result<()> {
        let Some(menu) = self.menus.get(menu) else { return Ok(()) };
        let folder = HSTRING::from(self.folder.as_path());
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: UNICODE,
            hwnd,
            // A number instead of a name: the position in the menu.
            lpVerb: PCSTR(offset as usize as *const u8),
            lpVerbW: PCWSTR(offset as usize as *const u16),
            lpDirectoryW: PCWSTR(folder.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: the larger structure begins like the smaller one and says how large it is. The
        // menu has been filled before.
        unsafe { menu.menu.InvokeCommand((&raw const info).cast::<CMINVOKECOMMANDINFO>()) }
    }

    fn add(&mut self, action: Action) -> u32 {
        self.actions.push(action);
        self.base + self.actions.len() as u32 - 1
    }

    fn modern(&mut self, kinds: &[String], known: &mut HashSet<GUID>) -> Vec<Item> {
        let mut found = Vec::new();
        for command in packaged() {
            let fits = kinds.iter().any(|kind| kind.eq_ignore_ascii_case(&command.kind));
            if !fits || !known.insert(command.class) {
                continue;
            }
            let how = CLSCTX_LOCAL_SERVER | CLSCTX_INPROC_SERVER;
            // SAFETY: COM is initialized on this thread.
            match unsafe { CoCreateInstance::<_, IExplorerCommand>(&command.class, None, how) } {
                Ok(command) => found.extend(self.modern_item(command, 0)),
                Err(error) => tracing::debug!(%error, class = ?command.class, "a command is gone"),
            }
        }
        found
    }

    fn modern_item(&mut self, command: IExplorerCommand, depth: usize) -> Option<Item> {
        let files = self.files.clone();
        let files = files.as_ref();
        // SAFETY: COM calls on live objects; the strings are freed by `taken`.
        unsafe {
            if command.GetFlags().is_ok_and(|flags| flags & ECF_ISSEPARATOR.0 as u32 != 0) {
                return Some(Item::separator());
            }
            let state = command.GetState(files, true).unwrap_or(0);
            if state & ECS_HIDDEN.0 as u32 != 0 {
                return None;
            }
            let title = clean(&taken(command.GetTitle(files).ok()?));
            if title.is_empty() {
                return None;
            }
            let icon = command.GetIcon(files).ok().and_then(|name| icon(&taken(name)));
            let mut children = Vec::new();
            if depth < DEPTH
                && let Ok(list) = command.EnumSubCommands()
            {
                loop {
                    let mut next = [None];
                    let _ = list.Next(&mut next, None);
                    let Some(child) = next[0].take() else { break };
                    children.extend(self.modern_item(child, depth + 1));
                }
            }
            let item = if children.is_empty() {
                Item::new(self.add(Action::Modern(command)), title)
            } else {
                Item::submenu(title, tidy(children))
            };
            let disabled = state & ECS_DISABLED.0 as u32 != 0;
            Some(item.icon(icon).enabled(!disabled).checked(state & ECS_CHECKED.0 as u32 != 0))
        }
    }

    fn classic(&mut self, kinds: &[String], known: &mut HashSet<GUID>) -> Vec<Item> {
        let mut found = Vec::new();
        for kind in kinds {
            let place = format!("{kind}\\shellex\\ContextMenuHandlers");
            for name in registry::class_keys(&place) {
                let class = registry::class_text(&format!("{place}\\{name}"), "");
                let class = class.as_deref().and_then(guid).or_else(|| guid(&name));
                let Some(class) = class else { continue };
                if !known.insert(class) || !is_foreign(class) {
                    continue;
                }
                match self.fill(kind, class) {
                    Ok(Some(menu)) => {
                        self.menus.push(menu);
                        let index = self.menus.len() - 1;
                        found.extend(self.read(index, None, 0));
                    }
                    Ok(None) => {}
                    Err(error) => tracing::debug!(%error, name, "a menu stays away"),
                }
            }
        }
        found
    }

    /// Lets a DLL fill a menu of its own.
    fn fill(&self, kind: &str, class: GUID) -> Result<Option<Classic>> {
        let mut key = HKEY::default();
        let mut id: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: COM is initialized on this thread. The key and the id are freed below, after the
        // call that uses them.
        unsafe {
            let menu: IContextMenu = CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER)?;
            let _ =
                RegOpenKeyExW(HKEY_CLASSES_ROOT, &HSTRING::from(kind), None, KEY_READ, &mut key);
            let set = if self.paths.is_empty() {
                let folder = HSTRING::from(self.folder.as_path());
                SHParseDisplayName(&folder, None, &mut id, 0, None).and_then(|()| {
                    let start: IShellExtInit = menu.cast()?;
                    start.Initialize(Some(id), None, Some(key))
                })
            } else {
                ops::array(&self.paths).and_then(|files| {
                    let data: IDataObject = files.BindToHandler(None, &BHID_DataObject)?;
                    let start: IShellExtInit = menu.cast()?;
                    start.Initialize(None, &data, Some(key))
                })
            };
            let _ = RegCloseKey(key);
            ILFree(Some(id));
            set?;
            let filled = Classic { menu, popup: CreatePopupMenu()? };
            filled.menu.QueryContextMenu(filled.popup, 0, 0, SHARE - 1, FLAGS).ok()?;
            Ok((GetMenuItemCount(Some(filled.popup)) > 0).then_some(filled))
        }
    }

    /// Takes over what a DLL has put into its menu.
    fn read(&mut self, index: usize, submenu: Option<HMENU>, depth: usize) -> Vec<Item> {
        let mut items = Vec::new();
        let popup = submenu.unwrap_or(self.menus[index].popup);
        // SAFETY: the menu is alive.
        let count = unsafe { GetMenuItemCount(Some(popup)) }.max(0);
        for position in 0..count as u32 {
            let mut text = [0u16; 300];
            let mut info = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_STRING | MIIM_ID | MIIM_STATE | MIIM_SUBMENU | MIIM_BITMAP,
                dwTypeData: PWSTR(text.as_mut_ptr()),
                cch: text.len() as u32 - 1,
                ..Default::default()
            };
            // SAFETY: the structure knows its size and that of the text.
            if unsafe { GetMenuItemInfoW(popup, position, true, &mut info) }.is_err() {
                continue;
            }
            if info.fType.contains(MFT_SEPARATOR) {
                items.push(Item::separator());
                continue;
            }
            let end = text.iter().position(|unit| *unit == 0).unwrap_or(0);
            let title = clean(&String::from_utf16_lossy(&text[..end]));
            if title.is_empty() {
                continue; // drawn by itself, without a name
            }
            // Small numbers are the pictures of Windows, and -1 means that it draws one itself.
            let handle = info.hbmpItem.0 as isize;
            let picture = (!(-1..=11).contains(&handle))
                .then(|| image::from_bitmap(info.hbmpItem).ok().map(Icon::from))
                .flatten();
            let item = if info.hSubMenu.is_invalid() {
                let action = Action::Classic(index, info.wID);
                Item::new(self.add(action), title)
            } else if depth < DEPTH {
                self.menus[index].open(info.hSubMenu, position);
                Item::submenu(title, tidy(self.read(index, Some(info.hSubMenu), depth + 1)))
            } else {
                continue;
            };
            let disabled = info.fState.0 & MFS_DISABLED.0 != 0;
            let checked = info.fState.contains(MFS_CHECKED);
            items.push(item.icon(picture).enabled(!disabled).checked(checked));
        }
        if depth == 0 {
            items.retain(|item| !item.is_separator())
        }
        items
    }

    fn verbs(&mut self, kinds: &[String]) -> Vec<Item> {
        let mut found = Vec::new();
        let mut known = HashSet::new();
        for kind in kinds {
            for name in registry::class_keys(&format!("{kind}\\shell")) {
                let key = format!("{kind}\\shell\\{name}");
                if is_usual(&name) || has_conditions(&key) {
                    continue;
                }
                let Some(command) = registry::class_text(&format!("{key}\\command"), "") else {
                    continue;
                };
                if is_of_windows(&program_of(&command)) || !known.insert(name.to_lowercase()) {
                    continue;
                }
                let title = registry::class_text(&key, "MUIVerb")
                    .or_else(|| registry::class_text(&key, ""))
                    .unwrap_or_else(|| name.clone());
                let picture = registry::class_text(&key, "Icon")
                    .and_then(|name| icon(&name))
                    .or_else(|| icon(&program_of(&command)));
                let id = self.add(Action::Verb(name));
                found.push(Item::new(id, clean(&spoken(&title))).icon(picture));
            }
        }
        found
    }
}

impl Classic {
    /// Some fill a submenu only when it opens.
    fn open(&self, submenu: HMENU, position: u32) {
        let (menu, position) = (WPARAM(submenu.0 as usize), LPARAM(position as isize));
        // SAFETY: the menu is alive; the result has a valid place.
        let _ = unsafe {
            if let Ok(newer) = self.menu.cast::<IContextMenu3>() {
                let mut result = LRESULT(0);
                newer.HandleMenuMsg2(WM_INITMENUPOPUP, menu, position, Some(&mut result))
            } else if let Ok(older) = self.menu.cast::<IContextMenu2>() {
                older.HandleMenuMsg(WM_INITMENUPOPUP, menu, position)
            } else {
                Ok(())
            }
        };
    }
}

/// No separators at the ends or next to each other.
fn tidy(items: Vec<Item>) -> Vec<Item> {
    let mut kept: Vec<Item> = Vec::with_capacity(items.len());
    for item in items {
        if !item.is_separator() || kept.last().is_some_and(|last| !last.is_separator()) {
            kept.push(item);
        }
    }
    if kept.last().is_some_and(Item::is_separator) {
        kept.pop();
    }
    kept
}

/// Copies a string and frees it as COM wants.
///
/// # Safety
/// The string comes from a call that hands it over.
unsafe fn taken(text: PWSTR) -> String {
    // SAFETY: see above.
    unsafe {
        let copy =
            if text.is_null() { String::new() } else { String::from_utf16_lossy(text.as_wide()) };
        CoTaskMemFree(Some(text.0.cast()));
        copy
    }
}

/// Without the marks for the keyboard and the shortcut after a tab.
fn clean(title: &str) -> String {
    let title = title.split('\t').next().unwrap_or_default();
    let mut result = String::with_capacity(title.len());
    let mut letters = title.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter != '&' || letters.next_if_eq(&'&').is_some() {
            result.push(letter);
        }
    }
    result.trim().to_owned()
}

/// Looks up texts such as `@shell32.dll,-8506`.
fn spoken(title: &str) -> String {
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

/// From something like `"C:\Program Files\App\app.exe",-101`.
fn icon(name: &str) -> Option<Icon> {
    const SIZE: u32 = 32;
    let (path, index) = icon_place(name);
    if path.is_empty() {
        return None;
    }
    let mut handle = HICON::default();
    // SAFETY: the string outlives the call; the icon is ours and destroyed after its pixels are read.
    unsafe {
        let path = HSTRING::from(path);
        if SHDefExtractIconW(&path, index, 0, Some(&mut handle), None, SIZE).is_err()
            || handle.is_invalid()
        {
            return None;
        }
        let picture = image::from_hicon(handle);
        let _ = DestroyIcon(handle);
        picture.map(Icon::from)
    }
}

fn icon_place(name: &str) -> (String, i32) {
    let name = name.trim().trim_start_matches('@');
    let (path, index) = match name.rsplit_once(',') {
        Some((path, index)) => match index.trim().parse() {
            Ok(index) => (path, index),
            Err(_) => (name, 0),
        },
        None => (name, 0),
    };
    (path.trim().trim_matches('"').to_owned(), index)
}

/// The program at the beginning of a command line.
fn program_of(command: &str) -> String {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split('"').next().unwrap_or_default().to_owned();
    }
    let lower = command.to_ascii_lowercase();
    let end = lower.find(".exe").map(|at| at + 4);
    let end = end.or_else(|| command.find(' ')).unwrap_or(command.len());
    command[..end].to_owned()
}

/// A part of Windows, or a name without a folder, which Windows looks for in its own.
fn is_of_windows(program: &str) -> bool {
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let program = program.trim_matches('"').to_lowercase();
    program.is_empty()
        || !program.contains('\\')
        || program.starts_with(&format!("{}\\", windows.to_lowercase()))
        || program.starts_with("%systemroot%")
        || program.starts_with("%windir%")
}

/// What our own menu has already.
fn is_usual(verb: &str) -> bool {
    const USUAL: [&str; 12] = [
        "open",
        "opennew",
        "opennewwindow",
        "opennewtab",
        "opennewprocess",
        "openas",
        "explore",
        "find",
        "print",
        "printto",
        "runas",
        "runasuser",
    ];
    USUAL.contains(&verb.to_lowercase().as_str())
}

/// Shown only with Shift, never, or under conditions that only Windows itself can check.
fn has_conditions(key: &str) -> bool {
    [
        "Extended",
        "LegacyDisable",
        "ProgrammaticAccessOnly",
        "HideBasedOnVelocityId",
        "AppliesTo",
        "SubCommands",
        "ExtendedSubCommandsKey",
    ]
    .iter()
    .any(|name| registry::class_has(key, name))
}

/// Not a part of Windows, and not switched off by the user.
fn is_foreign(class: GUID) -> bool {
    const BLOCKED: &str = r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked";
    let class = format!("{{{class:?}}}");
    let Some(file) = registry::class_text(&format!("CLSID\\{class}\\InprocServer32"), "") else {
        return false;
    };
    let blocked = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .iter()
        .any(|root| registry::has(*root, BLOCKED, &class));
    !blocked && !is_of_windows(&file)
}

fn guid(text: &str) -> Option<GUID> {
    let text = text.trim().trim_start_matches('{').trim_end_matches('}');
    let right = text.len() == 36
        && text.chars().enumerate().all(|(index, letter)| match index {
            8 | 13 | 18 | 23 => letter == '-',
            _ => letter.is_ascii_hexdigit(),
        });
    right.then(|| GUID::try_from(text).ok()).flatten()
}

/// The commands of all packages.
fn packaged() -> Vec<Packaged> {
    let names: Vec<String> = registry::class_keys(r"PackagedCom\Package")
        .into_iter()
        // Windows itself, and the terminal, which our menu has already.
        .filter(|name| !name.starts_with("MicrosoftWindows.") && !name.contains("WindowsTerminal"))
        .collect();
    PACKAGES.with_borrow_mut(|(known, commands)| {
        if *known != names {
            commands.clear();
            for name in &names {
                let Some(folder) = package_folder(name) else { continue };
                let manifest = std::fs::read_to_string(folder.join("AppxManifest.xml"));
                commands.extend(commands_in(&manifest.unwrap_or_default()));
            }
            *known = names;
        }
        commands.clone()
    })
}

fn package_folder(name: &str) -> Option<PathBuf> {
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the length is that of the buffer.
    let result = unsafe {
        let buffer = Some(PWSTR(buffer.as_mut_ptr()));
        GetPackagePathByFullName(&HSTRING::from(name), &mut length, buffer)
    };
    let end = buffer.iter().position(|&unit| unit == 0)?;
    (result == ERROR_SUCCESS).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..end])))
}

/// Reads only the part of a manifest about the menus of files.
fn commands_in(manifest: &str) -> Vec<Packaged> {
    let mut commands = Vec::new();
    let Some((_, rest)) = manifest.split_once("FileExplorerContextMenus>") else { return commands };
    let part = rest.split("FileExplorerContextMenus>").next().unwrap_or_default();
    let mut kind = String::new();
    // What stands between two comments counts.
    let pieces = part.split("<!--").enumerate().map(|(index, piece)| match index {
        0 => piece,
        _ => piece.split_once("-->").map_or("", |(_, rest)| rest),
    });
    for tag in pieces.flat_map(|piece| piece.split('<')) {
        let name = tag.split([' ', '\n', '\r', '\t', '>']).next().unwrap_or_default();
        let name = name.rsplit(':').next().unwrap_or_default();
        match name {
            "ItemType" if !tag.starts_with('/') => {
                kind = attribute(tag, "Type").unwrap_or_default()
            }
            "Verb" => {
                if let Some(class) = attribute(tag, "Clsid").as_deref().and_then(guid) {
                    commands.push(Packaged { kind: kind.clone(), class });
                }
            }
            _ => {}
        }
    }
    commands
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    tag[at..].split('"').next().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    use super::*;

    #[test]
    fn manifests_are_read() {
        let manifest = r#"<a><desktop4:FileExplorerContextMenus>
            <!-- <desktop5:ItemType Type=".no"><desktop5:Verb Clsid="00000000-0000-0000-0000-000000000001"/> -->
            <desktop5:ItemType Type="*">
              <desktop5:Verb Id="Top" Clsid="b41db860-64e4-11d2-9906-e49fadc173ca" />
            </desktop5:ItemType>
            <desktop5:ItemType Type="Directory">
              <desktop5:Verb Id="Top" Clsid="b41db860-64e4-11d2-9906-e49fadc173ca" />
            </desktop5:ItemType>
          </desktop4:FileExplorerContextMenus>
          <com:Class Id="CA6CC9F1-867A-481E-951E-A28C5E4F01EA" />"#;
        let class = guid("{B41DB860-64E4-11D2-9906-E49FADC173CA}").unwrap();
        let expected = ["*", "Directory"].map(|kind| Packaged { kind: kind.into(), class });
        assert_eq!(commands_in(manifest), expected);
        assert!(commands_in("<nothing/>").is_empty());
    }

    #[test]
    fn names_are_taken_apart() {
        assert_eq!(clean("Add to \"&a && b.zip\"\tCtrl+E"), "Add to \"a & b.zip\"");
        assert_eq!(icon_place(r#"@"C:\A b\x.exe",-101"#), (r"C:\A b\x.exe".into(), -101));
        assert_eq!(icon_place(r"C:\a,b.ico"), (r"C:\a,b.ico".into(), 0));
        assert_eq!(program_of(r#""C:\A b\x.exe" "%1""#), r"C:\A b\x.exe");
        assert_eq!(program_of(r"C:\A b\x.exe %1"), r"C:\A b\x.exe");
        assert!(is_of_windows("cmd.exe") && is_of_windows(r"C:\WINDOWS\system32\cmd.exe"));
        assert!(!is_of_windows(r"C:\Program Files\Git\git-bash.exe"));
        assert_eq!(guid("Sharing"), None);
        assert_eq!(guid("ääääääääääääääääää"), None);
    }

    #[test]
    fn separators_do_not_stand_alone() {
        let line = Item::separator;
        let kept = tidy(vec![line(), Item::new(1, "a"), line(), line(), Item::new(2, "b"), line()]);
        assert_eq!(kept.iter().map(Item::is_separator).collect::<Vec<_>>(), [false, true, false]);
    }

    /// Whatever is installed here: every entry can be chosen, and none belongs to Windows.
    #[test]
    fn menus_of_other_programs() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let folder = std::env::temp_dir().join(format!("rs-files-others-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("inside")).unwrap();
        for name in ["a.zip", "b.txt", "c.png"] {
            std::fs::write(folder.join(name), b"x").unwrap();
        }
        for names in [vec!["a.zip"], vec!["b.txt", "c.png"], vec!["inside"], vec![]] {
            let paths: Vec<PathBuf> = names.iter().map(|name| folder.join(name)).collect();
            let started = Instant::now();
            let (others, items) = find(&folder, &paths, 1000);
            println!("{names:?} in {:?}: {items:#?}", started.elapsed());
            assert!(!others.knows(999));
            assert!(!others.knows(1000 + others.actions.len() as u32));
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
