//! `crashlens` command-line interface.
//!
//! Every command here is local and read-only, except `db init`, which
//! creates a database at the path you give it.

#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use crashlens_core::config::Config;
use crashlens_core::events::WATCHED_EVENTS;
use crashlens_core::reading::Reading;
use crashlens_storage::{Database, IntegrityStatus};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "crashlens", version, about = "CrashLens command-line interface")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Configuration commands.
    Config {
        #[command(subcommand)]
        action: ConfigCommand,
    },
    /// Database commands.
    Db {
        #[command(subcommand)]
        action: DbCommand,
    },
    /// Print a one-off uptime and memory reading.
    Snapshot,
    /// List the Windows events CrashLens watches (channel, provider, ID).
    Events,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Print the built-in default configuration as TOML.
    Defaults,
    /// Validate a configuration file.
    Validate { path: PathBuf },
}

#[derive(Subcommand)]
enum DbCommand {
    /// Create (or upgrade) a database at the given path.
    Init {
        #[arg(long)]
        db: PathBuf,
    },
    /// Show schema version, journal mode, size and integrity (read-only).
    Status {
        #[arg(long)]
        db: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<(), String> {
    match command {
        Command::Config { action } => match action {
            ConfigCommand::Defaults => {
                print!("{}", Config::default().to_toml_string().map_err(|e| e.to_string())?);
                Ok(())
            }
            ConfigCommand::Validate { path } => {
                Config::load(&path).map_err(|e| e.to_string())?;
                println!("{}: valid", path.display());
                Ok(())
            }
        },
        Command::Db { action } => match action {
            DbCommand::Init { db } => {
                let mut database = Database::open_writer(&db).map_err(|e| e.to_string())?;
                let report = database.migrate().map_err(|e| e.to_string())?;
                println!(
                    "{}: schema version {} (applied {:?})",
                    db.display(),
                    report.to_version(),
                    report.applied
                );
                Ok(())
            }
            DbCommand::Status { db } => db_status(&db),
        },
        Command::Snapshot => {
            snapshot();
            Ok(())
        }
        Command::Events => {
            for e in WATCHED_EVENTS {
                println!(
                    "{:<12} {:<48} {:>6}  {:<20} {}",
                    e.key.channel,
                    e.key.provider,
                    e.key.event_id,
                    e.category.as_str(),
                    e.description
                );
            }
            Ok(())
        }
    }
}

fn db_status(path: &std::path::Path) -> Result<(), String> {
    let db = Database::open_read_only(path).map_err(|e| e.to_string())?;
    let sizes = db.file_sizes();
    println!("database:       {}", path.display());
    println!("schema version: {}", db.schema_version().map_err(|e| e.to_string())?);
    println!("journal mode:   {}", db.journal_mode().map_err(|e| e.to_string())?);
    println!(
        "files:          db {} B, wal {} B, shm {} B, total {} B",
        sizes.db_bytes,
        sizes.wal_bytes,
        sizes.shm_bytes,
        sizes.total()
    );
    match db.quick_check().map_err(|e| e.to_string())? {
        IntegrityStatus::Ok => println!("integrity:      ok"),
        IntegrityStatus::Problems(p) => println!("integrity:      PROBLEMS: {p}"),
    }
    Ok(())
}

fn snapshot() {
    match crashlens_platform_windows::uptime_ms() {
        Reading::Available { value } => println!("uptime:            {:.1} h", value as f64 / 3_600_000.0),
        Reading::Unavailable { reason } => {
            println!("uptime:            unavailable ({:?}: {})", reason.kind, reason.detail)
        }
    }
    match crashlens_platform_windows::memory_status() {
        Reading::Available { value: m } => {
            const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
            println!("memory total:      {:.1} GiB", m.total_physical_bytes as f64 / GIB);
            println!("memory available:  {:.1} GiB", m.available_physical_bytes as f64 / GIB);
            println!("memory load:       {} %", m.memory_load_pct);
            println!(
                "commit:            {:.1} / {:.1} GiB",
                m.commit_used_bytes() as f64 / GIB,
                m.commit_limit_bytes as f64 / GIB
            );
        }
        Reading::Unavailable { reason } => {
            println!("memory:            unavailable ({:?}: {})", reason.kind, reason.detail)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
