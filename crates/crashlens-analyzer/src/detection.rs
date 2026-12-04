//! Crash detection from stored facts (Phase 4).
//!
//! Everything here is a pure function of events and sessions, so the same
//! detection runs at service start (reconciling the previous boot), after
//! the event backfill (reconstructing older crashes) and in tests with
//! simulated sequences.
//!
//! * **System crashes** are found from the markers Windows writes when it
//!   starts after an unclean end: Kernel-Power 41, EventLog 6008 and the
//!   WER bug check report 1001. Markers within [`CLUSTER_MS`] of the first
//!   one form one incident.
//! * **Occurrence bounds**: the latest possible time is the start of the
//!   boot that reported the crash; the earliest is the last sign of life
//!   before it (the last event of the previous boot, or a CrashLens
//!   heartbeat). The estimate is the earliest bound, because that is
//!   where the analysis window must end.
//! * **Application crashes** (Application Error 1000 and similar) are not
//!   desktop crashes and never create an incident here.
//! * **A stopped monitoring service** is not a desktop crash: a service
//!   session that ended without a stop record, followed by another session
//!   in the same boot, is a `monitoring_interruption`.

use crashlens_core::classification::{BootEndKind, IncidentClass};
use crashlens_core::incident::{parse_u64, EventFact};
use crashlens_core::time::UtcMillis;

const KERNEL_POWER: &str = "Microsoft-Windows-Kernel-Power";
const KERNEL_GENERAL: &str = "Microsoft-Windows-Kernel-General";
const EVENTLOG: &str = "EventLog";
const WER_SYSTEM: &str = "Microsoft-Windows-WER-SystemErrorReporting";
const USER32: &str = "User32";

/// Crash markers this close to the first one belong to the same incident.
pub const CLUSTER_MS: i64 = 15 * 60_000;
/// How far before a crash marker the boot-start event may be.
const BOOT_START_LOOKBACK_MS: i64 = 30 * 60_000;
/// Start markers of one boot are written within this span of each other.
const SAME_BOOT_MARKERS_MS: i64 = 2 * 60_000;
/// The last sign of life is only searched this far back.
const LIFE_LOOKBACK_MS: i64 = 7 * 24 * 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedIncident {
    /// Stable identifier: detecting the same crash again yields the same
    /// value, so the incident is stored once.
    pub uid: String,
    pub classification: IncidentClass,
    pub detection_source: &'static str,
    pub occurred: UtcMillis,
    pub occurred_earliest: Option<UtcMillis>,
    pub occurred_latest: Option<UtcMillis>,
    pub bugcheck_code: Option<u32>,
    pub bugcheck_params: Option<String>,
    /// Marker events (`windows_events.id`) the incident is based on.
    pub marker_row_ids: Vec<i64>,
    pub notes: String,
}

/// True for an event that Windows writes after an unclean end.
pub fn is_crash_marker(e: &EventFact) -> bool {
    e.is(KERNEL_POWER, 41) || e.is(EVENTLOG, 6008) || e.is(WER_SYSTEM, 1001)
}

fn is_boot_start(e: &EventFact) -> bool {
    e.is(KERNEL_GENERAL, 12) || e.is(EVENTLOG, 6005) || e.is(EVENTLOG, 6009)
}

/// Bug check code and parameter text from a WER 1001 `param1`, e.g.
/// `0x00000124 (0x0000000000000000, 0xffff…, …)`.
pub fn parse_wer_bugcheck(param1: &str) -> Option<(u32, Option<String>)> {
    let text = param1.trim();
    let (code, rest) = match text.find(char::is_whitespace) {
        Some(i) => (&text[..i], text[i..].trim()),
        None => (text, ""),
    };
    let code = u32::try_from(parse_u64(code)?).ok()?;
    let params = rest
        .strip_prefix('(')
        .and_then(|r| r.strip_suffix(')'))
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty());
    Some((code, params))
}

fn kp41_bugcheck(e: &EventFact) -> Option<u32> {
    e.field_u64("BugcheckCode").and_then(|c| u32::try_from(c).ok())
}

fn kp41_power_button(e: &EventFact) -> bool {
    let pressed = e.field_u64("PowerButtonTimestamp").is_some_and(|v| v != 0);
    let long = e
        .field("LongPowerButtonPressDetected")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    pressed || long
}

