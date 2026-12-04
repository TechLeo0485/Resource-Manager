import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import QtQuick.Shapes
import "../themes" as T

// Line chart for one metric (decision D5: QtQuick.Shapes). The points
// arrive downsampled from Rust in a unit square; unavailable readings and
// long pauses are gaps, never drawn as values.
Rectangle {
    id: chart

    property T.Theme colors
    property var app
    property string title
    property string metric
    property int hours: 1
    property var series: ({ segments: [] })

    function reload() {
        if (!chart.app || width <= 0)
            return;
        chart.series = JSON.parse(chart.app.chart(chart.metric, chart.hours, Math.round(plot.width)));
    }

    function points(segment) {
        const out = [];
        for (let i = 0; i < segment.length; i++)
            out.push(Qt.point(segment[i][0] * plot.width, (1 - segment[i][1]) * plot.height));
        return out;
    }

    function fmt(v) {
        return (v === null || v === undefined) ? qsTr("unavailable") : Number(v).toFixed(1) + " " + (chart.series.unit || "");
    }

    onHoursChanged: reload()
    Component.onCompleted: reload()

    implicitHeight: 190
    radius: colors.radius
    color: colors.surface
    border.color: colors.border

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 10
        spacing: 4

        RowLayout {
            Layout.fillWidth: true
            Label {
                text: chart.title
                color: chart.colors.text
                font.bold: true
            }
            Item { Layout.fillWidth: true }
            Label {
                text: chart.series.error ? "" : qsTr("now: %1").arg(chart.fmt(chart.series.last))
                color: chart.colors.textMuted
                font.pixelSize: 12
            }
        }

        Item {
            id: plot
            Layout.fillWidth: true
            Layout.fillHeight: true
            onWidthChanged: chart.reload()

            Rectangle {
                anchors.fill: parent
                color: "transparent"
                border.color: chart.colors.border
            }

            Repeater {
                model: chart.series.segments ? chart.series.segments.length : 0
                delegate: Shape {
                    required property int index
                    anchors.fill: parent
                    ShapePath {
                        strokeColor: chart.colors.accent
                        strokeWidth: 1.5
                        fillColor: "transparent"
                        PathPolyline {
                            path: chart.points(chart.series.segments[index])
                        }
                    }
                }
            }

            Label {
                anchors.centerIn: parent
                visible: !chart.series.segments || chart.series.segments.length === 0
                text: chart.series.error ? chart.series.error : qsTr("No readings in this period")
                color: chart.colors.textMuted
                width: parent.width - 20
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.WordWrap
            }
            Label {
                anchors.left: parent.left
                anchors.top: parent.top
                anchors.margins: 3
                visible: chart.series.ymax !== undefined
                text: Number(chart.series.ymax).toFixed(0)
                color: chart.colors.textMuted
                font.pixelSize: 10
            }
            Label {
                anchors.left: parent.left
                anchors.bottom: parent.bottom
                anchors.margins: 3
                visible: chart.series.ymin !== undefined
                text: Number(chart.series.ymin).toFixed(0)
                color: chart.colors.textMuted
                font.pixelSize: 10
            }
        }

        Label {
            visible: !chart.series.error
            text: qsTr("%1 reading(s), %2 unavailable").arg(chart.series.readings || 0).arg(chart.series.unavailable || 0)
            color: chart.colors.textMuted
            font.pixelSize: 11
        }
    }
}
