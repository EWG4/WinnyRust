//! RAII windows with a safe-ish handler trait, and the message loop.

use std::{cell::Cell, ffi::c_void, rc::Rc};

use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
            GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, IDC_ARROW, LoadCursorW, MSG,
            RegisterClassExW, SetWindowLongPtrW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
            WM_NCCREATE, WM_NCDESTROY, WNDCLASSEXW,
        },
    },
    core::{HSTRING, PCWSTR},
};

/// Receives a window's messages.
///
/// Takes `&self` because Win32 re-enters: `DestroyWindow`, `TrackPopupMenuEx` and others deliver
/// messages before they return. Never hold a `RefCell` borrow across such a call.
pub trait WindowHandler {
    /// Return `None` to get the default behavior.
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT>;
}

pub struct WindowOptions<'a> {
    pub class: &'a str,
    pub title: &'a str,
    pub style: WINDOW_STYLE,
    pub ex_style: WINDOW_EX_STYLE,
    pub rect: RECT,
}

/// An owned window, destroyed on drop. Must stay on the thread that created it.
pub struct Window {
    hwnd: HWND,
    alive: Rc<Cell<bool>>,
    owned: Cell<bool>,
}

/// Lives in the window's user data from `WM_NCCREATE` to `WM_NCDESTROY`.
struct Attached {
    handler: Rc<dyn WindowHandler>,
    alive: Rc<Cell<bool>>,
}

impl Window {
    pub fn create(
        options: &WindowOptions<'_>,
        handler: Rc<dyn WindowHandler>,
    ) -> windows::core::Result<Self> {
        let instance = register_class(options.class)?;
        let alive = Rc::new(Cell::new(true));
        let attached = Rc::new(Attached { handler, alive: Rc::clone(&alive) });
        let RECT { left, top, right, bottom } = options.rect;
        // SAFETY: the class is registered and the strings outlive the call. `attached` is alive
        // for the whole call, and WM_NCCREATE takes its own strong reference to it.
        let hwnd = unsafe {
            CreateWindowExW(
                options.ex_style,
                &HSTRING::from(options.class),
                &HSTRING::from(options.title),
                options.style,
                left,
                top,
                right - left,
                bottom - top,
                None,
                None,
                Some(instance),
                Some(Rc::as_ptr(&attached).cast::<c_void>()),
            )?
        };
        Ok(Self { hwnd, alive, owned: Cell::new(true) })
    }

    /// The window will destroy itself.
    pub fn release(&self) {
        self.owned.set(false);
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if self.alive.get() && self.owned.get() {
            // SAFETY: the window exists and belongs to this thread (`Window` is not `Send`).
            if let Err(error) = unsafe { DestroyWindow(self.hwnd) } {
                tracing::warn!(%error, "DestroyWindow failed");
            }
        }
    }
}

fn register_class(name: &str) -> windows::core::Result<HINSTANCE> {
    let name = HSTRING::from(name);
    // SAFETY: the class structure and strings are valid for the calls. `window_proc` has the
    // required signature. Registering an existing class fails harmlessly: only this function
    // registers classes, so the existing one is identical.
    unsafe {
        let instance = HINSTANCE::from(GetModuleHandleW(None)?);
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&class);
        Ok(instance)
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Windows calls this on the window's own thread. In WM_NCCREATE `l` points to a
    // CREATESTRUCTW whose lpCreateParams is the `Attached` passed by `Window::create`. User data
    // is null or a strong `Rc<Attached>` reference stored here, released once in WM_NCDESTROY.
    // Taking another reference per message keeps the handler alive even if it destroys the window.
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(l.0 as *const CREATESTRUCTW);
            let attached = create.lpCreateParams as *const Attached;
            Rc::increment_strong_count(attached);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, attached as isize);
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Attached;
        if pointer.is_null() {
            return DefWindowProcW(hwnd, msg, w, l);
        }
        Rc::increment_strong_count(pointer);
        let attached = Rc::from_raw(pointer);
        let result = attached.handler.message(hwnd, msg, w, l);
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            attached.alive.set(false);
            drop(Rc::from_raw(pointer));
        }
        result.unwrap_or_else(|| DefWindowProcW(hwnd, msg, w, l))
    }
}

/// Runs until `WM_QUIT` and returns its exit code.
pub fn run_message_loop() -> windows::core::Result<i32> {
    run_message_loop_with(|_| false)
}

/// Like [`run_message_loop`]. Messages for which `filter` returns `true` go no further.
pub fn run_message_loop_with(filter: impl Fn(&MSG) -> bool) -> windows::core::Result<i32> {
    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` is a valid out-pointer; dispatching a message we just received is sound.
        unsafe {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                0 => return Ok(msg.wParam.0 as i32),
                -1 => return Err(windows::core::Error::from_thread()),
                _ if filter(&msg) => {}
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}
