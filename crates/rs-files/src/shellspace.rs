//! Folders that are no folders on a disk: the tools of Windows, the control panel, the network,
//! phones, and the insides of archives. Windows knows how to list them.

use std::path::{Path, PathBuf};

use windows::{
    Win32::{
        System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FLAGS, SFGAO_FOLDER, SFGAO_STREAM},
        UI::Shell::{
            ASSOCF_NONE, ASSOCSTR_PROGID, AssocQueryStringW, BHID_EnumItems, BHID_SFUIObject,
            IContextMenu, IEnumShellItems, IShellItem, IShellItem2,
            PropertiesSystem::PSGetPropertyKeyFromName, SIGDN_DESKTOPABSOLUTEPARSING,
            SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
        },
    },
    core::{HSTRING, Interface, PCWSTR, PWSTR, Result, w},
};

use rs_ui::redirect::CONTROL_PANEL;

use crate::{entry::Entry, ops, places::Location};

const COMPUTER: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

/// Something with files that has no drive letter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    name: String,
    pub title: String,
}

impl Device {
    pub fn location(&self) -> Location {
        Location::Shell { name: self.name.clone(), title: self.title.clone() }
    }
}

fn has(item: &IShellItem, flag: SFGAO_FLAGS) -> bool {
    // SAFETY: the interface is alive.
    unsafe { item.GetAttributes(flag) }.is_ok_and(|found| found.0 & flag.0 != 0)
}

/// The location behind a name such as `shell:Downloads` or `::{...}`, if it can be opened here.
pub fn find(name: &str) -> Option<Location> {
    location(&ops::item(Path::new(name)).ok()?)
}

/// Phones, cameras and players: what This PC has in it that is not a drive. May take a while.
pub fn devices() -> Vec<Device> {
    let computer = || -> Result<IEnumShellItems> {
        // SAFETY: COM is initialized on this thread.
        unsafe { ops::item(Path::new(COMPUTER))?.BindToHandler(None, &BHID_EnumItems) }
    };
    let Ok(items) = computer() else { return Vec::new() };
    let mut found = Vec::new();
    loop {
        let mut next = [None];
        // SAFETY: the interface is alive and the slice is valid for the call.
        if unsafe { items.Next(&mut next, None) }.is_err() {
            break;
        }
        let [Some(item)] = next else { break };
        // Programs add entries of their own, which have an id instead of the path of a device.
        if let Some(Location::Shell { name, title }) = location(&item)
            && name.contains(r"\\?\")
        {
            found.push(Device { name, title });
        }
    }
    found
}

fn location(item: &IShellItem) -> Option<Location> {
    if !has(item, SFGAO_FOLDER) {
        return None;
    }
    if has(item, SFGAO_FILESYSTEM)
        && !has(item, SFGAO_STREAM)
        && let Ok(path) = ops::name_of(item, SIGDN_FILESYSPATH)
    {
        return Some(Location::Folder(path.into()));
    }
    let name = ops::name_of(item, SIGDN_DESKTOPABSOLUTEPARSING).ok()?;
    if name.eq_ignore_ascii_case(COMPUTER) {
        return Some(Location::Computer);
    }
    Some(Location::Shell { name, title: ops::name_of(item, SIGDN_NORMALDISPLAY).ok()? })
}

/// The next folder up. `None` at the top.
pub fn parent(name: &str) -> Option<Location> {
    // SAFETY: the interface is alive.
    let parent = unsafe { ops::item(Path::new(name)).ok()?.GetParent() }.ok()?;
    // The desktop holds everything, which nobody means by "up".
    let is_top = ops::name_of(&parent, SIGDN_DESKTOPABSOLUTEPARSING)
        .is_ok_and(|name| !name.contains("::{") && !Path::new(&name).is_absolute());
    // SAFETY: as above.
    if is_top || unsafe { parent.GetParent() }.is_err() { None } else { location(&parent) }
}

/// What opening an item should do.
pub fn open(path: &Path) -> Option<Location> {
    // The pages of the control panel look like folders, but only Windows can draw them.
    if is_control_panel(&path.display().to_string()) {
        return None;
    }
    location(&ops::item(path).ok()?)
}

fn is_control_panel(name: &str) -> bool {
    name.len() > CONTROL_PANEL.len()
        && name
            .get(..CONTROL_PANEL.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(CONTROL_PANEL))
}

/// Starts an item that has no path of its own.
pub fn start(path: &Path) -> Result<()> {
    // SAFETY: the interface is alive.
    let menu: IContextMenu = unsafe { ops::item(path)?.BindToHandler(None, &BHID_SFUIObject)? };
    crate::shellmenu::invoke_default(&menu)
}

/// Whether Windows itself opens this kind of archive, and no other program wants to.
pub fn opens_as_folder(path: &Path) -> bool {
    let Some(extension) = path.extension() else { return false };
    let mut text = [0u16; 128];
    let mut length = text.len() as u32;
    let extension = HSTRING::from(format!(".{}", extension.display()));
    // SAFETY: the buffer comes with its length.
    let result = unsafe {
        let text = Some(PWSTR(text.as_mut_ptr()));
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_PROGID,
            &extension,
            PCWSTR::null(),
            text,
            &mut length,
        )
    };
    let end = text.iter().position(|unit| *unit == 0).unwrap_or(0);
    let program = String::from_utf16_lossy(&text[..end]).to_lowercase();
    // "CompressedFolder" and "ArchiveFolder"
    result.is_ok() && program.ends_with("folder")
}

