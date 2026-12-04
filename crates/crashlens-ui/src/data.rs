//! Data for the dashboard pages, as JSON strings for QML. Pure Rust (no
//! Qt), so it is tested without a display.
//!
//! The database is opened read-only; the service is its only writer.
//! Requests that change the service (pause, settings, analysis) go
//! through the named pipe and are authorized by the service.

use crate::chart;
use crashlens_analyzer::report::{self, Redaction, ReportInput};
use crashlens_analyzer::Engine;
use crashlens_core::config::Config;
use crashlens_core::paths;
use crashlens_core::time::UtcMillis;
use crashlens_ipc::{Request, Response};
use crashlens_storage::queries::{self, EventFilter, Metric};
use crashlens_storage::{sessions, Database};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// File name of the saved configuration (same as the service's).
pub const CONFIG_FILE_NAME: &str = "config.toml";

pub fn data_dir() -> PathBuf {
    paths::resolve_data_dir(&Config::default().storage)
}

pub fn open(dir: &Path) -> Result<Database, String> {
    let path = paths::database_path(dir);
    if !path.exists() {
        return Err("No CrashLens database yet. Install and start the service (scripts\\install-service.ps1).".into());
    }
    Database::open_read_only(&path).map_err(|e| format!("Cannot open the database: {e}"))
}

fn t(v: Option<UtcMillis>) -> Value {
    v.map_or(Value::Null, |v| Value::from(v.to_utc_string()))
}

fn err(message: impl Into<String>) -> String {
    json!({ "error": message.into() }).to_string()
}

/// Sends one request to the service.
pub fn ipc(request: Request) -> Result<Response, String> {
    let mut client = crashlens_platform_windows::pipe::connect(crashlens_ipc::PIPE_NAME, Duration::from_millis(500))
        .map_err(|e| format!("service not reachable ({e})"))?;
    crashlens_ipc::call(&mut client, 1, request).map_err(|e| e.to_string())
}

fn ack(r: Result<Response, String>) -> String {
    match r {
        Ok(Response::Ack) => json!({ "ok": true }).to_string(),
        Ok(Response::Error { message, .. }) => err(message),
        Ok(other) => err(format!("unexpected response: {other:?}")),
        Err(e) => err(e),
    }
}

pub fn overview(conn: &Connection, now: UtcMillis) -> String {
    let o = match queries::overview(conn, now) {
        Ok(o) => o,
        Err(e) => return err(e.to_string()),
    };
    let latest = queries::list_incidents(conn, 1, 0, true).ok().and_then(|v| v.into_iter().next());
    let procs = queries::latest_processes(conn).unwrap_or_default();
    let service = match ipc(Request::GetStatus) {
        Ok(Response::Status(s)) => json!({
            "running": true, "paused": s.monitoring_paused, "uptime_s": s.service_uptime_s, "version": s.app_version,
        }),
        _ => json!({ "running": false }),
    };
    let metrics = match ipc(Request::GetLatestMetrics) {
        Ok(Response::Metrics(m)) => json!({
            "cpu": m.cpu_usage_pct, "memory": m.memory_load_pct, "commit": m.commit_pct,
            "gpu": m.gpu_usage_pct, "gpu_temp": m.gpu_temp_c, "disk": m.disk_busy_pct,
            "enhanced": m.enhanced_sampling, "source": "service",
        }),
        _ => json!({
            "cpu": o.latest_cpu_pct, "memory": o.latest_memory_load_pct, "commit": null,
            "gpu": null, "gpu_temp": o.latest_gpu_temp_c, "disk": null, "enhanced": false, "source": "database",
        }),
    };
    let uptime = crashlens_platform_windows::uptime_ms().into_value();
    json!({
        "service": service,
        "metrics": metrics,
        "uptime_h": uptime.map(|u| u as f64 / 3_600_000.0),
        "incidents_total": o.incidents_total,
        "incidents_30d": o.incidents_last_30_days,
        "last_incident": t(o.last_incident),
        "last_heartbeat": t(o.last_heartbeat),
        "events_stored": o.events_stored,
        "latest": latest.map(|i| json!({
            "id": i.id, "classification": i.classification, "occurred": i.occurred.to_utc_string(),
            "cause": i.primary_cause, "confidence": i.confidence,
        })),
        "processes": procs.into_iter().map(|(n, c, w)| json!({ "name": n, "cpu": c, "ws_mb": w.map(|b| b as f64 / 1_048_576.0) })).collect::<Vec<_>>(),
    })
    .to_string()
}

