use std::ffi::c_void;
use std::io::{self, Read};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Networking::WinHttp::*;

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> io::Result<Self> {
        if raw.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // Each handle is owned by exactly one guard.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

pub(super) struct Response {
    pub(super) status: u32,
    // WinHTTP requires the request to be closed before its connection and session.
    request: Handle,
    _connection: Handle,
    _session: Handle,
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Response {
    pub(super) fn get(host: &str, path: &str, headers: &str) -> io::Result<Self> {
        let agent = wide(concat!("Atlas-Terminal/", env!("CARGO_PKG_VERSION")));
        let host = wide(host);
        let path = wide(path);
        let method = wide("GET");
        let headers = wide(headers);
        // Requests begin with HTTPS. WinHTTP's default redirects prohibit HTTPS to HTTP.
        // Strings are NUL-terminated and live for the duration of each call.
        unsafe {
            let session = Handle::new(WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                null(),
                null(),
                0,
            ))?;
            checked(WinHttpSetTimeouts(
                session.0, 10_000, 10_000, 15_000, 15_000,
            ))?;
            let connection = Handle::new(WinHttpConnect(session.0, host.as_ptr(), 443, 0))?;
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                method.as_ptr(),
                path.as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE,
            ))?;
            checked(WinHttpSendRequest(
                request.0,
                headers.as_ptr(),
                (headers.len() - 1) as u32,
                null(),
                0,
                0,
                0,
            ))?;
            checked(WinHttpReceiveResponse(request.0, null_mut()))?;

            let mut status = 0u32;
            let mut size = size_of::<u32>() as u32;
            checked(WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut status as *mut u32).cast(),
                &mut size,
                null_mut(),
            ))?;
            Ok(Self {
                status,
                request,
                _connection: connection,
                _session: session,
            })
        }
    }

    pub(super) fn header(&self, name: &str) -> Option<String> {
        let name = wide(name);
        let mut size = 0;
        // First ask for the byte count. An absent header leaves it at zero.
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_CUSTOM,
                name.as_ptr(),
                null_mut(),
                &mut size,
                null_mut(),
            );
            if size == 0 {
                return None;
            }
            let mut buffer = vec![0u16; (size as usize).div_ceil(size_of::<u16>())];
            checked(WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_CUSTOM,
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut size,
                null_mut(),
            ))
            .ok()?;
            let end = buffer
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(buffer.len());
            String::from_utf16(&buffer[..end]).ok()
        }
    }
}

impl Read for Response {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }

        let mut length = 0u32;
        let capacity = buffer.len().min(u32::MAX as usize) as u32;
        // A successful zero-length read is EOF. A failure remains an I/O error.
        checked(unsafe {
            WinHttpReadData(
                self.request.0,
                buffer.as_mut_ptr().cast(),
                capacity,
                &mut length,
            )
        })?;
        Ok(length as usize)
    }
}
