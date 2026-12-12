use std::io;
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_UNLIMITED_INSTANCES,
};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

pub(crate) trait WriteBytes {
    fn write_some(&self, buf: &[u8]) -> io::Result<usize>;
}

pub(crate) trait ReadBytes {
    fn read_some(&self, buf: &mut [u8]) -> io::Result<usize>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IoMode {
    Overlapped,
    Blocking,
}

pub(crate) struct NamedPipe {
    h: HANDLE,
    mode: IoMode,
    closed: AtomicBool,
    write_deadline: Mutex<Option<Instant>>,
}

unsafe impl Send for NamedPipe {}
unsafe impl Sync for NamedPipe {}

impl NamedPipe {
    fn new(h: HANDLE, mode: IoMode) -> NamedPipe {
        NamedPipe {
            h,
            mode,
            closed: AtomicBool::new(false),
            write_deadline: Mutex::new(None),
        }
    }

    pub(crate) fn open(name: &str) -> io::Result<NamedPipe> {
        let wide = wide(name);
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(NamedPipe::new(h, IoMode::Overlapped))
    }

    pub(crate) fn create_server(name: &str, buf_bytes: u32) -> io::Result<NamedPipe> {
        let wide = wide(name);
        let h = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                0,
                PIPE_UNLIMITED_INSTANCES,
                buf_bytes,
                buf_bytes,
                0,
                ptr::null(),
            )
        };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        unsafe { ConnectNamedPipe(h, ptr::null_mut()) };
        Ok(NamedPipe::new(h, IoMode::Blocking))
    }

    pub(crate) fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        unsafe {
            CancelIoEx(self.h, ptr::null());
            CloseHandle(self.h);
        }
    }

    pub(crate) fn set_write_deadline(&self, deadline: Option<Instant>) {
        *self.write_deadline.lock().expect("write deadline") = deadline;
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn closed_err(&self) -> io::Error {
        io::Error::new(io::ErrorKind::NotConnected, "named pipe is closed")
    }
}

impl Drop for NamedPipe {
    fn drop(&mut self) {
        self.close();
    }
}

impl ReadBytes for NamedPipe {
    fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.is_closed() {
            return Err(self.closed_err());
        }
        let len = buf.len().min(u32::MAX as usize) as u32;
        match self.mode {
            IoMode::Overlapped => overlapped_op(self.h, buf.as_mut_ptr(), len, IoDir::Read, None),
            IoMode::Blocking => blocking_op(self.h, buf.as_mut_ptr(), len, IoDir::Read),
        }
    }
}

impl WriteBytes for NamedPipe {
    fn write_some(&self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.is_closed() {
            return Err(self.closed_err());
        }
        let len = buf.len().min(u32::MAX as usize) as u32;
        match self.mode {
            IoMode::Overlapped => {
                let deadline = *self.write_deadline.lock().expect("write deadline");
                overlapped_op(self.h, buf.as_ptr() as *mut u8, len, IoDir::Write, deadline)
            }
            IoMode::Blocking => blocking_op(self.h, buf.as_ptr() as *mut u8, len, IoDir::Write),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum IoDir {
    Read,
    Write,
}

fn blocking_op(h: HANDLE, buf: *mut u8, len: u32, dir: IoDir) -> io::Result<usize> {
    let mut n: u32 = 0;
    let ok = unsafe {
        match dir {
            IoDir::Read => ReadFile(h, buf, len, &mut n, ptr::null_mut()),
            IoDir::Write => WriteFile(h, buf as *const u8, len, &mut n, ptr::null_mut()),
        }
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

fn overlapped_op(
    h: HANDLE,
    buf: *mut u8,
    len: u32,
    dir: IoDir,
    deadline: Option<Instant>,
) -> io::Result<usize> {
    let event = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut ov = OVERLAPPED {
        hEvent: event,
        ..OVERLAPPED::default()
    };
    let mut n: u32 = 0;
    let started = unsafe {
        match dir {
            IoDir::Read => ReadFile(h, buf, len, &mut n, &mut ov),
            IoDir::Write => WriteFile(h, buf as *const u8, len, &mut n, &mut ov),
        }
    };
    let outcome = if started != 0 {
        Ok(n as usize)
    } else {
        let err = unsafe { GetLastError() };
        if err != ERROR_IO_PENDING {
            Err(io::Error::from_raw_os_error(err as i32))
        } else {
            let wait_ms = match deadline {
                None => INFINITE,
                Some(d) => d
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(u32::MAX as u128) as u32,
            };
            match unsafe { WaitForSingleObject(event, wait_ms) } {
                WAIT_OBJECT_0 => overlapped_result(h, &ov),
                WAIT_TIMEOUT => {
                    drain(h, event, &ov);
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "named pipe deadline exceeded",
                    ))
                }
                _ => {
                    let e = io::Error::last_os_error();
                    drain(h, event, &ov);
                    Err(e)
                }
            }
        }
    };
    unsafe { CloseHandle(event) };
    outcome
}

fn drain(h: HANDLE, event: HANDLE, ov: &OVERLAPPED) {
    unsafe {
        CancelIoEx(h, ov);
        WaitForSingleObject(event, INFINITE);
    }
    let _ = overlapped_result(h, ov);
}

fn overlapped_result(h: HANDLE, ov: &OVERLAPPED) -> io::Result<usize> {
    let mut done: u32 = 0;
    let ok = unsafe { GetOverlappedResult(h, ov, &mut done, 0) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(done as usize)
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
