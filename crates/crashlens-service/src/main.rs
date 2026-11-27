//! CrashLens monitoring service.
//!
//! Current state: only `--check` works. It validates the configuration,
//! opens and migrates the database, and runs an integrity check.
//! Continuous monitoring and Windows service registration are not
//! implemented yet (PROJECT_PLAN.md, Phases 4, 5 and 8).

#![forbid(unsafe_code)]

use crashlens_core::config::Config;
use crashlens_core::paths;
use crashlens_storage::{Database, IntegrityStatus};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use tracing_subscriber::EnvFilter;

const USAGE: &str = "\
Usage: crashlens-service [OPTIONS]

Options:
  --check              Validate configuration and database, then exit
  --config <PATH>      Configuration file (default: built-in defaults)
  --data-dir <PATH>    Data directory (default: %ProgramData%\\CrashLens)
  -h, --help           Show this help
";

#[derive(Debug, Default)]
struct Args {
    config: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    check: bool,
    help: bool,
}

fn parse_args(mut it: impl Iterator<Item = OsString>) -> Result<Args, String> {
    let mut args = Args::default();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--check") => args.check = true,
            Some("--config") => {
                args.config = Some(it.next().ok_or("--config requires a path")?.into());
            }
            Some("--data-dir") => {
                args.data_dir = Some(it.next().ok_or("--data-dir requires a path")?.into());
            }
            Some("-h" | "--help") => args.help = true,
            _ => return Err(format!("unrecognized argument: {}", arg.to_string_lossy())),
        }
    }
    Ok(args)
}

fn init_logging(level: &str) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

fn load_config(args: &Args) -> Result<Config, String> {
    match &args.config {
        Some(path) => Config::load(path).map_err(|e| e.to_string()),
        None => {
            let config = Config::default();
            config.validate().map_err(|e| e.to_string())?;
            Ok(config)
        }
    }
}

fn run_check(args: &Args, config: &Config) -> Result<(), String> {
    let data_dir = args
        .data_dir
        .clone()
        .unwrap_or_else(|| paths::resolve_data_dir(&config.storage));
    let db_path = paths::database_path(&data_dir);
    tracing::info!(path = %db_path.display(), "opening database");

    let mut db = Database::open_writer(&db_path).map_err(|e| e.to_string())?;
    let report = db.migrate().map_err(|e| e.to_string())?;
    let integrity = db.quick_check().map_err(|e| e.to_string())?;
    let sizes = db.file_sizes();

    println!("CrashLens service check (version {})", crashlens_core::VERSION);
    println!("  configuration:  ok");
    println!("  database:       {}", db_path.display());
    println!(
        "  schema version: {} (applied this run: {:?})",
        report.to_version(),
        report.applied
    );
    println!("  journal mode:   {}", db.journal_mode().map_err(|e| e.to_string())?);
    println!(
        "  files:          db {} B, wal {} B, shm {} B (budget {} MB)",
        sizes.db_bytes, sizes.wal_bytes, sizes.shm_bytes, config.storage.budget_mb
    );
    match integrity {
        IntegrityStatus::Ok => {
            println!("  integrity:      ok");
            Ok(())
        }
        IntegrityStatus::Problems(p) => Err(format!("integrity check failed: {p}")),
    }
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            return ExitCode::from(64);
        }
    };
    if args.help {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }

    let config = match load_config(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(78);
        }
    };
    init_logging(&config.logging.level);

    if args.check {
        return match run_check(&args, &config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                tracing::error!("{e}");
                ExitCode::FAILURE
            }
        };
    }

    tracing::error!(
        "continuous monitoring is not implemented yet (see PROJECT_PLAN.md, Phases 4, 5 and 8); \
         use --check"
    );
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os<'a>(args: &'a [&'a str]) -> impl Iterator<Item = OsString> + 'a {
        args.iter().map(OsString::from)
    }

    #[test]
    fn parses_known_flags() {
        let a = parse_args(os(&["--check", "--config", "c.toml", "--data-dir", "d"])).unwrap();
        assert!(a.check);
        assert_eq!(a.config, Some(PathBuf::from("c.toml")));
        assert_eq!(a.data_dir, Some(PathBuf::from("d")));
    }

    #[test]
    fn rejects_unknown_and_incomplete_flags() {
        assert!(parse_args(os(&["--install"])).is_err());
        assert!(parse_args(os(&["--config"])).is_err());
    }

    #[test]
    fn check_creates_and_validates_a_database() {
        let dir = tempfile_dir();
        let args = Args {
            data_dir: Some(dir.clone()),
            check: true,
            ..Args::default()
        };
        run_check(&args, &Config::default()).unwrap();
        assert!(paths::database_path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempfile_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "crashlens-service-test-{}",
            crashlens_core::ids::ServiceSessionId::new()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
