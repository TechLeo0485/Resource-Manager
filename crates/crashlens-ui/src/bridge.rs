//! Rust objects exposed to QML.
//!
//! `AppState` holds shell-level state. Until IPC exists (Phase 9) it
//! reports that the dashboard is not connected to the service; it never
//! shows invented readings.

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
        #[qproperty(bool, connected)]
        #[qproperty(QString, status)]
        type AppState = super::AppStateRust;
    }
}

use cxx_qt_lib::QString;

pub struct AppStateRust {
    version: QString,
    connected: bool,
    status: QString,
}

impl Default for AppStateRust {
    fn default() -> Self {
        Self {
            version: QString::from(env!("CARGO_PKG_VERSION")),
            connected: false,
            status: QString::from("Not connected: service communication arrives in Phase 9"),
        }
    }
}
