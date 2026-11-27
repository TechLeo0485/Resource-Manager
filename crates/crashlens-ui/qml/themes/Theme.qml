import QtQuick

// Color and spacing tokens. Dark by default; set `dark: false` for light.
QtObject {
    property bool dark: true

    readonly property color background: dark ? "#111418" : "#f5f6f8"
    readonly property color surface: dark ? "#181c22" : "#ffffff"
    readonly property color surfaceRaised: dark ? "#222831" : "#eceff3"
    readonly property color border: dark ? "#2b313b" : "#d7dce3"
    readonly property color text: dark ? "#e6e9ee" : "#1b1f24"
    readonly property color textMuted: dark ? "#8d95a3" : "#5b6472"
    readonly property color accent: dark ? "#4c9aff" : "#1f6feb"
    readonly property color warning: dark ? "#d8a531" : "#9a6700"
    readonly property color critical: dark ? "#f2615a" : "#cf222e"

    readonly property int radius: 6
    readonly property int spacing: 12
}
