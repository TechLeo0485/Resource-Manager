import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../components" as C
import "../themes" as T

// Hardware inventory, sensor providers (with reasons when unavailable)
// and driver changes. No serial numbers are collected.
ScrollView {
    id: page

    property T.Theme colors
    property var app
    property bool active: false
    property var d: ({})

    function reload() {
        page.d = JSON.parse(page.app.hardware());
    }

    function props(p) {
        if (!p)
            return "";
        const parts = [];
        for (const k in p) {
            if (p[k] !== null && p[k] !== undefined && p[k] !== "")
                parts.push(k + ": " + p[k]);
        }
        return parts.join("   ");
    }

    onActiveChanged: if (active) reload()
    contentWidth: availableWidth

    ColumnLayout {
        width: page.availableWidth
        spacing: page.colors.spacing

        Label {
            Layout.margins: 24
            Layout.bottomMargin: 0
            text: qsTr("Hardware")
            font.pixelSize: 24
            font.bold: true
            color: page.colors.text
        }

        C.Notice { Layout.leftMargin: 24; Layout.fillWidth: true; colors: page.colors; critical: true; text: page.d.error || "" }

        C.Card {
            Layout.leftMargin: 24
            Layout.rightMargin: 24
            Layout.fillWidth: true
            colors: page.colors
            title: qsTr("COMPONENTS AND SENSOR PROVIDERS")
            Repeater {
                model: page.d.items || []
                delegate: ColumnLayout {
                    required property var modelData
                    Layout.fillWidth: true
                    spacing: 0
                    Label {
                        text: modelData.component + ":  " + modelData.name
                        color: modelData.component === "sensor_provider" && modelData.properties && modelData.properties.available === false
                               ? page.colors.warning : page.colors.text
                    }
                    Label {
                        Layout.fillWidth: true
                        wrapMode: Text.WordWrap
                        text: page.props(modelData.properties)
                        color: page.colors.textMuted
                        font.pixelSize: 12
                    }
                }
            }
        }

        C.Card {
            Layout.leftMargin: 24
            Layout.rightMargin: 24
            Layout.bottomMargin: 24
            Layout.fillWidth: true
            colors: page.colors
            title: qsTr("DRIVER CHANGES")
            Label {
                visible: !page.d.driver_changes || page.d.driver_changes.length === 0
                text: qsTr("No driver changes recorded (the first inventory is the baseline).")
                color: page.colors.textMuted
            }
            Repeater {
                model: page.d.driver_changes || []
                delegate: Label {
                    required property var modelData
                    text: modelData.time + "   " + modelData.kind + "   " + modelData.name + "   " + (modelData.old || "-") + " → " + (modelData.new || "-")
                    color: page.colors.text
                    font.pixelSize: 12
                }
            }
        }
    }
}
