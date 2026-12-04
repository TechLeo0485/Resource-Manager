//! Windows Event Log access (`wevtapi`): pull subscriptions with a signal
//! event, XML rendering and bookmarks.
//!
//! A [`Subscription`] is opened with `EvtSubscribe` and a manual-reset
//! [`WaitEvent`]. Windows sets the event when new records match; the reader
//! thread waits on it (no polling), resets it, then drains records with
//! `EvtNext` until none are left. Without a saved bookmark the subscription
//! starts at the oldest matching record, which also performs the historical
//! backfill (the query limits how far back it goes).
//!
//! The functions are declared here directly (`extern "system"`) rather
//! than through the `windows` crate so their signatures do not change
//! with crate versions. Every call has a `// SAFETY:` comment.

use std::fmt;

/// Error from an Event Log or synchronization call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvtError {
    pub operation: &'static str,
    /// Win32 error code (`GetLastError`), 0 when not applicable.
    pub code: u32,
}

impl fmt::Display for EvtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed (Win32 error {})", self.operation, self.code)
    }
}

impl std::error::Error for EvtError {}

impl EvtError {
    /// The channel does not exist on this machine.
    pub fn is_channel_not_found(&self) -> bool {
        self.code == imp::ERROR_EVT_CHANNEL_NOT_FOUND
    }

    /// The caller may not read the channel.
    pub fn is_access_denied(&self) -> bool {
        self.code == imp::ERROR_ACCESS_DENIED
    }
}

/// Where a subscription starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartAt<'a> {
    /// The oldest record the query matches (historical backfill).
    Oldest,
    /// Only records written from now on.
    Future,
    /// After the record a saved bookmark points to.
    AfterBookmark(&'a str),
}

/// What the reader thread woke up for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// The event at this index of the slice passed to [`wait_any`].
    Signaled(usize),
    TimedOut,
}

pub use imp::{wait_any, Bookmark, Subscription, WaitEvent};

/// Maximum number of records taken per `EvtNext` call.
pub const MAX_BATCH: usize = 64;

#[cfg(windows)]
mod imp {
    use super::{EvtError, StartAt, Wake};
    use std::ffi::c_void;
    use std::time::Duration;

    pub const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const ERROR_NO_MORE_ITEMS: u32 = 259;
    const ERROR_TIMEOUT: u32 = 1460;
    const ERROR_INVALID_OPERATION: u32 = 4317;
    pub const ERROR_EVT_CHANNEL_NOT_FOUND: u32 = 15007;

    const EVT_SUBSCRIBE_TO_FUTURE_EVENTS: u32 = 1;
    const EVT_SUBSCRIBE_START_AT_OLDEST_RECORD: u32 = 2;
    const EVT_SUBSCRIBE_START_AFTER_BOOKMARK: u32 = 3;
    const EVT_RENDER_EVENT_XML: u32 = 1;
    const EVT_RENDER_BOOKMARK: u32 = 2;

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;
    const INFINITE: u32 = u32::MAX;

    type Handle = isize;

    #[link(name = "wevtapi")]
    extern "system" {
        fn EvtSubscribe(
            session: Handle,
            signal_event: Handle,
            channel_path: *const u16,
            query: *const u16,
            bookmark: Handle,
            context: *const c_void,
            callback: *const c_void,
            flags: u32,
        ) -> Handle;
        fn EvtNext(
            result_set: Handle,
            events_size: u32,
            events: *mut Handle,
            timeout: u32,
            flags: u32,
            returned: *mut u32,
        ) -> i32;
        fn EvtRender(
            context: Handle,
            fragment: Handle,
            flags: u32,
            buffer_size: u32,
            buffer: *mut c_void,
            buffer_used: *mut u32,
            property_count: *mut u32,
        ) -> i32;
        fn EvtCreateBookmark(bookmark_xml: *const u16) -> Handle;
        fn EvtUpdateBookmark(bookmark: Handle, event: Handle) -> i32;
        fn EvtClose(object: Handle) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateEventW(
            attributes: *const c_void,
            manual_reset: i32,
            initial_state: i32,
            name: *const u16,
        ) -> Handle;
        fn SetEvent(event: Handle) -> i32;
        fn ResetEvent(event: Handle) -> i32;
        fn WaitForMultipleObjects(count: u32, handles: *const Handle, wait_all: i32, ms: u32) -> u32;
        fn CloseHandle(object: Handle) -> i32;
        fn GetLastError() -> u32;
    }

