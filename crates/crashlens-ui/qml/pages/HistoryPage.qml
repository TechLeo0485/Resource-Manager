import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../components" as C
import "../themes" as T

// Crash incidents, newest first.
Item {
    id: page

    property T.Theme colors
    property var app
    property bool active: false
    property var rows: []
    property string error

    signal openIncident(int id)

    function reload() {
        const r = JSON.parse(page.app.incidents(allBox.checked));
        page.error = r.error || "";
        page.rows = r.error ? [] : r;
    }

    onActiveChanged: if (active) reload()

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 24
        spacing: page.colors.spacing

        RowLayout {
            Label {
                text: qsTr("Crash History")
                font.pixelSize: 24
                font.bold: true
                color: page.colors.text
            }
            Item { Layout.fillWidth: true }
            CheckBox {
                id: allBox
                text: qsTr("Include application crashes")
                onToggled: page.reload()
            }
            Button {
                text: qsTr("Refresh")
                onClicked: page.reload()
            }
        }

        C.Notice { Layout.fillWidth: true; colors: page.colors; critical: true; text: page.error }

        Label {
            visible: !page.error && page.rows.length === 0
            text: qsTr("No incidents recorded.")
            color: page.colors.textMuted
        }

        ListView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            spacing: 4
            model: page.rows
            delegate: Rectangle {
                id: row
                required property var modelData
                width: ListView.view.width
                height: 56
                radius: page.colors.radius
                color: area.containsMouse ? page.colors.surfaceRaised : page.colors.surface
                border.color: page.colors.border

                MouseArea {
                    id: area
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: page.openIncident(row.modelData.id)
                }

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 12
                    anchors.rightMargin: 12
                    spacing: 16
                    Label { text: "#" + row.modelData.id; color: page.colors.textMuted; Layout.preferredWidth: 50 }
                    Label { text: row.modelData.occurred; color: page.colors.text; Layout.preferredWidth: 170 }
                    Label { text: row.modelData.classification; color: page.colors.text; Layout.preferredWidth: 180 }
                    Label { text: row.modelData.bugcheck || "-"; color: page.colors.textMuted; Layout.preferredWidth: 70 }
                    Label {
                        Layout.fillWidth: true
                        elide: Text.ElideRight
                        text: row.modelData.cause ? row.modelData.cause + " (" + row.modelData.confidence + ")" : qsTr("not analyzed yet")
                        color: row.modelData.cause ? page.colors.text : page.colors.textMuted
                    }
                }
            }
        }
    }
}
