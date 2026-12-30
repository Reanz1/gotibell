import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import io.github.reanz1.gotibell

Kirigami.AbstractApplicationWindow {
    id: root

    signal dismissed
    signal signedOut

    title: qsTr("Gotibell Settings")
    width: Kirigami.Units.gridUnit * 28
    height: minimumHeight
    minimumWidth: Kirigami.Units.gridUnit * 20
    minimumHeight: form.implicitHeight + Kirigami.Units.gridUnit * 2
    visible: true

    onClosing: root.dismissed()

    Shortcut {
        sequences: [StandardKey.Cancel]
        onActivated: root.close()
    }

    Kirigami.FormLayout {
        id: form
        anchors { left: parent.left; right: parent.right; top: parent.top; margins: Kirigami.Units.gridUnit }

        QQC2.Label {
            Kirigami.FormData.label: qsTr("Server:")
            Layout.fillWidth: true
            text: Backend.serverUrl
            textFormat: Text.PlainText
            elide: Text.ElideMiddle
        }
        Kirigami.SelectableLabel {
            Kirigami.FormData.label: qsTr("Self-signed certificate:")
            Layout.fillWidth: true
            visible: Backend.certificate !== ""
            text: "SHA-256 " + Backend.certificate
            font: Kirigami.Theme.smallFont
            wrapMode: Text.WrapAnywhere
        }
        QQC2.Button {
            text: qsTr("Sign out")
            onClicked: {
                Backend.signOut();
                root.signedOut();
            }
        }

        Kirigami.Separator { Kirigami.FormData.isSection: true }

        QQC2.ButtonGroup { id: missedGroup }
        MissedOption {
            Kirigami.FormData.label: qsTr("Missed while offline:")
            value: "smart"
            text: qsTr("Show up to 5, then one summary")
        }
        MissedOption {
            value: "summary"
            text: qsTr("Always show one summary")
        }
        MissedOption {
            value: "none"
            text: qsTr("Do not notify, only list them")
        }

        Kirigami.Separator { Kirigami.FormData.isSection: true }

        QQC2.ButtonGroup { id: trayGroup }
        RowLayout {
            Kirigami.FormData.label: qsTr("Tray icon:")
            spacing: Kirigami.Units.smallSpacing
            TrayOption { value: "message"; text: qsTr("Message") }
            TrayOption { value: "envelope"; text: qsTr("Envelope") }
            TrayOption { value: "message-bell"; text: qsTr("Message with a bell") }
            TrayOption { value: "bell"; text: qsTr("Bell") }
            TrayOption { value: "desk-bell"; text: qsTr("Desk bell") }
            TrayOption { value: "letter"; text: qsTr("Letter G") }
        }
        QQC2.CheckBox {
            text: qsTr("Use the panel's colour")
            checked: Backend.trayPlain
            onToggled: Backend.setTrayPlain(checked)
        }

        Kirigami.Separator { Kirigami.FormData.isSection: true }

        QQC2.CheckBox {
            Kirigami.FormData.label: qsTr("Startup:")
            text: qsTr("Start at login")
            checked: Backend.autostart
            onToggled: Backend.setAutostart(checked)
        }

        ErrorBar { Layout.fillWidth: true }
    }

    component TrayOption: QQC2.ToolButton {
        required property string value
        QQC2.ButtonGroup.group: trayGroup
        QQC2.ToolTip.text: text
        QQC2.ToolTip.visible: hovered || visualFocus
        QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
        checkable: true
        checked: Backend.trayIcon === value
        display: QQC2.AbstractButton.IconOnly
        icon.name: "io.github.reanz1.gotibell-tray-" + value + (Backend.trayPlain ? "-plain" : "")
        icon.width: Kirigami.Units.iconSizes.smallMedium
        icon.height: Kirigami.Units.iconSizes.smallMedium
        onClicked: Backend.setTrayIcon(value)
    }

    component MissedOption: QQC2.RadioButton {
        required property string value
        QQC2.ButtonGroup.group: missedGroup
        checked: Backend.missedPolicy === value
        onToggled: if (checked) Backend.setMissedPolicy(value)
    }
}
