//! CPU, disk, GPU, thermal-zone, process and drive-health samplers
//! (Phases 5 and 6).
//!
//! Each sampler keeps the state it needs between calls (previous counter
//! values) and returns explicit [`Reading`]s: a value it cannot obtain is
//! unavailable with a reason, never zero.

use crashlens_core::reading::{Reading, UnavailableKind};
use crashlens_platform_windows::nvml::Nvml;
use crashlens_platform_windows::pdh::PdhQuery;
use crashlens_platform_windows::system::{self, CpuTimes, ProcessInfo};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// CPU

#[derive(Debug, Clone, PartialEq)]
pub struct CpuSample {
    pub usage_pct: Reading<f64>,
    pub kernel_pct: Reading<f64>,
    pub frequency_mhz: Reading<f64>,
}

/// CPU usage from `GetSystemTimes` deltas; effective frequency from PDH
/// (`Processor Frequency` × `% Processor Performance`).
pub struct CpuSampler {
    last: Option<CpuTimes>,
    freq: Option<(PdhQuery, usize, usize)>,
}

impl Default for CpuSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl CpuSampler {
    pub fn new() -> Self {
        let freq = PdhQuery::new().ok().and_then(|mut q| {
            let base = q.add(r"\Processor Information(_Total)\Processor Frequency").ok()?;
            let perf = q.add(r"\Processor Information(_Total)\% Processor Performance").ok()?;
            q.collect().ok()?;
            Some((q, base, perf))
        });
        Self { last: system::cpu_times().into_value(), freq }
    }

    pub fn sample(&mut self) -> CpuSample {
        let now = system::cpu_times();
        let (usage_pct, kernel_pct) = match (now.value(), self.last) {
            (Some(n), Some(prev)) => match n.usage_since(&prev) {
                Some((u, k)) => (Reading::available(u), Reading::available(k)),
                None => not_yet_pair(),
            },
            (Some(_), None) => not_yet_pair(),
            (None, _) => {
                let r: Reading<f64> = now.clone().map(|_| 0.0);
                (r.clone(), r)
            }
        };
        if let Some(n) = now.into_value() {
            self.last = Some(n);
        }
        let frequency_mhz = match &mut self.freq {
            Some((q, base, perf)) => match q.collect() {
                Ok(()) => match (first(q.values(*base)), first(q.values(*perf))) {
                    (Some(b), Some(p)) if b > 0.0 => Reading::available(b * p / 100.0),
                    _ => not_yet(),
                },
                Err(e) => Reading::unavailable(UnavailableKind::ProviderError, e.to_string()),
            },
            None => Reading::unavailable(
                UnavailableKind::NotSupportedByPlatformApi,
                "Processor Information counters are not available",
            ),
        };
        CpuSample { usage_pct, kernel_pct, frequency_mhz }
    }
}

fn first(v: Result<Vec<(String, f64)>, crashlens_platform_windows::pdh::PdhError>) -> Option<f64> {
    v.ok().and_then(|v| v.first().map(|(_, x)| *x))
}

fn not_yet<T>() -> Reading<T> {
    Reading::unavailable(UnavailableKind::NotYetSampled, "needs a second sample")
}

fn not_yet_pair() -> (Reading<f64>, Reading<f64>) {
    (not_yet(), not_yet())
}

// ---------------------------------------------------------------------------
// Disk

#[derive(Debug, Clone, PartialEq)]
pub struct DiskSample {
    /// PDH instance name, e.g. `0 C:`.
    pub disk_key: String,
    pub busy_pct: Option<f64>,
    pub read_bytes_per_s: Option<f64>,
    pub write_bytes_per_s: Option<f64>,
    pub avg_latency_ms: Option<f64>,
    pub queue_length: Option<f64>,
}

/// Physical disk counters (PDH). Unavailable as a whole if the counters
/// cannot be opened.
pub struct DiskSampler {
    query: Result<(PdhQuery, [usize; 5]), String>,
}

