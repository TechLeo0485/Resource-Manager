import QtQuick
import QtQuick.Controls.Basic
import "../themes" as T

// A one-line message: errors in the critical color, others muted.
Label {
    id: notice

    property T.Theme colors
    property bool critical: false

    visible: text.length > 0
    wrapMode: Text.WordWrap
    color: critical ? colors.critical : colors.warning
    font.pixelSize: 13
}
