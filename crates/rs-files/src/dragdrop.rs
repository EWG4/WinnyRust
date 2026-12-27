//! Dragging files out of and into the window. What happens on a drop is decided by the folder's
//! own drop target, so it is the same as in File Explorer: move or copy by drive, Ctrl, Shift
//! and Alt, and a menu with the right button. Browsers and chat programs accept the files too.

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Weak,
};

use windows::{
    Win32::{
        Foundation::{HWND, POINT, POINTL},
        Graphics::Gdi::ScreenToClient,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject},
            Ole::{
                DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
                IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::Shell::{
            BHID_DataObject, BHID_SFUIObject, CLSID_DragDropHelper, IDropTargetHelper, SHDoDragDrop,
        },
    },
    core::{Ref, Result, implement},
};

use crate::ops;

/// What the window tells about a place under the pointer.
pub trait DropZone {
    /// The folder that would receive the files, or `None`. Called with client coordinates in
    /// pixels, and with `None` when the drag has left.
    fn drop_at(&self, hwnd: HWND, at: Option<(i32, i32)>) -> Option<PathBuf>;

    /// The files came down at this place. `true` if the window has dealt with them, because they
    /// were its own and only changed their place on the screen.
    fn take(&self, at: (i32, i32)) -> bool {
        let _ = at;
        false
    }
}

/// The files in every form other programs understand, as File Explorer offers them.
fn data_object(items: &[PathBuf]) -> Result<IDataObject> {
    // SAFETY: the interface is alive.
    unsafe { ops::array(items)?.BindToHandler(None, &BHID_DataObject) }
}

fn drop_target(folder: &Path) -> Result<IDropTarget> {
    // SAFETY: the interface is alive.
    unsafe { ops::item(folder)?.BindToHandler(None, &BHID_SFUIObject) }
}

/// Lets the user drag `items` anywhere. Returns when they are dropped, and what was done.
pub fn drag(hwnd: HWND, items: &[PathBuf]) -> Result<DROPEFFECT> {
    let data = data_object(items)?;
    let allowed = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);
    // SAFETY: the data object is alive. Without a source of our own, the shell provides one,
    // with the usual picture under the pointer.
    unsafe { SHDoDragDrop(Some(hwnd), &data, None, allowed) }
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

impl std::ops::Deref for DropTarget {
    type Target = Target;

    fn deref(&self) -> &Target {
        &self.0.0
    }
}

struct Target {
    hwnd: HWND,
    zone: Weak<dyn DropZone>,
    data: RefCell<Option<IDataObject>>,
    /// The folder under the pointer and its own drop target.
    folder: RefCell<Option<(PathBuf, Option<IDropTarget>)>>,
    helper: Option<IDropTargetHelper>,
    allowed: Cell<DROPEFFECT>,
}

/// Registered until dropped.
pub struct Registration(HWND);

