//! Replays the emergency log into the database.
//!
//! Runs on the writer thread: when it starts, and before every maintenance
//! pass, so preserved critical records reach the database as soon as it is
//! writable again.
//!
//! Exactly-once per file:
//! 1. [`EmergencyLog::take_pending`] renames the log files to replay files;
//!    new emergency writes go to a fresh file.
//! 2. All readable records of one replay file are applied in one
//!    transaction (each in its own savepoint, so a rejected record does not
//!    undo the others). The same transaction sets a "done" marker for the
//!    file in `application_settings`.
//! 3. The file is deleted, then the marker.
//!
//! If the process stops after step 2 but before step 3 finishes, the next
//! run sees the marker, deletes the file without applying it again, and
//! clears the marker. Unreadable lines and rejected records are counted and
//! logged as warnings.

use crate::emergency::{remove_if_exists, EmergencyLog};
use crate::records::Record;
use crate::{Database, Result, StorageError};
use crashlens_core::time::UtcMillis;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplayReport {
    /// Replay files processed (applied or cleaned up).
    pub files: u64,
    pub replayed_rows: u64,
    /// Records the database refused (for example a heartbeat for an unknown
    /// session).
    pub rejected_rows: u64,
    /// Lines that were not valid emergency records (corrupt or foreign).
    pub unreadable_lines: u64,
}

pub fn replay(db: &mut Database, log: &EmergencyLog) -> Result<ReplayReport> {
    let mut report = ReplayReport::default();
    let files = log.take_pending().map_err(|source| StorageError::Io {
        path: log.path().to_path_buf(),
        source,
    })?;
    for file in files {
        replay_file(&mut db.conn, &file, &mut report)?;
        report.files += 1;
    }
    if report.unreadable_lines > 0 || report.rejected_rows > 0 {
        tracing::warn!(
            replayed = report.replayed_rows,
            rejected = report.rejected_rows,
            unreadable = report.unreadable_lines,
            "emergency log replayed with losses"
        );
    } else if report.replayed_rows > 0 {
        tracing::info!(replayed = report.replayed_rows, "emergency log replayed");
    }
    Ok(report)
}

fn marker_key(file: &Path) -> String {
    let name = file.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    format!("emergency.replay_done.{name}")
}

