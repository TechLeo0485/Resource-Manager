//! NVMe drive health (SMART / health information log page), read-only
//! (decision D9).
//!
//! Each `\\.\PhysicalDriveN` is opened for reading and queried with
//! `IOCTL_STORAGE_QUERY_PROPERTY` for the NVMe health log (page 0x02).
//! Nothing is written to the drive. SATA drives (ATA SMART) are not read
//! yet and are reported as unavailable, as are drives behind controllers
//! (RAID / Intel RST) that block the query.

use crashlens_core::reading::Reading;

/// Fields of the NVMe health information log that CrashLens keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvmeHealth {
    /// Bit field; any non-zero value is a critical warning.
    pub critical_warning: u8,
    /// Composite temperature in °C, if reported.
    pub temperature_c: Option<i32>,
    pub available_spare_pct: u8,
    pub percentage_used: u8,
    pub unsafe_shutdowns: u64,
    pub media_errors: u64,
}

/// Parses a 512-byte NVMe health information log.
pub fn parse_health_log(log: &[u8]) -> Option<NvmeHealth> {
    if log.len() < 512 {
        return None;
    }
    let u64_at = |o: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&log[o..o + 8]);
        u64::from_le_bytes(b)
    };
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    Some(NvmeHealth {
        critical_warning: log[0],
        temperature_c: (kelvin > 0).then(|| i32::from(kelvin) - 273),
        available_spare_pct: log[3],
        percentage_used: log[5],
        unsafe_shutdowns: u64_at(144),
        media_errors: u64_at(160),
    })
}

/// Health of every physical drive found (`PhysicalDriveN` number and the
/// reading or the reason it is unavailable).
pub fn drive_health() -> Vec<(u32, Reading<NvmeHealth>)> {
    imp::drive_health()
}

#[cfg(windows)]
mod imp {
    use super::{parse_health_log, NvmeHealth};
    use crashlens_core::reading::{Reading, UnavailableKind};
    use std::ffi::c_void;

    type Handle = isize;
    const INVALID_HANDLE_VALUE: Handle = -1;
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY: u32 = 50;
    const PROPERTY_STANDARD_QUERY: u32 = 0;
    const PROTOCOL_TYPE_NVME: u32 = 3;
    const NVME_DATA_TYPE_LOG_PAGE: u32 = 2;
    const NVME_LOG_PAGE_HEALTH_INFO: u32 = 2;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    const ERROR_ACCESS_DENIED: u32 = 5;
    const MAX_DRIVES: u32 = 16;

    /// `STORAGE_PROPERTY_QUERY` header (8 bytes) +
    /// `STORAGE_PROTOCOL_SPECIFIC_DATA` (40 bytes) + the 512-byte log.
    const HEADER: usize = 8;
    const SPECIFIC: usize = 40;
    const LOG: usize = 512;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *const c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        fn DeviceIoControl(
            device: Handle,
            code: u32,
            in_buf: *mut c_void,
            in_size: u32,
            out_buf: *mut c_void,
            out_size: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(object: Handle) -> i32;
        fn GetLastError() -> u32;
    }

