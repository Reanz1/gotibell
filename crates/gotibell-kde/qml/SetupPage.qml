import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import io.github.reanz1.gotibell

Item {
    id: root

    readonly property bool plainHttp: urlField.text.trim().toLowerCase().startsWith("http://")
    readonly property bool ready: urlField.text.trim() !== "" && tokenField.text.trim() !== "" && !Backend.signingIn

    function submit() {
        if (ready) {
            Backend.signIn(urlField.text.trim(), tokenField.text.trim(), selfSignedBox.checked, autostartBox.checked);
        }
    }

    Component.onCompleted: urlField.forceActiveFocus()

    ColumnLayout {
        anchors.centerIn: parent
        width: Math.min(parent.width - Kirigami.Units.gridUnit * 3, Kirigami.Units.gridUnit * 22)
        spacing: Kirigami.Units.largeSpacing

        Kirigami.Icon {
            Layout.alignment: Qt.AlignHCenter
            implicitWidth: Kirigami.Units.iconSizes.huge
            implicitHeight: Kirigami.Units.iconSizes.huge
            source: "io.github.reanz1.gotibell"
            fallback: "notifications"
        }
        Kirigami.Heading {
            Layout.fillWidth: true
            horizontalAlignment: Text.AlignHCenter
            text: qsTr("Connect to Gotify")
        }

        QQC2.Label { text: qsTr("Server address") }
        QQC2.TextField {
            id: urlField
            Layout.fillWidth: true
            text: Backend.serverUrl
            placeholderText: "https://gotify.example.com"
            inputMethodHints: Qt.ImhUrlCharactersOnly
            enabled: !Backend.signingIn
            Accessible.name: qsTr("Server address")
            onAccepted: tokenField.forceActiveFocus()
        }
        QQC2.Label {
            Layout.fillWidth: true
            visible: root.plainHttp
            text: qsTr("This address is not encrypted. Others on the network can read the token and your messages.")
            color: Kirigami.Theme.neutralTextColor
            wrapMode: Text.Wrap
        }

        QQC2.Label { text: qsTr("Client token") }
        Kirigami.PasswordField {
            id: tokenField
            Layout.fillWidth: true
            placeholderText: ""
            enabled: !Backend.signingIn
            Accessible.name: qsTr("Client token")
            onAccepted: root.submit()
        }
        QQC2.Label {
            Layout.fillWidth: true
            text: qsTr("In the Gotify web page, open Clients, create one, and copy its token. App tokens do not work here.")
            font: Kirigami.Theme.smallFont
            opacity: 0.75
            wrapMode: Text.Wrap
        }

        QQC2.CheckBox {
            id: selfSignedBox
            visible: !root.plainHttp
            text: qsTr("Accept a self-signed certificate")
            // Another server needs a new choice.
            checked: Backend.certificate !== "" && urlField.text.trim() === Backend.serverUrl
        }
        QQC2.Label {
            Layout.fillWidth: true
            visible: selfSignedBox.visible && selfSignedBox.checked
            text: qsTr("Only for your own server, on a network you trust. Gotibell remembers its certificate now and refuses any other one later.")
            font: Kirigami.Theme.smallFont
            opacity: 0.75
            wrapMode: Text.Wrap
        }

        QQC2.CheckBox {
            id: autostartBox
            text: qsTr("Start at login")
            checked: Backend.autostart
        }

        ErrorBar { Layout.fillWidth: true }

        Kirigami.InlineMessage {
            Layout.fillWidth: true
            visible: Backend.signInError !== ""
            type: Kirigami.MessageType.Error
            text: Backend.toInlineText(Backend.signInError)
            // The server is known but the keyring did not give the token,
            // for example because it was still locked.
            actions: Kirigami.Action {
                visible: Backend.serverUrl !== ""
                icon.name: "view-refresh"
                text: qsTr("Try again")
                onTriggered: Backend.refresh()
            }
        }

        QQC2.Button {
            Layout.alignment: Qt.AlignRight
            text: Backend.signingIn ? qsTr("Connecting…") : qsTr("Connect")
            icon.name: "network-connect"
            enabled: root.ready
            onClicked: root.submit()
        }
    }
}
