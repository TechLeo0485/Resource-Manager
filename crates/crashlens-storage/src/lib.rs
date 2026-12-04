//! SQLite storage for CrashLens.
//!
//! * The service owns the only writer connection ([`Database::open_writer`]).
//!   It uses WAL with `synchronous=FULL` and foreign keys on.
//! * The dashboard and CLI use [`Database::open_read_only`].
//! * Inside the service, the writer connection is owned by the writer
//!   thread ([`spawn_writer`]), which batches routine records and commits
//!   critical ones immediately.
//! * Critical records that cannot reach the database go to the bounded
//!   [`EmergencyLog`]. The writer replays it ([`replay`]) when it starts
//!   and before each maintenance pass.
//!
//! * Maintenance ([`maintenance`]) runs on the writer thread when requested
//!   through [`WriterHandle::request_maintenance`]: aggregation and
//!   retention ([`retention`]), then budget enforcement with WAL
//!   checkpoints ([`budget`]).
//!
//! * [`DatabaseLogLayer`] is a `tracing` layer that stores CrashLens's own
//!   warnings and errors in `application_logs` through the writer thread.
//!
//! Crash consistency is tested by killing a writer process mid-batch
//! (`tests/killed_process.rs`).

#![forbid(unsafe_code)]

pub mod budget;
pub mod emergency;
pub mod log_layer;
pub mod maintenance;
mod migrations;
pub mod records;
pub mod rows;
pub mod sessions;
pub mod queries;
pub mod replay;
pub mod retention;
mod writer;

pub use budget::{BudgetPolicy, BudgetReport};
pub use emergency::EmergencyLog;
pub use log_layer::{DatabaseLogLayer, LogLayerStats, LogLayerStatsSnapshot, LogSession};
pub use maintenance::{MaintenancePolicy, MaintenanceReport};
pub use migrations::{checksum, latest_version, Migration, MigrationReport, MIGRATIONS};
pub use records::{event_bookmark, Durability, Record};
pub use replay::ReplayReport;
pub use retention::{RetentionPolicy, RetentionReport};
pub use writer::{
    spawn_writer, Job, MaintenanceResult, SubmitOutcome, WriterConfig, WriterHandle, WriterStats,
    WriterStatsSnapshot, WriterThread,
};

use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("i/o error on {}: {source}", .path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("migration {version} ({name}) changed after it was applied (stored checksum {stored}, current {current})")]
    MigrationChecksumMismatch {
        version: i64,
        name: String,
        stored: String,
        current: String,
    },

    #[error("database schema version {found} is newer than this build supports ({supported})")]
    SchemaTooNew { found: i64, supported: i64 },

    #[error("sqlite rejected pragma {pragma}: got {value}")]
    PragmaRejected { pragma: &'static str, value: String },

    #[error("a writer needs a read-write database connection")]
    ReadOnly,

    #[error("setting {key} has an invalid value: {value:?}")]
    InvalidSetting { key: String, value: String },

    #[error("failed to start the database writer thread: {0}")]
    ThreadSpawn(#[source] std::io::Error),
}

pub type Result<T, E = StorageError> = std::result::Result<T, E>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrityStatus {
    Ok,
    Problems(String),
}

/// Sizes of the database and its auxiliary files, all counted in the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileSizes {
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub shm_bytes: u64,
}

impl FileSizes {
    pub fn total(&self) -> u64 {
        self.db_bytes + self.wal_bytes + self.shm_bytes
    }
}

const WRITER_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const READER_BUSY_TIMEOUT: Duration = Duration::from_secs(2);
const JOURNAL_SIZE_LIMIT_BYTES: i64 = 16 * 1024 * 1024;

pub struct Database {
    conn: Connection,
    path: PathBuf,
    read_only: bool,
}

