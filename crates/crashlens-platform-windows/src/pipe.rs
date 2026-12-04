//! Local named pipe transport (Phase 9, `docs/SECURITY.md`).
//!
//! * The server creates the pipe with `FILE_FLAG_FIRST_PIPE_INSTANCE` (no
//!   name squatting), `PIPE_REJECT_REMOTE_CLIENTS` and a DACL: SYSTEM and
//!   Administrators full access, interactive users read/write (to send
//!   requests). Requests are authorized one by one by the caller.
//! * The server waits for clients with overlapped I/O and a stop event,
//!   so it never polls, and each read or write has a timeout so a stuck
//!   client cannot block it.
//! * [`PipeConnection::client_is_admin`] checks the caller's token
//!   (impersonation) for membership in Administrators.

/// Who may connect (SDDL): SYSTEM and Administrators full control,
/// interactive users read and write.
pub const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)";

pub use imp::{connect, PipeClient, PipeConnection, PipeServer};

/// What [`PipeServer::accept`] returned.
pub enum Accepted {
    Client(PipeConnection),
    Stopped,
}

#[cfg(windows)]
mod imp {
    use super::{Accepted, PIPE_SDDL};
    use crate::eventlog::WaitEvent;
    use std::ffi::c_void;
    use std::io;
    use std::time::Duration;

