//! Typed rows accepted by the writer thread.
//!
//! Unavailable measurements are `None` and are stored as SQL `NULL`; they
//! are never replaced by zeros.
//!
//! Records can also be written to and read back from the emergency log as
//! versioned lines: `CLE1 <written_utc_ms> <json>` (see [`Record::to_emergency_line`]).

use crashlens_core::time::UtcMillis;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

/// Longest application-log message stored, in bytes. Longer messages are
/// truncated at a UTF-8 character boundary.
pub const MAX_LOG_MESSAGE_BYTES: usize = 4096;

/// Marker and version of the emergency-log line format.
pub const EMERGENCY_FORMAT: &str = "CLE1";

/// Longest log message kept in an emergency line. After control characters
/// are replaced, JSON escaping at most doubles it, so a line stays well
/// below `emergency::MAX_LINE_BYTES` and is never cut mid-JSON.
const EMERGENCY_MESSAGE_BYTES: usize = 2048;

/// Longest `fields_json` kept in an emergency line (escaping at most
/// doubles it). Longer field sets are replaced by
/// [`EMERGENCY_FIELDS_OMITTED`].
const EMERGENCY_FIELDS_BYTES: usize = 1024;
const EMERGENCY_FIELDS_OMITTED: &str = r#"{"_omitted":"fields too long for the emergency log"}"#;

/// Longest log target kept in an emergency line.
const EMERGENCY_TARGET_BYTES: usize = 256;

