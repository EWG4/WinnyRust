//! Notices when something changes in a folder.

use std::path::Path;

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::Threading::{
            CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::HSTRING,
};

/// Changes come in bursts; the window hears about each burst once.
const QUIET: u32 = 250;

/// Until dropped, `message` is posted with `serial` after changes.
pub struct Watch {
    stop: Handle,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Handle(HANDLE);

// SAFETY: an event handle may be used from any thread.
unsafe impl Send for Handle {}

impl Watch {
    pub fn start(folder: &Path, hwnd: HWND, message: u32, serial: usize) -> Option<Self> {
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE
            | FILE_NOTIFY_CHANGE_ATTRIBUTES;
        // SAFETY: the string outlives the call. Both handles are closed once: the event by
        // `Drop`, the notification by the thread.
        let (stop, changes) = unsafe {
            let changes = FindFirstChangeNotificationW(&HSTRING::from(folder), false, filter)
                .inspect_err(|error| tracing::debug!(%error, "cannot watch this folder"))
                .ok()?;
            let stop = CreateEventW(None, true, false, None).ok()?;
            (Handle(stop), Handle(changes))
        };
        let (signal, target) = (Handle(stop.0), hwnd.0 as isize);
        let thread = std::thread::Builder::new()
            .name("watch".into())
            .spawn(move || {
                let (signal, changes) = (signal, changes);
                // SAFETY: both handles stay open while this thread runs: `Drop` waits for it.
                unsafe {
                    loop {
                        let woken = WaitForMultipleObjects(&[signal.0, changes.0], false, INFINITE);
                        if woken.0 != WAIT_OBJECT_0.0 + 1
                            || WaitForSingleObject(signal.0, QUIET) == WAIT_OBJECT_0
                        {
                            break;
                        }
                        let window = HWND(target as *mut _);
                        let _ = PostMessageW(Some(window), message, WPARAM(serial), LPARAM(0));
                        if FindNextChangeNotification(changes.0).is_err() {
                            break;
                        }
                    }
                    let _ = FindCloseChangeNotification(changes.0);
                }
            })
            .ok()?;
        Some(Self { stop, thread: Some(thread) })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the event is ours and closed after the thread that uses it has ended.
        unsafe {
            let _ = SetEvent(self.stop.0);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            let _ = CloseHandle(self.stop.0);
        }
    }
}
