//! Runtime file locations.
//!
//! Default data directory: `%ProgramData%\CrashLens`. Restrictive ACLs are
//! applied by the service installer (Phase 8); see `docs/SECURITY.md`.

use crate::config::StorageConfig;
use std::path::{Path, PathBuf};

pub const APP_DIR_NAME: &str = "CrashLens";
pub const DB_FILE_NAME: &str = "crashlens.db";
pub const EMERGENCY_LOG_FILE_NAME: &str = "emergency.log";
/// Overrides the data directory (used by tests and development runs).
pub const DATA_DIR_ENV: &str = "CRASHLENS_DATA_DIR";

pub fn default_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(DATA_DIR_ENV) {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join(APP_DIR_NAME)
}

/// Configured data directory, or the default.
pub fn resolve_data_dir(storage: &StorageConfig) -> PathBuf {
    storage.data_dir.clone().unwrap_or_else(default_data_dir)
}

pub fn database_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DB_FILE_NAME)
}

pub fn emergency_log_path(data_dir: &Path) -> PathBuf {
    data_dir.join(EMERGENCY_LOG_FILE_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_dir_wins() {
        let storage = StorageConfig {
            data_dir: Some(PathBuf::from(r"D:\data")),
            ..StorageConfig::default()
        };
        assert_eq!(resolve_data_dir(&storage), PathBuf::from(r"D:\data"));
        assert_eq!(
            database_path(&resolve_data_dir(&storage)),
            PathBuf::from(r"D:\data").join(DB_FILE_NAME)
        );
    }
}
