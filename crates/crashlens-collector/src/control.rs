//! Scheduling, enhanced sampling, anomaly detection and the resource
//! governor. Pure logic on monotonic time, tested without timers.
//!
//! The service thread asks [`Schedule::next_due`] how long to sleep and
//! blocks on its stop event with that timeout (a kernel wait, never a
//! polling loop), then runs [`Schedule::take_due`].

use std::time::{Duration, Instant};

/// Work the service schedules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Task {
    Heartbeat,
    Cpu,
    Memory,
    Disk,
    Gpu,
    Temperature,
    Processes,
    DriveHealth,
    DriverInventory,
    Maintenance,
    SelfMonitor,
    Detection,
}

impl Task {
    /// Optional tasks are slowed down by the governor; essential ones never.
    pub fn is_optional(self) -> bool {
        !matches!(self, Self::Heartbeat | Self::Maintenance | Self::SelfMonitor | Self::Detection)
    }

    /// Tasks that run faster in enhanced mode.
    pub fn is_enhanced(self) -> bool {
        matches!(self, Self::Cpu | Self::Memory | Self::Gpu | Self::Disk)
    }
}

#[derive(Debug, Clone)]
struct Entry {
    task: Task,
    base: Duration,
    next: Instant,
}

/// Fixed-interval schedule with a governor multiplier and enhanced mode.
#[derive(Debug, Clone)]
pub struct Schedule {
    entries: Vec<Entry>,
    multiplier: u32,
    enhanced: Option<(Duration, Instant)>,
}

impl Schedule {
    pub fn new(now: Instant, tasks: &[(Task, Duration)]) -> Self {
        let entries = tasks
            .iter()
            .map(|&(task, base)| Entry { task, base: base.max(Duration::from_millis(100)), next: now })
            .collect();
        Self { entries, multiplier: 1, enhanced: None }
    }

    fn interval(&self, e: &Entry, now: Instant) -> Duration {
        if let Some((fast, until)) = self.enhanced {
            if now < until && e.task.is_enhanced() {
                return fast.min(e.base);
            }
        }
        if e.task.is_optional() {
            e.base.saturating_mul(self.multiplier)
        } else {
            e.base
        }
    }

    /// Time until the next task is due (zero if one is due now).
    pub fn next_due(&self, now: Instant) -> Duration {
        let mut next = self.entries.iter().map(|e| e.next).min().unwrap_or(now + Duration::from_secs(60));
        // An enhanced period ending changes intervals; wake for it too.
        if let Some((_, until)) = self.enhanced {
            if until > now {
                next = next.min(until);
            }
        }
        next.saturating_duration_since(now)
    }

    /// Tasks due at `now`, in a fixed order; each is rescheduled.
    pub fn take_due(&mut self, now: Instant) -> Vec<Task> {
        let mut due = Vec::new();
        for i in 0..self.entries.len() {
            if self.entries[i].next <= now {
                let interval = self.interval(&self.entries[i], now);
                let e = &mut self.entries[i];
                due.push(e.task);
                // Skip missed slots rather than running them in a burst.
                e.next = if now.duration_since(e.next) > interval { now + interval } else { e.next + interval };
            }
        }
        if matches!(self.enhanced, Some((_, until)) if now >= until) {
            self.enhanced = None;
        }
        due.sort();
        due
    }

    /// Governor level → interval multiplier for optional tasks (1, 2, 4, 8).
    pub fn set_multiplier(&mut self, multiplier: u32) {
        self.multiplier = multiplier.clamp(1, 8);
    }

    pub fn multiplier(&self) -> u32 {
        self.multiplier
    }

    /// Starts enhanced sampling until `until`; enhanced tasks become due now.
    pub fn start_enhanced(&mut self, every: Duration, until: Instant, now: Instant) {
        self.enhanced = Some((every.max(Duration::from_millis(500)), until));
        for e in self.entries.iter_mut().filter(|e| e.task.is_enhanced()) {
            e.next = e.next.min(now + every);
        }
    }

