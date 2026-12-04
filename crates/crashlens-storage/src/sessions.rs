//! Boot and service sessions, incidents, crash dumps, inventory and
//! analysis results: the writes that need the database's answer, so they
//! run on the writer connection directly (at service start, or inside a
//! [`crate::WriterHandle::run_job`] closure), plus the loaders that turn
//! stored rows into [`crashlens_core::incident`] facts.

use crashlens_core::classification::{BootEndKind, IncidentClass};
use crashlens_core::incident::{
    DriverChangeFact, DumpFact, EventFact, IncidentFacts, MetricFacts, MetricPoint, PriorIncident,
    StorageHealth,
};
use crashlens_core::time::UtcMillis;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;

const DAY_MS: i64 = 24 * 3_600_000;

/// Boot times computed as "now − uptime" drift by clock adjustments; rows
/// this close are the same boot.
const BOOT_MATCH_WITH_COUNTER_MS: i64 = 10 * 60_000;
const BOOT_MATCH_WITHOUT_COUNTER_MS: i64 = 2 * 60_000;

/// Finds the row for the running boot, or creates it (decision D6:
/// Windows boot counter plus boot time).
pub fn upsert_boot_session(
    conn: &Connection,
    boot_counter: Option<i64>,
    boot_time: UtcMillis,
    now: UtcMillis,
    os_build: Option<&str>,
) -> rusqlite::Result<i64> {
    let tolerance = if boot_counter.is_some() {
        BOOT_MATCH_WITH_COUNTER_MS
    } else {
        BOOT_MATCH_WITHOUT_COUNTER_MS
    };
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM boot_sessions
             WHERE boot_counter IS ?1 AND ABS(boot_time_utc_ms - ?2) <= ?3
             ORDER BY id DESC LIMIT 1",
            params![boot_counter, boot_time.as_i64(), tolerance],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = existing {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO boot_sessions (boot_counter, boot_time_utc_ms, first_seen_utc_ms, os_build)
         VALUES (?1, ?2, ?3, ?4)",
        params![boot_counter, boot_time.as_i64(), now.as_i64(), os_build],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn start_service_session(
    conn: &Connection,
    uid: &str,
    boot_session_id: i64,
    app_version: &str,
    now: UtcMillis,
    mono_ms: Option<i64>,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO service_sessions (session_uid, boot_session_id, app_version, started_utc_ms,
             started_mono_ms, last_heartbeat_utc_ms, last_heartbeat_mono_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?4, ?5)",
        params![uid, boot_session_id, app_version, now.as_i64(), mono_ms],
    )?;
    Ok(conn.last_insert_rowid())
}

/// A stored boot session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootRow {
    pub id: i64,
    pub boot_counter: Option<i64>,
    pub boot_time: UtcMillis,
    pub last_heartbeat: Option<UtcMillis>,
    pub end_kind: Option<String>,
}

pub fn boot_sessions(conn: &Connection) -> rusqlite::Result<Vec<BootRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, boot_counter, boot_time_utc_ms, last_heartbeat_utc_ms, end_kind
         FROM boot_sessions ORDER BY boot_time_utc_ms, id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(BootRow {
            id: r.get(0)?,
            boot_counter: r.get(1)?,
            boot_time: UtcMillis(r.get(2)?),
            last_heartbeat: r.get::<_, Option<i64>>(3)?.map(UtcMillis),
            end_kind: r.get(4)?,
        })
    })?;
    rows.collect()
}

/// Records how a boot ended (only once; later calls do not overwrite it).
pub fn set_boot_end(
    conn: &Connection,
    boot_session_id: i64,
    ended: Option<UtcMillis>,
    kind: BootEndKind,
) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "UPDATE boot_sessions SET end_kind = ?1, ended_utc_ms = ?2
         WHERE id = ?3 AND end_kind IS NULL",
        params![kind.as_str(), ended.map(UtcMillis::as_i64), boot_session_id],
    )?;
    Ok(n == 1)
}

/// Service sessions as facts for detection.
pub fn service_session_facts(
    conn: &Connection,
) -> rusqlite::Result<Vec<SessionRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, session_uid, boot_session_id, started_utc_ms, last_heartbeat_utc_ms, stopped_utc_ms
         FROM service_sessions ORDER BY started_utc_ms, id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(SessionRow {
            id: r.get(0)?,
            uid: r.get(1)?,
            boot_session_id: r.get(2)?,
            started: UtcMillis(r.get(3)?),
            last_heartbeat: r.get::<_, Option<i64>>(4)?.map(UtcMillis),
            stopped: r.get::<_, Option<i64>>(5)?.map(UtcMillis),
        })
    })?;
    rows.collect()
}

