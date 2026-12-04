//! The monitoring service (Phases 4–9): startup, the scheduler loop and
//! orderly shutdown.
//!
//! Threads:
//! * the database writer (`crashlens_storage::spawn_writer`), the only
//!   thread that writes the database;
//! * the Event Log reader ([`crate::events`]), woken by the Event Log;
//! * the pipe server ([`crate::ipc_server`]), woken by clients;
//! * this scheduler thread, which sleeps on the stop event with a timeout
//!   until the next task is due (a kernel wait, never polling).
//!
//! Samplers never block on storage: they submit records to the bounded
//! writer queue, which counts what it drops.

use crate::detect;
use crate::events::{self, ChannelStart, EventStats};
use crate::ipc_server::{self, Shared};
use crashlens_collector::control::{AnomalyDetector, EnhancedPolicy, Governor, Schedule, Task};
use crashlens_collector::samplers::{CpuSampler, DiskSampler, GpuSampler, ProcessSampler, ThermalZoneSampler};
use crashlens_collector::{dumps, inventory};
use crashlens_core::config::Config;
use crashlens_core::ids::ServiceSessionId;
use crashlens_core::paths;
use crashlens_core::time::UtcMillis;
use crashlens_platform_windows::eventlog::{wait_any, Wake};
use crashlens_platform_windows::service::{StopKind, StopSignal};
use crashlens_platform_windows::{nvme, system};
use crashlens_storage::records::{HeartbeatRow, LogLevel, MemoryRow};
use crashlens_storage::rows::{
    AnomalyRow, CpuRow, DiskRow, GpuRow, ProcessListRow, ProcessRow, ResourceUsageRow, SensorKind,
    SensorRow, ServiceStopRow, Severity, StopReason, SystemRow,
};
use crashlens_storage::sessions::{self, DriverEntry, HardwareComponent};
use crashlens_storage::{
    event_bookmark, spawn_writer, Database, DatabaseLogLayer, EmergencyLog, MaintenancePolicy, Record,
    WriterConfig, WriterHandle,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Delay before the first crash detection, so the Event Log reader can
/// import the events written since the last run first.
const FIRST_DETECTION_DELAY: Duration = Duration::from_secs(120);
const DETECTION_INTERVAL: Duration = Duration::from_secs(600);
/// New incidents wait this long before automatic analysis, so events
/// written late in the reporting boot are included.
const ANALYSIS_SETTLE_MS: i64 = 10 * 60_000;
const ANALYSES_PER_PASS: i64 = 20;

const CPU_TEMPERATURE_UNAVAILABLE: &str = "No CPU package temperature source: Windows offers none without a \
     kernel driver or an external sensor application, and CrashLens installs neither (decision D8)";

fn secs(s: u32) -> Duration {
    Duration::from_secs(u64::from(s.max(1)))
}

fn to_i64(v: u64) -> Option<i64> {
    i64::try_from(v).ok()
}

/// Largest value, or `None` if there is none.
fn max_of(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.reduce(f64::max)
}

fn log_level(level: &str) -> LogLevel {
    match level {
        "error" => LogLevel::Error,
        "warn" => LogLevel::Warn,
        "debug" => LogLevel::Debug,
        "trace" => LogLevel::Trace,
        _ => LogLevel::Info,
    }
}

fn component(name: &str) -> Option<HardwareComponent> {
    Some(match name {
        "cpu" => HardwareComponent::Cpu,
        "gpu" => HardwareComponent::Gpu,
        "memory" => HardwareComponent::Memory,
        "motherboard" => HardwareComponent::Motherboard,
        "bios" => HardwareComponent::Bios,
        "storage" => HardwareComponent::Storage,
        "os" => HardwareComponent::Os,
        "sensor_provider" => HardwareComponent::SensorProvider,
        _ => return None,
    })
}

/// Installs the global log subscriber: stderr plus `application_logs`.
fn init_logging(config: &Config, writer: &WriterHandle, session_id: i64) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&config.logging.level));
    let db_layer = DatabaseLogLayer::new(writer.clone(), log_level(&config.logging.level));
    db_layer.session().set(session_id);
    let subscriber = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(db_layer);
    if tracing::subscriber::set_global_default(subscriber).is_err() {
        eprintln!("warning: a log subscriber was already installed; database logging is off");
    }
}

