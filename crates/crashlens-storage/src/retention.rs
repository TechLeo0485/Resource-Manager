//! Metric aggregation and retention.
//!
//! Tiers: raw (`resolution_s = 0`) → 1 minute (60) → 15 minutes (900).
//!
//! * **Aggregation** is incremental. A watermark per (table, tier) is stored
//!   in `application_settings` and updated in the same transaction as the
//!   inserted aggregates, so re-runs and crashes never create duplicates.
//!   Only buckets that ended at least [`SETTLE_MS`] ago are aggregated, so
//!   rows still sitting in the writer's batch are not missed. A single run
//!   covers at most [`MAX_SPAN_MS`] per tier, which bounds its duration.
//! * **Averages** ignore unavailable (NULL) values, and an all-NULL bucket
//!   stays NULL. `*_max` / `*_min` columns keep the extremes across tiers.
//! * **Pruning** deletes rows older than the tier's retention, but never:
//!   - raw or 1-minute rows that have not been aggregated yet (the cutoff
//!     is capped at the next tier's watermark), or
//!   - rows inside a protected crash-incident window
//!     (`retention_protected = 1`, from `protect_before` to
//!     `protect_after` around the incident's occurrence bounds).
//!
//!   Deletes run in chunks of `delete_chunk_rows`, each in its own
//!   transaction.
//! * `process_metrics` (top-N lists) are not aggregated; raw rows are
//!   pruned at the raw retention.
//! * Known simplification: a 15-minute average is the mean of 1-minute
//!   averages (minutes with fewer samples carry the same weight).
//!
//! Table and column names below are compile-time constants; no external
//! input reaches the generated SQL.

use crate::{Result, StorageError};
use crashlens_core::config::Config;
use crashlens_core::time::UtcMillis;
use rusqlite::{params, Connection, OptionalExtension};

pub const MINUTE_S: i64 = 60;
pub const QUARTER_HOUR_S: i64 = 900;
/// A bucket is aggregated only after it ended at least this long ago.
pub const SETTLE_MS: i64 = 120_000;
/// Maximum time span aggregated per tier and table in one run.
pub const MAX_SPAN_MS: i64 = 24 * 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    pub raw_retention_ms: i64,
    pub minute_retention_ms: i64,
    pub quarter_hour_retention_ms: i64,
    pub protect_before_ms: i64,
    pub protect_after_ms: i64,
    pub delete_chunk_rows: i64,
}

impl RetentionPolicy {
    pub const DEFAULT_DELETE_CHUNK_ROWS: i64 = 5_000;

    pub fn from_config(config: &Config) -> Self {
        const HOUR_MS: i64 = 3_600_000;
        const DAY_MS: i64 = 24 * HOUR_MS;
        const MINUTE_MS: i64 = 60_000;
        let s = &config.storage;
        let a = &config.analysis;
        Self {
            raw_retention_ms: i64::from(s.raw_retention_hours) * HOUR_MS,
            minute_retention_ms: i64::from(s.minute_retention_days) * DAY_MS,
            quarter_hour_retention_ms: i64::from(s.quarter_hour_retention_days) * DAY_MS,
            protect_before_ms: i64::from(a.pre_incident_minutes) * MINUTE_MS,
            protect_after_ms: i64::from(a.post_incident_minutes) * MINUTE_MS,
            delete_chunk_rows: Self::DEFAULT_DELETE_CHUNK_ROWS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RetentionReport {
    pub aggregated_rows: u64,
    pub pruned_rows: u64,
}

/// One chunked, oldest-first delete. `table`, `ts_col` and `filter` are
/// compile-time constants (the filter refers to the row as `m`).
pub(crate) struct DeleteSpec<'a> {
    pub table: &'a str,
    pub ts_col: &'a str,
    pub filter: &'a str,
    /// Only rows with `ts_col < before` are deleted.
    pub before: i64,
    /// `Some((before_ms, after_ms))` skips rows inside protected incident
    /// windows.
    pub protect: Option<(i64, i64)>,
    pub limit: i64,
}

/// Deletes up to `spec.limit` of the oldest matching rows in one
/// (autocommit) statement. Returns the number deleted.
pub(crate) fn delete_oldest_chunk(conn: &Connection, spec: &DeleteSpec<'_>) -> Result<usize> {
    let DeleteSpec {
        table,
        ts_col,
        filter,
        ..
    } = *spec;
    let sql = format!(
        "DELETE FROM {table} WHERE id IN (
             SELECT m.id FROM {table} m
             WHERE ({filter}) AND m.{ts_col} < ?1
               AND (?4 = 0 OR NOT EXISTS (
                   SELECT 1 FROM crash_incidents ci
                   WHERE ci.retention_protected = 1
                     AND m.{ts_col} >= COALESCE(ci.occurred_earliest_utc_ms, ci.occurred_utc_ms, ci.detected_utc_ms) - ?2
                     AND m.{ts_col} <= COALESCE(ci.occurred_latest_utc_ms, ci.occurred_utc_ms, ci.detected_utc_ms) + ?3))
             ORDER BY m.{ts_col}
             LIMIT ?5)"
    );
    let (pre, post) = spec.protect.unwrap_or((0, 0));
    let protect_flag = i64::from(spec.protect.is_some());
    Ok(conn.execute(
        &sql,
        params![spec.before, pre, post, protect_flag, spec.limit.max(1)],
    )?)
}

/// How a metric table is aggregated.
struct AggSpec {
    table: &'static str,
    /// Grouping columns besides the time bucket.
    keys: &'static [&'static str],
    /// (column, aggregate expression over the source tier).
    values: &'static [(&'static str, &'static str)],
}