    type Handle = isize;
    const INVALID_HANDLE_VALUE: Handle = -1;
    const PIPE_ACCESS_DUPLEX: u32 = 0x3;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const PIPE_TYPE_BYTE: u32 = 0;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x8;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
    const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
    const ERROR_IO_PENDING: u32 = 997;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const ERROR_PIPE_BUSY: u32 = 231;
    const ERROR_BROKEN_PIPE: u32 = 109;
    const ERROR_NO_DATA: u32 = 232;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;
    const BUFFER: u32 = 64 * 1024;
    const WIN_BUILTIN_ADMINISTRATORS_SID: u32 = 26;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: Handle,
    }

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_size: u32,
            in_size: u32,
            timeout: u32,
            security: *const SecurityAttributes,
        ) -> Handle;
        fn ConnectNamedPipe(pipe: Handle, overlapped: *mut Overlapped) -> i32;
        fn DisconnectNamedPipe(pipe: Handle) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *const c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
        fn ReadFile(file: Handle, buf: *mut u8, len: u32, read: *mut u32, overlapped: *mut Overlapped) -> i32;
        fn WriteFile(file: Handle, buf: *const u8, len: u32, written: *mut u32, overlapped: *mut Overlapped) -> i32;
        fn GetOverlappedResult(file: Handle, overlapped: *mut Overlapped, transferred: *mut u32, wait: i32) -> i32;
        fn CancelIoEx(file: Handle, overlapped: *mut Overlapped) -> i32;
        fn CreateEventW(attributes: *const c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
        fn WaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, ms: u32) -> u32;
        fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
        fn CloseHandle(object: Handle) -> i32;
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
        fn GetLastError() -> u32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl: *const u16,
            revision: u32,
            descriptor: *mut *mut c_void,
            size: *mut u32,
        ) -> i32;
        fn ImpersonateNamedPipeClient(pipe: Handle) -> i32;
        fn RevertToSelf() -> i32;
        fn CreateWellKnownSid(kind: u32, domain: *const c_void, sid: *mut c_void, size: *mut u32) -> i32;
        fn CheckTokenMembership(token: Handle, sid: *const c_void, is_member: *mut i32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_os_error() -> io::Error {
        // SAFETY: no preconditions.
        io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
    }

    struct OwnedHandle(Handle);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: owned handle, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn new_event() -> io::Result<OwnedHandle> {
        // SAFETY: unnamed manual-reset event, initially not set.
        let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if h == 0 {
            return Err(last_os_error());
        }
        Ok(OwnedHandle(h))
    }

    /// Accepts one client at a time on the CrashLens pipe.
    pub struct PipeServer {
        name: Vec<u16>,
    }

    impl PipeServer {
        pub fn new(name: &str) -> Self {
            Self { name: wide(name) }
        }

        fn create_instance(&self) -> io::Result<OwnedHandle> {
            let sddl = wide(PIPE_SDDL);
            let mut sd: *mut c_void = std::ptr::null_mut();
            // SAFETY: NUL-terminated SDDL; `sd` receives a LocalAlloc'd
            // descriptor that is freed below.
            if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, std::ptr::null_mut()) } == 0 {
                return Err(last_os_error());
            }
            let attrs = SecurityAttributes { length: std::mem::size_of::<SecurityAttributes>() as u32, descriptor: sd, inherit: 0 };
            // Always the first instance: if another process holds the name,
            // creation fails instead of joining its pipe.
            let open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE;
            // SAFETY: valid NUL-terminated name and security attributes that
            // live until the call returns.
            let h = unsafe {
                CreateNamedPipeW(self.name.as_ptr(), open_mode, PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, 1, BUFFER, BUFFER, 0, &attrs)
            };
            let err = last_os_error();
            // SAFETY: `sd` was allocated by the conversion above.
            unsafe { LocalFree(sd) };
            if h == INVALID_HANDLE_VALUE {
                return Err(err);
            }
            Ok(OwnedHandle(h))
        }

        /// Waits for a client, or until `stop` is set.
        pub fn accept(&mut self, stop: &WaitEvent) -> io::Result<Accepted> {
            let pipe = self.create_instance()?;
            let event = new_event()?;
            let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, event: event.0 };
            // SAFETY: the pipe is open for overlapped I/O; `ov` and its event
            // stay alive until the operation completes or is cancelled.
            let ok = unsafe { ConnectNamedPipe(pipe.0, &mut ov) };
            if ok == 0 {
                // SAFETY: no preconditions.
                match unsafe { GetLastError() } {
                    ERROR_PIPE_CONNECTED => return Ok(Accepted::Client(PipeConnection::new(pipe)?)),
                    ERROR_IO_PENDING => {}
                    code => return Err(io::Error::from_raw_os_error(code as i32)),
                }
            }
            let handles = [stop.raw(), event.0];
            // SAFETY: two valid event handles.
            let r = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, u32::MAX) };
            if r == WAIT_OBJECT_0 + 1 {
                let mut n = 0;
                // SAFETY: the operation completed; `ov` is the one passed above.
                if unsafe { GetOverlappedResult(pipe.0, &mut ov, &mut n, 0) } == 0 {
                    return Err(last_os_error());
                }
                return Ok(Accepted::Client(PipeConnection::new(pipe)?));
            }
            // Stop requested (or wait failure): cancel and wait for the
            // cancellation so `ov` is not used after it is dropped.
            // SAFETY: cancels the pending connect on this handle.
            unsafe { CancelIoEx(pipe.0, &mut ov) };
            let mut n = 0;
            // SAFETY: waits for the cancelled operation to finish.
            unsafe { GetOverlappedResult(pipe.0, &mut ov, &mut n, 1) };
            Ok(Accepted::Stopped)
        }
    }

    /// One connected client (server side). Reads and writes time out.
    pub struct PipeConnection {
        pipe: OwnedHandle,
        event: OwnedHandle,
        timeout: Duration,
    }

    // SAFETY: handles are used by one thread at a time.
    unsafe impl Send for PipeConnection {}

    impl PipeConnection {
        fn new(pipe: OwnedHandle) -> io::Result<Self> {
            Ok(Self { pipe, event: new_event()?, timeout: Duration::from_secs(5) })
        }

        pub fn set_timeout(&mut self, timeout: Duration) {
            self.timeout = timeout;
        }

        /// Runs one overlapped read or write and waits up to the timeout.
        fn io(&mut self, write: bool, buf: *mut u8, len: u32) -> io::Result<usize> {
            let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, event: self.event.0 };
            let mut n: u32 = 0;
            // SAFETY: `buf` is valid for `len` bytes for the whole operation
            // (we wait for completion or cancellation below); `ov` likewise.
            let ok = unsafe {
                if write {
                    WriteFile(self.pipe.0, buf, len, &mut n, &mut ov)
                } else {
                    ReadFile(self.pipe.0, buf, len, &mut n, &mut ov)
                }
            };
            if ok == 0 {
                // SAFETY: no preconditions.
                let code = unsafe { GetLastError() };
                if code == ERROR_BROKEN_PIPE || code == ERROR_NO_DATA {
                    return Ok(0);
                }
                if code != ERROR_IO_PENDING {
                    return Err(io::Error::from_raw_os_error(code as i32));
                }
                let ms = u32::try_from(self.timeout.as_millis()).unwrap_or(u32::MAX - 1);
                // SAFETY: valid event handle.
                let w = unsafe { WaitForSingleObject(self.event.0, ms) };
                if w == WAIT_TIMEOUT {
                    // SAFETY: cancel, then wait so the buffer is no longer used.
                    unsafe {
                        CancelIoEx(self.pipe.0, &mut ov);
                        GetOverlappedResult(self.pipe.0, &mut ov, &mut n, 1);
                    }
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "pipe client timed out"));
                }
            }
            // SAFETY: the operation finished; read its result.
            if unsafe { GetOverlappedResult(self.pipe.0, &mut ov, &mut n, 1) } == 0 {
                // SAFETY: no preconditions.
                let code = unsafe { GetLastError() };
                if code == ERROR_BROKEN_PIPE || code == ERROR_NO_DATA {
                    return Ok(0);
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            Ok(n as usize)
        }

        /// True when the connected client's token is a member of the
        /// Administrators group (elevated).
        pub fn client_is_admin(&self) -> bool {
            let mut sid = [0u8; 68];
            let mut size = sid.len() as u32;
            // SAFETY: `sid` is writable for `size` bytes.
            if unsafe { CreateWellKnownSid(WIN_BUILTIN_ADMINISTRATORS_SID, std::ptr::null(), sid.as_mut_ptr().cast(), &mut size) } == 0 {
                return false;
            }
            // SAFETY: the pipe is connected; impersonation is reverted below
            // before returning.
            if unsafe { ImpersonateNamedPipeClient(self.pipe.0) } == 0 {
                return false;
            }
            let mut member: i32 = 0;
            // SAFETY: token 0 = the thread's impersonation token; valid SID
            // and out-pointer.
            let ok = unsafe { CheckTokenMembership(0, sid.as_ptr().cast(), &mut member) } != 0;
            // SAFETY: ends the impersonation started above.
            unsafe { RevertToSelf() };
            ok && member != 0
        }
    }

    impl io::Read for PipeConnection {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            self.io(false, buf.as_mut_ptr(), len)
        }
    }

    impl io::Write for PipeConnection {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            // WriteFile does not write through the pointer.
            self.io(true, buf.as_ptr().cast_mut(), len)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for PipeConnection {
        fn drop(&mut self) {
            // SAFETY: the pipe handle is open.
            unsafe { DisconnectNamedPipe(self.pipe.0) };
        }
    }

    /// Client side of the pipe (blocking I/O).
    pub struct PipeClient {
        handle: OwnedHandle,
    }

    /// Connects to the service pipe, waiting up to `timeout` if it is busy.
    pub fn connect(name: &str, timeout: Duration) -> io::Result<PipeClient> {
        let w = wide(name);
        let deadline = std::time::Instant::now() + timeout;
        loop {
            // SAFETY: NUL-terminated name; identification-level
            // impersonation lets the server check group membership only.
            let h = unsafe {
                CreateFileW(w.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, 0)
            };
            if h != INVALID_HANDLE_VALUE {
                return Ok(PipeClient { handle: OwnedHandle(h) });
            }
            // SAFETY: no preconditions.
            let code = unsafe { GetLastError() };
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if code != ERROR_PIPE_BUSY || left.is_zero() {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX - 1).max(1);
            // SAFETY: NUL-terminated name. Blocks until an instance is free
            // or the timeout passes (a kernel wait, not a poll).
            unsafe { WaitNamedPipeW(w.as_ptr(), ms) };
        }
    }

    impl io::Read for PipeClient {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut n: u32 = 0;
            let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            // SAFETY: synchronous read into a buffer valid for `len` bytes.
            if unsafe { ReadFile(self.handle.0, buf.as_mut_ptr(), len, &mut n, std::ptr::null_mut()) } == 0 {
                // SAFETY: no preconditions.
                let code = unsafe { GetLastError() };
                if code == ERROR_BROKEN_PIPE {
                    return Ok(0);
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            Ok(n as usize)
        }
    }

    impl io::Write for PipeClient {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut n: u32 = 0;
            let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            // SAFETY: synchronous write from a buffer valid for `len` bytes.
            if unsafe { WriteFile(self.handle.0, buf.as_ptr(), len, &mut n, std::ptr::null_mut()) } == 0 {
                return Err(last_os_error());
            }
            Ok(n as usize)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Accepted;
    use crate::eventlog::WaitEvent;
    use std::io;
    use std::time::Duration;

    fn unsupported() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "named pipes are only used on Windows")
    }

    pub struct PipeServer;
    impl PipeServer {
        pub fn new(_: &str) -> Self {
            Self
        }
        pub fn accept(&mut self, _: &WaitEvent) -> io::Result<Accepted> {
            Err(unsupported())
        }
    }

    pub struct PipeConnection;
    impl PipeConnection {
        pub fn set_timeout(&mut self, _: Duration) {}
        pub fn client_is_admin(&self) -> bool {
            false
        }
    }
    impl io::Read for PipeConnection {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(unsupported())
        }
    }
    impl io::Write for PipeConnection {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(unsupported())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub struct PipeClient;
    pub fn connect(_: &str, _: Duration) -> io::Result<PipeClient> {
        Err(unsupported())
    }
    impl io::Read for PipeClient {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(unsupported())
        }
    }
    impl io::Write for PipeClient {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(unsupported())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::eventlog::WaitEvent;
    use std::io::{Read, Write};
    use std::time::Duration;

    #[test]
    fn echo_round_trip_and_stop() {
        let name = format!(r"\\.\pipe\CrashLens.Test.{}", std::process::id());
        let stop = std::sync::Arc::new(WaitEvent::new().unwrap());
        let server_stop = std::sync::Arc::clone(&stop);
        let server_name = name.clone();
        let server = std::thread::spawn(move || {
            let mut srv = PipeServer::new(&server_name);
            let mut served = 0;
            loop {
                match srv.accept(&server_stop).unwrap() {
                    Accepted::Stopped => return served,
                    Accepted::Client(mut c) => {
                        let mut buf = [0u8; 5];
                        c.read_exact(&mut buf).unwrap();
                        c.write_all(&buf).unwrap();
                        // The test runner is not necessarily elevated; only
                        // check that the call returns.
                        let _ = c.client_is_admin();
                        served += 1;
                    }
                }
            }
        });
        // The server thread may not have created the pipe yet.
        let mut client = None;
        for _ in 0..250 {
            if let Ok(c) = connect(&name, Duration::from_secs(5)) {
                client = Some(c);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut client = client.expect("server pipe never appeared");
        client.write_all(b"hello").unwrap();
        let mut back = [0u8; 5];
        client.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"hello");
        drop(client);
        stop.set();
        assert_eq!(server.join().unwrap(), 1);
    }
}