/// What startup established.
struct Started {
    db: Database,
    session_id: i64,
    boot_session_id: i64,
    schema_version: i64,
    bookmarks: Vec<ChannelStart>,
}

fn startup(data_dir: &Path, gpu: &GpuSampler, thermal_reason: Option<String>) -> Result<Started, String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
    let mut db = Database::open_writer(&paths::database_path(data_dir)).map_err(|e| e.to_string())?;
    db.migrate().map_err(|e| e.to_string())?;
    let schema_version = db.schema_version().map_err(|e| e.to_string())?;

    let now = UtcMillis::now();
    let uptime = crashlens_platform_windows::uptime_ms().into_value();
    let mono = uptime.and_then(to_i64);
    let boot_time = UtcMillis(now.0 - mono.unwrap_or(0));
    let boot_counter = system::boot_counter().into_value().and_then(to_i64);
    let os = system::os_description().into_value();
    let conn = db.connection();
    let boot_session_id = sessions::upsert_boot_session(conn, boot_counter, boot_time, now, os.as_deref())
        .map_err(|e| format!("cannot record the boot session: {e}"))?;
    let uid = ServiceSessionId::new().to_string();
    let session_id = sessions::start_service_session(conn, &uid, boot_session_id, crashlens_core::VERSION, now, mono)
        .map_err(|e| format!("cannot record the service session: {e}"))?;

    // Inventory: registry values only; unchanged items are not stored again.
    let mut items = inventory::hardware();
    items.push(inventory::provider_item("nvidia_nvml", gpu.has_nvml(), gpu.nvml_unavailable_reason().map(str::to_owned)));
    items.push(inventory::provider_item("acpi_thermal_zone", thermal_reason.is_none(), thermal_reason));
    items.push(inventory::provider_item("cpu_package_temperature", false, Some(CPU_TEMPERATURE_UNAVAILABLE.to_owned())));
    for item in &items {
        let Some(c) = component(item.component) else { continue };
        if let Err(e) = sessions::store_hardware_item(conn, c, &item.name, &item.properties.to_string(), Some(boot_session_id), now) {
            eprintln!("warning: inventory item not stored: {e}");
        }
    }

    let bookmarks = crashlens_core::events::channels()
        .into_iter()
        .map(|channel| ChannelStart {
            channel,
            bookmark: event_bookmark(conn, channel).ok().flatten().map(|b| b.bookmark_xml),
        })
        .collect();
    Ok(Started { db, session_id, boot_session_id, schema_version, bookmarks })
}

/// The scheduler's samplers and state.
struct Monitor {
    config: Config,
    writer: WriterHandle,
    shared: Arc<Shared>,
    session: i64,
    db_path: PathBuf,
    cpu: CpuSampler,
    disk: DiskSampler,
    gpu: GpuSampler,
    thermal: ThermalZoneSampler,
    procs: ProcessSampler,
    anomalies: AnomalyDetector,
    enhanced: EnhancedPolicy,
    governor: Governor,
    /// Last self-usage reading for CPU % (CPU time, when).
    last_self: Option<(u64, Instant)>,
    /// Unavailable reasons already recorded, so they are stored once per
    /// change rather than at every sample.
    unavailable: HashMap<String, String>,
    last_cpu_pct: Option<f64>,
}

impl Monitor {
    fn submit(&self, record: Record) {
        // A dropped routine record is counted by the queue.
        let _ = self.writer.submit(record);
    }

    fn mono() -> Option<i64> {
        crashlens_platform_windows::uptime_ms().into_value().and_then(to_i64)
    }

    fn sensor_unavailable(&mut self, provider: &str, key: &str, kind: SensorKind, reason: String, now: UtcMillis) {
        let id = format!("{provider}/{key}");
        if self.unavailable.get(&id) == Some(&reason) {
            return;
        }
        self.unavailable.insert(id, reason.clone());
        self.submit(Record::Sensor(SensorRow {
            service_session_id: Some(self.session),
            ts: now,
            provider: provider.to_owned(),
            sensor_key: key.to_owned(),
            kind,
            value: None,
            unit: None,
            unavailable_reason: Some(reason),
        }));
    }

