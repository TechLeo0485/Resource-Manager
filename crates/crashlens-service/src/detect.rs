//! Crash detection and analysis jobs. They run on the writer thread
//! (`WriterHandle::run_job`) with the writer connection, or directly on a
//! connection in tests.

use crashlens_analyzer::detection::{
    classify_boot_end, detect_crashes, detect_monitoring_interruptions, SessionFact,
};
use crashlens_analyzer::rules::recommendations;
use crashlens_analyzer::{AnalysisOutcome, Engine, HypothesisScore};
use crashlens_collector::dumps::FoundDump;
use crashlens_core::time::UtcMillis;
use crashlens_storage::sessions::{
    self, AnalysisRecord, DumpFile, EvidenceRecord, NewIncident,
};
use rusqlite::Connection;

/// Events older than this are not used for detection.
const DETECTION_HORIZON_MS: i64 = 400 * 24 * 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DetectionReport {
    pub new_incidents: usize,
    pub boot_ends: usize,
    pub new_dumps: usize,
}

/// Finds crashes and monitoring interruptions, classifies ended boots and
/// records dump files. Idempotent: running it again stores nothing twice.
pub fn detect(conn: &mut Connection, dumps: &[FoundDump], now: UtcMillis) -> rusqlite::Result<DetectionReport> {
    let mut report = DetectionReport::default();
    let events = sessions::detection_events(conn, UtcMillis(now.0 - DETECTION_HORIZON_MS))?;
    let heartbeats = sessions::heartbeat_times(conn)?;
    let boots = sessions::boot_sessions(conn)?;
    let crashes = detect_crashes(&events, &heartbeats);

    let tx = conn.transaction()?;
    for c in &crashes {
        // The boot the crash ended: the latest boot that started before it.
        let ended_boot = boots
            .iter()
            .rev()
            .find(|b| c.occurred_latest.is_some_and(|l| b.boot_time.0 < l.0 - 60_000))
            .map(|b| b.id);
        let row = NewIncident {
            uid: c.uid.clone(),
            boot_session_id: ended_boot,
            classification: c.classification,
            detection_source: c.detection_source.to_owned(),
            detected: now,
            occurred: Some(c.occurred),
            occurred_earliest: c.occurred_earliest,
            occurred_latest: c.occurred_latest,
            bugcheck_code: c.bugcheck_code,
            bugcheck_params: c.bugcheck_params.clone(),
            notes: (!c.notes.is_empty()).then(|| c.notes.clone()),
        };
        if sessions::insert_incident(&tx, &row)?.is_some() {
            report.new_incidents += 1;
        }
    }

    let session_facts: Vec<SessionFact> = sessions::service_session_facts(&tx)?
        .into_iter()
        .map(|s| SessionFact {
            id: s.id,
            uid: s.uid,
            boot_session_id: s.boot_session_id,
            started: s.started,
            last_heartbeat: s.last_heartbeat,
            stopped: s.stopped,
        })
        .collect();
    for i in detect_monitoring_interruptions(&session_facts) {
        let row = NewIncident {
            uid: i.uid.clone(),
            boot_session_id: None,
            classification: i.classification,
            detection_source: i.detection_source.to_owned(),
            detected: now,
            occurred: Some(i.occurred),
            occurred_earliest: i.occurred_earliest,
            occurred_latest: i.occurred_latest,
            bugcheck_code: None,
            bugcheck_params: None,
            notes: Some(i.notes.clone()),
        };
        if sessions::insert_incident(&tx, &row)?.is_some() {
            report.new_incidents += 1;
        }
    }

    let reported: Vec<UtcMillis> = crashes.iter().filter_map(|c| c.occurred_latest).collect();
    for pair in boots.windows(2) {
        let (b, next) = (&pair[0], &pair[1]);
        if b.end_kind.is_some() {
            continue;
        }
        let kind = classify_boot_end(b.boot_time, next.boot_time, &events, &reported);
        if sessions::set_boot_end(&tx, b.id, b.last_heartbeat, kind)? {
            report.boot_ends += 1;
        }
    }

    let files: Vec<DumpFile> = dumps
        .iter()
        .map(|d| DumpFile {
            path: d.path.display().to_string(),
            size_bytes: d.size_bytes.and_then(|s| i64::try_from(s).ok()),
            modified: UtcMillis(d.modified_utc_ms),
            kind: d.kind,
        })
        .collect();
    report.new_dumps = sessions::record_dumps(&tx, &files, now)?;
    tx.commit()?;
    Ok(report)
}

