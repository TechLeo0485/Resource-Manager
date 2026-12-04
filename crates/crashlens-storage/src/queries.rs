//! Read-only queries for the CLI and the dashboard (read-only connections).

use crate::sessions::{parse_data_json, EvidenceRecord};
use crashlens_core::time::UtcMillis;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;

/// One row of the incident list.
#[derive(Debug, Clone, PartialEq)]
pub struct IncidentSummary {
    pub id: i64,
    pub uid: String,
    pub classification: String,
    pub occurred: UtcMillis,
    pub occurred_earliest: Option<UtcMillis>,
    pub occurred_latest: Option<UtcMillis>,
    pub bugcheck_code: Option<u32>,
    pub status: String,
    pub primary_cause: Option<String>,
    pub confidence: Option<String>,
    pub notes: Option<String>,
}

const INCIDENT_SELECT: &str = "
    SELECT ci.id, ci.incident_uid, ci.classification,
           COALESCE(ci.occurred_utc_ms, ci.occurred_latest_utc_ms, ci.detected_utc_ms),
           ci.occurred_earliest_utc_ms, ci.occurred_latest_utc_ms, ci.bugcheck_code, ci.status,
           ar.primary_cause, ar.confidence, ci.notes
    FROM crash_incidents ci
    LEFT JOIN analysis_results ar ON ar.crash_incident_id = ci.id AND ar.is_current = 1";

fn incident_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<IncidentSummary> {
    Ok(IncidentSummary {
        id: r.get(0)?,
        uid: r.get(1)?,
        classification: r.get(2)?,
        occurred: UtcMillis(r.get(3)?),
        occurred_earliest: r.get::<_, Option<i64>>(4)?.map(UtcMillis),
        occurred_latest: r.get::<_, Option<i64>>(5)?.map(UtcMillis),
        bugcheck_code: r.get::<_, Option<i64>>(6)?.and_then(|c| u32::try_from(c).ok()),
        status: r.get(7)?,
        primary_cause: r.get(8)?,
        confidence: r.get(9)?,
        notes: r.get(10)?,
    })
}

/// Newest first. `system_only` hides application crashes and monitoring
/// interruptions.
pub fn list_incidents(conn: &Connection, limit: i64, offset: i64, system_only: bool) -> rusqlite::Result<Vec<IncidentSummary>> {
    let filter = if system_only {
        "WHERE ci.classification NOT IN ('application_crash', 'monitoring_interruption', 'unknown')"
    } else {
        ""
    };
    let mut stmt = conn.prepare(&format!("{INCIDENT_SELECT} {filter} ORDER BY 4 DESC, ci.id DESC LIMIT ?1 OFFSET ?2"))?;
    let rows = stmt.query_map(params![limit.clamp(1, 10_000), offset.max(0)], incident_row)?;
    rows.collect()
}

pub fn count_incidents(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM crash_incidents", [], |r| r.get(0))
}

/// By numeric id or uid.
pub fn find_incident(conn: &Connection, key: &str) -> rusqlite::Result<Option<IncidentSummary>> {
    let by_id = key.parse::<i64>().ok();
    conn.query_row(
        &format!("{INCIDENT_SELECT} WHERE ci.id IS ?1 OR ci.incident_uid = ?2"),
        params![by_id, key],
        incident_row,
    )
    .optional()
}

/// The current analysis of an incident.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredAnalysis {
    pub id: i64,
    pub analyzer_version: String,
    pub ruleset_version: i64,
    pub analyzed: UtcMillis,
    pub primary_cause: String,
    pub confidence: String,
    pub evidence_score: Option<f64>,
    pub alternatives_json: String,
    pub recommendations_json: String,
    pub evidence: Vec<EvidenceRecord>,
}

