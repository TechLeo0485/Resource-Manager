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
        { title: qsTr("Overview"), phase: 10,
          summary: qsTr("System health, service status, usage cards, temperatures, uptime, latest crash and recent critical events.") },
        { title: qsTr("Live Monitoring"), phase: 11,
          summary: qsTr("CPU, GPU, RAM and disk charts with configurable time ranges, plus process resource use.") },
        { title: qsTr("Crash History"), phase: 12,
          summary: qsTr("Incidents with time, classification, suspected cause, evidence confidence and dump availability.") },
        { title: qsTr("Crash Analyzer"), phase: 12,
          summary: qsTr("Primary and alternative causes, supporting, contradicting and missing evidence, timeline and recommendations.") },
        { title: qsTr("Hardware"), phase: 6,
          summary: qsTr("CPU, GPU, memory, motherboard, BIOS, storage, drivers, and available and unsupported sensors with reasons.") },
        { title: qsTr("Event Logs"), phase: 12,
          summary: qsTr("Searchable Windows events and application logs with severity, source, event ID and time filters.") },
        { title: qsTr("Settings"), phase: 10,
          summary: qsTr("Sampling intervals, storage budget, retention, resource limits, startup, sensors, theme, export and monitoring controls.") },
        { title: qsTr("App Performance"), phase: 14,
          summary: qsTr("CrashLens CPU, memory, disk I/O, database size, queue use, dropped samples and resource governor activity.") }
    ]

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
                        required property var modelData
                        required property int index
                        Layout.fillWidth: true
                        colors: theme
                        text: modelData.title
                        selected: root.currentIndex === index
                        onClicked: root.currentIndex = index
                    }
                }

                Item { Layout.fillHeight: true }

                Label {
                    Layout.fillWidth: true
                    Layout.leftMargin: 8
                    text: appState.connected ? qsTr("Service connected") : qsTr("Service not connected")
                    color: appState.connected ? theme.textMuted : theme.warning
                    font.pixelSize: 12
                }
                Label {
                    Layout.leftMargin: 8
                    text: qsTr("Version %1").arg(appState.version)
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

            Repeater {
                model: root.sections
                delegate: P.PlaceholderPage {
                    required property var modelData
                    colors: theme
                    title: modelData.title
                    phase: modelData.phase
                    summary: modelData.summary
                    serviceStatus: appState.status
                }
            }
        }
    }
}