    fn sensor(&mut self, provider: &str, key: &str, kind: SensorKind, value: f64, unit: &str, now: UtcMillis) {
        self.unavailable.remove(&format!("{provider}/{key}"));
        self.submit(Record::Sensor(SensorRow {
            service_session_id: Some(self.session),
            ts: now,
            provider: provider.to_owned(),
            sensor_key: key.to_owned(),
            kind,
            value: Some(value),
            unit: Some(unit.to_owned()),
            unavailable_reason: None,
        }));
    }

    fn observe(&mut self, schedule: &mut Schedule, metric: &str, value: f64, now: UtcMillis) {
        let Some(a) = self.anomalies.observe(metric, value) else { return };
        tracing::info!(kind = a.kind, metric = a.metric, value = a.value, threshold = a.threshold, "anomaly detected");
        self.submit(Record::Anomaly(AnomalyRow {
            service_session_id: Some(self.session),
            ts: now,
            mono_ms: Self::mono(),
            kind: a.kind.to_owned(),
            severity: if a.critical { Severity::Critical } else { Severity::Warning },
            metric: Some(a.metric.to_owned()),
            observed_value: Some(a.value),
            threshold: Some(a.threshold),
        }));
        let t = Instant::now();
        if let Some(until) = self.enhanced.trigger(t) {
            schedule.start_enhanced(self.enhanced.every, until, t);
            tracing::info!("enhanced sampling started");
        }
    }

    fn update_latest(&self, f: impl FnOnce(&mut crashlens_ipc::LatestMetrics)) {
        if let Ok(mut m) = self.shared.latest.lock() {
            m.sampled_utc_ms = Some(UtcMillis::now().as_i64());
            f(&mut m);
        }
    }