/// Finds system crashes in `events` (all watched events, any order).
/// `heartbeats` are CrashLens's last-alive times (any order).
pub fn detect_crashes(events: &[EventFact], heartbeats: &[UtcMillis]) -> Vec<DetectedIncident> {
    let mut sorted: Vec<&EventFact> = events.iter().collect();
    sorted.sort_by_key(|e| (e.time, e.row_id));
    let markers: Vec<&EventFact> = sorted.iter().copied().filter(|e| is_crash_marker(e)).collect();

    let mut out = Vec::new();
    let mut i = 0;
    while i < markers.len() {
        let anchor = markers[i];
        let mut cluster = vec![anchor];
        let mut j = i + 1;
        while j < markers.len() && markers[j].time.0 - anchor.time.0 <= CLUSTER_MS {
            cluster.push(markers[j]);
            j += 1;
        }
        i = j;
        out.push(incident_from_cluster(&sorted, heartbeats, &cluster));
    }
    out
}

fn incident_from_cluster(
    sorted: &[&EventFact],
    heartbeats: &[UtcMillis],
    cluster: &[&EventFact],
) -> DetectedIncident {
    let anchor = cluster[0];

    let mut bugcheck: Option<u32> = None;
    let mut params: Option<String> = None;
    let mut power_button = false;
    let mut sleep = false;
    for e in cluster {
        if e.is(KERNEL_POWER, 41) {
            if let Some(code) = kp41_bugcheck(e).filter(|c| *c != 0) {
                bugcheck.get_or_insert(code);
            }
            power_button |= kp41_power_button(e);
            sleep |= e.field_u64("SleepInProgress").is_some_and(|v| v != 0);
        } else if e.is(WER_SYSTEM, 1001) {
            if let Some((code, p)) = e.field("param1").and_then(parse_wer_bugcheck) {
                if code != 0 {
                    // The WER report carries the parameters; prefer it.
                    bugcheck = Some(code);
                    params = p;
                }
            }
        }
    }

    // The boot that reported the crash started shortly before the marker.
    // One boot writes several start markers (Kernel-General 12, then
    // EventLog 6005 seconds later); the boot began at the first of them.
    let boot_start = sorted
        .iter()
        .rev()
        .find(|e| {
            is_boot_start(e)
                && e.time <= anchor.time
                && anchor.time.0 - e.time.0 <= BOOT_START_LOOKBACK_MS
        })
        .map(|last| {
            sorted
                .iter()
                .filter(|e| is_boot_start(e) && e.time <= last.time && last.time.0 - e.time.0 <= SAME_BOOT_MARKERS_MS)
                .map(|e| e.time)
                .min()
                .unwrap_or(last.time)
        });
    let latest = boot_start.unwrap_or(anchor.time);

    // Last sign of life before that boot.
    let earliest = boot_start.and_then(|start| {
        let floor = start.0 - LIFE_LOOKBACK_MS;
        let last_event = sorted
            .iter()
            .filter(|e| e.time < start && e.time.0 >= floor && !is_boot_start(e))
            .map(|e| e.time)
            .max();
        let last_heartbeat = heartbeats
            .iter()
            .copied()
            .filter(|t| *t < start && t.0 >= floor)
            .max();
        last_event.max(last_heartbeat)
    });

    let classification = if bugcheck.is_some() {
        IncidentClass::BlueScreen
    } else if power_button {
        IncidentClass::PotentialHardFreeze
    } else {
        IncidentClass::UnexpectedShutdown
    };

    let mut notes = Vec::new();
    if power_button {
        notes.push("power button was pressed or held");
    }
    if sleep {
        notes.push("a sleep transition was in progress");
    }
    if boot_start.is_none() {
        notes.push("boot start event not found; occurrence time is the report time");
    }

    DetectedIncident {
        uid: format!(
            "evt-{}-{}-{}",
            anchor.provider.to_ascii_lowercase(),
            anchor.event_id,
            anchor.time.0
        ),
        classification,
        detection_source: "event_log",
        occurred: earliest.unwrap_or(latest),
        occurred_earliest: earliest,
        occurred_latest: Some(latest),
        bugcheck_code: bugcheck,
        bugcheck_params: params,
        marker_row_ids: cluster.iter().map(|e| e.row_id).collect(),
        notes: notes.join("; "),
    }
}

/// A CrashLens service session, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFact {
    pub id: i64,
    pub uid: String,
    pub boot_session_id: Option<i64>,
    pub started: UtcMillis,
    pub last_heartbeat: Option<UtcMillis>,
    /// Set when the service stopped normally.
    pub stopped: Option<UtcMillis>,
}

/// Service sessions that ended without stopping normally while Windows
/// kept running (another session started in the same boot).
pub fn detect_monitoring_interruptions(sessions: &[SessionFact]) -> Vec<DetectedIncident> {
    let mut sorted: Vec<&SessionFact> = sessions.iter().collect();
    sorted.sort_by_key(|s| (s.started, s.id));
    sorted
        .windows(2)
        .filter(|w| {
            w[0].stopped.is_none()
                && w[0].boot_session_id.is_some()
                && w[0].boot_session_id == w[1].boot_session_id
        })
        .map(|w| {
            let (s, next) = (w[0], w[1]);
            let earliest = s.last_heartbeat.unwrap_or(s.started);
            DetectedIncident {
                uid: format!("svc-{}", s.uid),
                classification: IncidentClass::MonitoringInterruption,
                detection_source: "service_session",
                occurred: earliest,
                occurred_earliest: Some(earliest),
                occurred_latest: Some(next.started),
                bugcheck_code: None,
                bugcheck_params: None,
                marker_row_ids: Vec::new(),
                notes: "CrashLens stopped without a clean stop while Windows kept running".into(),
            }
        })
        .collect()
}

