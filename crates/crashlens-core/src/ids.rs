//! Opaque identifiers.

use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

/// Identifies one run of the monitoring service (process start to stop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ServiceSessionId(pub Uuid);

impl ServiceSessionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for ServiceSessionId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for ServiceSessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// Stable external identifier of a crash incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IncidentUid(pub Uuid);

impl IncidentUid {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for IncidentUid {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for IncidentUid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique() {
        assert_ne!(ServiceSessionId::new(), ServiceSessionId::new());
        assert_ne!(IncidentUid::new(), IncidentUid::new());
    }
}
