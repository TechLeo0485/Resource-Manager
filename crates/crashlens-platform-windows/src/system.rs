//! Read-only system queries: registry values, CPU times, processes, this
//! process's own resource use, and loaded kernel drivers.
//!
//! Nothing here changes system state. Registry keys are opened with
//! `KEY_READ` only. Processes are identified by image name; no command
//! lines, window titles or memory contents are read.

use crashlens_core::reading::Reading;

/// Cumulative system CPU times in 100 ns units (`GetSystemTimes`). Kernel
/// time includes idle time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuTimes {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

impl CpuTimes {
    /// Busy and kernel-busy percentages between two readings, or `None` if
    /// no time passed (or the counters went backwards).
    pub fn usage_since(&self, earlier: &CpuTimes) -> Option<(f64, f64)> {
        let idle = self.idle.checked_sub(earlier.idle)?;
        let kernel = self.kernel.checked_sub(earlier.kernel)?;
        let user = self.user.checked_sub(earlier.user)?;
        let total = kernel + user;
        if total == 0 || idle > kernel {
            return None;
        }
        let busy = (total - idle) as f64 / total as f64 * 100.0;
        let kernel_busy = (kernel - idle) as f64 / total as f64 * 100.0;
        Some((busy.clamp(0.0, 100.0), kernel_busy.clamp(0.0, 100.0)))
    }
}

/// One running process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    /// Executable file name only (e.g. `explorer.exe`).
    pub image_name: String,
    pub thread_count: u32,
    /// Kernel + user CPU time in 100 ns units, if the process could be opened.
    pub cpu_time: Option<u64>,
    pub working_set_bytes: Option<u64>,
    pub private_bytes: Option<u64>,
    pub handle_count: Option<u32>,
}

/// This process's own resource use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfUsage {
    /// Kernel + user CPU time in 100 ns units.
    pub cpu_time: u64,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
}

/// A loaded kernel driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverModule {
    /// File name, e.g. `nvlddmkm.sys`.
    pub name: String,
    /// Full path, when it could be resolved.
    pub path: Option<String>,
    /// File version `a.b.c.d` from the version resource.
    pub version: Option<String>,
    /// File modification time (UTC ms), as a proxy for the driver date.
    pub modified_utc_ms: Option<i64>,
}

/// Registry root keys used here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hive {
    LocalMachine,
}

/// A registry value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegValue {
    Dword(u32),
    Qword(u64),
    String(String),
}

/// Reads one registry value (read-only access).
pub fn registry_value(hive: Hive, subkey: &str, value: &str) -> Reading<RegValue> {
    imp::registry_value(hive, subkey, value)
}

/// Windows' boot counter (`BootId`), which increases with every boot.
/// Decision D6; where Windows keeps it must still be confirmed on the
/// target machine (ARCHITECTURE.md).
pub fn boot_counter() -> Reading<u64> {
    const KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
    match registry_value(Hive::LocalMachine, KEY, "BootId") {
        Reading::Available { value: RegValue::Dword(v) } => Reading::available(u64::from(v)),
        Reading::Available { value: RegValue::Qword(v) } => Reading::available(v),
        Reading::Available { value: RegValue::String(_) } => Reading::unavailable(
            crashlens_core::reading::UnavailableKind::ProviderError,
            "BootId has an unexpected registry type",
        ),
        Reading::Unavailable { reason } => Reading::Unavailable { reason },
    }
}

/// `"<product> <display version> (build <build>.<ubr>)"`, from the registry.
pub fn os_description() -> Reading<String> {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let text = |name: &str| match registry_value(Hive::LocalMachine, KEY, name) {
        Reading::Available { value: RegValue::String(s) } => Some(s),
        Reading::Available { value: RegValue::Dword(v) } => Some(v.to_string()),
        _ => None,
    };
    match text("CurrentBuild") {
        Some(build) => {
            let product = text("ProductName").unwrap_or_else(|| "Windows".into());
            let display = text("DisplayVersion").map(|d| format!(" {d}")).unwrap_or_default();
            let ubr = text("UBR").map(|u| format!(".{u}")).unwrap_or_default();
            Reading::available(format!("{product}{display} (build {build}{ubr})"))
        }
        None => Reading::unavailable(
            crashlens_core::reading::UnavailableKind::ProviderError,
            "CurrentBuild not readable",
        ),
    }
}

