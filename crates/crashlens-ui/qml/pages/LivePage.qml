import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../components" as C
import "../themes" as T

// Metric charts over a chosen period. Refreshes every 10 s while visible.
ScrollView {
    id: page

    property T.Theme colors
    property var app
    property bool active: false
    property int hours: 1

    readonly property var metrics: [
        { metric: "cpu_usage", title: qsTr("CPU usage (%)") },
        { metric: "memory_load", title: qsTr("Physical memory load (%)") },
        { metric: "commit_pct", title: qsTr("Commit charge (%)") },
        { metric: "gpu_usage", title: qsTr("GPU usage (%)") },
        { metric: "gpu_temp", title: qsTr("GPU temperature (°C)") },
        { metric: "disk_busy", title: qsTr("Disk busy (%)") },
        { metric: "disk_latency", title: qsTr("Disk latency (ms)") },
        { metric: "cpu_temp", title: qsTr("CPU temperature (°C, usually unavailable)") }
    ]

    function reload() {
        for (let i = 0; i < charts.count; i++) {
            const c = charts.itemAt(i);
            if (c)
                c.reload();
        }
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

        RowLayout {
            Layout.margins: 24
            Layout.bottomMargin: 0
            Label {
                text: qsTr("Live Monitoring")
                font.pixelSize: 24
                font.bold: true
                color: page.colors.text
            }
            Item { Layout.fillWidth: true }
            ComboBox {
                model: [qsTr("1 hour"), qsTr("6 hours"), qsTr("24 hours"), qsTr("7 days"), qsTr("30 days")]
                onActivated: (i) => page.hours = [1, 6, 24, 168, 720][i]
            }
        }

        GridLayout {
            Layout.leftMargin: 24
            Layout.rightMargin: 24
            Layout.bottomMargin: 24
            Layout.fillWidth: true
            columns: width > 900 ? 2 : 1
            columnSpacing: page.colors.spacing
            rowSpacing: page.colors.spacing

            Repeater {
                id: charts
                model: page.metrics
                delegate: C.LineChart {
                    required property var modelData
                    Layout.fillWidth: true
                    colors: page.colors
                    app: page.app
                    title: modelData.title
                    metric: modelData.metric
                    hours: page.hours
                }
            }
        }
    }
}