impl Database {
    /// Opens (creating if needed) the database for writing. Only the
    /// monitoring service should hold a writer.
    pub fn open_writer(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| StorageError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure_writer(&conn)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
            read_only: false,
        })
    }

    /// Opens an existing database read-only.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(READER_BUSY_TIMEOUT)?;
        conn.pragma_update(None, "query_only", true)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
            read_only: true,
        })
    }

    pub fn migrate(&mut self) -> Result<MigrationReport> {
        migrations::apply(&mut self.conn)
    }

    pub fn schema_version(&self) -> Result<i64> {
        if self.read_only {
            let exists: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations'",
                [],
                |r| r.get(0),
            )?;
            if exists == 0 {
                return Ok(0);
            }
            let v: Option<i64> =
                self.conn
                    .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r.get(0))?;
            return Ok(v.unwrap_or(0));
        }
        migrations::current_version(&self.conn)
    }

    pub fn journal_mode(&self) -> Result<String> {
        Ok(self
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))?)
    }

    /// Runs `PRAGMA quick_check`.
    pub fn quick_check(&self) -> Result<IntegrityStatus> {
        let first: String = self.conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if first.eq_ignore_ascii_case("ok") {
            Ok(IntegrityStatus::Ok)
        } else {
            Ok(IntegrityStatus::Problems(first))
        }
    }

    pub fn file_sizes(&self) -> FileSizes {
        FileSizes {
            db_bytes: file_len(&self.path),
            wal_bytes: file_len(&sidecar(&self.path, "-wal")),
            shm_bytes: file_len(&sidecar(&self.path, "-shm")),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Mutable access for transactions (writer connection only).
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

fn configure_writer(conn: &Connection) -> Result<()> {
    conn.busy_timeout(WRITER_BUSY_TIMEOUT)?;
    // 2 = INCREMENTAL: lets the budget enforcer return freed pages to the
    // file system. Must come first: it only takes effect before the first
    // table is created (existing databases keep their mode).
    conn.pragma_update(None, "auto_vacuum", 2_i64)?;
    let mode: String = conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StorageError::PragmaRejected {
            pragma: "journal_mode",
            value: mode,
        });
    }
    // 2 = FULL: every commit is fsynced. Benchmark before relaxing.
    conn.pragma_update(None, "synchronous", 2_i64)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    let _limit: i64 = conn.pragma_update_and_check(
        None,
        "journal_size_limit",
        JOURNAL_SIZE_LIMIT_BYTES,
        |r| r.get(0),
    )?;
    Ok(())
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crashlens_core::classification::IncidentClass;
    use rusqlite::params;
    use std::error::Error;

    type TestResult = std::result::Result<(), Box<dyn Error>>;

    const EXPECTED_TABLES: &[&str] = &[
        "analysis_evidence",
        "analysis_results",
        "application_logs",
        "application_settings",
        "boot_sessions",
        "cpu_metrics",
        "crash_dumps",
        "crash_incidents",
        "disk_metrics",
        "driver_changes",
        "driver_inventory",
        "event_bookmarks",
        "gpu_metrics",
        "hardware_inventory",
        "memory_metrics",
        "process_metrics",
        "resource_usage",
        "schema_migrations",
        "sensor_readings",
        "service_sessions",
        "system_anomalies",
        "system_metrics",
        "windows_events",
    ];

    fn fresh() -> std::result::Result<(tempfile::TempDir, Database), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let mut db = Database::open_writer(&dir.path().join("test.db"))?;
        db.migrate()?;
        Ok((dir, db))
    }

    #[test]
    fn migrate_creates_every_table() -> TestResult {
        let (_dir, db) = fresh()?;
        let mut stmt = db.connection().prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )?;
        let names: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(names, EXPECTED_TABLES);
        assert_eq!(db.schema_version()?, latest_version());
        Ok(())
    }

    #[test]
    fn migrate_is_idempotent() -> TestResult {
        let (_dir, mut db) = fresh()?;
        let second = db.migrate()?;
        assert!(second.applied.is_empty());
        assert_eq!(second.from_version, latest_version());
        Ok(())
    }

    #[test]
    fn writer_uses_wal_full_sync_and_foreign_keys() -> TestResult {
        let (_dir, db) = fresh()?;
        assert_eq!(db.journal_mode()?.to_ascii_lowercase(), "wal");
        let sync: i64 = db.connection().query_row("PRAGMA synchronous", [], |r| r.get(0))?;
        assert_eq!(sync, 2, "synchronous must be FULL (2)");
        let fk: i64 = db.connection().query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        assert_eq!(fk, 1);
        let vacuum: i64 = db.connection().query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
        assert_eq!(vacuum, 2, "new databases must use incremental auto-vacuum");
        Ok(())
    }

    #[test]
    fn quick_check_passes_on_fresh_database() -> TestResult {
        let (_dir, db) = fresh()?;
        assert_eq!(db.quick_check()?, IntegrityStatus::Ok);
        assert!(db.file_sizes().db_bytes > 0);
        Ok(())
    }

    #[test]
    fn read_only_connection_cannot_write() -> TestResult {
        let (dir, _writer) = fresh()?;
        let reader = Database::open_read_only(&dir.path().join("test.db"))?;
        assert!(reader.is_read_only());
        assert_eq!(reader.schema_version()?, latest_version());
        let result = reader.connection().execute(
            "INSERT INTO application_settings (key, value, updated_utc_ms) VALUES ('k', 'v', 0)",
            [],
        );
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn edited_migration_is_detected() -> TestResult {
        let (_dir, mut db) = fresh()?;
        db.connection().execute(
            "UPDATE schema_migrations SET checksum = 'tampered' WHERE version = 1",
            [],
        )?;
        assert!(matches!(
            db.migrate(),
            Err(StorageError::MigrationChecksumMismatch { version: 1, .. })
        ));
        Ok(())
    }

    #[test]
    fn newer_schema_is_refused() -> TestResult {
        let (_dir, mut db) = fresh()?;
        db.connection().execute(
            "INSERT INTO schema_migrations (version, name, checksum, applied_utc_ms) VALUES (9999, 'future', 'x', 0)",
            [],
        )?;
        assert!(matches!(db.migrate(), Err(StorageError::SchemaTooNew { found: 9999, .. })));
        Ok(())
    }

    #[test]
    fn uncommitted_transaction_is_rolled_back_after_reopen() -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.db");
        {
            let mut db = Database::open_writer(&path)?;
            db.migrate()?;
            let tx = db.conn.transaction()?;
            tx.execute(
                "INSERT INTO application_settings (key, value, updated_utc_ms) VALUES ('k', 'v', 0)",
                [],
            )?;
            // Dropped without commit: simulates an interrupted write.
        }
        let db = Database::open_writer(&path)?;
        let n: i64 = db
            .connection()
            .query_row("SELECT COUNT(*) FROM application_settings", [], |r| r.get(0))?;
        assert_eq!(n, 0);
        assert_eq!(db.quick_check()?, IntegrityStatus::Ok);
        Ok(())
    }

    #[test]
    fn foreign_keys_are_enforced() -> TestResult {
        let (_dir, db) = fresh()?;
        let result = db.connection().execute(
            "INSERT INTO analysis_evidence (analysis_result_id, hypothesis, polarity, rule_id, weight, description)
             VALUES (12345, 'unknown', 'supporting', 'test', 1.0, 'orphan')",
            [],
        );
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn every_incident_class_is_accepted_by_the_schema() -> TestResult {
        let (_dir, db) = fresh()?;
        for (i, class) in IncidentClass::ALL.iter().enumerate() {
            db.connection().execute(
                "INSERT INTO crash_incidents (incident_uid, classification, detection_source, detected_utc_ms)
                 VALUES (?1, ?2, 'test', 0)",
                params![format!("uid-{i}"), class.as_str()],
            )?;
        }
        let bad = db.connection().execute(
            "INSERT INTO crash_incidents (incident_uid, classification, detection_source, detected_utc_ms)
             VALUES ('bad', 'psu_failure', 'test', 0)",
            [],
        );
        assert!(bad.is_err(), "CHECK constraint must reject unknown classes");
        Ok(())
    }

    #[test]
    fn deleting_an_incident_cascades_to_analysis() -> TestResult {
        let (_dir, db) = fresh()?;
        let c = db.connection();
        c.execute(
            "INSERT INTO crash_incidents (incident_uid, classification, detection_source, detected_utc_ms)
             VALUES ('u1', 'blue_screen', 'test', 0)",
            [],
        )?;
        let incident = c.last_insert_rowid();
        c.execute(
            "INSERT INTO analysis_results (crash_incident_id, analyzer_version, ruleset_version, analyzed_utc_ms,
                                           classification, primary_cause, confidence)
             VALUES (?1, '0.1.0', 0, 0, 'blue_screen', 'unknown', 'inconclusive')",
            params![incident],
        )?;
        let result = c.last_insert_rowid();
        c.execute(
            "INSERT INTO analysis_evidence (analysis_result_id, hypothesis, polarity, rule_id, weight, description)
             VALUES (?1, 'unknown', 'missing', 'test', 1.0, 'no dump')",
            params![result],
        )?;
        c.execute("DELETE FROM crash_incidents WHERE id = ?1", params![incident])?;
        let n: i64 = c.query_row("SELECT COUNT(*) FROM analysis_evidence", [], |r| r.get(0))?;
        assert_eq!(n, 0);
        Ok(())
    }

    #[test]
    fn only_one_current_analysis_per_incident() -> TestResult {
        let (_dir, db) = fresh()?;
        let c = db.connection();
        c.execute(
            "INSERT INTO crash_incidents (incident_uid, classification, detection_source, detected_utc_ms)
             VALUES ('u1', 'blue_screen', 'test', 0)",
            [],
        )?;
        let incident = c.last_insert_rowid();
        let insert = "INSERT INTO analysis_results (crash_incident_id, analyzer_version, ruleset_version,
                          analyzed_utc_ms, classification, primary_cause, confidence, is_current)
                      VALUES (?1, '0.1.0', 0, 0, 'blue_screen', 'unknown', 'inconclusive', 1)";
        c.execute(insert, params![incident])?;
        assert!(c.execute(insert, params![incident]).is_err());
        Ok(())
    }
}
