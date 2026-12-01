//! A `tracing` layer that stores CrashLens's own log events in
//! `application_logs`, through the writer thread.
//!
//! * Only events at or above a minimum level are stored (default
//!   [`DEFAULT_MIN_LEVEL`], `warn`). Console output is configured
//!   separately.
//! * Submitting never blocks. Routine (non-error) events are dropped and
//!   counted when the queue is full; `error` events are critical and go to
//!   the emergency log instead.
//! * **No feedback loops:** events whose target is in this crate
//!   (`crashlens_storage` or `crashlens_storage::…`) are never stored. The
//!   writer, replay, retention and budget code log their own failures
//!   through these targets, and storing those would mean writing about a
//!   failed write through the same failing writer. A thread-local guard
//!   also ignores any event raised while the layer itself is submitting.
//! * Only the event's own fields are stored: `message` goes to `message`,
//!   the others to `fields_json` (a JSON object, at most
//!   [`MAX_FIELDS_JSON_BYTES`]). Span context is not recorded.
//!
//! Everything logged this way is CrashLens's own diagnostic text. Callers
//! must not log personal data (see `docs/SECURITY.md`).

use crate::records::{truncate_utf8, LogLevel, LogRow, Record};
use crate::writer::{SubmitOutcome, WriterHandle};
use crashlens_core::time::UtcMillis;
use serde_json::{Map, Value};
use std::cell::Cell;
use std::fmt;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

/// Events from this crate are never stored (see the module docs).
pub const EXCLUDED_TARGET: &str = "crashlens_storage";

/// Default minimum level stored in the database.
pub const DEFAULT_MIN_LEVEL: LogLevel = LogLevel::Warn;

/// Upper bound for the serialized `fields_json` object.
pub const MAX_FIELDS_JSON_BYTES: usize = 2048;

/// Longest single field value kept, in bytes.
const MAX_FIELD_VALUE_BYTES: usize = 512;

/// Longest target stored, in bytes.
const MAX_TARGET_BYTES: usize = 256;

thread_local! {
    static IN_LAYER: Cell<bool> = const { Cell::new(false) };
}

/// The service session that stored log rows belong to. Shared between the
/// layer and the code that creates the session row.
#[derive(Debug, Clone, Default)]
pub struct LogSession(Arc<AtomicI64>);

impl LogSession {
    /// Sets the session id. Ids are SQLite rowids, which CrashLens creates
    /// as positive numbers; `0` is reserved for "no session".
    pub fn set(&self, service_session_id: i64) {
        self.0.store(service_session_id, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        self.0.store(0, Ordering::Relaxed);
    }

    pub fn get(&self) -> Option<i64> {
        match self.0.load(Ordering::Relaxed) {
            0 => None,
            id => Some(id),
        }
    }
}

/// Counters for events handled by the layer.
#[derive(Debug, Default)]
pub struct LogLayerStats {
    submitted: AtomicU64,
    dropped: AtomicU64,
    saved_to_emergency_log: AtomicU64,
    lost: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LogLayerStatsSnapshot {
    /// Events queued for the writer.
    pub submitted: u64,
    /// Routine events dropped because the queue was full or closed.
    pub dropped: u64,
    /// Error events written to the emergency log instead.
    pub saved_to_emergency_log: u64,
    /// Error events that could not be queued or saved.
    pub lost: u64,
}

impl LogLayerStats {
    pub fn snapshot(&self) -> LogLayerStatsSnapshot {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        LogLayerStatsSnapshot {
            submitted: get(&self.submitted),
            dropped: get(&self.dropped),
            saved_to_emergency_log: get(&self.saved_to_emergency_log),
            lost: get(&self.lost),
        }
    }
}

pub struct DatabaseLogLayer {
    writer: WriterHandle,
    max_verbosity: Level,
    session: LogSession,
    stats: Arc<LogLayerStats>,
}

impl DatabaseLogLayer {
    /// Stores events at `min_level` and more severe.
    pub fn new(writer: WriterHandle, min_level: LogLevel) -> Self {
        Self {
            writer,
            max_verbosity: to_tracing(min_level),
            session: LogSession::default(),
            stats: Arc::default(),
        }
    }

    /// Handle for setting the service session id later.
    pub fn session(&self) -> LogSession {
        self.session.clone()
    }

    pub fn stats(&self) -> Arc<LogLayerStats> {
        Arc::clone(&self.stats)
    }

