//! Files dragged onto the bar: resting on a button brings its window up, so that they can be
//! dropped there. Dropped on a button they open with that program, and a program dropped beside
//! the buttons is pinned.

use std::{cell::RefCell, rc::Weak};

use windows::{
    Win32::{
        Foundation::{HWND, POINT, POINTL},
        Graphics::Gdi::ScreenToClient,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CoCreateInstance, DVASPECT_CONTENT, FORMATETC, IDataObject,
                TYMED_HGLOBAL,
            },
            Ole::{
                CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
                DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium,
                RevokeDragDrop,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::Shell::{CLSID_DragDropHelper, DragQueryFileW, HDROP, IDropTargetHelper},
    },
    core::{Ref, Result, implement},
};

pub trait Landing {
    /// Something hangs over this place, in pixels from the corner of the content, or has left.
    /// Returns whether it could be dropped there.
    fn over(&self, hwnd: HWND, at: Option<(i32, i32)>, files: &[String]) -> bool;

    fn land(&self, hwnd: HWND, at: (i32, i32), files: Vec<String>);
}

/// OLE calls a drop target only on the thread that registered it, and `Agile = false` keeps
/// proxies from being bypassed.
struct SameThread(Target);

// SAFETY: created, used and released on the thread that owns the window, as described above.
unsafe impl Send for SameThread {}
// SAFETY: as above.
unsafe impl Sync for SameThread {}

#[implement(IDropTarget, Agile = false)]
struct DropTarget(SameThread);

struct Target {
    hwnd: HWND,
    landing: Weak<dyn Landing>,
    files: RefCell<Vec<String>>,
    helper: Option<IDropTargetHelper>,
}

/// Registered until dropped.
pub struct Registration(HWND);

impl Registration {
    /// Needs OLE on this thread.
    pub fn new(hwnd: HWND, landing: Weak<dyn Landing>) -> Result<Self> {
        // SAFETY: the window is ours and alive; the helper is optional.
        unsafe {
            let helper = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok();
            let target = Target { hwnd, landing, files: RefCell::default(), helper };
            let target: IDropTarget = DropTarget(SameThread(target)).into();
            RegisterDragDrop(hwnd, &target)?;
        }
        Ok(Self(hwnd))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: registered by us. Fails harmlessly if the window is gone.
        let _ = unsafe { RevokeDragDrop(self.0) };
    }
}

fn files_in(data: &IDataObject) -> Vec<String> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: the interface is alive. The medium holds a list of files, as was asked for, and is
    // released after the last use. The buffer comes with its length.
    unsafe {
        let Ok(mut medium) = data.GetData(&format) else { return Vec::new() };
        let list = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(list, u32::MAX, None);
        let files = (0..count)
            .map(|index| {
                let mut buffer = vec![0u16; DragQueryFileW(list, index, None) as usize + 1];
                let length = DragQueryFileW(list, index, Some(&mut buffer)) as usize;
                String::from_utf16_lossy(&buffer[..length])
            })
            .collect();
        ReleaseStgMedium(&mut medium);
        files
    }
}

impl Target {
    fn place(&self, at: &POINTL) -> (i32, i32) {
        let mut point = POINT { x: at.x, y: at.y };
        // SAFETY: `point` is a valid in/out pointer.
        let _ = unsafe { ScreenToClient(self.hwnd, &mut point) };
        let margin = rs_ui::view::margin_of(self.hwnd);
        (point.x - margin, point.y - margin)
    }

    fn over(&self, at: Option<&POINTL>, allowed: DROPEFFECT) -> DROPEFFECT {
        let Some(landing) = self.landing.upgrade() else { return DROPEFFECT_NONE };
        if !landing.over(self.hwnd, at.map(|at| self.place(at)), &self.files.borrow()) {
            return DROPEFFECT_NONE;
        }
        // Nothing is moved: the files stay where they are.
        [DROPEFFECT_LINK, DROPEFFECT_COPY, DROPEFFECT_MOVE]
            .into_iter()
            .find(|effect| allowed.0 & effect.0 != 0)
            .unwrap_or(DROPEFFECT_NONE)
    }
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let target = &self.0.0;
        target.files.replace(data.as_ref().map(files_in).unwrap_or_default());
        // SAFETY: OLE passes a valid in/out pointer; the helper is alive.
        unsafe {
            *effect = target.over(Some(at), *effect);
            if let (Some(helper), Some(data)) = (&target.helper, data.as_ref()) {
                let point = POINT { x: at.x, y: at.y };
                let _ = helper.DragEnter(target.hwnd, data, &point, *effect);
            }
        }
        Ok(())
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let target = &self.0.0;
        // SAFETY: as in `DragEnter`.
        unsafe {
            *effect = target.over(Some(at), *effect);
            if let Some(helper) = &target.helper {
                let _ = helper.DragOver(&POINT { x: at.x, y: at.y }, *effect);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        let target = &self.0.0;
        target.over(None, DROPEFFECT_NONE);
        if let Some(helper) = &target.helper {
            // SAFETY: the interface is alive.
            let _ = unsafe { helper.DragLeave() };
        }
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let target = &self.0.0;
        // SAFETY: as in `DragEnter`.
        let wanted = unsafe {
            *effect = target.over(Some(at), *effect);
            if let (Some(helper), Some(data)) = (&target.helper, data.as_ref()) {
                let _ = helper.Drop(data, &POINT { x: at.x, y: at.y }, *effect);
            }
            *effect != DROPEFFECT_NONE
        };
        target.over(None, DROPEFFECT_NONE);
        if wanted && let Some(landing) = target.landing.upgrade() {
            landing.land(target.hwnd, target.place(at), target.files.take());
        }
        Ok(())
    }
}

/// Programs and shortcuts can be pinned.
pub fn is_program(file: &str) -> bool {
    let kind = file.rsplit('.').next().unwrap_or_default();
    ["exe", "lnk"].iter().any(|known| kind.eq_ignore_ascii_case(known))
}

/// The files as arguments of a program.
pub fn arguments(files: &[String]) -> String {
    files.iter().map(|file| format!("\"{file}\"")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_be_pinned() {
        assert!(is_program(r"C:\a\Tool.EXE") && is_program(r"C:\x y.lnk"));
        assert!(!is_program("notes.txt"));
        assert_eq!(arguments(&["a b".into(), "c".into()]), r#""a b" "c""#);
    }
}
