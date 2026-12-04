//! `crashlens` command-line interface.
//!
//! Every command is local. Database commands open the database read-only
//! (the service is its only writer), except `db init`, which creates a
//! database at the path you give it. `dumps analyze` runs the Windows
//! debugger on a dump only when you ask, and prints only the bug check
//! code, the faulting module and the failure bucket.

#![forbid(unsafe_code)]

use clap::{Parser, Subcommand, ValueEnum};
use crashlens_analyzer::report::{self, Redaction, ReportInput};
use crashlens_analyzer::Engine;
use crashlens_core::config::Config;
use crashlens_core::events::WATCHED_EVENTS;
use crashlens_core::paths;
use crashlens_core::reading::Reading;
use crashlens_core::time::UtcMillis;
use crashlens_ipc::{Request, Response};
use crashlens_storage::queries::{self, EventFilter, IncidentSummary, Metric};
use crashlens_storage::sessions;
use crashlens_storage::{Database, IntegrityStatus};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "crashlens", version, about = "CrashLens command-line interface")]
struct Cli {
    /// Data directory holding crashlens.db (default: %ProgramData%\CrashLens).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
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
    /// Service state (from the running service, else from the database).
    Status,
    /// Windows events: the watched catalog, or stored events.
    Events {
        #[command(subcommand)]
        action: EventsCommand,
    },
    /// List crash incidents, newest first.
    Incidents {
        #[arg(long, default_value_t = 20)]
        limit: i64,
        /// Include application crashes (not only system incidents).
        #[arg(long)]
        all: bool,
    },
    /// Show one incident and its stored analysis.
    Incident {
        /// Incident number or UID.
        id: String,
    },
    /// Analyze an incident now and print the result (nothing is stored).
    Analyze {
        id: String,
    },
    /// Write a report for an incident (redacted unless --no-redact).
    Report {
        id: String,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// Output file (default: standard output).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Keep user names, the computer name, profile paths, MAC
        /// addresses and GUIDs in the report.
        #[arg(long)]
        no_redact: bool,
    },
    /// Summary of a metric over a recent period.
    Metrics {
        /// cpu_usage, cpu_temp, memory_load, commit_pct, gpu_usage,
        /// gpu_temp, disk_busy or disk_latency.
        metric: String,
        #[arg(long, default_value_t = 1)]
        hours: u32,
    },
    /// Crash dump files.
    Dumps {
        #[command(subcommand)]
        action: DumpsCommand,
    },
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

#[derive(Subcommand)]
enum EventsCommand {
    /// The Windows events CrashLens watches (channel, provider, ID).
    Watched,
    /// Stored events, newest first.
    List {
        #[arg(long, default_value_t = 24)]
        hours: u32,
        /// Provider name contains this text.
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        id: Option<u32>,
        #[arg(long)]
        category: Option<String>,
        /// Text contained in the event data.
        #[arg(long)]
        text: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
}

#[derive(Subcommand)]
enum DumpsCommand {
    /// Dump files the service has found.
    List {
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
    /// Run the Windows debugger (cdb.exe) on one dump and print the bug
    /// check code, faulting module and failure bucket.
    Analyze {
        path: PathBuf,
        /// Path to cdb.exe (default: Windows SDK locations).
        #[arg(long)]
        cdb: Option<PathBuf>,
        /// Allow downloading symbols from the Microsoft symbol server
        /// (a network connection).
        #[arg(long)]
        allow_symbol_server: bool,
        #[arg(long, default_value_t = 300)]
        timeout_secs: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    Text,
    Json,
    Html,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn data_dir(cli_dir: Option<&Path>) -> PathBuf {
    cli_dir.map_or_else(|| paths::resolve_data_dir(&Config::default().storage), Path::to_path_buf)
}

fn open_db(cli_dir: Option<&Path>) -> Result<Database, String> {
    let path = paths::database_path(&data_dir(cli_dir));
    if !path.exists() {
        return Err(format!(
            "no database at {} (is the service installed? use --data-dir for another location)",
            path.display()
        ));
    }
    Database::open_read_only(&path).map_err(|e| format!("{}: {e}", path.display()))
}

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn run(cli: Cli) -> Result<(), String> {
    let dir = cli.data_dir.as_deref();
    match cli.command {
        Command::Config { action } => match action {
            ConfigCommand::Defaults => {
                print!("{}", Config::default().to_toml_string().map_err(s)?);
                Ok(())
            }
            ConfigCommand::Validate { path } => {
                Config::load(&path).map_err(s)?;
                println!("{}: valid", path.display());
                Ok(())
            }
        },
        Command::Db { action } => match action {
            DbCommand::Init { db } => {
                let mut database = Database::open_writer(&db).map_err(s)?;
                let report = database.migrate().map_err(s)?;
                println!("{}: schema version {} (applied {:?})", db.display(), report.to_version(), report.applied);
                Ok(())
            }
            DbCommand::Status { db } => db_status(&db),
        },
        Command::Snapshot => {
            snapshot();
            Ok(())
        }
        Command::Status => status(dir),
        Command::Events { action } => match action {
            EventsCommand::Watched => {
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
            EventsCommand::List { hours, provider, id, category, text, limit } => {
                let db = open_db(dir)?;
                let now = UtcMillis::now();
                let filter = EventFilter {
                    since: Some(UtcMillis(now.0 - i64::from(hours) * 3_600_000)),
                    until: None,
                    provider,
                    event_id: id,
                    category,
                    text,
                    limit: limit.clamp(1, 10_000),
                    offset: 0,
                };
                let events = queries::query_events(db.connection(), &filter).map_err(s)?;
                for e in &events {
                    println!(
                        "{}  {:<12} {:<40} {:>6}  {}",
                        e.time.to_utc_string(),
                        e.channel,
                        e.provider,
                        e.event_id,
                        e.category.as_deref().unwrap_or("-")
                    );
                }
                println!("{} event(s)", events.len());
                Ok(())
            }
        },
        Command::Incidents { limit, all } => {
            let db = open_db(dir)?;
            let list = queries::list_incidents(db.connection(), limit.clamp(1, 10_000), 0, !all).map_err(s)?;
            if list.is_empty() {
                println!("No incidents recorded.");
            }
            for i in &list {
                print_incident_line(i);
            }
            Ok(())
        }
        Command::Incident { id } => incident(dir, &id),
        Command::Analyze { id } => {
            let (summary, uid, facts) = load(dir, &id)?;
            let outcome = Engine::standard().analyze(&facts);
            let input = ReportInput { incident_uid: &uid, facts: &facts, outcome: &outcome, generated: UtcMillis::now() };
            println!("Incident #{} (analysis computed now, not stored)\n", summary.id);
            print!("{}", report::to_text(&input, &Redaction::off()));
            Ok(())
        }
        Command::Report { id, format, out, no_redact } => {
            let (_, uid, facts) = load(dir, &id)?;
            let outcome = Engine::standard().analyze(&facts);
            let input = ReportInput { incident_uid: &uid, facts: &facts, outcome: &outcome, generated: UtcMillis::now() };
            let redaction = if no_redact { Redaction::off() } else { Redaction::on(redaction_terms()) };
            let text = match format {
                Format::Text => report::to_text(&input, &redaction),
                Format::Json => report::to_json(&input, &redaction),
                Format::Html => report::to_html(&input, &redaction),
            };
            match out {
                Some(path) => {
                    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
                    println!("report written to {}", path.display());
                }
                None => print!("{text}"),
            }
            Ok(())
        }
        Command::Metrics { metric, hours } => {
            let m = Metric::parse(&metric).ok_or_else(|| {
                let names: Vec<_> = Metric::ALL.iter().map(|m| m.as_str()).collect();
                format!("unknown metric {metric}; one of: {}", names.join(", "))
            })?;
            let db = open_db(dir)?;
            let now = UtcMillis::now();
            let from = UtcMillis(now.0 - i64::from(hours.max(1)) * 3_600_000);
            let series = queries::metric_series(db.connection(), m, from, now).map_err(s)?;
            println!("{}", summarize(m, &series));
            Ok(())
        }
        Command::Dumps { action } => match action {
            DumpsCommand::List { limit } => {
                let db = open_db(dir)?;
                let dumps = queries::list_dumps(db.connection(), limit.clamp(1, 10_000)).map_err(s)?;
                if dumps.is_empty() {
                    println!("No dump files recorded.");
                }
                for d in dumps {
                    println!(
                        "{}  {:<11} {:>12}  incident {:<6} {:<16} {}",
                        d.modified.to_utc_string(),
                        d.kind,
                        d.size_bytes.map_or_else(|| "?".into(), |b| format!("{b} B")),
                        d.incident_id.map_or_else(|| "-".into(), |i| i.to_string()),
                        d.analysis_status,
                        d.path
                    );
                }
                Ok(())
            }
            DumpsCommand::Analyze { path, cdb, allow_symbol_server, timeout_secs } => {
                analyze_dump(dir, &path, cdb.as_deref(), allow_symbol_server, timeout_secs)
            }
        },
    }
}

fn print_incident_line(i: &IncidentSummary) {
    println!(
        "#{:<5} {}  {:<26} {:<10} {}",
        i.id,
        i.occurred.to_utc_string(),
        i.classification,
        i.bugcheck_code.map_or_else(|| "-".into(), |c| format!("0x{c:X}")),
        match (&i.primary_cause, &i.confidence) {
            (Some(c), Some(conf)) => format!("{c} ({conf})"),
            _ => "not analyzed yet".into(),
        }
    );
}

fn load(dir: Option<&Path>, key: &str) -> Result<(IncidentSummary, String, crashlens_core::incident::IncidentFacts), String> {
    let db = open_db(dir)?;
    let conn = db.connection();
    let summary = queries::find_incident(conn, key).map_err(s)?.ok_or_else(|| format!("no incident {key}"))?;
    let config = Config::default();
    let (uid, facts) = sessions::load_incident_facts(
        conn,
        summary.id,
        config.analysis.pre_incident_minutes,
        config.analysis.post_incident_minutes,
    )
    .map_err(s)?
    .ok_or_else(|| format!("no incident {key}"))?;
    Ok((summary, uid, facts))
}

fn incident(dir: Option<&Path>, key: &str) -> Result<(), String> {
    let db = open_db(dir)?;
    let conn = db.connection();
    let i = queries::find_incident(conn, key).map_err(s)?.ok_or_else(|| format!("no incident {key}"))?;
    println!("Incident #{} ({})", i.id, i.uid);
    println!("  classification: {}", i.classification);
    println!("  occurred:       {}", i.occurred.to_utc_string());
    if let (Some(a), Some(b)) = (i.occurred_earliest, i.occurred_latest) {
        println!("  window:         {} .. {}", a.to_utc_string(), b.to_utc_string());
    }
    if let Some(c) = i.bugcheck_code {
        println!(
            "  bug check:      0x{c:X} {}",
            crashlens_analyzer::bugcheck::name(c).unwrap_or("")
        );
    }
    println!("  status:         {}", i.status);
    if let Some(n) = &i.notes {
        println!("  notes:          {n}");
    }
    match queries::current_analysis(conn, i.id).map_err(s)? {
        None => println!("\nNo stored analysis yet (run `crashlens analyze {}` to compute one now).", i.id),
        Some(a) => {
            println!(
                "\nAnalysis ({}; ruleset {}; {}):",
                a.analyzer_version,
                a.ruleset_version,
                a.analyzed.to_utc_string()
            );
            println!("  most likely: {} (confidence: {})", a.primary_cause, a.confidence);
            for e in &a.evidence {
                println!("  [{:<11}] {:<10} {:<16} {}", e.polarity, e.hypothesis, e.rule_id, e.description);
            }
            if let Ok(serde_json::Value::Array(recs)) = serde_json::from_str::<serde_json::Value>(&a.recommendations_json) {
                if !recs.is_empty() {
                    println!("\nRecommended next steps:");
                    for r in recs.iter().filter_map(|r| r.as_str()) {
                        println!("  - {r}");
                    }
                }
            }
        }
    }
    Ok(())
}

/// Names that the redacted report replaces (computer, user and domain).
fn redaction_terms() -> Vec<String> {
    ["COMPUTERNAME", "USERNAME", "USERDOMAIN"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .filter(|v| !v.trim().is_empty())
        .collect()
}

fn summarize(m: Metric, series: &[(UtcMillis, Option<f64>)]) -> String {
    let values: Vec<f64> = series.iter().filter_map(|(_, v)| *v).collect();
    let gaps = series.len() - values.len();
    if values.is_empty() {
        return format!(
            "{}: no readings in this period ({} unavailable sample(s))",
            m.as_str(),
            gaps
        );
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let avg = values.iter().sum::<f64>() / values.len() as f64;
    let unit = m.unit();
    format!(
        "{}: {} reading(s), {} unavailable; min {min:.1} {unit}, avg {avg:.1} {unit}, max {max:.1} {unit}",
        m.as_str(),
        values.len(),
        gaps
    )
}

fn ipc(request: Request) -> Result<Response, String> {
    let mut client = crashlens_platform_windows::pipe::connect(crashlens_ipc::PIPE_NAME, Duration::from_secs(2)).map_err(s)?;
    crashlens_ipc::call(&mut client, 1, request).map_err(s)
}

fn opt(v: Option<f64>, unit: &str) -> String {
    v.map_or_else(|| "unavailable".into(), |v| format!("{v:.1} {unit}"))
}

fn status(dir: Option<&Path>) -> Result<(), String> {
    match ipc(Request::GetStatus) {
        Ok(Response::Status(st)) => {
            println!("service:        running (version {}, schema {})", st.app_version, st.schema_version);
            println!("uptime:         {} s", st.service_uptime_s);
            println!("monitoring:     {}", if st.monitoring_paused { "PAUSED" } else { "active" });
            if let Ok(Response::Metrics(m)) = ipc(Request::GetLatestMetrics) {
                println!("cpu:            {}", opt(m.cpu_usage_pct, "%"));
                println!("memory load:    {}", opt(m.memory_load_pct, "%"));
                println!("commit:         {}", opt(m.commit_pct, "%"));
                println!("gpu:            {} / {}", opt(m.gpu_usage_pct, "%"), opt(m.gpu_temp_c, "°C"));
                println!("enhanced mode:  {}", if m.enhanced_sampling { "on" } else { "off" });
            }
            if let Ok(Response::Performance(p)) = ipc(Request::GetPerformance) {
                println!(
                    "own use:        cpu {}, working set {}, governor level {}, dropped {}",
                    opt(p.cpu_pct, "%"),
                    p.working_set_bytes.map_or_else(|| "unavailable".into(), |b| format!("{:.1} MB", b as f64 / 1_048_576.0)),
                    p.governor_level,
                    p.dropped_total
                );
            }
            Ok(())
        }
        Ok(other) => Err(format!("unexpected service response: {other:?}")),
        Err(e) => {
            println!("service:        not reachable ({e})");
            let db = open_db(dir)?;
            let o = queries::overview(db.connection(), UtcMillis::now()).map_err(s)?;
            let t = |v: Option<UtcMillis>| v.map_or_else(|| "never".into(), UtcMillis::to_utc_string);
            println!("last heartbeat: {}", t(o.last_heartbeat));
            println!("incidents:      {} total, {} in the last 30 days", o.incidents_total, o.incidents_last_30_days);
            println!("last incident:  {}", t(o.last_incident));
            println!("events stored:  {}", o.events_stored);
            Ok(())
        }
    }
}

fn analyze_dump(dir: Option<&Path>, dump: &Path, cdb: Option<&Path>, allow_symbol_server: bool, timeout_secs: u64) -> Result<(), String> {
    use crashlens_collector::dumps::{self, AnalyzeError};
    let Some(cdb) = dumps::find_cdb(cdb) else {
        return Err("cdb.exe not found. Install the Debugging Tools for Windows (Windows SDK) yourself, \
                    or pass --cdb <path>. CrashLens does not install it."
            .into());
    };
    if allow_symbol_server {
        eprintln!("note: symbols may be downloaded from the Microsoft symbol server (network).");
    }
    let cache = data_dir(dir).join("symbols");
    let timeout = Duration::from_secs(timeout_secs.clamp(30, 3600));
    match dumps::analyze(&cdb, dump, &cache, allow_symbol_server, timeout) {
        Ok(a) => {
            println!(
                "bug check:       {}",
                a.bugcheck_code.map_or_else(|| "not found".into(), |c| format!("0x{c:X}"))
            );
            println!("faulting module: {}", a.faulting_module.as_deref().unwrap_or("not identified"));
            println!("failure bucket:  {}", a.failure_bucket.as_deref().unwrap_or("not identified"));
            Ok(())
        }
        Err(AnalyzeError::ToolUnavailable) => Err("cdb.exe is not available".into()),
        Err(AnalyzeError::TimedOut) => Err(format!("the debugger did not finish within {} s", timeout.as_secs())),
        Err(AnalyzeError::Failed(m)) => Err(format!("debugger failed: {m}")),
    }
}

fn db_status(path: &Path) -> Result<(), String> {
    let db = Database::open_read_only(path).map_err(s)?;
    let sizes = db.file_sizes();
    println!("database:       {}", path.display());
    println!("schema version: {}", db.schema_version().map_err(s)?);
    println!("journal mode:   {}", db.journal_mode().map_err(s)?);
    println!(
        "files:          db {} B, wal {} B, shm {} B, total {} B",
        sizes.db_bytes,
        sizes.wal_bytes,
        sizes.shm_bytes,
        sizes.total()
    );
    match db.quick_check().map_err(s)? {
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

    #[test]
    fn metric_summary_counts_gaps_and_never_invents_values() {
        let none = summarize(Metric::GpuTemp, &[(UtcMillis(1), None)]);
        assert!(none.contains("no readings"), "{none}");
        let some = summarize(Metric::CpuUsage, &[(UtcMillis(1), Some(10.0)), (UtcMillis(2), None), (UtcMillis(3), Some(30.0))]);
        assert!(some.contains("2 reading(s), 1 unavailable"), "{some}");
        assert!(some.contains("avg 20.0 %"), "{some}");
    }

    #[test]
    fn incident_commands_work_on_a_stored_incident() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut db = Database::open_writer(&paths::database_path(dir.path())).unwrap();
            db.migrate().unwrap();
            db.connection()
                .execute_batch(
                    "INSERT INTO crash_incidents (incident_uid, classification, detection_source, detected_utc_ms, occurred_utc_ms)
                     VALUES ('u1', 'unexpected_shutdown', 'event_log', 100000000, 90000000);",
                )
                .unwrap();
        }
        let (summary, uid, facts) = load(Some(dir.path()), "1").unwrap();
        assert_eq!((summary.id, uid.as_str()), (1, "u1"));
        let outcome = Engine::standard().analyze(&facts);
        let input = ReportInput { incident_uid: &uid, facts: &facts, outcome: &outcome, generated: UtcMillis(0) };
        let json: serde_json::Value = serde_json::from_str(&report::to_json(&input, &Redaction::on(vec![]))).unwrap();
        assert!(json.is_object());
        incident(Some(dir.path()), "u1").unwrap();
        assert!(load(Some(dir.path()), "999").is_err());
    }
}
