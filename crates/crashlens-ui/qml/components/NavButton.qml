import QtQuick
import QtQuick.Controls.Basic
import "../themes" as T

// Sidebar navigation entry.
AbstractButton {
    id: control

    property T.Theme colors
    property bool selected: false

    implicitHeight: 36
    hoverEnabled: true
    Accessible.name: text

    contentItem: Text {
        text: control.text
        color: control.selected ? control.colors.text : control.colors.textMuted
        font.pixelSize: 14
        font.bold: control.selected
        leftPadding: 12
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
    }

    background: Rectangle {
        radius: control.colors.radius
        color: control.selected || control.hovered ? control.colors.surfaceRaised : "transparent"

        Rectangle {
            visible: control.selected
            width: 3
            height: parent.height - 12
            radius: 2
            anchors.verticalCenter: parent.verticalCenter
            color: control.colors.accent
        }
    }
}
