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

    /// Parses a UTC timestamp as Windows renders it in event XML:
    /// `2026-11-20T08:15:30.1234567Z` (0 to 9 fraction digits, `Z` only).
    /// Sub-millisecond digits are truncated. Returns `None` for anything
    /// else, including local-offset times and out-of-range fields.
    pub fn parse_utc(text: &str) -> Option<Self> {
        let s = text.trim();
        let (main, frac) = match s.strip_suffix('Z')?.split_once('.') {
            Some((m, f)) => (m, f),
            None => (s.strip_suffix('Z')?, ""),
        };
        if main.len() != 19 || frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let b = main.as_bytes();
        if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
            return None;
        }
        let num = |r: std::ops::Range<usize>| -> Option<i64> {
            let part = main.get(r)?;
            if !part.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
        let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
        if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
            return None;
        }
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        let millis: i64 = format!("{frac:0<3}").get(..3)?.parse().ok()?;
        let days = days_from_civil(year, month, day);
        Some(Self(
            ((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000 + millis,
        ))
    }

    pub fn as_i64(self) -> i64 {
        self.0
    }

    /// `YYYY-MM-DD HH:MM:SS UTC` (proleptic Gregorian, whole seconds).
    pub fn to_utc_string(self) -> String {
        let secs = self.0.div_euclid(1000);
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        format!(
            "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
            rem / 3600,
            (rem % 3600) / 60,
            rem % 60
        )
    }

    pub fn saturating_add_secs(self, secs: i64) -> Self {
        Self(self.0.saturating_add(secs.saturating_mul(1000)))
    }

    pub fn saturating_sub_secs(self, secs: i64) -> Self {
        Self(self.0.saturating_sub(secs.saturating_mul(1000)))
    }
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (H. Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`] (H. Hinnant's `civil_from_days`).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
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
    fn parses_event_log_timestamps() {
        // 2024-01-01T00:00:00Z
        assert_eq!(UtcMillis::parse_utc("2024-01-01T00:00:00Z"), Some(UtcMillis(1_704_067_200_000)));
        assert_eq!(UtcMillis::parse_utc("1970-01-01T00:00:00.000Z"), Some(UtcMillis(0)));
        // 7 and 9 fraction digits; sub-millisecond digits are truncated.
        assert_eq!(
            UtcMillis::parse_utc("2024-01-01T00:00:01.2349999Z"),
            Some(UtcMillis(1_704_067_201_234))
        );
        assert_eq!(
            UtcMillis::parse_utc("2024-01-01T00:00:01.050000000Z"),
            Some(UtcMillis(1_704_067_201_050))
        );
        assert_eq!(UtcMillis::parse_utc("2024-01-01T00:00:01.5Z"), Some(UtcMillis(1_704_067_201_500)));
        // Leap day, and the end of a year.
        assert_eq!(UtcMillis::parse_utc("2024-02-29T12:00:00Z"), Some(UtcMillis(1_709_208_000_000)));
        assert_eq!(UtcMillis::parse_utc("2026-12-31T23:59:59Z"), Some(UtcMillis(1_798_761_599_000)));
    }

    #[test]
    fn rejects_malformed_timestamps() {
        for bad in [
            "",
            "2024-01-01T00:00:00",       // no Z: not known to be UTC
            "2024-01-01T00:00:00+01:00", // local offset
            "2023-02-29T00:00:00Z",      // not a leap year
            "2024-13-01T00:00:00Z",
            "2024-01-01T24:00:00Z",
            "2024-01-01 00:00:00Z",
            "2024-01-01T00:00:00.1234567890Z", // 10 fraction digits
            "2024-01-01T00:00:00.12a4Z",
            "+024-01-01T00:00:00Z",
        ] {
            assert_eq!(UtcMillis::parse_utc(bad), None, "{bad}");
        }
    }

    #[test]
    fn formats_utc_strings() {
        assert_eq!(UtcMillis(0).to_utc_string(), "1970-01-01 00:00:00 UTC");
        assert_eq!(UtcMillis(1_709_208_000_000).to_utc_string(), "2024-02-29 12:00:00 UTC");
        assert_eq!(UtcMillis(1_798_761_599_999).to_utc_string(), "2026-12-31 23:59:59 UTC");
        for text in ["2000-03-01T00:00:00Z", "1999-12-31T23:59:59Z", "2100-02-28T05:06:07Z"] {
            let t = UtcMillis::parse_utc(text).unwrap();
            assert_eq!(t.to_utc_string(), text.replace('T', " ").replace('Z', " UTC"));
        }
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
