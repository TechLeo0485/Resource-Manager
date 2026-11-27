import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../themes" as T

// Stand-in for pages that are not built yet. It names the phase that
// delivers the page and shows no data.
Item {
    id: page

    property T.Theme colors
    property string title
    property int phase
    property string summary
    property string serviceStatus

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 24
        spacing: page.colors.spacing

        Label {
            text: page.title
            font.pixelSize: 24
            font.bold: true
            color: page.colors.text
        }

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: content.implicitHeight + 32
            radius: page.colors.radius
            color: page.colors.surface
            border.color: page.colors.border

            ColumnLayout {
                id: content
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 16
                spacing: 6

                Label {
                    text: qsTr("Not implemented yet. Planned for phase %1.").arg(page.phase)
                    color: page.colors.warning
                    font.bold: true
                }
                Label {
                    Layout.fillWidth: true
                    text: page.summary
                    color: page.colors.textMuted
                    wrapMode: Text.WordWrap
                }
                Label {
                    Layout.fillWidth: true
                    text: qsTr("Service: %1").arg(page.serviceStatus)
                    color: page.colors.textMuted
                    wrapMode: Text.WordWrap
                }
            }
        }

        Item { Layout.fillHeight: true }
    }
}
