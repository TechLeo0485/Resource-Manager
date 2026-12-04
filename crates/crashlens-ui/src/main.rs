//! CrashLens dashboard.
//!
//! The dashboard runs as a separate process. Closing it ends the process
//! and does not affect the monitoring service. It reads the database
//! read-only and talks to the service over the local named pipe.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod chart;
mod data;

use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QUrl};

const MAIN_QML: &str = "qrc:/qt/qml/com/crashlens/ui/qml/Main.qml";

fn main() {
    let mut app = QGuiApplication::new();
    let mut engine = QQmlApplicationEngine::new();

    if let Some(engine) = engine.as_mut() {
        engine.load(&QUrl::from(MAIN_QML));
    }

    if let Some(app) = app.as_mut() {
        app.exec();
    }
}
