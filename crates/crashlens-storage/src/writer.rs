//! The single database writer thread.
//!
//! Producers call [`WriterHandle::submit`], which never blocks:
//! * Routine records are queued. If the queue is full they are dropped,
//!   and the drop is counted (`QueueStats::dropped`).
//! * Critical records are queued too. If the queue is full they go to the
//!   [`EmergencyLog`] instead of being lost.
//!
//! The writer thread blocks on the queue (no polling). It commits a batch
//! when it reaches `batch_max_rows`, when `batch_max_delay` has passed
//! since the first record in the batch, as soon as a critical record
//! arrives, or on a flush request. Each commit is durable
//! (WAL + `synchronous=FULL`).
//!
//! If a batch fails, it is retried row by row with savepoints so that one
//! bad record cannot discard the others. Rejected or unwritable critical
//! records go to the emergency log; routine ones are counted as failed.
//!
//! The writer logs its own errors through `tracing` only. The database log
//! layer ([`crate::log_layer`]) ignores every `crashlens_storage` target,
//! including this module's, to avoid feedback loops.
//!
//! The thread exits after every [`WriterHandle`] has been dropped and the
//! queue is drained.

use crate::emergency::EmergencyLog;
use crate::records::Record;
use crate::replay;
use crate::maintenance::{self, MaintenancePolicy, MaintenanceReport};
use crate::{Database, Result, StorageError};
use crashlens_core::bounded::{bounded, BoundedSender, QueueStats};
use crashlens_core::config::StorageConfig;
use crashlens_core::time::UtcMillis;
use rusqlite::Connection;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriterConfig {
    pub queue_capacity: usize,
    pub batch_max_rows: usize,
    pub batch_max_delay: Duration,
}

impl WriterConfig {
    pub fn from_storage(storage: &StorageConfig) -> Self {
        Self {
            queue_capacity: storage.queue_capacity as usize,
            batch_max_rows: (storage.batch_max_rows as usize).max(1),
            batch_max_delay: Duration::from_millis(u64::from(storage.batch_max_delay_ms)),
        }
    }
}

