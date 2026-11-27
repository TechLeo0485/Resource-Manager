//! Timestamp conventions.
//!
//! Persistent timestamps are UTC milliseconds since the Unix epoch
//! ([`UtcMillis`]). Ordering within one boot uses the monotonic
//! milliseconds-since-boot counter supplied by the platform crate.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds between 1601-01-01 (Windows FILETIME epoch) and 1970-01-01.
const FILETIME_UNIX_OFFSET_MS: i64 = 11_644_473_600_000;

/// UTC wall-clock time in milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UtcMillis(pub i64);

impl UtcMillis {
    /// Current wall-clock time. Wall time can jump (NTP, manual changes),
    /// so it must not be used to measure durations.
    pub fn now() -> Self {
        let ms = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
            Err(e) => -i64::try_from(e.duration().as_millis()).unwrap_or(i64::MAX),
        };
        Self(ms)
    }

    /// Converts a Windows FILETIME value (100 ns intervals since 1601-01-01 UTC).
    pub fn from_filetime(filetime: u64) -> Self {
        let ms_since_1601 = i64::try_from(filetime / 10_000).unwrap_or(i64::MAX);
        Self(ms_since_1601.saturating_sub(FILETIME_UNIX_OFFSET_MS))
    }

    pub fn as_i64(self) -> i64 {
        self.0
    }

    pub fn saturating_add_secs(self, secs: i64) -> Self {
        Self(self.0.saturating_add(secs.saturating_mul(1000)))
    }

    pub fn saturating_sub_secs(self, secs: i64) -> Self {
        Self(self.0.saturating_sub(secs.saturating_mul(1000)))
    }
}

impl fmt::Display for UtcMillis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ms-utc", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filetime_unix_epoch_is_zero() {
        // 1970-01-01T00:00:00Z as FILETIME.
        assert_eq!(UtcMillis::from_filetime(116_444_736_000_000_000), UtcMillis(0));
    }

    #[test]
    fn filetime_known_value() {
        // 2024-01-01T00:00:00Z = 1_704_067_200_000 ms since the Unix epoch.
        let ft = (1_704_067_200_000_i64 + FILETIME_UNIX_OFFSET_MS) as u64 * 10_000;
        assert_eq!(UtcMillis::from_filetime(ft), UtcMillis(1_704_067_200_000));
    }

    #[test]
    fn now_is_after_2024() {
        assert!(UtcMillis::now().as_i64() > 1_704_067_200_000);
    }

    #[test]
    fn window_arithmetic_saturates() {
        assert_eq!(UtcMillis(i64::MAX).saturating_add_secs(10), UtcMillis(i64::MAX));
        assert_eq!(UtcMillis(10_000).saturating_sub_secs(5), UtcMillis(5_000));
    }
}