    fn run_task(&mut self, task: Task, schedule: &mut Schedule) {
        let now = UtcMillis::now();
        let paused = self.shared.is_paused();
        if paused && task.is_optional() {
            return;
        }
        match task {
            Task::Heartbeat => self.submit(Record::Heartbeat(HeartbeatRow {
                service_session_id: self.session,
                ts: now,
                mono_ms: Self::mono(),
            })),
            Task::Cpu => {
                let s = self.cpu.sample();
                let usage = s.usage_pct.value().copied();
                self.last_cpu_pct = usage;
                self.submit(Record::Cpu(CpuRow {
                    service_session_id: Some(self.session),
                    ts: now,
                    mono_ms: Self::mono(),
                    usage_pct: usage,
                    kernel_pct: s.kernel_pct.value().copied(),
                    frequency_mhz: s.frequency_mhz.value().copied(),
                    // No CPU temperature source (recorded at start).
                    temp_c: None,
                    throttled: None,
                }));
                self.update_latest(|m| m.cpu_usage_pct = usage);
                if let Some(u) = usage {
                    self.observe(schedule, "cpu_usage_pct", u, now);
                }
            }
            Task::Memory => {
                let m = crashlens_platform_windows::memory_status().into_value();
                let commit_pct = m.and_then(|m| {
                    (m.commit_limit_bytes > 0).then(|| m.commit_used_bytes() as f64 / m.commit_limit_bytes as f64 * 100.0)
                });
                let load = m.map(|m| f64::from(m.memory_load_pct));
                self.submit(Record::Memory(MemoryRow {
                    service_session_id: Some(self.session),
                    ts: now,
                    mono_ms: Self::mono(),
                    total_bytes: m.and_then(|m| to_i64(m.total_physical_bytes)),
                    available_bytes: m.and_then(|m| to_i64(m.available_physical_bytes)),
                    load_pct: load,
                    commit_used_bytes: m.and_then(|m| to_i64(m.commit_used_bytes())),
                    commit_limit_bytes: m.and_then(|m| to_i64(m.commit_limit_bytes)),
                }));
                self.update_latest(|l| {
                    l.memory_load_pct = load;
                    l.commit_pct = commit_pct;
                });
                if let Some(c) = commit_pct {
                    self.observe(schedule, "commit_pct", c, now);
                }
                if let Some(l) = load {
                    self.observe(schedule, "memory_load_pct", l, now);
                }
            }
            Task::Disk => {
                let reading = self.disk.sample();
                match reading.into_value() {
                    Some(disks) => {
                        let busiest = max_of(disks.iter().filter_map(|d| d.busy_pct));
                        let slowest = max_of(disks.iter().filter_map(|d| d.avg_latency_ms));
                        for d in disks {
                            self.submit(Record::Disk(DiskRow {
                                service_session_id: Some(self.session),
                                ts: now,
                                mono_ms: Self::mono(),
                                disk_key: d.disk_key,
                                busy_pct: d.busy_pct,
                                read_bytes_per_s: d.read_bytes_per_s,
                                write_bytes_per_s: d.write_bytes_per_s,
                                avg_latency_ms: d.avg_latency_ms,
                                queue_length: d.queue_length,
                                free_bytes: None,
                            }));
                        }
                        self.update_latest(|l| l.disk_busy_pct = busiest);
                        if let Some(ms) = slowest {
                            self.observe(schedule, "disk_latency_ms", ms, now);
                        }
                    }
                    None => self.update_latest(|l| l.disk_busy_pct = None),
                }
            }
            Task::Gpu => {
                let reading = self.gpu.sample();
                let mut first = (None, None);
                if let Some(gpus) = reading.into_value() {
                    for (i, g) in gpus.iter().enumerate() {
                        let usage = g.usage_pct.value().copied();
                        let temp = g.temp_c.value().copied();
                        if i == 0 {
                            first = (usage, temp);
                        }
                        self.submit(Record::Gpu(GpuRow {
                            service_session_id: Some(self.session),
                            ts: now,
                            mono_ms: Self::mono(),
                            gpu_index: i64::from(g.index),
                            usage_pct: usage,
                            temp_c: temp,
                            vram_used_bytes: g.vram_used_bytes.value().and_then(|v| to_i64(*v)),
                            vram_total_bytes: g.vram_total_bytes.value().and_then(|v| to_i64(*v)),
                            power_w: g.power_w.value().copied(),
                            core_clock_mhz: g.core_clock_mhz.value().copied(),
                        }));
                        if let Some(t) = temp {
                            self.observe(schedule, "gpu_temp_c", t, now);
                        }
                    }
                }
                self.update_latest(|l| {
                    l.gpu_usage_pct = first.0;
                    l.gpu_temp_c = first.1;
                });
            }
            Task::Temperature => match self.thermal.sample() {
                r if r.is_available() => {
                    let zones = r.into_value().unwrap_or_default();
                    for (zone, c) in zones {
                        self.sensor("acpi_thermal_zone", &zone, SensorKind::Temperature, c, "C", now);
                        self.observe(schedule, "thermal_zone_c", c, now);
                    }
                }
                r => {
                    let reason = r.unavailable_text().unwrap_or_else(|| "unavailable".into());
                    self.sensor_unavailable("acpi_thermal_zone", "all", SensorKind::Temperature, reason, now);
                }
            },
            Task::Processes => {
                if let Some(snap) = self.procs.sample().into_value() {
                    self.submit(Record::System(SystemRow {
                        service_session_id: Some(self.session),
                        ts: now,
                        mono_ms: Self::mono(),
                        uptime_ms: Self::mono(),
                        process_count: Some(i64::from(snap.process_count)),
                        thread_count: to_i64(snap.thread_count),
                        handle_count: to_i64(snap.handle_count),
                    }));
                    self.submit(Record::Processes(ProcessListRow {
                        service_session_id: Some(self.session),
                        ts: now,
                        processes: snap
                            .top
                            .into_iter()
                            .map(|p| ProcessRow {
                                rank: i64::from(p.rank),
                                pid: Some(i64::from(p.pid)),
                                image_name: p.image_name,
                                cpu_pct: p.cpu_pct,
                                working_set_bytes: p.working_set_bytes.and_then(to_i64),
                                private_bytes: p.private_bytes.and_then(to_i64),
                                handle_count: p.handle_count.map(i64::from),
                            })
                            .collect(),
                    }));
                }
            }
            Task::DriveHealth => {
                for (n, reading) in nvme::drive_health() {
                    let key = format!("disk{n}");
                    let reason = reading.unavailable_text();
                    match reading.into_value() {
                        Some(h) => {
                            self.sensor("nvme", &key, SensorKind::Health, f64::from(h.critical_warning), "flags", now);
                            if let Some(t) = h.temperature_c {
                                self.sensor("nvme", &format!("{key}_temp"), SensorKind::Temperature, f64::from(t), "C", now);
                            }
                            self.sensor("nvme", &format!("{key}_used"), SensorKind::Other, f64::from(h.percentage_used), "%", now);
                            self.sensor("nvme", &format!("{key}_media_errors"), SensorKind::Other, h.media_errors as f64, "count", now);
                        }
                        None => {
                            let reason = reason.unwrap_or_else(|| "drive health not readable".into());
                            self.sensor_unavailable("nvme", &key, SensorKind::Health, reason, now);
                        }
                    }
                }
            }
            Task::DriverInventory => match inventory::drivers().into_value() {
                Some(list) => {
                    let entries: Vec<DriverEntry> = list
                        .into_iter()
                        .map(|d| DriverEntry {
                            device_name: d.name,
                            device_class: None,
                            driver_provider: None,
                            driver_version: d.version,
                            driver_date: d.date,
                            inf_name: None,
                        })
                        .collect();
                    let queued = self.writer.run_job(Box::new(move |db: &mut Database| {
                        match sessions::store_driver_inventory(db.connection_mut(), &entries, now) {
                            Ok(0) => {}
                            Ok(n) => tracing::info!(changes = n, "driver changes recorded"),
                            Err(e) => tracing::warn!(error = %e, "driver inventory not stored"),
                        }
                    }));
                    if !queued {
                        tracing::warn!("driver inventory skipped: writer queue full");
                    }
                }
                None => tracing::warn!("loaded driver list unavailable"),
            },
            Task::Maintenance => {
                let _ = self.writer.request_maintenance(MaintenancePolicy::from_config(&self.config), now);
            }
            Task::SelfMonitor => self.self_monitor(schedule, now),
            Task::Detection => self.detection(now),
        }
    }