// Integer columns use CAST(ROUND(AVG(..)) AS INTEGER): STRICT tables reject
// a fractional REAL in an INTEGER column.
const AGGREGATED: &[AggSpec] = &[
    AggSpec {
        table: "system_metrics",
        keys: &["service_session_id"],
        values: &[
            ("uptime_ms", "MAX(uptime_ms)"),
            ("process_count", "CAST(ROUND(AVG(process_count)) AS INTEGER)"),
            ("thread_count", "CAST(ROUND(AVG(thread_count)) AS INTEGER)"),
            ("handle_count", "CAST(ROUND(AVG(handle_count)) AS INTEGER)"),
        ],
    },
    AggSpec {
        table: "cpu_metrics",
        keys: &["service_session_id"],
        values: &[
            ("usage_pct", "AVG(usage_pct)"),
            ("usage_pct_max", "MAX(COALESCE(usage_pct_max, usage_pct))"),
            ("kernel_pct", "AVG(kernel_pct)"),
            ("frequency_mhz", "AVG(frequency_mhz)"),
            ("temp_c", "AVG(temp_c)"),
            ("temp_c_max", "MAX(COALESCE(temp_c_max, temp_c))"),
            ("throttled", "MAX(throttled)"),
        ],
    },
    AggSpec {
        table: "gpu_metrics",
        keys: &["service_session_id", "gpu_index"],
        values: &[
            ("usage_pct", "AVG(usage_pct)"),
            ("usage_pct_max", "MAX(COALESCE(usage_pct_max, usage_pct))"),
            ("temp_c", "AVG(temp_c)"),
            ("temp_c_max", "MAX(COALESCE(temp_c_max, temp_c))"),
            ("vram_used_bytes", "CAST(ROUND(AVG(vram_used_bytes)) AS INTEGER)"),
            ("vram_total_bytes", "MAX(vram_total_bytes)"),
            ("power_w", "AVG(power_w)"),
            ("core_clock_mhz", "AVG(core_clock_mhz)"),
        ],
    },
    AggSpec {
        table: "memory_metrics",
        keys: &["service_session_id"],
        values: &[
            ("total_bytes", "MAX(total_bytes)"),
            ("available_bytes", "CAST(ROUND(AVG(available_bytes)) AS INTEGER)"),
            ("available_bytes_min", "MIN(COALESCE(available_bytes_min, available_bytes))"),
            ("load_pct", "AVG(load_pct)"),
            ("commit_used_bytes", "CAST(ROUND(AVG(commit_used_bytes)) AS INTEGER)"),
            ("commit_limit_bytes", "MAX(commit_limit_bytes)"),
            ("hard_faults_per_s", "AVG(hard_faults_per_s)"),
        ],
    },
    AggSpec {
        table: "disk_metrics",
        keys: &["service_session_id", "disk_key"],
        values: &[
            ("busy_pct", "AVG(busy_pct)"),
            ("busy_pct_max", "MAX(COALESCE(busy_pct_max, busy_pct))"),
            ("read_bytes_per_s", "AVG(read_bytes_per_s)"),
            ("write_bytes_per_s", "AVG(write_bytes_per_s)"),
            ("avg_latency_ms", "AVG(avg_latency_ms)"),
            ("avg_latency_ms_max", "MAX(COALESCE(avg_latency_ms_max, avg_latency_ms))"),
            ("queue_length", "AVG(queue_length)"),
            ("temp_c", "AVG(temp_c)"),
            ("free_bytes", "MIN(free_bytes)"),
        ],
    },
    AggSpec {
        table: "sensor_readings",
        keys: &["service_session_id", "provider", "sensor_key", "kind", "unit"],
        values: &[
            ("value", "AVG(value)"),
            (
                "unavailable_reason",
                "CASE WHEN AVG(value) IS NULL THEN MAX(unavailable_reason) END",
            ),
        ],
    },
];