pub fn current_analysis(conn: &Connection, incident_id: i64) -> rusqlite::Result<Option<StoredAnalysis>> {
    let head = conn
        .query_row(
            "SELECT id, analyzer_version, ruleset_version, analyzed_utc_ms, primary_cause, confidence,
                    evidence_score, alternatives_json, recommendations_json
             FROM analysis_results WHERE crash_incident_id = ?1 AND is_current = 1",
            params![incident_id],
            |r| {
                Ok(StoredAnalysis {
                    id: r.get(0)?,
                    analyzer_version: r.get(1)?,
                    ruleset_version: r.get(2)?,
                    analyzed: UtcMillis(r.get(3)?),
                    primary_cause: r.get(4)?,
                    confidence: r.get(5)?,
                    evidence_score: r.get(6)?,
                    alternatives_json: r.get(7)?,
                    recommendations_json: r.get(8)?,
                    evidence: Vec::new(),
                })
            },
        )
        .optional()?;
    let Some(mut a) = head else { return Ok(None) };
    let mut stmt = conn.prepare(
        "SELECT hypothesis, polarity, rule_id, weight, description, observed_utc_ms, source_table, source_row_id
         FROM analysis_evidence WHERE analysis_result_id = ?1 ORDER BY id",
    )?;
    let rows = stmt.query_map(params![a.id], |r| {
        Ok(EvidenceRecord {
            hypothesis: r.get(0)?,
            polarity: r.get(1)?,
            rule_id: r.get(2)?,
            weight: r.get(3)?,
            description: r.get(4)?,
            observed: r.get::<_, Option<i64>>(5)?.map(UtcMillis),
            source_table: r.get(6)?,
            source_row_id: r.get(7)?,
        })
    })?;
    a.evidence = rows.collect::<rusqlite::Result<_>>()?;
    Ok(Some(a))
}

/// Filter for the event viewer. Empty fields match everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventFilter {
    pub since: Option<UtcMillis>,
    pub until: Option<UtcMillis>,
    /// Substring of the provider name (case-insensitive).
    pub provider: Option<String>,
    pub event_id: Option<u32>,
    pub category: Option<String>,
    /// Substring searched in the data fields.
    pub text: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub id: i64,
    pub channel: String,
    pub provider: String,
    pub event_id: u32,
    pub level: Option<i64>,
    pub time: UtcMillis,
    pub category: Option<String>,
    pub data: BTreeMap<String, String>,
}

fn like_pattern(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    format!("%{escaped}%")
}

/// Newest first.
pub fn query_events(conn: &Connection, f: &EventFilter) -> rusqlite::Result<Vec<StoredEvent>> {
    let mut stmt = conn.prepare(
        "SELECT id, channel, provider, event_id, level, time_created_utc_ms, category, data_json
         FROM windows_events
         WHERE (?1 IS NULL OR time_created_utc_ms >= ?1)
           AND (?2 IS NULL OR time_created_utc_ms <= ?2)
           AND (?3 IS NULL OR provider LIKE ?3 ESCAPE '\\')
           AND (?4 IS NULL OR event_id = ?4)
           AND (?5 IS NULL OR category = ?5)
           AND (?6 IS NULL OR data_json LIKE ?6 ESCAPE '\\')
         ORDER BY time_created_utc_ms DESC, id DESC
         LIMIT ?7 OFFSET ?8",
    )?;
    let rows = stmt.query_map(
        params![
            f.since.map(UtcMillis::as_i64),
            f.until.map(UtcMillis::as_i64),
            f.provider.as_deref().map(like_pattern),
            f.event_id,
            f.category,
            f.text.as_deref().map(like_pattern),
            if f.limit <= 0 { 200 } else { f.limit.min(10_000) },
            f.offset.max(0),
        ],
        |r| {
            let data: String = r.get(7)?;
            Ok(StoredEvent {
                id: r.get(0)?,
                channel: r.get(1)?,
                provider: r.get(2)?,
                event_id: r.get(3)?,
                level: r.get(4)?,
                time: UtcMillis(r.get(5)?),
                category: r.get(6)?,
                data: parse_data_json(&data),
            })
        },
    )?;
    rows.collect()
}

/// Metric series available to charts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    CpuUsage,
    CpuTemp,
    MemoryLoad,
    CommitPct,
    GpuUsage,
    GpuTemp,
    DiskBusy,
    DiskLatency,
}