/// Counters maintained by the writer thread and the handles.
#[derive(Debug, Default)]
pub struct WriterStats {
    committed_rows: AtomicU64,
    rejected_rows: AtomicU64,
    failed_rows: AtomicU64,
    batches: AtomicU64,
    emergency_rows: AtomicU64,
    emergency_failures: AtomicU64,
    maintenance_runs: AtomicU64,
    maintenance_failures: AtomicU64,
    aggregated_rows: AtomicU64,
    pruned_rows: AtomicU64,
    replayed_rows: AtomicU64,
    replay_lost_rows: AtomicU64,
    replay_failures: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WriterStatsSnapshot {
    /// Rows written to the database.
    pub committed_rows: u64,
    /// Rows the database refused (constraint or logic error).
    pub rejected_rows: u64,
    /// Routine rows lost because the database could not be written.
    pub failed_rows: u64,
    /// Committed transactions.
    pub batches: u64,
    /// Critical rows saved to the emergency log.
    pub emergency_rows: u64,
    /// Critical rows that could not be saved anywhere.
    pub emergency_failures: u64,
    /// Completed maintenance (aggregation and retention) passes.
    pub maintenance_runs: u64,
    pub maintenance_failures: u64,
    /// Aggregate rows created by maintenance.
    pub aggregated_rows: u64,
    /// Rows deleted by retention and budget enforcement.
    pub pruned_rows: u64,
    /// Emergency-log records written to the database by replay.
    pub replayed_rows: u64,
    /// Emergency-log lines that were unreadable or rejected during replay.
    pub replay_lost_rows: u64,
    /// Replay attempts that failed (files are kept and retried).
    pub replay_failures: u64,
}

impl WriterStats {
    pub fn snapshot(&self) -> WriterStatsSnapshot {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        WriterStatsSnapshot {
            committed_rows: get(&self.committed_rows),
            rejected_rows: get(&self.rejected_rows),
            failed_rows: get(&self.failed_rows),
            batches: get(&self.batches),
            emergency_rows: get(&self.emergency_rows),
            emergency_failures: get(&self.emergency_failures),
            maintenance_runs: get(&self.maintenance_runs),
            maintenance_failures: get(&self.maintenance_failures),
            aggregated_rows: get(&self.aggregated_rows),
            pruned_rows: get(&self.pruned_rows),
            replayed_rows: get(&self.replayed_rows),
            replay_lost_rows: get(&self.replay_lost_rows),
            replay_failures: get(&self.replay_failures),
        }
    }
}

fn add(counter: &AtomicU64, n: u64) {
    counter.fetch_add(n, Ordering::Relaxed);
}

/// Outcome of a maintenance pass, as reported to the requester.
pub type MaintenanceResult = std::result::Result<MaintenanceReport, String>;

struct MaintenanceRequest {
    policy: MaintenancePolicy,
    now: UtcMillis,
    reply: SyncSender<MaintenanceResult>,
}

/// Work run on the writer thread with the writer connection, after the
/// pending batch is committed (see [`WriterHandle::run_job`]).
pub type Job = Box<dyn FnOnce(&mut Database) + Send>;

enum Command {
    Write(Record),
    Flush(SyncSender<()>),
    Maintain(MaintenanceRequest),
    Job(Job),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitOutcome {
    /// Queued for the writer.
    Queued,
    /// Routine record dropped because the queue was full or closed.
    Dropped,
    /// Critical record saved to the emergency log instead.
    SavedToEmergencyLog,
    /// Critical record that could not be queued or saved.
    Lost,
}

#[derive(Clone)]
pub struct WriterHandle {
    tx: BoundedSender<Command>,
    emergency: Arc<EmergencyLog>,
    stats: Arc<WriterStats>,
}

impl WriterHandle {
    /// Submits a record without blocking.
    pub fn submit(&self, record: Record) -> SubmitOutcome {
        let critical = record.is_critical();
        match self.tx.try_push(Command::Write(record)) {
            Ok(()) => SubmitOutcome::Queued,
            Err(err) => match err.into_inner() {
                Command::Write(record) if critical => {
                    preserve(&self.emergency, &self.stats, &record)
                }
                _ => SubmitOutcome::Dropped,
            },
        }
    }

    /// Asks the writer to commit everything queued so far and waits up to
    /// `timeout` for it. Returns false if the request could not be queued or
    /// timed out.
    pub fn flush(&self, timeout: Duration) -> bool {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.tx.try_push(Command::Flush(ack_tx)).is_err() {
            return false;
        }
        ack_rx.recv_timeout(timeout).is_ok()
    }

    /// Queues a maintenance pass (aggregation, retention, budget and WAL
    /// checkpoint), run on the writer thread after the pending batch is
    /// committed. `now` is the reference time for
    /// retention cutoffs (normally `UtcMillis::now()`). Returns a receiver
    /// for the result, or `None` if the queue is full or closed; the caller
    /// may ignore the receiver.
    pub fn request_maintenance(
        &self,
        policy: MaintenancePolicy,
        now: UtcMillis,
    ) -> Option<mpsc::Receiver<MaintenanceResult>> {
        let (reply, result) = mpsc::sync_channel(1);
        let request = MaintenanceRequest { policy, now, reply };
        match self.tx.try_push(Command::Maintain(request)) {
            Ok(()) => Some(result),
            Err(_) => None,
        }
    }

    /// Queues a closure that runs on the writer thread with the writer
    /// connection, after the pending batch is committed. Used for work that
    /// needs the database's answer (session rows, incident detection,
    /// analysis results). The closure reports back through its own channel.
    /// Returns false if the queue is full or closed (the job is dropped).
    pub fn run_job(&self, job: Job) -> bool {
        self.tx.try_push(Command::Job(job)).is_ok()
    }

    pub fn stats(&self) -> WriterStatsSnapshot {
        self.stats.snapshot()
    }