pub fn incidents(conn: &Connection, all: bool) -> String {
    match queries::list_incidents(conn, 500, 0, !all) {
        Ok(list) => Value::from(
            list.into_iter()
                .map(|i| {
                    json!({
                        "id": i.id,
                        "occurred": i.occurred.to_utc_string(),
                        "classification": i.classification,
                        "bugcheck": i.bugcheck_code.map(|c| format!("0x{c:X}")),
                        "cause": i.primary_cause,
                        "confidence": i.confidence,
                        "status": i.status,
                    })
                })
                .collect::<Vec<_>>(),
        )
        .to_string(),
        Err(e) => err(e.to_string()),
    }
}

/// The analyzer report for one incident (computed now; deterministic, so
/// it matches the stored analysis for the same ruleset).
pub fn incident(conn: &Connection, id: i64, redact: bool) -> String {
    let config = Config::default();
    match sessions::load_incident_facts(conn, id, config.analysis.pre_incident_minutes, config.analysis.post_incident_minutes) {
        Ok(Some((uid, facts))) => {
            let outcome = Engine::standard().analyze(&facts);
            let input = ReportInput { incident_uid: &uid, facts: &facts, outcome: &outcome, generated: UtcMillis::now() };
            report::to_json(&input, &redaction(redact))
        }
        Ok(None) => err(format!("no incident {id}")),
        Err(e) => err(e.to_string()),
    }
}

fn redaction(on: bool) -> Redaction {
    if on {
        Redaction::on(
            ["COMPUTERNAME", "USERNAME", "USERDOMAIN"]
                .iter()
                .filter_map(|v| std::env::var(v).ok())
                .filter(|v| !v.trim().is_empty())
                .collect(),
        )
    } else {
        Redaction::off()
    }
}

/// Writes an incident report (`html`, `json` or `text`), redacted.
pub fn export(conn: &Connection, id: i64, format: &str, target: &Path) -> String {
    let config = Config::default();
    let Ok(Some((uid, facts))) =
        sessions::load_incident_facts(conn, id, config.analysis.pre_incident_minutes, config.analysis.post_incident_minutes)
    else {
        return err(format!("no incident {id}"));
    };
    let outcome = Engine::standard().analyze(&facts);
    let input = ReportInput { incident_uid: &uid, facts: &facts, outcome: &outcome, generated: UtcMillis::now() };
    let r = redaction(true);
    let text = match format {
        "json" => report::to_json(&input, &r),
        "text" => report::to_text(&input, &r),
        _ => report::to_html(&input, &r),
    };
    match std::fs::write(target, text) {
        Ok(()) => json!({ "ok": true, "path": target.display().to_string() }).to_string(),
        Err(e) => err(format!("cannot write {}: {e}", target.display())),
    }
}

/// Turns a QML file URL (`file:///C:/x.html`) into a path.
pub fn path_from_url(url: &str) -> PathBuf {
    let rest = url.strip_prefix("file:///").or_else(|| url.strip_prefix("file:")).unwrap_or(url);
    let decoded = rest.replace("%20", " ");
    PathBuf::from(decoded)
}

