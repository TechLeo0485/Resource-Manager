//! A measured value, or an explicit statement of why it is unavailable.
//!
//! CrashLens never fabricates readings. Every metric that may be missing on
//! some hardware is a [`Reading`], and the unavailable case carries a reason
//! that is shown to the user.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Reading<T> {
    Available { value: T },
    Unavailable { reason: UnavailableReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableKind {
    /// The hardware does not expose this sensor.
    NotSupportedByHardware,
    /// No supported Windows API provides this value.
    NotSupportedByPlatformApi,
    /// The value needs administrator or SYSTEM privileges.
    RequiresElevation,
    /// The optional provider that supplies the value is disabled.
    ProviderDisabled,
    /// The provider failed; the detail holds the error.
    ProviderError,
    /// No sample has been taken yet.
    NotYetSampled,
    /// The storage controller or driver blocks the query (e.g. RAID mode).
    BlockedByController,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnavailableReason {
    pub kind: UnavailableKind,
    pub detail: String,
}

impl<T> Reading<T> {
    pub fn available(value: T) -> Self {
        Self::Available { value }
    }

    pub fn unavailable(kind: UnavailableKind, detail: impl Into<String>) -> Self {
        Self::Unavailable {
            reason: UnavailableReason {
                kind,
                detail: detail.into(),
            },
        }
    }

    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Available { value } => Some(value),
            Self::Unavailable { .. } => None,
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }

    pub fn into_value(self) -> Option<T> {
        match self {
            Self::Available { value } => Some(value),
            Self::Unavailable { .. } => None,
        }
    }

    /// The reason text for an unavailable reading (`"<kind>: <detail>"`),
    /// as stored in `unavailable_reason` columns.
    pub fn unavailable_text(&self) -> Option<String> {
        match self {
            Self::Available { .. } => None,
            Self::Unavailable { reason } => Some(format!("{:?}: {}", reason.kind, reason.detail)),
        }
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Reading<U> {
        match self {
            Self::Available { value } => Reading::Available { value: f(value) },
            Self::Unavailable { reason } => Reading::Unavailable { reason },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_has_no_value_and_keeps_reason() {
        let r: Reading<f64> = Reading::unavailable(UnavailableKind::RequiresElevation, "MSR access");
        assert!(r.value().is_none());
        assert!(!r.is_available());
        match r.map(|v| v * 2.0) {
            Reading::Unavailable { reason } => {
                assert_eq!(reason.kind, UnavailableKind::RequiresElevation);
                assert_eq!(reason.detail, "MSR access");
            }
            Reading::Available { .. } => panic!("map must not invent a value"),
        }
    }

    #[test]
    fn available_maps_value() {
        let r = Reading::available(21_u32).map(|v| v * 2);
        assert_eq!(r.value(), Some(&42));
    }
}
