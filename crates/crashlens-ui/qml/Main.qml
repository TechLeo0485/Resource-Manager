pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import com.crashlens.ui
import "components" as C
import "pages" as P
import "themes" as T

ApplicationWindow {
    id: root

    width: 1200
    height: 760
    minimumWidth: 820
    minimumHeight: 520
    visible: true
    title: qsTr("CrashLens")
    color: theme.background

    property int currentIndex: 0

    readonly property var sections: [
        qsTr("Overview"), qsTr("Live Monitoring"), qsTr("Crash History"), qsTr("Crash Analyzer"),
        qsTr("Hardware"), qsTr("Event Logs"), qsTr("Settings"), qsTr("App Performance")
    ]

    function openIncident(id) {
        analyzer.incidentId = id;
        root.currentIndex = 3;
    }

    T.Theme { id: theme }
    AppState { id: appState }

    RowLayout {
        anchors.fill: parent
        spacing: 0

        Rectangle {
            Layout.fillHeight: true
            Layout.preferredWidth: 220
            color: theme.surface

            ColumnLayout {
                anchors.fill: parent
                anchors.margins: 12
                spacing: 4

                Label {
                    text: "CrashLens"
                    font.pixelSize: 20
                    font.bold: true
                    color: theme.text
                    Layout.bottomMargin: 12
                    Layout.leftMargin: 8
                }

                Repeater {
                    model: root.sections
                    delegate: C.NavButton {
                        required property string modelData
                        required property int index
                        Layout.fillWidth: true
                        colors: theme
                        text: modelData
                        selected: root.currentIndex === index
                        onClicked: root.currentIndex = index
                    }
                }

                Item { Layout.fillHeight: true }

                Label {
                    Layout.leftMargin: 8
                    text: qsTr("Local only. Version %1").arg(appState.version)
                    color: theme.textMuted
                    font.pixelSize: 12
                }
            }
        }

        Rectangle {
            Layout.fillHeight: true
            Layout.preferredWidth: 1
            color: theme.border
        }

        StackLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            currentIndex: root.currentIndex

            P.OverviewPage {
                colors: theme
                app: appState
                active: root.currentIndex === 0
                onOpenIncident: (id) => root.openIncident(id)
            }
            P.LivePage {
                colors: theme
                app: appState
                active: root.currentIndex === 1
            }
            P.HistoryPage {
                colors: theme
                app: appState
                active: root.currentIndex === 2
                onOpenIncident: (id) => root.openIncident(id)
            }
            P.AnalyzerPage {
                id: analyzer
                colors: theme
                app: appState
                active: root.currentIndex === 3
            }
            P.HardwarePage {
                colors: theme
                app: appState
                active: root.currentIndex === 4
            }
            P.EventsPage {
                colors: theme
                app: appState
                active: root.currentIndex === 5
            }
            P.SettingsPage {
                colors: theme
                app: appState
                active: root.currentIndex === 6
                onThemeToggled: theme.dark = !theme.dark
            }
            P.PerformancePage {
                colors: theme
                app: appState
                active: root.currentIndex === 7
            }
        }
    }
}
