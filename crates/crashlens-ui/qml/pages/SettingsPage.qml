import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import "../components" as C
import "../themes" as T

// Configuration as TOML (validated before sending) and monitoring
// controls. Changes need an elevated (administrator) dashboard; the
// service saves the file and applies it at its next start.
Item {
    id: page

    property T.Theme colors
    property var app
    property bool active: false
    property string message
    property bool failed: false

    signal themeToggled()

    function reload() {
        const s = JSON.parse(page.app.settings());
        editor.text = s.toml || "";
        source.text = s.source === "saved" ? qsTr("Showing the saved configuration.") : qsTr("Showing the built-in defaults (no saved configuration).");
    }

    function show(res, ok) {
        page.failed = !!res.error;
        page.message = res.error ? res.error : ok;
    }

    onActiveChanged: if (active) reload()

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 24
        spacing: page.colors.spacing

        Label {
            text: qsTr("Settings")
            font.pixelSize: 24
            font.bold: true
            color: page.colors.text
        }

        RowLayout {
            Button {
                text: qsTr("Pause monitoring")
                onClicked: page.show(JSON.parse(page.app.pause(true)), qsTr("Metric sampling paused (events and crash detection continue)."))
            }
            Button {
                text: qsTr("Resume monitoring")
                onClicked: page.show(JSON.parse(page.app.pause(false)), qsTr("Monitoring resumed."))
            }
            Button {
                text: qsTr("Toggle light/dark theme")
                onClicked: page.themeToggled()
            }
        }

        C.Notice { Layout.fillWidth: true; colors: page.colors; critical: page.failed; text: page.message }

        Label {
            id: source
            color: page.colors.textMuted
            font.pixelSize: 12
        }

        ScrollView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            TextArea {
                id: editor
                font.family: "Consolas"
                font.pixelSize: 13
                color: page.colors.text
                wrapMode: TextEdit.NoWrap
                background: Rectangle { color: page.colors.surface; border.color: page.colors.border; radius: page.colors.radius }
            }
        }

        RowLayout {
            Button {
                text: qsTr("Apply")
                onClicked: page.show(JSON.parse(page.app.apply(editor.text)), qsTr("Saved. The service uses it after its next restart."))
            }
            Button {
                text: qsTr("Reload")
                onClicked: page.reload()
            }
            Label {
                Layout.fillWidth: true
                wrapMode: Text.WordWrap
                color: page.colors.textMuted
                font.pixelSize: 12
                text: qsTr("Pause, apply and re-analysis need the dashboard to run as administrator. Startup is controlled by the Windows service (scripts\\install-service.ps1).")
            }
        }
    }
}
