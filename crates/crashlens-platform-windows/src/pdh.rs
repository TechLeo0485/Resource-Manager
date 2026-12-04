//! Performance counters (PDH), read-only.
//!
//! A [`PdhQuery`] holds counters added by their English path (so the code
//! works on any display language). Rate counters need two collections;
//! until the second one their values are reported as not yet sampled.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdhError {
    pub operation: &'static str,
    pub status: u32,
}

impl fmt::Display for PdhError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed (PDH status 0x{:08X})", self.operation, self.status)
    }
}

impl std::error::Error for PdhError {}

impl PdhError {
    /// The counter or object does not exist on this machine (for example
    /// no GPU engine counters, or no ACPI thermal zone).
    pub fn is_not_found(&self) -> bool {
        matches!(self.status, 0xC000_0BB8 | 0xC000_0BB9 | 0xC000_0BBA | 0xC000_0BBB | 0xC000_0BBC | 0x8000_07D0 | 0xC000_0BDB)
    }
}

/// One counter value: instance name (empty for single-instance counters)
/// and the value.
pub type Sample = (String, f64);

pub use imp::PdhQuery;

#[cfg(windows)]
mod imp {
    use super::{PdhError, Sample};

    type Handle = isize;
    const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
    const PDH_FMT_NOCAP100: u32 = 0x0000_8000;
    const PDH_MORE_DATA: u32 = 0x8000_07D2;
    const PDH_CSTATUS_VALID_DATA: u32 = 0;
    const PDH_CSTATUS_NEW_DATA: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FmtValue {
        status: u32,
        value: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FmtItem {
        name: *const u16,
        value: FmtValue,
    }

    #[link(name = "pdh")]
    extern "system" {
        fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut Handle) -> u32;
        fn PdhAddEnglishCounterW(query: Handle, path: *const u16, user: usize, counter: *mut Handle) -> u32;
        fn PdhCollectQueryData(query: Handle) -> u32;
        fn PdhGetFormattedCounterArrayW(
            counter: Handle,
            format: u32,
            buffer_size: *mut u32,
            item_count: *mut u32,
            items: *mut FmtItem,
        ) -> u32;
        fn PdhCloseQuery(query: Handle) -> u32;
    }

    fn check(operation: &'static str, status: u32) -> Result<(), PdhError> {
        if status == 0 {
            Ok(())
        } else {
            Err(PdhError { operation, status })
        }
    }

    /// An open PDH query. Closed on drop.
    pub struct PdhQuery {
        handle: Handle,
        counters: Vec<Handle>,
        collections: u32,
    }

    // SAFETY: PDH query and counter handles are not bound to a thread; the
    // query is used by one thread at a time (it is not Sync).
    unsafe impl Send for PdhQuery {}

