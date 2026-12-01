//! Storage measurements for Phase 2 (run in CI on a release build):
//!
//! ```text
//! cargo run --release -p crashlens-storage --example storage_bench [-- --realtime-secs 60]
//! ```
//!
//! 1. Peak writer throughput (rows/s, commits/s) with the default writer
//!    configuration.
//! 2. Critical-commit round trip (heartbeat submit + flush) latency.
//! 3. A real-time run at the default sampling rates: rows/s and commits/s
//!    (each WAL commit with `synchronous=FULL` is one fsync of the WAL;
//!    checkpoints add more).
//! 4. Database growth from a synthetic 24 h load at default rates, then
//!    after aggregation, after raw expiry and after minute expiry.
//!
//! Everything runs in a temporary directory. Output is Markdown.
//!
//! Load model (default config, one GPU, two disks, top-10 processes, one
//! ACPI thermal zone): every 5 s one `system`, `cpu` and `memory` row;
//! every 10 s one `gpu` and one `sensor` row; every 15 s two `disk` rows;
//! every 30 s ten `process` rows and one heartbeat. That is 1.27 rows/s or
//! 109 440 rows per day. Windows events and logs depend on the machine and
//! are not included.

use crashlens_core::config::Config;
use crashlens_core::time::UtcMillis;
use crashlens_storage::records::{HeartbeatRow, MemoryRow};
use crashlens_storage::{
    maintenance, spawn_writer, Database, EmergencyLog, MaintenancePolicy, Record, SubmitOutcome,
    WriterConfig, WriterHandle,
};
use rusqlite::{params, Connection};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PEAK_ROWS: i64 = 100_000;
const HEARTBEATS: usize = 200;
const DEFAULT_REALTIME_SECS: u64 = 60;
const DAY_MS: i64 = 86_400_000;
/// 2026-01-01T00:00:00Z, aligned to 15 minutes.
const T0: i64 = 1_767_225_600_000;
const WAIT: Duration = Duration::from_secs(30);

type BenchResult<T> = Result<T, Box<dyn std::error::Error>>;

fn main() -> BenchResult<()> {
    let realtime_secs = parse_realtime_secs()?;
    let config = Config::default();

    println!("## Storage measurements (Phase 2)\n");
    if cfg!(debug_assertions) {
        println!("> **Warning:** debug build. Use `--release` for recorded results.\n");
    }
    println!(
        "Defaults: batch_max_rows {}, batch_max_delay_ms {}, queue_capacity {}.\n",
        config.storage.batch_max_rows,
        config.storage.batch_max_delay_ms,
        config.storage.queue_capacity
    );

    peak_throughput(&config)?;
    critical_latency(&config)?;
    realtime_default_rates(&config, realtime_secs)?;
    synthetic_day(&config)?;
    Ok(())
}

fn parse_realtime_secs() -> BenchResult<u64> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => Ok(DEFAULT_REALTIME_SECS),
        [flag, value] if flag == "--realtime-secs" => Ok(value.parse()?),
        _ => Err("usage: storage_bench [--realtime-secs N]".into()),
    }
}

struct Writer {
    _dir: tempfile::TempDir,
    handle: WriterHandle,
    thread: crashlens_storage::WriterThread,
}

/// A migrated database with service session 1 and a running writer.
fn start_writer(config: &Config) -> BenchResult<Writer> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("bench.db");
    let mut db = Database::open_writer(&path)?;
    db.migrate()?;
    insert_session(db.connection())?;
    let emergency = Arc::new(EmergencyLog::new(
        dir.path().join("emergency.log"),
        u64::from(config.storage.emergency_log_max_kb) * 1024,
    ));
    let (handle, thread) = spawn_writer(db, WriterConfig::from_storage(&config.storage), emergency)?;
    Ok(Writer {
        _dir: dir,
        handle,
        thread,
    })
}

fn insert_session(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO service_sessions (id, session_uid, app_version, started_utc_ms)
         VALUES (1, 'bench', 'bench', ?1)",
        [T0],
    )
}

fn memory_row(ts: i64) -> Record {
    Record::Memory(MemoryRow {
        service_session_id: Some(1),
        ts: UtcMillis(ts),
        mono_ms: Some(ts - T0),
        total_bytes: Some(34_359_738_368),
        available_bytes: Some(17_179_869_184 + (ts % 1_000_003) * 4096),
        load_pct: Some(48.5),
        commit_used_bytes: Some(21_474_836_480),
        commit_limit_bytes: Some(40_802_189_312),
    })
}

