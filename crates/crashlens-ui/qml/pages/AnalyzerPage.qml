import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import "../components" as C
import "../themes" as T

// Analysis of one incident: most likely cause, alternatives, evidence for,
// against and missing, the event timeline and next steps.
ScrollView {
    id: page

    property T.Theme colors
    property var app
    property bool active: false
    property int incidentId: 0
    property var r: ({})
    property string message

    function reload() {
        if (page.incidentId <= 0) {
            page.r = {};
            return;
        }
        page.r = JSON.parse(page.app.incident(page.incidentId));
    }

    function polarityColor(p) {
        return p === "supporting" ? page.colors.critical : p === "contradicting" ? page.colors.accent : page.colors.warning;
    }

    onIncidentIdChanged: reload()
    onActiveChanged: if (active) reload()
    contentWidth: availableWidth

    FileDialog {
        id: saveDialog
        fileMode: FileDialog.SaveFile
        nameFilters: [qsTr("HTML report (*.html)"), qsTr("JSON report (*.json)"), qsTr("Text report (*.txt)")]
        onAccepted: {
            const url = selectedFile.toString();
            const fmt = url.endsWith(".json") ? "json" : url.endsWith(".txt") ? "text" : "html";
            const res = JSON.parse(page.app.report(page.incidentId, fmt, url));
            page.message = res.error ? res.error : qsTr("Report written to %1 (names, profile paths, MAC addresses and GUIDs redacted)").arg(res.path);
        }
    }

    ColumnLayout {
        width: page.availableWidth
        spacing: page.colors.spacing

        RowLayout {
            Layout.margins: 24
            Layout.bottomMargin: 0
            Label {
                text: page.incidentId > 0 ? qsTr("Crash Analyzer: incident #%1").arg(page.incidentId) : qsTr("Crash Analyzer")
                font.pixelSize: 24
                font.bold: true
                color: page.colors.text
            }
            Item { Layout.fillWidth: true }
            Button {
                visible: page.incidentId > 0 && !page.r.error
                text: qsTr("Export report…")
                onClicked: saveDialog.open()
            }
            Button {
                visible: page.incidentId > 0 && !page.r.error
                text: qsTr("Re-analyze in service")
                onClicked: {
                    const res = JSON.parse(page.app.analyze(page.incidentId));
                    page.message = res.error ? res.error : qsTr("Analysis requested; the stored result updates shortly.");
                }
            }
        }

        C.Notice {
            Layout.leftMargin: 24
            Layout.rightMargin: 24
            Layout.fillWidth: true
            colors: page.colors
            text: page.incidentId <= 0 ? qsTr("Choose an incident on the Crash History page.") : page.message
        }
        C.Notice {
            Layout.leftMargin: 24
            Layout.fillWidth: true
            colors: page.colors
            critical: true
            text: page.r.error || ""
        }

        ColumnLayout {
            visible: !!page.r.incident
            Layout.leftMargin: 24
            Layout.rightMargin: 24
            Layout.bottomMargin: 24
            Layout.fillWidth: true
            spacing: page.colors.spacing

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("INCIDENT")
                Label {
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    color: page.colors.text
                    text: page.r.incident ? qsTr("%1 at %2").arg(page.r.incident.classification).arg(page.r.incident.occurred_utc)
                                          + (page.r.incident.occurred_earliest_utc ? qsTr("\nWindow: %1 to %2").arg(page.r.incident.occurred_earliest_utc).arg(page.r.incident.occurred_latest_utc) : "")
                                          + (page.r.incident.bugcheck ? qsTr("\nBug check: %1").arg(page.r.incident.bugcheck) : "")
                                          : ""
                }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("MOST LIKELY CAUSE")
                Label {
                    text: page.r.analysis ? page.r.analysis.primary.label : ""
                    font.pixelSize: 20
                    color: page.colors.text
                }
                Label {
                    text: page.r.analysis ? qsTr("Confidence: %1 (score %2, %3 independent rule(s)); ruleset %4")
                                               .arg(page.r.analysis.primary.confidence)
                                               .arg(Number(page.r.analysis.primary.net_score).toFixed(1))
                                               .arg(page.r.analysis.primary.independent_rules)
                                               .arg(page.r.analysis.ruleset_version) : ""
                    color: page.colors.textMuted
                }
                Label {
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    color: page.colors.textMuted
                    font.pixelSize: 12
                    text: qsTr("This is an evidence-based estimate, not proof. Low confidence or \"inconclusive\" means the data does not single out one cause.")
                }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("ALTERNATIVES")
                Repeater {
                    model: page.r.analysis ? page.r.analysis.alternatives : []
                    delegate: Label {
                        required property var modelData
                        text: modelData.label + "  (" + modelData.confidence + ", " + Number(modelData.net_score).toFixed(1) + ")"
                        color: page.colors.text
                    }
                }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("EVIDENCE (FOR / AGAINST / MISSING)")
                Repeater {
                    model: page.r.evidence || []
                    delegate: RowLayout {
                        required property var modelData
                        Layout.fillWidth: true
                        Label {
                            text: modelData.polarity
                            color: page.polarityColor(modelData.polarity)
                            Layout.preferredWidth: 100
                        }
                        Label { text: modelData.rule; color: page.colors.textMuted; Layout.preferredWidth: 130 }
                        Label { text: modelData.description; color: page.colors.text; Layout.fillWidth: true; wrapMode: Text.WordWrap }
                    }
                }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("RECOMMENDED NEXT STEPS")
                Repeater {
                    model: page.r.analysis ? page.r.analysis.recommendations : []
                    delegate: Label {
                        required property var modelData
                        Layout.fillWidth: true
                        wrapMode: Text.WordWrap
                        text: "• " + modelData
                        color: page.colors.text
                    }
                }
            }

            C.Card {
                Layout.fillWidth: true
                colors: page.colors
                title: qsTr("TIMELINE (30 MIN BEFORE TO 10 MIN AFTER)")
                Label {
                    visible: !page.r.timeline || page.r.timeline.length === 0
                    text: qsTr("No watched events in this window.")
                    color: page.colors.textMuted
                }
                Repeater {
                    model: page.r.timeline || []
                    delegate: Label {
                        required property var modelData
                        Layout.fillWidth: true
                        elide: Text.ElideRight
                        text: modelData.time_utc + "   " + modelData.channel + " / " + modelData.provider + " / " + modelData.event_id
                        color: page.colors.text
                        font.pixelSize: 12
                    }
                }
            }
        }
    }
}