impl Default for DiskSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl DiskSampler {
    pub fn new() -> Self {
        let query = (|| {
            let mut q = PdhQuery::new().map_err(|e| e.to_string())?;
            let mut add = |p: &str| q.add(p).map_err(|e| e.to_string());
            let idx = [
                add(r"\PhysicalDisk(*)\% Idle Time")?,
                add(r"\PhysicalDisk(*)\Disk Read Bytes/sec")?,
                add(r"\PhysicalDisk(*)\Disk Write Bytes/sec")?,
                add(r"\PhysicalDisk(*)\Avg. Disk sec/Transfer")?,
                add(r"\PhysicalDisk(*)\Current Disk Queue Length")?,
            ];
            q.collect().map_err(|e| e.to_string())?;
            Ok((q, idx))
        })();
        Self { query }
    }

    pub fn sample(&mut self) -> Reading<Vec<DiskSample>> {
        let (q, idx) = match &mut self.query {
            Ok(x) => x,
            Err(e) => return Reading::unavailable(UnavailableKind::NotSupportedByPlatformApi, e.clone()),
        };
        if let Err(e) = q.collect() {
            return Reading::unavailable(UnavailableKind::ProviderError, e.to_string());
        }
        let mut maps: Vec<HashMap<String, f64>> = Vec::with_capacity(5);
        for i in idx.iter() {
            maps.push(q.values(*i).unwrap_or_default().into_iter().collect());
        }
        let mut keys: Vec<&String> = maps[0].keys().chain(maps[1].keys()).filter(|k| k.as_str() != "_Total").collect();
        keys.sort();
        keys.dedup();
        let out = keys
            .into_iter()
            .map(|k| DiskSample {
                disk_key: k.clone(),
                busy_pct: maps[0].get(k).map(|idle| (100.0 - idle).clamp(0.0, 100.0)),
                read_bytes_per_s: maps[1].get(k).copied(),
                write_bytes_per_s: maps[2].get(k).copied(),
                avg_latency_ms: maps[3].get(k).map(|s| s * 1000.0),
                queue_length: maps[4].get(k).copied(),
            })
            .collect::<Vec<_>>();
        if out.is_empty() {
            return not_yet();
        }
        Reading::available(out)
    }
}

// ---------------------------------------------------------------------------
// GPU

#[derive(Debug, Clone, PartialEq)]
pub struct GpuSample {
    pub index: u32,
    pub name: Option<String>,
    pub usage_pct: Reading<f64>,
    pub temp_c: Reading<f64>,
    pub vram_used_bytes: Reading<u64>,
    pub vram_total_bytes: Reading<u64>,
    pub power_w: Reading<f64>,
    pub core_clock_mhz: Reading<f64>,
}

/// NVML for NVIDIA GPUs when enabled and present; otherwise the
/// vendor-neutral PDH "GPU Engine" utilization (no temperature).
pub struct GpuSampler {
    nvml: Option<Nvml>,
    nvml_reason: String,
    engines: Option<(PdhQuery, usize)>,
}

impl GpuSampler {
    pub fn new(use_nvml: bool) -> Self {
        let (nvml, nvml_reason) = if use_nvml {
            match Nvml::load() {
                Ok(n) => (Some(n), String::new()),
                Err(e) => (None, e),
            }
        } else {
            (None, "NVML disabled in settings (sensors.nvidia_nvml)".to_owned())
        };
        let engines = PdhQuery::new().ok().and_then(|mut q| {
            let i = q.add(r"\GPU Engine(*)\Utilization Percentage").ok()?;
            q.collect().ok()?;
            Some((q, i))
        });
        Self { nvml, nvml_reason, engines }
    }

    pub fn has_nvml(&self) -> bool {
        self.nvml.is_some()
    }

