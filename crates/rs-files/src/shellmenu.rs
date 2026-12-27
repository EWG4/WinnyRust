//! The complete context menu of Windows, with the entries of other programs.

use std::{
    cell::RefCell,
    ffi::CString,
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        UI::{
            Shell::{
                BHID_SFObject, BHID_SFUIObject, CMF_CANRENAME, CMF_DEFAULTONLY, CMF_EXTENDEDVERBS,
                CMF_NORMAL, CMINVOKECOMMANDINFO, IContextMenu, IContextMenu3, IShellFolder,
            },
            WindowsAndMessaging::{
                CreatePopupMenu, DestroyMenu, GMDI_USEDISABLED, GetMenuDefaultItem, SW_SHOWNORMAL,
                SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_DRAWITEM,
                WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
            },
        },
    },
    core::{Interface, PCSTR, Result},
};

use crate::ops;

/// `CMIC_MASK_FLAG_NO_UI`
const NO_UI: u32 = 0x400;

thread_local! {
    /// The menu that is open now. It draws and fills its submenus through our window.
    static OPEN: RefCell<Option<IContextMenu3>> = const { RefCell::new(None) };
}

/// Without questions: whoever calls this has already asked.
pub fn invoke_verb(menu: &IContextMenu, verb: &str) -> Result<()> {
    let verb = CString::new(verb).unwrap_or_default();
    let info = CMINVOKECOMMANDINFO {
        cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
        fMask: NO_UI,
        lpVerb: PCSTR(verb.as_ptr().cast()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: a menu has to be filled before its commands can run; everything outlives the call.
    unsafe {
        let popup = CreatePopupMenu()?;
        let filled = menu.QueryContextMenu(popup, 0, 1, 0x7fff, CMF_NORMAL).ok();
        let result = filled.and_then(|()| menu.InvokeCommand(&info));
        let _ = DestroyMenu(popup);
        result
    }
}

/// What a double click does.
pub fn invoke_default(menu: &IContextMenu) -> Result<()> {
    // SAFETY: a menu has to be filled before its commands can run; everything outlives the call.
    unsafe {
        let popup = CreatePopupMenu()?;
        let result = menu.QueryContextMenu(popup, 0, 1, 0x7fff, CMF_DEFAULTONLY).ok();
        let result = result.and_then(|()| {
            let command = GetMenuDefaultItem(popup, 0, GMDI_USEDISABLED);
            let info = CMINVOKECOMMANDINFO {
                cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
                // A number instead of a name: the position in the menu.
                lpVerb: PCSTR((command.max(1) as usize - 1) as *const u8),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            menu.InvokeCommand(&info)
        });
        let _ = DestroyMenu(popup);
        result
    }
}

/// Runs one entry of the menu for files, or for the inside of `folder` if there are none.
pub fn run_verb(hwnd: HWND, folder: &Path, items: &[PathBuf], verb: &str) -> Result<()> {
    let name = CString::new(verb).unwrap_or_default();
    let menu = menu_of(hwnd, folder, items)?;
    let info = CMINVOKECOMMANDINFO {
        cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
        hwnd,
        lpVerb: PCSTR(name.as_ptr().cast()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: a menu has to be filled before its commands can run; everything outlives the call.
    unsafe {
        let popup = CreatePopupMenu()?;
        let filled = menu.QueryContextMenu(popup, 0, 1, 0x7fff, CMF_NORMAL).ok();
        let result = filled.and_then(|()| menu.InvokeCommand(&info));
        let _ = DestroyMenu(popup);
        result
    }
}

fn menu_of(hwnd: HWND, folder: &Path, items: &[PathBuf]) -> Result<IContextMenu> {
    // SAFETY: COM is initialized on this thread, and every argument outlives its call.
    unsafe {
        if items.is_empty() {
            let folder: IShellFolder = ops::item(folder)?.BindToHandler(None, &BHID_SFObject)?;
            folder.CreateViewObject(hwnd)
        } else {
            ops::array(items)?.BindToHandler(None, &BHID_SFUIObject)
        }
    }
}

/// Shows the menu for files, or for the inside of `folder` if there are none.
pub fn show(hwnd: HWND, folder: &Path, items: &[PathBuf], at: POINT) -> Result<()> {
    // SAFETY: COM is initialized on this thread, and every argument outlives its call.
    unsafe {
        let menu = menu_of(hwnd, folder, items)?;
        let popup = CreatePopupMenu()?;
        let flags = CMF_NORMAL | CMF_CANRENAME | CMF_EXTENDEDVERBS;
        let filled = menu.QueryContextMenu(popup, 0, 1, 0x7fff, flags).ok();
        OPEN.set(menu.cast().ok());
        let _ = SetForegroundWindow(hwnd);
        let choice = if filled.is_ok() {
            let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON).0;
            TrackPopupMenuEx(popup, flags, at.x, at.y, hwnd, None).0
        } else {
            0
        };
        OPEN.set(None);
        let result = if choice > 0 {
            let info = CMINVOKECOMMANDINFO {
                cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
                hwnd,
                // A number instead of a name: the position in the menu.
                lpVerb: PCSTR((choice as usize - 1) as *const u8),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            menu.InvokeCommand(&info)
        } else {
            filled
        };
        let _ = DestroyMenu(popup);
        result
    }
}

/// Passes messages for submenus and owner-drawn entries on to the open menu.
pub fn message(msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    if !matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        return None;
    }
    let menu = OPEN.with_borrow(Clone::clone)?;
    let mut result = LRESULT(0);
    // SAFETY: the parameters are those Windows sent; `result` is a valid out-pointer.
    unsafe { menu.HandleMenuMsg2(msg, w, l, Some(&mut result)) }.ok()?;
    Some(result)
}
