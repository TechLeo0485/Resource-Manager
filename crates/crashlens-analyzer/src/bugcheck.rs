//! Bug check codes: names and the hypotheses they point to
//! (`docs/DIAGNOSTIC_RULES.md`, rule `R-BUGCHECK`).

use crate::{weight, RootCause};

/// The `0x1000_0000` flag marks a variant that maps like its base code.
pub const VARIANT_FLAG: u32 = 0x1000_0000;

pub const WHEA_UNCORRECTABLE_ERROR: u32 = 0x124;

/// Base code without the variant flag.
pub fn normalize(code: u32) -> u32 {
    code & !VARIANT_FLAG
}

/// Symbolic name of a bug check code, when known.
pub fn name(code: u32) -> Option<&'static str> {
    Some(match normalize(code) {
        0x0A => "IRQL_NOT_LESS_OR_EQUAL",
        0x19 => "BAD_POOL_HEADER",
        0x1A => "MEMORY_MANAGEMENT",
        0x1E => "KMODE_EXCEPTION_NOT_HANDLED",
        0x3B => "SYSTEM_SERVICE_EXCEPTION",
        0x50 => "PAGE_FAULT_IN_NONPAGED_AREA",
        0x7A => "KERNEL_DATA_INPAGE_ERROR",
        0x7E => "SYSTEM_THREAD_EXCEPTION_NOT_HANDLED",
        0x9F => "DRIVER_POWER_STATE_FAILURE",
        0xD1 => "DRIVER_IRQL_NOT_LESS_OR_EQUAL",
        0xEF => "CRITICAL_PROCESS_DIED",
        0xF4 => "CRITICAL_OBJECT_TERMINATION",
        0x101 => "CLOCK_WATCHDOG_TIMEOUT",
        0x116 => "VIDEO_TDR_FAILURE",
        0x119 => "VIDEO_SCHEDULER_INTERNAL_ERROR",
        0x124 => "WHEA_UNCORRECTABLE_ERROR",
        0x133 => "DPC_WATCHDOG_VIOLATION",
        0x139 => "KERNEL_SECURITY_CHECK_FAILURE",
        0x154 => "UNEXPECTED_STORE_EXCEPTION",
        _ => return None,
    })
}

/// Hypotheses and weights for a bug check. Empty for unknown codes and for
/// 0x124, which `R-WHEA-FATAL` handles.
pub fn hypotheses(code: u32) -> &'static [(RootCause, f64)] {
    use RootCause as C;
    const M: f64 = weight::MODERATE;
    const W: f64 = weight::WEAK;
    match normalize(code) {
        0x0A | 0x19 | 0x50 | 0x139 => &[(C::DriverIncompatibility, M), (C::RamInstability, W)],
        0x1A => &[(C::RamInstability, M), (C::DriverIncompatibility, W)],
        0x1E | 0x7E | 0x9F | 0xD1 => &[(C::DriverIncompatibility, M)],
        0x3B => &[(C::DriverIncompatibility, M), (C::GraphicsDriver, W)],
        0x7A => &[(C::StorageFailure, M), (C::StorageController, M)],
        0xEF => &[(C::WindowsKernel, W), (C::StorageFailure, W)],
        0xF4 | 0x154 => &[(C::StorageFailure, M)],
        0x101 => &[(C::CpuInstability, M)],
        0x116 => &[(C::GraphicsDriver, M), (C::GpuInstability, M)],
        0x119 => &[(C::GraphicsDriver, M)],
        0x133 => &[(C::DriverIncompatibility, M), (C::StorageController, W)],
        _ => &[],
    }
}

/// Display form, e.g. `0x00000124 (WHEA_UNCORRECTABLE_ERROR)`.
pub fn describe(code: u32) -> String {
    match name(code) {
        Some(n) => format!("0x{code:08X} ({n})"),
        None => format!("0x{code:08X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_map_like_base_codes() {
        assert_eq!(hypotheses(0x1000_007E), hypotheses(0x7E));
        assert_eq!(name(0x1000_008E), None);
        assert_eq!(name(0x1000_000A), Some("IRQL_NOT_LESS_OR_EQUAL"));
    }

    #[test]
    fn whea_is_left_to_its_rule() {
        assert!(hypotheses(WHEA_UNCORRECTABLE_ERROR).is_empty());
        assert_eq!(describe(0x124), "0x00000124 (WHEA_UNCORRECTABLE_ERROR)");
    }
}