/// A stored service session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub id: i64,
    pub uid: String,
    pub boot_session_id: Option<i64>,
    pub started: UtcMillis,
    pub last_heartbeat: Option<UtcMillis>,
    pub stopped: Option<UtcMillis>,
}

/// All heartbeat times known (service and boot sessions).
pub fn heartbeat_times(conn: &Connection) -> rusqlite::Result<Vec<UtcMillis>> {
    let mut stmt = conn.prepare(
        "SELECT last_heartbeat_utc_ms FROM service_sessions WHERE last_heartbeat_utc_ms IS NOT NULL
         UNION SELECT last_heartbeat_utc_ms FROM boot_sessions WHERE last_heartbeat_utc_ms IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |r| Ok(UtcMillis(r.get(0)?)))?;
    rows.collect()
}

/// Parses a stored `data_json` object into string fields. Non-string
/// values keep their JSON text; anything unparseable gives no fields.
pub fn parse_data_json(text: &str) -> BTreeMap<String, String> {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Object(map)) => map
            .into_iter()
            .map(|(k, v)| {
                let s = match v {
                    serde_json::Value::String(s) => s,
                    other => other.to_string(),
                };
                (k, s)
            })
            .collect(),
        _ => BTreeMap::new(),
    }
}

fn event_fact(r: &rusqlite::Row<'_>) -> rusqlite::Result<EventFact> {
    let data: String = r.get(6)?;
    Ok(EventFact {
        row_id: r.get(0)?,
        channel: r.get(1)?,
        provider: r.get(2)?,
        event_id: r.get(3)?,
        time: UtcMillis(r.get(4)?),
        // Column 5 (category) is not part of the fact.
        data: parse_data_json(&data),
    })
}

const EVENT_COLUMNS: &str =
    "id, channel, provider, event_id, time_created_utc_ms, category, data_json";

/// Watched events in `[from, to]`, oldest first, at most `limit`.
pub fn events_between(
    conn: &Connection,
    from: UtcMillis,
    to: UtcMillis,
    limit: i64,
) -> rusqlite::Result<Vec<EventFact>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {EVENT_COLUMNS} FROM windows_events
         WHERE time_created_utc_ms BETWEEN ?1 AND ?2
         ORDER BY time_created_utc_ms, id LIMIT ?3"
    ))?;
    let rows = stmt.query_map(params![from.as_i64(), to.as_i64(), limit], event_fact)?;
    rows.collect()
}

/// Events used for crash detection: boot, shutdown and crash markers and
/// everything else from the same categories, since `since`.
pub fn detection_events(conn: &Connection, since: UtcMillis) -> rusqlite::Result<Vec<EventFact>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {EVENT_COLUMNS} FROM windows_events
         WHERE time_created_utc_ms >= ?1
         ORDER BY time_created_utc_ms, id LIMIT 200000"
    ))?;
    let rows = stmt.query_map(params![since.as_i64()], event_fact)?;
    rows.collect()
}

/// An incident to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewIncident {
    pub uid: String,
    pub boot_session_id: Option<i64>,
    pub classification: IncidentClass,
    pub detection_source: String,
    pub detected: UtcMillis,
    pub occurred: Option<UtcMillis>,
    pub occurred_earliest: Option<UtcMillis>,
    pub occurred_latest: Option<UtcMillis>,
    pub bugcheck_code: Option<u32>,
    pub bugcheck_params: Option<String>,
    pub notes: Option<String>,
}

/// Inserts the incident unless one with the same uid exists. Returns the
/// new row id, or `None` if it was already stored.
pub fn insert_incident(conn: &Connection, i: &NewIncident) -> rusqlite::Result<Option<i64>> {
    let n = conn.execute(
        "INSERT INTO crash_incidents (incident_uid, boot_session_id, classification, detection_source,
             detected_utc_ms, occurred_utc_ms, occurred_earliest_utc_ms, occurred_latest_utc_ms,
             bugcheck_code, bugcheck_params, notes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT (incident_uid) DO NOTHING",
        params![
            i.uid,
            i.boot_session_id,
            i.classification.as_str(),
            i.detection_source,
            i.detected.as_i64(),
            i.occurred.map(UtcMillis::as_i64),
            i.occurred_earliest.map(UtcMillis::as_i64),
            i.occurred_latest.map(UtcMillis::as_i64),
            i.bugcheck_code,
            i.bugcheck_params,
            i.notes,
        ],
    )?;
    Ok((n == 1).then(|| conn.last_insert_rowid()))
}

/// Incidents whose current analysis is missing or older than `ruleset`.
pub fn incidents_needing_analysis(conn: &Connection, ruleset: u32, limit: i64) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT ci.id FROM crash_incidents ci
         LEFT JOIN analysis_results ar ON ar.crash_incident_id = ci.id AND ar.is_current = 1
         WHERE ci.status != 'dismissed' AND (ar.id IS NULL OR ar.ruleset_version < ?1)
         ORDER BY ci.id LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![ruleset, limit], |r| r.get(0))?;
    rows.collect()
}

