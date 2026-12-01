//! Storage budget enforcement and controlled WAL checkpoints.
//!
//! The budget covers the database file plus its `-wal` and `-shm` files.
//! Each maintenance pass:
//!
//! 1. Runs `wal_checkpoint(TRUNCATE)`, which resets the WAL file.
//! 2. Measures the space in use: live pages (`page_count − freelist_count`)
//!    plus the WAL and SHM files. If the checkpoint was blocked by a reader,
//!    the WAL is left out of the decision: deleting rows cannot shrink it,
//!    and counting it would make the enforcer delete far more than needed.
//!    The blocked checkpoint is reported instead.
//! 3. If usage is over the budget, deletes the oldest rows step by step in
//!    the order of [`STEPS`] until usage is below
//!    `target_ratio × budget`. Within a step, tables are pruned
//!    round-robin, one chunk at a time.
//! 4. Returns freed pages to the file system (`incremental_vacuum` plus a
//!    TRUNCATE checkpoint).
//!
//! **Never deleted:** crash incidents, analysis results and evidence, dump
//! metadata, inventory, driver changes, and boot and service sessions. Rows
//! inside protected incident windows, and metric rows not yet rolled up to
//! the next tier, are also kept. If the budget still cannot be met, the
//! report says so (`over_budget`) rather than deleting evidence.

use crate::retention::{self, DeleteSpec, RetentionPolicy, MINUTE_S, QUARTER_HOUR_S};
use crate::{Database, Result};
use crashlens_core::config::Config;
use crashlens_core::time::UtcMillis;
use rusqlite::Connection;

pub const DEFAULT_TARGET_RATIO: f64 = 0.9;
pub const DEFAULT_DELETE_CHUNK_ROWS: i64 = 2_000;
/// Watched Windows events younger than this are only deleted when they
/// are not in the watch catalog.
pub const EVENT_MIN_AGE_MS: i64 = 365 * 24 * 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudgetPolicy {
    pub budget_bytes: u64,
    /// After pruning starts, usage is reduced to this fraction of the
    /// budget, so enforcement does not run on every pass.
    pub target_ratio: f64,
    pub delete_chunk_rows: i64,
}

