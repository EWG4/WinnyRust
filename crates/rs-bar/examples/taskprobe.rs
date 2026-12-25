//! A window that uses everything a program can put on its taskbar button. For tests in the VM.

use std::cell::{Cell, RefCell};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        },
        UI::{
            Shell::{
                ITaskbarList3, TBPF_ERROR, TBPF_NORMAL, TBPF_PAUSED, THB_FLAGS, THB_ICON,
                THB_TOOLTIP, THBF_ENABLED, THUMBBUTTON, TaskbarList,
            },
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

thread_local! {
    static LIST: RefCell<Option<ITaskbarList3>> = const { RefCell::new(None) };
    static STEP: Cell<u64> = const { Cell::new(0) };
}

extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: a plain window procedure with valid arguments from Windows.
    unsafe {
        let created = RegisterWindowMessageW(w!("TaskbarButtonCreated"));
        if msg == created {
            let _ = SetWindowTextW(hwnd, w!("Probe: button created"));
            if let Ok(list) =
                CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            {
                let _ = list.HrInit();
                let icon = LoadIconW(None, IDI_WARNING).unwrap_or_default();
                let _ = list.SetOverlayIcon(hwnd, icon, w!("Three messages"));
                let buttons = [1u32, 2, 3].map(|id| {
                    let mut tip = [0u16; 260];
                    tip[..6].copy_from_slice(&"Button".encode_utf16().collect::<Vec<_>>());
                    let kind = [IDI_INFORMATION, IDI_ERROR, IDI_QUESTION][id as usize - 1];
                    THUMBBUTTON {
                        dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                        iId: id,
                        hIcon: LoadIconW(None, kind).unwrap_or_default(),
                        szTip: tip,
                        dwFlags: THBF_ENABLED,
                        ..Default::default()
                    }
                });
                let _ = list.ThumbBarAddButtons(hwnd, &buttons);
                LIST.set(Some(list));
            }
            SetTimer(Some(hwnd), 1, 400, None);
        }
        match msg {
            WM_TIMER => {
                let step = STEP.get() + 1;
                STEP.set(step);
                LIST.with_borrow(|list| {
                    let Some(list) = list else { return };
                    let _ = list.SetProgressValue(hwnd, step % 30, 30);
                    let state = match step / 30 % 3 {
                        0 => TBPF_NORMAL,
                        1 => TBPF_PAUSED,
                        _ => TBPF_ERROR,
                    };
                    let _ = list.SetProgressState(hwnd, state);
                });
            }
            WM_COMMAND => {
                let text = format!("Probe: pressed {}\0", w.0 & 0xffff);
                let text: Vec<u16> = text.encode_utf16().collect();
                let _ = SetWindowTextW(hwnd, windows::core::PCWSTR(text.as_ptr()));
            }
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
    }
    LRESULT(0)
}

fn main() {
    // SAFETY: an ordinary window with a static class name.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            lpszClassName: w!("taskprobe"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let _ = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("taskprobe"),
            w!("Probe"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            200,
            200,
            500,
            300,
            None,
            None,
            None,
            None,
        );
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}
