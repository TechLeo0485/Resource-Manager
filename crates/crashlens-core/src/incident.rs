//! Plain data about an incident and what was recorded around it.
//!
//! The storage crate loads these facts from SQLite; the analyzer's rules
//! and the crash detector read them. Keeping the types here lets the two
//! crates stay independent of each other.

use crate::classification::IncidentClass;
use crate::time::UtcMillis;
use std::collections::BTreeMap;

/// One stored Windows event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFact {
    /// `windows_events.id`.
    pub row_id: i64,
    pub channel: String,
    pub provider: String,
    pub event_id: u32,
    pub time: UtcMillis,
    /// Data fields (already redacted by the collector).
    pub data: BTreeMap<String, String>,
}

impl EventFact {
    /// True for this provider and event ID (provider compared without case).
    pub fn is(&self, provider: &str, event_id: u32) -> bool {
        self.event_id == event_id && self.provider.eq_ignore_ascii_case(provider)
    }

    pub fn field(&self, name: &str) -> Option<&str> {
        self.data.get(name).map(String::as_str)
    }

    /// A numeric field, decimal or `0x` hexadecimal.
    pub fn field_u64(&self, name: &str) -> Option<u64> {
        parse_u64(self.field(name)?)
    }
}

/// Parses `123`, `0x7B` or `0X7b`.
pub fn parse_u64(text: &str) -> Option<u64> {
    let t = text.trim();
    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => t.parse().ok(),
    }
}

/// One metric value at a time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MetricPoint {
    pub ts: UtcMillis,
    pub value: f64,
}

/// Metric series in the analysis window. Missing series are empty, never
/// filled with zeros.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MetricFacts {
    pub cpu_usage_pct: Vec<MetricPoint>,
    pub cpu_temp_c: Vec<MetricPoint>,
    pub gpu_usage_pct: Vec<MetricPoint>,
    pub gpu_temp_c: Vec<MetricPoint>,
    /// Commit charge as a percentage of the commit limit.
    pub commit_pct: Vec<MetricPoint>,
}

/// A crash dump file found for the incident.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpFact {
    pub row_id: i64,
    pub file_name: String,
    pub modified: UtcMillis,
    /// From debugger analysis, when it ran.
    pub faulting_module: Option<String>,
    pub bugcheck_code: Option<u32>,
}

/// A driver change from the inventory diff or the event log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverChangeFact {
    pub row_id: i64,
    pub detected: UtcMillis,
    pub device_name: String,
    pub change_kind: String,
}

/// An earlier incident, for recurrence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorIncident {
    pub incident_id: i64,
    pub occurred: UtcMillis,
    pub classification: IncidentClass,
    pub bugcheck_code: Option<u32>,
    pub faulting_module: Option<String>,
}

/// Storage health readings (SMART / NVMe) near the incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StorageHealth {
    /// No reading (not collected, or blocked by the controller).
    #[default]
    Unknown,
    Healthy,
    /// A drive reported a critical warning.
    CriticalWarning,
}

/// Everything the rules may look at for one incident.
#[derive(Debug, Clone, PartialEq)]
pub struct IncidentFacts {
    pub incident_id: i64,
    pub classification: IncidentClass,
    /// Best estimate of when it happened.
    pub occurred: UtcMillis,
    pub occurred_earliest: Option<UtcMillis>,
    pub occurred_latest: Option<UtcMillis>,
    pub bugcheck_code: Option<u32>,
    /// Watched events from 30 days before to the post-incident window after
    /// `occurred`, oldest first.
    pub events: Vec<EventFact>,
    /// Metrics in the pre-incident window.
    pub metrics: MetricFacts,
    pub dumps: Vec<DumpFact>,
    pub driver_changes: Vec<DriverChangeFact>,
    pub prior_incidents: Vec<PriorIncident>,
    pub storage_health: StorageHealth,
    /// Last time CrashLens was known to be running before the incident
    /// (heartbeat), if it ever ran before it.
    pub last_heartbeat_before: Option<UtcMillis>,
    /// Whether driver inventory had been collected before the incident.
    pub driver_inventory_available: bool,
}

impl IncidentFacts {
    /// A minimal fact set (no data), used by tests and as a base.
    pub fn empty(incident_id: i64, classification: IncidentClass, occurred: UtcMillis) -> Self {
        Self {
            incident_id,
            classification,
            occurred,
            occurred_earliest: None,
            occurred_latest: None,
            bugcheck_code: None,
            events: Vec::new(),
            metrics: MetricFacts::default(),
            dumps: Vec::new(),
            driver_changes: Vec::new(),
            prior_incidents: Vec::new(),
            storage_health: StorageHealth::Unknown,
            last_heartbeat_before: None,
            driver_inventory_available: false,
        }
    }

    /// Events within `[occurred - before_ms, occurred + after_ms]`.
    pub fn events_around(&self, before_ms: i64, after_ms: i64) -> impl Iterator<Item = &EventFact> {
        let from = self.occurred.0.saturating_sub(before_ms);
        let to = self.occurred.0.saturating_add(after_ms);
        self.events.iter().filter(move |e| e.time.0 >= from && e.time.0 <= to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_decimal_and_hex() {
        assert_eq!(parse_u64("0x124"), Some(0x124));
        assert_eq!(parse_u64(" 292 "), Some(292));
        assert_eq!(parse_u64("0XfF"), Some(255));
        assert_eq!(parse_u64("x"), None);
    }

    #[test]
    fn events_around_filters_by_time() {
        let mut f = IncidentFacts::empty(1, IncidentClass::Unknown, UtcMillis(10_000));
        for t in [1_000, 9_000, 10_500, 30_000] {
            f.events.push(EventFact {
                row_id: t,
                channel: "System".into(),
                provider: "p".into(),
                event_id: 1,
                time: UtcMillis(t),
                data: BTreeMap::new(),
            });
        }
        let ids: Vec<i64> = f.events_around(2_000, 1_000).map(|e| e.row_id).collect();
        assert_eq!(ids, [9_000, 10_500]);
    }
}