fn score_json(s: &HypothesisScore) -> serde_json::Value {
    serde_json::json!({
        "cause": s.cause.as_str(),
        "confidence": s.confidence.as_str(),
        "net": s.net,
        "independent_rules": s.independent_rules,
    })
}

/// Converts an analysis outcome into the stored form.
pub fn to_record(outcome: &AnalysisOutcome, facts: &crashlens_core::incident::IncidentFacts, now: UtcMillis) -> AnalysisRecord {
    AnalysisRecord {
        incident_id: outcome.incident_id,
        analyzer_version: outcome.analyzer_version.to_owned(),
        ruleset_version: outcome.ruleset_version,
        analyzed: now,
        classification: outcome.classification.as_str().to_owned(),
        primary_cause: outcome.primary.cause.as_str().to_owned(),
        confidence: outcome.primary.confidence.as_str().to_owned(),
        evidence_score: outcome.primary.net,
        alternatives_json: serde_json::Value::from(outcome.alternatives.iter().map(score_json).collect::<Vec<_>>()).to_string(),
        recommendations_json: serde_json::Value::from(
            recommendations(outcome.primary.cause).iter().map(|s| serde_json::Value::from(*s)).collect::<Vec<_>>(),
        )
        .to_string(),
        timeline_start: Some(UtcMillis(facts.occurred.0 - 30 * 60_000)),
        timeline_end: Some(UtcMillis(facts.occurred_latest.unwrap_or(facts.occurred).0 + 10 * 60_000)),
        evidence: outcome
            .evidence
            .iter()
            .map(|e| EvidenceRecord {
                hypothesis: e.hypothesis.as_str().to_owned(),
                polarity: e.polarity.as_str().to_owned(),
                rule_id: e.rule_id.clone(),
                weight: e.weight,
                description: e.description.clone(),
                observed: e.observed_at,
                source_table: e.source_table.clone(),
                source_row_id: e.source_row_id,
            })
            .collect(),
    }
}

/// Analyzes one incident and stores the result as its current analysis.
pub fn analyze_incident(conn: &mut Connection, incident_id: i64, pre_minutes: u32, post_minutes: u32, now: UtcMillis) -> rusqlite::Result<bool> {
    let Some((_, facts)) = sessions::load_incident_facts(conn, incident_id, pre_minutes, post_minutes)? else {
        return Ok(false);
    };
    let outcome = Engine::standard().analyze(&facts);
    sessions::save_analysis(conn, &to_record(&outcome, &facts, now))?;
    Ok(true)
}