pub fn cpu_times() -> Reading<CpuTimes> {
    imp::cpu_times()
}

/// Every running process with what could be read about it. Processes that
/// cannot be opened (protected, or already exited) keep `None` fields.
pub fn processes() -> Reading<Vec<ProcessInfo>> {
    imp::processes()
}

pub fn self_usage() -> Reading<SelfUsage> {
    imp::self_usage()
}

/// Loaded kernel drivers (`EnumDeviceDrivers`) with file versions.
pub fn loaded_drivers() -> Reading<Vec<DriverModule>> {
    imp::loaded_drivers()
}

/// Waits up to `timeout` for a process handle (e.g. from
/// `std::process::Child::as_raw_handle`) to exit. Returns true if it exited.
pub fn wait_for_process(handle: isize, timeout: std::time::Duration) -> bool {
    imp::wait_for_process(handle, timeout)
}

/// Number of logical processors.
pub fn logical_processors() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
}

/// Converts `\SystemRoot\…` and `\??\C:\…` driver paths to normal paths.
pub fn normalize_driver_path(raw: &str, system_root: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("\\systemroot\\") {
        format!("{}{}", system_root.trim_end_matches('\\'), &raw["\\systemroot".len()..])
    } else if let Some(rest) = raw.strip_prefix("\\??\\") {
        rest.to_owned()
    } else if lower.starts_with("system32\\") {
        format!("{}\\{}", system_root.trim_end_matches('\\'), raw)
    } else {
        raw.to_owned()
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crashlens_core::reading::UnavailableKind;
    use std::ffi::c_void;

    type Handle = isize;
    type Hkey = isize;

    const HKEY_LOCAL_MACHINE: Hkey = 0x8000_0002_u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    const RRF_RT_REG_QWORD: u32 = 0x0000_0040;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const REG_DWORD: u32 = 4;
    const REG_QWORD: u32 = 11;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_MORE_DATA: u32 = 234;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: Handle = -1;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const MAX_PATH: usize = 260;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    impl FileTime {
        fn get(self) -> u64 {
            (u64::from(self.high) << 32) | u64::from(self.low)
        }
    }

    #[repr(C)]
    struct ProcessEntry32W {
        size: u32,
        usage: u32,
        pid: u32,
        default_heap_id: usize,
        module_id: u32,
        threads: u32,
        parent_pid: u32,
        pri_class_base: i32,
        flags: u32,
        exe_file: [u16; MAX_PATH],
    }

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct VsFixedFileInfo {
        signature: u32,
        struc_version: u32,
        file_version_ms: u32,
        file_version_ls: u32,
        product_version_ms: u32,
        product_version_ls: u32,
        file_flags_mask: u32,
        file_flags: u32,
        file_os: u32,
        file_type: u32,
        file_subtype: u32,
        file_date_ms: u32,
        file_date_ls: u32,
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: Hkey,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            value_type: *mut u32,
            data: *mut c_void,
            data_len: *mut u32,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn GetCurrentProcess() -> Handle;
        fn GetProcessTimes(
            process: Handle,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn K32GetProcessMemoryInfo(process: Handle, counters: *mut ProcessMemoryCountersEx, cb: u32) -> i32;
        fn GetProcessHandleCount(process: Handle, count: *mut u32) -> i32;
        fn GetProcessIoCounters(process: Handle, counters: *mut IoCounters) -> i32;
        fn K32EnumDeviceDrivers(bases: *mut *mut c_void, cb: u32, needed: *mut u32) -> i32;
        fn K32GetDeviceDriverFileNameW(base: *mut c_void, name: *mut u16, size: u32) -> u32;
        fn GetSystemWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
        fn CloseHandle(object: Handle) -> i32;
        fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
        fn GetLastError() -> u32;
    }

    #[link(name = "version")]
    extern "system" {
        fn GetFileVersionInfoSizeW(file: *const u16, handle: *mut u32) -> u32;
        fn GetFileVersionInfoW(file: *const u16, handle: u32, len: u32, data: *mut c_void) -> i32;
        fn VerQueryValueW(block: *const c_void, sub_block: *const u16, buffer: *mut *mut c_void, len: *mut u32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn last_error() -> u32 {
        // SAFETY: GetLastError has no preconditions.
        unsafe { GetLastError() }
    }

    fn provider_error<T>(what: &str, code: u32) -> Reading<T> {
        Reading::unavailable(UnavailableKind::ProviderError, format!("{what} failed (Win32 error {code})"))
    }

    /// Owned kernel handle, closed on drop.
    struct OwnedHandle(Handle);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: the handle is valid, owned by this value and closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn registry_value(hive: Hive, subkey: &str, value: &str) -> Reading<RegValue> {
        let root = match hive {
            Hive::LocalMachine => HKEY_LOCAL_MACHINE,
        };
        let (k, v) = (wide(subkey), wide(value));
        let mut buf: Vec<u8> = vec![0; 512];
        loop {
            let mut kind: u32 = 0;
            let mut len = buf.len() as u32;
            // SAFETY: key and value names are NUL-terminated; `buf` is
            // writable for `len` bytes; `kind` and `len` are valid
            // out-pointers. RegGetValueW only reads the registry.
            let status = unsafe {
                RegGetValueW(
                    root,
                    k.as_ptr(),
                    v.as_ptr(),
                    RRF_RT_REG_SZ | RRF_RT_REG_DWORD | RRF_RT_REG_QWORD,
                    &mut kind,
                    buf.as_mut_ptr().cast(),
                    &mut len,
                )
            };
            if status == ERROR_MORE_DATA && (len as usize) > buf.len() {
                buf = vec![0; len as usize];
                continue;
            }
            if status == ERROR_FILE_NOT_FOUND {
                return Reading::unavailable(UnavailableKind::NotSupportedByPlatformApi, format!("registry value {value} not found"));
            }
            if status != 0 {
                return provider_error("RegGetValueW", status);
            }
            let data = &buf[..(len as usize).min(buf.len())];
            return match kind {
                REG_DWORD if data.len() >= 4 => {
                    Reading::available(RegValue::Dword(u32::from_le_bytes([data[0], data[1], data[2], data[3]])))
                }
                REG_QWORD if data.len() >= 8 => {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&data[..8]);
                    Reading::available(RegValue::Qword(u64::from_le_bytes(b)))
                }
                REG_SZ | REG_EXPAND_SZ => {
                    let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    Reading::available(RegValue::String(from_wide(&units).trim().to_owned()))
                }
                _ => provider_error("RegGetValueW (unexpected type)", kind),
            };
        }
    }

    pub fn wait_for_process(handle: isize, timeout: std::time::Duration) -> bool {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: the caller passes a live process handle it owns for the
        // duration of the call; waiting does not change the process.
        unsafe { WaitForSingleObject(handle, ms) == 0 }
    }

    pub fn cpu_times() -> Reading<CpuTimes> {
        let (mut idle, mut kernel, mut user) = (FileTime::default(), FileTime::default(), FileTime::default());
        // SAFETY: three valid, writable FILETIME out-pointers.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return provider_error("GetSystemTimes", last_error());
        }
        Reading::available(CpuTimes { idle: idle.get(), kernel: kernel.get(), user: user.get() })
    }

    struct ProcessStats {
        cpu_time: Option<u64>,
        working_set: Option<u64>,
        private: Option<u64>,
        handles: Option<u32>,
        io: Option<(u64, u64)>,
    }

    fn process_stats(h: Handle) -> ProcessStats {
        let (mut c, mut e, mut k, mut u) =
            (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
        // SAFETY: `h` is a valid process handle with query access; the four
        // FILETIME out-pointers are valid.
        let cpu_time = (unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) } != 0)
            .then(|| k.get() + u.get());
        let mut mem = ProcessMemoryCountersEx {
            cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        // SAFETY: `mem` is writable and its `cb` holds its size.
        let mem_ok = unsafe { K32GetProcessMemoryInfo(h, &mut mem, mem.cb) } != 0;
        let mut handles: u32 = 0;
        // SAFETY: valid handle and out-pointer.
        let handles_ok = unsafe { GetProcessHandleCount(h, &mut handles) } != 0;
        let mut io = IoCounters::default();
        // SAFETY: valid handle and writable IO_COUNTERS.
        let io_ok = unsafe { GetProcessIoCounters(h, &mut io) } != 0;
        ProcessStats {
            cpu_time,
            working_set: mem_ok.then_some(mem.working_set_size as u64),
            private: mem_ok.then_some(mem.private_usage as u64),
            handles: handles_ok.then_some(handles),
            io: io_ok.then_some((io.read_transfer_count, io.write_transfer_count)),
        }
    }

    pub fn processes() -> Reading<Vec<ProcessInfo>> {
        // SAFETY: valid flags; pid 0 means all processes.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return provider_error("CreateToolhelp32Snapshot", last_error());
        }
        let snap = OwnedHandle(snap);
        // SAFETY: PROCESSENTRY32W is plain data; all-zero is a valid value.
        let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
        entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
        let mut out = Vec::new();
        // SAFETY: valid snapshot handle; `entry.size` is set.
        let mut ok = unsafe { Process32FirstW(snap.0, &mut entry) } != 0;
        while ok {
            let pid = entry.pid;
            let image_name = from_wide(&entry.exe_file);
            let mut info = ProcessInfo {
                pid,
                image_name,
                thread_count: entry.threads,
                cpu_time: None,
                working_set_bytes: None,
                private_bytes: None,
                handle_count: None,
            };
            if pid != 0 {
                // SAFETY: OpenProcess with limited query rights; a null
                // result is handled.
                let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                if h != 0 {
                    let h = OwnedHandle(h);
                    let s = process_stats(h.0);
                    info.cpu_time = s.cpu_time;
                    info.working_set_bytes = s.working_set;
                    info.private_bytes = s.private;
                    info.handle_count = s.handles;
                }
            }
            out.push(info);
            // SAFETY: as above.
            ok = unsafe { Process32NextW(snap.0, &mut entry) } != 0;
        }
        Reading::available(out)
    }

    pub fn self_usage() -> Reading<SelfUsage> {
        // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing.
        let h = unsafe { GetCurrentProcess() };
        let s = process_stats(h);
        match (s.cpu_time, s.working_set, s.private) {
            (Some(cpu_time), Some(ws), Some(private)) => {
                let (r, w) = s.io.unwrap_or((0, 0));
                Reading::available(SelfUsage {
                    cpu_time,
                    working_set_bytes: ws,
                    private_bytes: private,
                    io_read_bytes: r,
                    io_write_bytes: w,
                })
            }
            _ => provider_error("GetProcessTimes/GetProcessMemoryInfo", last_error()),
        }
    }

    fn system_root() -> String {
        let mut buf = [0u16; MAX_PATH];
        // SAFETY: `buf` is writable for MAX_PATH characters.
        let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 || n > buf.len() {
            return r"C:\Windows".to_owned();
        }
        String::from_utf16_lossy(&buf[..n])
    }

    fn file_version(path: &str) -> Option<String> {
        let w = wide(path);
        let mut ignored: u32 = 0;
        // SAFETY: NUL-terminated path; valid out-pointer.
        let size = unsafe { GetFileVersionInfoSizeW(w.as_ptr(), &mut ignored) };
        if size == 0 {
            return None;
        }
        let mut data: Vec<u8> = vec![0; size as usize];
        // SAFETY: `data` is writable for `size` bytes.
        if unsafe { GetFileVersionInfoW(w.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
            return None;
        }
        let root = wide("\\");
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        // SAFETY: `data` holds a version block filled by GetFileVersionInfoW;
        // the returned pointer points into `data`, which outlives its use.
        if unsafe { VerQueryValueW(data.as_ptr().cast(), root.as_ptr(), &mut ptr, &mut len) } == 0
            || ptr.is_null()
            || (len as usize) < std::mem::size_of::<VsFixedFileInfo>()
        {
            return None;
        }
        // SAFETY: VerQueryValueW returned a pointer to a VS_FIXEDFILEINFO
        // inside `data` of at least `len` bytes; read_unaligned avoids
        // alignment assumptions.
        let info: VsFixedFileInfo = unsafe { std::ptr::read_unaligned(ptr.cast::<VsFixedFileInfo>()) };
        if info.signature != 0xFEEF_04BD {
            return None;
        }
        Some(format!(
            "{}.{}.{}.{}",
            info.file_version_ms >> 16,
            info.file_version_ms & 0xFFFF,
            info.file_version_ls >> 16,
            info.file_version_ls & 0xFFFF
        ))
    }

    pub fn loaded_drivers() -> Reading<Vec<DriverModule>> {
        let mut needed: u32 = 0;
        // SAFETY: a null buffer with size 0 asks for the needed size.
        if unsafe { K32EnumDeviceDrivers(std::ptr::null_mut(), 0, &mut needed) } == 0 && needed == 0 {
            return provider_error("EnumDeviceDrivers", last_error());
        }
        let count = needed as usize / std::mem::size_of::<*mut c_void>() + 16;
        let mut bases: Vec<*mut c_void> = vec![std::ptr::null_mut(); count];
        let cb = (bases.len() * std::mem::size_of::<*mut c_void>()) as u32;
        // SAFETY: `bases` is writable for `cb` bytes.
        if unsafe { K32EnumDeviceDrivers(bases.as_mut_ptr(), cb, &mut needed) } == 0 {
            return provider_error("EnumDeviceDrivers", last_error());
        }
        let filled = (needed as usize / std::mem::size_of::<*mut c_void>()).min(bases.len());
        let root = system_root();
        let mut out = Vec::with_capacity(filled);
        for &base in &bases[..filled] {
            let mut buf = [0u16; 1024];
            // SAFETY: `base` came from EnumDeviceDrivers; `buf` is writable
            // for its length in characters.
            let n = unsafe { K32GetDeviceDriverFileNameW(base, buf.as_mut_ptr(), buf.len() as u32) } as usize;
            if n == 0 {
                continue;
            }
            let raw = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
            let path = normalize_driver_path(&raw, &root);
            let name = path.rsplit('\\').next().unwrap_or(&path).to_owned();
            let modified_utc_ms = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_millis()).ok());
            out.push(DriverModule { version: file_version(&path), path: Some(path), name, modified_utc_ms });
        }
        out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        Reading::available(out)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use crashlens_core::reading::UnavailableKind;

    fn no<T>() -> Reading<T> {
        Reading::unavailable(UnavailableKind::NotSupportedByPlatformApi, "CrashLens only supports Windows")
    }
    pub fn registry_value(_: Hive, _: &str, _: &str) -> Reading<RegValue> {
        no()
    }
    pub fn wait_for_process(_: isize, _: std::time::Duration) -> bool {
        false
    }
    pub fn cpu_times() -> Reading<CpuTimes> {
        no()
    }
    pub fn processes() -> Reading<Vec<ProcessInfo>> {
        no()
    }
    pub fn self_usage() -> Reading<SelfUsage> {
        no()
    }
    pub fn loaded_drivers() -> Reading<Vec<DriverModule>> {
        no()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_usage_math() {
        let a = CpuTimes { idle: 100, kernel: 200, user: 100 };
        let b = CpuTimes { idle: 150, kernel: 300, user: 200 };
        // total = 100 kernel + 100 user = 200; idle 50 → busy 75 %; kernel busy (100-50)/200 = 25 %.
        assert_eq!(b.usage_since(&a), Some((75.0, 25.0)));
        assert_eq!(a.usage_since(&a), None, "no time passed");
        assert_eq!(a.usage_since(&b), None, "counters went backwards");
    }

    #[test]
    fn driver_paths_are_normalized() {
        assert_eq!(
            normalize_driver_path(r"\SystemRoot\system32\drivers\x.sys", r"C:\Windows"),
            r"C:\Windows\system32\drivers\x.sys"
        );
        assert_eq!(normalize_driver_path(r"\??\C:\Drivers\y.sys", r"C:\Windows"), r"C:\Drivers\y.sys");
        assert_eq!(
            normalize_driver_path(r"System32\DRIVERS\z.sys", r"C:\Windows\"),
            r"C:\Windows\System32\DRIVERS\z.sys"
        );
    }

    #[cfg(windows)]
    #[test]
    fn live_queries_return_readings() {
        assert!(cpu_times().is_available());
        let procs = processes();
        let procs = procs.value().expect("process snapshot");
        assert!(procs.iter().any(|p| p.image_name.eq_ignore_ascii_case("System")));
        let me = self_usage();
        assert!(me.value().expect("own usage").working_set_bytes > 0);
        let drivers = loaded_drivers();
        assert!(drivers.value().expect("driver list").iter().any(|d| d.name.eq_ignore_ascii_case("ntoskrnl.exe")));
        assert!(os_description().is_available());
        // BootId may be absent on some Windows versions; it must then be
        // reported as unavailable, never invented.
        let _ = boot_counter();
    }
}