fn finish(w: Writer) -> BenchResult<crashlens_storage::WriterStatsSnapshot> {
    if !w.handle.flush(WAIT) {
        return Err("flush timed out".into());
    }
    let stats = w.handle.stats();
    drop(w.handle);
    if !w.thread.join() {
        return Err("writer thread panicked".into());
    }
    Ok(stats)
}

fn peak_throughput(config: &Config) -> BenchResult<()> {
    let w = start_writer(config)?;
    let mut retries: u64 = 0;
    let started = Instant::now();
    for i in 0..PEAK_ROWS {
        let record = memory_row(T0 + i);
        // Retry when the queue is full: this measures the writer, not drops.
        while w.handle.submit(record.clone()) == SubmitOutcome::Dropped {
            retries += 1;
            std::thread::sleep(Duration::from_micros(200));
        }
    }
    let stats = finish(w)?;
    let secs = started.elapsed().as_secs_f64();
    println!("### 1. Peak writer throughput\n");
    println!("| Rows | Seconds | Rows/s | Commits | Commits/s | Queue-full retries |");
    println!("|---|---|---|---|---|---|");
    println!(
        "| {} | {:.2} | {:.0} | {} | {:.1} | {} |\n",
        stats.committed_rows,
        secs,
        stats.committed_rows as f64 / secs,
        stats.batches,
        stats.batches as f64 / secs,
        retries
    );
    Ok(())
}

fn critical_latency(config: &Config) -> BenchResult<()> {
    let w = start_writer(config)?;
    let mut samples = Vec::with_capacity(HEARTBEATS);
    for i in 0..HEARTBEATS {
        let ts = T0 + i as i64 * 1000;
        let heartbeat = Record::Heartbeat(HeartbeatRow {
            service_session_id: 1,
            ts: UtcMillis(ts),
            mono_ms: Some(ts - T0),
        });
        let started = Instant::now();
        if w.handle.submit(heartbeat) != SubmitOutcome::Queued || !w.handle.flush(WAIT) {
            return Err("heartbeat was not committed".into());
        }
        samples.push(started.elapsed());
    }
    let stats = finish(w)?;
    samples.sort();
    let pct = |p: usize| samples[(samples.len() - 1) * p / 100].as_secs_f64() * 1000.0;
    println!("### 2. Critical commit round trip (heartbeat submit + flush)\n");
    println!("| Heartbeats | Median ms | p95 ms | Max ms | Commits |");
    println!("|---|---|---|---|---|");
    println!(
        "| {} | {:.2} | {:.2} | {:.2} | {} |\n",
        samples.len(),
        pct(50),
        pct(95),
        pct(100),
        stats.batches
    );
    Ok(())
}

/// Rows due at second `t` of the default load (heartbeat separate).
fn rows_due(t: u64) -> u64 {
    let mut n = 0;
    if t % 5 == 0 {
        n += 3; // system, cpu, memory
    }
    if t % 10 == 0 {
        n += 2; // gpu, sensor
    }
    if t % 15 == 0 {
        n += 2; // two disks
    }
    if t % 30 == 0 {
        n += 10; // top-10 processes
    }
    n
}

fn realtime_default_rates(config: &Config, secs: u64) -> BenchResult<()> {
    let w = start_writer(config)?;
    let started = Instant::now();
    let mut heartbeats = 0;
    for t in 0..secs {
        // Sleep until second `t` (no busy waiting).
        let due = started + Duration::from_secs(t);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        let now = UtcMillis::now().as_i64();
        // Memory rows stand in for every metric table here; the commit
        // pattern depends on the row count and timing, not the table.
        for _ in 0..rows_due(t) {
            if w.handle.submit(memory_row(now)) != SubmitOutcome::Queued {
                return Err("row dropped at default rates".into());
            }
        }
        if t % 30 == 0 {
            let heartbeat = Record::Heartbeat(HeartbeatRow {
                service_session_id: 1,
                ts: UtcMillis(now),
                mono_ms: None,
            });
            if w.handle.submit(heartbeat) != SubmitOutcome::Queued {
                return Err("heartbeat dropped".into());
            }
            heartbeats += 1;
        }
    }
    // Let the last batch reach its deadline instead of flushing early.
    std::thread::sleep(Duration::from_millis(
        u64::from(config.storage.batch_max_delay_ms) + 500,
    ));
    let elapsed = started.elapsed().as_secs_f64();
    let stats = finish(w)?;
    println!("### 3. Default sampling rates, real time\n");
    println!("| Seconds | Rows | Heartbeats | Rows/s | Commits | Commits/s | Commits/day (extrapolated) |");
    println!("|---|---|---|---|---|---|---|");
    println!(
        "| {:.0} | {} | {} | {:.2} | {} | {:.3} | {:.0} |\n",
        elapsed,
        stats.committed_rows,
        heartbeats,
        stats.committed_rows as f64 / elapsed,
        stats.batches,
        stats.batches as f64 / elapsed,
        stats.batches as f64 / elapsed * 86_400.0
    );
    Ok(())
}

