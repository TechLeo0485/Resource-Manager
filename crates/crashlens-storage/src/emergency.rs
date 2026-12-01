//! Bounded, append-only emergency log.
//!
//! Critical records go here when they cannot reach the database (full
//! queue, database unavailable, or a rejected row). Disk use is capped: the
//! active file rotates to `<name>.1` at half the cap, and the previous `.1`
//! is deleted, so the two files together never exceed `max_bytes`. Each line
//! is synced to disk before `append` returns.
//!
//! For replay ([`crate::replay`]), [`EmergencyLog::take_pending`] renames the
//! current files to `<name>.replay.0` (older) and `<name>.replay.1`, so new
//! appends start a fresh file while the old ones are being applied. Pending
//! replay files are therefore at most another `max_bytes`.

use crate::records::truncate_utf8;
use crate::sidecar;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// Longest line written, in bytes (excluding the newline).
pub const MAX_LINE_BYTES: usize = 8192;
/// Smallest accepted cap: each of the two files must hold at least two
/// maximum-length lines.
pub const MIN_EMERGENCY_LOG_BYTES: u64 = 4 * MAX_LINE_BYTES as u64 + 4;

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

    /// Replay file `index` (0 = older, 1 = newer).
    pub fn replay_path(&self, index: u8) -> PathBuf {
        sidecar(&self.path, &format!(".replay.{index}"))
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
            remove_if_exists(&backup)?;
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

    /// Returns the files to replay, oldest first. If replay files from an
    /// earlier, unfinished replay exist, only those are returned. Otherwise
    /// the current files are renamed to replay files, so appends made from
    /// now on go to a fresh file.
    pub fn take_pending(&self) -> io::Result<Vec<PathBuf>> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut pending: Vec<PathBuf> = (0..2)
            .map(|i| self.replay_path(i))
            .filter(|p| p.exists())
            .collect();
        if pending.is_empty() {
            for (source, index) in [(self.backup_path(), 0), (self.path.clone(), 1)] {
                if source.exists() {
                    let target = self.replay_path(index);
                    fs::rename(&source, &target)?;
                    pending.push(target);
                }
            }
        }
        Ok(pending)
    }

    /// Combined size of the active, rotated and pending replay files.
    pub fn total_bytes(&self) -> u64 {
        file_len(&self.path)
            + file_len(&self.backup_path())
            + file_len(&self.replay_path(0))
            + file_len(&self.replay_path(1))
    }
}

pub(crate) fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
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
        let cap = 65_536;
        let log = EmergencyLog::new(dir.path().join("emergency.log"), cap);
        let line = "x".repeat(300);
        for i in 0..2000 {
            log.append(&format!("{i} {line}")).unwrap();
            assert!(log.total_bytes() <= cap, "cap exceeded at line {i}");
        }
        let active = fs::read_to_string(log.path()).unwrap();
        assert!(active.contains("1999 "), "newest line must be kept");
    }

    #[test]
    fn control_characters_are_neutralized_and_lines_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let log = EmergencyLog::new(dir.path().join("e.log"), 1 << 20);
        log.append("first\nsecond\r\tthird").unwrap();
        log.append(&"y".repeat(MAX_LINE_BYTES + 5000)).unwrap();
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
        for _ in 0..10 {
            log.append(&"z".repeat(MAX_LINE_BYTES)).unwrap();
            assert!(log.total_bytes() <= MIN_EMERGENCY_LOG_BYTES);
        }
    }

    #[test]
    fn creates_missing_directories() {
        let dir = tempfile::tempdir().unwrap();
        let log = EmergencyLog::new(dir.path().join("a").join("b").join("e.log"), 8192);
        log.append("hello").unwrap();
        assert!(log.path().exists());
    }

    #[test]
    fn take_pending_hands_over_files_and_appends_start_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let log = EmergencyLog::new(dir.path().join("e.log"), MIN_EMERGENCY_LOG_BYTES);
        // Enough to rotate once, so both .1 and the active file exist.
        for i in 0..6 {
            log.append(&format!("{i} {}", "q".repeat(MAX_LINE_BYTES - 10))).unwrap();
        }
        assert!(log.backup_path().exists());
        let pending = log.take_pending().unwrap();
        assert_eq!(pending, vec![log.replay_path(0), log.replay_path(1)]);
        assert!(!log.path().exists() && !log.backup_path().exists());

        log.append("new").unwrap();
        assert_eq!(fs::read_to_string(log.path()).unwrap(), "new\n");
        // Unfinished replay files take precedence; the new file waits.
        assert_eq!(log.take_pending().unwrap(), pending);
        assert!(log.path().exists());
    }

    #[test]
    fn take_pending_with_nothing_to_replay_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let log = EmergencyLog::new(dir.path().join("e.log"), 8192);
        assert!(log.take_pending().unwrap().is_empty());
    }
}