    /// Queue capacity, enqueued and dropped counts (flush requests included).
    pub fn queue_stats(&self) -> &Arc<QueueStats> {
        self.tx.stats()
    }
}

pub struct WriterThread {
    join: JoinHandle<()>,
}

impl WriterThread {
    /// Waits for the writer to drain and exit. Drop every [`WriterHandle`]
    /// first. Returns false if the thread panicked.
    pub fn join(self) -> bool {
        self.join.join().is_ok()
    }
}

/// Starts the writer thread. It takes ownership of the writer connection.
pub fn spawn_writer(
    db: Database,
    config: WriterConfig,
    emergency: Arc<EmergencyLog>,
) -> Result<(WriterHandle, WriterThread)> {
    if db.is_read_only() {
        return Err(StorageError::ReadOnly);
    }
    let (tx, rx, _queue_stats) = bounded(config.queue_capacity);
    let stats = Arc::new(WriterStats::default());
    let worker = Worker {
        db,
        rx,
        config,
        emergency: Arc::clone(&emergency),
        stats: Arc::clone(&stats),
    };
    let join = std::thread::Builder::new()
        .name("crashlens-db-writer".to_owned())
        .spawn(move || worker.run())
        .map_err(StorageError::ThreadSpawn)?;
    Ok((WriterHandle { tx, emergency, stats }, WriterThread { join }))
}

fn preserve(emergency: &EmergencyLog, stats: &WriterStats, record: &Record) -> SubmitOutcome {
    let line = record.to_emergency_line(UtcMillis::now());
    match emergency.append(&line) {
        Ok(()) => {
            add(&stats.emergency_rows, 1);
            SubmitOutcome::SavedToEmergencyLog
        }
        Err(e) => {
            add(&stats.emergency_failures, 1);
            tracing::error!(error = %e, kind = record.kind(), "critical record lost: emergency log unwritable");
            SubmitOutcome::Lost
        }
    }
}

struct Worker {
    db: Database,
    rx: Receiver<Command>,
    config: WriterConfig,
    emergency: Arc<EmergencyLog>,
    stats: Arc<WriterStats>,
}

impl Worker {
    fn run(mut self) {
        // Records preserved while the database was unavailable go first.
        self.replay_emergency_log();
        let mut records: Vec<Record> = Vec::with_capacity(self.config.batch_max_rows);
        let mut acks: Vec<SyncSender<()>> = Vec::new();
        let mut maintenance: Vec<MaintenanceRequest> = Vec::new();
        let mut jobs: Vec<Job> = Vec::new();
        loop {
            // Block until there is work; Err means every handle is gone and
            // the queue is empty.
            let Ok(first) = self.rx.recv() else { break };
            let mut commit_now = accept(first, &mut records, &mut acks, &mut maintenance, &mut jobs);
            let deadline = Instant::now() + self.config.batch_max_delay;
            let mut disconnected = false;

            while !commit_now && records.len() < self.config.batch_max_rows {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match self.rx.recv_timeout(remaining) {
                    Ok(cmd) => {
                        commit_now = accept(cmd, &mut records, &mut acks, &mut maintenance, &mut jobs);
                    }
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }

            self.commit(&mut records);
            for request in maintenance.drain(..) {
                self.maintain(request);
            }
            for job in jobs.drain(..) {
                job(&mut self.db);
            }
            for ack in acks.drain(..) {
                // The requester may have timed out; that is fine.
                let _ = ack.try_send(());
            }
            if disconnected {
                break;
            }
        }
        tracing::debug!("database writer stopped");
    }

    fn replay_emergency_log(&mut self) {
        let stats = &*self.stats;
        match replay::replay(&mut self.db, &self.emergency) {
            Ok(r) => {
                add(&stats.replayed_rows, r.replayed_rows);
                add(&stats.replay_lost_rows, r.rejected_rows + r.unreadable_lines);
            }
            Err(e) => {
                // Files stay in place and are retried on the next pass.
                add(&stats.replay_failures, 1);
                tracing::warn!(error = %e, "emergency log replay failed");
            }
        }
    }

    fn maintain(&mut self, request: MaintenanceRequest) {
        self.replay_emergency_log();
        let stats = &*self.stats;
        let result = match maintenance::run(&mut self.db, &request.policy, request.now) {
            Ok(report) => {
                add(&stats.maintenance_runs, 1);
                add(&stats.aggregated_rows, report.aggregated_rows);
                add(&stats.pruned_rows, report.pruned_rows + report.budget.deleted_rows);
                tracing::debug!(
                    aggregated = report.aggregated_rows,
                    pruned = report.pruned_rows,
                    budget_deleted = report.budget.deleted_rows,
                    size = report.budget.size_after_bytes,
                    over_budget = report.budget.over_budget,
                    "maintenance finished"
                );
                Ok(report)
            }
            Err(e) => {
                add(&stats.maintenance_failures, 1);
                tracing::warn!(error = %e, "maintenance failed");
                Err(e.to_string())
            }
        };
        // The requester may have dropped the receiver.
        let _ = request.reply.try_send(result);
    }

    fn commit(&mut self, records: &mut Vec<Record>) {
        if records.is_empty() {
            return;
        }
        let stats = &*self.stats;
        match write_all(&mut self.db.conn, records) {
            Ok(()) => {
                add(&stats.committed_rows, records.len() as u64);
                add(&stats.batches, 1);
            }
            Err(batch_error) => {
                tracing::warn!(error = %batch_error, rows = records.len(), "batch failed; retrying row by row");
                match write_each(&mut self.db.conn, records) {
                    Ok(results) => {
                        add(&stats.batches, 1);
                        for (record, ok) in records.iter().zip(results) {
                            if ok {
                                add(&stats.committed_rows, 1);
                            } else {
                                add(&stats.rejected_rows, 1);
                                if record.is_critical() {
                                    preserve(&self.emergency, stats, record);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::error!(error = %e, rows = records.len(), "database write failed");
                        for record in records.iter() {
                            if record.is_critical() {
                                preserve(&self.emergency, stats, record);
                            } else {
                                add(&stats.failed_rows, 1);
                            }
                        }
                    }
                }
            }
        }
        records.clear();
    }
}

/// Adds a command to the batch. Returns true if the batch must be
/// committed now.
fn accept(
    cmd: Command,
    records: &mut Vec<Record>,
    acks: &mut Vec<SyncSender<()>>,
    maintenance: &mut Vec<MaintenanceRequest>,
    jobs: &mut Vec<Job>,
) -> bool {
    match cmd {
        Command::Write(record) => {
            let critical = record.is_critical();
            records.push(record);
            critical
        }
        Command::Flush(ack) => {
            acks.push(ack);
            true
        }
        Command::Maintain(request) => {
            maintenance.push(request);
            true
        }
        Command::Job(job) => {
            jobs.push(job);
            true
        }
    }
}

fn write_all(conn: &mut Connection, records: &[Record]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for record in records {
        record.apply(&tx)?;
    }
    tx.commit()
}

/// Writes each record inside its own savepoint. Returns per-record success.
fn write_each(conn: &mut Connection, records: &[Record]) -> rusqlite::Result<Vec<bool>> {
    let mut tx = conn.transaction()?;
    let mut results = Vec::with_capacity(records.len());
    for record in records {
        let sp = tx.savepoint()?;
        match record.apply(&sp) {
            Ok(()) => {
                sp.commit()?;
                results.push(true);
            }
            Err(e) => {
                // Dropping the savepoint rolls this record back.
                tracing::warn!(error = %e, kind = record.kind(), "record rejected");
                results.push(false);
            }
        }
    }
    tx.commit()?;
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::{HeartbeatRow, LogLevel, LogRow, MemoryRow};
    use std::path::{Path, PathBuf};

    const SLOW: Duration = Duration::from_secs(60);
    const WAIT: Duration = Duration::from_secs(10);

    struct Fixture {
        _dir: tempfile::TempDir,
        db_path: PathBuf,
        emergency: Arc<EmergencyLog>,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.db");
        let mut db = Database::open_writer(&db_path).unwrap();
        db.migrate().unwrap();
        db.connection()
            .execute(
                "INSERT INTO service_sessions (id, session_uid, app_version, started_utc_ms)
                 VALUES (1, 's1', 'test', 0)",
                [],
            )
            .unwrap();
        let emergency = Arc::new(EmergencyLog::new(dir.path().join("emergency.log"), 65_536));
        Fixture {
            _dir: dir,
            db_path,
            emergency,
        }
    }

    fn start(f: &Fixture, batch_max_rows: usize, delay: Duration) -> (WriterHandle, WriterThread) {
        let db = Database::open_writer(&f.db_path).unwrap();
        let config = WriterConfig {
            queue_capacity: 1024,
            batch_max_rows,
            batch_max_delay: delay,
        };
        spawn_writer(db, config, Arc::clone(&f.emergency)).unwrap()
    }

    fn count(path: &Path, table: &str) -> i64 {
        let db = Database::open_read_only(path).unwrap();
        db.connection()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn wait_until(mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        done()
    }

    fn mem(i: i64) -> Record {
        Record::Memory(MemoryRow {
            service_session_id: Some(1),
            ts: UtcMillis(i),
            mono_ms: Some(i),
            total_bytes: Some(32 << 30),
            available_bytes: Some(16 << 30),
            load_pct: Some(50.0),
            commit_used_bytes: None,
            commit_limit_bytes: None,
        })
    }

    fn heartbeat(session: i64, ts: i64) -> Record {
        Record::Heartbeat(HeartbeatRow {
            service_session_id: session,
            ts: UtcMillis(ts),
            mono_ms: Some(ts),
        })
    }

    #[test]
    fn routine_rows_wait_for_the_batch_then_flush_commits_them() {
        let f = fixture();
        let (h, t) = start(&f, 100, SLOW);
        for i in 0..3 {
            assert_eq!(h.submit(mem(i)), SubmitOutcome::Queued);
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(count(&f.db_path, "memory_metrics"), 0, "routine rows must be batched");
        assert!(h.flush(WAIT));
        assert_eq!(count(&f.db_path, "memory_metrics"), 3);
        let s = h.stats();
        assert_eq!((s.committed_rows, s.batches), (3, 1));
        drop(h);
        assert!(t.join());
    }

    #[test]
    fn critical_record_commits_without_waiting() {
        let f = fixture();
        let (h, t) = start(&f, 100, SLOW);
        assert_eq!(h.submit(heartbeat(1, 12_345)), SubmitOutcome::Queued);
        let committed = wait_until(|| {
            let db = Database::open_read_only(&f.db_path).unwrap();
            let v: Option<i64> = db
                .connection()
                .query_row("SELECT last_heartbeat_utc_ms FROM service_sessions WHERE id = 1", [], |r| r.get(0))
                .unwrap();
            v == Some(12_345)
        });
        assert!(committed, "heartbeat should be committed immediately");
        drop(h);
        assert!(t.join());
    }

    #[test]
    fn full_batch_commits_without_waiting() {
        let f = fixture();
        let (h, t) = start(&f, 4, SLOW);
        for i in 0..4 {
            h.submit(mem(i));
        }
        assert!(wait_until(|| count(&f.db_path, "memory_metrics") == 4));
        drop(h);
        assert!(t.join());
    }

    #[test]
    fn rejected_record_does_not_discard_the_batch() {
        let f = fixture();
        let (h, t) = start(&f, 100, SLOW);
        h.submit(mem(1));
        h.submit(mem(2));
        h.submit(heartbeat(999, 5)); // unknown session: rejected, critical
        h.submit(mem(3));
        assert!(h.flush(WAIT));
        assert_eq!(count(&f.db_path, "memory_metrics"), 3);
        let s = h.stats();
        assert_eq!(s.committed_rows, 3);
        assert_eq!(s.rejected_rows, 1);
        assert_eq!(s.emergency_rows, 1);
        let text = std::fs::read_to_string(f.emergency.path()).unwrap();
        let saved: Vec<Record> = text.lines().filter_map(Record::parse_emergency_line).collect();
        assert_eq!(saved, [heartbeat(999, 5)]);
        drop(h);
        assert!(t.join());
    }

    #[test]
    fn error_log_rows_are_critical_and_stored() {
        let f = fixture();
        let (h, t) = start(&f, 100, SLOW);
        h.submit(Record::Log(LogRow {
            ts: UtcMillis(1),
            level: LogLevel::Error,
            target: "test".into(),
            message: "disk unavailable".into(),
            fields_json: None,
            service_session_id: Some(1),
        }));
        assert!(wait_until(|| count(&f.db_path, "application_logs") == 1));
        drop(h);
        assert!(t.join());
    }

    #[test]
    fn dropping_handles_drains_the_queue() {
        let f = fixture();
        let (h, t) = start(&f, 100, SLOW);
        for i in 0..5 {
            h.submit(mem(i));
        }
        let h2 = h.clone();
        drop(h);
        drop(h2);
        assert!(t.join());
        assert_eq!(count(&f.db_path, "memory_metrics"), 5);
    }

    #[test]
    fn read_only_database_is_refused() {
        let f = fixture();
        let db = Database::open_read_only(&f.db_path).unwrap();
        let config = WriterConfig::from_storage(&StorageConfig::default());
        assert!(matches!(
            spawn_writer(db, config, Arc::clone(&f.emergency)),
            Err(StorageError::ReadOnly)
        ));
    }

    #[test]
    fn full_queue_drops_routine_and_preserves_critical() {
        let f = fixture();
        // A handle whose queue is never drained.
        let (tx, _rx, queue) = bounded(1);
        let h = WriterHandle {
            tx,
            emergency: Arc::clone(&f.emergency),
            stats: Arc::new(WriterStats::default()),
        };
        assert_eq!(h.submit(mem(1)), SubmitOutcome::Queued);
        assert_eq!(h.submit(mem(2)), SubmitOutcome::Dropped);
        assert_eq!(h.submit(heartbeat(1, 7)), SubmitOutcome::SavedToEmergencyLog);
        assert_eq!(queue.dropped(), 2);
        assert_eq!(h.stats().emergency_rows, 1);
        let text = std::fs::read_to_string(f.emergency.path()).unwrap();
        let saved: Vec<Record> = text.lines().filter_map(Record::parse_emergency_line).collect();
        assert_eq!(saved, [heartbeat(1, 7)]);
    }

    #[test]
    fn maintenance_runs_on_the_writer_after_pending_rows() {
        let f = fixture();
        let (h, t) = start(&f, 100, SLOW);
        // Two minutes of 5 s memory samples, still in the pending batch.
        let t0: i64 = 1_699_999_200_000;
        for i in 0..24 {
            h.submit(mem(t0 + i * 5_000));
        }
        let policy = MaintenancePolicy::from_config(&crashlens_core::config::Config::default());
        let reply = h
            .request_maintenance(policy, UtcMillis(t0 + 10 * 60_000))
            .expect("queued");
        let report = reply.recv_timeout(WAIT).expect("reply").expect("maintenance ok");
        // The pending rows were committed first, then rolled up into 2 minutes.
        assert_eq!(report.aggregated_rows, 2);
        let s = h.stats();
        assert_eq!((s.maintenance_runs, s.aggregated_rows), (1, 2));
        let db = Database::open_read_only(&f.db_path).unwrap();
        let n: i64 = db
            .connection()
            .query_row("SELECT COUNT(*) FROM memory_metrics WHERE resolution_s = 60", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
        drop(db);
        drop(h);
        assert!(t.join());
    }

    #[test]
    fn writer_start_replays_the_emergency_log() {
        let f = fixture();
        // Left behind by an earlier run whose database was unavailable.
        f.emergency
            .append(&heartbeat(1, 4_242).to_emergency_line(UtcMillis(1)))
            .unwrap();
        let (h, t) = start(&f, 100, SLOW);
        assert!(h.flush(WAIT), "replay runs before the queue is served");
        assert_eq!(h.stats().replayed_rows, 1);
        let db = Database::open_read_only(&f.db_path).unwrap();
        let hb: i64 = db
            .connection()
            .query_row("SELECT last_heartbeat_utc_ms FROM service_sessions WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hb, 4_242);
        assert_eq!(f.emergency.total_bytes(), 0);
        drop(db);
        drop(h);
        assert!(t.join());
    }

    #[test]
    fn config_maps_from_storage_settings() {
        let c = WriterConfig::from_storage(&StorageConfig::default());
        assert_eq!(c.queue_capacity, 4096);
        assert_eq!(c.batch_max_rows, 256);
        assert_eq!(c.batch_max_delay, Duration::from_millis(5000));
    }
}
