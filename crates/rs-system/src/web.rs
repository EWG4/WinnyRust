//! Asks a server for something small, over HTTPS only.

use windows::{
    Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetTimeouts,
    },
    core::{Error, HSTRING, PCWSTR, Result, w},
};

struct Internet(*mut std::ffi::c_void);

impl Internet {
    fn new(handle: *mut std::ffi::c_void) -> Result<Self> {
        if handle.is_null() { Err(Error::from_thread()) } else { Ok(Self(handle)) }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: opened by WinHTTP and closed once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn refused(what: &str) -> Error {
    Error::new(windows::Win32::Foundation::E_FAIL, what)
}

/// The text at an address. The same rules as for `bytes`.
pub fn text(host: &str, path: &str, most: usize) -> Result<String> {
    String::from_utf8(bytes(host, path, most)?).map_err(|_| refused("the answer is not text"))
}

/// What is at an address. More than `most` bytes are an error, like every answer but "OK". Waits, so
/// not for a thread with windows.
pub fn bytes(host: &str, path: &str, most: usize) -> Result<Vec<u8>> {
    const HTTPS: u16 = 443;
    const PATIENCE: i32 = 15_000;
    // Large pictures are only drawn when somebody asks for them.
    let answer = if most > 1 << 20 { 90_000 } else { PATIENCE };
    let (host, path) = (HSTRING::from(host), HSTRING::from(path));
    // SAFETY: the strings and buffers outlive the calls and are given with their sizes. The handles
    // are closed in the opposite order. WinHTTP checks the certificate.
    unsafe {
        let proxy = WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY;
        let session =
            Internet::new(WinHttpOpen(w!("rs-shell"), proxy, PCWSTR::null(), PCWSTR::null(), 0))?;
        WinHttpSetTimeouts(session.0, PATIENCE, PATIENCE, PATIENCE, answer)?;
        let connection = Internet::new(WinHttpConnect(session.0, &host, HTTPS, 0))?;
        let request = Internet::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &path,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let (mut status, mut size) = (0u32, size_of::<u32>() as u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut size,
            std::ptr::null_mut(),
        )?;
        if status != 200 {
            return Err(refused(&format!("the server answered {status}")));
        }
        let mut body = Vec::new();
        let mut part = [0u8; 8192];
        loop {
            let mut count = 0;
            WinHttpReadData(request.0, part.as_mut_ptr().cast(), part.len() as u32, &mut count)?;
            if count == 0 {
                return Ok(body);
            }
            body.extend_from_slice(&part[..count as usize]);
            if body.len() > most {
                return Err(refused("the answer is too long"));
            }
        }
    }
}
