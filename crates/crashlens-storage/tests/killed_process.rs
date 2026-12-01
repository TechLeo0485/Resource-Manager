//! A writer process that is killed mid-batch must leave a consistent
//! database.
//!
//! The test re-runs this test binary as a child process (the ignored
//! `child_writer_entry` test). The child writes groups of records through
//! the writer thread. Each group is exactly one transaction: `GROUP_ROWS`
//! memory rows tagged with the group number (`mono_ms`) plus the setting
//! `kill_test.groups = <group>`. The parent kills the child at varying
//! moments (`TerminateProcess` on Windows, no clean shutdown) and checks:
//!
//! * `quick_check` and `foreign_key_check` pass after recovery;
//! * every group is either complete or absent, and the setting matches the
//!   last complete group (no half-committed batch);
//! * no committed group is lost across rounds;
//! * the database can be written again afterwards.
//!
//! Limitation: killing a process does not lose the operating system's file
//! cache, so this does not simulate power loss. `synchronous=FULL` is what
//! covers that case.

use crashlens_core::time::UtcMillis;
use crashlens_storage::records::{MemoryRow, SettingRow};
use crashlens_storage::{
    latest_version, spawn_writer, Database, EmergencyLog, IntegrityStatus, Record,
    SubmitOutcome, WriterConfig,
};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CHILD_ENV: &str = "CRASHLENS_KILL_TEST_DB";
const GROUP_KEY: &str = "kill_test.groups";
/// Records per group: memory rows plus one setting. Equals
/// `batch_max_rows`, so each group is committed as one transaction.
const GROUP_RECORDS: usize = 1000;
const GROUP_ROWS: i64 = GROUP_RECORDS as i64 - 1;
const ROUNDS: u64 = 4;
/// New groups the child must commit in a round before it is killed.
const GROUPS_PER_ROUND: i64 = 2;
const LINE_TIMEOUT: Duration = Duration::from_secs(60);
/// The child stops by itself after this long, in case the parent died.
const CHILD_MAX_RUNTIME: Duration = Duration::from_secs(120);

/// Kills the child even if an assertion fails, so no process is left behind.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn last_group(conn: &rusqlite::Connection) -> i64 {
    conn.query_row(
        "SELECT CAST(value AS INTEGER) FROM application_settings WHERE key = ?1",
        [GROUP_KEY],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

/// Child process: writes groups until it is killed.
#[test]
#[ignore = "run only as the child process of killed_writer_process_leaves_a_consistent_database"]
fn child_writer_entry() {
    let Some(path) = std::env::var_os(CHILD_ENV).map(PathBuf::from) else {
        return;
    };
    let mut db = Database::open_writer(&path).unwrap();
    db.migrate().unwrap();
    let start = last_group(db.connection());
    let emergency = Arc::new(EmergencyLog::new(path.with_extension("emergency.log"), 65_536));
    let config = WriterConfig {
        queue_capacity: 4096,
        batch_max_rows: GROUP_RECORDS,
        // Commits happen only when a group is complete.
        batch_max_delay: Duration::from_secs(600),
    };
    let (handle, _thread) = spawn_writer(db, config, emergency).unwrap();
    let began = Instant::now();
    let mut group = start;
    while began.elapsed() < CHILD_MAX_RUNTIME {
        group += 1;
        for i in 0..GROUP_ROWS {
            let row = MemoryRow {
                service_session_id: None,
                ts: UtcMillis(group * 10_000 + i),
                mono_ms: Some(group),
                total_bytes: Some(i),
                available_bytes: Some(i),
                load_pct: Some(50.0),
                commit_used_bytes: None,
                commit_limit_bytes: None,
            };
            assert_eq!(handle.submit(Record::Memory(row)), SubmitOutcome::Queued);
        }
        let setting = Record::Setting(SettingRow {
            key: GROUP_KEY.to_owned(),
            value: group.to_string(),
            ts: UtcMillis(group),
        });
        assert_eq!(handle.submit(setting), SubmitOutcome::Queued);
        assert!(handle.flush(LINE_TIMEOUT), "flush timed out");
        println!("GROUP {group}");
    }
}

fn spawn_child(db: &Path) -> KillOnDrop {
    let exe = std::env::current_exe().unwrap();
    let child = Command::new(exe)
        .args([
            "child_writer_entry",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, db)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    KillOnDrop(child)
}

/// Checks consistency and returns the number of committed groups.
fn verify(path: &Path) -> i64 {
    // Opening the writer runs WAL recovery.
    let db = Database::open_writer(path).unwrap();
    assert_eq!(db.quick_check().unwrap(), IntegrityStatus::Ok);
    assert_eq!(db.schema_version().unwrap(), latest_version());
    let c = db.connection();
    let fk_problems: i64 = c
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fk_problems, 0);

    let groups = last_group(c);
    let (rows, distinct, min, max): (i64, i64, Option<i64>, Option<i64>) = c
        .query_row(
            "SELECT COUNT(*), COUNT(DISTINCT mono_ms), MIN(mono_ms), MAX(mono_ms)
             FROM memory_metrics",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    let partial: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM (SELECT mono_ms FROM memory_metrics
                                   GROUP BY mono_ms HAVING COUNT(*) <> ?1)",
            [GROUP_ROWS],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(partial, 0, "a group was partially committed");
    assert_eq!(rows, groups * GROUP_ROWS, "rows do not match the last group");
    assert_eq!(distinct, groups);
    if groups > 0 {
        assert_eq!((min, max), (Some(1), Some(groups)));
    }
    groups
}

#[test]
fn killed_writer_process_leaves_a_consistent_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("killed.db");
    let mut committed = 0;

    for round in 0..ROUNDS {
        let mut child = spawn_child(&path);
        let stdout = child.0.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        let target = committed + GROUPS_PER_ROUND;
        loop {
            let line = rx
                .recv_timeout(LINE_TIMEOUT)
                .expect("child stopped reporting progress");
            if let Some(n) = line.strip_prefix("GROUP ") {
                if n.trim().parse::<i64>().unwrap() >= target {
                    break;
                }
            }
        }
        // Vary the moment of the kill within the next group's work.
        std::thread::sleep(Duration::from_millis(round * 7 % 25));
        drop(child); // TerminateProcess, then wait

        let groups = verify(&path);
        assert!(
            groups >= target,
            "round {round}: committed group lost ({groups} < {target})"
        );
        committed = groups;
    }

    // The database is still writable through the normal writer.
    let db = Database::open_writer(&path).unwrap();
    let emergency = Arc::new(EmergencyLog::new(dir.path().join("after.log"), 65_536));
    let config = WriterConfig {
        queue_capacity: 64,
        batch_max_rows: 16,
        batch_max_delay: Duration::from_millis(100),
    };
    let (handle, thread) = spawn_writer(db, config, emergency).unwrap();
    let setting = Record::Setting(SettingRow {
        key: "kill_test.after".to_owned(),
        value: "ok".to_owned(),
        ts: UtcMillis(1),
    });
    assert_eq!(handle.submit(setting), SubmitOutcome::Queued);
    assert!(handle.flush(LINE_TIMEOUT));
    assert_eq!(handle.stats().committed_rows, 1);
    drop(handle);
    assert!(thread.join());
    assert_eq!(verify(&path), committed);
}