/// Tables with raw rows only (pruned at the raw retention).
const RAW_ONLY: &[&str] = &["process_metrics"];

/// Runs one maintenance pass: aggregation, then pruning.
pub fn run(conn: &mut Connection, policy: &RetentionPolicy, now: UtcMillis) -> Result<RetentionReport> {
    let now = now.as_i64();
    let mut report = RetentionReport::default();

    for spec in AGGREGATED {
        report.aggregated_rows += aggregate(conn, spec, 0, MINUTE_S, now, None)?;
        let minute_wm = get_watermark(conn, spec.table, MINUTE_S)?;
        if let Some(limit) = minute_wm {
            report.aggregated_rows +=
                aggregate(conn, spec, MINUTE_S, QUARTER_HOUR_S, now, Some(limit))?;
        }
        let quarter_wm = get_watermark(conn, spec.table, QUARTER_HOUR_S)?;

        if let Some(wm) = minute_wm {
            let before = now.saturating_sub(policy.raw_retention_ms).min(wm);
            report.pruned_rows += prune(conn, spec.table, 0, before, policy)?;
        }
        if let Some(wm) = quarter_wm {
            let before = now.saturating_sub(policy.minute_retention_ms).min(wm);
            report.pruned_rows += prune(conn, spec.table, MINUTE_S, before, policy)?;
        }
        let before = now.saturating_sub(policy.quarter_hour_retention_ms);
        report.pruned_rows += prune(conn, spec.table, QUARTER_HOUR_S, before, policy)?;
    }

    for table in RAW_ONLY {
        let before = now.saturating_sub(policy.raw_retention_ms);
        report.pruned_rows += prune(conn, table, 0, before, policy)?;
    }
    Ok(report)
}

fn floor_to(t: i64, bucket_ms: i64) -> i64 {
    t.div_euclid(bucket_ms) * bucket_ms
}

fn watermark_key(table: &str, resolution_s: i64) -> String {
    format!("retention.watermark.{table}.{resolution_s}")
}

/// True if the table is rolled up into 1- and 15-minute tiers.
pub(crate) fn is_aggregated(table: &str) -> bool {
    AGGREGATED.iter().any(|s| s.table == table)
}

/// End (exclusive, UTC ms) of the last aggregated bucket for this tier.
pub(crate) fn get_watermark(conn: &Connection, table: &str, resolution_s: i64) -> Result<Option<i64>> {
    let key = watermark_key(table, resolution_s);
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM application_settings WHERE key = ?1",
            [&key],
            |r| r.get(0),
        )
        .optional()?;
    match value {
        None => Ok(None),
        Some(v) => v
            .parse::<i64>()
            .map(Some)
            .map_err(|_| StorageError::InvalidSetting { key, value: v }),
    }
}

