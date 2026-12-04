import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../components" as C
import "../themes" as T

// CrashLens's own resource use and data pipeline health.
ScrollView {
    id: page

    property T.Theme colors
    property var app
    property bool active: false
    property var d: ({})
    readonly property var src: d.live ? d.live : (d.stored ? d.stored : ({}))

    function reload() {
        page.d = JSON.parse(page.app.performance());
    }

    onActiveChanged: if (active) reload()
    contentWidth: availableWidth

    Timer {
        interval: 10000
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
            text: qsTr("App Performance")
            font.pixelSize: 24
            font.bold: true
            color: page.colors.text
        }

        C.Notice {
            Layout.leftMargin: 24
            Layout.fillWidth: true
            colors: page.colors
            text: page.d.live ? "" : page.d.stored ? qsTr("Service not reachable; showing the last stored measurement (%1).").arg(page.d.stored.time)
                                                   : qsTr("No measurements yet.")
        }

        GridLayout {
            Layout.leftMargin: 24
            Layout.rightMargin: 24
            Layout.fillWidth: true
            columns: Math.max(1, Math.floor(width / 240))
            columnSpacing: page.colors.spacing
            rowSpacing: page.colors.spacing

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("SERVICE CPU AND MEMORY")
                C.Stat { colors: page.colors; label: qsTr("CPU (share of all cores)"); value: page.src.cpu === undefined ? null : page.src.cpu; unit: "%"; decimals: 2 }
                C.Stat { colors: page.colors; label: qsTr("Working set"); value: page.src.ws_mb === undefined ? null : page.src.ws_mb; unit: "MB" }
            }
            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("DATA PIPELINE")
                C.Stat { colors: page.colors; label: qsTr("Dropped samples (total)"); value: page.src.dropped === undefined ? null : page.src.dropped; decimals: 0 }
                C.Stat { colors: page.colors; label: qsTr("Resource governor level (0 = normal)"); value: page.src.governor === undefined ? null : page.src.governor; decimals: 0 }
            }
            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("STORAGE")
                C.Stat { colors: page.colors; label: qsTr("Database files"); value: page.d.db_mb === undefined ? null : page.d.db_mb; unit: "MB" }
                C.Stat {
                    colors: page.colors
                    label: qsTr("Disk written by the service")
                    value: page.d.stored && page.d.stored.io_write_mb !== null ? page.d.stored.io_write_mb : null
                    unit: "MB"
                }
            }
        }

        Label {
            Layout.margins: 24
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
            color: page.colors.textMuted
            font.pixelSize: 12
            text: qsTr("Performance targets are only claimed after a release-build benchmark (docs/PERFORMANCE.md).")
        }
    }
}
