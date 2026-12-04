//! Configuration loaded from TOML. See `config/default.toml`.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub sampling: SamplingConfig,
    pub enhanced: EnhancedConfig,
    pub storage: StorageConfig,
    pub governor: GovernorConfig,
    pub analysis: AnalysisConfig,
    pub sensors: SensorConfig,
    pub events: EventsConfig,
    pub dumps: DumpsConfig,
    pub logging: LoggingConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SamplingConfig {
    pub cpu_secs: u32,
    pub memory_secs: u32,
    pub temperature_secs: u32,
    pub gpu_secs: u32,
    pub disk_secs: u32,
    pub process_secs: u32,
    pub process_top_n: u32,
    pub smart_secs: u32,
    pub driver_inventory_secs: u32,
    pub heartbeat_secs: u32,
}

impl Default for SamplingConfig {
    fn default() -> Self {
        Self {
            cpu_secs: 5,
            memory_secs: 5,
            temperature_secs: 10,
            gpu_secs: 10,
            disk_secs: 15,
            process_secs: 30,
            process_top_n: 10,
            smart_secs: 600,
            driver_inventory_secs: 86_400,
            heartbeat_secs: 30,
        }
    }
}

/// Bounded extra sampling after a significant anomaly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnhancedConfig {
    pub enabled: bool,
    pub sample_secs: u32,
    pub duration_secs: u32,
    pub cooldown_secs: u32,
}

impl Default for EnhancedConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sample_secs: 1,
            duration_secs: 300,
            cooldown_secs: 900,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    /// Overrides the default `%ProgramData%\CrashLens` data directory.
    pub data_dir: Option<PathBuf>,
    /// Budget for the database plus its WAL and SHM files.
    pub budget_mb: u32,
    pub queue_capacity: u32,
    pub batch_max_rows: u32,
    pub batch_max_delay_ms: u32,
    pub raw_retention_hours: u32,
    pub minute_retention_days: u32,
    pub quarter_hour_retention_days: u32,
    pub checkpoint_interval_secs: u32,
    pub emergency_log_max_kb: u32,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            data_dir: None,
            budget_mb: 100,
            queue_capacity: 4096,
            batch_max_rows: 256,
            batch_max_delay_ms: 5000,
            raw_retention_hours: 48,
            minute_retention_days: 14,
            quarter_hour_retention_days: 180,
            checkpoint_interval_secs: 300,
            emergency_log_max_kb: 512,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GovernorConfig {
    pub enabled: bool,
    /// Average CPU budget for the service, as a percentage of total CPU.
    pub max_cpu_pct: f64,
    pub max_working_set_mb: u32,
    pub evaluation_secs: u32,
}

impl Default for GovernorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_cpu_pct: 0.5,
            max_working_set_mb: 30,
            evaluation_secs: 60,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnalysisConfig {
    pub auto_analyze: bool,
    pub pre_incident_minutes: u32,
    pub post_incident_minutes: u32,
    /// Postpone automatic analysis while system CPU is above this level.
    pub defer_when_cpu_above_pct: f64,
}

