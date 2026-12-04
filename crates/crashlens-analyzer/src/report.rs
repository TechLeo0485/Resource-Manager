//! Incident reports as JSON, HTML or plain text (Phase 13).
//!
//! Reports are written locally only. With redaction on (the default for
//! HTML and text), the report replaces the computer name, user names and
//! other given terms (such as serial numbers), the folder name after
//! `\Users\`, MAC addresses and volume GUIDs.

use crate::rules::recommendations;
use crate::{bugcheck, AnalysisOutcome, HypothesisScore, IncidentContext, Polarity};
use serde_json::{json, Value};

/// What to remove from a report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Redaction {
    pub enabled: bool,
    /// Exact terms replaced wherever they appear (case-insensitive):
    /// computer name, user names, serial numbers.
    pub terms: Vec<String>,
}

impl Redaction {
    pub fn on(terms: Vec<String>) -> Self {
        Self { enabled: true, terms }
    }

    pub fn off() -> Self {
        Self::default()
    }

    pub fn apply(&self, text: &str) -> String {
        if !self.enabled {
            return text.to_owned();
        }
        let mut out = text.to_owned();
        for term in self.terms.iter().filter(|t| t.trim().len() >= 2) {
            out = replace_ignore_case(&out, term.trim(), "<redacted>");
        }
        let out = redact_profile_paths(&out);
        let out = redact_macs(&out);
        redact_guids(&out)
    }
}

