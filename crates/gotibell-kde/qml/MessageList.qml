import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import io.github.reanz1.gotibell

FocusScope {
    id: root

    property bool inPopup: false

    signal closeRequested
    signal openWindowRequested
    signal settingsRequested

    Component.onCompleted: {
        Backend.refresh();
        Backend.markAllRead();
    }
    Component.onDestruction: Backend.clearNewMarks()

    Keys.onEscapePressed: {
        if (confirmBar.visible) {
            confirmBar.visible = false;
        } else {
            root.closeRequested();
        }
    }

    // Messages that arrive while the list is in front of the user are read.
    Connections {
        target: Backend
        function onUnreadChanged() {
            if (Backend.unread > 0 && root.Window.window?.active) {
                Backend.markAllRead();
            }
        }
    }

    Connections {
        target: root.Window.window
        function onActiveChanged() {
            if (root.Window.window.active) {
                Backend.markAllRead();
            } else {
                Backend.clearNewMarks();
            }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        RowLayout {
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.smallSpacing
            Layout.leftMargin: Kirigami.Units.largeSpacing
            spacing: Kirigami.Units.smallSpacing

            Kirigami.Heading {
                Layout.fillWidth: true
                level: 3
                text: qsTr("Notifications")
                elide: Text.ElideRight
            }

            HeaderButton {
                icon.name: Backend.paused ? "notifications-disabled" : "notifications"
                text: Backend.paused ? qsTr("Resume notifications") : qsTr("Pause notifications")
                checkable: true
                checked: Backend.paused
                onClicked: Backend.setPaused(!Backend.paused)
            }
            HeaderButton {
                icon.name: "edit-clear-history"
                text: qsTr("Clear all")
                enabled: view.count > 0
                onClicked: confirmBar.visible = true
            }
            HeaderButton {
                visible: root.inPopup
                icon.name: "window-new"
                text: qsTr("Open in window")
                onClicked: root.openWindowRequested()
            }
            HeaderButton {
                icon.name: "configure"
                text: qsTr("Settings")
                onClicked: root.settingsRequested()
            }
        }

        Kirigami.Separator { Layout.fillWidth: true }

        Kirigami.InlineMessage {
            Layout.fillWidth: true
            Layout.margins: visible ? Kirigami.Units.smallSpacing : 0
            visible: Backend.connState === "offline" || Backend.connState === "authFailed"
            type: Backend.connState === "authFailed" ? Kirigami.MessageType.Error : Kirigami.MessageType.Warning
            text: Backend.connState === "authFailed"
                ? qsTr("The server rejected the token. Sign out in Settings and paste a new one.")
                : qsTr("Not connected. Retrying. %1").arg(Backend.toInlineText(Backend.connDetail))
        }

        ErrorBar {
            Layout.fillWidth: true
            Layout.margins: visible ? Kirigami.Units.smallSpacing : 0
        }

        Kirigami.InlineMessage {
            id: confirmBar
            Layout.fillWidth: true
            Layout.margins: visible ? Kirigami.Units.smallSpacing : 0
            type: Kirigami.MessageType.Warning
            text: qsTr("Delete all messages from the server? They also disappear from your other devices.")
            actions: [
                Kirigami.Action {
                    icon.name: "edit-delete"
                    text: qsTr("Delete all")
                    onTriggered: {
                        confirmBar.visible = false;
                        Backend.clearAll();
                    }
                },
                Kirigami.Action {
                    text: qsTr("Cancel")
                    onTriggered: confirmBar.visible = false
                }
            ]
        }

        QQC2.ScrollView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Kirigami.Theme.colorSet: Kirigami.Theme.View
            Kirigami.Theme.inherit: false
            background: Rectangle { color: Kirigami.Theme.backgroundColor }

            ListView {
                id: view
                clip: true
                focus: true
                model: Backend
                reuseItems: false
                keyNavigationEnabled: true
                currentIndex: -1

                delegate: MessageDelegate {
                    width: ListView.view.width
                    onLinkOpened: if (root.inPopup) root.closeRequested()
                }

                onAtYEndChanged: if (atYEnd && count > 0 && Backend.hasMore) Backend.loadMore()

                Kirigami.PlaceholderMessage {
                    anchors.centerIn: parent
                    width: parent.width - Kirigami.Units.gridUnit * 4
                    visible: view.count === 0
                    icon.name: Backend.connState === "connecting" ? "" : "io.github.reanz1.gotibell"
                    text: Backend.connState === "connecting" ? qsTr("Connecting…") : qsTr("No notifications")
                    explanation: Backend.connState === "connecting" ? "" : qsTr("New messages from your Gotify server appear here.")
                }
            }
        }
    }

    component HeaderButton: QQC2.ToolButton {
        display: QQC2.AbstractButton.IconOnly
        QQC2.ToolTip.text: text
        QQC2.ToolTip.visible: hovered || visualFocus
        QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
    }
}
