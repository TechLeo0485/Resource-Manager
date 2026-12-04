//! Row types for metrics, sessions, dumps and self-monitoring (Phases 4–8),
//! and the SQL that writes them. [`crate::Record`] wraps them for the
//! writer thread.
//!
//! An unavailable value is `None` and is stored as `NULL`; nothing here
//! substitutes zeros.

use crashlens_core::time::UtcMillis;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

/// Why a service session ended (`service_sessions.stop_reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Requested,
    SystemShutdown,
    Error,
    Unknown,
}

impl StopReason {
    /// Matches the CHECK constraint on `service_sessions.stop_reason`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::SystemShutdown => "system_shutdown",
            Self::Error => "error",
            Self::Unknown => "unknown",
        }
    }
}

/// The service stopped normally: the clean-stop marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStopRow {
    pub service_session_id: i64,
    pub ts: UtcMillis,
    pub reason: StopReason,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CpuRow {
    pub service_session_id: Option<i64>,
    pub ts: UtcMillis,
    pub mono_ms: Option<i64>,
    pub usage_pct: Option<f64>,
    pub kernel_pct: Option<f64>,
    pub frequency_mhz: Option<f64>,
    pub temp_c: Option<f64>,
    pub throttled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuRow {
    pub service_session_id: Option<i64>,
    pub ts: UtcMillis,
    pub mono_ms: Option<i64>,
    pub gpu_index: i64,
    pub usage_pct: Option<f64>,
    pub temp_c: Option<f64>,
    pub vram_used_bytes: Option<i64>,
    pub vram_total_bytes: Option<i64>,
    pub power_w: Option<f64>,
    pub core_clock_mhz: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskRow {
    pub service_session_id: Option<i64>,
    pub ts: UtcMillis,
    pub mono_ms: Option<i64>,
    /// Physical disk instance name, e.g. `0 C:`.
    pub disk_key: String,
    pub busy_pct: Option<f64>,
    pub read_bytes_per_s: Option<f64>,
    pub write_bytes_per_s: Option<f64>,
    pub avg_latency_ms: Option<f64>,
    pub queue_length: Option<f64>,
    pub free_bytes: Option<i64>,
}

/// One entry of a top-N process list. Image name only: no path, no
/// command line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessRow {
    pub rank: i64,
    pub pid: Option<i64>,
    pub image_name: String,
    pub cpu_pct: Option<f64>,
    pub working_set_bytes: Option<i64>,
    pub private_bytes: Option<i64>,
    pub handle_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessListRow {
    pub service_session_id: Option<i64>,
    pub ts: UtcMillis,
    pub processes: Vec<ProcessRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemRow {
    pub service_session_id: Option<i64>,
    pub ts: UtcMillis,
    pub mono_ms: Option<i64>,
    pub uptime_ms: Option<i64>,
    pub process_count: Option<i64>,
    pub thread_count: Option<i64>,
    pub handle_count: Option<i64>,
}

/// Sensor kinds (`sensor_readings.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorKind {
    Temperature,
    Fan,
    Voltage,
    Power,
    Clock,
    Load,
    Health,
    Other,
}

impl SensorKind {
    /// Matches the CHECK constraint on `sensor_readings.kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Temperature => "temperature",
            Self::Fan => "fan",
            Self::Voltage => "voltage",
            Self::Power => "power",
            Self::Clock => "clock",
            Self::Load => "load",
            Self::Health => "health",
            Self::Other => "other",
        }
    }
}

/// One sensor reading. Either `value` or `unavailable_reason` is set
/// (enforced by a CHECK constraint).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensorRow {
    pub service_session_id: Option<i64>,
    pub ts: UtcMillis,
    pub provider: String,
    pub sensor_key: String,
    pub kind: SensorKind,
    pub value: Option<f64>,
    pub unit: Option<String>,
    pub unavailable_reason: Option<String>,
}

/// CrashLens's own resource use (`resource_usage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceUsageRow {
    pub service_session_id: Option<i64>,
    pub ts: UtcMillis,
    pub cpu_pct: Option<f64>,
    pub working_set_bytes: Option<i64>,
    pub private_bytes: Option<i64>,
    pub io_read_bytes: Option<i64>,
    pub io_write_bytes: Option<i64>,
    pub db_file_bytes: Option<i64>,
    pub wal_file_bytes: Option<i64>,
    pub queue_depth: Option<i64>,
    pub queue_capacity: Option<i64>,
    pub dropped_samples_total: Option<i64>,
    pub governor_level: Option<i64>,
}

/// Severity (`system_anomalies.severity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnomalyRow {
    pub service_session_id: Option<i64>,
    pub ts: UtcMillis,
    pub mono_ms: Option<i64>,
    pub kind: String,
    pub severity: Severity,
    pub metric: Option<String>,
    pub observed_value: Option<f64>,
    pub threshold: Option<f64>,
}

pub(crate) fn opt_bool(v: Option<bool>) -> Option<i64> {
    v.map(i64::from)
}