/// A crash dump file found on disk (metadata only; the file stays where it is).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpFile {
    pub path: String,
    pub size_bytes: Option<i64>,
    pub modified: UtcMillis,
    pub kind: &'static str,
}

/// Stores newly found dump files and links each to the incident whose
/// occurrence window contains its time (dumps are written during the next
/// boot, so up to 30 minutes after the latest bound). Returns how many
/// were new.
pub fn record_dumps(conn: &Connection, files: &[DumpFile], now: UtcMillis) -> rusqlite::Result<usize> {
    let mut new = 0;
    for f in files {
        let incident = incident_for_dump(conn, f.modified.as_i64())?;
        new += conn.execute(
            "INSERT INTO crash_dumps (crash_incident_id, file_path, file_size_bytes, file_modified_utc_ms,
                 dump_kind, discovered_utc_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (file_path, file_modified_utc_ms) DO NOTHING",
            params![incident, f.path, f.size_bytes, f.modified.as_i64(), f.kind, now.as_i64()],
        )?;
    }
    // Dumps found before their incident was detected. Relinked row by row
    // with the same query: SQLite does not resolve outer-table columns in
    // the ORDER BY of a correlated subquery inside UPDATE.
    let unlinked: Vec<(i64, i64)> = {
        let mut stmt = conn.prepare(
            "SELECT id, file_modified_utc_ms FROM crash_dumps WHERE crash_incident_id IS NULL",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (id, modified) in unlinked {
        if let Some(incident) = incident_for_dump(conn, modified)? {
            conn.execute(
                "UPDATE crash_dumps SET crash_incident_id = ?1 WHERE id = ?2",
                params![incident, id],
            )?;
        }
    }
    Ok(new)
}

/// The incident a dump written at `modified_ms` belongs to: the one whose
/// occurrence window (minus 1 minute, plus 30 minutes) contains it, nearest
/// first.
fn incident_for_dump(conn: &Connection, modified_ms: i64) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM crash_incidents
         WHERE ?1 BETWEEN COALESCE(occurred_earliest_utc_ms, occurred_utc_ms, detected_utc_ms) - 60000
                       AND COALESCE(occurred_latest_utc_ms, occurred_utc_ms, detected_utc_ms) + 1800000
         ORDER BY ABS(COALESCE(occurred_latest_utc_ms, occurred_utc_ms) - ?1) LIMIT 1",
        params![modified_ms],
        |r| r.get(0),
    )
    .optional()
}

/// Dump analysis status (`crash_dumps.analysis_status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DumpAnalysisStatus {
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
    ToolUnavailable,
}

impl DumpAnalysisStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::ToolUnavailable => "tool_unavailable",
        }
    }
}

pub fn set_dump_analysis(
    conn: &Connection,
    dump_id: i64,
    status: DumpAnalysisStatus,
    analysis_json: Option<&str>,
    now: UtcMillis,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE crash_dumps SET analysis_status = ?1, analysis_json = COALESCE(?2, analysis_json),
             analyzed_utc_ms = ?3 WHERE id = ?4",
        params![status.as_str(), analysis_json, now.as_i64(), dump_id],
    )?;
    Ok(())
}

/// One installed or loaded driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverEntry {
    pub device_name: String,
    pub device_class: Option<String>,
    pub driver_provider: Option<String>,
    pub driver_version: Option<String>,
    pub driver_date: Option<String>,
    pub inf_name: Option<String>,
}

impl DriverEntry {
    fn fingerprint(&self) -> String {
        format!(
            "{}|{}|{}",
            self.device_name.to_ascii_lowercase(),
            self.driver_version.as_deref().unwrap_or(""),
            self.driver_date.as_deref().unwrap_or("")
        )
    }
}

