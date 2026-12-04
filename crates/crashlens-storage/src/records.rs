//! Typed rows accepted by the writer thread.
//!
//! Unavailable measurements are `None` and are stored as SQL `NULL`; they
//! are never replaced by zeros.
//!
//! Records can also be written to and read back from the emergency log as
//! versioned lines: `CLE1 <written_utc_ms> <json>` (see [`Record::to_emergency_line`]).

use crate::rows::{
    self, AnomalyRow, CpuRow, DiskRow, GpuRow, ProcessListRow, ResourceUsageRow, SensorRow,
    ServiceStopRow, SystemRow,
};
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

/// One Windows event (`windows_events`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsEventRow {
    pub channel: String,
    pub provider: String,
    pub event_id: u32,
    pub record_id: u64,
    pub level: Option<u8>,
    pub time_created: UtcMillis,
    /// Catalog category (`EventCategory::as_str`), if the event is watched.
    pub category: Option<String>,
    /// Data fields as a JSON object (already bounded by the collector).
    pub data_json: String,
    pub ingested: UtcMillis,
}

/// Where reading a channel stopped (`event_bookmarks`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventBookmarkRow {
    pub channel: String,
    /// The bookmark as `EvtRender(EvtRenderBookmark)` gives it.
    pub bookmark_xml: String,
    pub last_record_id: Option<u64>,
    pub ts: UtcMillis,
}

/// Events read from one channel together with the bookmark after them.
/// Written atomically: the bookmark never moves past an event that was not
/// stored. If the batch is dropped (queue full), the bookmark stays where
/// it was and the events are read again on the next start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsEventBatch {
    pub events: Vec<WindowsEventRow>,
    pub bookmark: Option<EventBookmarkRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    Memory(MemoryRow),
    Heartbeat(HeartbeatRow),
    Log(LogRow),
    Setting(SettingRow),
    WindowsEvents(WindowsEventBatch),
    ServiceStop(ServiceStopRow),
    Cpu(CpuRow),
    Gpu(GpuRow),
    Disk(DiskRow),
    Processes(ProcessListRow),
    System(SystemRow),
    Sensor(SensorRow),
    ResourceUsage(ResourceUsageRow),
    Anomaly(AnomalyRow),
}

