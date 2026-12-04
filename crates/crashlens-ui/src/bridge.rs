//! Rust objects exposed to QML.
//!
//! `AppState` returns page data as JSON strings (built in [`crate::data`]),
//! so the bridge only passes simple types. It never shows invented
//! readings: missing values are `null` and the pages say "unavailable".
//! Method names are single words so QML sees the same names as Rust.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(QString, version)]
        type AppState = super::AppStateRust;
    }

    extern "RustQt" {
        // Overview page data.
        #[qinvokable]
        fn overview(self: &AppState) -> QString;

        // Incident list; `all` includes application crashes.
        #[qinvokable]
        fn incidents(self: &AppState, all: bool) -> QString;

        // Analyzer report for one incident.
        #[qinvokable]
        fn incident(self: &AppState, id: i32) -> QString;

        // Stored Windows events and CrashLens's own log.
        #[qinvokable]
        fn events(self: &AppState, hours: i32, text: &QString, provider: &QString, id: i32) -> QString;

        // Downsampled chart data for one metric.
        #[qinvokable]
        fn chart(self: &AppState, metric: &QString, hours: i32, width: i32) -> QString;

        #[qinvokable]
        fn hardware(self: &AppState) -> QString;

        #[qinvokable]
        fn performance(self: &AppState) -> QString;

        // Current configuration TOML.
        #[qinvokable]
        fn settings(self: &AppState) -> QString;

        // Sends a new configuration to the service (administrators only).
        #[qinvokable]
        fn apply(self: &AppState, toml: &QString) -> QString;

        // Pauses or resumes metric sampling (administrators only).
        #[qinvokable]
        fn pause(self: &AppState, paused: bool) -> QString;

        // Asks the service to re-analyze an incident (administrators only).
        #[qinvokable]
        fn analyze(self: &AppState, id: i32) -> QString;

        // Writes a redacted report to a file URL chosen by the user.
        #[qinvokable]
        fn report(self: &AppState, id: i32, format: &QString, url: &QString) -> QString;
    }
}

use crate::data;
use crashlens_core::time::UtcMillis;
use cxx_qt_lib::QString;

pub struct AppStateRust {
    version: QString,
}

impl Default for AppStateRust {
    fn default() -> Self {
        Self { version: QString::from(env!("CARGO_PKG_VERSION")) }
    }
}

fn q(s: String) -> QString {
    QString::from(s.as_str())
}

fn no_db(e: String) -> QString {
    q(serde_json::json!({ "error": e }).to_string())
}

/// Runs `f` with a read-only connection, or returns the error as JSON.
fn with_db(f: impl FnOnce(&rusqlite::Connection) -> String) -> QString {
    match data::open(&data::data_dir()) {
        Ok(db) => q(f(db.connection())),
        Err(e) => no_db(e),
    }
}

fn positive(v: i32) -> u32 {
    u32::try_from(v).unwrap_or(1).max(1)
}

impl qobject::AppState {
    pub fn overview(&self) -> QString {
        with_db(|c| data::overview(c, UtcMillis::now()))
    }

    pub fn incidents(&self, all: bool) -> QString {
        with_db(|c| data::incidents(c, all))
    }

    pub fn incident(&self, id: i32) -> QString {
        with_db(|c| data::incident(c, i64::from(id), false))
    }

    pub fn events(&self, hours: i32, text: &QString, provider: &QString, id: i32) -> QString {
        let (text, provider) = (text.to_string(), provider.to_string());
        with_db(|c| data::events(c, positive(hours), &text, &provider, i64::from(id), UtcMillis::now()))
    }

    pub fn chart(&self, metric: &QString, hours: i32, width: i32) -> QString {
        let metric = metric.to_string();
        let buckets = usize::try_from(width).unwrap_or(300) / 2;
        with_db(|c| data::series(c, &metric, positive(hours), buckets, UtcMillis::now()))
    }

    pub fn hardware(&self) -> QString {
        with_db(data::hardware)
    }

    pub fn performance(&self) -> QString {
        let dir = data::data_dir();
        match data::open(&dir) {
            Ok(db) => q(data::performance(Some(db.connection()), db.file_sizes().total())),
            Err(_) => q(data::performance(None, 0)),
        }
    }

    pub fn settings(&self) -> QString {
        q(data::settings(&data::data_dir()))
    }

    pub fn apply(&self, toml: &QString) -> QString {
        q(data::apply_settings(&toml.to_string()))
    }

    pub fn pause(&self, paused: bool) -> QString {
        q(data::pause(paused))
    }

    pub fn analyze(&self, id: i32) -> QString {
        q(data::request_analysis(i64::from(id)))
    }

    pub fn report(&self, id: i32, format: &QString, url: &QString) -> QString {
        let (format, path) = (format.to_string(), data::path_from_url(&url.to_string()));
        with_db(|c| data::export(c, i64::from(id), &format, &path))
    }
}