fn replay_file(conn: &mut Connection, file: &Path, report: &mut ReplayReport) -> Result<()> {
    let key = marker_key(file);
    let already_applied: Option<String> = conn
        .query_row(
            "SELECT value FROM application_settings WHERE key = ?1",
            [&key],
            |r| r.get(0),
        )
        .optional()?;

    if already_applied.is_none() {
        let bytes = std::fs::read(file).map_err(|source| StorageError::Io {
            path: file.to_path_buf(),
            source,
        })?;
        let text = String::from_utf8_lossy(&bytes);

        let mut tx = conn.transaction()?;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let Some(record) = Record::parse_emergency_line(line) else {
                report.unreadable_lines += 1;
                continue;
            };
            let sp = tx.savepoint()?;
            match record.apply(&sp) {
                Ok(()) => {
                    sp.commit()?;
                    report.replayed_rows += 1;
                }
                Err(e) => {
                    // Dropping the savepoint rolls this record back.
                    tracing::warn!(error = %e, kind = record.kind(), "replayed record rejected");
                    report.rejected_rows += 1;
                }
            }
        }
        tx.execute(
            "INSERT INTO application_settings (key, value, updated_utc_ms) VALUES (?1, '1', ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_utc_ms = excluded.updated_utc_ms",
            params![key, UtcMillis::now().as_i64()],
        )?;
        tx.commit()?;
    }

    // Applied (now or in an earlier run): remove the file, then the marker.
    remove_if_exists(file).map_err(|source| StorageError::Io {
        path: file.to_path_buf(),
        source,
    })?;
    conn.execute("DELETE FROM application_settings WHERE key = ?1", [&key])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::{HeartbeatRow, LogLevel, LogRow};

    struct Fixture {
        _dir: tempfile::TempDir,
        db: Database,
        log: EmergencyLog,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("r.db")).unwrap();
        db.migrate().unwrap();
        db.connection()
            .execute(
                "INSERT INTO service_sessions (id, session_uid, app_version, started_utc_ms)
                 VALUES (1, 's', 'v', 0)",
                [],
            )
            .unwrap();
        let log = EmergencyLog::new(dir.path().join("emergency.log"), 1 << 20);
        Fixture { _dir: dir, db, log }
    }

    fn heartbeat(session: i64, ts: i64) -> Record {
        Record::Heartbeat(HeartbeatRow {
            service_session_id: session,
            ts: UtcMillis(ts),
            mono_ms: Some(ts),
        })
    }

    fn error_log(msg: &str) -> Record {
        Record::Log(LogRow {
            ts: UtcMillis(7),
            level: LogLevel::Error,
            target: "test".into(),
            message: msg.into(),
            fields_json: None,
            service_session_id: Some(1),
        })
    }

    fn save(log: &EmergencyLog, r: &Record) {
        log.append(&r.to_emergency_line(UtcMillis(1))).unwrap();
    }

    fn count(db: &Database, sql: &str) -> i64 {
        db.connection().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn preserved_records_reach_the_database_once() {
        let mut f = fixture();
        save(&f.log, &heartbeat(1, 500));
        save(&f.log, &error_log("disk unavailable"));

        let report = replay(&mut f.db, &f.log).unwrap();
        assert_eq!(report.replayed_rows, 2);
        assert_eq!((report.rejected_rows, report.unreadable_lines), (0, 0));
        assert_eq!(count(&f.db, "SELECT last_heartbeat_utc_ms FROM service_sessions WHERE id = 1"), 500);
        assert_eq!(count(&f.db, "SELECT COUNT(*) FROM application_logs"), 1);
        assert_eq!(f.log.total_bytes(), 0, "replayed files are removed");
        assert_eq!(
            count(&f.db, "SELECT COUNT(*) FROM application_settings WHERE key LIKE 'emergency.%'"),
            0,
            "markers are cleaned up"
        );

        let again = replay(&mut f.db, &f.log).unwrap();
        assert_eq!(again, ReplayReport::default());
        assert_eq!(count(&f.db, "SELECT COUNT(*) FROM application_logs"), 1);
    }

    #[test]
    fn file_applied_before_an_interruption_is_not_applied_again() {
        let mut f = fixture();
        save(&f.log, &error_log("only once"));
        // Simulate: committed with its marker, then the process stopped
        // before the file was deleted.
        let pending = f.log.take_pending().unwrap();
        assert_eq!(pending.len(), 1);
        f.db.connection()
            .execute(
                "INSERT INTO application_settings (key, value, updated_utc_ms) VALUES (?1, '1', 0)",
                [marker_key(&pending[0])],
            )
            .unwrap();

        let report = replay(&mut f.db, &f.log).unwrap();
        assert_eq!(report.replayed_rows, 0);
        assert_eq!(report.files, 1);
        assert_eq!(count(&f.db, "SELECT COUNT(*) FROM application_logs"), 0);
        assert!(!pending[0].exists());
        assert_eq!(
            count(&f.db, "SELECT COUNT(*) FROM application_settings WHERE key LIKE 'emergency.%'"),
            0
        );
    }

    #[test]
    fn unreadable_lines_and_rejected_records_are_counted() {
        let mut f = fixture();
        f.log.append("12345 heartbeat session=1 (old text format)").unwrap();
        f.log.append("CLE1 1 {\"kind\":\"heartbeat\",\"service_ses").unwrap();
        save(&f.log, &heartbeat(999, 5)); // unknown session: rejected
        save(&f.log, &error_log("kept"));

        let report = replay(&mut f.db, &f.log).unwrap();
        assert_eq!(report.unreadable_lines, 2);
        assert_eq!(report.rejected_rows, 1);
        assert_eq!(report.replayed_rows, 1);
        assert_eq!(count(&f.db, "SELECT COUNT(*) FROM application_logs"), 1);
    }

    #[test]
    fn replayed_old_heartbeat_does_not_hide_a_newer_one() {
        let mut f = fixture();
        heartbeat(1, 900).apply(f.db.connection()).unwrap();
        save(&f.log, &heartbeat(1, 400));
        replay(&mut f.db, &f.log).unwrap();
        assert_eq!(count(&f.db, "SELECT last_heartbeat_utc_ms FROM service_sessions WHERE id = 1"), 900);
    }

    #[test]
    fn nothing_to_replay_is_a_no_op() {
        let mut f = fixture();
        assert_eq!(replay(&mut f.db, &f.log).unwrap(), ReplayReport::default());
    }
}
