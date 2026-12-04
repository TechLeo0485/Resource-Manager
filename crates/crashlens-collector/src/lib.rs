//! Metric samplers.
//!
//! A [`Sampler`] produces one [`Sample`] per call. The scheduler (Phase 5)
//! will call samplers on a waitable timer on one thread and push samples
//! into the bounded writer queue (`crashlens_core::bounded`). Samplers
//! must be cheap, must not block for long, and must not allocate per call
//! beyond the sample itself.
//!
//! * [`MemorySampler`] (this file) and [`samplers`]: CPU, disk, GPU,
//!   ACPI thermal zone and process samplers.
//! * [`control`]: schedule, enhanced sampling, anomalies, governor.
//! * [`eventlog`]: Windows Event Log XML into records (Phase 3).
//! * [`dumps`]: crash dump discovery and optional debugger analysis.
//! * [`inventory`]: hardware and driver inventory.

#![forbid(unsafe_code)]

pub mod control;
pub mod dumps;
pub mod eventlog;
pub mod inventory;
pub mod samplers;

use crashlens_core::reading::Reading;
use crashlens_core::time::UtcMillis;
use crashlens_platform_windows::MemoryStatus;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct MemorySample {
    pub sampled_at: UtcMillis,
    pub uptime_ms: Reading<u64>,
    pub status: Reading<MemoryStatus>,
}

/// Every kind of sample the collector can produce.
#[derive(Debug, Clone, PartialEq)]
pub enum Sample {
    Memory(MemorySample),
}

pub trait Sampler: Send {
    /// Stable name used in logs and resource accounting.
    fn name(&self) -> &'static str;
    /// Current sampling interval (the governor may lengthen it).
    fn interval(&self) -> Duration;
    fn set_interval(&mut self, interval: Duration);
    fn sample(&mut self) -> Sample;
}

pub struct MemorySampler {
    interval: Duration,
}

impl MemorySampler {
    pub fn new(interval: Duration) -> Self {
        Self { interval }
    }
}

impl Sampler for MemorySampler {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn interval(&self) -> Duration {
        self.interval
    }

    fn set_interval(&mut self, interval: Duration) {
        self.interval = interval;
    }

    fn sample(&mut self) -> Sample {
        Sample::Memory(MemorySample {
            sampled_at: UtcMillis::now(),
            uptime_ms: crashlens_platform_windows::uptime_ms(),
            status: crashlens_platform_windows::memory_status(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_sampler_reports_its_interval_and_produces_a_sample() {
        let mut s = MemorySampler::new(Duration::from_secs(5));
        assert_eq!(s.name(), "memory");
        assert_eq!(s.interval(), Duration::from_secs(5));
        s.set_interval(Duration::from_secs(10));
        assert_eq!(s.interval(), Duration::from_secs(10));
        let Sample::Memory(m) = s.sample();
        assert!(m.sampled_at.as_i64() > 0);
        // On Windows the status must be a real reading; elsewhere it must be
        // explicitly unavailable, never a default value.
        if cfg!(windows) {
            assert!(m.status.is_available());
        } else {
            assert!(!m.status.is_available());
        }
    }
}