impl Record {
    pub fn durability(&self) -> Durability {
        match self {
            Self::Heartbeat(_) | Self::ServiceStop(_) => Durability::Critical,
            Self::Log(l) if l.level == LogLevel::Error => Durability::Critical,
            // Windows events stay in the Event Log until the bookmark passes
            // them, so a lost batch is read again: routine is enough.
            Self::Memory(_)
            | Self::Log(_)
            | Self::Setting(_)
            | Self::WindowsEvents(_)
            | Self::Cpu(_)
            | Self::Gpu(_)
            | Self::Disk(_)
            | Self::Processes(_)
            | Self::System(_)
            | Self::Sensor(_)
            | Self::ResourceUsage(_)
            | Self::Anomaly(_) => Durability::Routine,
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
            Self::WindowsEvents(_) => "windows_events",
            Self::ServiceStop(_) => "service_stop",
            Self::Cpu(_) => "cpu",
            Self::Gpu(_) => "gpu",
            Self::Disk(_) => "disk",
            Self::Processes(_) => "processes",
            Self::System(_) => "system",
            Self::Sensor(_) => "sensor",
            Self::ResourceUsage(_) => "resource_usage",
            Self::Anomaly(_) => "anomaly",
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
                // The boot session's last-alive time bounds crash occurrence.
                conn.prepare_cached(
                    "UPDATE boot_sessions
                     SET last_heartbeat_utc_ms = MAX(COALESCE(last_heartbeat_utc_ms, ?1), ?1)
                     WHERE id = (SELECT boot_session_id FROM service_sessions WHERE id = ?2)",
                )?
                .execute(params![h.ts.as_i64(), h.service_session_id])?;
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
            Self::ServiceStop(s) => rows::apply_service_stop(conn, s)?,
            Self::Cpu(r) => rows::apply_cpu(conn, r)?,
            Self::Gpu(r) => rows::apply_gpu(conn, r)?,
            Self::Disk(r) => rows::apply_disk(conn, r)?,
            Self::Processes(r) => rows::apply_processes(conn, r)?,
            Self::System(r) => rows::apply_system(conn, r)?,
            Self::Sensor(r) => rows::apply_sensor(conn, r)?,
            Self::ResourceUsage(r) => rows::apply_resource_usage(conn, r)?,
            Self::Anomaly(r) => rows::apply_anomaly(conn, r)?,
            Self::WindowsEvents(batch) => {
                // Read again after a restart (or by backfill and the live
                // subscription both): the same event is stored once.
                let mut insert = conn.prepare_cached(
                    "INSERT INTO windows_events
                         (channel, provider, event_id, record_id, level, time_created_utc_ms,
                          category, data_json, ingested_utc_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT (channel, record_id, time_created_utc_ms) DO NOTHING",
                )?;
                for e in &batch.events {
                    insert.execute(params![
                        e.channel,
                        e.provider,
                        e.event_id,
                        to_sql_i64(e.record_id)?,
                        e.level,
                        e.time_created.as_i64(),
                        e.category,
                        e.data_json,
                        e.ingested.as_i64(),
                    ])?;
                }
                if let Some(b) = &batch.bookmark {
                    conn.prepare_cached(
                        "INSERT INTO event_bookmarks (channel, bookmark_xml, last_record_id, updated_utc_ms)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT (channel) DO UPDATE
                         SET bookmark_xml = excluded.bookmark_xml,
                             last_record_id = excluded.last_record_id,
                             updated_utc_ms = excluded.updated_utc_ms",
                    )?
                    .execute(params![
                        b.channel,
                        b.bookmark_xml,
                        b.last_record_id.map(to_sql_i64).transpose()?,
                        b.ts.as_i64(),
                    ])?;
                }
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

/// Event record IDs are `u64` in Windows and `INTEGER` (i64) in SQLite.
/// Real record IDs never reach 2^63; one that did is rejected, not wrapped.
fn to_sql_i64(value: u64) -> rusqlite::Result<i64> {
    i64::try_from(value).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

/// The saved bookmark of a channel, if reading it ever stopped somewhere.
pub fn event_bookmark(conn: &Connection, channel: &str) -> rusqlite::Result<Option<EventBookmarkRow>> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT channel, bookmark_xml, last_record_id, updated_utc_ms
         FROM event_bookmarks WHERE channel = ?1",
        params![channel],
        |row| {
            Ok(EventBookmarkRow {
                channel: row.get(0)?,
                bookmark_xml: row.get(1)?,
                last_record_id: row.get::<_, Option<i64>>(2)?.and_then(|v| u64::try_from(v).ok()),
                ts: UtcMillis(row.get(3)?),
            })
        },
    )
    .optional()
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

    fn win_event(record_id: u64, time: i64) -> WindowsEventRow {
        WindowsEventRow {
            channel: "System".into(),
            provider: "Microsoft-Windows-Kernel-Power".into(),
            event_id: 41,
            record_id,
            level: Some(1),
            time_created: UtcMillis(time),
            category: Some("unexpected_shutdown".into()),
            data_json: r#"{"BugcheckCode":"0"}"#.into(),
            ingested: UtcMillis(time + 5),
        }
    }

    fn bookmark(last: u64) -> EventBookmarkRow {
        EventBookmarkRow {
            channel: "System".into(),
            bookmark_xml: format!("<BookmarkList><Bookmark Channel='System' RecordId='{last}' IsCurrent='true'/></BookmarkList>"),
            last_record_id: Some(last),
            ts: UtcMillis(1000 + i64::try_from(last).unwrap()),
        }
    }

    fn batch(events: Vec<WindowsEventRow>, last: Option<u64>) -> Record {
        Record::WindowsEvents(WindowsEventBatch {
            events,
            bookmark: last.map(bookmark),
        })
    }

    fn event_count(c: &Connection) -> i64 {
        c.query_row("SELECT COUNT(*) FROM windows_events", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn windows_events_are_stored_once_with_their_bookmark() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("e.db")).unwrap();
        db.migrate().unwrap();
        let c = db.connection();
        assert_eq!(event_bookmark(c, "System").unwrap(), None);

        batch(vec![win_event(10, 100), win_event(11, 200)], Some(11)).apply(c).unwrap();
        assert_eq!(event_count(c), 2);
        let (provider, data): (String, String) = c
            .query_row(
                "SELECT provider, data_json FROM windows_events WHERE record_id = 10",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(provider, "Microsoft-Windows-Kernel-Power");
        assert_eq!(data, r#"{"BugcheckCode":"0"}"#);
        let (event_id, level, category): (i64, Option<i64>, Option<String>) = c
            .query_row(
                "SELECT event_id, level, category FROM windows_events WHERE record_id = 10",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((event_id, level), (41, Some(1)));
        assert_eq!(category.as_deref(), Some("unexpected_shutdown"));
        assert_eq!(event_bookmark(c, "System").unwrap(), Some(bookmark(11)));

        // Read again (restart, or backfill overlapping the subscription): no duplicates.
        batch(vec![win_event(11, 200), win_event(12, 300)], Some(12)).apply(c).unwrap();
        assert_eq!(event_count(c), 3);
        assert_eq!(event_bookmark(c, "System").unwrap(), Some(bookmark(12)));

        // A cleared log reuses record IDs: a different time is a different event.
        batch(vec![win_event(10, 900)], None).apply(c).unwrap();
        assert_eq!(event_count(c), 4);
        // No bookmark in the batch: the saved one stays.
        assert_eq!(event_bookmark(c, "System").unwrap(), Some(bookmark(12)));
        assert_eq!(event_bookmark(c, "Application").unwrap(), None);
    }

    #[test]
    fn a_failed_event_batch_leaves_no_events_and_no_bookmark() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("a.db")).unwrap();
        db.migrate().unwrap();
        let c = db.connection();
        // As the writer does: each record in its own savepoint.
        let mut tx = c.unchecked_transaction().unwrap();
        {
            let sp = tx.savepoint().unwrap();
            // The second event cannot be stored (record ID beyond SQLite's range).
            let bad = batch(vec![win_event(20, 100), win_event(u64::MAX, 200)], Some(21));
            assert!(bad.apply(&sp).is_err());
            // Dropped without commit: rolled back.
        }
        tx.commit().unwrap();
        assert_eq!(event_count(c), 0);
        assert_eq!(event_bookmark(c, "System").unwrap(), None);
    }

    #[test]
    fn windows_event_batches_are_routine_and_round_trip_as_emergency_lines() {
        let r = batch(vec![win_event(1, 2)], Some(1));
        assert!(!r.is_critical());
        assert_eq!(r.kind(), "windows_events");
        let line = r.to_emergency_line(UtcMillis(3));
        assert_eq!(Record::parse_emergency_line(&line), Some(r));
    }
}
