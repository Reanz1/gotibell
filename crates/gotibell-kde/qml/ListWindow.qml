import QtQuick
import org.kde.kirigami as Kirigami
import io.github.reanz1.gotibell

Kirigami.AbstractApplicationWindow {
    id: root

    signal dismissed
    signal settingsRequested

    title: "Gotibell"
    width: Kirigami.Units.gridUnit * 32
    height: Kirigami.Units.gridUnit * 38
    minimumWidth: Kirigami.Units.gridUnit * 20
    minimumHeight: Kirigami.Units.gridUnit * 20
    visible: true

    onClosing: root.dismissed()

    Loader {
        anchors.fill: parent
        focus: true
        sourceComponent: Backend.connState === "signedOut" ? setup : messages
    }

    Component {
        id: setup
        SetupPage {}
    }

    Component {
        id: messages
        MessageList {
            focus: true
            onCloseRequested: root.close()
            onSettingsRequested: root.settingsRequested()
        }
    }
}