    fn self_monitor(&mut self, schedule: &mut Schedule, now: UtcMillis) {
        let usage = system::self_usage().into_value();
        let t = Instant::now();
        let cpu = match (usage, self.last_self) {
            (Some(u), Some((prev, at))) => crashlens_collector::control::cpu_pct(
                u.cpu_time.saturating_sub(prev),
                t.duration_since(at),
                system::logical_processors(),
            ),
            _ => None,
        };
        if let Some(u) = usage {
            self.last_self = Some((u.cpu_time, t));
        }
        let level = self.governor.evaluate(cpu, usage.map(|u| u.working_set_bytes));
        if schedule.multiplier() != self.governor.multiplier() {
            schedule.set_multiplier(self.governor.multiplier());
            tracing::info!(level, "resource governor level changed");
        }
        let queue = self.writer.queue_stats();
        let stats = self.writer.stats();
        let file_len = |p: PathBuf| std::fs::metadata(p).ok().and_then(|m| to_i64(m.len()));
        let mut wal = self.db_path.clone().into_os_string();
        wal.push("-wal");
        self.submit(Record::ResourceUsage(ResourceUsageRow {
            service_session_id: Some(self.session),
            ts: now,
            cpu_pct: cpu,
            working_set_bytes: usage.and_then(|u| to_i64(u.working_set_bytes)),
            private_bytes: usage.and_then(|u| to_i64(u.private_bytes)),
            io_read_bytes: usage.and_then(|u| to_i64(u.io_read_bytes)),
            io_write_bytes: usage.and_then(|u| to_i64(u.io_write_bytes)),
            db_file_bytes: file_len(self.db_path.clone()),
            wal_file_bytes: file_len(PathBuf::from(wal)),
            queue_depth: None,
            queue_capacity: to_i64(queue.capacity() as u64),
            dropped_samples_total: to_i64(queue.dropped()),
            governor_level: Some(i64::from(level)),
        }));
        if let Ok(mut p) = self.shared.performance.lock() {
            p.cpu_pct = cpu;
            p.working_set_bytes = usage.map(|u| u.working_set_bytes);
            p.queue_capacity = queue.capacity() as u64;
            p.dropped_total = queue.dropped();
            p.committed_rows = stats.committed_rows;
            p.governor_level = level;
        }
        let enhanced = schedule.is_enhanced(Instant::now());
        self.update_latest(|l| l.enhanced_sampling = enhanced);
    }

