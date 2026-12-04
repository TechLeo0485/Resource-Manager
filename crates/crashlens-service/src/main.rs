//! CrashLens monitoring service.
//!
//! * `--check` validates the configuration, opens and migrates the
//!   database, and runs an integrity check.
//! * `--console` runs the monitor in the foreground until Ctrl+C.
//! * `--service` runs under the Windows Service Control Manager. The
//!   service is installed only by the user, with
//!   `scripts/install-service.ps1`; this program never installs itself.
//!
//! Configuration: `--config <file>`, otherwise `<data dir>\config.toml` if
//! it exists (written by the dashboard's settings page), otherwise the
//! built-in defaults.

#![forbid(unsafe_code)]

mod detect;
mod events;
mod ipc_server;
mod runtime;

use crashlens_core::config::Config;
use crashlens_core::paths;
use crashlens_platform_windows::service::{run_service, stop_on_ctrl_c, StopSignal};
use crashlens_storage::{Database, IntegrityStatus};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

/// Name registered with the Service Control Manager.
pub const SERVICE_NAME: &str = "CrashLens";

const USAGE: &str = "\
Usage: crashlens-service <MODE> [OPTIONS]

Modes:
  --check              Validate configuration and database, then exit
  --console            Monitor in the foreground until Ctrl+C
  --service            Run as a Windows service (started by the SCM)

Options:
  --config <PATH>      Configuration file (default: <data dir>\\config.toml,
                       else built-in defaults)
  --data-dir <PATH>    Data directory (default: %ProgramData%\\CrashLens)
  -h, --help           Show this help
";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    None,
    Check,
    Console,
    Service,
}

#[derive(Debug, Default)]
struct Args {
    config: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    mode: Mode,
    help: bool,
}

fn set_mode(args: &mut Args, m: Mode) -> Result<(), String> {
    if args.mode != Mode::None && args.mode != m {
        return Err("choose only one of --check, --console and --service".to_owned());
    }
    args.mode = m;
    Ok(())
}

fn parse_args(mut it: impl Iterator<Item = OsString>) -> Result<Args, String> {
    let mut args = Args::default();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--check") => set_mode(&mut args, Mode::Check)?,
            Some("--console") => set_mode(&mut args, Mode::Console)?,
            Some("--service") => set_mode(&mut args, Mode::Service)?,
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

fn init_stderr_logging(level: &str) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

/// The configuration and the data directory it resolves to.
fn load_config(args: &Args) -> Result<(Config, PathBuf), String> {
    let config = match &args.config {
        Some(path) => Config::load(path).map_err(|e| e.to_string())?,
        None => {
            let defaults = Config::default();
            defaults.validate().map_err(|e| e.to_string())?;
            let dir = args.data_dir.clone().unwrap_or_else(|| paths::resolve_data_dir(&defaults.storage));
            let saved = dir.join(ipc_server::CONFIG_FILE_NAME);
            if saved.is_file() {
                Config::load(&saved).map_err(|e| format!("{}: {e}", saved.display()))?
            } else {
                defaults
            }
        }
    };
    let data_dir = args.data_dir.clone().unwrap_or_else(|| paths::resolve_data_dir(&config.storage));
    Ok((config, data_dir))
}

fn run_check(data_dir: &Path, config: &Config) -> Result<(), String> {
    let db_path = paths::database_path(data_dir);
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

fn run_console(config: Config, data_dir: PathBuf) -> ExitCode {
    let stop = match StopSignal::new() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot create the stop event: {e}");
            return ExitCode::FAILURE;
        }
    };
    if !stop_on_ctrl_c(Arc::clone(&stop)) {
        eprintln!("warning: Ctrl+C handler not installed; close the window to stop");
    }
    eprintln!("CrashLens monitoring in the foreground; press Ctrl+C to stop.");
    match runtime::run(config, data_dir, stop) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_as_service(config: Config, data_dir: PathBuf) -> ExitCode {
    let stop = match StopSignal::new() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot create the stop event: {e}");
            return ExitCode::FAILURE;
        }
    };
    let body = Box::new(move |stop: Arc<StopSignal>| match runtime::run(config, data_dir, stop) {
        Ok(()) => 0,
        Err(e) => {
            tracing::error!("{e}");
            eprintln!("error: {e}");
            1
        }
    });
    match run_service(SERVICE_NAME, stop, body) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.not_started_by_scm() => {
            eprintln!(
                "error: --service must be started by the Service Control Manager. \
                 Use --console to run in the foreground."
            );
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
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

    let (config, data_dir) = match load_config(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(78);
        }
    };

    match args.mode {
        Mode::Check => {
            init_stderr_logging(&config.logging.level);
            match run_check(&data_dir, &config) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    tracing::error!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        // These install their own logging once the database is open.
        Mode::Console => run_console(config, data_dir),
        Mode::Service => run_as_service(config, data_dir),
        Mode::None => {
            eprintln!("error: no mode given\n\n{USAGE}");
            ExitCode::from(64)
        }
    }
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
        assert_eq!(a.mode, Mode::Check);
        assert_eq!(a.config, Some(PathBuf::from("c.toml")));
        assert_eq!(a.data_dir, Some(PathBuf::from("d")));
        assert_eq!(parse_args(os(&["--console"])).unwrap().mode, Mode::Console);
        assert_eq!(parse_args(os(&["--service"])).unwrap().mode, Mode::Service);
    }

    #[test]
    fn rejects_unknown_conflicting_and_incomplete_flags() {
        assert!(parse_args(os(&["--install"])).is_err());
        assert!(parse_args(os(&["--config"])).is_err());
        assert!(parse_args(os(&["--check", "--console"])).is_err());
    }

    #[test]
    fn check_creates_and_validates_a_database() {
        let dir = tempfile::tempdir().unwrap();
        run_check(dir.path(), &Config::default()).unwrap();
        assert!(paths::database_path(dir.path()).exists());
    }

    #[test]
    fn saved_config_in_data_dir_is_used() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(ipc_server::CONFIG_FILE_NAME), "[events]\nbackfill_days = 3\n").unwrap();
        let args = Args { data_dir: Some(dir.path().to_path_buf()), mode: Mode::Check, ..Args::default() };
        let (config, data_dir) = load_config(&args).unwrap();
        assert_eq!(config.events.backfill_days, 3);
        assert_eq!(data_dir, dir.path());
    }
}
