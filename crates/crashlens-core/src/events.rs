//! Catalog of Windows events CrashLens watches.
//!
//! An event is identified by **channel, provider and event ID together**.
//! The same numeric ID means different things under different providers
//! (for example, ID 1001 under `Microsoft-Windows-WER-SystemErrorReporting`
//! is a bug check, but under `Windows Error Reporting` it is an application
//! fault report).
//!
//! This is the initial catalog. Provider names must be verified against the
//! target machine in Phase 3, and storage drivers used by RAID/RST
//! controllers (e.g. `iaStorAVC`, `iaStorVD`) still need to be added.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EventKey {
    pub channel: &'static str,
    pub provider: &'static str,
    pub event_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventCategory {
    BootShutdown,
    UnexpectedShutdown,
    BugCheck,
    HardwareError,
    DisplayDriver,
    Storage,
    ResourceExhaustion,
    ApplicationFailure,
    DriverChange,
    DumpFailure,
    PowerTransition,
    ServiceFailure,
}

impl EventCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BootShutdown => "boot_shutdown",
            Self::UnexpectedShutdown => "unexpected_shutdown",
            Self::BugCheck => "bug_check",
            Self::HardwareError => "hardware_error",
            Self::DisplayDriver => "display_driver",
            Self::Storage => "storage",
            Self::ResourceExhaustion => "resource_exhaustion",
            Self::ApplicationFailure => "application_failure",
            Self::DriverChange => "driver_change",
            Self::DumpFailure => "dump_failure",
            Self::PowerTransition => "power_transition",
            Self::ServiceFailure => "service_failure",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchedEvent {
    pub key: EventKey,
    pub category: EventCategory,
    pub description: &'static str,
}

const SYSTEM: &str = "System";
const APPLICATION: &str = "Application";

const fn w(
    channel: &'static str,
    provider: &'static str,
    event_id: u32,
    category: EventCategory,
    description: &'static str,
) -> WatchedEvent {
    WatchedEvent {
        key: EventKey {
            channel,
            provider,
            event_id,
        },
        category,
        description,
    }
}

use EventCategory as C;