fn replace_ignore_case(text: &str, term: &str, with: &str) -> String {
    let lower_text = text.to_lowercase();
    let lower_term = term.to_lowercase();
    // Lowercasing can change byte lengths for some scripts; only use the
    // fast path when it does not.
    if lower_text.len() != text.len() || lower_term.len() != term.len() {
        return text.replace(term, with);
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(pos) = lower_text[i..].find(&lower_term) {
        out.push_str(&text[i..i + pos]);
        out.push_str(with);
        i += pos + term.len();
    }
    out.push_str(&text[i..]);
    out
}

const SHARED_PROFILES: &[&str] = &["public", "default", "all users", "default user", "<user>"];

/// `\Users\alice\…` → `\Users\<user>\…` (also with forward slashes).
pub fn redact_profile_paths(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(rel) = find_users(&lower[i..]) {
        let name_start = i + rel;
        let rest = &text[name_start..];
        let end = rest.find(['\\', '/', '"', '\'', ';', '\n']).unwrap_or(rest.len());
        let name = &rest[..end];
        out.push_str(&text[i..name_start]);
        if name.is_empty() || SHARED_PROFILES.contains(&name.to_ascii_lowercase().as_str()) {
            out.push_str(name);
        } else {
            out.push_str("<user>");
        }
        i = name_start + end;
    }
    out.push_str(&text[i..]);
    out
}

/// Offset just after the next `\users\` or `/users/` in lowercase text.
fn find_users(lower: &str) -> Option<usize> {
    let a = lower.find("\\users\\").map(|p| p + 7);
    let b = lower.find("/users/").map(|p| p + 7);
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

fn is_hex(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

/// `aa:bb:cc:dd:ee:ff` or `aa-bb-cc-dd-ee-ff` → `<mac>`.
pub fn redact_macs(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i + 17 <= b.len() {
        let candidate = &b[i..i + 17];
        let sep = candidate[2];
        let is_mac = (sep == b':' || sep == b'-')
            && (0..6).all(|g| is_hex(candidate[g * 3]) && is_hex(candidate[g * 3 + 1]))
            && (0..5).all(|g| candidate[g * 3 + 2] == sep);
        let bounded = (i == 0 || !is_hex(b[i - 1])) && (i + 17 == b.len() || !is_hex(b[i + 17]));
        if is_mac && bounded {
            out.push_str(&text[copied..i]);
            out.push_str("<mac>");
            i += 17;
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}` → `{<guid>}`.
pub fn redact_guids(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i + 38 <= b.len() {
        let c = &b[i..i + 38];
        let is_guid = c[0] == b'{'
            && c[37] == b'}'
            && c[1..37].iter().enumerate().all(|(k, &ch)| {
                if matches!(k, 8 | 13 | 18 | 23) {
                    ch == b'-'
                } else {
                    is_hex(ch)
                }
            });
        if is_guid {
            out.push_str(&text[copied..i]);
            out.push_str("{<guid>}");
            i += 38;
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Everything a report shows.
pub struct ReportInput<'a> {
    pub incident_uid: &'a str,
    pub facts: &'a IncidentContext,
    pub outcome: &'a AnalysisOutcome,
    pub generated: crashlens_core::time::UtcMillis,
}

/// Events shown in the timeline: 30 minutes before to the report time.
fn timeline<'a>(input: &'a ReportInput<'a>) -> impl Iterator<Item = &'a crashlens_core::incident::EventFact> {
    let f = input.facts;
    let from = f.occurred.0 - 30 * 60_000;
    let to = f.occurred_latest.unwrap_or(f.occurred).0 + 10 * 60_000;
    f.events.iter().filter(move |e| e.time.0 >= from && e.time.0 <= to)
}

fn score_json(s: &HypothesisScore) -> Value {
    json!({
        "cause": s.cause.as_str(),
        "label": s.cause.label(),
        "confidence": s.confidence.as_str(),
        "net_score": s.net,
        "supporting": s.supporting,
        "contradicting": s.contradicting,
        "missing": s.missing,
        "independent_rules": s.independent_rules,
    })
}

pub fn to_json(input: &ReportInput<'_>, redaction: &Redaction) -> String {
    let f = input.facts;
    let o = input.outcome;
    let r = |s: &str| redaction.apply(s);
    let value = json!({
        "format": "crashlens-report",
        "version": 1,
        "generated_utc": input.generated.to_utc_string(),
        "redacted": redaction.enabled,
        "incident": {
            "uid": input.incident_uid,
            "classification": f.classification.as_str(),
            "occurred_utc": f.occurred.to_utc_string(),
            "occurred_earliest_utc": f.occurred_earliest.map(|t| t.to_utc_string()),
            "occurred_latest_utc": f.occurred_latest.map(|t| t.to_utc_string()),
            "bugcheck": f.bugcheck_code.map(bugcheck::describe),
        },
        "analysis": {
            "analyzer_version": o.analyzer_version,
            "ruleset_version": o.ruleset_version,
            "primary": score_json(&o.primary),
            "alternatives": o.alternatives.iter().map(score_json).collect::<Vec<_>>(),
            "recommendations": recommendations(o.primary.cause),
        },
        "evidence": o.evidence.iter().map(|e| json!({
            "rule": e.rule_id,
            "hypothesis": e.hypothesis.as_str(),
            "polarity": e.polarity.as_str(),
            "weight": e.weight,
            "description": r(&e.description),
            "observed_utc": e.observed_at.map(|t| t.to_utc_string()),
        })).collect::<Vec<_>>(),
        "timeline": timeline(input).map(|e| json!({
            "time_utc": e.time.to_utc_string(),
            "channel": e.channel,
            "provider": e.provider,
            "event_id": e.event_id,
            "data": e.data.iter().map(|(k, v)| (k.clone(), Value::from(r(v)))).collect::<serde_json::Map<_, _>>(),
        })).collect::<Vec<_>>(),
    });
    // Serializing a `Value` cannot fail.
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

pub fn to_text(input: &ReportInput<'_>, redaction: &Redaction) -> String {
    use std::fmt::Write;
    let f = input.facts;
    let o = input.outcome;
    let mut s = String::new();
    let _ = writeln!(s, "CrashLens incident report");
    let _ = writeln!(s, "Generated: {}{}", input.generated.to_utc_string(), if redaction.enabled { " (redacted)" } else { "" });
    let _ = writeln!(s);
    let _ = writeln!(s, "Incident:       {}", input.incident_uid);
    let _ = writeln!(s, "Classification: {}", f.classification.as_str());
    let _ = writeln!(s, "Occurred:       {}", f.occurred.to_utc_string());
    if let (Some(a), Some(b)) = (f.occurred_earliest, f.occurred_latest) {
        let _ = writeln!(s, "Between:        {} and {}", a.to_utc_string(), b.to_utc_string());
    }
    if let Some(code) = f.bugcheck_code {
        let _ = writeln!(s, "Bug check:      {}", bugcheck::describe(code));
    }
    let _ = writeln!(s);
    let _ = writeln!(s, "Most likely cause: {} (confidence: {})", o.primary.cause.label(), o.primary.confidence.as_str());
    let _ = writeln!(s, "Confidence is an evidence level, not a probability.");
    if !o.alternatives.is_empty() {
        let _ = writeln!(s, "Alternatives:");
        for a in &o.alternatives {
            let _ = writeln!(s, "  - {} ({}, score {:.1})", a.cause.label(), a.confidence.as_str(), a.net);
        }
    }
    let _ = writeln!(s);
    let _ = writeln!(s, "Evidence:");
    for e in &o.evidence {
        let sign = match e.polarity {
            Polarity::Supporting => '+',
            Polarity::Contradicting => '-',
            Polarity::Missing => '?',
        };
        let _ = writeln!(s, "  {sign} [{}] {}: {}", e.rule_id, e.hypothesis.label(), redaction.apply(&e.description));
    }
    let _ = writeln!(s);
    let _ = writeln!(s, "Recommended steps:");
    for step in recommendations(o.primary.cause) {
        let _ = writeln!(s, "  * {step}");
    }
    let _ = writeln!(s);
    let _ = writeln!(s, "Timeline:");
    for e in timeline(input) {
        let _ = writeln!(s, "  {}  {}/{} {}", e.time.to_utc_string(), e.channel, e.provider, e.event_id);
    }
    s
}

fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// A self-contained HTML page (no scripts, no external resources).
pub fn to_html(input: &ReportInput<'_>, redaction: &Redaction) -> String {
    use std::fmt::Write;
    let f = input.facts;
    let o = input.outcome;
    let mut h = String::new();
    let _ = write!(
        h,
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <title>CrashLens report {uid}</title><style>\
         body{{font-family:Segoe UI,sans-serif;margin:2rem;color:#1b1b1b}}\
         table{{border-collapse:collapse}}td,th{{border:1px solid #ccc;padding:4px 8px;text-align:left}}\
         .sup{{color:#0a6b2d}}.con{{color:#9b1c1c}}.mis{{color:#7a5b00}}\
         </style></head><body>\n<h1>CrashLens incident report</h1>\n\
         <p>Generated {gen}{red}</p>\n",
        uid = esc(input.incident_uid),
        gen = esc(&input.generated.to_utc_string()),
        red = if redaction.enabled { " (redacted)" } else { "" },
    );
    let _ = write!(h, "<table><tr><th>Incident</th><td>{}</td></tr>", esc(input.incident_uid));
    let _ = write!(h, "<tr><th>Classification</th><td>{}</td></tr>", esc(f.classification.as_str()));
    let _ = write!(h, "<tr><th>Occurred</th><td>{}</td></tr>", esc(&f.occurred.to_utc_string()));
    if let Some(code) = f.bugcheck_code {
        let _ = write!(h, "<tr><th>Bug check</th><td>{}</td></tr>", esc(&bugcheck::describe(code)));
    }
    let _ = writeln!(h, "</table>");
    let _ = writeln!(
        h,
        "<h2>Most likely cause: {} <small>(confidence: {})</small></h2>\
         <p>Confidence is an evidence level, not a probability.</p>",
        esc(o.primary.cause.label()),
        esc(o.primary.confidence.as_str())
    );
    if !o.alternatives.is_empty() {
        let _ = writeln!(h, "<h3>Alternatives</h3><ul>");
        for a in &o.alternatives {
            let _ = writeln!(h, "<li>{} ({}, score {:.1})</li>", esc(a.cause.label()), esc(a.confidence.as_str()), a.net);
        }
        let _ = writeln!(h, "</ul>");
    }
    let _ = writeln!(h, "<h3>Evidence</h3><table><tr><th>Rule</th><th>Hypothesis</th><th>Kind</th><th>Weight</th><th>Description</th></tr>");
    for e in &o.evidence {
        let class = match e.polarity {
            Polarity::Supporting => "sup",
            Polarity::Contradicting => "con",
            Polarity::Missing => "mis",
        };
        let _ = writeln!(
            h,
            "<tr class=\"{class}\"><td>{}</td><td>{}</td><td>{}</td><td>{:.1}</td><td>{}</td></tr>",
            esc(&e.rule_id),
            esc(e.hypothesis.label()),
            esc(e.polarity.as_str()),
            e.weight,
            esc(&redaction.apply(&e.description))
        );
    }
    let _ = writeln!(h, "</table><h3>Recommended steps</h3><ol>");
    for step in recommendations(o.primary.cause) {
        let _ = writeln!(h, "<li>{}</li>", esc(step));
    }
    let _ = writeln!(h, "</ol><h3>Timeline</h3><table><tr><th>Time</th><th>Source</th><th>ID</th><th>Data</th></tr>");
    for e in timeline(input) {
        let data: Vec<String> = e.data.iter().map(|(k, v)| format!("{k}={}", redaction.apply(v))).collect();
        let _ = writeln!(
            h,
            "<tr><td>{}</td><td>{}/{}</td><td>{}</td><td>{}</td></tr>",
            esc(&e.time.to_utc_string()),
            esc(&e.channel),
            esc(&e.provider),
            e.event_id,
            esc(&data.join("; "))
        );
    }
    let _ = writeln!(h, "</table></body></html>");
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use crashlens_core::classification::IncidentClass;
    use crashlens_core::incident::{EventFact, IncidentFacts};
    use crashlens_core::time::UtcMillis;

    const T: i64 = 1_800_000_000_000;

    fn fixture() -> (IncidentFacts, AnalysisOutcome) {
        let mut f = IncidentFacts::empty(7, IncidentClass::BlueScreen, UtcMillis(T));
        f.bugcheck_code = Some(0x119);
        f.occurred_latest = Some(UtcMillis(T + 60_000));
        f.last_heartbeat_before = Some(UtcMillis(T - 60_000));
        f.events.push(EventFact {
            row_id: 1,
            channel: "Application".into(),
            provider: "Application Error".into(),
            event_id: 1000,
            time: UtcMillis(T - 60_000),
            data: [
                ("AppPath".to_owned(), "C:\\Users\\alice\\AppData\\game.exe".to_owned()),
                ("Host".to_owned(), "DESKTOP-ABC123 aa:bb:cc:dd:ee:ff".to_owned()),
                ("Volume".to_owned(), "\\\\?\\Volume{0a1b2c3d-1111-2222-3333-444455556666}\\".to_owned()),
                ("Serial".to_owned(), "SN-WX12345".to_owned()),
            ]
            .into_iter()
            .collect(),
        });
        let o = Engine::standard().analyze(&f);
        (f, o)
    }

    fn input<'a>(f: &'a IncidentFacts, o: &'a AnalysisOutcome) -> ReportInput<'a> {
        ReportInput { incident_uid: "evt-x", facts: f, outcome: o, generated: UtcMillis(T + 3_600_000) }
    }

    #[test]
    fn redaction_removes_personal_and_machine_identifiers() {
        let (f, o) = fixture();
        let red = Redaction::on(vec!["DESKTOP-ABC123".into(), "alice".into(), "WX12345".into()]);
        for report in [to_text(&input(&f, &o), &red), to_html(&input(&f, &o), &red), to_json(&input(&f, &o), &red)] {
            let lower = report.to_lowercase();
            for secret in ["alice", "desktop-abc123", "aa:bb:cc:dd:ee:ff", "0a1b2c3d-1111", "wx12345"] {
                assert!(!lower.contains(secret), "{secret} leaked");
            }
        }
        let html = to_html(&input(&f, &o), &red);
        assert!(html.contains("&lt;user&gt;"));
        assert!(!html.contains("<script"));
    }

    #[test]
    fn unredacted_json_keeps_values_and_is_valid() {
        let (f, o) = fixture();
        let text = to_json(&input(&f, &o), &Redaction::off());
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["incident"]["classification"], "blue_screen");
        assert_eq!(v["incident"]["bugcheck"], "0x00000119 (VIDEO_SCHEDULER_INTERNAL_ERROR)");
        assert!(text.contains("alice"));
        assert!(v["analysis"]["recommendations"].as_array().is_some());
    }

    #[test]
    fn text_report_snapshot_lines() {
        let (f, o) = fixture();
        let text = to_text(&input(&f, &o), &Redaction::on(vec![]));
        assert!(text.starts_with("CrashLens incident report\nGenerated: 2027-01-15 09:00:00 UTC (redacted)\n"));
        assert!(text.contains("Bug check:      0x00000119 (VIDEO_SCHEDULER_INTERNAL_ERROR)"));
        assert!(text.contains("Most likely cause: Graphics driver (confidence: low)"));
    }

    #[test]
    fn helpers_leave_ordinary_text_alone() {
        assert_eq!(redact_profile_paths("C:\\Users\\Public\\x"), "C:\\Users\\Public\\x");
        assert_eq!(redact_profile_paths("/users/bob/file"), "/users/<user>/file");
        assert_eq!(redact_macs("0x00000000be000000"), "0x00000000be000000");
        assert_eq!(redact_guids("{not-a-guid}"), "{not-a-guid}");
        assert_eq!(replace_ignore_case("Hello HELLO", "hello", "x"), "x x");
    }
}
