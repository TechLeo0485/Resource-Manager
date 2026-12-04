import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../components" as C
import "../themes" as T

// Stored Windows events with filters, and CrashLens's own log.
Item {
    id: page

    property T.Theme colors
    property var app
    property bool active: false
    property var d: ({})

    function reload() {
        const id = parseInt(idField.text);
        page.d = JSON.parse(page.app.events([1, 24, 168, 720][rangeBox.currentIndex], textField.text, providerField.text, isNaN(id) ? 0 : id));
    }

    onActiveChanged: if (active) reload()

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 24
        spacing: page.colors.spacing

        Label {
            text: qsTr("Event Logs")
            font.pixelSize: 24
            font.bold: true
            color: page.colors.text
        }

        RowLayout {
            Layout.fillWidth: true
            ComboBox {
                id: rangeBox
                model: [qsTr("Last hour"), qsTr("Last 24 hours"), qsTr("Last 7 days"), qsTr("Last 30 days")]
                currentIndex: 1
                onActivated: page.reload()
            }
            TextField { id: providerField; placeholderText: qsTr("Provider"); Layout.preferredWidth: 160; onAccepted: page.reload() }
            TextField { id: idField; placeholderText: qsTr("Event ID"); Layout.preferredWidth: 90; onAccepted: page.reload() }
            TextField { id: textField; placeholderText: qsTr("Text in event data"); Layout.fillWidth: true; onAccepted: page.reload() }
            Button { text: qsTr("Search"); onClicked: page.reload() }
        }

        C.Notice { Layout.fillWidth: true; colors: page.colors; critical: true; text: page.d.error || "" }

        TabBar {
            id: tabs
            Layout.fillWidth: true
            TabButton { text: qsTr("Windows events (%1)").arg(page.d.events ? page.d.events.length : 0) }
            TabButton { text: qsTr("CrashLens log") }
        }

        StackLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            currentIndex: tabs.currentIndex

            ListView {
                clip: true
                model: page.d.events || []
                delegate: ColumnLayout {
                    required property var modelData
                    width: ListView.view.width
                    spacing: 0
                    Label {
                        text: modelData.time + "   " + modelData.channel + "   " + modelData.provider + "   " + modelData.id
                              + (modelData.category ? "   [" + modelData.category + "]" : "")
                        color: modelData.level !== null && modelData.level <= 2 ? page.colors.critical : page.colors.text
                        font.pixelSize: 13
                    }
                    Label {
                        Layout.fillWidth: true
                        Layout.bottomMargin: 6
                        text: modelData.data
                        elide: Text.ElideRight
                        color: page.colors.textMuted
                        font.pixelSize: 11
                    }
                }
            }

            ListView {
                clip: true
                model: page.d.logs || []
                delegate: Label {
                    required property var modelData
                    width: ListView.view.width
                    elide: Text.ElideRight
                    text: modelData.time + "   " + modelData.level.toUpperCase() + "   " + modelData.message
                    color: modelData.level === "error" ? page.colors.critical : modelData.level === "warn" ? page.colors.warning : page.colors.text
                    font.pixelSize: 12
                }
            }
        }
    }
}
