//! Typed rows accepted by the writer thread.
//!
//! Unavailable measurements are `None` and are stored as SQL `NULL`; they
//! are never replaced by zeros.

use crashlens_core::time::UtcMillis;
use rusqlite::{params, Connection};

/// Longest application-log message stored, in bytes. Longer messages are
/// truncated at a UTF-8 character boundary.
pub const MAX_LOG_MESSAGE_BYTES: usize = 4096;

/// How quickly a record must reach disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// Committed with the next batch.
    Routine,
    /// Committed immediately. If the queue or the database is unavailable,
    /// it is saved to the emergency log instead of being dropped.
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    /// Matches the CHECK constraint on `application_logs.level`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

/// One raw memory sample (`memory_metrics`, resolution 0).
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRow {
    pub service_session_id: Option<i64>,
    pub ts: UtcMillis,
    pub mono_ms: Option<i64>,
    pub total_bytes: Option<i64>,
    pub available_bytes: Option<i64>,
    pub load_pct: Option<f64>,
    pub commit_used_bytes: Option<i64>,
    pub commit_limit_bytes: Option<i64>,
}

/// Service heartbeat: updates the service session's last-alive time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeartbeatRow {
    pub service_session_id: i64,
    pub ts: UtcMillis,
    pub mono_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRow {
    pub ts: UtcMillis,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
    pub service_session_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingRow {
    pub key: String,
    pub value: String,
    pub ts: UtcMillis,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    Memory(MemoryRow),
    Heartbeat(HeartbeatRow),
    Log(LogRow),
    Setting(SettingRow),
}

impl Record {
    pub fn durability(&self) -> Durability {
        match self {
            Self::Heartbeat(_) => Durability::Critical,
            Self::Log(l) if l.level == LogLevel::Error => Durability::Critical,
            Self::Memory(_) | Self::Log(_) | Self::Setting(_) => Durability::Routine,
        }
    }

    pub fn is_critical(&self) -> bool {
        self.durability() == Durability::Critical
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Memory(_) => "memory",
            Self::Heartbeat(_) => "heartbeat",
            Self::Log(_) => "log",
            Self::Setting(_) => "setting",
        }
    }

    /// Writes the record. Statements are cached per connection.
    pub(crate) fn apply(&self, conn: &Connection) -> rusqlite::Result<()> {
        match self {
            Self::Memory(m) => {
                conn.prepare_cached(
                    "INSERT INTO memory_metrics (service_session_id, ts_utc_ms, mono_ms, resolution_s,
                         total_bytes, available_bytes, load_pct, commit_used_bytes, commit_limit_bytes)
                     VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8)",
                )?
                .execute(params![
                    m.service_session_id,
                    m.ts.as_i64(),
                    m.mono_ms,
                    m.total_bytes,
                    m.available_bytes,
                    m.load_pct,
                    m.commit_used_bytes,
                    m.commit_limit_bytes,
                ])?;
            }
            Self::Heartbeat(h) => {
                let changed = conn
                    .prepare_cached(
                        "UPDATE service_sessions
                         SET last_heartbeat_utc_ms = ?1, last_heartbeat_mono_ms = ?2
                         WHERE id = ?3",
                    )?
                    .execute(params![h.ts.as_i64(), h.mono_ms, h.service_session_id])?;
                // A heartbeat for an unknown session is an error, not a no-op.
                if changed != 1 {
                    return Err(rusqlite::Error::StatementChangedRows(changed));
                }
            }
            Self::Log(l) => {
                conn.prepare_cached(
                    "INSERT INTO application_logs (ts_utc_ms, level, target, message, service_session_id)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?
                .execute(params![
                    l.ts.as_i64(),
                    l.level.as_str(),
                    l.target,
                    truncate_utf8(&l.message, MAX_LOG_MESSAGE_BYTES),
                    l.service_session_id,
                ])?;
            }
            Self::Setting(s) => {
                conn.prepare_cached(
                    "INSERT INTO application_settings (key, value, updated_utc_ms) VALUES (?1, ?2, ?3)
                     ON CONFLICT (key) DO UPDATE
                     SET value = excluded.value, updated_utc_ms = excluded.updated_utc_ms",
                )?
                .execute(params![s.key, s.value, s.ts.as_i64()])?;
            }
        }
        Ok(())
    }

    /// One-line description for the emergency log.
    pub fn emergency_line(&self) -> String {
        match self {
            Self::Memory(m) => format!(
                "memory ts={} available={:?} total={:?}",
                m.ts.as_i64(),
                m.available_bytes,
                m.total_bytes
            ),
            Self::Heartbeat(h) => format!(
                "heartbeat session={} ts={} mono={:?}",
                h.service_session_id,
                h.ts.as_i64(),
                h.mono_ms
            ),
            Self::Log(l) => format!(
                "log ts={} level={} target={} msg={}",
                l.ts.as_i64(),
                l.level.as_str(),
                l.target,
                l.message
            ),
            Self::Setting(s) => format!("setting ts={} key={}", s.ts.as_i64(), s.key),
        }
    }
}

/// Truncates to at most `max` bytes without splitting a UTF-8 character.
pub(crate) fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durability_classes() {
        let hb = Record::Heartbeat(HeartbeatRow {
            service_session_id: 1,
            ts: UtcMillis(0),
            mono_ms: None,
        });
        assert!(hb.is_critical());
        let log = |level| {
            Record::Log(LogRow {
                ts: UtcMillis(0),
                level,
                target: "t".into(),
                message: "m".into(),
                service_session_id: None,
            })
        };
        assert!(log(LogLevel::Error).is_critical());
        assert!(!log(LogLevel::Warn).is_critical());
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate_utf8("abc", 10), "abc");
        assert_eq!(truncate_utf8("abcdef", 3), "abc");
        // "é" is two bytes; cutting inside it must back off.
        assert_eq!(truncate_utf8("aé", 2), "a");
    }
}