impl Registration {
    /// Needs OLE on this thread.
    pub fn new(hwnd: HWND, zone: Weak<dyn DropZone>) -> Result<Self> {
        // SAFETY: the window is ours and alive; the helper is optional.
        unsafe {
            let helper = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok();
            let target: IDropTarget = DropTarget(SameThread(Target {
                hwnd,
                zone,
                data: RefCell::default(),
                folder: RefCell::default(),
                helper,
                allowed: Cell::default(),
            }))
            .into();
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

impl Target {
    /// From the corner of the content, in pixels.
    fn client(&self, at: &POINTL) -> (i32, i32) {
        let mut point = POINT { x: at.x, y: at.y };
        // SAFETY: `point` is a valid in/out pointer.
        let _ = unsafe { ScreenToClient(self.hwnd, &mut point) };
        let margin = rs_ui::view::margin_of(self.hwnd);
        (point.x - margin, point.y - margin)
    }

    /// Changes to the folder under the pointer, and returns its answer.
    fn move_to(&self, keys: MODIFIERKEYS_FLAGS, at: &POINTL) -> DROPEFFECT {
        let Some(zone) = self.zone.upgrade() else { return DROPEFFECT_NONE };
        let folder = zone.drop_at(self.hwnd, Some(self.client(at)));
        let current = self.folder.borrow().as_ref().map(|(path, _)| path.clone());
        let mut effect = self.allowed.get();
        if current != folder {
            self.leave();
            let data = self.data.borrow().clone();
            if let (Some(path), Some(data)) = (folder, data) {
                // SAFETY: all interfaces are alive; `effect` is a valid in/out pointer.
                let target = drop_target(&path)
                    .and_then(|target| unsafe {
                        target.DragEnter(&data, keys, *at, &mut effect).map(|()| target)
                    })
                    .inspect_err(|error| tracing::debug!(%error, "not a place for files"))
                    .ok();
                let accepted = target.is_some();
                self.folder.replace(Some((path, target)));
                return if accepted { effect } else { DROPEFFECT_NONE };
            }
            return DROPEFFECT_NONE;
        }
        let target = self.folder.borrow().as_ref().and_then(|(_, target)| target.clone());
        match target {
            // SAFETY: as above.
            Some(target) if unsafe { target.DragOver(keys, *at, &mut effect) }.is_ok() => effect,
            _ => DROPEFFECT_NONE,
        }
    }

    fn leave(&self) {
        let left = self.folder.take();
        if let Some((_, Some(target))) = left {
            // SAFETY: the interface is alive.
            let _ = unsafe { target.DragLeave() };
        }
    }

    fn finish(&self) {
        self.data.replace(None);
        if let Some(zone) = self.zone.upgrade() {
            zone.drop_at(self.hwnd, None);
        }
    }
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.data.replace(data.cloned());
        // SAFETY: OLE passes a valid in/out pointer; the helper is alive.
        unsafe {
            self.allowed.set(*effect);
            *effect = self.move_to(keys, at);
            if let (Some(helper), Some(data)) = (&self.helper, &*self.data.borrow()) {
                let point = POINT { x: at.x, y: at.y };
                let _ = helper.DragEnter(self.hwnd, data, &point, *effect);
            }
        }
        Ok(())
    }

    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        // SAFETY: as in `DragEnter`.
        unsafe {
            self.allowed.set(*effect);
            *effect = self.move_to(keys, at);
            if let Some(helper) = &self.helper {
                let _ = helper.DragOver(&POINT { x: at.x, y: at.y }, *effect);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.leave();
        self.finish();
        if let Some(helper) = &self.helper {
            // SAFETY: the interface is alive.
            let _ = unsafe { helper.DragLeave() };
        }
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        // SAFETY: as in `DragEnter`. The target is taken out first, so that nothing is borrowed
        // while Windows shows its menu or its questions.
        unsafe {
            self.allowed.set(*effect);
            let mut result = self.move_to(keys, at);
            if let (Some(helper), Some(data)) = (&self.helper, data.as_ref()) {
                let _ = helper.Drop(data, &POINT { x: at.x, y: at.y }, result);
            }
            let folder = self.folder.take();
            let own = self.zone.upgrade().is_some_and(|zone| zone.take(self.client(at)));
            if let (Some((_, Some(target))), Some(data)) = (folder, data.as_ref()) {
                if own || result == DROPEFFECT_NONE {
                    result = DROPEFFECT_NONE;
                    let _ = target.DragLeave();
                } else {
                    result = *effect;
                    if let Err(error) = target.Drop(data, keys, *at, &mut result) {
                        tracing::warn!(%error, "the drop failed");
                    }
                }
            }
            *effect = result;
        }
        self.finish();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::{Ole::OleInitialize, SystemServices::MK_LBUTTON};

    use super::*;

    /// The same calls OLE makes for a drag from one folder into another.
    #[test]
    fn dropping_moves_the_files() {
        let root = std::env::temp_dir().join(format!("rs-files-drop-{}", std::process::id()));
        let to = root.join("to here");
        std::fs::create_dir_all(&to).unwrap();
        let files = vec![root.join("a.txt"), root.join("ملف.txt")];
        files.iter().for_each(|file| std::fs::write(file, "x").unwrap());
        // SAFETY: OLE for this test thread; every pointer is valid for its call.
        unsafe {
            let _ = OleInitialize(None);
            let data = data_object(&files).unwrap();
            let target = drop_target(&to).unwrap();
            let all = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);
            let mut effect = all;
            let at = POINTL::default();
            target.DragEnter(&data, MK_LBUTTON, at, &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_MOVE, "the same drive moves");
            target.Drop(&data, MODIFIERKEYS_FLAGS(0), at, &mut effect).unwrap();
        }
        // The shell finishes on a thread of its own.
        let moved = || to.join("a.txt").exists() && to.join("ملف.txt").exists();
        for _ in 0..60 {
            if moved() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(moved() && !files[0].exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