/// Live bytes as counted by the budget (DB pages in use; WAL truncated).
fn live_bytes(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    let pragma = |name: &str| conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0));
    Ok((pragma("page_count")? - pragma("freelist_count")?) * pragma("page_size")?)
}

fn count_rows(conn: &Connection, resolution: i64) -> rusqlite::Result<i64> {
    let mut total = 0;
    for table in [
        "system_metrics",
        "cpu_metrics",
        "gpu_metrics",
        "memory_metrics",
        "disk_metrics",
        "process_metrics",
        "sensor_readings",
    ] {
        let n: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE resolution_s = ?1"),
            [resolution],
            |r| r.get(0),
        )?;
        total += n;
    }
    Ok(total)
}

/// Inserts 24 h of raw rows at default rates, in hourly transactions.
fn insert_day(conn: &Connection) -> rusqlite::Result<i64> {
    let mut rows = 0;
    for hour in 0..24 {
        let tx = conn.unchecked_transaction()?;
        for s in (hour * 3600)..((hour + 1) * 3600) {
            let ts = T0 + s * 1000;
            let mono = s * 1000;
            let v = (s % 97) as f64; // varying values
            if s % 5 == 0 {
                tx.prepare_cached(
                    "INSERT INTO system_metrics (service_session_id, ts_utc_ms, mono_ms, uptime_ms,
                         process_count, thread_count, handle_count)
                     VALUES (1, ?1, ?2, ?2, ?3, ?4, ?5)",
                )?
                .execute(params![ts, mono, 280 + s % 20, 3900 + s % 300, 140_000 + s % 5000])?;
                tx.prepare_cached(
                    "INSERT INTO cpu_metrics (service_session_id, ts_utc_ms, mono_ms, usage_pct,
                         kernel_pct, frequency_mhz, temp_c, throttled)
                     VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, 0)",
                )?
                .execute(params![ts, mono, 3.0 + v / 10.0, 1.0 + v / 50.0, 3600.0 + v, 45.0 + v / 10.0])?;
                tx.prepare_cached(
                    "INSERT INTO memory_metrics (service_session_id, ts_utc_ms, mono_ms, total_bytes,
                         available_bytes, load_pct, commit_used_bytes, commit_limit_bytes)
                     VALUES (1, ?1, ?2, 34359738368, ?3, ?4, ?5, 40802189312)",
                )?
                .execute(params![
                    ts,
                    mono,
                    17_179_869_184 + s * 4096,
                    48.0 + v / 10.0,
                    21_474_836_480 + s * 4096
                ])?;
                rows += 3;
            }
            if s % 10 == 0 {
                tx.prepare_cached(
                    "INSERT INTO gpu_metrics (service_session_id, ts_utc_ms, mono_ms, gpu_index,
                         usage_pct, temp_c, vram_used_bytes, vram_total_bytes, power_w, core_clock_mhz)
                     VALUES (1, ?1, ?2, 0, ?3, ?4, ?5, 12884901888, ?6, ?7)",
                )?
                .execute(params![
                    ts,
                    mono,
                    2.0 + v / 5.0,
                    40.0 + v / 10.0,
                    1_073_741_824 + s * 1024,
                    20.0 + v / 4.0,
                    1500.0 + v
                ])?;
                tx.prepare_cached(
                    "INSERT INTO sensor_readings (service_session_id, ts_utc_ms, provider, sensor_key,
                         kind, value, unit)
                     VALUES (1, ?1, 'acpi_thermal_zone', 'TZ00', 'temperature', ?2, 'C')",
                )?
                .execute(params![ts, 40.0 + v / 10.0])?;
                rows += 2;
            }
            if s % 15 == 0 {
                for disk in ["PhysicalDrive0", "PhysicalDrive1"] {
                    tx.prepare_cached(
                        "INSERT INTO disk_metrics (service_session_id, ts_utc_ms, mono_ms, disk_key,
                             busy_pct, read_bytes_per_s, write_bytes_per_s, avg_latency_ms,
                             queue_length, temp_c, free_bytes)
                         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    )?
                    .execute(params![
                        ts,
                        mono,
                        disk,
                        v / 2.0,
                        v * 10_000.0,
                        v * 20_000.0,
                        0.5 + v / 100.0,
                        v / 100.0,
                        35.0 + v / 10.0,
                        512_000_000_000_i64 - s * 1000
                    ])?;
                    rows += 1;
                }
            }
            if s % 30 == 0 {
                for rank in 1..=10_i64 {
                    tx.prepare_cached(
                        "INSERT INTO process_metrics (service_session_id, ts_utc_ms, rank, pid,
                             image_name, cpu_pct, working_set_bytes, private_bytes, handle_count,
                             io_bytes_per_s)
                         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    )?
                    .execute(params![
                        ts,
                        rank,
                        1000 + rank * 4,
                        format!("example_process_{rank:02}.exe"),
                        v / rank as f64,
                        200_000_000 / rank,
                        150_000_000 / rank,
                        500 + rank * 10,
                        v * 1000.0
                    ])?;
                    rows += 1;
                }
            }
        }
        tx.commit()?;
    }
    Ok(rows)
}

