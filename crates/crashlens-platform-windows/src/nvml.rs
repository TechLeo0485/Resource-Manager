//! NVIDIA GPU readings through NVML (decision D7).
//!
//! `nvml.dll` ships with the NVIDIA driver. It is loaded on demand, only
//! from the System32 directory (`LOAD_LIBRARY_SEARCH_SYSTEM32`), and only
//! query functions are called. Without an NVIDIA driver the provider
//! reports itself as unavailable; nothing is invented.

use crashlens_core::reading::{Reading, UnavailableKind};

/// One GPU's readings. Each value is unavailable on its own when NVML
/// cannot provide it.
#[derive(Debug, Clone, PartialEq)]
pub struct NvGpu {
    pub index: u32,
    pub name: Option<String>,
    pub temp_c: Reading<f64>,
    pub usage_pct: Reading<f64>,
    pub vram_used_bytes: Reading<u64>,
    pub vram_total_bytes: Reading<u64>,
    pub power_w: Reading<f64>,
    pub core_clock_mhz: Reading<f64>,
}

pub use imp::Nvml;

fn nvml_error<T>(function: &str, code: i32) -> Reading<T> {
    let kind = match code {
        3 => UnavailableKind::NotSupportedByHardware, // NVML_ERROR_NOT_SUPPORTED
        4 => UnavailableKind::RequiresElevation,      // NVML_ERROR_NO_PERMISSION
        _ => UnavailableKind::ProviderError,
    };
    Reading::unavailable(kind, format!("{function} returned NVML error {code}"))
}

#[cfg(windows)]
mod imp {
    use super::{nvml_error, NvGpu};
    use crashlens_core::reading::{Reading, UnavailableKind};
    use std::ffi::c_void;

    type Hmodule = isize;
    type Device = *mut c_void;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    #[repr(C)]
    #[derive(Default)]
    struct Utilization {
        gpu: u32,
        memory: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        total: u64,
        free: u64,
        used: u64,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExW(name: *const u16, file: isize, flags: u32) -> Hmodule;
        fn GetProcAddress(module: Hmodule, name: *const u8) -> *const c_void;
        fn FreeLibrary(module: Hmodule) -> i32;
    }

    type FnVoid = unsafe extern "C" fn() -> i32;
    type FnCount = unsafe extern "C" fn(*mut u32) -> i32;
    type FnHandle = unsafe extern "C" fn(u32, *mut Device) -> i32;
    type FnName = unsafe extern "C" fn(Device, *mut u8, u32) -> i32;
    type FnTemp = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
    type FnUtil = unsafe extern "C" fn(Device, *mut Utilization) -> i32;
    type FnMem = unsafe extern "C" fn(Device, *mut Memory) -> i32;
    type FnU32 = unsafe extern "C" fn(Device, *mut u32) -> i32;
    type FnClock = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;

    struct Api {
        shutdown: FnVoid,
        count: FnCount,
        handle: FnHandle,
        name: FnName,
        temp: FnTemp,
        util: FnUtil,
        mem: FnMem,
        power: FnU32,
        clock: FnClock,
    }

    /// A loaded and initialized NVML. Shut down and unloaded on drop.
    pub struct Nvml {
        module: Hmodule,
        api: Api,
    }

    // SAFETY: NVML is thread-safe per its documentation; the struct only
    // holds the module handle and function pointers.
    unsafe impl Send for Nvml {}

    fn symbol(module: Hmodule, name: &str) -> Option<*const c_void> {
        let c: Vec<u8> = name.bytes().chain(std::iter::once(0)).collect();
        // SAFETY: `module` is a loaded module; `c` is NUL-terminated.
        let p = unsafe { GetProcAddress(module, c.as_ptr()) };
        (!p.is_null()).then_some(p)
    }

    impl Nvml {
        /// Loads `nvml.dll` from System32 and initializes it.
        pub fn load() -> Result<Self, String> {
            let name: Vec<u16> = "nvml.dll".encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: NUL-terminated name; loading is restricted to System32.
            let module = unsafe { LoadLibraryExW(name.as_ptr(), 0, LOAD_LIBRARY_SEARCH_SYSTEM32) };
            if module == 0 {
                return Err("nvml.dll not found in System32 (no NVIDIA driver)".into());
            }
            macro_rules! get {
                ($n:literal, $t:ty) => {
                    match symbol(module, $n) {
                        // SAFETY: the symbol is the NVML function of this
                        // name, whose C signature matches `$t`.
                        Some(p) => unsafe { std::mem::transmute::<*const c_void, $t>(p) },
                        None => {
                            // SAFETY: the module was loaded above.
                            unsafe { FreeLibrary(module) };
                            return Err(format!("nvml.dll has no {}", $n));
                        }
                    }
                };
            }
            let init: FnVoid = get!("nvmlInit_v2", FnVoid);
            let api = Api {
                shutdown: get!("nvmlShutdown", FnVoid),
                count: get!("nvmlDeviceGetCount_v2", FnCount),
                handle: get!("nvmlDeviceGetHandleByIndex_v2", FnHandle),
                name: get!("nvmlDeviceGetName", FnName),
                temp: get!("nvmlDeviceGetTemperature", FnTemp),
                util: get!("nvmlDeviceGetUtilizationRates", FnUtil),
                mem: get!("nvmlDeviceGetMemoryInfo", FnMem),
                power: get!("nvmlDeviceGetPowerUsage", FnU32),
                clock: get!("nvmlDeviceGetClockInfo", FnClock),
            };
            // SAFETY: nvmlInit_v2 takes no arguments.
            let rc = unsafe { init() };
            if rc != 0 {
                // SAFETY: the module was loaded above and is not used again.
                unsafe { FreeLibrary(module) };
                return Err(format!("nvmlInit_v2 returned NVML error {rc}"));
            }
            Ok(Self { module, api })
        }

