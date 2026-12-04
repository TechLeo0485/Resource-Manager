import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../themes" as T

// A labelled number. A missing value is shown as "unavailable", never 0.
ColumnLayout {
    id: stat

    property T.Theme colors
    property string label
    property var value: null
    property string unit
    property int decimals: 1
    property string note

    readonly property bool available: value !== null && value !== undefined && !isNaN(Number(value))

    spacing: 2

    Label {
        text: stat.label
        color: stat.colors.textMuted
        font.pixelSize: 12
    }
    Label {
        text: stat.available ? Number(stat.value).toFixed(stat.decimals) + (stat.unit.length > 0 ? " " + stat.unit : "")
                             : qsTr("unavailable")
        color: stat.available ? stat.colors.text : stat.colors.textMuted
        font.pixelSize: stat.available ? 22 : 15
    }
    Label {
        visible: stat.note.length > 0
        Layout.fillWidth: true
        text: stat.note
        color: stat.colors.textMuted
        font.pixelSize: 11
        wrapMode: Text.WordWrap
    }
}