/// Compares a driver snapshot with the last one, stores changed entries
/// and the differences (`driver_changes`, source `inventory_diff`). The
/// first snapshot records the entries and no changes. Returns the number
/// of changes.
pub fn store_driver_inventory(conn: &mut Connection, drivers: &[DriverEntry], now: UtcMillis) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let first = !tx.query_row("SELECT EXISTS (SELECT 1 FROM driver_inventory)", [], |r| r.get::<_, bool>(0))?;
    // Latest entry per device.
    let mut previous: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
    {
        let mut stmt = tx.prepare(
            "SELECT d.device_name, d.fingerprint, d.driver_version FROM driver_inventory d
             WHERE d.id = (SELECT MAX(id) FROM driver_inventory WHERE device_name = d.device_name)
               AND d.fingerprint != 'removed'",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?)))?;
        for row in rows {
            let (name, fp, version) = row?;
            previous.insert(name.to_ascii_lowercase(), (fp, version));
        }
    }
    let mut changes = 0;
    let mut seen = std::collections::BTreeSet::new();
    for d in drivers {
        let key = d.device_name.to_ascii_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        let fp = d.fingerprint();
        let change = match previous.get(&key) {
            Some((old_fp, _)) if *old_fp == fp => continue,
            Some((_, old_version)) => Some(("updated", old_version.clone())),
            None if first => None,
            None => Some(("added", None)),
        };
        tx.execute(
            "INSERT INTO driver_inventory (captured_utc_ms, device_name, device_class, driver_provider,
                 driver_version, driver_date, inf_name, fingerprint)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![now.as_i64(), d.device_name, d.device_class, d.driver_provider, d.driver_version,
                d.driver_date, d.inf_name, fp],
        )?;
        if let Some((kind, old_version)) = change {
            tx.execute(
                "INSERT INTO driver_changes (detected_utc_ms, change_kind, device_name, inf_name,
                     old_version, new_version, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'inventory_diff')",
                params![now.as_i64(), kind, d.device_name, d.inf_name, old_version, d.driver_version],
            )?;
            changes += 1;
        }
    }
    for (key, (_, old_version)) in &previous {
        if !seen.contains(key) {
            // Keep the original spelling from the stored row.
            let name: String = tx.query_row(
                "SELECT device_name FROM driver_inventory WHERE lower(device_name) = ?1 ORDER BY id DESC LIMIT 1",
                params![key],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO driver_inventory (captured_utc_ms, device_name, fingerprint) VALUES (?1, ?2, 'removed')",
                params![now.as_i64(), name],
            )?;
            tx.execute(
                "INSERT INTO driver_changes (detected_utc_ms, change_kind, device_name, old_version, source)
                 VALUES (?1, 'removed', ?2, ?3, 'inventory_diff')",
                params![now.as_i64(), name, old_version],
            )?;
            changes += 1;
        }
    }
    tx.commit()?;
    Ok(changes)
}

/// Hardware inventory component (`hardware_inventory.component`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardwareComponent {
    Cpu,
    Gpu,
    Memory,
    Motherboard,
    Bios,
    Storage,
    Os,
    SensorProvider,
}

impl HardwareComponent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Memory => "memory",
            Self::Motherboard => "motherboard",
            Self::Bios => "bios",
            Self::Storage => "storage",
            Self::Os => "os",
            Self::SensorProvider => "sensor_provider",
        }
    }
}

/// Stores a hardware item unless an identical one (same fingerprint) is
/// already stored. Returns true if stored.
pub fn store_hardware_item(
    conn: &Connection,
    component: HardwareComponent,
    name: &str,
    properties_json: &str,
    boot_session_id: Option<i64>,
    now: UtcMillis,
) -> rusqlite::Result<bool> {
    let fingerprint = format!("{}|{}|{}", component.as_str(), name, properties_json);
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM hardware_inventory WHERE fingerprint = ?1)",
        params![fingerprint],
        |r| r.get(0),
    )?;
    if exists {
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO hardware_inventory (captured_utc_ms, boot_session_id, component, name, properties_json, fingerprint)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![now.as_i64(), boot_session_id, component.as_str(), name, properties_json, fingerprint],
    )?;
    Ok(true)
}

/// One evidence row of an analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct EvidenceRecord {
    pub hypothesis: String,
    pub polarity: String,
    pub rule_id: String,
    pub weight: f64,
    pub description: String,
    pub observed: Option<UtcMillis>,
    pub source_table: Option<String>,
    pub source_row_id: Option<i64>,
}

/// An analysis result to store (strings come from the analyzer's
/// `as_str()` values).
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisRecord {
    pub incident_id: i64,
    pub analyzer_version: String,
    pub ruleset_version: u32,
    pub analyzed: UtcMillis,
    pub classification: String,
    pub primary_cause: String,
    pub confidence: String,
    pub evidence_score: f64,
    pub alternatives_json: String,
    pub recommendations_json: String,
    pub timeline_start: Option<UtcMillis>,
    pub timeline_end: Option<UtcMillis>,
    pub evidence: Vec<EvidenceRecord>,
}

