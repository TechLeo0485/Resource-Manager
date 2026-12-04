import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../components" as C
import "../themes" as T

// System health at a glance. Refreshes every 5 s while visible.
ScrollView {
    id: page

    property T.Theme colors
    property var app
    property bool active: false
    property var d: ({})

    signal openIncident(int id)

    function reload() {
        page.d = JSON.parse(page.app.overview());
    }

    onActiveChanged: if (active) reload()
    Component.onCompleted: if (active) reload()
    contentWidth: availableWidth

    Timer {
        interval: 5000
        repeat: true
        running: page.active
        onTriggered: page.reload()
    }

    ColumnLayout {
        width: page.availableWidth
        spacing: page.colors.spacing

        Label {
            Layout.margins: 24
            Layout.bottomMargin: 0
            text: qsTr("Overview")
            font.pixelSize: 24
            font.bold: true
            color: page.colors.text
        }

        C.Notice {
            Layout.leftMargin: 24
            Layout.rightMargin: 24
            Layout.fillWidth: true
            colors: page.colors
            critical: true
            text: page.d.error || ""
        }

        GridLayout {
            visible: !page.d.error
            Layout.leftMargin: 24
            Layout.rightMargin: 24
            Layout.fillWidth: true
            columns: Math.max(1, Math.floor(width / 260))
            columnSpacing: page.colors.spacing
            rowSpacing: page.colors.spacing

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("SERVICE")
                Label {
                    text: !page.d.service ? "" : !page.d.service.running ? qsTr("Not running or not reachable")
                          : page.d.service.paused ? qsTr("Running, monitoring PAUSED") : qsTr("Running")
                    color: page.d.service && page.d.service.running && !page.d.service.paused ? page.colors.text : page.colors.warning
                    font.pixelSize: 18
                }
                Label {
                    text: qsTr("Last heartbeat: %1").arg(page.d.last_heartbeat || qsTr("never"))
                    color: page.colors.textMuted
                    font.pixelSize: 12
                }
                Label {
                    text: page.d.metrics && page.d.metrics.enhanced ? qsTr("Enhanced sampling active (anomaly seen)") : ""
                    visible: text.length > 0
                    color: page.colors.warning
                    font.pixelSize: 12
                }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("CPU")
                C.Stat { colors: page.colors; label: qsTr("Usage"); value: page.d.metrics ? page.d.metrics.cpu : null; unit: "%" }
                C.Stat {
                    colors: page.colors
                    label: qsTr("Package temperature")
                    value: null
                    note: qsTr("No sensor source without a kernel driver; CrashLens installs none.")
                }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("MEMORY")
                C.Stat { colors: page.colors; label: qsTr("Physical load"); value: page.d.metrics ? page.d.metrics.memory : null; unit: "%" }
                C.Stat { colors: page.colors; label: qsTr("Commit"); value: page.d.metrics ? page.d.metrics.commit : null; unit: "%" }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("GPU")
                C.Stat { colors: page.colors; label: qsTr("Usage"); value: page.d.metrics ? page.d.metrics.gpu : null; unit: "%" }
                C.Stat { colors: page.colors; label: qsTr("Temperature"); value: page.d.metrics ? page.d.metrics.gpu_temp : null; unit: "°C" }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("DISK AND UPTIME")
                C.Stat { colors: page.colors; label: qsTr("Busiest disk"); value: page.d.metrics ? page.d.metrics.disk : null; unit: "%" }
                C.Stat { colors: page.colors; label: qsTr("Uptime"); value: page.d.uptime_h === undefined ? null : page.d.uptime_h; unit: "h" }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("INCIDENTS")
                Label {
                    text: qsTr("%1 total, %2 in the last 30 days").arg(page.d.incidents_total || 0).arg(page.d.incidents_30d || 0)
                    color: page.colors.text
                }
                Label {
                    Layout.fillWidth: true
                    visible: !!page.d.latest
                    text: page.d.latest ? qsTr("Latest: %1, %2\nCause: %3").arg(page.d.latest.occurred).arg(page.d.latest.classification)
                                             .arg(page.d.latest.cause ? page.d.latest.cause + " (" + page.d.latest.confidence + ")" : qsTr("not analyzed yet"))
                                        : ""
                    color: page.colors.textMuted
                    wrapMode: Text.WordWrap
                    font.pixelSize: 12
                }
                Button {
                    visible: !!page.d.latest
                    text: qsTr("Open analysis")
                    onClicked: page.openIncident(page.d.latest.id)
                }
            }
        }

        C.Card {
            visible: !page.d.error
            Layout.leftMargin: 24
            Layout.rightMargin: 24
            Layout.bottomMargin: 24
            Layout.fillWidth: true
            colors: page.colors
            title: qsTr("TOP PROCESSES (LATEST SAMPLE, IMAGE NAMES ONLY)")
            Repeater {
                model: page.d.processes || []
                delegate: RowLayout {
                    required property var modelData
                    Layout.fillWidth: true
                    Label { text: modelData.name; color: page.colors.text; Layout.fillWidth: true; elide: Text.ElideRight }
                    Label {
                        text: modelData.cpu === null ? qsTr("cpu n/a") : Number(modelData.cpu).toFixed(1) + " %"
                        color: page.colors.textMuted
                        Layout.preferredWidth: 80
                    }
                    Label {
                        text: modelData.ws_mb === null ? qsTr("memory n/a") : Number(modelData.ws_mb).toFixed(0) + " MB"
                        color: page.colors.textMuted
                        Layout.preferredWidth: 90
                    }
                }
            }
        }
    }
}