/// Analyzes incidents without a current analysis from this ruleset.
/// Incidents detected less than `settle_ms` ago wait, so late events
/// (written during the boot that reported the crash) are included.
pub fn analyze_pending(
    conn: &mut Connection,
    pre_minutes: u32,
    post_minutes: u32,
    settle_ms: i64,
    now: UtcMillis,
    limit: i64,
) -> rusqlite::Result<usize> {
    let ids = sessions::incidents_needing_analysis(conn, crashlens_analyzer::RULESET_VERSION, limit)?;
    let mut done = 0;
    for id in ids {
        let detected: i64 = conn.query_row("SELECT detected_utc_ms FROM crash_incidents WHERE id = ?1", [id], |r| r.get(0))?;
        if now.0 - detected < settle_ms {
            continue;
        }
        if analyze_incident(conn, id, pre_minutes, post_minutes, now)? {
            done += 1;
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crashlens_storage::Database;

    const T: i64 = 1_800_000_000_000;

    fn event(c: &Connection, record: i64, provider: &str, id: u32, t: i64, data: &str) {
        c.execute(
            "INSERT INTO windows_events (channel, provider, event_id, record_id, time_created_utc_ms, data_json, ingested_utc_ms)
             VALUES ('System', ?1, ?2, ?3, ?4, ?5, 0)",
            rusqlite::params![provider, id, record, t, data],
        )
        .unwrap();
    }

    /// A simulated history: a clean boot, then a boot ended by a blue
    /// screen, then a boot ended by a power loss, then the current boot.
    #[test]
    fn simulated_history_is_reconstructed_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("d.db")).unwrap();
        db.migrate().unwrap();
        let min = 60_000;
        {
            let c = db.connection();
            let b1 = sessions::upsert_boot_session(c, Some(1), UtcMillis(T), UtcMillis(T), None).unwrap();
            let b2 = sessions::upsert_boot_session(c, Some(2), UtcMillis(T + 100 * min), UtcMillis(T + 100 * min), None).unwrap();
            sessions::upsert_boot_session(c, Some(3), UtcMillis(T + 300 * min), UtcMillis(T + 300 * min), None).unwrap();
            sessions::upsert_boot_session(c, Some(4), UtcMillis(T + 500 * min), UtcMillis(T + 500 * min), None).unwrap();
            // Boot 1 ends cleanly.
            event(c, 1, "EventLog", 6006, T + 90 * min, "{}");
            // Boot 2: CrashLens runs, then a blue screen.
            let s = sessions::start_service_session(c, "s2", b2, "0.1.0", UtcMillis(T + 101 * min), None).unwrap();
            c.execute("UPDATE service_sessions SET last_heartbeat_utc_ms = ?1 WHERE id = ?2", rusqlite::params![T + 250 * min, s]).unwrap();
            event(c, 2, "Application Error", 1000, T + 240 * min, "{}");
            event(c, 3, "Microsoft-Windows-Kernel-General", 12, T + 300 * min, "{}");
            event(c, 4, "Microsoft-Windows-Kernel-Power", 41, T + 301 * min, r#"{"BugcheckCode":"278"}"#);
            event(c, 5, "Microsoft-Windows-WER-SystemErrorReporting", 1001, T + 302 * min, r#"{"param1":"0x00000116 (0x1, 0x2, 0x3, 0x4)"}"#);
            // Boot 3: power loss (no bug check, no button).
            event(c, 6, "Application Error", 1000, T + 400 * min, "{}");
            event(c, 7, "Microsoft-Windows-Kernel-General", 12, T + 500 * min, "{}");
            event(c, 8, "Microsoft-Windows-Kernel-Power", 41, T + 501 * min, r#"{"BugcheckCode":"0","PowerButtonTimestamp":"0"}"#);
            let _ = b1;
        }
        let dump = FoundDump {
            path: r"C:\Windows\Minidump\a.dmp".into(),
            size_bytes: Some(10),
            modified_utc_ms: T + 302 * min,
            kind: "minidump",
        };
        let now = UtcMillis(T + 600 * min);
        let r = detect(db.connection_mut(), std::slice::from_ref(&dump), now).unwrap();
        assert_eq!(r, DetectionReport { new_incidents: 2, boot_ends: 3, new_dumps: 1 });
        let again = detect(db.connection_mut(), &[dump], now).unwrap();
        assert_eq!(again, DetectionReport::default(), "idempotent");

        let c = db.connection();
        let kinds: Vec<String> = c
            .prepare("SELECT end_kind FROM boot_sessions WHERE end_kind IS NOT NULL ORDER BY boot_time_utc_ms")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(kinds, ["clean", "unexpected", "unexpected"]);
        let incidents: Vec<(String, Option<i64>, i64)> = c
            .prepare("SELECT classification, bugcheck_code, occurred_utc_ms FROM crash_incidents ORDER BY occurred_utc_ms")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(incidents[0], ("blue_screen".to_owned(), Some(0x116), T + 250 * min), "bounded by the heartbeat");
        assert_eq!(incidents[1], ("unexpected_shutdown".to_owned(), None, T + 400 * min));

        // Analysis waits for the settle time, then runs once per ruleset.
        assert_eq!(analyze_pending(db.connection_mut(), 30, 10, 10 * min, UtcMillis(now.0 + min), 10).unwrap(), 0);
        assert_eq!(analyze_pending(db.connection_mut(), 30, 10, 10 * min, UtcMillis(now.0 + 11 * min), 10).unwrap(), 2);
        assert_eq!(analyze_pending(db.connection_mut(), 30, 10, 10 * min, UtcMillis(now.0 + 12 * min), 10).unwrap(), 0);
        let c = db.connection();
        let (cause, confidence): (String, String) = c
            .query_row(
                "SELECT ar.primary_cause, ar.confidence FROM analysis_results ar
                 JOIN crash_incidents ci ON ci.id = ar.crash_incident_id
                 WHERE ci.classification = 'unexpected_shutdown' AND ar.is_current = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((cause.as_str(), confidence.as_str()), ("unknown", "inconclusive"), "KP41 alone is inconclusive");
    }
}
