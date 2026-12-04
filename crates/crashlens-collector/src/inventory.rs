//! Hardware and driver inventory (Phase 6), from read-only registry values
//! and the loaded-driver list. No WMI, no serial numbers.

use crashlens_core::reading::Reading;
use crashlens_platform_windows::system::{self, Hive, RegValue};
use serde_json::{json, Value};

/// One inventory item: component (as stored in `hardware_inventory`), a
/// name and properties.
#[derive(Debug, Clone, PartialEq)]
pub struct HardwareItem {
    pub component: &'static str,
    pub name: String,
    pub properties: Value,
}

fn reg_text(key: &str, value: &str) -> Option<String> {
    match system::registry_value(Hive::LocalMachine, key, value) {
        Reading::Available { value: RegValue::String(s) } if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Reading::Available { value: RegValue::Dword(v) } => Some(v.to_string()),
        _ => None,
    }
}

const CPU_KEY: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
const BIOS_KEY: &str = r"HARDWARE\DESCRIPTION\System\BIOS";

/// CPU, board, BIOS, memory and OS. Items whose values cannot be read are
/// left out (the sensor-provider entries record what is unavailable).
pub fn hardware() -> Vec<HardwareItem> {
    let mut out = Vec::new();
    if let Some(name) = reg_text(CPU_KEY, "ProcessorNameString") {
        out.push(HardwareItem {
            component: "cpu",
            name,
            properties: json!({
                "vendor": reg_text(CPU_KEY, "VendorIdentifier"),
                "identifier": reg_text(CPU_KEY, "Identifier"),
                "nominal_mhz": reg_text(CPU_KEY, "~MHz"),
                "logical_processors": system::logical_processors(),
            }),
        });
    }
    let board_maker = reg_text(BIOS_KEY, "BaseBoardManufacturer");
    let board = reg_text(BIOS_KEY, "BaseBoardProduct");
    if board.is_some() || board_maker.is_some() {
        out.push(HardwareItem {
            component: "motherboard",
            name: format!("{} {}", board_maker.clone().unwrap_or_default(), board.clone().unwrap_or_default()).trim().to_owned(),
            properties: json!({
                "manufacturer": board_maker,
                "product": board,
                "system_manufacturer": reg_text(BIOS_KEY, "SystemManufacturer"),
                "system_product": reg_text(BIOS_KEY, "SystemProductName"),
            }),
        });
    }
    if let Some(version) = reg_text(BIOS_KEY, "BIOSVersion") {
        out.push(HardwareItem {
            component: "bios",
            name: version,
            properties: json!({
                "vendor": reg_text(BIOS_KEY, "BIOSVendor"),
                "release_date": reg_text(BIOS_KEY, "BIOSReleaseDate"),
            }),
        });
    }
    if let Some(m) = crashlens_platform_windows::memory_status().value() {
        out.push(HardwareItem {
            component: "memory",
            name: format!("{} MB", m.total_physical_bytes / (1024 * 1024)),
            properties: json!({ "total_bytes": m.total_physical_bytes }),
        });
    }
    if let Some(os) = system::os_description().into_value() {
        out.push(HardwareItem { component: "os", name: os, properties: json!({}) });
    }
    out
}

/// Records which optional providers are usable, with the reason when not.
pub fn provider_item(name: &str, available: bool, reason: Option<String>) -> HardwareItem {
    HardwareItem {
        component: "sensor_provider",
        name: name.to_owned(),
        properties: json!({ "available": available, "reason": reason }),
    }
}

/// A loaded driver as an inventory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverItem {
    pub name: String,
    pub version: Option<String>,
    /// File date (UTC, `YYYY-MM-DD`).
    pub date: Option<String>,
}

pub fn drivers() -> Reading<Vec<DriverItem>> {
    system::loaded_drivers().map(|list| {
        list.into_iter()
            .map(|d| DriverItem {
                name: d.name,
                version: d.version,
                date: d
                    .modified_utc_ms
                    .map(|ms| crashlens_core::time::UtcMillis(ms).to_utc_string()[..10].to_owned()),
            })
            .collect()
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn inventory_has_cpu_and_os_without_serials() {
        let items = hardware();
        assert!(items.iter().any(|i| i.component == "cpu"));
        assert!(items.iter().any(|i| i.component == "os"));
        for i in &items {
            let text = i.properties.to_string().to_ascii_lowercase();
            assert!(!text.contains("serial"), "{text}");
        }
        let d = drivers();
        assert!(d.value().unwrap().iter().any(|d| d.name.eq_ignore_ascii_case("ntoskrnl.exe")));
    }
}