/// Everything inside.
pub fn read(name: &str) -> Result<Vec<Entry>> {
    let folder = ops::item(Path::new(name))?;
    let mut found = Vec::new();
    // SAFETY: COM is initialized on this thread, and every out-pointer is valid for its call.
    unsafe {
        let (mut size, mut modified) = Default::default();
        PSGetPropertyKeyFromName(w!("System.Size"), &mut size)?;
        PSGetPropertyKeyFromName(w!("System.DateModified"), &mut modified)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut next = [None];
            // "Access denied" must not look like an empty folder.
            items.Next(&mut next, None)?;
            let [Some(item)] = next else { break };
            let Ok(path) = ops::name_of(&item, SIGDN_DESKTOPABSOLUTEPARSING) else { continue };
            let Ok(name) = ops::name_of(&item, SIGDN_NORMALDISPLAY) else { continue };
            rs_ui::shell::keep_item(&path, &item);
            let details: Option<IShellItem2> = item.cast().ok();
            let when = details.as_ref().and_then(|item| item.GetFileTime(&modified).ok());
            let when = when.unwrap_or_default();
            let is_dir = has(&item, SFGAO_FOLDER) && !is_control_panel(&path);
            found.push(Entry {
                name,
                is_dir,
                hidden: false,
                size: details.and_then(|item| item.GetUInt64(&size).ok()).unwrap_or(0),
                modified: u64::from(when.dwHighDateTime) << 32 | u64::from(when.dwLowDateTime),
                created: 0,
                origin: None,
                is_shell: true,
                path: PathBuf::from(path),
            });
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use rs_ui::redirect::TOOLS;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    use super::*;

    fn com() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    }

    #[test]
    fn the_tools_of_windows() {
        com();
        let Some(Location::Shell { name, title }) = find(TOOLS) else { panic!("no tools") };
        assert!(name.eq_ignore_ascii_case(TOOLS) && !title.is_empty(), "{name} {title}");
        let tools = read(&name).unwrap();
        assert!(tools.len() > 10 && tools.iter().all(|tool| tool.is_shell && !tool.is_dir));
        // Every one of them can be found again by its path.
        for tool in &tools {
            assert!(ops::item(&tool.path).is_ok(), "{tool:?}");
        }
        assert!(read(CONTROL_PANEL).unwrap().iter().all(|page| !page.is_dir));
        assert_eq!(find("shell:Windows").unwrap().title().to_lowercase(), "windows");
    }

    #[test]
    fn devices_are_no_drives() {
        com();
        for device in devices() {
            let Location::Shell { name, title } = device.location() else { panic!() };
            assert!(name.contains(r"\\?\") && !title.is_empty(), "{device:?}");
            assert_eq!(find(&name), Some(device.location()));
            assert_eq!(parent(&name), Some(Location::Computer));
            // Its storage, if the phone is unlocked.
            for inside in read(&name).unwrap().iter().filter(|entry| entry.is_dir) {
                let name = inside.path.display().to_string();
                assert!(read(&name).is_ok(), "{name}");
                assert_eq!(parent(&name), Some(device.location()));
            }
        }
        assert_eq!(find(COMPUTER), Some(Location::Computer));
    }

    #[test]
    fn inside_an_archive() {
        com();
        let root = std::env::temp_dir().join(format!("rs-files-inside-{}", std::process::id()));
        std::fs::create_dir_all(root.join("in/deep")).unwrap();
        std::fs::write(root.join("in/deep/a.txt"), "hello").unwrap();
        let archive = root.join("in.zip");
        let items = vec![root.join("in")];
        ops::run(ops::Operation::Compress { items, archive: archive.clone() }).unwrap();
        let Some(Location::Shell { name, .. }) = open(&archive) else { panic!("not a folder") };
        let first = read(&name).unwrap();
        assert_eq!((first.len(), first[0].name.as_str(), first[0].is_dir), (1, "in", true));
        let Some(Location::Shell { name, .. }) = open(&first[0].path) else { panic!() };
        let deep = read(&name).unwrap();
        let files = read(&deep[0].path.display().to_string()).unwrap();
        assert_eq!((files[0].name.as_str(), files[0].size), ("a.txt", 5));
        // And out of it again, the way copy and paste do it.
        assert_eq!(parent(&name), open(&archive));
        assert_eq!(
            parent(&archive.display().to_string()),
            Some(Location::Folder(ops::long_path(&root)))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
