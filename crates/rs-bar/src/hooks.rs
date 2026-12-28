//! Out-of-context WinEvent hooks: nothing is injected into other processes. Windows queues
//! events to this thread and calls back from its message loop.

use std::cell::Cell;

use rs_ui::view;
use windows::core::w;

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY,
            EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE,
            EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND,
            FindWindowW, GA_ROOT, GUI_INMOVESIZE, GUITHREADINFO, GetAncestor, GetGUIThreadInfo,
            OBJID_WINDOW, PostMessageW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
        },
    },
};

use crate::{takeover, windows_list::class_name};

/// What happened since the last look. Events only set flags, so a burst costs one refresh.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Changes {
    pub foreground: bool,
    pub windows: bool,
    pub location: bool,
}

thread_local! {
    static PENDING: Cell<Changes> = const {
        Cell::new(Changes { foreground: false, windows: false, location: false })
    };
    static TARGET: Cell<(isize, u32)> = const { Cell::new((0, 0)) };
}

pub fn take_changes() -> Changes {
    PENDING.take()
}

/// Whether somebody drags the window in front, or one of its edges.
pub fn is_dragging() -> bool {
    let mut info =
        GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: `info` has its size set and is valid for the call. 0 means the thread in front.
    unsafe { GetGUIThreadInfo(0, &mut info) }.is_ok() && info.flags.contains(GUI_INMOVESIZE)
}

struct Hook(HWINEVENTHOOK);

impl Hook {
    fn new(first: u32, last: u32, process: u32) -> windows::core::Result<Self> {
        // SAFETY: out-of-context hooks take no module, and the callback has the right signature.
        let hook = unsafe {
            SetWinEventHook(
                first,
                last,
                None,
                Some(on_event),
                process,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() { Err(windows::core::Error::from_thread()) } else { Ok(Self(hook)) }
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the hook was created on this thread (`Hook` is not `Send`) and is ours.
        if !unsafe { UnhookWinEvent(self.0) }.as_bool() {
            tracing::warn!("UnhookWinEvent failed");
        }
    }
}

pub struct Hooks {
    _global: Vec<Hook>,
    /// Moves are reported many times a second for every window and for the mouse pointer, so
    /// this hook covers one process: the one in the foreground.
    location: Option<(u32, Hook)>,
}

impl Hooks {
    /// Posts `message` to `target` when something changed; then call [`take_changes`].
    pub fn install(target: HWND, message: u32) -> windows::core::Result<Self> {
        TARGET.set((target.0 as isize, message));
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            // CREATE, DESTROY, SHOW, HIDE
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        let global = ranges
            .into_iter()
            .map(|(first, last)| Hook::new(first, last, 0))
            .collect::<windows::core::Result<_>>()?;
        Ok(Self { _global: global, location: None })
    }

    /// Follows the moves of `process`' windows, or of none for 0.
    pub fn follow(&mut self, process: u32) {
        if self.location.as_ref().is_some_and(|(current, _)| *current == process) {
            return;
        }
        self.location = None;
        if process == 0 {
            return;
        }
        match Hook::new(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, process) {
            Ok(hook) => self.location = Some((process, hook)),
            // The process may have just exited.
            Err(error) => tracing::debug!(%error, process, "cannot follow the process"),
        }
    }
}

/// The desktop has a shelf for what is dragged.
fn tell_desktop() {
    // SAFETY: a static string that ends with NUL; posting takes no pointers.
    let _ = unsafe {
        FindWindowW(w!("rs-desktop-icons"), None).and_then(|desktop| {
            PostMessageW(Some(desktop), view::drag_message(), WPARAM(0), LPARAM(0))
        })
    };
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    // Everything else is about controls, carets, menus and the mouse pointer.
    if object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 || hwnd.is_invalid() {
        return;
    }
    // SAFETY: a stale handle only makes the call return null.
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    // Child windows are irrelevant. A destroyed window no longer has a root to compare with.
    if root != hwnd && !(event == EVENT_OBJECT_DESTROY && root.is_invalid()) {
        return;
    }
    if matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_SHOW) {
        let class = class_name(hwnd);
        if event == EVENT_OBJECT_SHOW && class == "SysDragImage" {
            // The picture below the pointer. Windows has no other sign for a drag.
            return tell_desktop();
        }
        takeover::seen(hwnd, &class);
    }
    let before = PENDING.get();
    let mut changes = before;
    match event {
        EVENT_SYSTEM_FOREGROUND => changes.foreground = true,
        EVENT_OBJECT_LOCATIONCHANGE => changes.location = true,
        _ => changes.windows = true,
    }
    PENDING.set(changes);
    if before == Changes::default() {
        let (target, message) = TARGET.get();
        // SAFETY: posting takes no pointers; a stale target only makes the call fail.
        let _ =
            unsafe { PostMessageW(Some(HWND(target as *mut _)), message, WPARAM(0), LPARAM(0)) };
    }
}