impl Metric {
    pub const ALL: &'static [Self] = &[
        Self::CpuUsage,
        Self::CpuTemp,
        Self::MemoryLoad,
        Self::CommitPct,
        Self::GpuUsage,
        Self::GpuTemp,
        Self::DiskBusy,
        Self::DiskLatency,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CpuUsage => "cpu_usage",
            Self::CpuTemp => "cpu_temp",
            Self::MemoryLoad => "memory_load",
            Self::CommitPct => "commit_pct",
            Self::GpuUsage => "gpu_usage",
            Self::GpuTemp => "gpu_temp",
            Self::DiskBusy => "disk_busy",
            Self::DiskLatency => "disk_latency",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|m| m.as_str() == s)
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::CpuUsage | Self::MemoryLoad | Self::CommitPct | Self::GpuUsage | Self::DiskBusy => "%",
            Self::CpuTemp | Self::GpuTemp => "°C",
            Self::DiskLatency => "ms",
        }
    }

    /// (table, value expression). Several GPUs or disks are combined by
    /// taking the maximum per timestamp.
    fn source(self) -> (&'static str, &'static str) {
        match self {
            Self::CpuUsage => ("cpu_metrics", "MAX(usage_pct)"),
            Self::CpuTemp => ("cpu_metrics", "MAX(temp_c)"),
            Self::MemoryLoad => ("memory_metrics", "MAX(load_pct)"),
            Self::CommitPct => ("memory_metrics", "MAX(100.0 * commit_used_bytes / NULLIF(commit_limit_bytes, 0))"),
            Self::GpuUsage => ("gpu_metrics", "MAX(usage_pct)"),
            Self::GpuTemp => ("gpu_metrics", "MAX(temp_c)"),
            Self::DiskBusy => ("disk_metrics", "MAX(busy_pct)"),
            Self::DiskLatency => ("disk_metrics", "MAX(avg_latency_ms)"),
        }
    }
}

/// Points of a metric in `[from, to]`, oldest first. The finest
/// resolution that covers the range is used: raw for up to 6 hours, 1
/// minute up to 14 days, otherwise 15 minutes. `None` values are gaps
/// (unavailable readings), not zeros.
pub fn metric_series(
    conn: &Connection,
    metric: Metric,
    from: UtcMillis,
    to: UtcMillis,
) -> rusqlite::Result<Vec<(UtcMillis, Option<f64>)>> {
    let span = to.0.saturating_sub(from.0);
    let resolution = if span <= 6 * 3_600_000 {
        0
    } else if span <= 14 * 24 * 3_600_000 {
        60
    } else {
        900
    };
    let (table, expr) = metric.source();
    // Table and expression are compile-time constants.
    let sql = format!(
        "SELECT ts_utc_ms, {expr} FROM {table}
         WHERE resolution_s = ?1 AND ts_utc_ms BETWEEN ?2 AND ?3
         GROUP BY ts_utc_ms ORDER BY ts_utc_ms LIMIT 200000"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![resolution, from.as_i64(), to.as_i64()], |r| {
        Ok((UtcMillis(r.get(0)?), r.get::<_, Option<f64>>(1)?))
    })?;
    let mut out: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
    if out.is_empty() && resolution > 0 {
        // Aggregates may not exist yet for the newest data.
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![0, from.as_i64(), to.as_i64()], |r| {
            Ok((UtcMillis(r.get(0)?), r.get::<_, Option<f64>>(1)?))
        })?;
        out = rows.collect::<rusqlite::Result<_>>()?;
    }
    Ok(out)
}

/// Overview numbers.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Overview {
    pub incidents_total: i64,
    pub incidents_last_30_days: i64,
    pub last_incident: Option<UtcMillis>,
    pub last_heartbeat: Option<UtcMillis>,
    pub service_running_since: Option<UtcMillis>,
    pub events_stored: i64,
    pub latest_cpu_pct: Option<f64>,
    pub latest_memory_load_pct: Option<f64>,
    pub latest_gpu_temp_c: Option<f64>,
}

