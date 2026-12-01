//! One maintenance pass: aggregation and retention, then budget
//! enforcement with WAL checkpointing. Runs on the writer thread.

use crate::budget::{self, BudgetPolicy, BudgetReport};
use crate::retention::{self, RetentionPolicy};
use crate::{Database, Result};
use crashlens_core::config::Config;
use crashlens_core::time::UtcMillis;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaintenancePolicy {
    pub retention: RetentionPolicy,
    pub budget: BudgetPolicy,
}

impl MaintenancePolicy {
    pub fn from_config(config: &Config) -> Self {
        Self {
            retention: RetentionPolicy::from_config(config),
            budget: BudgetPolicy::from_config(config),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MaintenanceReport {
    /// Aggregate rows created.
    pub aggregated_rows: u64,
    /// Rows removed by age-based retention.
    pub pruned_rows: u64,
    pub budget: BudgetReport,
}

pub fn run(db: &mut Database, policy: &MaintenancePolicy, now: UtcMillis) -> Result<MaintenanceReport> {
    let retention = retention::run(&mut db.conn, &policy.retention, now)?;
    let budget = budget::enforce(db, &policy.budget, &policy.retention, now)?;
    Ok(MaintenanceReport {
        aggregated_rows: retention.aggregated_rows,
        pruned_rows: retention.pruned_rows,
        budget,
    })
}
