//! Other programs show a file "in Explorer" by starting explorer.exe, or by a function of Windows
//! that does. Nobody asks which file manager there is. So the window that comes up stays invisible,
//! tells which folder it is for and what is chosen in it, and is closed, and our own opens instead.
//! A place that ours cannot show stays with explorer.exe.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use rs_ui::{redirect, shell};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, WPARAM},
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IServiceProvider,
            },
            Variant::VARIANT,
        },
        UI::{
            Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput},
            Shell::{
                IFolderView, IPersistFolder2, IShellBrowser, IShellItem, IShellItemArray,
                IShellWindows, SHCreateItemFromIDList, SID_STopLevelBrowser,
                SIGDN_DESKTOPABSOLUTEPARSING, SVGIO_SELECTION, ShellWindows,
            },
            WindowsAndMessaging::{
                FindWindowExW, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetForegroundWindow,
                GetWindowLongPtrW, IsWindow, IsWindowVisible, LWA_ALPHA, PostMessageW,
                SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW,
                SwitchToThisWindow, WM_CLOSE, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
            },
        },
    },
    core::{Interface, PCWSTR, Result, w},
};

/// The program needs a moment until it knows the folder, and more if its drive sleeps.
const PATIENCE: Duration = Duration::from_secs(6);
/// What is chosen follows shortly after the folder: up to 130 ms were measured.
const CHOICE: Duration = Duration::from_millis(400);

thread_local! {
    static ENABLED: Cell<bool> = const { Cell::new(false) };
}

/// For the windows that this thread hears of.
pub fn enable(on: bool) {
    ENABLED.set(on && shell::file_manager().is_some());
}

/// A new window of this class.
pub fn seen(hwnd: HWND, class: &str) {
    if !ENABLED.get() || !matches!(class, "CabinetWClass" | "ExploreWClass") {
        return;
    }
    // SAFETY: handles are passed by value and may be stale.
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let hidden = (WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT).0 as isize;
    if style & hidden == hidden {
        return; // it is known already
    }
    set_style(hwnd, style | hidden, 0);
    let window = hwnd.0 as isize;
    let work = move || {
        let hwnd = HWND(window as *mut _);
        if !replace(hwnd) {
            set_style(hwnd, style, 255);
        }
    };
    if let Err(error) = std::thread::Builder::new().name("takeover".into()).spawn(work) {
        tracing::warn!(%error, "could not start a thread");
        set_style(hwnd, style, 255);
    }
}