/// Stores an analysis as the incident's current one; earlier analyses are
/// kept as history. Updates the incident status. Returns the result id.
pub fn save_analysis(conn: &mut Connection, a: &AnalysisRecord) -> rusqlite::Result<i64> {
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE analysis_results SET is_current = 0 WHERE crash_incident_id = ?1 AND is_current = 1",
        params![a.incident_id],
    )?;
    tx.execute(
        "INSERT INTO analysis_results (crash_incident_id, analyzer_version, ruleset_version, analyzed_utc_ms,
             classification, primary_cause, confidence, evidence_score, alternatives_json,
             recommendations_json, timeline_start_utc_ms, timeline_end_utc_ms, is_current)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1)",
        params![
            a.incident_id,
            a.analyzer_version,
            a.ruleset_version,
            a.analyzed.as_i64(),
            a.classification,
            a.primary_cause,
            a.confidence,
            a.evidence_score,
            a.alternatives_json,
            a.recommendations_json,
            a.timeline_start.map(UtcMillis::as_i64),
            a.timeline_end.map(UtcMillis::as_i64),
        ],
    )?;
    let result_id = tx.last_insert_rowid();
    {
        let mut stmt = tx.prepare(
            "INSERT INTO analysis_evidence (analysis_result_id, hypothesis, polarity, rule_id, weight,
                 description, observed_utc_ms, source_table, source_row_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for e in &a.evidence {
            stmt.execute(params![
                result_id,
                e.hypothesis,
                e.polarity,
                e.rule_id,
                e.weight,
                e.description,
                e.observed.map(UtcMillis::as_i64),
                e.source_table,
                e.source_row_id,
            ])?;
        }
    }
    let status = if a.confidence == "inconclusive" { "inconclusive" } else { "analyzed" };
    tx.execute(
        "UPDATE crash_incidents SET status = ?1 WHERE id = ?2 AND status != 'dismissed'",
        params![status, a.incident_id],
    )?;
    tx.commit()?;
    Ok(result_id)
}

/// Faulting module and bug check from a dump's stored analysis JSON
/// (`{"faulting_module": "...", "bugcheck_code": 292}`).
fn dump_analysis_fields(json: Option<&str>) -> (Option<String>, Option<u32>) {
    let Some(Ok(serde_json::Value::Object(map))) = json.map(serde_json::from_str::<serde_json::Value>) else {
        return (None, None);
    };
    let module = map.get("faulting_module").and_then(|v| v.as_str()).map(str::to_owned);
    let code = map
        .get("bugcheck_code")
        .and_then(serde_json::Value::as_u64)
        .and_then(|c| u32::try_from(c).ok());
    (module, code)
}

fn series(conn: &Connection, sql: &str, from: i64, to: i64) -> rusqlite::Result<Vec<MetricPoint>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params![from, to], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        if let (ts, Some(v)) = row? {
            out.push(MetricPoint { ts: UtcMillis(ts), value: v });
        }
    }
    Ok(out)
}

