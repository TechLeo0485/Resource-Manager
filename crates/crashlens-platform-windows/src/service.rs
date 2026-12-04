//! Windows service lifecycle (Service Control Manager) and console stop.
//!
//! [`run_service`] connects to the SCM, reports start and running states,
//! and calls the given body with a [`StopSignal`]. Stop, shutdown and
//! preshutdown requests set the signal; the body returns, and the service
//! is reported as stopped. Installing or starting the service is done
//! by the user with `scripts/install-service.ps1`, never automatically.

use crate::eventlog::{EvtError, WaitEvent};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// Why the service was asked to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopKind {
    /// Not asked to stop.
    None,
    /// The SCM, an administrator or Ctrl+C.
    Requested,
    /// Windows is shutting down.
    SystemShutdown,
}

/// A stop request shared with the service body. Waitable (no polling).
pub struct StopSignal {
    event: WaitEvent,
    kind: AtomicU8,
}

impl StopSignal {
    pub fn new() -> Result<Arc<Self>, EvtError> {
        Ok(Arc::new(Self { event: WaitEvent::new()?, kind: AtomicU8::new(0) }))
    }

    pub fn request(&self, kind: StopKind) {
        let code = match kind {
            StopKind::None => return,
            StopKind::Requested => 1,
            StopKind::SystemShutdown => 2,
        };
        // A shutdown reason is never downgraded to a plain request.
        self.kind.fetch_max(code, Ordering::SeqCst);
        self.event.set();
    }

    pub fn kind(&self) -> StopKind {
        match self.kind.load(Ordering::SeqCst) {
            0 => StopKind::None,
            1 => StopKind::Requested,
            _ => StopKind::SystemShutdown,
        }
    }

    pub fn is_requested(&self) -> bool {
        self.kind() != StopKind::None
    }

    /// The waitable event, for `eventlog::wait_any`.
    pub fn event(&self) -> &WaitEvent {
        &self.event
    }
}

/// Error from service registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceError {
    pub operation: &'static str,
    pub code: u32,
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} failed (Win32 error {})", self.operation, self.code)
    }
}

impl std::error::Error for ServiceError {}

impl ServiceError {
    /// The process was not started by the Service Control Manager.
    pub fn not_started_by_scm(&self) -> bool {
        self.code == 1063
    }
}

pub type ServiceBody = Box<dyn FnOnce(Arc<StopSignal>) -> u32 + Send>;

pub use imp::{run_service, stop_on_ctrl_c};

#[cfg(windows)]
mod imp {
    use super::{ServiceBody, ServiceError, StopKind, StopSignal};
    use std::ffi::c_void;
    use std::sync::{Arc, Mutex, OnceLock};

    type Handle = isize;

    #[repr(C)]
    struct ServiceTableEntry {
        name: *mut u16,
        proc_: Option<unsafe extern "system" fn(u32, *mut *mut u16)>,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct ServiceStatus {
        service_type: u32,
        current_state: u32,
        controls_accepted: u32,
        win32_exit_code: u32,
        service_specific_exit_code: u32,
        check_point: u32,
        wait_hint: u32,
    }

    const SERVICE_WIN32_OWN_PROCESS: u32 = 0x10;
    const SERVICE_STOPPED: u32 = 1;
    const SERVICE_START_PENDING: u32 = 2;
    const SERVICE_STOP_PENDING: u32 = 3;
    const SERVICE_RUNNING: u32 = 4;
    const SERVICE_ACCEPT_STOP: u32 = 0x1;
    const SERVICE_ACCEPT_SHUTDOWN: u32 = 0x4;
    const SERVICE_ACCEPT_PRESHUTDOWN: u32 = 0x100;
    const SERVICE_CONTROL_STOP: u32 = 1;
    const SERVICE_CONTROL_INTERROGATE: u32 = 4;
    const SERVICE_CONTROL_SHUTDOWN: u32 = 5;
    const SERVICE_CONTROL_PRESHUTDOWN: u32 = 0xF;
    const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
    const ERROR_SERVICE_SPECIFIC_ERROR: u32 = 1066;

    #[link(name = "advapi32")]
    extern "system" {
        fn StartServiceCtrlDispatcherW(table: *const ServiceTableEntry) -> i32;
        fn RegisterServiceCtrlHandlerExW(
            name: *const u16,
            handler: unsafe extern "system" fn(u32, u32, *mut c_void, *mut c_void) -> u32,
            context: *mut c_void,
        ) -> Handle;
        fn SetServiceStatus(handle: Handle, status: *const ServiceStatus) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
        fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }

    /// State shared with the SCM callbacks, which have no Rust context.
    struct Shared {
        name: Vec<u16>,
        body: Mutex<Option<ServiceBody>>,
        stop: Arc<StopSignal>,
        status_handle: Mutex<Handle>,
    }

    static SHARED: OnceLock<Shared> = OnceLock::new();
    static CONSOLE_STOP: OnceLock<Arc<StopSignal>> = OnceLock::new();

