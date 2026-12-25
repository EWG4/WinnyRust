//! Fetches pages from the internet, over HTTPS only.

use std::ffi::c_void;

use anyhow::{Context, Result, bail};
use windows::{
    Win32::Networking::WinHttp::{
        INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DECOMPRESSION,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    },
    core::{HSTRING, PCWSTR, w},
};

/// Nobody needs a longer answer.
const MOST: usize = 12 << 20;

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> Result<Self> {
        if handle.is_null() {
            return Err(windows::core::Error::from_thread()).context("could not open a connection");
        }
        Ok(Self(handle))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle of WinHTTP that is ours, closed once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn split(url: &str) -> Result<(&str, String)> {
    let rest = url.strip_prefix("https://").context("only https addresses")?;
    let (host, path) = rest.find('/').map_or((rest, "/"), |at| rest.split_at(at));
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    if host.is_empty() || !host.chars().all(valid) {
        bail!("not an address: {url}");
    }
    Ok((host, path.to_owned()))
}

/// Waits for the answer, so not for the thread of a window.
pub fn get(url: &str) -> Result<Vec<u8>> {
    let (host, path) = split(url)?;
    let (host, path) = (HSTRING::from(host), HSTRING::from(path));
    // SAFETY: all strings and buffers outlive the calls that use them, buffers come with their
    // length, and the handles are closed in the order they were opened, last first.
    unsafe {
        let agent = w!("rs-shell/1.0");
        let none = PCWSTR::null();
        let session =
            Handle::new(WinHttpOpen(agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, none, none, 0))?;
        WinHttpSetTimeouts(session.0, 8000, 8000, 10_000, 15_000).context("no time limits")?;
        // Not there on every Windows. Then the answer simply comes as it is.
        let _ = WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_DECOMPRESSION,
            // Not "deflate" as well: servers do not agree on what that is, and Windows gives up.
            Some(&WINHTTP_DECOMPRESSION_FLAG_GZIP.to_le_bytes()),
        );
        let connection =
            Handle::new(WinHttpConnect(session.0, &host, INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &path,
            none,
            none,
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).context("could not ask the server")?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .context("the server does not answer")?;
        let (mut status, mut size) = (0u32, 4u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            none,
            Some((&raw mut status).cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .context("the answer has no status")?;
        if status != 200 {
            bail!("the server answered {status}");
        }
        let mut answer = Vec::new();
        let mut buffer = vec![0u8; 64 << 10];
        loop {
            let mut read = 0;
            WinHttpReadData(request.0, buffer.as_mut_ptr().cast(), buffer.len() as u32, &mut read)
                .context("the answer stopped")?;
            if read == 0 {
                return Ok(answer);
            }
            answer.extend_from_slice(&buffer[..read as usize]);
            if answer.len() > MOST {
                bail!("the answer is too long");
            }
        }
    }
}

pub fn text(url: &str) -> Result<String> {
    Ok(String::from_utf8_lossy(&get(url)?).into_owned())
}

/// For words inside an address.
pub fn escape(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(split("https://a.b/c?d=e").unwrap(), ("a.b", "/c?d=e".into()));
        assert_eq!(split("https://a.b").unwrap(), ("a.b", "/".into()));
        assert!(split("http://a.b").is_err() && split("https://a b/").is_err());
        assert!(split("https://user@a.b/").is_err());
        assert_eq!(escape("بغداد a"), "%D8%A8%D8%BA%D8%AF%D8%A7%D8%AF%20a");
    }
}