/// Loads everything the rules may use for one incident.
pub fn load_incident_facts(
    conn: &Connection,
    incident_id: i64,
    pre_minutes: u32,
    post_minutes: u32,
) -> rusqlite::Result<Option<(String, IncidentFacts)>> {
    let row = conn
        .query_row(
            "SELECT incident_uid, classification,
                    COALESCE(occurred_utc_ms, occurred_latest_utc_ms, detected_utc_ms),
                    occurred_earliest_utc_ms, occurred_latest_utc_ms, bugcheck_code
             FROM crash_incidents WHERE id = ?1",
            params![incident_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((uid, class, occurred, earliest, latest, bugcheck)) = row else {
        return Ok(None);
    };
    let classification = IncidentClass::parse(&class).unwrap_or(IncidentClass::Unknown);
    let mut f = IncidentFacts::empty(incident_id, classification, UtcMillis(occurred));
    f.occurred_earliest = earliest.map(UtcMillis);
    f.occurred_latest = latest.map(UtcMillis);
    f.bugcheck_code = bugcheck.and_then(|c| u32::try_from(c).ok());

    let post = i64::from(post_minutes) * 60_000;
    let event_end = latest.unwrap_or(occurred).max(occurred) + post;
    f.events = events_between(conn, UtcMillis(occurred - 30 * DAY_MS), UtcMillis(event_end), 50_000)?;

    let pre = i64::from(pre_minutes) * 60_000;
    let (from, to) = (occurred - pre, occurred);
    f.metrics = MetricFacts {
        cpu_usage_pct: series(conn, "SELECT ts_utc_ms, usage_pct FROM cpu_metrics WHERE ts_utc_ms BETWEEN ?1 AND ?2 ORDER BY ts_utc_ms", from, to)?,
        cpu_temp_c: series(conn, "SELECT ts_utc_ms, temp_c FROM cpu_metrics WHERE ts_utc_ms BETWEEN ?1 AND ?2 ORDER BY ts_utc_ms", from, to)?,
        gpu_usage_pct: series(conn, "SELECT ts_utc_ms, usage_pct FROM gpu_metrics WHERE ts_utc_ms BETWEEN ?1 AND ?2 ORDER BY ts_utc_ms", from, to)?,
        gpu_temp_c: series(conn, "SELECT ts_utc_ms, temp_c FROM gpu_metrics WHERE ts_utc_ms BETWEEN ?1 AND ?2 ORDER BY ts_utc_ms", from, to)?,
        commit_pct: series(
            conn,
            "SELECT ts_utc_ms, 100.0 * commit_used_bytes / commit_limit_bytes FROM memory_metrics
             WHERE ts_utc_ms BETWEEN ?1 AND ?2 AND commit_limit_bytes > 0 ORDER BY ts_utc_ms",
            from,
            to,
        )?,
    };

    {
        let mut stmt = conn.prepare(
            "SELECT id, file_path, file_modified_utc_ms, analysis_json FROM crash_dumps
             WHERE crash_incident_id = ?1 ORDER BY file_modified_utc_ms",
        )?;
        let rows = stmt.query_map(params![incident_id], |r| {
            let path: String = r.get(1)?;
            let json: Option<String> = r.get(3)?;
            let (module, code) = dump_analysis_fields(json.as_deref());
            Ok(DumpFact {
                row_id: r.get(0)?,
                file_name: path.rsplit(['\\', '/']).next().unwrap_or(&path).to_owned(),
                modified: UtcMillis(r.get(2)?),
                faulting_module: module,
                bugcheck_code: code,
            })
        })?;
        f.dumps = rows.collect::<rusqlite::Result<_>>()?;
    }

    {
        let mut stmt = conn.prepare(
            "SELECT id, detected_utc_ms, device_name, change_kind FROM driver_changes
             WHERE detected_utc_ms BETWEEN ?1 AND ?2 ORDER BY detected_utc_ms",
        )?;
        let rows = stmt.query_map(params![occurred - 7 * DAY_MS, occurred], |r| {
            Ok(DriverChangeFact {
                row_id: r.get(0)?,
                detected: UtcMillis(r.get(1)?),
                device_name: r.get(2)?,
                change_kind: r.get(3)?,
            })
        })?;
        f.driver_changes = rows.collect::<rusqlite::Result<_>>()?;
    }

    {
        let mut stmt = conn.prepare(
            "SELECT ci.id, COALESCE(ci.occurred_utc_ms, ci.occurred_latest_utc_ms, ci.detected_utc_ms),
                    ci.classification, ci.bugcheck_code,
                    (SELECT cd.analysis_json FROM crash_dumps cd WHERE cd.crash_incident_id = ci.id
                       AND cd.analysis_json IS NOT NULL ORDER BY cd.id LIMIT 1)
             FROM crash_incidents ci
             WHERE ci.id != ?1 AND COALESCE(ci.occurred_utc_ms, ci.occurred_latest_utc_ms, ci.detected_utc_ms) < ?2
             ORDER BY 2 DESC LIMIT 200",
        )?;
        let rows = stmt.query_map(params![incident_id, occurred], |r| {
            let json: Option<String> = r.get(4)?;
            let (module, _) = dump_analysis_fields(json.as_deref());
            Ok(PriorIncident {
                incident_id: r.get(0)?,
                occurred: UtcMillis(r.get(1)?),
                classification: IncidentClass::parse(&r.get::<_, String>(2)?).unwrap_or(IncidentClass::Unknown),
                bugcheck_code: r.get::<_, Option<i64>>(3)?.and_then(|c| u32::try_from(c).ok()),
                faulting_module: module,
            })
        })?;
        f.prior_incidents = rows.collect::<rusqlite::Result<_>>()?;
    }

    let health: Vec<f64> = {
        let mut stmt = conn.prepare(
            "SELECT value FROM sensor_readings
             WHERE kind = 'health' AND value IS NOT NULL AND ts_utc_ms BETWEEN ?1 AND ?2",
        )?;
        let rows = stmt.query_map(params![occurred - DAY_MS, occurred], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    f.storage_health = if health.iter().any(|v| *v > 0.0) {
        StorageHealth::CriticalWarning
    } else if health.is_empty() {
        StorageHealth::Unknown
    } else {
        StorageHealth::Healthy
    };

    f.last_heartbeat_before = conn
        .query_row(
            "SELECT MAX(last_heartbeat_utc_ms) FROM service_sessions WHERE last_heartbeat_utc_ms <= ?1",
            params![occurred],
            |r| r.get::<_, Option<i64>>(0),
        )?
        .map(UtcMillis);
    f.driver_inventory_available = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM driver_inventory WHERE captured_utc_ms <= ?1)",
        params![occurred],
        |r| r.get(0),
    )?;
    Ok(Some((uid, f)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;

    fn open() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Database::open_writer(&dir.path().join("t.db")).unwrap();
        db.migrate().unwrap();
        (dir, db)
    }

    #[test]
    fn boot_sessions_are_matched_within_tolerance() {
        let (_d, db) = open();
        let c = db.connection();
        let a = upsert_boot_session(c, Some(41), UtcMillis(1_000_000), UtcMillis(2_000_000), None).unwrap();
        let b = upsert_boot_session(c, Some(41), UtcMillis(1_090_000), UtcMillis(2_100_000), None).unwrap();
        assert_eq!(a, b, "same counter, boot time drifted 90 s");
        let other = upsert_boot_session(c, Some(42), UtcMillis(1_000_000), UtcMillis(2_000_000), None).unwrap();
        assert_ne!(a, other);
        let no_counter = upsert_boot_session(c, None, UtcMillis(1_000_000), UtcMillis(2_000_000), None).unwrap();
        assert_ne!(a, no_counter);
        assert!(set_boot_end(c, a, Some(UtcMillis(5)), BootEndKind::Clean).unwrap());
        assert!(!set_boot_end(c, a, None, BootEndKind::Unexpected).unwrap(), "set only once");
    }

    #[test]
    fn incidents_are_stored_once_and_dumps_link_to_them() {
        let (_d, db) = open();
        let c = db.connection();
        let incident = NewIncident {
            uid: "evt-x".into(),
            boot_session_id: None,
            classification: IncidentClass::BlueScreen,
            detection_source: "event_log".into(),
            detected: UtcMillis(10_000_000),
            occurred: Some(UtcMillis(5_000_000)),
            occurred_earliest: Some(UtcMillis(5_000_000)),
            occurred_latest: Some(UtcMillis(6_000_000)),
            bugcheck_code: Some(0x124),
            bugcheck_params: None,
            notes: None,
        };
        let id = insert_incident(c, &incident).unwrap().unwrap();
        assert_eq!(insert_incident(c, &incident).unwrap(), None);
        let dump = DumpFile { path: "C:\\Windows\\Minidump\\a.dmp".into(), size_bytes: Some(1), modified: UtcMillis(6_100_000), kind: "minidump" };
        let unrelated = DumpFile { path: "C:\\Windows\\Minidump\\b.dmp".into(), size_bytes: None, modified: UtcMillis(90_000_000), kind: "minidump" };
        assert_eq!(record_dumps(c, &[dump.clone(), unrelated], UtcMillis(7)).unwrap(), 2);
        assert_eq!(record_dumps(c, &[dump], UtcMillis(8)).unwrap(), 0, "known dumps are skipped");
        let linked: i64 = c.query_row("SELECT COUNT(*) FROM crash_dumps WHERE crash_incident_id = ?1", [id], |r| r.get(0)).unwrap();
        assert_eq!(linked, 1);
        assert_eq!(incidents_needing_analysis(c, 1, 10).unwrap(), [id]);
    }

    #[test]
    fn dumps_found_before_their_incident_are_relinked() {
        let (_d, db) = open();
        let c = db.connection();
        let dump = DumpFile { path: "C:\\Windows\\Minidump\\early.dmp".into(), size_bytes: Some(1), modified: UtcMillis(6_100_000), kind: "minidump" };
        let far = DumpFile { path: "C:\\Windows\\Minidump\\far.dmp".into(), size_bytes: None, modified: UtcMillis(90_000_000), kind: "minidump" };
        assert_eq!(record_dumps(c, &[dump, far], UtcMillis(1)).unwrap(), 2);
        let incident = NewIncident {
            uid: "evt-late".into(),
            boot_session_id: None,
            classification: IncidentClass::BlueScreen,
            detection_source: "event_log".into(),
            detected: UtcMillis(10_000_000),
            occurred: Some(UtcMillis(5_000_000)),
            occurred_earliest: Some(UtcMillis(5_000_000)),
            occurred_latest: Some(UtcMillis(6_000_000)),
            bugcheck_code: None,
            bugcheck_params: None,
            notes: None,
        };
        let id = insert_incident(c, &incident).unwrap().unwrap();
        assert_eq!(record_dumps(c, &[], UtcMillis(2)).unwrap(), 0);
        let link = |p: &str| -> Option<i64> {
            c.query_row("SELECT crash_incident_id FROM crash_dumps WHERE file_path = ?1", [p], |r| r.get(0)).unwrap()
        };
        assert_eq!(link("C:\\Windows\\Minidump\\early.dmp"), Some(id));
        assert_eq!(link("C:\\Windows\\Minidump\\far.dmp"), None, "outside every window stays unlinked");
    }

    #[test]
    fn driver_inventory_diff_records_changes() {
        let (_d, mut db) = open();
        let d = |name: &str, v: &str| DriverEntry {
            device_name: name.into(),
            device_class: None,
            driver_provider: None,
            driver_version: Some(v.into()),
            driver_date: None,
            inf_name: None,
        };
        let c = db.connection_mut();
        assert_eq!(store_driver_inventory(c, &[d("nvlddmkm.sys", "1"), d("stornvme.sys", "1")], UtcMillis(1)).unwrap(), 0);
        assert_eq!(store_driver_inventory(c, &[d("nvlddmkm.sys", "1"), d("stornvme.sys", "1")], UtcMillis(2)).unwrap(), 0);
        assert_eq!(store_driver_inventory(c, &[d("nvlddmkm.sys", "2"), d("new.sys", "1")], UtcMillis(3)).unwrap(), 3);
        let kinds: Vec<String> = c
            .prepare("SELECT change_kind || ':' || device_name || ':' || COALESCE(old_version, '-') FROM driver_changes ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(kinds, ["updated:nvlddmkm.sys:1", "added:new.sys:-", "removed:stornvme.sys:1"]);
        // A removed driver that comes back is "added" again.
        assert_eq!(store_driver_inventory(c, &[d("nvlddmkm.sys", "2"), d("new.sys", "1"), d("stornvme.sys", "1")], UtcMillis(4)).unwrap(), 1);
    }

    #[test]
    fn analysis_is_saved_with_history_and_loaded_facts_are_complete() {
        let (_d, mut db) = open();
        let id = {
            let c = db.connection();
            c.execute(
                "INSERT INTO windows_events (channel, provider, event_id, record_id, time_created_utc_ms, data_json, ingested_utc_ms)
                 VALUES ('System', 'Display', 4101, 1, 4000000, '{\"Data1\":\"nvlddmkm\",\"n\":3}', 0)",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO memory_metrics (ts_utc_ms, commit_used_bytes, commit_limit_bytes) VALUES (4900000, 90, 100)",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO sensor_readings (ts_utc_ms, provider, sensor_key, kind, value) VALUES (4000000, 'nvme', 'disk0', 'health', 0)",
                [],
            )
            .unwrap();
            insert_incident(c, &NewIncident {
                uid: "evt-y".into(),
                boot_session_id: None,
                classification: IncidentClass::UnexpectedShutdown,
                detection_source: "event_log".into(),
                detected: UtcMillis(6_000_000),
                occurred: Some(UtcMillis(5_000_000)),
                occurred_earliest: None,
                occurred_latest: Some(UtcMillis(5_500_000)),
                bugcheck_code: None,
                bugcheck_params: None,
                notes: None,
            })
            .unwrap()
            .unwrap()
        };
        let (uid, f) = load_incident_facts(db.connection(), id, 30, 10).unwrap().unwrap();
        assert_eq!(uid, "evt-y");
        assert_eq!(f.events.len(), 1);
        assert_eq!(f.events[0].field("Data1"), Some("nvlddmkm"));
        assert_eq!(f.events[0].field("n"), Some("3"));
        assert_eq!(f.metrics.commit_pct.len(), 1);
        assert!((f.metrics.commit_pct[0].value - 90.0).abs() < 1e-9);
        assert_eq!(f.storage_health, StorageHealth::Healthy);
        assert!(!f.driver_inventory_available);

        let record = |confidence: &str| AnalysisRecord {
            incident_id: id,
            analyzer_version: "0.1.0".into(),
            ruleset_version: 1,
            analyzed: UtcMillis(7),
            classification: "unexpected_shutdown".into(),
            primary_cause: "unknown".into(),
            confidence: confidence.into(),
            evidence_score: 0.0,
            alternatives_json: "[]".into(),
            recommendations_json: "[]".into(),
            timeline_start: None,
            timeline_end: None,
            evidence: vec![EvidenceRecord {
                hypothesis: "power_instability".into(),
                polarity: "supporting".into(),
                rule_id: "R-KP41".into(),
                weight: 1.0,
                description: "x".into(),
                observed: None,
                source_table: Some("windows_events".into()),
                source_row_id: Some(1),
            }],
        };
        save_analysis(db.connection_mut(), &record("inconclusive")).unwrap();
        save_analysis(db.connection_mut(), &record("low")).unwrap();
        let c = db.connection();
        let (current, total): (i64, i64) = c
            .query_row("SELECT SUM(is_current), COUNT(*) FROM analysis_results", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((current, total), (1, 2));
        let status: String = c.query_row("SELECT status FROM crash_incidents WHERE id = ?1", [id], |r| r.get(0)).unwrap();
        assert_eq!(status, "analyzed");
        assert!(incidents_needing_analysis(c, 1, 10).unwrap().is_empty());
        assert_eq!(incidents_needing_analysis(c, 2, 10).unwrap(), [id], "a newer ruleset re-analyzes");
    }
}