    fn detection(&mut self, now: UtcMillis) {
        // Dump discovery reads file metadata only (on this thread).
        let found = dumps::scan(self.config.dumps.minidump_dir.as_deref());
        let busy = self.last_cpu_pct.is_some_and(|c| c > self.config.analysis.defer_when_cpu_above_pct);
        let analyze = self.config.analysis.auto_analyze && !busy;
        let (pre, post) = (self.config.analysis.pre_incident_minutes, self.config.analysis.post_incident_minutes);
        let queued = self.writer.run_job(Box::new(move |db: &mut Database| {
            match detect::detect(db.connection_mut(), &found, now) {
                Ok(r) if r.new_incidents + r.boot_ends + r.new_dumps > 0 => tracing::info!(
                    incidents = r.new_incidents,
                    boot_ends = r.boot_ends,
                    dumps = r.new_dumps,
                    "crash detection recorded new findings"
                ),
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "crash detection failed");
                    return;
                }
            }
            if analyze {
                match detect::analyze_pending(db.connection_mut(), pre, post, ANALYSIS_SETTLE_MS, now, ANALYSES_PER_PASS) {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(analyzed = n, "incidents analyzed"),
                    Err(e) => tracing::warn!(error = %e, "automatic analysis failed"),
                }
            }
        }));
        if !queued {
            tracing::warn!("crash detection skipped this time: writer queue full");
        } else if busy {
            tracing::debug!("automatic analysis deferred: system CPU is busy");
        }
    }
}

fn schedule_for(config: &Config) -> Schedule {
    let s = &config.sampling;
    let mut tasks = vec![
        (Task::Heartbeat, secs(s.heartbeat_secs)),
        (Task::Cpu, secs(s.cpu_secs)),
        (Task::Memory, secs(s.memory_secs)),
        (Task::Disk, secs(s.disk_secs)),
        (Task::Gpu, secs(s.gpu_secs)),
        (Task::Processes, secs(s.process_secs)),
        (Task::DriveHealth, secs(s.smart_secs)),
        (Task::DriverInventory, secs(s.driver_inventory_secs)),
        (Task::Maintenance, secs(config.storage.checkpoint_interval_secs)),
        (Task::SelfMonitor, secs(config.governor.evaluation_secs)),
        (Task::Detection, DETECTION_INTERVAL),
    ];
    if config.sensors.acpi_thermal_zone {
        tasks.push((Task::Temperature, secs(s.temperature_secs)));
    }
    let now = Instant::now();
    let mut schedule = Schedule::new(now, &tasks);
    schedule.postpone(Task::Detection, now + FIRST_DETECTION_DELAY);
    schedule
}