pub fn events(conn: &Connection, hours: u32, text: &str, provider: &str, event_id: i64, now: UtcMillis) -> String {
    let non_empty = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_owned());
    let filter = EventFilter {
        since: Some(UtcMillis(now.0 - i64::from(hours.max(1)) * 3_600_000)),
        until: None,
        provider: non_empty(provider),
        event_id: u32::try_from(event_id).ok().filter(|v| *v > 0),
        category: None,
        text: non_empty(text),
        limit: 500,
        offset: 0,
    };
    let events = match queries::query_events(conn, &filter) {
        Ok(e) => e,
        Err(e) => return err(e.to_string()),
    };
    let logs = queries::app_logs(conn, "info", 200).unwrap_or_default();
    json!({
        "events": events.into_iter().map(|e| json!({
            "time": e.time.to_utc_string(), "channel": e.channel, "provider": e.provider, "id": e.event_id,
            "level": e.level, "category": e.category,
            "data": e.data.into_iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("; "),
        })).collect::<Vec<_>>(),
        "logs": logs.into_iter().map(|l| json!({
            "time": l.ts.to_utc_string(), "level": l.level, "target": l.target, "message": l.message,
        })).collect::<Vec<_>>(),
    })
    .to_string()
}

pub fn series(conn: &Connection, metric: &str, hours: u32, buckets: usize, now: UtcMillis) -> String {
    let Some(m) = Metric::parse(metric) else {
        return err(format!("unknown metric {metric}"));
    };
    let from = UtcMillis(now.0 - i64::from(hours.max(1)) * 3_600_000);
    let points = match queries::metric_series(conn, m, from, now) {
        Ok(p) => p,
        Err(e) => return err(e.to_string()),
    };
    let pts: Vec<(i64, Option<f64>)> = points.into_iter().map(|(t, v)| (t.0, v)).collect();
    let fixed = (m.unit() == "%").then_some((0.0, 100.0));
    let mut v = chart::prepare(&pts, from.0, now.0, buckets.clamp(10, 2000), fixed).to_json(m.unit());
    v["metric"] = Value::from(m.as_str());
    v["hours"] = Value::from(hours);
    v.to_string()
}

pub fn hardware(conn: &Connection) -> String {
    let items = queries::hardware_items(conn).unwrap_or_default();
    let changes = queries::driver_changes(conn, 100).unwrap_or_default();
    json!({
        "items": items.into_iter().map(|h| json!({
            "component": h.component, "name": h.name,
            "properties": serde_json::from_str::<Value>(&h.properties_json).unwrap_or(Value::Null),
            "captured": h.captured.to_utc_string(),
        })).collect::<Vec<_>>(),
        "driver_changes": changes.into_iter().map(|c| json!({
            "time": c.detected.to_utc_string(), "kind": c.kind, "name": c.device_name,
            "old": c.old_version, "new": c.new_version,
        })).collect::<Vec<_>>(),
    })
    .to_string()
}

pub fn performance(conn: Option<&Connection>, db_bytes: u64) -> String {
    let live = match ipc(Request::GetPerformance) {
        Ok(Response::Performance(p)) => Some(json!({
            "cpu": p.cpu_pct, "ws_mb": p.working_set_bytes.map(|b| b as f64 / 1_048_576.0),
            "queue_capacity": p.queue_capacity, "dropped": p.dropped_total,
            "committed": p.committed_rows, "governor": p.governor_level,
        })),
        _ => None,
    };
    let stored = conn.and_then(|c| queries::latest_resource_usage(c).ok().flatten());
    json!({
        "live": live,
        "stored": stored.map(|u| json!({
            "time": t(u.ts), "cpu": u.cpu_pct, "ws_mb": u.working_set_bytes.map(|b| b as f64 / 1_048_576.0),
            "private_mb": u.private_bytes.map(|b| b as f64 / 1_048_576.0),
            "io_read_mb": u.io_read_bytes.map(|b| b as f64 / 1_048_576.0),
            "io_write_mb": u.io_write_bytes.map(|b| b as f64 / 1_048_576.0),
            "wal_mb": u.wal_file_bytes.map(|b| b as f64 / 1_048_576.0),
            "dropped": u.dropped_samples_total, "governor": u.governor_level,
        })),
        "db_mb": db_bytes as f64 / 1_048_576.0,
    })
    .to_string()
}