    fn report(state: u32, exit_code: u32, wait_hint: u32) {
        let Some(shared) = SHARED.get() else { return };
        let handle = *shared.status_handle.lock().unwrap_or_else(|e| e.into_inner());
        if handle == 0 {
            return;
        }
        let accepted = if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_PRESHUTDOWN
        } else {
            0
        };
        let status = ServiceStatus {
            service_type: SERVICE_WIN32_OWN_PROCESS,
            current_state: state,
            controls_accepted: accepted,
            win32_exit_code: if exit_code == 0 { 0 } else { ERROR_SERVICE_SPECIFIC_ERROR },
            service_specific_exit_code: exit_code,
            check_point: u32::from(state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING),
            wait_hint,
        };
        // SAFETY: `handle` came from RegisterServiceCtrlHandlerExW; `status`
        // is a valid SERVICE_STATUS.
        unsafe { SetServiceStatus(handle, &status) };
    }

    unsafe extern "system" fn handler(control: u32, _event_type: u32, _data: *mut c_void, _ctx: *mut c_void) -> u32 {
        let Some(shared) = SHARED.get() else { return ERROR_CALL_NOT_IMPLEMENTED };
        match control {
            SERVICE_CONTROL_STOP => {
                shared.stop.request(StopKind::Requested);
                report(SERVICE_STOP_PENDING, 0, 30_000);
                0
            }
            SERVICE_CONTROL_SHUTDOWN | SERVICE_CONTROL_PRESHUTDOWN => {
                shared.stop.request(StopKind::SystemShutdown);
                report(SERVICE_STOP_PENDING, 0, 30_000);
                0
            }
            SERVICE_CONTROL_INTERROGATE => 0,
            _ => ERROR_CALL_NOT_IMPLEMENTED,
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
        let Some(shared) = SHARED.get() else { return };
        // SAFETY: the name is NUL-terminated and lives in a static; the
        // handler is a valid function for the process lifetime.
        let h = unsafe { RegisterServiceCtrlHandlerExW(shared.name.as_ptr(), handler, std::ptr::null_mut()) };
        if h == 0 {
            return;
        }
        *shared.status_handle.lock().unwrap_or_else(|e| e.into_inner()) = h;
        report(SERVICE_START_PENDING, 0, 30_000);
        let body = shared.body.lock().unwrap_or_else(|e| e.into_inner()).take();
        report(SERVICE_RUNNING, 0, 0);
        let exit_code = match body {
            Some(body) => body(Arc::clone(&shared.stop)),
            None => 1,
        };
        report(SERVICE_STOPPED, exit_code, 0);
    }

    /// Runs `body` as the service `name`. Blocks until the service stops.
    pub fn run_service(name: &str, stop: Arc<StopSignal>, body: ServiceBody) -> Result<(), ServiceError> {
        let shared = Shared {
            name: name.encode_utf16().chain(std::iter::once(0)).collect(),
            body: Mutex::new(Some(body)),
            stop,
            status_handle: Mutex::new(0),
        };
        if SHARED.set(shared).is_err() {
            return Err(ServiceError { operation: "run_service (already running)", code: 0 });
        }
        let Some(shared) = SHARED.get() else {
            return Err(ServiceError { operation: "run_service", code: 0 });
        };
        let mut name_buf = shared.name.clone();
        let table = [
            ServiceTableEntry { name: name_buf.as_mut_ptr(), proc_: Some(service_main) },
            ServiceTableEntry { name: std::ptr::null_mut(), proc_: None },
        ];
        // SAFETY: the table is terminated by a null entry and outlives the
        // call, which blocks until the service stops.
        if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
            // SAFETY: no preconditions.
            return Err(ServiceError { operation: "StartServiceCtrlDispatcherW", code: unsafe { GetLastError() } });
        }
        Ok(())
    }

    unsafe extern "system" fn console_handler(_ctrl_type: u32) -> i32 {
        if let Some(stop) = CONSOLE_STOP.get() {
            stop.request(StopKind::Requested);
            1
        } else {
            0
        }
    }

    /// Ctrl+C / Ctrl+Break / console close set `stop` (console mode).
    pub fn stop_on_ctrl_c(stop: Arc<StopSignal>) -> bool {
        if CONSOLE_STOP.set(stop).is_err() {
            return false;
        }
        // SAFETY: registers a handler function valid for the process lifetime.
        unsafe { SetConsoleCtrlHandler(Some(console_handler), 1) != 0 }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{ServiceBody, ServiceError, StopSignal};
    use std::sync::Arc;

    pub fn run_service(_: &str, _: Arc<StopSignal>, _: ServiceBody) -> Result<(), ServiceError> {
        Err(ServiceError { operation: "run_service", code: 50 })
    }

    pub fn stop_on_ctrl_c(_: Arc<StopSignal>) -> bool {
        false
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn stop_signal_keeps_the_strongest_reason() {
        let s = StopSignal::new().unwrap();
        assert_eq!(s.kind(), StopKind::None);
        s.request(StopKind::SystemShutdown);
        s.request(StopKind::Requested);
        assert_eq!(s.kind(), StopKind::SystemShutdown);
        assert_eq!(
            crate::eventlog::wait_any(&[s.event()], Some(std::time::Duration::ZERO)).unwrap(),
            crate::eventlog::Wake::Signaled(0)
        );
    }

    #[test]
    fn dispatcher_outside_the_scm_fails_cleanly() {
        let stop = StopSignal::new().unwrap();
        let err = run_service("CrashLensTest", stop, Box::new(|_| 0)).unwrap_err();
        assert!(err.not_started_by_scm(), "{err}");
    }
}