fn aggregate(
    conn: &mut Connection,
    spec: &AggSpec,
    source_res: i64,
    target_res: i64,
    now: i64,
    source_complete_until: Option<i64>,
) -> Result<u64> {
    let bucket_ms = target_res * 1000;
    let start = match get_watermark(conn, spec.table, target_res)? {
        Some(wm) => wm,
        None => {
            let min_ts: Option<i64> = conn.query_row(
                &format!("SELECT MIN(ts_utc_ms) FROM {} WHERE resolution_s = ?1", spec.table),
                [source_res],
                |r| r.get(0),
            )?;
            match min_ts {
                Some(t) => floor_to(t, bucket_ms),
                None => return Ok(0),
            }
        }
    };

    let mut end = floor_to(now.saturating_sub(SETTLE_MS), bucket_ms);
    if let Some(limit) = source_complete_until {
        end = end.min(floor_to(limit, bucket_ms));
    }
    end = end.min(start.saturating_add(MAX_SPAN_MS));
    if end <= start {
        return Ok(0);
    }

    let sql = aggregate_sql(spec);
    let tx = conn.transaction()?;
    let inserted = tx.execute(&sql, params![bucket_ms, target_res, source_res, start, end])?;
    tx.execute(
        "INSERT INTO application_settings (key, value, updated_utc_ms) VALUES (?1, ?2, ?3)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_utc_ms = excluded.updated_utc_ms",
        params![watermark_key(spec.table, target_res), end.to_string(), now],
    )?;
    tx.commit()?;
    Ok(inserted as u64)
}

fn aggregate_sql(spec: &AggSpec) -> String {
    let mut insert_cols = vec!["ts_utc_ms", "resolution_s"];
    insert_cols.extend_from_slice(spec.keys);
    insert_cols.extend(spec.values.iter().map(|(c, _)| *c));

    let mut select_exprs = vec!["(ts_utc_ms / ?1) * ?1".to_owned(), "?2".to_owned()];
    select_exprs.extend(spec.keys.iter().map(|k| (*k).to_owned()));
    select_exprs.extend(spec.values.iter().map(|(_, e)| (*e).to_owned()));

    let mut group_by = vec!["1"];
    group_by.extend_from_slice(spec.keys);

    format!(
        "INSERT INTO {t} ({cols}) SELECT {sel} FROM {t} \
         WHERE resolution_s = ?3 AND ts_utc_ms >= ?4 AND ts_utc_ms < ?5 \
         GROUP BY {grp}",
        t = spec.table,
        cols = insert_cols.join(", "),
        sel = select_exprs.join(", "),
        grp = group_by.join(", "),
    )
}

