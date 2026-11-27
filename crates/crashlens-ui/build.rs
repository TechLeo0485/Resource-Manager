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
                "qml/pages/PlaceholderPage.qml",
                "qml/themes/Theme.qml",
            ],
            ..Default::default()
        })
        .build();
}