    fn last_error(operation: &'static str) -> EvtError {
        // SAFETY: GetLastError has no preconditions; it reads the calling
        // thread's last-error value.
        let code = unsafe { GetLastError() };
        EvtError { operation, code }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// An owned `EVT_HANDLE`, closed on drop.
    struct EvtHandle(Handle);

    impl Drop for EvtHandle {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: the handle was returned by an Evt* function, is
                // owned by this value and is closed exactly once.
                unsafe { EvtClose(self.0) };
            }
        }
    }

    /// Manual-reset Win32 event used as a wake-up signal.
    pub struct WaitEvent(Handle);

    // SAFETY: Win32 event handles may be used from any thread.
    unsafe impl Send for WaitEvent {}
    // SAFETY: SetEvent, ResetEvent and waits are thread-safe kernel calls.
    unsafe impl Sync for WaitEvent {}

    impl WaitEvent {
        /// Creates an unnamed manual-reset event (initially not set).
        pub fn new() -> Result<Self, EvtError> {
            // SAFETY: null attributes and a null name are allowed; the
            // returned handle is owned by the new value.
            let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if h == 0 {
                return Err(last_error("CreateEventW"));
            }
            Ok(Self(h))
        }

        pub fn set(&self) {
            // SAFETY: self.0 is a valid event handle owned by self.
            unsafe { SetEvent(self.0) };
        }

        pub fn reset(&self) {
            // SAFETY: self.0 is a valid event handle owned by self.
            unsafe { ResetEvent(self.0) };
        }

        /// The raw handle, for waits elsewhere in this crate.
        pub(crate) fn raw(&self) -> Handle {
            self.0
        }
    }

    impl Drop for WaitEvent {
        fn drop(&mut self) {
            // SAFETY: the handle is owned by self and closed exactly once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Blocks until one of `events` is set or `timeout` passes.
    pub fn wait_any(events: &[&WaitEvent], timeout: Option<Duration>) -> Result<Wake, EvtError> {
        let handles: Vec<Handle> = events.iter().map(|e| e.0).collect();
        let ms = match timeout {
            None => INFINITE,
            Some(d) => u32::try_from(d.as_millis()).unwrap_or(INFINITE - 1),
        };
        // SAFETY: `handles` holds `handles.len()` valid event handles that
        // outlive the call (the borrowed WaitEvents are alive).
        let r = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, ms) };
        if r == WAIT_TIMEOUT {
            Ok(Wake::TimedOut)
        } else if (r.wrapping_sub(WAIT_OBJECT_0) as usize) < handles.len() {
            Ok(Wake::Signaled(r.wrapping_sub(WAIT_OBJECT_0) as usize))
        } else {
            Err(last_error("WaitForMultipleObjects"))
        }
    }

    /// Renders a handle (event or bookmark) to a string.
    fn render(handle: Handle, flags: u32) -> Result<String, EvtError> {
        let mut buf: Vec<u16> = vec![0; 2048];
        loop {
            let mut used: u32 = 0;
            let mut props: u32 = 0;
            let size = (buf.len() * 2) as u32;
            // SAFETY: `buf` is writable for `size` bytes; `used` and `props`
            // are valid out-pointers; `handle` is a live Evt handle.
            let ok = unsafe {
                EvtRender(0, handle, flags, size, buf.as_mut_ptr().cast(), &mut used, &mut props)
            };
            if ok != 0 {
                let chars = (used as usize / 2).min(buf.len());
                let text = &buf[..chars];
                let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
                return Ok(String::from_utf16_lossy(&text[..end]));
            }
            let err = last_error("EvtRender");
            if err.code != ERROR_INSUFFICIENT_BUFFER || (used as usize) / 2 <= buf.len() {
                return Err(err);
            }
            buf = vec![0; (used as usize).div_ceil(2)];
        }
    }

    /// Position in a channel, saved as XML between runs.
    pub struct Bookmark(EvtHandle);

    // SAFETY: an Evt bookmark handle is not tied to the creating thread.
    unsafe impl Send for Bookmark {}

    impl Bookmark {
        /// A new bookmark, or one restored from saved XML.
        pub fn new(xml: Option<&str>) -> Result<Self, EvtError> {
            let w = xml.map(wide);
            let ptr = w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
            // SAFETY: `ptr` is null or a NUL-terminated UTF-16 string that
            // lives until the call returns.
            let h = unsafe { EvtCreateBookmark(ptr) };
            if h == 0 {
                return Err(last_error("EvtCreateBookmark"));
            }
            Ok(Self(EvtHandle(h)))
        }

        pub fn to_xml(&self) -> Result<String, EvtError> {
            render(self.0 .0, EVT_RENDER_BOOKMARK)
        }
    }

    /// One rendered record from a subscription.
    pub struct RawEvent {
        pub xml: String,
    }

    /// A pull subscription to one query (one channel).
    pub struct Subscription {
        handle: EvtHandle,
    }

    // SAFETY: the subscription handle is used from one thread at a time
    // (the reader thread that owns it).
    unsafe impl Send for Subscription {}

    impl Subscription {
        /// Subscribes with a structured XML query (`<QueryList>`); `signal`
        /// is set whenever matching records are available.
        pub fn open(query_xml: &str, start: StartAt<'_>, signal: &WaitEvent) -> Result<Self, EvtError> {
            let query = wide(query_xml);
            let (flags, bookmark) = match start {
                StartAt::Oldest => (EVT_SUBSCRIBE_START_AT_OLDEST_RECORD, None),
                StartAt::Future => (EVT_SUBSCRIBE_TO_FUTURE_EVENTS, None),
                StartAt::AfterBookmark(xml) => {
                    (EVT_SUBSCRIBE_START_AFTER_BOOKMARK, Some(Bookmark::new(Some(xml))?))
                }
            };
            let bookmark_handle = bookmark.as_ref().map_or(0, |b| b.0 .0);
            // SAFETY: `query` is NUL-terminated and outlives the call; the
            // channel path is null because the query is structured XML; the
            // signal event and bookmark handles are valid; no callback is
            // used (pull model), so context is null.
            let h = unsafe {
                EvtSubscribe(
                    0,
                    signal.0,
                    std::ptr::null(),
                    query.as_ptr(),
                    bookmark_handle,
                    std::ptr::null(),
                    std::ptr::null(),
                    flags,
                )
            };
            if h == 0 {
                return Err(last_error("EvtSubscribe"));
            }
            Ok(Self { handle: EvtHandle(h) })
        }

        /// Takes up to `max` available records, rendered as XML, and moves
        /// `bookmark` to the last one taken. Returns an empty vector when
        /// nothing is available right now.
        pub fn next_batch(&mut self, max: usize, bookmark: &mut Bookmark) -> Result<Vec<RawEvent>, EvtError> {
            let max = max.clamp(1, super::MAX_BATCH);
            let mut handles: Vec<Handle> = vec![0; max];
            let mut returned: u32 = 0;
            // SAFETY: `handles` has room for `max` handles; `returned` is a
            // valid out-pointer; the subscription handle is live.
            let ok = unsafe {
                EvtNext(self.handle.0, max as u32, handles.as_mut_ptr(), 0, 0, &mut returned)
            };
            if ok == 0 {
                let err = last_error("EvtNext");
                return match err.code {
                    ERROR_NO_MORE_ITEMS | ERROR_TIMEOUT | ERROR_INVALID_OPERATION => Ok(Vec::new()),
                    _ => Err(err),
                };
            }
            // Own every returned handle first so they are all closed even if
            // rendering one fails.
            let owned: Vec<EvtHandle> = handles[..(returned as usize).min(max)]
                .iter()
                .map(|&h| EvtHandle(h))
                .collect();
            let mut out = Vec::with_capacity(owned.len());
            for event in &owned {
                out.push(RawEvent {
                    xml: render(event.0, EVT_RENDER_EVENT_XML)?,
                });
                // SAFETY: both handles are live Evt handles.
                if unsafe { EvtUpdateBookmark(bookmark.0 .0, event.0) } == 0 {
                    return Err(last_error("EvtUpdateBookmark"));
                }
            }
            Ok(out)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{EvtError, StartAt, Wake};
    use std::time::Duration;

    pub const ERROR_ACCESS_DENIED: u32 = 5;
    pub const ERROR_EVT_CHANNEL_NOT_FOUND: u32 = 15007;

    fn unsupported(operation: &'static str) -> EvtError {
        EvtError { operation, code: 50 }
    }

    pub struct WaitEvent;
    impl WaitEvent {
        pub fn new() -> Result<Self, EvtError> {
            Err(unsupported("CreateEventW"))
        }
        pub fn set(&self) {}
        pub fn reset(&self) {}
    }

    pub fn wait_any(_: &[&WaitEvent], _: Option<Duration>) -> Result<Wake, EvtError> {
        Err(unsupported("WaitForMultipleObjects"))
    }

    pub struct Bookmark;
    impl Bookmark {
        pub fn new(_: Option<&str>) -> Result<Self, EvtError> {
            Err(unsupported("EvtCreateBookmark"))
        }
        pub fn to_xml(&self) -> Result<String, EvtError> {
            Err(unsupported("EvtRender"))
        }
    }

    pub struct RawEvent {
        pub xml: String,
    }

    pub struct Subscription;
    impl Subscription {
        pub fn open(_: &str, _: StartAt<'_>, _: &WaitEvent) -> Result<Self, EvtError> {
            Err(unsupported("EvtSubscribe"))
        }
        pub fn next_batch(&mut self, _: usize, _: &mut Bookmark) -> Result<Vec<RawEvent>, EvtError> {
            Err(unsupported("EvtNext"))
        }
    }
}

pub use imp::RawEvent;

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn wait_event_signals_and_times_out() {
        let a = WaitEvent::new().unwrap();
        let b = WaitEvent::new().unwrap();
        assert_eq!(wait_any(&[&a, &b], Some(Duration::from_millis(1))).unwrap(), Wake::TimedOut);
        b.set();
        assert_eq!(wait_any(&[&a, &b], Some(Duration::ZERO)).unwrap(), Wake::Signaled(1));
        b.reset();
        assert_eq!(wait_any(&[&a, &b], Some(Duration::ZERO)).unwrap(), Wake::TimedOut);
    }

    #[test]
    fn bookmark_round_trips() {
        let b = Bookmark::new(None).unwrap();
        let xml = b.to_xml().unwrap();
        assert!(xml.contains("BookmarkList"), "{xml}");
        Bookmark::new(Some(&xml)).unwrap();
    }

    /// Reads the System log (always present, readable by any user) without
    /// changing anything. Only counts records; prints nothing.
    #[test]
    fn subscription_reads_existing_system_events() {
        let signal = WaitEvent::new().unwrap();
        let query = "<QueryList><Query Id=\"0\"><Select Path=\"System\">*</Select></Query></QueryList>";
        let mut sub = Subscription::open(query, StartAt::Oldest, &signal).unwrap();
        let mut bookmark = Bookmark::new(None).unwrap();
        let batch = sub.next_batch(4, &mut bookmark).unwrap();
        assert!(!batch.is_empty(), "the System log has records");
        assert!(batch.iter().all(|e| e.xml.starts_with("<Event")));
        assert!(bookmark.to_xml().unwrap().contains("RecordId"));
    }
}