    /// Why NVML is not used, if it is not.
    pub fn nvml_unavailable_reason(&self) -> Option<&str> {
        self.nvml.is_none().then_some(self.nvml_reason.as_str())
    }

    /// Sums engine utilization per adapter (LUID) and engine type; the
    /// busiest engine type is the adapter's usage, as Task Manager shows it.
    pub fn engine_usage(samples: &[(String, f64)]) -> Vec<(String, f64)> {
        let mut per: HashMap<(String, String), f64> = HashMap::new();
        for (name, v) in samples {
            let luid = name.split("_phys").next().unwrap_or(name).split("luid_").nth(1).unwrap_or("").to_owned();
            let engtype = name.rsplit("engtype_").next().unwrap_or("").to_owned();
            *per.entry((luid, engtype)).or_default() += v;
        }
        let mut adapters: HashMap<String, f64> = HashMap::new();
        for ((luid, _), v) in per {
            let e = adapters.entry(luid).or_default();
            *e = e.max(v);
        }
        let mut out: Vec<(String, f64)> = adapters.into_iter().map(|(k, v)| (k, v.clamp(0.0, 100.0))).collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn sample(&mut self) -> Reading<Vec<GpuSample>> {
        if let Some(n) = &self.nvml {
            return n.sample().map(|gpus| {
                gpus.into_iter()
                    .map(|g| GpuSample {
                        index: g.index,
                        name: g.name,
                        usage_pct: g.usage_pct,
                        temp_c: g.temp_c,
                        vram_used_bytes: g.vram_used_bytes,
                        vram_total_bytes: g.vram_total_bytes,
                        power_w: g.power_w,
                        core_clock_mhz: g.core_clock_mhz,
                    })
                    .collect()
            });
        }
        let Some((q, i)) = &mut self.engines else {
            return Reading::unavailable(
                UnavailableKind::NotSupportedByPlatformApi,
                format!("no GPU engine counters; {}", self.nvml_reason),
            );
        };
        if let Err(e) = q.collect() {
            return Reading::unavailable(UnavailableKind::ProviderError, e.to_string());
        }
        let values = q.values(*i).unwrap_or_default();
        let no_temp = || {
            Reading::unavailable(
                UnavailableKind::NotSupportedByPlatformApi,
                format!("GPU temperature needs a vendor API; {}", self.nvml_reason),
            )
        };
        let out: Vec<GpuSample> = Self::engine_usage(&values)
            .into_iter()
            .enumerate()
            .map(|(index, (_, usage))| GpuSample {
                index: index as u32,
                name: None,
                usage_pct: Reading::available(usage),
                temp_c: no_temp(),
                vram_used_bytes: no_temp().map(|_: f64| 0),
                vram_total_bytes: no_temp().map(|_: f64| 0),
                power_w: no_temp(),
                core_clock_mhz: no_temp(),
            })
            .collect();
        if out.is_empty() {
            return not_yet();
        }
        Reading::available(out)
    }
}

// ---------------------------------------------------------------------------
// ACPI thermal zones

/// ACPI thermal zone temperatures (PDH `Thermal Zone Information`). These
/// are motherboard/firmware zones, **not** CPU package temperature
/// (decision D8), and are stored as provider `acpi_thermal_zone`.
pub struct ThermalZoneSampler {
    query: Result<(PdhQuery, usize), String>,
}

impl ThermalZoneSampler {
    pub fn new(enabled: bool) -> Self {
        if !enabled {
            return Self { query: Err("ACPI thermal zone disabled in settings".into()) };
        }
        let query = (|| {
            let mut q = PdhQuery::new().map_err(|e| e.to_string())?;
            let i = q.add(r"\Thermal Zone Information(*)\Temperature").map_err(|e| format!("no ACPI thermal zone counters ({e})"))?;
            Ok((q, i))
        })();
        Self { query }
    }