        /// Readings of every NVIDIA GPU.
        pub fn sample(&self) -> Reading<Vec<NvGpu>> {
            let a = &self.api;
            let mut count: u32 = 0;
            // SAFETY: valid out-pointer; NVML is initialized.
            let rc = unsafe { (a.count)(&mut count) };
            if rc != 0 {
                return nvml_error("nvmlDeviceGetCount_v2", rc);
            }
            let mut out = Vec::with_capacity(count as usize);
            for index in 0..count {
                let mut dev: Device = std::ptr::null_mut();
                // SAFETY: index < count; valid out-pointer.
                if unsafe { (a.handle)(index, &mut dev) } != 0 {
                    continue;
                }
                let mut name_buf = [0u8; 96];
                // SAFETY: `name_buf` is writable for its length.
                let name = (unsafe { (a.name)(dev, name_buf.as_mut_ptr(), name_buf.len() as u32) } == 0).then(|| {
                    let end = name_buf.iter().position(|&b| b == 0).unwrap_or(name_buf.len());
                    String::from_utf8_lossy(&name_buf[..end]).into_owned()
                });
                let mut t: u32 = 0;
                // SAFETY: valid device and out-pointer; 0 = NVML_TEMPERATURE_GPU.
                let rc = unsafe { (a.temp)(dev, 0, &mut t) };
                let temp_c = if rc == 0 { Reading::available(f64::from(t)) } else { nvml_error("nvmlDeviceGetTemperature", rc) };
                let mut u = Utilization::default();
                // SAFETY: valid device and out-pointer.
                let rc = unsafe { (a.util)(dev, &mut u) };
                let usage_pct = if rc == 0 { Reading::available(f64::from(u.gpu)) } else { nvml_error("nvmlDeviceGetUtilizationRates", rc) };
                let mut m = Memory::default();
                // SAFETY: valid device and out-pointer.
                let rc = unsafe { (a.mem)(dev, &mut m) };
                let (vram_used_bytes, vram_total_bytes) = if rc == 0 {
                    (Reading::available(m.used), Reading::available(m.total))
                } else {
                    (nvml_error("nvmlDeviceGetMemoryInfo", rc), nvml_error("nvmlDeviceGetMemoryInfo", rc))
                };
                let mut mw: u32 = 0;
                // SAFETY: valid device and out-pointer.
                let rc = unsafe { (a.power)(dev, &mut mw) };
                let power_w = if rc == 0 { Reading::available(f64::from(mw) / 1000.0) } else { nvml_error("nvmlDeviceGetPowerUsage", rc) };
                let mut mhz: u32 = 0;
                // SAFETY: valid device and out-pointer; 0 = NVML_CLOCK_GRAPHICS.
                let rc = unsafe { (a.clock)(dev, 0, &mut mhz) };
                let core_clock_mhz = if rc == 0 { Reading::available(f64::from(mhz)) } else { nvml_error("nvmlDeviceGetClockInfo", rc) };
                out.push(NvGpu { index, name, temp_c, usage_pct, vram_used_bytes, vram_total_bytes, power_w, core_clock_mhz });
            }
            if out.is_empty() && count > 0 {
                return Reading::unavailable(UnavailableKind::ProviderError, "no NVIDIA GPU handle could be opened");
            }
            Reading::available(out)
        }
    }

    impl Drop for Nvml {
        fn drop(&mut self) {
            // SAFETY: NVML was initialized by `load`; it is shut down and the
            // module unloaded exactly once, after which nothing uses them.
            unsafe {
                (self.api.shutdown)();
                FreeLibrary(self.module);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::NvGpu;
    use crashlens_core::reading::{Reading, UnavailableKind};

    pub struct Nvml;
    impl Nvml {
        pub fn load() -> Result<Self, String> {
            Err("NVML is only used on Windows".into())
        }
        pub fn sample(&self) -> Reading<Vec<NvGpu>> {
            Reading::unavailable(UnavailableKind::NotSupportedByPlatformApi, "CrashLens only supports Windows")
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// CI runners have no NVIDIA GPU: loading must fail cleanly. On a
    /// machine with one, every GPU must report a reading or a reason.
    #[test]
    fn load_fails_cleanly_or_samples() {
        match Nvml::load() {
            Err(reason) => assert!(!reason.is_empty()),
            Ok(nvml) => {
                if let Some(gpus) = nvml.sample().value() {
                    for g in gpus {
                        assert!(g.temp_c.is_available() || g.temp_c.unavailable_text().is_some());
                    }
                }
            }
        }
    }
}