    fn put(buf: &mut [u8], offset: usize, v: u32) {
        buf[offset..offset + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn get(buf: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes([buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]])
    }

    fn query(handle: Handle) -> Reading<NvmeHealth> {
        let mut buf = vec![0u8; HEADER + SPECIFIC + LOG];
        put(&mut buf, 0, STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY);
        put(&mut buf, 4, PROPERTY_STANDARD_QUERY);
        put(&mut buf, HEADER, PROTOCOL_TYPE_NVME);
        put(&mut buf, HEADER + 4, NVME_DATA_TYPE_LOG_PAGE);
        put(&mut buf, HEADER + 8, NVME_LOG_PAGE_HEALTH_INFO);
        put(&mut buf, HEADER + 12, 0);
        put(&mut buf, HEADER + 16, SPECIFIC as u32); // ProtocolDataOffset
        put(&mut buf, HEADER + 20, LOG as u32); // ProtocolDataLength
        let mut returned: u32 = 0;
        let len = buf.len() as u32;
        let ptr = buf.as_mut_ptr().cast::<c_void>();
        // SAFETY: `handle` is an open device handle; the same buffer is
        // used for input and output and is valid for `len` bytes; no
        // overlapped I/O. This IOCTL only reads device data.
        let ok = unsafe { DeviceIoControl(handle, IOCTL_STORAGE_QUERY_PROPERTY, ptr, len, ptr, len, &mut returned, std::ptr::null_mut()) };
        if ok == 0 {
            // SAFETY: no preconditions.
            let code = unsafe { GetLastError() };
            return Reading::unavailable(
                UnavailableKind::BlockedByController,
                format!("NVMe health query not supported for this drive or controller (Win32 error {code}); SATA SMART is not read yet"),
            );
        }
        // Output: STORAGE_PROTOCOL_DATA_DESCRIPTOR = Version, Size, then the
        // protocol-specific data whose offset is relative to its start.
        let data_offset = get(&buf, HEADER + 16) as usize;
        let data_len = get(&buf, HEADER + 20) as usize;
        let start = HEADER + data_offset;
        if data_len < LOG || start + LOG > buf.len() {
            return Reading::unavailable(UnavailableKind::ProviderError, "NVMe health log reply is too short");
        }
        match parse_health_log(&buf[start..start + LOG]) {
            Some(h) => Reading::available(h),
            None => Reading::unavailable(UnavailableKind::ProviderError, "NVMe health log could not be parsed"),
        }
    }

    pub fn drive_health() -> Vec<(u32, Reading<NvmeHealth>)> {
        let mut out = Vec::new();
        for n in 0..MAX_DRIVES {
            let name: Vec<u16> = format!(r"\\.\PhysicalDrive{n}").encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: NUL-terminated name; read access with sharing so
            // nothing else is blocked; no template.
            let h = unsafe {
                CreateFileW(name.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, 0)
            };
            if h == INVALID_HANDLE_VALUE {
                // SAFETY: no preconditions.
                let code = unsafe { GetLastError() };
                match code {
                    ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => continue,
                    ERROR_ACCESS_DENIED => out.push((
                        n,
                        Reading::unavailable(UnavailableKind::RequiresElevation, "opening the drive needs administrator rights"),
                    )),
                    _ => out.push((n, Reading::unavailable(UnavailableKind::ProviderError, format!("CreateFileW failed (Win32 error {code})")))),
                }
                continue;
            }
            out.push((n, query(h)));
            // SAFETY: the handle was opened above and is closed once.
            unsafe { CloseHandle(h) };
        }
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use super::NvmeHealth;
    use crashlens_core::reading::Reading;

    pub fn drive_health() -> Vec<(u32, Reading<NvmeHealth>)> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_synthetic_health_log() {
        let mut log = [0u8; 512];
        log[0] = 0x04; // reliability degraded
        log[1..3].copy_from_slice(&318u16.to_le_bytes()); // 45 °C
        log[3] = 100;
        log[5] = 7;
        log[144..152].copy_from_slice(&12u64.to_le_bytes());
        log[160..168].copy_from_slice(&3u64.to_le_bytes());
        let h = parse_health_log(&log).unwrap();
        assert_eq!(h.critical_warning, 4);
        assert_eq!(h.temperature_c, Some(45));
        assert_eq!((h.available_spare_pct, h.percentage_used), (100, 7));
        assert_eq!((h.unsafe_shutdowns, h.media_errors), (12, 3));
        assert_eq!(parse_health_log(&log[..100]), None);
        let zero = parse_health_log(&[0u8; 512]).unwrap();
        assert_eq!(zero.temperature_c, None, "0 K means not reported");
    }
}