impl BudgetPolicy {
    pub fn from_config(config: &Config) -> Self {
        Self {
            budget_bytes: u64::from(config.storage.budget_mb) * 1024 * 1024,
            target_ratio: DEFAULT_TARGET_RATIO,
            delete_chunk_rows: DEFAULT_DELETE_CHUNK_ROWS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BudgetReport {
    /// DB + WAL + SHM file sizes after the initial checkpoint.
    pub size_before_bytes: u64,
    /// DB + WAL + SHM file sizes at the end of the pass.
    pub size_after_bytes: u64,
    pub deleted_rows: u64,
    /// Usage is still above the budget after every allowed step.
    pub over_budget: bool,
    /// A reader prevented a full WAL checkpoint during this pass.
    pub checkpoint_busy: bool,
}

/// How far back a step may delete.
#[derive(Clone, Copy)]
enum Cutoff {
    /// No time limit.
    Unlimited,
    /// Only rows already rolled up into this tier (`resolution_s`).
    RolledUpInto(i64),
    /// Only rows older than this many milliseconds.
    OlderThan(i64),
}

struct Step {
    tables: &'static [&'static str],
    ts_col: &'static str,
    filter: &'static str,
    cutoff: Cutoff,
    protect: bool,
}

const METRIC_TABLES: &[&str] = &[
    "system_metrics",
    "cpu_metrics",
    "gpu_metrics",
    "memory_metrics",
    "disk_metrics",
    "sensor_readings",
];

/// Pruning order under budget pressure (oldest rows first within a step).
const STEPS: &[Step] = &[
    Step {
        tables: METRIC_TABLES,
        ts_col: "ts_utc_ms",
        filter: "m.resolution_s = 0",
        cutoff: Cutoff::RolledUpInto(MINUTE_S),
        protect: true,
    },
    Step {
        tables: &["process_metrics"],
        ts_col: "ts_utc_ms",
        filter: "m.resolution_s = 0",
        cutoff: Cutoff::Unlimited,
        protect: true,
    },
    Step {
        tables: METRIC_TABLES,
        ts_col: "ts_utc_ms",
        filter: "m.resolution_s = 60",
        cutoff: Cutoff::RolledUpInto(QUARTER_HOUR_S),
        protect: true,
    },
    Step {
        tables: &["application_logs"],
        ts_col: "ts_utc_ms",
        filter: "m.level IN ('info', 'debug', 'trace')",
        cutoff: Cutoff::Unlimited,
        protect: false,
    },
    Step {
        tables: METRIC_TABLES,
        ts_col: "ts_utc_ms",
        filter: "m.resolution_s = 900",
        cutoff: Cutoff::Unlimited,
        protect: true,
    },
    Step {
        tables: &["resource_usage"],
        ts_col: "ts_utc_ms",
        filter: "1 = 1",
        cutoff: Cutoff::Unlimited,
        protect: false,
    },
    Step {
        tables: &["windows_events"],
        ts_col: "time_created_utc_ms",
        filter: "m.category IS NULL",
        cutoff: Cutoff::Unlimited,
        protect: true,
    },
    Step {
        tables: &["windows_events"],
        ts_col: "time_created_utc_ms",
        filter: "1 = 1",
        cutoff: Cutoff::OlderThan(EVENT_MIN_AGE_MS),
        protect: true,
    },
];

/// Runs one budget pass. See the module documentation.
pub fn enforce(
    db: &mut Database,
    budget: &BudgetPolicy,
    protection: &RetentionPolicy,
    now: UtcMillis,
) -> Result<BudgetReport> {
    let mut report = BudgetReport::default();
    let mut busy = checkpoint_truncate(&db.conn)?;
    report.checkpoint_busy = busy;
    report.size_before_bytes = db.file_sizes().total();

    let target = (budget.budget_bytes as f64 * budget.target_ratio.clamp(0.1, 1.0)) as u64;
    if used_bytes(db, busy)? > budget.budget_bytes {
        'steps: for step in STEPS {
            loop {
                let mut deleted = 0_usize;
                for table in step.tables {
                    let Some(before) = cutoff_for(&db.conn, step, table, now.as_i64())? else {
                        continue;
                    };
                    let spec = DeleteSpec {
                        table,
                        ts_col: step.ts_col,
                        filter: step.filter,
                        before,
                        protect: step
                            .protect
                            .then_some((protection.protect_before_ms, protection.protect_after_ms)),
                        limit: budget.delete_chunk_rows.max(1),
                    };
                    deleted += retention::delete_oldest_chunk(&db.conn, &spec)?;
                }
                if deleted == 0 {
                    break; // Step exhausted; continue with the next one.
                }
                report.deleted_rows += deleted as u64;
                busy = reclaim(&db.conn)?;
                report.checkpoint_busy |= busy;
                if used_bytes(db, busy)? <= target {
                    break 'steps;
                }
            }
        }
    }

    busy = reclaim(&db.conn)?;
    report.checkpoint_busy |= busy;
    report.size_after_bytes = db.file_sizes().total();
    report.over_budget = used_bytes(db, busy)? > budget.budget_bytes;
    if report.over_budget {
        tracing::warn!(
            budget = budget.budget_bytes,
            size = report.size_after_bytes,
            "storage budget cannot be met without deleting crash evidence"
        );
    }
    Ok(report)
}

fn cutoff_for(conn: &Connection, step: &Step, table: &str, now: i64) -> Result<Option<i64>> {
    Ok(match step.cutoff {
        Cutoff::Unlimited => Some(i64::MAX),
        Cutoff::OlderThan(ms) => Some(now.saturating_sub(ms)),
        Cutoff::RolledUpInto(tier) => {
            if retention::is_aggregated(table) {
                retention::get_watermark(conn, table, tier)?
            } else {
                Some(i64::MAX)
            }
        }
    })
}

/// Bytes in use: live database pages, plus SHM, plus WAL unless a reader
/// is blocking checkpoints.
fn used_bytes(db: &Database, checkpoint_busy: bool) -> Result<u64> {
    let page_size: i64 = db.conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    let pages: i64 = db.conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    let free: i64 = db.conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    let live = u64::try_from(pages.saturating_sub(free).max(0).saturating_mul(page_size)).unwrap_or(0);
    let sizes = db.file_sizes();
    let wal = if checkpoint_busy { 0 } else { sizes.wal_bytes };
    Ok(live + sizes.shm_bytes + wal)
}

/// `wal_checkpoint(TRUNCATE)`. Returns true if a reader blocked it.
pub(crate) fn checkpoint_truncate(conn: &Connection) -> Result<bool> {
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    Ok(busy != 0)
}

/// Returns free pages to the file system and truncates the WAL.
fn reclaim(conn: &Connection) -> Result<bool> {
    let mut stmt = conn.prepare("PRAGMA incremental_vacuum")?;
    let mut rows = stmt.query([])?;
    while rows.next()?.is_some() {}
    drop(rows);
    drop(stmt);
    checkpoint_truncate(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retention;
    use rusqlite::params;

    const T0: i64 = 1_699_999_200_000;
    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;

    fn retention_policy() -> RetentionPolicy {
        RetentionPolicy {
            // Long retention: only the budget deletes in these tests.
            raw_retention_ms: 1000 * 24 * HOUR,
            minute_retention_ms: 1000 * 24 * HOUR,
            quarter_hour_retention_ms: 1000 * 24 * HOUR,
            protect_before_ms: 30 * MIN,
            protect_after_ms: 10 * MIN,
            delete_chunk_rows: 5_000,
        }
    }

    fn budget(bytes: u64) -> BudgetPolicy {
        BudgetPolicy {
            budget_bytes: bytes,
            target_ratio: DEFAULT_TARGET_RATIO,
            delete_chunk_rows: 2_000,
        }
    }

    fn open() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("b.db")).unwrap();
        db.migrate().unwrap();
        (dir, db)
    }