pub fn overview(conn: &Connection, now: UtcMillis) -> rusqlite::Result<Overview> {
    let one = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> rusqlite::Result<Option<i64>> {
        conn.query_row(sql, p, |r| r.get::<_, Option<i64>>(0))
    };
    let f64_one = |sql: &str| -> rusqlite::Result<Option<f64>> {
        conn.query_row(sql, [], |r| r.get::<_, Option<f64>>(0)).optional().map(Option::flatten)
    };
    Ok(Overview {
        incidents_total: one("SELECT COUNT(*) FROM crash_incidents", &[])?.unwrap_or(0),
        incidents_last_30_days: one(
            "SELECT COUNT(*) FROM crash_incidents
             WHERE COALESCE(occurred_utc_ms, occurred_latest_utc_ms, detected_utc_ms) >= ?1",
            &[&(now.0 - 30 * 24 * 3_600_000)],
        )?
        .unwrap_or(0),
        last_incident: one(
            "SELECT MAX(COALESCE(occurred_utc_ms, occurred_latest_utc_ms, detected_utc_ms)) FROM crash_incidents",
            &[],
        )?
        .map(UtcMillis),
        last_heartbeat: one("SELECT MAX(last_heartbeat_utc_ms) FROM service_sessions", &[])?.map(UtcMillis),
        service_running_since: one(
            "SELECT started_utc_ms FROM service_sessions WHERE stopped_utc_ms IS NULL ORDER BY id DESC LIMIT 1",
            &[],
        )
        .optional()?
        .flatten()
        .map(UtcMillis),
        events_stored: one("SELECT COUNT(*) FROM windows_events", &[])?.unwrap_or(0),
        latest_cpu_pct: f64_one("SELECT usage_pct FROM cpu_metrics WHERE resolution_s = 0 ORDER BY ts_utc_ms DESC LIMIT 1")?,
        latest_memory_load_pct: f64_one("SELECT load_pct FROM memory_metrics WHERE resolution_s = 0 ORDER BY ts_utc_ms DESC LIMIT 1")?,
        latest_gpu_temp_c: f64_one("SELECT MAX(temp_c) FROM gpu_metrics WHERE ts_utc_ms = (SELECT MAX(ts_utc_ms) FROM gpu_metrics WHERE resolution_s = 0)")?,
    })
}

/// A recorded crash dump file (metadata and the kept analysis summary).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDump {
    pub id: i64,
    pub incident_id: Option<i64>,
    pub path: String,
    pub size_bytes: Option<i64>,
    pub modified: UtcMillis,
    pub kind: String,
    pub analysis_status: String,
    pub analysis_json: Option<String>,
}

/// Dump files, newest first.
pub fn list_dumps(conn: &Connection, limit: i64) -> rusqlite::Result<Vec<StoredDump>> {
    let mut stmt = conn.prepare(
        "SELECT id, crash_incident_id, file_path, file_size_bytes, file_modified_utc_ms, dump_kind,
                analysis_status, analysis_json
         FROM crash_dumps ORDER BY file_modified_utc_ms DESC, id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |r| {
        Ok(StoredDump {
            id: r.get(0)?,
            incident_id: r.get(1)?,
            path: r.get(2)?,
            size_bytes: r.get(3)?,
            modified: UtcMillis(r.get(4)?),
            kind: r.get(5)?,
            analysis_status: r.get(6)?,
            analysis_json: r.get(7)?,
        })
    })?;
    rows.collect()
}

/// The latest stored state of each hardware item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareRow {
    pub component: String,
    pub name: String,
    pub properties_json: String,
    pub captured: UtcMillis,
}

/// Latest row per (component, name), in component order.
pub fn hardware_items(conn: &Connection) -> rusqlite::Result<Vec<HardwareRow>> {
    let mut stmt = conn.prepare(
        "SELECT h.component, h.name, h.properties_json, h.captured_utc_ms FROM hardware_inventory h
         WHERE h.id = (SELECT MAX(id) FROM hardware_inventory WHERE component = h.component AND name = h.name)
         ORDER BY h.component, h.name",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(HardwareRow { component: r.get(0)?, name: r.get(1)?, properties_json: r.get(2)?, captured: UtcMillis(r.get(3)?) })
    })?;
    rows.collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverChangeRow {
    pub detected: UtcMillis,
    pub kind: String,
    pub device_name: String,
    pub old_version: Option<String>,
    pub new_version: Option<String>,
}

/// Driver changes, newest first.
pub fn driver_changes(conn: &Connection, limit: i64) -> rusqlite::Result<Vec<DriverChangeRow>> {
    let mut stmt = conn.prepare(
        "SELECT detected_utc_ms, change_kind, device_name, old_version, new_version FROM driver_changes
         ORDER BY detected_utc_ms DESC, id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |r| {
        Ok(DriverChangeRow {
            detected: UtcMillis(r.get(0)?),
            kind: r.get(1)?,
            device_name: r.get(2)?,
            old_version: r.get(3)?,
            new_version: r.get(4)?,
        })
    })?;
    rows.collect()
}

