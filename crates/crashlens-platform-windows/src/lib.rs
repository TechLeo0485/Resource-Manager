//! Native Windows API access.
//!
//! This is the only CrashLens crate that may contain `unsafe` code. Every
//! `unsafe` block must have a `// SAFETY:` comment. Functions return
//! [`Reading`] values: a failed or unsupported query becomes an explicit
//! "unavailable" reading, never a made-up number.
//!
//! On non-Windows targets every query reports `NotSupportedByPlatformApi`,
//! so the platform-independent crates can still be type-checked there.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod eventlog;
pub mod nvme;
pub mod nvml;
pub mod pdh;
pub mod pipe;
pub mod service;
pub mod system;

use crashlens_core::reading::Reading;

/// Physical and commit memory status at one instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryStatus {
    pub total_physical_bytes: u64,
    pub available_physical_bytes: u64,
    /// Windows' own 0-100 estimate of physical memory in use.
    pub memory_load_pct: u32,
    /// Commit limit (physical memory plus page files).
    pub commit_limit_bytes: u64,
    pub commit_available_bytes: u64,
}

impl MemoryStatus {
    pub fn commit_used_bytes(&self) -> u64 {
        self.commit_limit_bytes
            .saturating_sub(self.commit_available_bytes)
    }
}

/// Milliseconds since the system started (`GetTickCount64`). This counter
/// is monotonic within a boot. With Fast Startup it does not reset on a
/// "shutdown", so it must not be used alone to identify boots.
pub fn uptime_ms() -> Reading<u64> {
    imp::uptime_ms()
}

/// Current memory status (`GlobalMemoryStatusEx`).
pub fn memory_status() -> Reading<MemoryStatus> {
    imp::memory_status()
}

#[cfg(windows)]
mod imp {
    use super::MemoryStatus;
    use crashlens_core::reading::{Reading, UnavailableKind};
    use windows::Win32::System::SystemInformation::{
        GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };

    pub fn uptime_ms() -> Reading<u64> {
        // SAFETY: GetTickCount64 takes no arguments and has no preconditions.
        Reading::available(unsafe { GetTickCount64() })
    }

    pub fn memory_status() -> Reading<MemoryStatus> {
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `status` is a valid, writable MEMORYSTATUSEX whose dwLength
        // is set to the structure size, as the API requires.
        match unsafe { GlobalMemoryStatusEx(&mut status) } {
            Ok(()) => Reading::available(MemoryStatus {
                total_physical_bytes: status.ullTotalPhys,
                available_physical_bytes: status.ullAvailPhys,
                memory_load_pct: status.dwMemoryLoad,
                commit_limit_bytes: status.ullTotalPageFile,
                commit_available_bytes: status.ullAvailPageFile,
            }),
            Err(e) => Reading::unavailable(
                UnavailableKind::ProviderError,
                format!("GlobalMemoryStatusEx failed: {e}"),
            ),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::MemoryStatus;
    use crashlens_core::reading::{Reading, UnavailableKind};

    const REASON: &str = "CrashLens only supports Windows";

    pub fn uptime_ms() -> Reading<u64> {
        Reading::unavailable(UnavailableKind::NotSupportedByPlatformApi, REASON)
    }

    pub fn memory_status() -> Reading<MemoryStatus> {
        Reading::unavailable(UnavailableKind::NotSupportedByPlatformApi, REASON)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn uptime_is_available_and_positive() {
        let up = uptime_ms();
        assert!(*up.value().expect("GetTickCount64 is always available") > 0);
    }

    #[test]
    fn memory_status_is_consistent() {
        let m = memory_status();
        let m = m.value().expect("GlobalMemoryStatusEx should succeed");
        assert!(m.total_physical_bytes > 0);
        assert!(m.available_physical_bytes <= m.total_physical_bytes);
        assert!(m.memory_load_pct <= 100);
        assert!(m.commit_limit_bytes >= m.commit_available_bytes);
    }
}
