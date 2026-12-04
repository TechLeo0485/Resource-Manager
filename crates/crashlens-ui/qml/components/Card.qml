import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../themes" as T

// A titled panel. Children go into a column.
Rectangle {
    id: card

    property T.Theme colors
    property string title
    default property alias content: body.data

    radius: colors.radius
    color: colors.surface
    border.color: colors.border
    implicitWidth: 240
    implicitHeight: column.implicitHeight + 24

    ColumnLayout {
        id: column
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.margins: 12
        spacing: 8

        Label {
            visible: card.title.length > 0
            text: card.title
            color: card.colors.textMuted
            font.pixelSize: 12
            font.bold: true
        }

        ColumnLayout {
            id: body
            Layout.fillWidth: true
            spacing: 4
        }
    }
}