/// CrashLens's own resource use at one time (`resource_usage`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageRow {
    pub ts: Option<UtcMillis>,
    pub cpu_pct: Option<f64>,
    pub working_set_bytes: Option<i64>,
    pub private_bytes: Option<i64>,
    pub io_read_bytes: Option<i64>,
    pub io_write_bytes: Option<i64>,
    pub db_file_bytes: Option<i64>,
    pub wal_file_bytes: Option<i64>,
    pub queue_capacity: Option<i64>,
    pub dropped_samples_total: Option<i64>,
    pub governor_level: Option<i64>,
}

/// Latest self-monitoring row, if any.
pub fn latest_resource_usage(conn: &Connection) -> rusqlite::Result<Option<UsageRow>> {
    conn.query_row(
        "SELECT ts_utc_ms, cpu_pct, working_set_bytes, private_bytes, io_read_bytes, io_write_bytes,
                db_file_bytes, wal_file_bytes, queue_capacity, dropped_samples_total, governor_level
         FROM resource_usage ORDER BY ts_utc_ms DESC, id DESC LIMIT 1",
        [],
        |r| {
            Ok(UsageRow {
                ts: Some(UtcMillis(r.get(0)?)),
                cpu_pct: r.get(1)?,
                working_set_bytes: r.get(2)?,
                private_bytes: r.get(3)?,
                io_read_bytes: r.get(4)?,
                io_write_bytes: r.get(5)?,
                db_file_bytes: r.get(6)?,
                wal_file_bytes: r.get(7)?,
                queue_capacity: r.get(8)?,
                dropped_samples_total: r.get(9)?,
                governor_level: r.get(10)?,
            })
        },
    )
    .optional()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppLogRow {
    pub ts: UtcMillis,
    pub level: String,
    pub target: String,
    pub message: String,
}

/// CrashLens's own log, newest first, at `min_level` or more severe
/// (`error` < `warn` < `info` < `debug` < `trace`).
pub fn app_logs(conn: &Connection, min_level: &str, limit: i64) -> rusqlite::Result<Vec<AppLogRow>> {
    const ORDER: [&str; 5] = ["error", "warn", "info", "debug", "trace"];
    let max = ORDER.iter().position(|l| *l == min_level).unwrap_or(2);
    let allowed = ORDER[..=max].iter().map(|l| format!("'{l}'")).collect::<Vec<_>>().join(", ");
    // `allowed` is built from the constant list above, never from input.
    let sql = format!(
        "SELECT ts_utc_ms, level, target, message FROM application_logs
         WHERE level IN ({allowed}) ORDER BY ts_utc_ms DESC, id DESC LIMIT ?1"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([limit], |r| {
        Ok(AppLogRow { ts: UtcMillis(r.get(0)?), level: r.get(1)?, target: r.get(2)?, message: r.get(3)? })
    })?;
    rows.collect()
}

/// Image name, CPU % and working set bytes of one process.
pub type ProcessUsage = (String, Option<f64>, Option<i64>);