    fn raw_count(db: &Database) -> i64 {
        db.conn
            .query_row("SELECT COUNT(*) FROM cpu_metrics WHERE resolution_s = 0", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn over_budget_database_is_pruned_below_budget_keeping_evidence() {
        let (_d, mut db) = open();
        db.conn
            .execute(
                "INSERT INTO crash_incidents (incident_uid, classification, detection_source,
                     detected_utc_ms, occurred_utc_ms)
                 VALUES ('i1', 'blue_screen', 'test', ?1, ?2)",
                params![T0 + 20 * HOUR, T0 + HOUR],
            )
            .unwrap();
        {
            let tx = db.conn.transaction().unwrap();
            for i in 0..20_000_i64 {
                tx.execute(
                    "INSERT INTO cpu_metrics (ts_utc_ms, resolution_s, usage_pct, kernel_pct)
                     VALUES (?1, 0, 37.5, 4.25)",
                    [T0 + i * 4_000],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        let now = UtcMillis(T0 + 23 * HOUR);
        retention::run(&mut db.conn, &retention_policy(), now).unwrap();

        let limit = 768 * 1024;
        let report = enforce(&mut db, &budget(limit), &retention_policy(), now).unwrap();

        assert!(report.size_before_bytes > limit, "fixture must start over budget: {report:?}");
        assert!(report.deleted_rows > 0);
        assert!(!report.over_budget, "{report:?}");
        assert!(report.size_after_bytes <= limit, "files not shrunk: {report:?}");
        // Protected window [T0+30min, T0+70min] at 4 s spacing.
        let kept_in_window: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM cpu_metrics WHERE resolution_s = 0 AND ts_utc_ms BETWEEN ?1 AND ?2",
                params![T0 + 30 * MIN, T0 + 70 * MIN],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept_in_window, 601);
        let incidents: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM crash_incidents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(incidents, 1);
    }

    #[test]
    fn unmeetable_budget_is_reported_and_unaggregated_rows_are_kept() {
        let (_d, mut db) = open();
        let now = T0 + HOUR;
        for i in 0..100_i64 {
            db.conn
                .execute(
                    "INSERT INTO cpu_metrics (ts_utc_ms, resolution_s, usage_pct) VALUES (?1, 0, 1.0)",
                    [now - 50_000 + i * 500],
                )
                .unwrap();
        }
        let report = enforce(&mut db, &budget(64 * 1024), &retention_policy(), UtcMillis(now)).unwrap();
        assert!(report.over_budget);
        assert_eq!(raw_count(&db), 100, "rows not yet rolled up must survive");
    }

    #[test]
    fn under_budget_database_is_untouched() {
        let (_d, mut db) = open();
        db.conn
            .execute("INSERT INTO cpu_metrics (ts_utc_ms, resolution_s) VALUES (?1, 0)", [T0])
            .unwrap();
        let report = enforce(&mut db, &budget(100 * 1024 * 1024), &retention_policy(), UtcMillis(T0)).unwrap();
        assert_eq!(report.deleted_rows, 0);
        assert!(!report.over_budget);
        assert_eq!(raw_count(&db), 1);
    }

    #[test]
    fn steps_never_touch_evidence_tables() {
        const EVIDENCE: &[&str] = &[
            "crash_incidents",
            "crash_dumps",
            "analysis_results",
            "analysis_evidence",
            "system_anomalies",
            "hardware_inventory",
            "driver_inventory",
            "driver_changes",
            "boot_sessions",
            "service_sessions",
            "event_bookmarks",
            "application_settings",
            "schema_migrations",
        ];
        for step in STEPS {
            for table in step.tables {
                assert!(!EVIDENCE.contains(table), "budget step deletes from {table}");
            }
        }
    }

    #[test]
    fn policy_comes_from_config() {
        let p = BudgetPolicy::from_config(&Config::default());
        assert_eq!(p.budget_bytes, 100 * 1024 * 1024);
    }
}