/// `alpha` of 0 makes it invisible, whatever it draws.
fn set_style(hwnd: HWND, style: isize, alpha: u8) {
    // SAFETY: handles are passed by value and may be stale. The bits only say how the window is
    // put on the screen.
    unsafe {
        if alpha > 0 {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
        if alpha == 0 {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
        }
    }
}

struct Shown {
    folder: String,
    chosen: Option<String>,
}

/// Opens ours in its place. `false` if it has to stay.
fn replace(hwnd: HWND) -> bool {
    let began = Instant::now();
    // SAFETY: COM for this thread, until its end.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let shown = look_into(hwnd);
    let arguments = shown.as_ref().and_then(|shown| match &shown.chosen {
        Some(file) if std::path::Path::new(file).is_absolute() => {
            Some(format!("--select \"{file}\""))
        }
        _ => redirect::to_files(&shown.folder, ""),
    });
    if com.is_ok() {
        // SAFETY: pairs with the call above, and all interfaces are released.
        unsafe { CoUninitialize() };
    }
    let (Some(arguments), Some(program)) = (arguments, shell::file_manager()) else {
        tracing::info!("this folder stays with explorer.exe");
        return false;
    };
    let known = ours();
    if let Err(error) = shell::launch_unasked(&program, &arguments) {
        tracing::warn!(%error, "could not open our file manager");
        return false;
    }
    let new = wait_for_new(&known);
    if let Some(new) = new {
        bring_forward(new);
    }
    // In front while it was invisible, it hands that on to somebody else when it goes.
    let after = front();
    close(hwnd);
    if let Some(new) = new
        && front() != new
        && (front() != after || after == hwnd)
    {
        bring_forward(new);
    }
    tracing::info!(opened = new.is_some(), took = ?began.elapsed(), "a folder of another program");
    true
}

fn ours() -> Vec<HWND> {
    let (mut found, mut previous) = (Vec::new(), None);
    // SAFETY: static strings, and handles passed by value.
    while let Ok(hwnd) = unsafe { FindWindowExW(None, previous, w!("rs-files"), PCWSTR::null()) } {
        found.push(hwnd);
        previous = Some(hwnd);
    }
    found
}

fn wait_for_new(known: &[HWND]) -> Option<HWND> {
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        // SAFETY: handles are passed by value and may be stale.
        let shown = |hwnd: &HWND| unsafe { IsWindowVisible(*hwnd) }.as_bool();
        if let Some(new) = ours().into_iter().find(|hwnd| !known.contains(hwnd) && shown(hwnd)) {
            return Some(new);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    None
}

fn front() -> HWND {
    // SAFETY: no arguments.
    unsafe { GetForegroundWindow() }
}

/// Whoever asked for the folder is in front, and Windows would leave the new window behind it.
fn bring_forward(new: HWND) {
    if front() == new {
        return;
    }
    // Windows lets the program that has sent or received the last input choose the window in front.
    // This one moves the pointer by nothing.
    let nothing = INPUT { r#type: INPUT_MOUSE, ..Default::default() };
    // SAFETY: a valid event with its size, and a handle that may be stale.
    unsafe {
        SendInput(&[nothing], size_of::<INPUT>() as i32);
        if !SetForegroundWindow(new).as_bool() {
            SwitchToThisWindow(new, true);
        }
    }
    if front() != new {
        tracing::info!(front = ?front(), "Windows leaves our window behind");
    }
}

/// Too early, and explorer.exe ignores it. So it is asked until the window is gone.
fn close(hwnd: HWND) {
    let deadline = Instant::now() + PATIENCE;
    // SAFETY: handles are passed by value and may be stale; posting takes no pointers.
    unsafe {
        while Instant::now() < deadline && IsWindow(Some(hwnd)).as_bool() {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

/// Waits until the window knows what it shows.
fn look_into(hwnd: HWND) -> Option<Shown> {
    let deadline = Instant::now() + PATIENCE;
    let mut since = None;
    while Instant::now() < deadline {
        // SAFETY: the handle is passed by value and may be stale.
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return None;
        }
        if let Ok(shown) = shown_in(hwnd) {
            let since = *since.get_or_insert_with(Instant::now);
            if shown.chosen.is_some() || since.elapsed() > CHOICE {
                return Some(shown);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    tracing::info!("a window of explorer.exe does not tell what it shows");
    None
}

fn name_of(item: &IShellItem) -> Result<String> {
    // SAFETY: the text is copied, then freed as documented.
    unsafe {
        let text = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)?;
        let name = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Ok(name)
    }
}

/// explorer.exe keeps a list of its windows for everybody.
fn shown_in(hwnd: HWND) -> Result<Shown> {
    let nothing = || windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
    // SAFETY: COM is initialized on this thread, all interfaces are alive, and the id is freed once.
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        for index in 0..windows.Count()? {
            let Ok(entry) = windows.Item(&VARIANT::from(index)) else { continue };
            let browser: Result<IShellBrowser> = entry
                .cast::<IServiceProvider>()
                .and_then(|provider| provider.QueryService(&SID_STopLevelBrowser));
            let Ok(browser) = browser else { continue };
            // Since Windows 11 the folder is in a tab, which is a window inside of the window.
            if browser.GetWindow().is_ok_and(|tab| GetAncestor(tab, GA_ROOT) != hwnd) {
                continue;
            }
            let view: IFolderView = browser.QueryActiveShellView()?.cast()?;
            let folder: IPersistFolder2 = view.GetFolder()?;
            let id = folder.GetCurFolder()?;
            let item: Result<IShellItem> = SHCreateItemFromIDList(id);
            CoTaskMemFree(Some(id.cast()));
            let folder = name_of(&item?)?;
            let chosen = view
                .Items::<IShellItemArray>(SVGIO_SELECTION)
                .and_then(|items| items.GetItemAt(0))
                .and_then(|item| name_of(&item));
            return Ok(Shown { folder, chosen: chosen.ok() });
        }
    }
    Err(nothing())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_windows_are_left_alone() {
        ENABLED.set(true);
        // Not of that class, and one that is gone: neither may hang.
        seen(HWND::default(), "Notepad");
        assert!(look_into(HWND(0x7fff_fff0 as *mut _)).is_none());
        ENABLED.set(false);
        seen(HWND::default(), "CabinetWClass");
    }
}
