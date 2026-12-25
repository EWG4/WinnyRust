//! COM on a thread of its own.

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// Does something on a thread without windows and waits for it. Newer parts of Windows answer
/// later, and on a thread with windows that only waits the answer would never arrive.
/// `None` if there is no thread.
pub fn apart<T: Send>(work: impl FnOnce() -> T + Send) -> Option<T> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().name("apart".into());
        let running = thread.spawn_scoped(scope, || {
            // SAFETY: COM for this thread, balanced below. `work` leaves no objects behind.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let result = work();
            if com.is_ok() {
                // SAFETY: pairs with the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
            result
        });
        running
            .inspect_err(|error| tracing::error!(%error, "could not start a thread"))
            .ok()?
            .join()
            .ok()
    })
}