/// How quickly a record must reach disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// Committed with the next batch.
    Routine,
    /// Committed immediately. If the queue or the database is unavailable,
    /// it is saved to the emergency log instead of being dropped.
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatRow {
    pub service_session_id: i64,
    pub ts: UtcMillis,
    pub mono_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogRow {
    pub ts: UtcMillis,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
    /// Structured event fields as a JSON object, if any. Absent in
    /// emergency lines written before this field existed.
    #[serde(default)]
    pub fields_json: Option<String>,
    pub service_session_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingRow {
    pub key: String,
    pub value: String,
    pub ts: UtcMillis,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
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
                // Never move the heartbeat backwards: a replayed or late
                // heartbeat must not hide a later one (freeze detection
                // relies on the last-alive time).
                let changed = conn
                    .prepare_cached(
                        "UPDATE service_sessions
                         SET last_heartbeat_mono_ms = CASE
                                 WHEN last_heartbeat_utc_ms IS NULL OR ?1 >= last_heartbeat_utc_ms THEN ?2
                                 ELSE last_heartbeat_mono_ms END,
                             last_heartbeat_utc_ms = MAX(COALESCE(last_heartbeat_utc_ms, ?1), ?1)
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
                    "INSERT INTO application_logs
                         (ts_utc_ms, level, target, message, fields_json, service_session_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?
                .execute(params![
                    l.ts.as_i64(),
                    l.level.as_str(),
                    l.target,
                    truncate_utf8(&l.message, MAX_LOG_MESSAGE_BYTES),
                    l.fields_json,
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

    /// Encodes the record as one emergency-log line:
    /// `CLE1 <written_utc_ms> <json>`. Log messages are shortened and their
    /// control characters replaced so the line stays parseable after the
    /// emergency log's own sanitizing.
    pub fn to_emergency_line(&self, written: UtcMillis) -> String {
        let json = match self {
            Self::Log(l) => {
                let clean: String = l
                    .message
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                let fields_json = match &l.fields_json {
                    Some(f) if f.len() > EMERGENCY_FIELDS_BYTES => {
                        Some(EMERGENCY_FIELDS_OMITTED.to_owned())
                    }
                    other => other.clone(),
                };
                let shortened = Self::Log(LogRow {
                    target: truncate_utf8(&l.target, EMERGENCY_TARGET_BYTES).to_owned(),
                    message: truncate_utf8(&clean, EMERGENCY_MESSAGE_BYTES).to_owned(),
                    fields_json,
                    ..l.clone()
                });
                serde_json::to_string(&shortened)
            }
            _ => serde_json::to_string(self),
        };
        // Serializing these plain structs cannot fail; if it ever did, the
        // line is still written (and later counted as unreadable) rather
        // than silently dropped.
        let json = json.unwrap_or_else(|e| format!("{{\"unserializable\":\"{e}\"}}"));
        format!("{EMERGENCY_FORMAT} {} {json}", written.as_i64())
    }

    /// Parses a line written by [`Record::to_emergency_line`]. Returns `None`
    /// for anything else (other formats, truncated or corrupt lines).
    pub fn parse_emergency_line(line: &str) -> Option<Self> {
        let mut parts = line.trim_end().splitn(3, ' ');
        if parts.next()? != EMERGENCY_FORMAT {
            return None;
        }
        parts.next()?.parse::<i64>().ok()?;
        serde_json::from_str(parts.next()?).ok()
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
    use crate::Database;

    fn log(level: LogLevel, message: &str) -> Record {
        Record::Log(LogRow {
            ts: UtcMillis(10),
            level,
            target: "t".into(),
            message: message.into(),
            fields_json: None,
            service_session_id: Some(3),
        })
    }

    fn heartbeat(ts: i64, mono: i64) -> Record {
        Record::Heartbeat(HeartbeatRow {
            service_session_id: 1,
            ts: UtcMillis(ts),
            mono_ms: Some(mono),
        })
    }

    #[test]
    fn durability_classes() {
        assert!(heartbeat(0, 0).is_critical());
        assert!(log(LogLevel::Error, "m").is_critical());
        assert!(!log(LogLevel::Warn, "m").is_critical());
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate_utf8("abc", 10), "abc");
        assert_eq!(truncate_utf8("abcdef", 3), "abc");
        // "é" is two bytes; cutting inside it must back off.
        assert_eq!(truncate_utf8("aé", 2), "a");
    }

    #[test]
    fn emergency_lines_round_trip() {
        let records = [
            heartbeat(5, 6),
            log(LogLevel::Error, "disk \"C:\" failed"),
            Record::Setting(SettingRow {
                key: "k".into(),
                value: "v".into(),
                ts: UtcMillis(1),
            }),
            Record::Memory(MemoryRow {
                service_session_id: None,
                ts: UtcMillis(2),
                mono_ms: None,
                total_bytes: Some(1),
                available_bytes: None,
                load_pct: Some(12.5),
                commit_used_bytes: None,
                commit_limit_bytes: None,
            }),
        ];
        for r in &records {
            let line = r.to_emergency_line(UtcMillis(99));
            assert!(line.starts_with("CLE1 99 {"), "{line}");
            assert_eq!(Record::parse_emergency_line(&line).as_ref(), Some(r));
        }
    }

    #[test]
    fn emergency_line_shortens_and_cleans_log_messages() {
        let long = format!("a\nb{}", "x".repeat(10_000));
        let line = log(LogLevel::Error, &long).to_emergency_line(UtcMillis(1));
        assert!(!line.contains('\n'));
        let Some(Record::Log(parsed)) = Record::parse_emergency_line(&line) else {
            panic!("line must parse: {line}");
        };
        assert!(parsed.message.starts_with("a b"));
        assert_eq!(parsed.message.len(), EMERGENCY_MESSAGE_BYTES);
    }

    #[test]
    fn emergency_line_keeps_short_fields_and_replaces_long_ones() {
        let with_fields = |fields: String| {
            let Record::Log(mut row) = log(LogLevel::Error, "m") else {
                unreachable!()
            };
            row.fields_json = Some(fields);
            Record::Log(row)
        };
        let short = with_fields(r#"{"disk":"C:","latency_ms":1200}"#.to_owned());
        let line = short.to_emergency_line(UtcMillis(1));
        assert_eq!(Record::parse_emergency_line(&line), Some(short));

        let long = with_fields(format!(r#"{{"x":"{}"}}"#, "\\\"".repeat(5_000)));
        let line = long.to_emergency_line(UtcMillis(1));
        assert!(line.len() < crate::emergency::MAX_LINE_BYTES);
        let Some(Record::Log(parsed)) = Record::parse_emergency_line(&line) else {
            panic!("line must parse");
        };
        assert_eq!(parsed.fields_json.as_deref(), Some(EMERGENCY_FIELDS_OMITTED));
    }

    #[test]
    fn emergency_line_without_fields_json_still_parses() {
        // Lines written before `fields_json` existed.
        let line = r#"CLE1 5 {"kind":"log","ts":1,"level":"warn","target":"t","message":"m","service_session_id":null}"#;
        let Some(Record::Log(parsed)) = Record::parse_emergency_line(line) else {
            panic!("line must parse");
        };
        assert_eq!(parsed.fields_json, None);
    }

    #[test]
    fn log_fields_are_stored() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("l.db")).unwrap();
        db.migrate().unwrap();
        let Record::Log(mut row) = log(LogLevel::Warn, "slow disk") else {
            unreachable!()
        };
        row.service_session_id = None;
        row.fields_json = Some(r#"{"disk":"C:"}"#.to_owned());
        Record::Log(row).apply(db.connection()).unwrap();
        let fields: Option<String> = db
            .connection()
            .query_row("SELECT fields_json FROM application_logs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fields.as_deref(), Some(r#"{"disk":"C:"}"#));
    }

    #[test]
    fn foreign_and_corrupt_lines_are_rejected() {
        assert!(Record::parse_emergency_line("12345 heartbeat session=1").is_none());
        assert!(Record::parse_emergency_line("CLE1 notanumber {}").is_none());
        assert!(Record::parse_emergency_line("CLE1 1 {\"kind\":\"heartbeat\"").is_none());
        assert!(Record::parse_emergency_line("CLE2 1 {}").is_none());
        assert!(Record::parse_emergency_line("").is_none());
    }

    #[test]
    fn heartbeat_never_moves_backwards() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("h.db")).unwrap();
        db.migrate().unwrap();
        let c = db.connection();
        c.execute(
            "INSERT INTO service_sessions (id, session_uid, app_version, started_utc_ms)
             VALUES (1, 's', 'v', 0)",
            [],
        )
        .unwrap();
        heartbeat(200, 20).apply(c).unwrap();
        heartbeat(100, 10).apply(c).unwrap(); // late or replayed
        let (utc, mono): (i64, i64) = c
            .query_row(
                "SELECT last_heartbeat_utc_ms, last_heartbeat_mono_ms FROM service_sessions WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((utc, mono), (200, 20));
        heartbeat(300, 30).apply(c).unwrap();
        let utc: i64 = c
            .query_row("SELECT last_heartbeat_utc_ms FROM service_sessions WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(utc, 300);
    }
}
