//! Incident and boot-end classifications.
//!
//! The string forms returned by `as_str` are stored in SQLite and are
//! enforced by CHECK constraints in `migrations/0001_initial_schema.sql`.
//! Changing them needs a new migration.

use serde::{Deserialize, Serialize};

/// Classification of an abnormal incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentClass {
    BlueScreen,
    UnexpectedRestart,
    UnexpectedShutdown,
    PotentialHardFreeze,
    ApplicationCrash,
    GpuDriverCrash,
    HardwareError,
    ThermalAnomaly,
    MemoryExhaustion,
    StorageFailure,
    DriverInstability,
    MonitoringInterruption,
    Unknown,
}

impl IncidentClass {
    pub const ALL: &'static [Self] = &[
        Self::BlueScreen,
        Self::UnexpectedRestart,
        Self::UnexpectedShutdown,
        Self::PotentialHardFreeze,
        Self::ApplicationCrash,
        Self::GpuDriverCrash,
        Self::HardwareError,
        Self::ThermalAnomaly,
        Self::MemoryExhaustion,
        Self::StorageFailure,
        Self::DriverInstability,
        Self::MonitoringInterruption,
        Self::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BlueScreen => "blue_screen",
            Self::UnexpectedRestart => "unexpected_restart",
            Self::UnexpectedShutdown => "unexpected_shutdown",
            Self::PotentialHardFreeze => "potential_hard_freeze",
            Self::ApplicationCrash => "application_crash",
            Self::GpuDriverCrash => "gpu_driver_crash",
            Self::HardwareError => "hardware_error",
            Self::ThermalAnomaly => "thermal_anomaly",
            Self::MemoryExhaustion => "memory_exhaustion",
            Self::StorageFailure => "storage_failure",
            Self::DriverInstability => "driver_instability",
            Self::MonitoringInterruption => "monitoring_interruption",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.as_str() == s)
    }

    /// True when the whole desktop was affected rather than a single
    /// application or the monitoring service.
    pub fn is_system_level(self) -> bool {
        !matches!(
            self,
            Self::ApplicationCrash | Self::MonitoringInterruption | Self::Unknown
        )
    }
}

/// How a boot session ended.
///
/// Sleep and hibernate are power transitions inside a boot session, not
/// session ends, and are recorded as events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootEndKind {
    Clean,
    PlannedRestart,
    WindowsUpdateRestart,
    Unexpected,
    Unknown,
}

impl BootEndKind {
    pub const ALL: &'static [Self] = &[
        Self::Clean,
        Self::PlannedRestart,
        Self::WindowsUpdateRestart,
        Self::Unexpected,
        Self::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::PlannedRestart => "planned_restart",
            Self::WindowsUpdateRestart => "windows_update_restart",
            Self::Unexpected => "unexpected",
            Self::Unknown => "unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn incident_strings_are_unique_and_parse_back() {
        let mut seen = HashSet::new();
        for c in IncidentClass::ALL {
            assert!(seen.insert(c.as_str()), "duplicate {}", c.as_str());
            assert_eq!(IncidentClass::parse(c.as_str()), Some(*c));
        }
    }

    #[test]
    fn application_crash_is_not_system_level() {
        assert!(!IncidentClass::ApplicationCrash.is_system_level());
        assert!(!IncidentClass::MonitoringInterruption.is_system_level());
        assert!(IncidentClass::BlueScreen.is_system_level());
    }

    #[test]
    fn boot_end_strings_are_unique() {
        let set: HashSet<_> = BootEndKind::ALL.iter().map(|k| k.as_str()).collect();
        assert_eq!(set.len(), BootEndKind::ALL.len());
    }
}
