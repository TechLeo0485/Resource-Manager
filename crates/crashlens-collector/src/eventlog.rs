//! Windows Event Log records: parsing rendered event XML, keeping only what
//! CrashLens needs, and building the subscription query for the catalog.
//!
//! The Win32 side (`EvtSubscribe`, `EvtQuery`, `EvtRender`, bookmarks) lives
//! in `crashlens-platform-windows`; it hands this module the XML of each
//! event (`EvtRenderEventXml`). Everything here is plain Rust and is tested
//! with XML fixtures.
//!
//! What is kept: channel, provider, event ID, record ID, level, creation
//! time, and the event's data fields (`EventData`/`UserData`) as a JSON
//! object. What is not: the computer name, the security user ID, and the
//! rendered message. Data values are redacted: a user-profile folder name
//! becomes `<user>` and account SIDs become `<sid>`, so file paths such as
//! a crashing application's path never carry the user name.

use crashlens_core::events::{self, WatchedEvent};
use crashlens_core::time::UtcMillis;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde_json::{Map, Value};

/// Longest data value kept, in bytes; longer values are cut.
pub const MAX_VALUE_BYTES: usize = 1024;
/// Largest `data_json` kept, in bytes. Fields past it are left out and
/// counted in `_omitted_fields`.
pub const MAX_DATA_JSON_BYTES: usize = 8 * 1024;
/// Most data fields kept per event.
pub const MAX_FIELDS: usize = 64;

/// One event, as CrashLens stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRecord {
    pub channel: String,
    /// `Provider/@Name`.
    pub provider: String,
    /// `Provider/@EventSourceName`, when it differs from the name (classic
    /// sources registered under a manifest provider).
    pub source_name: Option<String>,
    /// The event ID as `Get-WinEvent` shows it (without qualifiers).
    pub event_id: u32,
    pub record_id: u64,
    pub level: Option<u8>,
    pub time_created: UtcMillis,
    /// Data fields in document order: named `Data` elements by name,
    /// unnamed ones as `Data1`, `Data2`…, `UserData` leaves by element name.
    /// Values are redacted and bounded.
    pub data: Vec<(String, String)>,
    /// Fields left out because of [`MAX_FIELDS`].
    pub omitted_fields: usize,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EventParseError {
    #[error("event XML is not well formed: {0}")]
    Xml(String),
    #[error("event XML has no {0}")]
    Missing(&'static str),
    #[error("event XML has an invalid {field}: {value:?}")]
    Invalid { field: &'static str, value: String },
}

impl EventRecord {
    /// The catalog entry this event belongs to, by channel, provider and
    /// event ID together (the source name is tried when the provider name
    /// is not in the catalog). `None` for events CrashLens does not watch.
    pub fn watched(&self) -> Option<&'static WatchedEvent> {
        events::lookup(&self.channel, &self.provider, self.event_id).or_else(|| {
            self.source_name
                .as_deref()
                .and_then(|s| events::lookup(&self.channel, s, self.event_id))
        })
    }

    /// The data fields as a JSON object, at most [`MAX_DATA_JSON_BYTES`].
    pub fn data_json(&self) -> String {
        let mut map = Map::new();
        let mut size = 2; // "{}"
        let mut omitted = self.omitted_fields;
        for (name, value) in &self.data {
            // Exact size of `"name":"value",` once escaped.
            let entry = Value::from(name.as_str()).to_string().len()
                + Value::from(value.as_str()).to_string().len()
                + 2;
            if size + entry > MAX_DATA_JSON_BYTES - 32 || map.contains_key(name) {
                omitted += 1;
                continue;
            }
            size += entry;
            map.insert(name.clone(), Value::from(value.as_str()));
        }
        if omitted > 0 {
            map.insert("_omitted_fields".into(), Value::from(omitted));
        }
        Value::Object(map).to_string()
    }
}

/// Where the reader is inside the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Other,
    System,
    EventData,
    UserData,
}

