//! Overlapped, message-mode named pipes.
//!
//! Everything is overlapped on purpose: on a synchronous pipe handle a pending read blocks
//! writes on the same handle, which deadlocks a two-way protocol.

use std::{ffi::c_void, ptr::NonNull, time::Duration};

use serde::{Serialize, de::DeserializeOwned};
use windows::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_INCOMPLETE,
            ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_NO_DATA, ERROR_PIPE_BUSY,
            ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
            HLOCAL, LocalFree, WAIT_TIMEOUT, WIN32_ERROR,
        },
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE,
            OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION,
            SECURITY_SQOS_PRESENT, WriteFile,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
                GetNamedPipeServerProcessId, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, SetNamedPipeHandleState,
                WaitNamedPipeW,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::{HSTRING, PWSTR},
};

use crate::{
    IpcError, Result,
    handle::{Event, Handle},
    protocol::{MAX_MESSAGE_BYTES, RunMode},
};

const WRITE_TIMEOUT: Duration = Duration::from_millis(500);

/// Pipe names are machine-wide, so the session id keeps signed-in users apart.
pub fn pipe_name(mode: RunMode) -> Result<String> {
    let mut session = 0;
    // SAFETY: `session` is a valid out-pointer for the duration of the call.
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session)? };
    let suffix = match mode {
        RunMode::DryRun => "-dev",
        RunMode::Shell => "",
    };
    Ok(format!(r"\\.\pipe\rs-shell-ipc-{session}{suffix}"))
}

fn is(error: &windows::core::Error, code: WIN32_ERROR) -> bool {
    error.code() == code.to_hresult()
}

fn map_error(error: windows::core::Error) -> IpcError {
    let closed = [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED];
    if closed.into_iter().any(|code| is(&error, code)) {
        IpcError::Disconnected
    } else {
        IpcError::Windows(error)
    }
}

/// Memory the kernel writes to while an operation is pending.
struct IoBlock {
    overlapped: OVERLAPPED,
    buffer: [u8; MAX_MESSAGE_BYTES],
}

/// One end of a pipe with at most one pending connect or read.
pub struct PipeStream {
    handle: Handle,
    event: Event,
    /// Held as a raw pointer because the kernel aliases it while `pending`.
    block: NonNull<IoBlock>,
    pending: bool,
}

// SAFETY: `block` is heap memory owned by this value alone; overlapped I/O is not tied to the
// thread that started it as long as completion is observed through the event.
unsafe impl Send for PipeStream {}

impl PipeStream {
    fn new(handle: Handle) -> Result<Self> {
        let event = Event::manual_reset()?;
        let block = Box::new(IoBlock {
            overlapped: OVERLAPPED { hEvent: event.raw(), ..Default::default() },
            buffer: [0; MAX_MESSAGE_BYTES],
        });
        Ok(Self { handle, event, block: NonNull::from(Box::leak(block)), pending: false })
    }