    pub fn is_enhanced(&self, now: Instant) -> bool {
        matches!(self.enhanced, Some((_, until)) if now < until)
    }

    /// Moves a task's next run to `at` (used to delay the first run of
    /// work that needs other threads to catch up first).
    pub fn postpone(&mut self, task: Task, at: Instant) {
        for e in self.entries.iter_mut().filter(|e| e.task == task) {
            e.next = at;
        }
    }
}

/// Bounds for enhanced sampling: a fixed duration, then a cooldown during
/// which new anomalies do not restart it.
#[derive(Debug, Clone)]
pub struct EnhancedPolicy {
    pub enabled: bool,
    pub every: Duration,
    pub duration: Duration,
    pub cooldown: Duration,
    last_start: Option<Instant>,
}

impl EnhancedPolicy {
    pub fn new(enabled: bool, every: Duration, duration: Duration, cooldown: Duration) -> Self {
        Self { enabled, every, duration, cooldown, last_start: None }
    }

    /// Returns the end time if enhanced mode should start now.
    pub fn trigger(&mut self, now: Instant) -> Option<Instant> {
        if !self.enabled {
            return None;
        }
        if let Some(start) = self.last_start {
            if now.duration_since(start) < self.duration + self.cooldown {
                return None;
            }
        }
        self.last_start = Some(now);
        Some(now + self.duration)
    }
}

/// A detected anomaly.
#[derive(Debug, Clone, PartialEq)]
pub struct Anomaly {
    pub kind: &'static str,
    pub critical: bool,
    pub metric: &'static str,
    pub value: f64,
    pub threshold: f64,
}

/// Threshold rules with a sustain count, so a single spike is not an
/// anomaly. Each rule fires once when it becomes true and re-arms when
/// the value drops below the threshold.
#[derive(Debug, Clone)]
pub struct AnomalyDetector {
    rules: Vec<AnomalyRule>,
}

#[derive(Debug, Clone)]
struct AnomalyRule {
    kind: &'static str,
    metric: &'static str,
    threshold: f64,
    critical: bool,
    sustain: u32,
    count: u32,
    fired: bool,
}

impl Default for AnomalyDetector {
    fn default() -> Self {
        let r = |kind, metric, threshold, critical, sustain| AnomalyRule {
            kind,
            metric,
            threshold,
            critical,
            sustain,
            count: 0,
            fired: false,
        };
        Self {
            rules: vec![
                r("cpu_saturated", "cpu_usage_pct", 95.0, false, 3),
                r("commit_high", "commit_pct", 90.0, true, 2),
                r("memory_load_high", "memory_load_pct", 95.0, false, 3),
                r("gpu_hot", "gpu_temp_c", 85.0, true, 2),
                r("thermal_zone_hot", "thermal_zone_c", 90.0, true, 2),
                r("disk_latency_high", "disk_latency_ms", 500.0, false, 3),
            ],
        }
    }
}

impl AnomalyDetector {
    /// Feeds one observation. Returns an anomaly when a rule fires.
    pub fn observe(&mut self, metric: &str, value: f64) -> Option<Anomaly> {
        if !value.is_finite() {
            return None;
        }
        let rule = self.rules.iter_mut().find(|r| r.metric == metric)?;
        if value >= rule.threshold {
            rule.count = rule.count.saturating_add(1);
            if rule.count >= rule.sustain && !rule.fired {
                rule.fired = true;
                return Some(Anomaly {
                    kind: rule.kind,
                    critical: rule.critical,
                    metric: rule.metric,
                    value,
                    threshold: rule.threshold,
                });
            }
        } else {
            rule.count = 0;
            rule.fired = false;
        }
        None
    }
}

