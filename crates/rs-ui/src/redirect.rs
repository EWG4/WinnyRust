//! Things that would open a window of File Explorer, and what to show in our own file manager
//! instead.

use std::path::Path;

use windows::{
    Win32::{
        Storage::FileSystem::WIN32_FIND_DATAW,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READ},
            SystemServices::{SFGAO_FILESYSTEM, SFGAO_FLAGS, SFGAO_FOLDER, SFGAO_STREAM},
        },
        UI::Shell::{
            Common::ITEMIDLIST, ILFree, IShellItem, IShellLinkW, SHCreateItemFromIDList,
            SHCreateItemFromParsingName, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH,
            ShellLink,
        },
    },
    core::{HSTRING, Interface, Result},
};

/// "Windows Tools", formerly "Administrative Tools".
pub const TOOLS: &str = "::{D20EA4E1-3957-11D2-A40B-0C5020524153}";
pub const CONTROL_PANEL: &str = "::{21EC2020-3AEA-1069-A2DD-08002B30309D}";
pub const NETWORK: &str = "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}";

/// The arguments for our file manager, if this would open a folder. Needs COM.
pub fn to_files(what: &str, arguments: &str) -> Option<String> {
    if has_extension(what, "lnk") {
        let (program, arguments) = read_link(what).ok()?;
        // A link to a link would be strange, and could lead in circles.
        return if has_extension(&program, "lnk") { None } else { to_files(&program, &arguments) };
    }
    let name = what.rsplit(['\\', '/']).next().unwrap_or_default().to_lowercase();
    let arguments = arguments.trim();
    match name.trim_end_matches(".exe") {
        "control" => match arguments.to_lowercase().as_str() {
            "" => Some(CONTROL_PANEL.into()),
            "admintools" => Some(TOOLS.into()),
            text if text.contains("microsoft.administrativetools") => Some(TOOLS.into()),
            _ => None,
        },
        "explorer" => explorer(arguments),
        _ if arguments.is_empty() => folder(what),
        _ => None,
    }
}

/// What the arguments of explorer.exe ask for.
fn explorer(arguments: &str) -> Option<String> {
    let lower = arguments.to_lowercase();
    if let Some(at) = lower.find("/select,") {
        let file = arguments[at + 8..].trim().trim_matches('"');
        return Some(format!("--select \"{file}\""));
    }
    let place = arguments
        .split(',')
        .map(str::trim)
        .rfind(|part| !part.starts_with('/'))
        .unwrap_or_default()
        .trim_matches('"');
    if place.is_empty() { Some(String::new()) } else { folder(place) }
}

fn has_extension(path: &str, wanted: &str) -> bool {
    Path::new(path).extension().is_some_and(|kind| kind.eq_ignore_ascii_case(wanted))
}

/// A folder by its path, or by its name in the shell. Programs and documents are none.
fn folder(name: &str) -> Option<String> {
    let looks_like_one = name.starts_with("::{")
        || name.to_lowercase().starts_with("shell:")
        || (Path::new(name).is_absolute() && Path::new(name).is_dir());
    // Every app has a name in there, but only the program itself can open it.
    if !looks_like_one || name.to_lowercase().starts_with(r"shell:appsfolder\") {
        return None;
    }
    // SAFETY: the string outlives the call.
    let item: IShellItem =
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(name), None) }.ok()?;
    is_folder(&item).then(|| name_of(&item)).flatten().map(|name| format!("\"{name}\""))
}

/// Not a file that Windows can look into, such as a ZIP file.
fn is_folder(item: &IShellItem) -> bool {
    let asked = SFGAO_FOLDER | SFGAO_STREAM | SFGAO_FILESYSTEM;
    // SAFETY: the interface is alive.
    let found = unsafe { item.GetAttributes(asked) }.unwrap_or_default();
    let has = |flag: SFGAO_FLAGS| found.0 & flag.0 != 0;
    has(SFGAO_FOLDER) && !has(SFGAO_STREAM)
}

fn name_of(item: &IShellItem) -> Option<String> {
    // SAFETY: the interface is alive. The text is copied, then freed as documented.
    unsafe {
        let text = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .or_else(|_| item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING))
            .ok()?;
        let name = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(name)
    }
}

/// Makes a shortcut, or writes over the old one.
pub fn write_link(file: &str, target: &str, arguments: &str) -> Result<()> {
    // SAFETY: COM is initialized on this thread, and the strings outlive the calls.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target))?;
        link.SetArguments(&HSTRING::from(arguments))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(file), true)
    }
}

/// The program and the arguments, or the name of a folder that is no file.
pub fn read_link(path: &str) -> Result<(String, String)> {
    let mut target = [0u16; 1024];
    let mut arguments = [0u16; 1024];
    let mut unused = WIN32_FIND_DATAW::default();
    // SAFETY: COM is initialized on this thread. Strings and buffers outlive the calls, and the
    // list of ids is freed after use.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(&HSTRING::from(path), STGM_READ)?;
        let _ = link.GetPath(&mut target, &mut unused, 0);
        let _ = link.GetArguments(&mut arguments);
        let mut target = text(&target);
        if target.is_empty() {
            let ids: *mut ITEMIDLIST = link.GetIDList()?;
            let item: Result<IShellItem> = SHCreateItemFromIDList(ids);
            ILFree(Some(ids));
            target = name_of(&item?).unwrap_or_default();
        }
        Ok((target, text(&arguments)))
    }
}

fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    use super::*;

    #[test]
    fn what_belongs_into_our_file_manager() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let control = r"C:\WINDOWS\system32\control.exe";
        let tools = to_files(control, "/name Microsoft.AdministrativeTools");
        assert_eq!(tools.as_deref(), Some(TOOLS));
        assert_eq!(to_files(control, "").as_deref(), Some(CONTROL_PANEL));
        assert_eq!(to_files(control, "/name Microsoft.Sound"), None);
        assert_eq!(to_files("explorer.exe", "").as_deref(), Some(""));
        let select = to_files("explorer.exe", r#"/select,"C:\a b\c.txt""#);
        assert_eq!(select.as_deref(), Some(r#"--select "C:\a b\c.txt""#));
        assert_eq!(to_files("explorer.exe", r"/e,C:\Windows").as_deref(), Some(r#""C:\Windows""#));
        assert_eq!(to_files(r"C:\Windows", "").as_deref(), Some(r#""C:\Windows""#));
        assert_eq!(to_files(&format!("shell:{TOOLS}"), ""), Some(format!("\"{TOOLS}\"")));
        assert_eq!(to_files("notepad.exe", ""), None);
        assert_eq!(to_files(r"C:\Windows\explorer.exe", "http://example.com"), None);
        assert_eq!(to_files(r"shell:AppsFolder\Some.App!App", ""), None);
    }
}
