//! Bounded, append-only emergency log.
//!
//! Critical records go here when they cannot reach the database (full
//! queue, database unavailable, or a rejected row). Total disk use is
//! capped: the active file rotates to `<name>.1` at half the cap, and the
//! previous `.1` is deleted, so the two files together never exceed
//! `max_bytes`. Each line is synced to disk before `append` returns.
//!
//! Replaying the log into the database is a later Phase 2 step.

use crate::records::truncate_utf8;
use crate::sidecar;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// Smallest accepted cap, so that at least one line always fits.
pub const MIN_EMERGENCY_LOG_BYTES: u64 = 4096;
/// Longest line written, in bytes (excluding the newline).
pub const MAX_LINE_BYTES: usize = 1024;

#[derive(Debug)]
pub struct EmergencyLog {
    path: PathBuf,
    max_bytes: u64,
    lock: Mutex<()>,
}

impl EmergencyLog {
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        Self {
            path,
            max_bytes: max_bytes.max(MIN_EMERGENCY_LOG_BYTES),
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn backup_path(&self) -> PathBuf {
        sidecar(&self.path, ".1")
    }

    /// Appends one line. Control characters are replaced with spaces and the
    /// line is truncated to `MAX_LINE_BYTES`.
    pub fn append(&self, line: &str) -> io::Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);

        let clean: String = line
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let clean = truncate_utf8(&clean, MAX_LINE_BYTES);
        let needed = clean.len() as u64 + 1;

        let half = self.max_bytes / 2;
        let current = file_len(&self.path);
        if current > 0 && current + needed > half {
            let backup = self.backup_path();
            match fs::remove_file(&backup) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            fs::rename(&self.path, &backup)?;
        }

        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(clean.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_data()
    }

    /// Combined size of the active and rotated files.
    pub fn total_bytes(&self) -> u64 {
        file_len(&self.path) + file_len(&self.backup_path())
    }
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn total_size_stays_within_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let log = EmergencyLog::new(dir.path().join("emergency.log"), 8192);
        let line = "x".repeat(100);
        for i in 0..1000 {
            log.append(&format!("{i} {line}")).unwrap();
            assert!(log.total_bytes() <= 8192, "cap exceeded at line {i}");
        }
        let active = fs::read_to_string(log.path()).unwrap();
        assert!(active.contains("999 "), "newest line must be kept");
    }

    #[test]
    fn control_characters_are_neutralized_and_lines_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let log = EmergencyLog::new(dir.path().join("e.log"), 65_536);
        log.append("first\nsecond\r\tthird").unwrap();
        log.append(&"y".repeat(5000)).unwrap();
        let text = fs::read_to_string(log.path()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "first second  third");
        assert_eq!(lines[1].len(), MAX_LINE_BYTES);
    }

    #[test]
    fn tiny_cap_is_raised_to_the_minimum() {
        let dir = tempfile::tempdir().unwrap();
        let log = EmergencyLog::new(dir.path().join("e.log"), 10);
        log.append(&"z".repeat(MAX_LINE_BYTES)).unwrap();
        assert!(log.total_bytes() <= MIN_EMERGENCY_LOG_BYTES);
    }

    #[test]
    fn creates_missing_directories() {
        let dir = tempfile::tempdir().unwrap();
        let log = EmergencyLog::new(dir.path().join("a").join("b").join("e.log"), 8192);
        log.append("hello").unwrap();
        assert!(log.path().exists());
    }
}