    /// Creates a server end. `first` fails with `AlreadyRunning` if the name is taken.
    pub fn listen(name: &str, first: bool) -> Result<Self> {
        let security = SecurityDescriptor::current_user_only()?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.0.0,
            bInheritHandle: false.into(),
        };
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        // SAFETY: `attributes` and the descriptor it points to outlive the call.
        let raw = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(name),
                open_mode,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                MAX_MESSAGE_BYTES as u32,
                MAX_MESSAGE_BYTES as u32,
                0,
                Some(&attributes),
            )
        };
        if raw.is_invalid() {
            let error = windows::core::Error::from_thread();
            return Err(if first && is(&error, ERROR_ACCESS_DENIED) {
                IpcError::AlreadyRunning
            } else {
                error.into()
            });
        }
        // SAFETY: CreateNamedPipeW succeeded, so we own a valid handle.
        Self::new(unsafe { Handle::from_raw(raw) })
    }

    /// Opens the client end. Returns `Disconnected` if no server is listening.
    pub fn connect(name: &str, timeout: Duration) -> Result<Self> {
        let name = HSTRING::from(name);
        let deadline = std::time::Instant::now() + timeout;
        loop {
            // SAFETY: `name` is a valid NUL-terminated string; no other pointers are passed.
            // SECURITY_IDENTIFICATION stops a fake server from impersonating us.
            let opened = unsafe {
                CreateFileW(
                    &name,
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    None,
                )
            };
            match opened {
                Ok(raw) => {
                    // SAFETY: CreateFileW succeeded, so we own a valid handle.
                    let handle = unsafe { Handle::from_raw(raw) };
                    let mode = PIPE_READMODE_MESSAGE;
                    // SAFETY: `mode` is live for the call and the handle is a pipe client end.
                    unsafe { SetNamedPipeHandleState(handle.raw(), Some(&mode), None, None)? };
                    return Self::new(handle);
                }
                Err(error) if is(&error, ERROR_FILE_NOT_FOUND) => {
                    return Err(IpcError::Disconnected);
                }
                Err(error) if is(&error, ERROR_PIPE_BUSY) => {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        return Err(IpcError::Timeout);
                    }
                    // SAFETY: `name` is valid. A timeout is handled by the loop's deadline.
                    let _ = unsafe { WaitNamedPipeW(&name, left.as_millis().max(1) as u32) };
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Signaled when the pending operation completes.
    pub fn completion(&self) -> HANDLE {
        self.event.raw()
    }

    pub fn begin_connect(&mut self) -> Result<()> {
        self.begin(|handle, overlapped, _| {
            // SAFETY: `overlapped` stays allocated until the operation completes (see `Drop`).
            unsafe { ConnectNamedPipe(handle, Some(overlapped)) }
        })
    }

    pub fn begin_read(&mut self) -> Result<()> {
        self.begin(|handle, overlapped, buffer| {
            // SAFETY: both pointers stay allocated until the operation completes (see `Drop`),
            // and nothing in this process reads the buffer before `finish_read`.
            unsafe { ReadFile(handle, Some(&mut *buffer), None, Some(overlapped)) }
        })
    }

    fn begin(
        &mut self,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED, *mut [u8]) -> windows::core::Result<()>,
    ) -> Result<()> {
        assert!(!self.pending, "one operation at a time");
        self.event.reset()?;
        let block = self.block.as_ptr();
        // SAFETY: nothing is pending, so the kernel does not alias the block. Raw places avoid
        // creating references that would overlap the kernel's writes later.
        let (overlapped, buffer) = unsafe {
            (*block).overlapped = OVERLAPPED { hEvent: self.event.raw(), ..Default::default() };
            (&raw mut (*block).overlapped, &raw mut (*block).buffer as *mut [u8])
        };
        match start(self.handle.raw(), overlapped, buffer) {
            // Completed at once: the event is signaled and the result is ready.
            Ok(()) => self.pending = true,
            Err(error) if is(&error, ERROR_IO_PENDING) => self.pending = true,
            // Part of a too-large message arrived; `finish_read` reports it.
            Err(error) if is(&error, ERROR_MORE_DATA) => self.pending = true,
            // The client connected before we asked. No operation was started.
            Err(error) if is(&error, ERROR_PIPE_CONNECTED) => self.event.set()?,
            Err(error) => return Err(map_error(error)),
        }
        Ok(())
    }

    /// Waits for the pending operation and returns the number of bytes transferred.
    fn finish(&mut self) -> Result<usize> {
        if !self.pending {
            return Ok(0);
        }
        let mut bytes = 0;
        // SAFETY: the block belongs to the operation started on this handle.
        let result = unsafe {
            GetOverlappedResult(
                self.handle.raw(),
                &raw const (*self.block.as_ptr()).overlapped,
                &mut bytes,
                true,
            )
        };
        self.pending = false;
        match result {
            Ok(()) => Ok(bytes as usize),
            Err(error) if is(&error, ERROR_MORE_DATA) => Err(IpcError::TooLarge),
            Err(error) => Err(map_error(error)),
        }
    }

    pub fn finish_connect(&mut self) -> Result<()> {
        self.finish().map(|_| ())
    }

    pub fn finish_read<T: DeserializeOwned>(&mut self) -> Result<T> {
        let length = self.finish()?.min(MAX_MESSAGE_BYTES);
        // SAFETY: the read has completed, so the kernel no longer touches the buffer.
        let buffer = unsafe { &(*self.block.as_ptr()).buffer };
        Ok(postcard::from_bytes(&buffer[..length])?)
    }

    /// Waits up to `timeout` for the pending operation. `false` means it is still pending.
    pub fn wait(&self, timeout: Duration) -> Result<bool> {
        if !self.pending {
            return Ok(true);
        }
        let mut bytes = 0;
        // SAFETY: the block belongs to the operation started on this handle.
        let result = unsafe {
            GetOverlappedResultEx(
                self.handle.raw(),
                &raw const (*self.block.as_ptr()).overlapped,
                &mut bytes,
                timeout.as_millis() as u32,
                false,
            )
        };
        match result {
            Err(error) if is(&error, WAIT_TIMEOUT_ERROR) || is(&error, ERROR_IO_INCOMPLETE) => {
                Ok(false)
            }
            // Completed, successfully or not: `finish_*` reports which.
            _ => Ok(true),
        }
    }

    /// Writes one message. A peer that stops reading costs at most `WRITE_TIMEOUT`.
    pub fn write<T: Serialize>(&self, message: &T) -> Result<()> {
        let bytes = postcard::to_stdvec(message)?;
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Err(IpcError::TooLarge);
        }
        let event = Event::manual_reset()?;
        let mut overlapped = OVERLAPPED { hEvent: event.raw(), ..Default::default() };
        let pointer = &raw mut overlapped;
        let mut written = 0;
        // SAFETY: `bytes` and `overlapped` outlive the operation: every path below waits for it
        // to complete or be cancelled before returning.
        unsafe {
            match WriteFile(self.handle.raw(), Some(&bytes), None, Some(pointer)) {
                Ok(()) => return Ok(()),
                Err(error) if is(&error, ERROR_IO_PENDING) => {}
                Err(error) => return Err(map_error(error)),
            }
            let timeout = WRITE_TIMEOUT.as_millis() as u32;
            match GetOverlappedResultEx(self.handle.raw(), pointer, &mut written, timeout, false) {
                Ok(()) => Ok(()),
                Err(error) if is(&error, WAIT_TIMEOUT_ERROR) => {
                    let _ = CancelIoEx(self.handle.raw(), Some(pointer));
                    let _ = GetOverlappedResult(self.handle.raw(), pointer, &mut written, true);
                    Err(IpcError::Timeout)
                }
                Err(error) => Err(map_error(error)),
            }
        }
    }

    /// The process on the other end of a server-side stream.
    pub fn client_pid(&self) -> Result<u32> {
        let mut pid = 0;
        // SAFETY: `pid` is a valid out-pointer and the handle is a connected pipe.
        unsafe { GetNamedPipeClientProcessId(self.handle.raw(), &mut pid)? };
        Ok(pid)
    }

    /// The process on the other end of a client-side stream.
    pub fn server_pid(&self) -> Result<u32> {
        let mut pid = 0;
        // SAFETY: `pid` is a valid out-pointer and the handle is a connected pipe.
        unsafe { GetNamedPipeServerProcessId(self.handle.raw(), &mut pid)? };
        Ok(pid)
    }
}