    impl PdhQuery {
        pub fn new() -> Result<Self, PdhError> {
            let mut h: Handle = 0;
            // SAFETY: null data source = live data; `h` is a valid out-pointer.
            check("PdhOpenQueryW", unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut h) })?;
            Ok(Self { handle: h, counters: Vec::new(), collections: 0 })
        }

        /// Adds a counter by English path, e.g. `\PhysicalDisk(*)\% Idle Time`.
        /// Returns its index.
        pub fn add(&mut self, path: &str) -> Result<usize, PdhError> {
            let w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            let mut c: Handle = 0;
            // SAFETY: the query handle is open; `w` is NUL-terminated; `c`
            // is a valid out-pointer.
            check("PdhAddEnglishCounterW", unsafe { PdhAddEnglishCounterW(self.handle, w.as_ptr(), 0, &mut c) })?;
            self.counters.push(c);
            Ok(self.counters.len() - 1)
        }

        /// Takes one sample of every counter.
        pub fn collect(&mut self) -> Result<(), PdhError> {
            // SAFETY: the query handle is open.
            check("PdhCollectQueryData", unsafe { PdhCollectQueryData(self.handle) })?;
            self.collections = self.collections.saturating_add(1);
            Ok(())
        }

        /// Number of successful collections so far.
        pub fn collections(&self) -> u32 {
            self.collections
        }

        /// Valid values of a counter (all instances). Instances without
        /// valid data (e.g. the first sample of a rate counter) are left out.
        pub fn values(&self, index: usize) -> Result<Vec<Sample>, PdhError> {
            let Some(&counter) = self.counters.get(index) else {
                return Err(PdhError { operation: "counter index", status: u32::MAX });
            };
            let format = PDH_FMT_DOUBLE | PDH_FMT_NOCAP100;
            let mut size: u32 = 0;
            let mut count: u32 = 0;
            // SAFETY: a null buffer with size 0 asks for the needed size.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(counter, format, &mut size, &mut count, std::ptr::null_mut())
            };
            if status != PDH_MORE_DATA {
                check("PdhGetFormattedCounterArrayW", status)?;
                return Ok(Vec::new());
            }
            // u64 storage keeps the item array 8-byte aligned.
            let mut buf: Vec<u64> = vec![0; (size as usize).div_ceil(8) + 1];
            let mut size2 = (buf.len() * 8) as u32;
            // SAFETY: `buf` is writable for `size2` bytes and suitably
            // aligned for FmtItem.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(counter, format, &mut size2, &mut count, buf.as_mut_ptr().cast())
            };
            check("PdhGetFormattedCounterArrayW", status)?;
            let items_ptr = buf.as_ptr().cast::<FmtItem>();
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                // SAFETY: PDH wrote `count` items at the start of `buf`.
                let item = unsafe { *items_ptr.add(i) };
                if item.value.status != PDH_CSTATUS_VALID_DATA && item.value.status != PDH_CSTATUS_NEW_DATA {
                    continue;
                }
                let name = if item.name.is_null() {
                    String::new()
                } else {
                    // SAFETY: the name is a NUL-terminated string inside `buf`.
                    unsafe {
                        let mut len = 0;
                        while *item.name.add(len) != 0 {
                            len += 1;
                        }
                        String::from_utf16_lossy(std::slice::from_raw_parts(item.name, len))
                    }
                };
                if item.value.value.is_finite() {
                    out.push((name, item.value.value));
                }
            }
            Ok(out)
        }
    }

    impl Drop for PdhQuery {
        fn drop(&mut self) {
            // SAFETY: the handle is open and closed exactly once; this also
            // frees its counters.
            unsafe { PdhCloseQuery(self.handle) };
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{PdhError, Sample};

    pub struct PdhQuery;
    const UNSUPPORTED: PdhError = PdhError { operation: "PDH", status: u32::MAX };
    impl PdhQuery {
        pub fn new() -> Result<Self, PdhError> {
            Err(UNSUPPORTED)
        }
        pub fn add(&mut self, _: &str) -> Result<usize, PdhError> {
            Err(UNSUPPORTED)
        }
        pub fn collect(&mut self) -> Result<(), PdhError> {
            Err(UNSUPPORTED)
        }
        pub fn collections(&self) -> u32 {
            0
        }
        pub fn values(&self, _: usize) -> Result<Vec<Sample>, PdhError> {
            Err(UNSUPPORTED)
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn processor_time_needs_two_samples() {
        let mut q = PdhQuery::new().unwrap();
        let idx = q.add(r"\Processor(_Total)\% Processor Time").unwrap();
        q.collect().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(250));
        q.collect().unwrap();
        let v = q.values(idx).unwrap();
        assert_eq!(v.len(), 1);
        assert!((0.0..=100.0).contains(&v[0].1));
    }

    #[test]
    fn unknown_counter_is_an_error() {
        let mut q = PdhQuery::new().unwrap();
        assert!(q.add(r"\No Such Object\No Such Counter").is_err());
    }
}