    fn handle(&self, event: &Event<'_>) {
        let meta = event.metadata();
        // tracing orders levels by verbosity: ERROR < WARN < … < TRACE.
        if *meta.level() > self.max_verbosity || is_excluded(meta.target()) {
            return;
        }
        let mut fields = FieldCollector::default();
        event.record(&mut fields);
        let (message, fields_json) = fields.finish();
        let record = Record::Log(LogRow {
            ts: UtcMillis::now(),
            level: from_tracing(*meta.level()),
            target: truncate_utf8(meta.target(), MAX_TARGET_BYTES).to_owned(),
            message,
            fields_json,
            service_session_id: self.session.get(),
        });
        let counter = match self.writer.submit(record) {
            SubmitOutcome::Queued => &self.stats.submitted,
            SubmitOutcome::Dropped => &self.stats.dropped,
            SubmitOutcome::SavedToEmergencyLog => &self.stats.saved_to_emergency_log,
            SubmitOutcome::Lost => &self.stats.lost,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

impl<S: Subscriber> Layer<S> for DatabaseLogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        // Ignore events raised while this thread is already inside the
        // layer (for example by code called from `submit`).
        if IN_LAYER.with(|flag| flag.replace(true)) {
            return;
        }
        let _reset = ResetOnDrop;
        self.handle(event);
    }
}

/// Clears the re-entrancy flag even if handling an event panics.
struct ResetOnDrop;

impl Drop for ResetOnDrop {
    fn drop(&mut self) {
        IN_LAYER.with(|flag| flag.set(false));
    }
}

/// True for this crate's own targets (`crashlens_storage` and its modules).
pub fn is_excluded(target: &str) -> bool {
    target
        .strip_prefix(EXCLUDED_TARGET)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

fn to_tracing(level: LogLevel) -> Level {
    match level {
        LogLevel::Error => Level::ERROR,
        LogLevel::Warn => Level::WARN,
        LogLevel::Info => Level::INFO,
        LogLevel::Debug => Level::DEBUG,
        LogLevel::Trace => Level::TRACE,
    }
}

fn from_tracing(level: Level) -> LogLevel {
    if level == Level::ERROR {
        LogLevel::Error
    } else if level == Level::WARN {
        LogLevel::Warn
    } else if level == Level::INFO {
        LogLevel::Info
    } else if level == Level::DEBUG {
        LogLevel::Debug
    } else {
        LogLevel::Trace
    }
}

/// Collects an event's fields with bounded size.
#[derive(Default)]
struct FieldCollector {
    message: Option<String>,
    fields: Map<String, Value>,
    /// Serialized size of the fields collected so far.
    size: usize,
    omitted: u64,
}

/// Room kept for the `"_omitted_fields":N` entry.
const OMITTED_ENTRY_BYTES: usize = 40;

impl FieldCollector {
    fn insert(&mut self, field: &Field, value: Value) {
        let name = field.name();
        if name == "message" {
            self.message = Some(match value {
                Value::String(s) => s,
                other => other.to_string(),
            });
            return;
        }
        let value = match value {
            Value::String(s) => Value::String(truncate_utf8(&s, MAX_FIELD_VALUE_BYTES).to_owned()),
            other => other,
        };
        // Exact serialized size of `"key":value,`.
        let entry = Value::from(name).to_string().len() + value.to_string().len() + 2;
        // `+ 2` for the surrounding braces.
        if self.size + entry + OMITTED_ENTRY_BYTES + 2 > MAX_FIELDS_JSON_BYTES {
            self.omitted += 1;
            return;
        }
        self.size += entry;
        self.fields.insert(name.to_owned(), value);
    }

    fn finish(mut self) -> (String, Option<String>) {
        if self.omitted > 0 {
            self.fields
                .insert("_omitted_fields".to_owned(), Value::from(self.omitted));
        }
        let fields_json = if self.fields.is_empty() {
            None
        } else {
            Some(Value::Object(self.fields).to_string())
        };
        (self.message.unwrap_or_default(), fields_json)
    }
}

impl Visit for FieldCollector {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.insert(field, Value::String(format!("{value:?}")));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.insert(field, Value::String(value.to_owned()));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.insert(field, Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.insert(field, Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.insert(field, Value::from(value));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        // JSON has no NaN or infinity; keep them as text.
        let v = serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(value.to_string()));
        self.insert(field, v);
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.insert(field, Value::String(value.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{spawn_writer, Database, EmergencyLog, WriterConfig, WriterThread};
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tracing_subscriber::layer::SubscriberExt;

    const WAIT: Duration = Duration::from_secs(10);
    /// Explicit target: events from this test module would be excluded.
    const T: &str = "crashlens_service::monitor";

    struct Fixture {
        _dir: tempfile::TempDir,
        db_path: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("logs.db");
        let mut db = Database::open_writer(&db_path).unwrap();
        db.migrate().unwrap();
        db.connection()
            .execute(
                "INSERT INTO service_sessions (id, session_uid, app_version, started_utc_ms)
                 VALUES (4, 's4', 'test', 0)",
                [],
            )
            .unwrap();
        Fixture { _dir: dir, db_path }
    }

    fn start(f: &Fixture) -> (WriterHandle, WriterThread) {
        let db = Database::open_writer(&f.db_path).unwrap();
        let emergency = Arc::new(EmergencyLog::new(
            f.db_path.with_extension("emergency.log"),
            65_536,
        ));
        let config = WriterConfig {
            queue_capacity: 256,
            batch_max_rows: 64,
            batch_max_delay: Duration::from_secs(60),
        };
        spawn_writer(db, config, emergency).unwrap()
    }

    type Row = (String, String, String, Option<String>, Option<i64>);

    fn rows(path: &Path) -> Vec<Row> {
        let db = Database::open_read_only(path).unwrap();
        let mut stmt = db
            .connection()
            .prepare(
                "SELECT level, target, message, fields_json, service_session_id
                 FROM application_logs ORDER BY id",
            )
            .unwrap();
        let mut out = Vec::new();
        let mapped = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap();
        for row in mapped {
            out.push(row.unwrap());
        }
        out
    }

    /// Runs `emit` with only the database layer installed, then flushes.
    fn capture(
        f: &Fixture,
        min_level: LogLevel,
        emit: impl FnOnce(&LogSession),
    ) -> Arc<LogLayerStats> {
        let (handle, thread) = start(f);
        let layer = DatabaseLogLayer::new(handle.clone(), min_level);
        let session = layer.session();
        let stats = layer.stats();
        let subscriber = tracing_subscriber::registry().with(layer);
        tracing::subscriber::with_default(subscriber, || emit(&session));
        assert!(handle.flush(WAIT));
        drop(handle);
        assert!(thread.join());
        stats
    }

    #[test]
    fn warnings_and_errors_are_stored_with_their_fields() {
        let f = fixture();
        let stats = capture(&f, DEFAULT_MIN_LEVEL, |_| {
            tracing::warn!(target: T, disk = "C:", latency_ms = 1200_u64, "disk slow");
            tracing::info!(target: T, "not stored at warn level");
            tracing::error!(target: T, ok = false, ratio = 0.5, "sampler failed");
        });
        assert_eq!(
            rows(&f.db_path),
            [
                (
                    "warn".to_owned(),
                    T.to_owned(),
                    "disk slow".to_owned(),
                    Some(r#"{"disk":"C:","latency_ms":1200}"#.to_owned()),
                    None
                ),
                (
                    "error".to_owned(),
                    T.to_owned(),
                    "sampler failed".to_owned(),
                    Some(r#"{"ok":false,"ratio":0.5}"#.to_owned()),
                    None
                ),
            ]
        );
        assert_eq!(stats.snapshot().submitted, 2);
    }

    #[test]
    fn storage_targets_are_never_stored() {
        let f = fixture();
        capture(&f, LogLevel::Trace, |_| {
            tracing::error!(target: "crashlens_storage", "excluded");
            tracing::error!(target: "crashlens_storage::writer", "excluded");
            tracing::error!("excluded: this module's own target is in crashlens_storage");
            tracing::error!(target: "crashlens_storage_extra", "kept");
        });
        let stored: Vec<String> = rows(&f.db_path).into_iter().map(|r| r.2).collect();
        assert_eq!(stored, ["kept"]);
    }

    #[test]
    fn minimum_level_is_respected() {
        let f = fixture();
        capture(&f, LogLevel::Info, |_| {
            tracing::info!(target: T, "info");
            tracing::debug!(target: T, "debug");
            tracing::trace!(target: T, "trace");
        });
        let levels: Vec<String> = rows(&f.db_path).into_iter().map(|r| r.0).collect();
        assert_eq!(levels, ["info"]);
    }

    #[test]
    fn rows_carry_the_current_service_session() {
        let f = fixture();
        capture(&f, DEFAULT_MIN_LEVEL, |session| {
            tracing::warn!(target: T, "before");
            session.set(4);
            tracing::warn!(target: T, "during");
            session.clear();
            tracing::warn!(target: T, "after");
        });
        let sessions: Vec<Option<i64>> = rows(&f.db_path).into_iter().map(|r| r.4).collect();
        assert_eq!(sessions, [None, Some(4), None]);
    }

    #[test]
    fn large_field_sets_are_bounded() {
        let f = fixture();
        let big = "x".repeat(2_000);
        capture(&f, DEFAULT_MIN_LEVEL, |_| {
            tracing::warn!(
                target: T,
                a = big.as_str(),
                b = big.as_str(),
                c = big.as_str(),
                d = big.as_str(),
                e = big.as_str(),
                "many fields"
            );
        });
        let all = rows(&f.db_path);
        let fields = all[0].3.as_deref().unwrap();
        assert!(fields.len() <= MAX_FIELDS_JSON_BYTES, "{}", fields.len());
        let parsed: Value = serde_json::from_str(fields).unwrap();
        assert_eq!(parsed["a"].as_str().unwrap().len(), MAX_FIELD_VALUE_BYTES);
        assert!(parsed["_omitted_fields"].as_u64().unwrap() >= 1);
    }

    #[test]
    fn level_mapping_round_trips() {
        for level in [
            LogLevel::Error,
            LogLevel::Warn,
            LogLevel::Info,
            LogLevel::Debug,
            LogLevel::Trace,
        ] {
            assert_eq!(from_tracing(to_tracing(level)), level);
        }
    }

    #[test]
    fn exclusion_matches_whole_path_segments() {
        assert!(is_excluded("crashlens_storage"));
        assert!(is_excluded("crashlens_storage::writer"));
        assert!(!is_excluded("crashlens_storage_extra"));
        assert!(!is_excluded("crashlens_service"));
    }
}