/// Self-monitoring governor: when CrashLens's own CPU or memory use is over
/// budget, optional sampling slows down (levels 0–3 → ×1, ×2, ×4, ×8). It
/// relaxes one level at a time after a period well under budget.
#[derive(Debug, Clone)]
pub struct Governor {
    pub enabled: bool,
    pub max_cpu_pct: f64,
    pub max_working_set_bytes: u64,
    level: u32,
}

impl Governor {
    pub const MAX_LEVEL: u32 = 3;

    pub fn new(enabled: bool, max_cpu_pct: f64, max_working_set_mb: u32) -> Self {
        Self { enabled, max_cpu_pct, max_working_set_bytes: u64::from(max_working_set_mb) * 1024 * 1024, level: 0 }
    }

    pub fn level(&self) -> u32 {
        self.level
    }

    pub fn multiplier(&self) -> u32 {
        1 << self.level
    }

    /// Evaluates one period's measurements and returns the new level.
    pub fn evaluate(&mut self, cpu_pct: Option<f64>, working_set_bytes: Option<u64>) -> u32 {
        if !self.enabled {
            self.level = 0;
            return 0;
        }
        let over = cpu_pct.is_some_and(|c| c > self.max_cpu_pct)
            || working_set_bytes.is_some_and(|w| w > self.max_working_set_bytes);
        let well_under = cpu_pct.is_some_and(|c| c < self.max_cpu_pct * 0.5)
            && working_set_bytes.is_some_and(|w| w < self.max_working_set_bytes * 8 / 10);
        if over {
            self.level = (self.level + 1).min(Self::MAX_LEVEL);
        } else if well_under {
            self.level = self.level.saturating_sub(1);
        }
        self.level
    }
}