pub const WATCHED_EVENTS: &[WatchedEvent] = &[
    // Boot, shutdown and unexpected shutdown
    w(SYSTEM, "Microsoft-Windows-Kernel-General", 12, C::BootShutdown, "Operating system started"),
    w(SYSTEM, "Microsoft-Windows-Kernel-General", 13, C::BootShutdown, "Operating system is shutting down"),
    w(SYSTEM, "EventLog", 6005, C::BootShutdown, "Event Log service started"),
    w(SYSTEM, "EventLog", 6006, C::BootShutdown, "Event Log service stopped (clean shutdown)"),
    w(SYSTEM, "EventLog", 6009, C::BootShutdown, "OS version recorded at boot"),
    w(SYSTEM, "User32", 1074, C::BootShutdown, "Shutdown or restart initiated by a process or user"),
    w(SYSTEM, "Microsoft-Windows-Kernel-Power", 41, C::UnexpectedShutdown, "System rebooted without cleanly shutting down first"),
    w(SYSTEM, "EventLog", 6008, C::UnexpectedShutdown, "The previous system shutdown was unexpected"),
    // Bug checks and dumps
    w(SYSTEM, "Microsoft-Windows-WER-SystemErrorReporting", 1001, C::BugCheck, "The computer rebooted from a bug check"),
    w(SYSTEM, "volmgr", 46, C::DumpFailure, "Crash dump initialization failed"),
    w(SYSTEM, "volmgr", 161, C::DumpFailure, "Dump file creation failed"),
    // Hardware errors (WHEA)
    w(SYSTEM, "Microsoft-Windows-WHEA-Logger", 1, C::HardwareError, "WHEA hardware error"),
    w(SYSTEM, "Microsoft-Windows-WHEA-Logger", 17, C::HardwareError, "WHEA corrected PCI Express error"),
    w(SYSTEM, "Microsoft-Windows-WHEA-Logger", 18, C::HardwareError, "WHEA fatal hardware error (machine check)"),
    w(SYSTEM, "Microsoft-Windows-WHEA-Logger", 19, C::HardwareError, "WHEA corrected hardware error"),
    w(SYSTEM, "Microsoft-Windows-WHEA-Logger", 20, C::HardwareError, "WHEA fatal hardware error"),
    w(SYSTEM, "Microsoft-Windows-WHEA-Logger", 46, C::HardwareError, "WHEA memory error"),
    w(SYSTEM, "Microsoft-Windows-WHEA-Logger", 47, C::HardwareError, "WHEA corrected memory error"),
    // Display driver
    w(SYSTEM, "Display", 4101, C::DisplayDriver, "Display driver stopped responding and recovered (TDR)"),
    // Storage
    w(SYSTEM, "disk", 7, C::Storage, "Device has a bad block"),
    w(SYSTEM, "disk", 11, C::Storage, "Controller error on disk"),
    w(SYSTEM, "disk", 51, C::Storage, "Error detected during a paging operation"),
    w(SYSTEM, "disk", 153, C::Storage, "IO operation retried"),
    w(SYSTEM, "Microsoft-Windows-Ntfs", 55, C::Storage, "File system structure corruption detected"),
    w(SYSTEM, "stornvme", 11, C::Storage, "NVMe controller error"),
    w(SYSTEM, "stornvme", 129, C::Storage, "NVMe reset issued to device"),
    w(SYSTEM, "storahci", 129, C::Storage, "AHCI reset issued to device"),
    // Resource exhaustion
    w(SYSTEM, "Microsoft-Windows-Resource-Exhaustion-Detector", 2004, C::ResourceExhaustion, "Low virtual memory condition"),
    // Drivers
    w(SYSTEM, "Microsoft-Windows-UserPnp", 20001, C::DriverChange, "Driver installation for a device"),
    w(SYSTEM, "Microsoft-Windows-UserPnp", 20003, C::DriverChange, "Driver service added for a device"),
    // Power transitions
    w(SYSTEM, "Microsoft-Windows-Kernel-Power", 42, C::PowerTransition, "System is entering sleep"),
    w(SYSTEM, "Microsoft-Windows-Kernel-Power", 107, C::PowerTransition, "System resumed from sleep"),
    w(SYSTEM, "Microsoft-Windows-Power-Troubleshooter", 1, C::PowerTransition, "System returned from a low power state"),
    // Services
    w(SYSTEM, "Service Control Manager", 7031, C::ServiceFailure, "Service terminated unexpectedly (recovery action taken)"),
    w(SYSTEM, "Service Control Manager", 7034, C::ServiceFailure, "Service terminated unexpectedly"),
    // Applications
    w(APPLICATION, "Application Error", 1000, C::ApplicationFailure, "Application crash"),
    w(APPLICATION, "Application Hang", 1002, C::ApplicationFailure, "Application hang"),
    w(APPLICATION, "Windows Error Reporting", 1001, C::ApplicationFailure, "Windows Error Reporting fault bucket"),
];

/// Finds the catalog entry for a received event. Windows channel and
/// provider names are case-insensitive.
pub fn lookup(channel: &str, provider: &str, event_id: u32) -> Option<&'static WatchedEvent> {
    WATCHED_EVENTS.iter().find(|e| {
        e.key.event_id == event_id
            && e.key.channel.eq_ignore_ascii_case(channel)
            && e.key.provider.eq_ignore_ascii_case(provider)
    })
}

/// Distinct channels that need a subscription.
pub fn channels() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for e in WATCHED_EVENTS {
        if !out.contains(&e.key.channel) {
            out.push(e.key.channel);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn keys_are_unique() {
        let mut seen = HashSet::new();
        for e in WATCHED_EVENTS {
            assert!(seen.insert(e.key), "duplicate catalog entry {:?}", e.key);
        }
    }

    #[test]
    fn identity_requires_provider_channel_and_id() {
        assert!(lookup("System", "Microsoft-Windows-Kernel-Power", 41).is_some());
        // Same ID, different provider: a different event.
        assert!(lookup("System", "EventLog", 41).is_none());
        // Same provider and ID, different channel.
        assert!(lookup("Application", "Microsoft-Windows-Kernel-Power", 41).is_none());
    }

    #[test]
    fn id_1001_depends_on_provider() {
        let bugcheck = lookup("System", "Microsoft-Windows-WER-SystemErrorReporting", 1001).unwrap();
        let wer = lookup("Application", "Windows Error Reporting", 1001).unwrap();
        assert_eq!(bugcheck.category, EventCategory::BugCheck);
        assert_eq!(wer.category, EventCategory::ApplicationFailure);
    }

    #[test]
    fn lookup_is_case_insensitive() {
        assert!(lookup("system", "eventlog", 6008).is_some());
    }

    #[test]
    fn channels_are_deduplicated() {
        let ch = channels();
        assert_eq!(ch, ["System", "Application"]);
    }
}
