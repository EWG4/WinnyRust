//! Notices when something changes in a folder.

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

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
    stop: Arc<Event>,
}

/// Closed when neither the window nor the thread needs it any more.
struct Event(HANDLE);

// SAFETY: an event handle may be used from any thread.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the event is ours, and this was the last one to use it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Watch {
    /// Never waits for the drive: a hard disk that sleeps takes many seconds to answer.
    pub fn start(folder: &Path, hwnd: HWND, message: u32, serial: usize) -> Option<Self> {
        // SAFETY: no pointers are passed.
        let stop = Arc::new(Event(unsafe { CreateEventW(None, true, false, None) }.ok()?));
        let (signal, target) = (Arc::clone(&stop), hwnd.0 as isize);
        let folder = HSTRING::from(folder);
        std::thread::Builder::new()
            .name("watch".into())
            .spawn(move || watch(&folder, &signal, target, message, serial))
            .ok()?;
        Some(Self { stop })
    }
}

fn watch(folder: &HSTRING, stop: &Event, target: isize, message: u32, serial: usize) {
    /// If it took longer, something may have changed before anybody was watching.
    const SLOW: Duration = Duration::from_millis(200);
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_ATTRIBUTES;
    let started = Instant::now();
    // SAFETY: the string outlives the call. The notification is closed once, below, and the event
    // stays open as long as `stop` is borrowed.
    unsafe {
        let changes = match FindFirstChangeNotificationW(folder, false, filter) {
            Ok(changes) => changes,
            Err(error) => return tracing::debug!(%error, "cannot watch this folder"),
        };
        let post = || {
            let _ = PostMessageW(Some(HWND(target as *mut _)), message, WPARAM(serial), LPARAM(0));
        };
        if started.elapsed() > SLOW && WaitForSingleObject(stop.0, 0) != WAIT_OBJECT_0 {
            post();
        }
        loop {
            let woken = WaitForMultipleObjects(&[stop.0, changes], false, INFINITE);
            if woken.0 != WAIT_OBJECT_0.0 + 1 || WaitForSingleObject(stop.0, QUIET) == WAIT_OBJECT_0
            {
                break;
            }
            post();
            if FindNextChangeNotification(changes).is_err() {
                break;
            }
        }
        let _ = FindCloseChangeNotification(changes);
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the event is open as long as we have it.
        let _ = unsafe { SetEvent(self.stop.0) };
    }
}