const WAIT_TIMEOUT_ERROR: WIN32_ERROR = WIN32_ERROR(WAIT_TIMEOUT.0);

impl Drop for PipeStream {
    fn drop(&mut self) {
        if self.pending {
            let mut bytes = 0;
            // SAFETY: cancels our own operation, then waits until the kernel has let go of the
            // block. Errors only mean that it had already completed.
            unsafe {
                let overlapped = &raw const (*self.block.as_ptr()).overlapped;
                let _ = CancelIoEx(self.handle.raw(), Some(overlapped));
                let _ = GetOverlappedResult(self.handle.raw(), overlapped, &mut bytes, true);
            }
        }
        // SAFETY: the block came from `Box::leak` and no operation refers to it any more.
        drop(unsafe { Box::from_raw(self.block.as_ptr()) });
    }
}

/// A security descriptor allocated by Windows with `LocalAlloc`.
struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    /// Full access for the current user and SYSTEM, nothing for anyone else.
    fn current_user_only() -> Result<Self> {
        let sddl = format!("D:P(A;;GA;;;{})(A;;GA;;;SY)", current_user_sid()?);
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the string is NUL-terminated and `descriptor` is a valid out-pointer.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(sddl),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
        }
        Ok(Self(descriptor))
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptor..., which requires LocalFree.
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

fn current_user_sid() -> Result<String> {
    let mut raw = HANDLE::default();
    // SAFETY: the pseudo-handle is always valid and `raw` is a valid out-pointer.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw)? };
    // SAFETY: OpenProcessToken succeeded, so we own the token handle.
    let token = unsafe { Handle::from_raw(raw) };

    // u64 elements keep the buffer aligned for TOKEN_USER. A SID is at most 68 bytes.
    let mut buffer = [0u64; 32];
    let mut length = 0;
    let mut text = PWSTR::null();
    // SAFETY: the buffer is writable, aligned and its true size is passed. On success it holds
    // a TOKEN_USER whose SID points into the same buffer, which outlives its use. The string is
    // copied before it is released with LocalFree, as ConvertSidToStringSidW requires.
    unsafe {
        GetTokenInformation(
            token.raw(),
            TokenUser,
            Some(buffer.as_mut_ptr() as *mut c_void),
            size_of_val(&buffer) as u32,
            &mut length,
        )?;
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = String::from_utf16_lossy(text.as_wide());
        LocalFree(Some(HLOCAL(text.0 as *mut c_void)));
        Ok(sid)
    }
}
