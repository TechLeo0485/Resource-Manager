//! Builds the CXX-Qt bridge and the `com.crashlens.ui` QML module.
//!
//! Qt is located via the `QMAKE` environment variable, or `qmake` on PATH.

use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    CxxQtBuilder::new()
        .qml_module(QmlModule {
            uri: "com.crashlens.ui",
            rust_files: &["src/bridge.rs"],
            qml_files: &[
                "qml/Main.qml",
                "qml/components/NavButton.qml",
                "qml/components/Card.qml",
                "qml/components/Stat.qml",
                "qml/components/LineChart.qml",
                "qml/components/Notice.qml",
                "qml/pages/OverviewPage.qml",
                "qml/pages/LivePage.qml",
                "qml/pages/HistoryPage.qml",
                "qml/pages/AnalyzerPage.qml",
                "qml/pages/HardwarePage.qml",
                "qml/pages/EventsPage.qml",
                "qml/pages/SettingsPage.qml",
                "qml/pages/PerformancePage.qml",
                "qml/themes/Theme.qml",
            ],
            ..Default::default()
        })
        .build();
}