/// Processes that restart Windows for updates.
const UPDATE_PROCESSES: &[&str] = &["trustedinstaller", "mousocoreworker", "wuauclt", "usoclient", "musnotification"];

/// How a boot that started at `boot_time` ended, given the events of that
/// boot (`events`, any order, may include later ones) and the start of the
/// next boot. `crash_reported_at` are the report times of detected crashes
/// (`occurred_latest`).
pub fn classify_boot_end(
    boot_time: UtcMillis,
    next_boot_time: UtcMillis,
    events: &[EventFact],
    crash_reported_at: &[UtcMillis],
) -> BootEndKind {
    if crash_reported_at
        .iter()
        .any(|t| t.0 >= next_boot_time.0 - 60_000 && t.0 <= next_boot_time.0 + CLUSTER_MS)
    {
        return BootEndKind::Unexpected;
    }
    let in_boot = || {
        events
            .iter()
            .filter(move |e| e.time >= boot_time && e.time < next_boot_time)
    };
    if let Some(request) = in_boot().filter(|e| e.is(USER32, 1074)).max_by_key(|e| e.time) {
        let process = request.field("param1").unwrap_or("").to_ascii_lowercase();
        let kind = request.field("param5").unwrap_or("").to_ascii_lowercase();
        if UPDATE_PROCESSES.iter().any(|p| process.contains(p)) {
            return BootEndKind::WindowsUpdateRestart;
        }
        if kind.contains("restart") {
            return BootEndKind::PlannedRestart;
        }
        return BootEndKind::Clean;
    }
    if in_boot().any(|e| e.is(EVENTLOG, 6006) || e.is(KERNEL_GENERAL, 13)) {
        return BootEndKind::Clean;
    }
    BootEndKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const MIN: i64 = 60_000;

    fn ev(row: i64, provider: &str, id: u32, t: i64, data: &[(&str, &str)]) -> EventFact {
        EventFact {
            row_id: row,
            channel: if provider == "Application Error" { "Application" } else { "System" }.into(),
            provider: provider.into(),
            event_id: id,
            time: UtcMillis(t),
            data: data.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<BTreeMap<_, _>>(),
        }
    }

    const T: i64 = 1_800_000_000_000;

    fn crash_boot(kp41: &[(&str, &str)]) -> Vec<EventFact> {
        vec![
            ev(1, "Display", 4101, T - 90 * MIN, &[]),
            ev(2, "Application Error", 1000, T - 60 * MIN, &[]),
            ev(3, KERNEL_GENERAL, 12, T, &[]),
            ev(4, EVENTLOG, 6005, T + 10_000, &[]),
            ev(5, KERNEL_POWER, 41, T + 20_000, kp41),
            ev(6, EVENTLOG, 6008, T + 30_000, &[("Data1", "8:14:02 AM")]),
        ]
    }

    #[test]
    fn kp41_without_bugcheck_is_an_unexpected_shutdown_with_bounds() {
        let events = crash_boot(&[("BugcheckCode", "0"), ("PowerButtonTimestamp", "0")]);
        let found = detect_crashes(&events, &[UtcMillis(T - 30 * MIN)]);
        assert_eq!(found.len(), 1, "KP41 and 6008 form one incident");
        let i = &found[0];
        assert_eq!(i.classification, IncidentClass::UnexpectedShutdown);
        assert_eq!(i.bugcheck_code, None);
        // The heartbeat is later than the last event, so it bounds the crash.
        assert_eq!(i.occurred_earliest, Some(UtcMillis(T - 30 * MIN)));
        assert_eq!(i.occurred_latest, Some(UtcMillis(T)));
        assert_eq!(i.occurred, UtcMillis(T - 30 * MIN));
        assert_eq!(i.marker_row_ids, [5, 6]);
    }

    #[test]
    fn bugcheck_from_wer_report_makes_a_blue_screen() {
        let mut events = crash_boot(&[("BugcheckCode", "292")]);
        events.push(ev(
            7,
            WER_SYSTEM,
            1001,
            T + 60_000,
            &[("param1", "0x00000124 (0x0000000000000000, 0xffffa50c1c2f8028, 0x00000000be000000, 0x00000000800400a1)")],
        ));
        let found = detect_crashes(&events, &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].classification, IncidentClass::BlueScreen);
        assert_eq!(found[0].bugcheck_code, Some(0x124));
        assert!(found[0].bugcheck_params.as_deref().unwrap().starts_with("0x0000000000000000"));
        // Without a heartbeat, the last event of the previous boot bounds it.
        assert_eq!(found[0].occurred_earliest, Some(UtcMillis(T - 60 * MIN)));
    }

    #[test]
    fn power_button_press_is_a_potential_hard_freeze() {
        let events = crash_boot(&[("BugcheckCode", "0"), ("PowerButtonTimestamp", "133771234567890000")]);
        let found = detect_crashes(&events, &[]);
        assert_eq!(found[0].classification, IncidentClass::PotentialHardFreeze);
    }

    #[test]
    fn application_crash_is_not_a_desktop_crash() {
        let events = vec![
            ev(1, "Application Error", 1000, T, &[]),
            ev(2, "Display", 4101, T + MIN, &[]),
        ];
        assert!(detect_crashes(&events, &[]).is_empty());
    }

    #[test]
    fn separate_crashes_are_separate_incidents_and_uids_are_stable() {
        let mut events = crash_boot(&[("BugcheckCode", "0")]);
        events.push(ev(10, KERNEL_GENERAL, 12, T + 600 * MIN, &[]));
        events.push(ev(11, KERNEL_POWER, 41, T + 601 * MIN, &[("BugcheckCode", "0")]));
        let a = detect_crashes(&events, &[]);
        assert_eq!(a.len(), 2);
        events.reverse();
        let b = detect_crashes(&events, &[]);
        assert_eq!(a, b, "order of input does not matter");
        assert_ne!(a[0].uid, a[1].uid);
    }

    #[test]
    fn killed_service_is_not_a_desktop_crash() {
        let s = |id, boot, started, hb: Option<i64>, stopped: Option<i64>| SessionFact {
            id,
            uid: format!("u{id}"),
            boot_session_id: Some(boot),
            started: UtcMillis(started),
            last_heartbeat: hb.map(UtcMillis),
            stopped: stopped.map(UtcMillis),
        };
        let sessions = [
            s(1, 1, 0, Some(100), Some(110)), // clean stop
            s(2, 1, 200, Some(300), None),    // killed, same boot continues
            s(3, 1, 400, None, None),         // last of boot 1: ended with the boot
            s(4, 2, 900, None, None),         // next boot (handled by boot end)
        ];
        let found = detect_monitoring_interruptions(&sessions);
        assert_eq!(found.len(), 1, "only session 2 ended inside a running boot");
        assert_eq!(found[0].classification, IncidentClass::MonitoringInterruption);
        assert!(!found[0].classification.is_system_level());
        assert_eq!(found[0].occurred_earliest, Some(UtcMillis(300)));
        assert_eq!(found[0].occurred_latest, Some(UtcMillis(400)));
    }

    #[test]
    fn boot_end_classification() {
        let boot = UtcMillis(T);
        let next = UtcMillis(T + 600 * MIN);
        let clean = [ev(1, EVENTLOG, 6006, T + 500 * MIN, &[])];
        assert_eq!(classify_boot_end(boot, next, &clean, &[]), BootEndKind::Clean);

        let restart = [ev(1, USER32, 1074, T + 500 * MIN, &[("param1", "C:\\Windows\\explorer.exe"), ("param5", "restart")])];
        assert_eq!(classify_boot_end(boot, next, &restart, &[]), BootEndKind::PlannedRestart);

        let update = [ev(1, USER32, 1074, T + 500 * MIN, &[("param1", "C:\\Windows\\servicing\\TrustedInstaller.exe"), ("param5", "restart")])];
        assert_eq!(classify_boot_end(boot, next, &update, &[]), BootEndKind::WindowsUpdateRestart);

        assert_eq!(
            classify_boot_end(boot, next, &clean, &[UtcMillis(next.0 + MIN)]),
            BootEndKind::Unexpected,
            "a crash report right after the next boot wins"
        );
        assert_eq!(classify_boot_end(boot, next, &[], &[]), BootEndKind::Unknown);
        // Events of the next boot do not count for this one.
        let later = [ev(1, EVENTLOG, 6006, T + 700 * MIN, &[])];
        assert_eq!(classify_boot_end(boot, next, &later, &[]), BootEndKind::Unknown);
    }

    #[test]
    fn parses_wer_parameters() {
        assert_eq!(parse_wer_bugcheck("0x0000003b"), Some((0x3B, None)));
        assert_eq!(
            parse_wer_bugcheck("0x00000124 (0x0, 0x1)"),
            Some((0x124, Some("0x0, 0x1".into())))
        );
        assert_eq!(parse_wer_bugcheck("garbage"), None);
    }
}