    /// `(zone name, °C)` per zone.
    pub fn sample(&mut self) -> Reading<Vec<(String, f64)>> {
        let (q, i) = match &mut self.query {
            Ok(x) => x,
            Err(e) => return Reading::unavailable(UnavailableKind::ProviderDisabled, e.clone()),
        };
        if let Err(e) = q.collect() {
            return Reading::unavailable(UnavailableKind::ProviderError, e.to_string());
        }
        let zones: Vec<(String, f64)> = q
            .values(*i)
            .unwrap_or_default()
            .into_iter()
            // Kelvin; 0 means the zone does not report a temperature.
            .filter(|(_, k)| *k > 0.0)
            .map(|(n, k)| (n, k - 273.15))
            .collect();
        if zones.is_empty() {
            return Reading::unavailable(UnavailableKind::NotSupportedByHardware, "no thermal zone reports a temperature");
        }
        Reading::available(zones)
    }
}

// ---------------------------------------------------------------------------
// Processes

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessSample {
    pub rank: u32,
    pub pid: u32,
    pub image_name: String,
    pub cpu_pct: Option<f64>,
    pub working_set_bytes: Option<u64>,
    pub private_bytes: Option<u64>,
    pub handle_count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessSnapshot {
    pub top: Vec<ProcessSample>,
    pub process_count: u32,
    pub thread_count: u64,
    pub handle_count: u64,
}

/// Top-N processes by CPU (then working set). CPU % is the share of all
/// logical processors since the previous sample.
pub struct ProcessSampler {
    top_n: usize,
    last: HashMap<(u32, String), (u64, std::time::Instant)>,
    cpus: f64,
}

impl ProcessSampler {
    pub fn new(top_n: u32) -> Self {
        Self { top_n: top_n.max(1) as usize, last: HashMap::new(), cpus: f64::from(system::logical_processors().max(1)) }
    }

    pub fn sample(&mut self) -> Reading<ProcessSnapshot> {
        let now = std::time::Instant::now();
        let procs = system::processes();
        let Some(list) = procs.value() else {
            return procs.map(|_| unreachable_snapshot());
        };
        Reading::available(self.rank(list, now))
    }

    /// Ranking math, separate for testing.
    pub fn rank(&mut self, list: &[ProcessInfo], now: std::time::Instant) -> ProcessSnapshot {
        let mut next = HashMap::with_capacity(list.len());
        let mut rows: Vec<ProcessSample> = Vec::with_capacity(list.len());
        let (mut threads, mut handles) = (0u64, 0u64);
        for p in list {
            threads += u64::from(p.thread_count);
            handles += u64::from(p.handle_count.unwrap_or(0));
            let key = (p.pid, p.image_name.clone());
            let cpu_pct = p.cpu_time.and_then(|t| {
                next.insert(key.clone(), (t, now));
                let (prev, at) = self.last.get(&key)?;
                let wall = now.duration_since(*at).as_secs_f64();
                let used = t.checked_sub(*prev)? as f64 / 1e7;
                (wall > 0.0).then(|| (used / wall / self.cpus * 100.0).clamp(0.0, 100.0))
            });
            if p.pid == 0 {
                continue; // System Idle Process
            }
            rows.push(ProcessSample {
                rank: 0,
                pid: p.pid,
                image_name: p.image_name.clone(),
                cpu_pct,
                working_set_bytes: p.working_set_bytes,
                private_bytes: p.private_bytes,
                handle_count: p.handle_count,
            });
        }
        self.last = next;
        rows.sort_by(|a, b| {
            b.cpu_pct
                .unwrap_or(-1.0)
                .partial_cmp(&a.cpu_pct.unwrap_or(-1.0))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.working_set_bytes.cmp(&a.working_set_bytes))
                .then(a.pid.cmp(&b.pid))
        });
        rows.truncate(self.top_n);
        for (i, r) in rows.iter_mut().enumerate() {
            r.rank = i as u32 + 1;
        }
        ProcessSnapshot { top: rows, process_count: list.len() as u32, thread_count: threads, handle_count: handles }
    }
}

fn unreachable_snapshot() -> ProcessSnapshot {
    ProcessSnapshot { top: Vec::new(), process_count: 0, thread_count: 0, handle_count: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn p(pid: u32, name: &str, cpu: Option<u64>, ws: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            image_name: name.into(),
            thread_count: 2,
            cpu_time: cpu,
            working_set_bytes: Some(ws),
            private_bytes: None,
            handle_count: Some(10),
        }
    }

    #[test]
    fn processes_are_ranked_by_cpu_delta() {
        let mut s = ProcessSampler { top_n: 2, last: HashMap::new(), cpus: 4.0 };
        let t0 = Instant::now();
        let first = s.rank(&[p(0, "Idle", Some(0), 0), p(4, "a.exe", Some(0), 10), p(8, "b.exe", Some(0), 20), p(9, "c.exe", None, 30)], t0);
        assert!(first.top.iter().all(|r| r.cpu_pct.is_none()), "first sample has no CPU %");
        assert_eq!(first.top[0].image_name, "c.exe", "then by working set");
        assert_eq!(first.process_count, 4);
        // 1 s later: a used 2 s of CPU time on 4 CPUs = 50 %; b used 0.4 s = 10 %.
        let t1 = t0 + Duration::from_secs(1);
        let second = s.rank(&[p(4, "a.exe", Some(20_000_000), 10), p(8, "b.exe", Some(4_000_000), 20), p(9, "c.exe", None, 30)], t1);
        assert_eq!(second.top.len(), 2);
        assert_eq!(second.top[0].image_name, "a.exe");
        assert!((second.top[0].cpu_pct.unwrap() - 50.0).abs() < 1e-6);
        assert!((second.top[1].cpu_pct.unwrap() - 10.0).abs() < 1e-6);
        assert_eq!(second.top[1].rank, 2);
    }

    #[test]
    fn gpu_engine_usage_takes_the_busiest_engine_per_adapter() {
        let samples = vec![
            ("pid_1_luid_0x0_0xABC_phys_0_eng_0_engtype_3D".to_owned(), 30.0),
            ("pid_2_luid_0x0_0xABC_phys_0_eng_0_engtype_3D".to_owned(), 25.0),
            ("pid_2_luid_0x0_0xABC_phys_0_eng_5_engtype_VideoDecode".to_owned(), 40.0),
            ("pid_3_luid_0x0_0xDEF_phys_0_eng_0_engtype_3D".to_owned(), 5.0),
        ];
        let u = GpuSampler::engine_usage(&samples);
        assert_eq!(u.len(), 2);
        assert_eq!(u[0], ("0x0_0xABC".to_owned(), 55.0));
        assert_eq!(u[1], ("0x0_0xDEF".to_owned(), 5.0));
    }

    #[cfg(windows)]
    #[test]
    fn live_samplers_report_values_or_reasons() {
        let mut cpu = CpuSampler::new();
        std::thread::sleep(Duration::from_millis(200));
        let c = cpu.sample();
        assert!(c.usage_pct.is_available());
        let mut disks = DiskSampler::new();
        std::thread::sleep(Duration::from_millis(200));
        let d = disks.sample();
        assert!(d.is_available() || d.unavailable_text().is_some());
        let mut gpu = GpuSampler::new(true);
        let g = gpu.sample();
        assert!(g.is_available() || g.unavailable_text().is_some());
        let mut tz = ThermalZoneSampler::new(true);
        let t = tz.sample();
        if let Some(zones) = t.value() {
            assert!(zones.iter().all(|(_, c)| (-50.0..150.0).contains(c)));
        }
        let mut procs = ProcessSampler::new(5);
        let snap = procs.sample();
        assert!(snap.value().unwrap().top.len() <= 5);
    }
}