struct Stage {
    label: &'static str,
    raw_rows: i64,
    aggregate_rows: i64,
    /// Live bytes above the empty database.
    live_bytes: i64,
    secs: f64,
}

/// Runs one maintenance pass at `now` and measures the result.
fn run_stage(
    db: &mut Database,
    policy: &MaintenancePolicy,
    empty: i64,
    label: &'static str,
    now: i64,
) -> BenchResult<Stage> {
    let started = Instant::now();
    maintenance::run(db, policy, UtcMillis(now))?;
    let secs = started.elapsed().as_secs_f64();
    let c = db.connection();
    Ok(Stage {
        label,
        raw_rows: count_rows(c, 0)?,
        aggregate_rows: count_rows(c, 60)? + count_rows(c, 900)?,
        live_bytes: live_bytes(c)? - empty,
        secs,
    })
}

fn synthetic_day(config: &Config) -> BenchResult<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Database::open_writer(&dir.path().join("day.db"))?;
    db.migrate()?;
    insert_session(db.connection())?;
    let empty = live_bytes(db.connection())?;

    let started = Instant::now();
    let raw_rows = insert_day(db.connection())?;
    let insert_secs = started.elapsed().as_secs_f64();
    let raw_bytes = live_bytes(db.connection())? - empty;

    let policy = MaintenancePolicy::from_config(config);
    let mut run = |label: &'static str, now: i64| run_stage(&mut db, &policy, empty, label, now);
    let stages = [
        run("after aggregation (now = day end + 10 min)", T0 + DAY_MS + 600_000)?,
        run("after raw expiry (now = +3 days)", T0 + 3 * DAY_MS)?,
        run("after minute expiry (now = +16 days)", T0 + 16 * DAY_MS)?,
    ];

    println!("### 4. Synthetic 24 h load at default rates\n");
    println!(
        "Raw insert: {raw_rows} rows in {insert_secs:.2} s (direct SQL, hourly transactions), \
         {raw_bytes} live bytes = {:.1} bytes/row.\n",
        raw_bytes as f64 / raw_rows as f64
    );
    println!("| Stage | Raw rows | Aggregate rows | Live bytes (above empty DB) | Maintenance s |");
    println!("|---|---|---|---|---|");
    println!("| raw day | {raw_rows} | 0 | {raw_bytes} | — |");
    for s in &stages {
        println!(
            "| {} | {} | {} | {} | {:.2} |",
            s.label, s.raw_rows, s.aggregate_rows, s.live_bytes, s.secs
        );
    }

    // Steady state with default retention: 2 days raw (48 h), 14 days of
    // 1-minute and 180 days of 15-minute aggregates.
    let raw_day = raw_bytes;
    let minute_and_quarter_day = stages[1].live_bytes;
    let quarter_day = stages[2].live_bytes;
    let minute_day = minute_and_quarter_day - quarter_day;
    let raw_days = f64::from(config.storage.raw_retention_hours) / 24.0;
    let steady = raw_days * raw_day as f64
        + f64::from(config.storage.minute_retention_days) * minute_day as f64
        + f64::from(config.storage.quarter_hour_retention_days) * quarter_day as f64;
    println!(
        "\nPer day: raw {raw_day} B, 1-minute {minute_day} B, 15-minute {quarter_day} B. \
         Estimated steady state with default retention: {:.1} MiB \
         (budget {} MiB; metrics only, no events or logs).\n",
        steady / 1_048_576.0,
        config.storage.budget_mb
    );
    Ok(())
}