/// Parses one event as `EvtRender(EvtRenderEventXml)` produces it.
pub fn parse_event_xml(xml: &str) -> Result<EventRecord, EventParseError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut stack: Vec<String> = Vec::new();
    let mut part = Part::Other;
    let mut provider = None;
    let mut source_name = None;
    let mut channel = None;
    let mut event_id = None;
    let mut record_id = None;
    let mut level = None;
    let mut time_created = None;
    let mut data: Vec<(String, String)> = Vec::new();
    let mut omitted_fields = 0;
    let mut unnamed = 0;
    // The `Data` element being read: its name, and its text so far.
    let mut current: Option<(String, String)> = None;

    loop {
        let event = reader.read_event().map_err(|e| EventParseError::Xml(e.to_string()))?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(event, Event::Empty(_));
                let name = local_name(e);
                let depth = stack.len();
                if depth == 1 {
                    part = match name.as_str() {
                        "System" => Part::System,
                        "EventData" => Part::EventData,
                        "UserData" => Part::UserData,
                        _ => Part::Other,
                    };
                }
                match (part, name.as_str()) {
                    (Part::System, "Provider") => {
                        provider = attr(e, "Name")?;
                        source_name = attr(e, "EventSourceName")?;
                    }
                    (Part::System, "TimeCreated") => {
                        let value = attr(e, "SystemTime")?.ok_or(EventParseError::Missing("TimeCreated/@SystemTime"))?;
                        time_created = Some(UtcMillis::parse_utc(&value).ok_or(EventParseError::Invalid {
                            field: "TimeCreated",
                            value,
                        })?);
                    }
                    (Part::EventData, "Data") if depth == 2 => {
                        unnamed += 1;
                        let key = attr(e, "Name")?.filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Data{unnamed}"));
                        if empty {
                            push(&mut data, &mut omitted_fields, key, String::new());
                        } else {
                            current = Some((key, String::new()));
                        }
                    }
                    // A leaf of UserData's single child element.
                    (Part::UserData, _) if depth >= 3 => {
                        if empty {
                            push(&mut data, &mut omitted_fields, name.clone(), String::new());
                        } else {
                            current = Some((name.clone(), String::new()));
                        }
                    }
                    _ => {}
                }
                if !empty {
                    stack.push(name);
                }
            }
            Event::Text(t) => {
                let text = t.unescape().map_err(|e| EventParseError::Xml(e.to_string()))?;
                if let Some((_, value)) = current.as_mut() {
                    value.push_str(&text);
                } else if part == Part::System && stack.len() == 3 {
                    let field = stack[2].as_str();
                    let text = text.trim().to_owned();
                    match field {
                        "EventID" => event_id = Some(parse_num::<u32>("EventID", text)?),
                        "EventRecordID" => record_id = Some(parse_num::<u64>("EventRecordID", text)?),
                        "Level" => level = Some(parse_num::<u8>("Level", text)?),
                        "Channel" => channel = Some(text),
                        _ => {}
                    }
                }
            }
            Event::End(_) => {
                let closed = stack.pop();
                if let Some((key, value)) = current.take() {
                    // Only the element that opened it ends it; a nested child
                    // of a UserData leaf means it was not a leaf after all.
                    if closed.as_deref() == Some(key.as_str()) || closed.as_deref() == Some("Data") {
                        push(&mut data, &mut omitted_fields, key, value);
                    }
                }
                if stack.len() == 1 {
                    part = Part::Other;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(EventRecord {
        channel: channel.filter(|c| !c.is_empty()).ok_or(EventParseError::Missing("Channel"))?,
        provider: provider.filter(|p| !p.is_empty()).ok_or(EventParseError::Missing("Provider/@Name"))?,
        source_name: source_name.filter(|s| !s.is_empty()),
        event_id: event_id.ok_or(EventParseError::Missing("EventID"))?,
        record_id: record_id.ok_or(EventParseError::Missing("EventRecordID"))?,
        level,
        time_created: time_created.ok_or(EventParseError::Missing("TimeCreated"))?,
        data,
        omitted_fields,
    })
}

fn push(data: &mut Vec<(String, String)>, omitted: &mut usize, key: String, value: String) {
    if data.len() >= MAX_FIELDS {
        *omitted += 1;
        return;
    }
    let value = redact(value.trim());
    data.push((key, truncate(&value, MAX_VALUE_BYTES).to_owned()));
}

fn local_name(e: &BytesStart<'_>) -> String {
    String::from_utf8_lossy(e.local_name().as_ref()).into_owned()
}

fn attr(e: &BytesStart<'_>, name: &str) -> Result<Option<String>, EventParseError> {
    for a in e.attributes() {
        let a = a.map_err(|err| EventParseError::Xml(err.to_string()))?;
        if a.key.local_name().as_ref() == name.as_bytes() {
            let value = a.unescape_value().map_err(|err| EventParseError::Xml(err.to_string()))?;
            return Ok(Some(value.into_owned()));
        }
    }
    Ok(None)
}

fn parse_num<T: std::str::FromStr>(field: &'static str, text: String) -> Result<T, EventParseError> {
    text.parse().map_err(|_| EventParseError::Invalid { field, value: text })
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Removes personal identifiers from a data value: the folder name after
/// `\Users\` (or `/Users/`) becomes `<user>`, and account SIDs
/// (`S-1-5-21-…`) become `<sid>`. Well-known system SIDs (`S-1-5-18` and
/// other short ones) are kept: they name no person.
pub fn redact(value: &str) -> String {
    redact_sids(&redact_profiles(value))
}

fn redact_profiles(value: &str) -> String {
    let lower = value.to_ascii_lowercase();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < value.len() {
        let rest = &lower[i..];
        let hit = ["\\users\\", "/users/"].iter().find(|p| rest.starts_with(**p));
        if let Some(prefix) = hit {
            let start = i + prefix.len();
            out.push_str(&value[i..start]);
            // Profile folder names may contain spaces ("Alice Smith"). The
            // folder runs to the next path separator when one follows
            // within the same path; otherwise (free text) it ends at the
            // first whitespace.
            let tail = &value[start..];
            let hard_end = |c: char| c == '"' || c == '\'' || c == ';' || c == ',' || c == '|' || c.is_control();
            let path_end = tail.find(hard_end).unwrap_or(tail.len());
            let len = match tail[..path_end].find(['\\', '/']) {
                Some(n) => n,
                None => tail[..path_end].find(char::is_whitespace).unwrap_or(path_end),
            };
            let folder = &value[start..start + len];
            // Shared profile folders name no person.
            if ["public", "default", "all users", "default user"].contains(&folder.to_ascii_lowercase().as_str()) || len == 0 {
                out.push_str(folder);
            } else {
                out.push_str("<user>");
            }
            i = start + len;
        } else {
            // ASCII lowercasing keeps byte offsets, so `i` stays on a char boundary.
            let ch = value[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn redact_sids(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(pos) = rest.find("S-1-") {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let len = tail
            .char_indices()
            .find(|&(_, c)| !matches!(c, '0'..='9' | '-' | 'S'))
            .map_or(tail.len(), |(n, _)| n);
        let sid = &tail[..len];
        // Account SIDs have at least 7 parts (S-1-5-21-a-b-c[-rid]); well-known ones fewer.
        if sid.split('-').count() >= 7 {
            out.push_str("<sid>");
        } else {
            out.push_str(sid);
        }
        rest = &tail[len..];
    }
    out.push_str(rest);
    out
}

/// The `EvtSubscribe`/`EvtQuery` query for one channel: every catalog
/// event of that channel, one `Select` per provider (small expressions stay
/// within the event log's XPath limits). With `since_ms`, only events at
/// most that many milliseconds old (the backfill horizon). `None` when the
/// catalog has nothing for the channel.
pub fn channel_query(channel: &str, since_ms: Option<u64>) -> Option<String> {
    let mut providers: Vec<(&str, Vec<u32>)> = Vec::new();
    for e in events::WATCHED_EVENTS.iter().filter(|e| e.key.channel.eq_ignore_ascii_case(channel)) {
        match providers.iter_mut().find(|(p, _)| *p == e.key.provider) {
            Some((_, ids)) => ids.push(e.key.event_id),
            None => providers.push((e.key.provider, vec![e.key.event_id])),
        }
    }
    if providers.is_empty() {
        return None;
    }
    let time = match since_ms {
        Some(ms) => format!(" and TimeCreated[timediff(@SystemTime) &lt;= {ms}]"),
        None => String::new(),
    };
    let path = xml_escape(channel);
    let mut query = format!("<QueryList><Query Id=\"0\" Path=\"{path}\">");
    for (provider, ids) in providers {
        let ids: Vec<String> = ids.iter().map(|id| format!("EventID={id}")).collect();
        query.push_str(&format!(
            "<Select Path=\"{path}\">*[System[Provider[@Name='{}'] and ({}){time}]]</Select>",
            xml_escape(provider),
            ids.join(" or ")
        ));
    }
    query.push_str("</Query></QueryList>");
    Some(query)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crashlens_core::events::EventCategory;

    const KP41: &str = include_str!("../tests/fixtures/events/kernel_power_41.xml");
    const EVENTLOG_6008: &str = include_str!("../tests/fixtures/events/eventlog_6008.xml");
    const BUGCHECK_1001: &str = include_str!("../tests/fixtures/events/wer_bugcheck_1001.xml");
    const WHEA_18: &str = include_str!("../tests/fixtures/events/whea_18.xml");
    const DISPLAY_4101: &str = include_str!("../tests/fixtures/events/display_4101.xml");
    const DISK_153: &str = include_str!("../tests/fixtures/events/disk_153.xml");
    const APP_ERROR_1000: &str = include_str!("../tests/fixtures/events/application_error_1000.xml");
    const UNWATCHED: &str = include_str!("../tests/fixtures/events/unwatched_7036.xml");

    fn field<'a>(r: &'a EventRecord, name: &str) -> Option<&'a str> {
        r.data.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    #[test]
    fn kernel_power_41_is_an_unexpected_shutdown_with_its_bugcheck_fields() {
        let r = parse_event_xml(KP41).unwrap();
        assert_eq!(r.channel, "System");
        assert_eq!(r.provider, "Microsoft-Windows-Kernel-Power");
        assert_eq!(r.event_id, 41);
        assert_eq!(r.record_id, 48211);
        assert_eq!(r.level, Some(1));
        assert_eq!(r.time_created, UtcMillis::parse_utc("2026-11-20T08:15:31.5000000Z").unwrap());
        assert_eq!(field(&r, "BugcheckCode"), Some("0"));
        assert_eq!(field(&r, "PowerButtonTimestamp"), Some("0"));
        assert_eq!(r.watched().unwrap().category, EventCategory::UnexpectedShutdown);
    }

    #[test]
    fn eventlog_6008_reads_unnamed_data_and_ignores_qualifiers() {
        let r = parse_event_xml(EVENTLOG_6008).unwrap();
        assert_eq!(r.provider, "EventLog");
        // <EventID Qualifiers='32768'>6008</EventID> is event 6008.
        assert_eq!(r.event_id, 6008);
        assert_eq!(field(&r, "Data1"), Some("8:14:02 AM"));
        assert_eq!(field(&r, "Data2"), Some("11/20/2026"));
        // Binary data is not kept.
        assert!(r.data.iter().all(|(n, _)| n != "Binary"));
        assert_eq!(r.watched().unwrap().category, EventCategory::UnexpectedShutdown);
    }

    #[test]
    fn bugcheck_1001_matches_by_provider_name_not_source_name() {
        let r = parse_event_xml(BUGCHECK_1001).unwrap();
        assert_eq!(r.provider, "Microsoft-Windows-WER-SystemErrorReporting");
        assert_eq!(r.source_name.as_deref(), Some("BugCheck"));
        assert_eq!(field(&r, "param1"), Some("0x00000124 (0x0000000000000000, 0xffffa50c1c2f8028, 0x00000000be000000, 0x00000000800400a1)"));
        assert_eq!(r.watched().unwrap().category, EventCategory::BugCheck);
    }

    #[test]
    fn whea_display_and_disk_events_are_recognized() {
        let whea = parse_event_xml(WHEA_18).unwrap();
        assert_eq!(whea.watched().unwrap().category, EventCategory::HardwareError);
        assert_eq!(field(&whea, "ErrorSource"), Some("3"));
        let tdr = parse_event_xml(DISPLAY_4101).unwrap();
        assert_eq!(tdr.watched().unwrap().category, EventCategory::DisplayDriver);
        assert_eq!(field(&tdr, "Data1"), Some("nvlddmkm"));
        let disk = parse_event_xml(DISK_153).unwrap();
        assert_eq!(disk.watched().unwrap().category, EventCategory::Storage);
        assert_eq!(field(&disk, "Data1"), Some("\\Device\\Harddisk0\\DR0"));
    }

    #[test]
    fn application_error_paths_lose_the_user_name() {
        let r = parse_event_xml(APP_ERROR_1000).unwrap();
        assert_eq!(r.channel, "Application");
        assert_eq!(r.watched().unwrap().category, EventCategory::ApplicationFailure);
        assert_eq!(field(&r, "AppName"), Some("game.exe"));
        assert_eq!(field(&r, "AppPath"), Some("C:\\Users\\<user>\\AppData\\Local\\Game\\game.exe"));
        // Escaped characters are read as text.
        assert_eq!(field(&r, "ModuleName"), Some("a&b.dll"));
        let json = r.data_json();
        assert!(!json.contains("alice"), "{json}");
    }

    #[test]
    fn computer_name_and_user_sid_are_not_kept() {
        for xml in [KP41, EVENTLOG_6008, BUGCHECK_1001, APP_ERROR_1000] {
            let r = parse_event_xml(xml).unwrap();
            let all = format!("{r:?}");
            assert!(!all.contains("TEST-PC"), "{all}");
            assert!(!all.contains("S-1-5-21"), "{all}");
        }
    }

    #[test]
    fn unwatched_events_parse_but_are_not_in_the_catalog() {
        let r = parse_event_xml(UNWATCHED).unwrap();
        assert_eq!(r.event_id, 7036);
        assert!(r.watched().is_none());
    }

    #[test]
    fn malformed_or_incomplete_xml_is_an_error() {
        assert!(parse_event_xml("<Event><System>").is_err());
        assert_eq!(
            parse_event_xml("<Event><System><Provider Name='x'/></System></Event>"),
            Err(EventParseError::Missing("Channel"))
        );
        let bad_time = KP41.replace("2026-11-20T08:15:31.5000000Z", "yesterday");
        assert!(matches!(parse_event_xml(&bad_time), Err(EventParseError::Invalid { field: "TimeCreated", .. })));
        let bad_id = KP41.replace("<EventID>41</EventID>", "<EventID>forty-one</EventID>");
        assert!(matches!(parse_event_xml(&bad_id), Err(EventParseError::Invalid { field: "EventID", .. })));
    }

    #[test]
    fn redaction_keeps_shared_folders_and_system_sids() {
        assert_eq!(redact("C:\\Users\\Alice Smith\\x.exe"), "C:\\Users\\<user>\\x.exe");
        assert_eq!(redact("c:/users/bob/x"), "c:/users/<user>/x");
        assert_eq!(redact("C:\\Users\\Public\\x"), "C:\\Users\\Public\\x");
        assert_eq!(redact("by S-1-5-21-111-222-333-1001 at"), "by <sid> at");
        assert_eq!(redact("S-1-5-18"), "S-1-5-18");
        assert_eq!(redact("ünïcode \\Users\\Zoë\\é"), "ünïcode \\Users\\<user>\\é");
        assert_eq!(redact("file C:\\Users\\bob not found"), "file C:\\Users\\<user> not found");
        assert_eq!(redact("'C:\\Users\\Ann Lee\\a b.txt', x"), "'C:\\Users\\<user>\\a b.txt', x");
        assert_eq!(redact("C:\\Users\\All Users\\x"), "C:\\Users\\All Users\\x");
    }

    #[test]
    fn data_is_bounded() {
        let long = "x".repeat(MAX_VALUE_BYTES * 3);
        let xml = KP41.replace("<Data Name='SleepInProgress'>0</Data>", &format!("<Data Name='Big'>{long}</Data>"));
        let r = parse_event_xml(&xml).unwrap();
        assert_eq!(field(&r, "Big").unwrap().len(), MAX_VALUE_BYTES);

        let many: String = (0..MAX_FIELDS + 20).map(|i| format!("<Data Name='F{i}'>{}</Data>", "v".repeat(200))).collect();
        let xml = KP41.replace("<Data Name='SleepInProgress'>0</Data>", &many);
        let r = parse_event_xml(&xml).unwrap();
        assert_eq!(r.data.len(), MAX_FIELDS);
        assert!(r.omitted_fields >= 20);
        let json = r.data_json();
        assert!(json.len() <= MAX_DATA_JSON_BYTES, "{}", json.len());
        let parsed: Value = serde_json::from_str(&json).unwrap();
        assert!(parsed["_omitted_fields"].as_u64().unwrap() >= 20);
    }

    #[test]
    fn query_selects_each_provider_of_the_channel() {
        let q = channel_query("System", None).unwrap();
        assert!(q.starts_with("<QueryList><Query Id=\"0\" Path=\"System\">"), "{q}");
        assert!(q.contains("Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=41 or EventID=42 or EventID=107)"), "{q}");
        assert!(q.contains("Provider[@Name='Service Control Manager'] and (EventID=7031 or EventID=7034)"), "{q}");
        assert!(!q.contains("Application Error"), "{q}");
        assert!(!q.contains("timediff"));
        // Every watched System event is in the query.
        for e in events::WATCHED_EVENTS.iter().filter(|e| e.key.channel == "System") {
            assert!(q.contains(&format!("@Name='{}']", e.key.provider)), "{:?}", e.key);
        }
        let app = channel_query("Application", Some(86_400_000)).unwrap();
        assert!(app.contains("Provider[@Name='Application Error'] and (EventID=1000) and TimeCreated[timediff(@SystemTime) &lt;= 86400000]"), "{app}");
        assert_eq!(channel_query("Security", None), None);
    }
}