/// CPU % of all logical processors used by `cpu_time` (100 ns units)
/// over `wall`.
pub fn cpu_pct(cpu_time_delta: u64, wall: Duration, logical_processors: u32) -> Option<f64> {
    let secs = wall.as_secs_f64();
    if secs <= 0.0 || logical_processors == 0 {
        return None;
    }
    Some((cpu_time_delta as f64 / 1e7 / secs / f64::from(logical_processors) * 100.0).clamp(0.0, 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn schedule_runs_tasks_at_their_intervals() {
        let t0 = Instant::now();
        let mut s = Schedule::new(t0, &[(Task::Heartbeat, 30 * S), (Task::Cpu, 5 * S)]);
        assert_eq!(s.next_due(t0), Duration::ZERO);
        assert_eq!(s.take_due(t0), [Task::Heartbeat, Task::Cpu]);
        assert_eq!(s.next_due(t0), 5 * S);
        assert!(s.take_due(t0 + 4 * S).is_empty());
        assert_eq!(s.take_due(t0 + 5 * S), [Task::Cpu]);
        assert_eq!(s.take_due(t0 + 30 * S), [Task::Heartbeat, Task::Cpu]);
    }

    #[test]
    fn postponed_task_waits() {
        let t0 = Instant::now();
        let mut s = Schedule::new(t0, &[(Task::Heartbeat, 30 * S), (Task::Detection, 600 * S)]);
        s.postpone(Task::Detection, t0 + 120 * S);
        assert_eq!(s.take_due(t0), [Task::Heartbeat]);
        assert!(!s.take_due(t0 + 60 * S).contains(&Task::Detection));
        // The 30 s heartbeat is due again at 120 s too.
        assert_eq!(s.take_due(t0 + 120 * S), [Task::Heartbeat, Task::Detection]);
    }

    #[test]
    fn missed_slots_are_skipped_not_burst() {
        let t0 = Instant::now();
        let mut s = Schedule::new(t0, &[(Task::Cpu, 5 * S)]);
        s.take_due(t0);
        // The machine slept for a minute.
        assert_eq!(s.take_due(t0 + 60 * S), [Task::Cpu]);
        assert!(s.take_due(t0 + 61 * S).is_empty());
        assert_eq!(s.next_due(t0 + 61 * S), 4 * S);
    }

    #[test]
    fn governor_multiplier_only_slows_optional_tasks() {
        let t0 = Instant::now();
        let mut s = Schedule::new(t0, &[(Task::Heartbeat, 10 * S), (Task::Cpu, 10 * S)]);
        s.set_multiplier(4);
        s.take_due(t0);
        assert_eq!(s.take_due(t0 + 10 * S), [Task::Heartbeat]);
        assert_eq!(s.take_due(t0 + 40 * S), [Task::Heartbeat, Task::Cpu]);
    }

    #[test]
    fn enhanced_mode_is_fast_then_bounded() {
        let t0 = Instant::now();
        let mut s = Schedule::new(t0, &[(Task::Cpu, 5 * S), (Task::Processes, 30 * S)]);
        s.take_due(t0);
        s.start_enhanced(S, t0 + 3 * S, t0);
        assert!(s.is_enhanced(t0));
        assert_eq!(s.take_due(t0 + S), [Task::Cpu]);
        assert_eq!(s.take_due(t0 + 2 * S), [Task::Cpu]);
        assert_eq!(s.take_due(t0 + 3 * S), [Task::Cpu]);
        assert!(!s.is_enhanced(t0 + 3 * S));
        assert!(s.take_due(t0 + 4 * S).is_empty(), "back to 5 s");
    }

    #[test]
    fn enhanced_policy_has_a_cooldown() {
        let t0 = Instant::now();
        let mut p = EnhancedPolicy::new(true, S, 300 * S, 900 * S);
        assert_eq!(p.trigger(t0), Some(t0 + 300 * S));
        assert_eq!(p.trigger(t0 + 600 * S), None);
        assert!(p.trigger(t0 + 1200 * S).is_some());
        let mut off = EnhancedPolicy::new(false, S, S, S);
        assert_eq!(off.trigger(t0), None);
    }

    #[test]
    fn anomalies_need_sustained_values_and_fire_once() {
        let mut d = AnomalyDetector::default();
        assert!(d.observe("cpu_usage_pct", 99.0).is_none());
        assert!(d.observe("cpu_usage_pct", 99.0).is_none());
        let a = d.observe("cpu_usage_pct", 99.0).unwrap();
        assert_eq!(a.kind, "cpu_saturated");
        assert!(d.observe("cpu_usage_pct", 99.0).is_none(), "fires once");
        assert!(d.observe("cpu_usage_pct", 10.0).is_none());
        assert!(d.observe("unknown_metric", 1e9).is_none());
        assert!(d.observe("gpu_temp_c", f64::NAN).is_none());
    }

    #[test]
    fn governor_steps_up_and_relaxes() {
        let mut g = Governor::new(true, 0.5, 30);
        let mb = 1024 * 1024;
        assert_eq!(g.evaluate(Some(2.0), Some(10 * mb)), 1);
        assert_eq!(g.evaluate(Some(2.0), Some(10 * mb)), 2);
        assert_eq!(g.evaluate(Some(0.1), Some(40 * mb)), 3, "memory over budget");
        assert_eq!(g.evaluate(Some(9.0), None), 3, "capped");
        assert_eq!(g.multiplier(), 8);
        assert_eq!(g.evaluate(Some(0.4), Some(10 * mb)), 3, "under, but not well under");
        assert_eq!(g.evaluate(Some(0.1), Some(10 * mb)), 2);
        assert_eq!(g.evaluate(None, None), 2, "no data: no change");
        let mut off = Governor::new(false, 0.5, 30);
        assert_eq!(off.evaluate(Some(100.0), None), 0);
    }

    #[test]
    fn cpu_percentage_of_all_processors() {
        assert_eq!(cpu_pct(10_000_000, S, 4), Some(25.0));
        assert_eq!(cpu_pct(1, Duration::ZERO, 4), None);
    }
}
