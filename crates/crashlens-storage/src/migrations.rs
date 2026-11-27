//! Versioned, append-only schema migrations.

use crate::{Result, StorageError};
use crashlens_core::time::UtcMillis;
use rusqlite::{params, Connection};

pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// All migrations in ascending version order. Append only.
pub const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "initial_schema",
    sql: include_str!("../../../migrations/0001_initial_schema.sql"),
}];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub from_version: i64,
    pub applied: Vec<i64>,
}

impl MigrationReport {
    pub fn to_version(&self) -> i64 {
        self.applied.last().copied().unwrap_or(self.from_version)
    }
}

pub fn latest_version() -> i64 {
    MIGRATIONS.last().map_or(0, |m| m.version)
}

/// FNV-1a 64-bit checksum. Detects accidental edits to shipped migrations;
/// it is not a security measure.
pub fn checksum(sql: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in sql.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

const CREATE_MIGRATIONS_TABLE: &str = "
CREATE TABLE IF NOT EXISTS schema_migrations (
    version        INTEGER PRIMARY KEY,
    name           TEXT    NOT NULL,
    checksum       TEXT    NOT NULL,
    applied_utc_ms INTEGER NOT NULL
) STRICT;";

pub(crate) fn current_version(conn: &Connection) -> Result<i64> {
    conn.execute_batch(CREATE_MIGRATIONS_TABLE)?;
    let v: Option<i64> =
        conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r.get(0))?;
    Ok(v.unwrap_or(0))
}

fn applied_migrations(conn: &Connection) -> Result<Vec<(i64, String, String)>> {
    let mut stmt =
        conn.prepare("SELECT version, name, checksum FROM schema_migrations ORDER BY version")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Applies pending migrations, each in its own transaction. A failure
/// leaves the database at the last fully applied version.
pub(crate) fn apply(conn: &mut Connection) -> Result<MigrationReport> {
    conn.execute_batch(CREATE_MIGRATIONS_TABLE)?;

    let applied = applied_migrations(conn)?;

    let from_version = applied.last().map_or(0, |a| a.0);
    if from_version > latest_version() {
        return Err(StorageError::SchemaTooNew {
            found: from_version,
            supported: latest_version(),
        });
    }

    for (version, name, stored) in &applied {
        if let Some(m) = MIGRATIONS.iter().find(|m| m.version == *version) {
            let current = checksum(m.sql);
            if &current != stored {
                return Err(StorageError::MigrationChecksumMismatch {
                    version: *version,
                    name: name.clone(),
                    stored: stored.clone(),
                    current,
                });
            }
        }
    }

    let mut report = MigrationReport {
        from_version,
        applied: Vec::new(),
    };
    for m in MIGRATIONS.iter().filter(|m| m.version > from_version) {
        let tx = conn.transaction()?;
        tx.execute_batch(m.sql)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, checksum, applied_utc_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![m.version, m.name, checksum(m.sql), UtcMillis::now().as_i64()],
        )?;
        tx.commit()?;
        tracing::info!(version = m.version, name = m.name, "applied migration");
        report.applied.push(m.version);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_strictly_increasing() {
        for pair in MIGRATIONS.windows(2) {
            assert!(pair[0].version < pair[1].version);
        }
        assert_eq!(MIGRATIONS.first().map(|m| m.version), Some(1));
    }

    #[test]
    fn checksum_is_stable_and_sensitive() {
        assert_eq!(checksum("abc"), checksum("abc"));
        assert_ne!(checksum("abc"), checksum("abd"));
        assert_eq!(checksum("").len(), 16);
    }
}