pub(crate) fn apply_service_stop(conn: &Connection, s: &ServiceStopRow) -> rusqlite::Result<()> {
    let changed = conn
        .prepare_cached(
            "UPDATE service_sessions SET stopped_utc_ms = ?1, stop_reason = ?2
             WHERE id = ?3 AND stopped_utc_ms IS NULL",
        )?
        .execute(params![s.ts.as_i64(), s.reason.as_str(), s.service_session_id])?;
    if changed > 1 {
        return Err(rusqlite::Error::StatementChangedRows(changed));
    }
    Ok(())
}

pub(crate) fn apply_cpu(conn: &Connection, r: &CpuRow) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO cpu_metrics (service_session_id, ts_utc_ms, mono_ms, resolution_s,
             usage_pct, kernel_pct, frequency_mhz, temp_c, throttled)
         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        r.service_session_id,
        r.ts.as_i64(),
        r.mono_ms,
        r.usage_pct,
        r.kernel_pct,
        r.frequency_mhz,
        r.temp_c,
        opt_bool(r.throttled),
    ])?;
    Ok(())
}

pub(crate) fn apply_gpu(conn: &Connection, r: &GpuRow) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO gpu_metrics (service_session_id, ts_utc_ms, mono_ms, resolution_s, gpu_index,
             usage_pct, temp_c, vram_used_bytes, vram_total_bytes, power_w, core_clock_mhz)
         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?
    .execute(params![
        r.service_session_id,
        r.ts.as_i64(),
        r.mono_ms,
        r.gpu_index,
        r.usage_pct,
        r.temp_c,
        r.vram_used_bytes,
        r.vram_total_bytes,
        r.power_w,
        r.core_clock_mhz,
    ])?;
    Ok(())
}

pub(crate) fn apply_disk(conn: &Connection, r: &DiskRow) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO disk_metrics (service_session_id, ts_utc_ms, mono_ms, resolution_s, disk_key,
             busy_pct, read_bytes_per_s, write_bytes_per_s, avg_latency_ms, queue_length, free_bytes)
         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?
    .execute(params![
        r.service_session_id,
        r.ts.as_i64(),
        r.mono_ms,
        r.disk_key,
        r.busy_pct,
        r.read_bytes_per_s,
        r.write_bytes_per_s,
        r.avg_latency_ms,
        r.queue_length,
        r.free_bytes,
    ])?;
    Ok(())
}

pub(crate) fn apply_processes(conn: &Connection, r: &ProcessListRow) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO process_metrics (service_session_id, ts_utc_ms, resolution_s, rank, pid,
             image_name, cpu_pct, working_set_bytes, private_bytes, handle_count)
         VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    for p in &r.processes {
        stmt.execute(params![
            r.service_session_id,
            r.ts.as_i64(),
            p.rank,
            p.pid,
            p.image_name,
            p.cpu_pct,
            p.working_set_bytes,
            p.private_bytes,
            p.handle_count,
        ])?;
    }
    Ok(())
}

pub(crate) fn apply_system(conn: &Connection, r: &SystemRow) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO system_metrics (service_session_id, ts_utc_ms, mono_ms, resolution_s,
             uptime_ms, process_count, thread_count, handle_count)
         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![
        r.service_session_id,
        r.ts.as_i64(),
        r.mono_ms,
        r.uptime_ms,
        r.process_count,
        r.thread_count,
        r.handle_count,
    ])?;
    Ok(())
}

pub(crate) fn apply_sensor(conn: &Connection, r: &SensorRow) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO sensor_readings (service_session_id, ts_utc_ms, resolution_s, provider,
             sensor_key, kind, value, unit, unavailable_reason)
         VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        r.service_session_id,
        r.ts.as_i64(),
        r.provider,
        r.sensor_key,
        r.kind.as_str(),
        r.value,
        r.unit,
        r.unavailable_reason,
    ])?;
    Ok(())
}

pub(crate) fn apply_resource_usage(conn: &Connection, r: &ResourceUsageRow) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO resource_usage (service_session_id, ts_utc_ms, cpu_pct, working_set_bytes,
             private_bytes, io_read_bytes, io_write_bytes, db_file_bytes, wal_file_bytes,
             queue_depth, queue_capacity, dropped_samples_total, governor_level)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?
    .execute(params![
        r.service_session_id,
        r.ts.as_i64(),
        r.cpu_pct,
        r.working_set_bytes,
        r.private_bytes,
        r.io_read_bytes,
        r.io_write_bytes,
        r.db_file_bytes,
        r.wal_file_bytes,
        r.queue_depth,
        r.queue_capacity,
        r.dropped_samples_total,
        r.governor_level,
    ])?;
    Ok(())
}

pub(crate) fn apply_anomaly(conn: &Connection, r: &AnomalyRow) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO system_anomalies (service_session_id, detected_utc_ms, mono_ms, kind,
             severity, metric, observed_value, threshold)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        r.service_session_id,
        r.ts.as_i64(),
        r.mono_ms,
        r.kind,
        r.severity.as_str(),
        r.metric,
        r.observed_value,
        r.threshold,
    ])?;
    Ok(())
}