/// Deletes rows of one tier older than `before`, outside protected incident
/// windows, in chunks. Returns the number of rows deleted.
fn prune(
    conn: &Connection,
    table: &str,
    resolution_s: i64,
    before: i64,
    policy: &RetentionPolicy,
) -> Result<u64> {
    let filter = format!("m.resolution_s = {resolution_s}");
    let spec = DeleteSpec {
        table,
        ts_col: "ts_utc_ms",
        filter: &filter,
        before,
        protect: Some((policy.protect_before_ms, policy.protect_after_ms)),
        limit: policy.delete_chunk_rows.max(1),
    };
    let mut total = 0_u64;
    loop {
        let deleted = delete_oldest_chunk(conn, &spec)?;
        total += deleted as u64;
        if (deleted as i64) < spec.limit {
            break;
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;

    /// A 15-minute-aligned base time (2023-11-14T21:20:00Z).
    const T0: i64 = 1_699_999_200_000;
    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;

    fn db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("t.db")).unwrap();
        db.migrate().unwrap();
        (dir, db)
    }

    fn policy(raw_ms: i64) -> RetentionPolicy {
        RetentionPolicy {
            raw_retention_ms: raw_ms,
            minute_retention_ms: 365 * 24 * HOUR,
            quarter_hour_retention_ms: 10 * 365 * 24 * HOUR,
            protect_before_ms: 30 * MIN,
            protect_after_ms: 10 * MIN,
            delete_chunk_rows: 1000,
        }
    }

    fn insert_cpu(conn: &Connection, ts: i64, usage: f64) {
        conn.execute(
            "INSERT INTO cpu_metrics (ts_utc_ms, resolution_s, usage_pct) VALUES (?1, 0, ?2)",
            params![ts, usage],
        )
        .unwrap();
    }

    fn count(conn: &Connection, table: &str, res: i64) -> i64 {
        conn.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE resolution_s = ?1"),
            [res],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn raw_rows_roll_up_into_minutes_with_avg_and_max() {
        let (_d, mut db) = db();
        for i in 0..12 {
            insert_cpu(&db.conn, T0 + i * 5_000, if i == 0 { 90.0 } else { 10.0 });
        }
        for i in 12..24 {
            insert_cpu(&db.conn, T0 + i * 5_000, 50.0);
        }
        let report = run(&mut db.conn, &policy(24 * HOUR), UtcMillis(T0 + 10 * MIN)).unwrap();
        assert_eq!(report.aggregated_rows, 2);
        assert_eq!(report.pruned_rows, 0);

        let (avg, max, temp, temp_max): (f64, f64, Option<f64>, Option<f64>) = db
            .conn
            .query_row(
                "SELECT usage_pct, usage_pct_max, temp_c, temp_c_max FROM cpu_metrics
                 WHERE resolution_s = 60 AND ts_utc_ms = ?1",
                [T0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert!((avg - 200.0 / 12.0).abs() < 1e-9);
        assert!((max - 90.0).abs() < 1e-9);
        assert_eq!((temp, temp_max), (None, None), "unavailable must stay NULL");
    }

    #[test]
    fn rerunning_does_not_duplicate_aggregates() {
        let (_d, mut db) = db();
        for i in 0..24 {
            insert_cpu(&db.conn, T0 + i * 5_000, 10.0);
        }
        let now = UtcMillis(T0 + 10 * MIN);
        run(&mut db.conn, &policy(24 * HOUR), now).unwrap();
        let second = run(&mut db.conn, &policy(24 * HOUR), now).unwrap();
        assert_eq!(second.aggregated_rows, 0);
        assert_eq!(count(&db.conn, "cpu_metrics", 60), 2);
    }

    #[test]
    fn prune_keeps_protected_incident_window_and_builds_all_tiers() {
        let (_d, mut db) = db();
        // Two hours of raw samples every 5 s.
        for i in 0..(2 * 720) {
            insert_cpu(&db.conn, T0 + i * 5_000, 20.0);
        }
        db.conn
            .execute(
                "INSERT INTO crash_incidents (incident_uid, classification, detection_source,
                     detected_utc_ms, occurred_utc_ms)
                 VALUES ('i1', 'unexpected_restart', 'test', ?1, ?2)",
                params![T0 + 3 * HOUR, T0 + HOUR],
            )
            .unwrap();

        // Raw retention 0: everything already aggregated may be pruned.
        let report = run(&mut db.conn, &policy(0), UtcMillis(T0 + 3 * HOUR)).unwrap();

        // Window [T0+30min, T0+70min] inclusive at 5 s spacing.
        assert_eq!(count(&db.conn, "cpu_metrics", 0), 40 * 12 + 1);
        assert_eq!(count(&db.conn, "cpu_metrics", 60), 120);
        assert_eq!(count(&db.conn, "cpu_metrics", 900), 8);
        assert_eq!(report.pruned_rows, (2 * 720 - (40 * 12 + 1)) as u64);
    }

    #[test]
    fn unaggregated_raw_rows_are_never_pruned() {
        let (_d, mut db) = db();
        for i in 0..12 {
            insert_cpu(&db.conn, T0 + i * 5_000, 10.0);
        }
        // Too early for the first minute to have settled.
        let report = run(&mut db.conn, &policy(0), UtcMillis(T0 + MIN)).unwrap();
        assert_eq!(report.aggregated_rows, 0);
        assert_eq!(report.pruned_rows, 0);
        assert_eq!(count(&db.conn, "cpu_metrics", 0), 12);
    }

    #[test]
    fn process_rows_are_pruned_in_chunks_at_raw_retention() {
        let (_d, mut db) = db();
        let insert = |ts: i64, rank: i64| {
            db.conn
                .execute(
                    "INSERT INTO process_metrics (ts_utc_ms, resolution_s, rank, image_name)
                     VALUES (?1, 0, ?2, 'app.exe')",
                    params![ts, rank],
                )
                .unwrap();
        };
        for rank in 0..10 {
            insert(T0, rank);
        }
        let now = T0 + 5 * HOUR;
        insert(now - MIN, 0);
        let mut p = policy(HOUR);
        p.delete_chunk_rows = 3;
        let report = run(&mut db.conn, &p, UtcMillis(now)).unwrap();
        assert_eq!(report.pruned_rows, 10);
        assert_eq!(count(&db.conn, "process_metrics", 0), 1);
    }

    #[test]
    fn every_table_spec_produces_valid_sql() {
        let (_d, mut db) = db();
        let c = &db.conn;
        c.execute("INSERT INTO system_metrics (ts_utc_ms, process_count) VALUES (?1, 101)", [T0]).unwrap();
        c.execute("INSERT INTO system_metrics (ts_utc_ms, process_count) VALUES (?1, 102)", [T0 + 5_000]).unwrap();
        c.execute("INSERT INTO cpu_metrics (ts_utc_ms, usage_pct, throttled) VALUES (?1, 5.0, 1)", [T0]).unwrap();
        c.execute("INSERT INTO gpu_metrics (ts_utc_ms, gpu_index, vram_used_bytes) VALUES (?1, 0, 3)", [T0]).unwrap();
        c.execute("INSERT INTO memory_metrics (ts_utc_ms, available_bytes) VALUES (?1, 1)", [T0]).unwrap();
        c.execute("INSERT INTO memory_metrics (ts_utc_ms, available_bytes) VALUES (?1, 2)", [T0 + 5_000]).unwrap();
        c.execute("INSERT INTO disk_metrics (ts_utc_ms, disk_key, busy_pct) VALUES (?1, 'd0', 1.0)", [T0]).unwrap();
        c.execute("INSERT INTO disk_metrics (ts_utc_ms, disk_key, busy_pct) VALUES (?1, 'd1', 2.0)", [T0]).unwrap();
        c.execute(
            "INSERT INTO sensor_readings (ts_utc_ms, provider, sensor_key, kind, unavailable_reason)
             VALUES (?1, 'acpi', 'tz0', 'temperature', 'not exposed')",
            [T0],
        )
        .unwrap();

        let report = run(&mut db.conn, &policy(24 * HOUR), UtcMillis(T0 + 10 * MIN)).unwrap();
        // system, cpu, gpu, memory, 2 disks, sensor.
        assert_eq!(report.aggregated_rows, 7);

        let c = &db.conn;
        let procs: i64 = c
            .query_row("SELECT process_count FROM system_metrics WHERE resolution_s = 60", [], |r| r.get(0))
            .unwrap();
        assert_eq!(procs, 102, "AVG(101, 102) = 101.5 rounds to 102 and stays INTEGER");
        let (avail, avail_min): (i64, i64) = c
            .query_row(
                "SELECT available_bytes, available_bytes_min FROM memory_metrics WHERE resolution_s = 60",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((avail, avail_min), (2, 1));
        let (value, reason): (Option<f64>, Option<String>) = c
            .query_row(
                "SELECT value, unavailable_reason FROM sensor_readings WHERE resolution_s = 60",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(value, None);
        assert_eq!(reason.as_deref(), Some("not exposed"));
    }

    #[test]
    fn corrupt_watermark_is_an_error_not_a_reaggregation() {
        let (_d, mut db) = db();
        insert_cpu(&db.conn, T0, 1.0);
        db.conn
            .execute(
                "INSERT INTO application_settings (key, value, updated_utc_ms)
                 VALUES ('retention.watermark.cpu_metrics.60', 'garbage', 0)",
                [],
            )
            .unwrap();
        let err = run(&mut db.conn, &policy(HOUR), UtcMillis(T0 + 10 * MIN)).unwrap_err();
        assert!(matches!(err, StorageError::InvalidSetting { .. }));
    }

    #[test]
    fn policy_comes_from_config() {
        let p = RetentionPolicy::from_config(&Config::default());
        assert_eq!(p.raw_retention_ms, 48 * HOUR);
        assert_eq!(p.minute_retention_ms, 14 * 24 * HOUR);
        assert_eq!(p.quarter_hour_retention_ms, 180 * 24 * HOUR);
        assert_eq!(p.protect_before_ms, 30 * MIN);
        assert_eq!(p.protect_after_ms, 10 * MIN);
    }
}