/// The saved configuration TOML, or the defaults.
pub fn settings(dir: &Path) -> String {
    let saved = dir.join(CONFIG_FILE_NAME);
    let (toml, source) = match std::fs::read_to_string(&saved) {
        Ok(t) => (t, "saved"),
        Err(_) => (Config::default().to_toml_string().unwrap_or_default(), "defaults"),
    };
    json!({ "toml": toml, "source": source }).to_string()
}

/// Validates locally, then asks the service to save it (administrators only).
pub fn apply_settings(toml: &str) -> String {
    if let Err(e) = Config::from_toml_str(toml) {
        return err(format!("Not applied: {e}"));
    }
    ack(ipc(Request::ApplyConfig { toml: toml.to_owned() }))
}

pub fn pause(paused: bool) -> String {
    ack(ipc(Request::SetMonitoringPaused { paused }))
}

pub fn request_analysis(id: i64) -> String {
    ack(ipc(Request::RequestAnalysis { incident_id: id }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&paths::database_path(dir.path())).unwrap();
        db.migrate().unwrap();
        db.connection()
            .execute_batch(
                "INSERT INTO crash_incidents (incident_uid, classification, detection_source, detected_utc_ms, occurred_utc_ms, bugcheck_code)
                 VALUES ('u1', 'blue_screen', 'event_log', 100000000, 90000000, 278);
                 INSERT INTO cpu_metrics (ts_utc_ms, usage_pct) VALUES (3597000000, 10.0), (3598000000, NULL), (3599000000, 40.0);",
            )
            .unwrap();
        (dir, db)
    }

    #[test]
    fn pages_render_json_without_a_service() {
        let (_dir, db) = db();
        let c = db.connection();
        let now = UtcMillis(3_600_000_000);
        let o: Value = serde_json::from_str(&overview(c, now)).unwrap();
        assert_eq!(o["incidents_total"], 1);
        assert_eq!(o["latest"]["classification"], "blue_screen");
        let list: Value = serde_json::from_str(&incidents(c, false)).unwrap();
        assert_eq!(list[0]["bugcheck"], "0x116");
        let detail: Value = serde_json::from_str(&incident(c, 1, true)).unwrap();
        assert!(detail.get("error").is_none(), "{detail}");
        let missing: Value = serde_json::from_str(&incident(c, 99, true)).unwrap();
        assert!(missing["error"].is_string());
        let s: Value = serde_json::from_str(&series(c, "cpu_usage", 1, 100, now)).unwrap();
        assert_eq!(s["readings"], 2);
        assert_eq!(s["unavailable"], 1);
        assert_eq!(s["segments"].as_array().unwrap().len(), 2, "gap at the unavailable reading");
        let e: Value = serde_json::from_str(&events(c, 24, "", "", 0, now)).unwrap();
        assert!(e["events"].as_array().unwrap().is_empty());
        let h: Value = serde_json::from_str(&hardware(c)).unwrap();
        assert!(h["items"].as_array().unwrap().is_empty());
        let p: Value = serde_json::from_str(&performance(Some(c), 0)).unwrap();
        assert!(p["stored"].is_null());
    }

    #[test]
    fn export_writes_a_redacted_report() {
        let (dir, db) = db();
        let target = dir.path().join("r.html");
        let r: Value = serde_json::from_str(&export(db.connection(), 1, "html", &target)).unwrap();
        assert_eq!(r["ok"], true, "{r}");
        assert!(std::fs::read_to_string(&target).unwrap().contains("<html"));
    }

    #[test]
    fn settings_fall_back_to_defaults_and_invalid_toml_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let s: Value = serde_json::from_str(&settings(dir.path())).unwrap();
        assert_eq!(s["source"], "defaults");
        assert!(Config::from_toml_str(s["toml"].as_str().unwrap()).is_ok());
        let r: Value = serde_json::from_str(&apply_settings("[sampling]\nnot_a_key = 1\n")).unwrap();
        assert!(r["error"].as_str().unwrap().starts_with("Not applied"));
    }

    #[test]
    fn file_urls_become_paths() {
        assert_eq!(path_from_url("file:///C:/Users/x/My%20Report.html"), PathBuf::from("C:/Users/x/My Report.html"));
    }
}