/// Runs the service until `stop` is set. Returns an error message if it
/// could not start.
pub fn run(config: Config, data_dir: PathBuf, stop: Arc<StopSignal>) -> Result<(), String> {
    let gpu = GpuSampler::new(config.sensors.nvidia_nvml);
    let mut thermal = ThermalZoneSampler::new(config.sensors.acpi_thermal_zone);
    let thermal_reason = thermal.sample().unavailable_text();
    let started = startup(&data_dir, &gpu, thermal_reason)?;
    let Started { db, session_id, boot_session_id, schema_version, bookmarks } = started;

    let emergency = Arc::new(EmergencyLog::new(
        paths::emergency_log_path(&data_dir),
        u64::from(config.storage.emergency_log_max_kb) * 1024,
    ));
    let (writer, _writer_thread) = spawn_writer(db, WriterConfig::from_storage(&config.storage), emergency)
        .map_err(|e| format!("cannot start the database writer: {e}"))?;
    init_logging(&config, &writer, session_id);
    tracing::info!(version = crashlens_core::VERSION, session_id, boot_session_id, data_dir = %data_dir.display(), "CrashLens service started");

    let shared = Arc::new(Shared::new(schema_version, data_dir.clone(), &config));
    let event_stats = Arc::new(EventStats::default());
    let mut threads = Vec::new();
    {
        let (w, s, st, days) = (writer.clone(), Arc::clone(&stop), Arc::clone(&event_stats), config.events.backfill_days);
        match std::thread::Builder::new().name("crashlens-events".into()).spawn(move || events::run(w, bookmarks, days, s, st)) {
            Ok(h) => threads.push(h),
            Err(e) => tracing::error!(error = %e, "event reader thread not started"),
        }
    }
    {
        let (sh, w, s) = (Arc::clone(&shared), writer.clone(), Arc::clone(&stop));
        match std::thread::Builder::new().name("crashlens-ipc".into()).spawn(move || ipc_server::run(sh, w, s)) {
            Ok(h) => threads.push(h),
            Err(e) => tracing::error!(error = %e, "pipe server thread not started"),
        }
    }

    let mut schedule = schedule_for(&config);
    let mut monitor = Monitor {
        enhanced: EnhancedPolicy::new(
            config.enhanced.enabled,
            secs(config.enhanced.sample_secs),
            secs(config.enhanced.duration_secs),
            secs(config.enhanced.cooldown_secs),
        ),
        governor: Governor::new(config.governor.enabled, config.governor.max_cpu_pct, config.governor.max_working_set_mb),
        cpu: CpuSampler::new(),
        disk: DiskSampler::new(),
        gpu,
        thermal,
        procs: ProcessSampler::new(config.sampling.process_top_n),
        anomalies: AnomalyDetector::default(),
        writer: writer.clone(),
        shared: Arc::clone(&shared),
        session: session_id,
        db_path: paths::database_path(&data_dir),
        last_self: None,
        unavailable: HashMap::new(),
        last_cpu_pct: None,
        config,
    };

    let mut failure = None;
    loop {
        let wait = schedule.next_due(Instant::now());
        match wait_any(&[stop.event()], Some(wait)) {
            Ok(Wake::Signaled(_)) => break,
            Ok(Wake::TimedOut) => {}
            Err(e) => {
                failure = Some(format!("scheduler wait failed: {e}"));
                stop.request(StopKind::Requested);
                break;
            }
        }
        for task in schedule.take_due(Instant::now()) {
            monitor.run_task(task, &mut schedule);
        }
    }

    // Orderly stop: the clean-stop marker, then wait for the other threads.
    let reason = match (&failure, stop.kind()) {
        (Some(_), _) => StopReason::Error,
        (None, StopKind::SystemShutdown) => StopReason::SystemShutdown,
        _ => StopReason::Requested,
    };
    let _ = writer.submit(Record::ServiceStop(ServiceStopRow { service_session_id: session_id, ts: UtcMillis::now(), reason }));
    for t in threads {
        let _ = t.join();
    }
    tracing::info!(
        events_stored = event_stats.stored.load(Ordering::Relaxed),
        reason = reason.as_str(),
        "CrashLens service stopping"
    );
    // The log layer keeps a writer handle, so the writer thread is not
    // joined; flushing commits everything queued so far.
    if !writer.flush(Duration::from_secs(10)) {
        eprintln!("warning: the database writer did not confirm the final flush");
    }
    match failure {
        Some(f) => Err(f),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_postpones_first_detection() {
        let mut s = schedule_for(&Config::default());
        let due = s.take_due(Instant::now());
        assert!(due.contains(&Task::Heartbeat));
        assert!(!due.contains(&Task::Detection));
    }

    #[test]
    fn components_and_levels_map() {
        assert_eq!(component("sensor_provider"), Some(HardwareComponent::SensorProvider));
        assert_eq!(component("toaster"), None);
        assert_eq!(log_level("warn"), LogLevel::Warn);
        assert_eq!(log_level("bogus"), LogLevel::Info);
    }
}