impl Default for AnalysisConfig {
    fn default() -> Self {
        Self {
            auto_analyze: true,
            pre_incident_minutes: 30,
            post_incident_minutes: 10,
            defer_when_cpu_above_pct: 60.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalSensorProvider {
    /// No external sensor application. Others need explicit user approval.
    #[default]
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SensorConfig {
    pub nvidia_nvml: bool,
    pub acpi_thermal_zone: bool,
    pub external_provider: ExternalSensorProvider,
}

impl Default for SensorConfig {
    fn default() -> Self {
        Self {
            nvidia_nvml: true,
            acpi_thermal_zone: true,
            external_provider: ExternalSensorProvider::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EventsConfig {
    /// How far back the first read of each channel goes, in days. 0 reads
    /// only events written after the service starts.
    pub backfill_days: u32,
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self { backfill_days: 30 }
    }
}

/// Crash dump discovery and optional analysis with the Windows debugger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DumpsConfig {
    /// Overrides `%SystemRoot%\Minidump`.
    pub minidump_dir: Option<PathBuf>,
    /// Path to `cdb.exe`. Without it, known Windows SDK locations are
    /// checked; if none exists, dump analysis is reported as unavailable.
    pub cdb_path: Option<PathBuf>,
    /// Allow cdb to download symbols from the Microsoft symbol server.
    /// This is a network connection and is off unless the user opts in.
    pub allow_symbol_server: bool,
    pub analysis_timeout_secs: u32,
}

impl Default for DumpsConfig {
    fn default() -> Self {
        Self {
            minidump_dir: None,
            cdb_path: None,
            allow_symbol_server: false,
            analysis_timeout_secs: 300,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingConfig {
    pub level: String,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".to_owned(),
        }
    }
}

const LOG_LEVELS: &[&str] = &["error", "warn", "info", "debug", "trace"];

fn check(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Error::Config(message.to_owned()))
    }
}

fn pct_in_range(v: f64) -> bool {
    v.is_finite() && v > 0.0 && v <= 100.0
}

impl Config {
    /// Parses and validates a TOML document. Missing keys take defaults;
    /// unknown keys are rejected.
    pub fn from_toml_str(s: &str) -> Result<Self> {
        let config: Self = toml::from_str(s)?;
        config.validate()?;
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml_str(&text)
    }

    pub fn to_toml_string(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))
    }

    pub fn validate(&self) -> Result<()> {
        let s = &self.sampling;
        for (name, value) in [
            ("sampling.cpu_secs", s.cpu_secs),
            ("sampling.memory_secs", s.memory_secs),
            ("sampling.temperature_secs", s.temperature_secs),
            ("sampling.gpu_secs", s.gpu_secs),
            ("sampling.disk_secs", s.disk_secs),
            ("sampling.process_secs", s.process_secs),
            ("sampling.smart_secs", s.smart_secs),
            ("sampling.driver_inventory_secs", s.driver_inventory_secs),
            ("sampling.heartbeat_secs", s.heartbeat_secs),
        ] {
            if value == 0 {
                return Err(Error::Config(format!("{name} must be at least 1 second")));
            }
        }
        check(
            (1..=100).contains(&s.process_top_n),
            "sampling.process_top_n must be between 1 and 100",
        )?;
        check(
            s.smart_secs >= 60,
            "sampling.smart_secs must be at least 60 seconds",
        )?;

        let e = &self.enhanced;
        check(e.sample_secs >= 1, "enhanced.sample_secs must be at least 1")?;
        check(
            (1..=3600).contains(&e.duration_secs),
            "enhanced.duration_secs must be between 1 and 3600",
        )?;

        let st = &self.storage;
        check(
            (16..=10_240).contains(&st.budget_mb),
            "storage.budget_mb must be between 16 and 10240",
        )?;
        check(
            (64..=65_536).contains(&st.queue_capacity),
            "storage.queue_capacity must be between 64 and 65536",
        )?;
        check(
            (1..=st.queue_capacity).contains(&st.batch_max_rows),
            "storage.batch_max_rows must be between 1 and storage.queue_capacity",
        )?;
        check(
            st.batch_max_delay_ms >= 100,
            "storage.batch_max_delay_ms must be at least 100",
        )?;
        check(
            st.raw_retention_hours >= 1,
            "storage.raw_retention_hours must be at least 1",
        )?;
        check(
            st.checkpoint_interval_secs >= 10,
            "storage.checkpoint_interval_secs must be at least 10",
        )?;
        check(
            // The emergency log needs room for 2 maximum-length (8 KiB) lines
            // in each of its 2 files.
            (64..=16_384).contains(&st.emergency_log_max_kb),
            "storage.emergency_log_max_kb must be between 64 and 16384",
        )?;

        let g = &self.governor;
        check(
            pct_in_range(g.max_cpu_pct),
            "governor.max_cpu_pct must be greater than 0 and at most 100",
        )?;
        check(
            g.max_working_set_mb >= 8,
            "governor.max_working_set_mb must be at least 8",
        )?;
        check(
            g.evaluation_secs >= 5,
            "governor.evaluation_secs must be at least 5",
        )?;

        let a = &self.analysis;
        check(
            (1..=240).contains(&a.pre_incident_minutes),
            "analysis.pre_incident_minutes must be between 1 and 240",
        )?;
        check(
            (1..=120).contains(&a.post_incident_minutes),
            "analysis.post_incident_minutes must be between 1 and 120",
        )?;
        check(
            pct_in_range(a.defer_when_cpu_above_pct),
            "analysis.defer_when_cpu_above_pct must be greater than 0 and at most 100",
        )?;

        check(
            self.events.backfill_days <= 365,
            "events.backfill_days must be at most 365",
        )?;
        check(
            (30..=3600).contains(&self.dumps.analysis_timeout_secs),
            "dumps.analysis_timeout_secs must be between 30 and 3600",
        )?;

        check(
            LOG_LEVELS.contains(&self.logging.level.as_str()),
            "logging.level must be one of error, warn, info, debug, trace",
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT_TOML: &str = include_str!("../../../config/default.toml");

    #[test]
    fn default_is_valid() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn shipped_default_toml_matches_code_defaults() {
        let parsed = Config::from_toml_str(DEFAULT_TOML).unwrap();
        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn empty_document_uses_defaults() {
        assert_eq!(Config::from_toml_str("").unwrap(), Config::default());
    }

    #[test]
    fn partial_document_overrides_only_given_keys() {
        let c = Config::from_toml_str("[sampling]\ncpu_secs = 2\n").unwrap();
        assert_eq!(c.sampling.cpu_secs, 2);
        assert_eq!(c.sampling.memory_secs, 5);
    }

    #[test]
    fn zero_interval_is_rejected() {
        let err = Config::from_toml_str("[sampling]\ncpu_secs = 0\n").unwrap_err();
        assert!(err.to_string().contains("sampling.cpu_secs"));
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(Config::from_toml_str("[sampling]\ncpu_seconds = 5\n").is_err());
        assert!(Config::from_toml_str("[network]\nenabled = true\n").is_err());
    }

    #[test]
    fn unsupported_external_provider_is_rejected() {
        assert!(Config::from_toml_str("[sensors]\nexternal_provider = \"other\"\n").is_err());
    }

    #[test]
    fn invalid_governor_budget_is_rejected() {
        assert!(Config::from_toml_str("[governor]\nmax_cpu_pct = 0.0\n").is_err());
        assert!(Config::from_toml_str("[governor]\nmax_cpu_pct = 150.0\n").is_err());
    }

    #[test]
    fn events_and_dumps_are_validated() {
        assert!(Config::from_toml_str("[events]\nbackfill_days = 400\n").is_err());
        assert!(Config::from_toml_str("[dumps]\nanalysis_timeout_secs = 5\n").is_err());
        let c = Config::from_toml_str("[events]\nbackfill_days = 0\n").unwrap();
        assert_eq!(c.events.backfill_days, 0);
        assert!(!Config::default().dumps.allow_symbol_server);
    }

    #[test]
    fn serialization_round_trips() {
        let c = Config {
            storage: StorageConfig {
                data_dir: Some(PathBuf::from(r"D:\CrashLensData")),
                ..StorageConfig::default()
            },
            ..Config::default()
        };
        let text = c.to_toml_string().unwrap();
        assert_eq!(Config::from_toml_str(&text).unwrap(), c);
    }
}