/// Top processes of the latest sample.
pub fn latest_processes(conn: &Connection) -> rusqlite::Result<Vec<ProcessUsage>> {
    let mut stmt = conn.prepare(
        "SELECT image_name, cpu_pct, working_set_bytes FROM process_metrics
         WHERE ts_utc_ms = (SELECT MAX(ts_utc_ms) FROM process_metrics) ORDER BY rank",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;

    #[test]
    fn queries_work_on_an_empty_and_a_filled_database() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("q.db")).unwrap();
        db.migrate().unwrap();
        let c = db.connection();
        assert!(list_incidents(c, 10, 0, false).unwrap().is_empty());
        assert_eq!(overview(c, UtcMillis(0)).unwrap().incidents_total, 0);

        c.execute_batch(
            "INSERT INTO windows_events (channel, provider, event_id, record_id, time_created_utc_ms, category, data_json, ingested_utc_ms)
             VALUES ('System', 'Display', 4101, 1, 1000, 'display_driver', '{\"Data1\":\"nvlddmkm\"}', 0),
                    ('System', 'disk', 153, 2, 2000, 'storage', '{\"Data1\":\"100%_x\"}', 0);
             INSERT INTO crash_incidents (incident_uid, classification, detection_source, detected_utc_ms, occurred_utc_ms)
             VALUES ('a', 'blue_screen', 'event_log', 10, 5), ('b', 'application_crash', 'event_log', 10, 6);
             INSERT INTO cpu_metrics (ts_utc_ms, usage_pct) VALUES (100, 10.0), (200, NULL);",
        )
        .unwrap();
        assert_eq!(list_incidents(c, 10, 0, false).unwrap().len(), 2);
        let system = list_incidents(c, 10, 0, true).unwrap();
        assert_eq!(system.len(), 1);
        assert_eq!(system[0].uid, "a");
        assert_eq!(find_incident(c, "a").unwrap().unwrap().classification, "blue_screen");
        let id = system[0].id.to_string();
        assert_eq!(find_incident(c, &id).unwrap().unwrap().uid, "a");

        let all = query_events(c, &EventFilter::default()).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].event_id, 153, "newest first");
        let f = EventFilter { provider: Some("DISP".into()), ..EventFilter::default() };
        assert_eq!(query_events(c, &f).unwrap().len(), 1);
        // % and _ are literal in text search.
        let f = EventFilter { text: Some("100%_".into()), ..EventFilter::default() };
        assert_eq!(query_events(c, &f).unwrap().len(), 1);
        let f = EventFilter { text: Some("1%0".into()), ..EventFilter::default() };
        assert!(query_events(c, &f).unwrap().is_empty());

        let s = metric_series(c, Metric::CpuUsage, UtcMillis(0), UtcMillis(1000)).unwrap();
        assert_eq!(s, [(UtcMillis(100), Some(10.0)), (UtcMillis(200), None)]);
        assert_eq!(Metric::parse("gpu_temp"), Some(Metric::GpuTemp));
        let o = overview(c, UtcMillis(10)).unwrap();
        assert_eq!((o.incidents_total, o.events_stored), (2, 2));
        assert_eq!(o.latest_cpu_pct, None, "latest reading was unavailable");

        assert!(list_dumps(c, 10).unwrap().is_empty());
        c.execute_batch(
            "INSERT INTO crash_dumps (file_path, file_size_bytes, file_modified_utc_ms, dump_kind, discovered_utc_ms)
             VALUES ('C:\\Windows\\Minidump\\a.dmp', 10, 1, 'minidump', 2),
                    ('C:\\Windows\\MEMORY.DMP', NULL, 5, 'kernel', 6);",
        )
        .unwrap();
        let dumps = list_dumps(c, 10).unwrap();
        assert_eq!(dumps.len(), 2);
        assert_eq!(dumps[0].kind, "kernel", "newest first");
        assert_eq!(dumps[1].analysis_status, "pending");

        assert!(latest_resource_usage(c).unwrap().is_none());
        c.execute_batch(
            "INSERT INTO hardware_inventory (captured_utc_ms, component, name, properties_json, fingerprint)
             VALUES (1, 'cpu', 'Test CPU', '{\"v\":1}', 'f1'), (2, 'cpu', 'Test CPU', '{\"v\":2}', 'f2'),
                    (2, 'sensor_provider', 'nvidia_nvml', '{\"available\":false}', 'f3');
             INSERT INTO driver_changes (detected_utc_ms, change_kind, device_name, old_version, new_version, source)
             VALUES (5, 'updated', 'nvlddmkm.sys', '1', '2', 'inventory_diff');
             INSERT INTO resource_usage (ts_utc_ms, cpu_pct, governor_level) VALUES (7, 0.2, 0);
             INSERT INTO application_logs (ts_utc_ms, level, target, message)
             VALUES (1, 'info', 't', 'started'), (2, 'debug', 't', 'detail'), (3, 'error', 't', 'bad');",
        )
        .unwrap();
        let hw = hardware_items(c).unwrap();
        assert_eq!(hw.len(), 2);
        assert_eq!(hw[0].properties_json, "{\"v\":2}", "latest row per item");
        assert_eq!(driver_changes(c, 10).unwrap()[0].new_version.as_deref(), Some("2"));
        assert_eq!(latest_resource_usage(c).unwrap().unwrap().cpu_pct, Some(0.2));
        let logs = app_logs(c, "info", 10).unwrap();
        assert_eq!(logs.iter().map(|l| l.level.as_str()).collect::<Vec<_>>(), ["error", "info"]);
        assert_eq!(app_logs(c, "bogus", 10).unwrap().len(), 2, "unknown level means info");
    }
}
