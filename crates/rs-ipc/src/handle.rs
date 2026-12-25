//! RAII wrappers for kernel handles.

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::Threading::{CreateEventW, ResetEvent, SetEvent},
    },
    core::PCWSTR,
};

/// An owned kernel handle, closed on drop.
#[derive(Debug)]
pub struct Handle(HANDLE);

// SAFETY: kernel handles are process-wide values and may be used and closed from any thread.
unsafe impl Send for Handle {}
// SAFETY: the kernel synchronizes access; `&Handle` only exposes the raw value.
unsafe impl Sync for Handle {}

impl Handle {
    /// Takes ownership of `raw`.
    ///
    /// # Safety
    /// `raw` must be a valid handle closable with `CloseHandle`, and nothing else may close it.
    pub unsafe fn from_raw(raw: HANDLE) -> Self {
        Self(raw)
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: we own the handle and this is the only place that closes it.
            if let Err(error) = unsafe { CloseHandle(self.0) } {
                tracing::warn!(%error, "CloseHandle failed");
            }
        }
    }
}

/// An unnamed event object.
#[derive(Debug)]
pub struct Event(Handle);

impl Event {
    pub fn auto_reset() -> windows::core::Result<Self> {
        Self::create(false)
    }

    pub fn manual_reset() -> windows::core::Result<Self> {
        Self::create(true)
    }

    fn create(manual: bool) -> windows::core::Result<Self> {
        // SAFETY: no pointers are passed; the returned handle is owned by us alone.
        unsafe { Ok(Self(Handle::from_raw(CreateEventW(None, manual, false, PCWSTR::null())?))) }
    }

    pub fn set(&self) -> windows::core::Result<()> {
        // SAFETY: the event handle is valid for as long as `self` lives.
        unsafe { SetEvent(self.0.raw()) }
    }

    pub fn reset(&self) -> windows::core::Result<()> {
        // SAFETY: the event handle is valid for as long as `self` lives.
        unsafe { ResetEvent(self.0.raw()) }
    }

    pub fn raw(&self) -> HANDLE {
        self.0.raw()
    }
}
