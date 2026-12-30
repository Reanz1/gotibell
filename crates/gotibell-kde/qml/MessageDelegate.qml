import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import io.github.reanz1.gotibell

QQC2.ItemDelegate {
    id: root

    required property int index
    required property var messageId
    required property string messageTitle
    required property string html
    required property string plain
    required property var images
    required property string clickUrl
    required property string appName
    required property string iconUrl
    required property string date
    required property int priority
    required property bool unread

    signal linkOpened

    readonly property bool urgent: priority >= 8
    readonly property bool showActions: hovered || activeFocus || actions.hasFocus
    readonly property real collapsedHeight: metrics.lineSpacing * 8
    property bool expanded: false

    function open(url) {
        Qt.openUrlExternally(url);
        root.linkOpened();
    }

    function shortDate(value) {
        // Gotify sends nanoseconds, which the JavaScript date parser rejects.
        const when = new Date(value.replace(/(\.\d{3})\d+/, "$1"));
        if (isNaN(when)) {
            return "";
        }
        const days = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(when).setHours(0, 0, 0, 0)) / 86400000);
        const time = when.toLocaleTimeString(Qt.locale(), Locale.ShortFormat);
        if (days <= 0) {
            return time;
        }
        return days === 1 ? qsTr("Yesterday %1").arg(time) : when.toLocaleDateString(Qt.locale(), Locale.ShortFormat);
    }

    hoverEnabled: true
    highlighted: false
    down: false
    padding: Kirigami.Units.largeSpacing
    topPadding: Kirigami.Units.largeSpacing
    bottomPadding: Kirigami.Units.largeSpacing
    topInset: 0
    bottomInset: 0
    leftInset: 0
    rightInset: 0
    Accessible.name: messageTitle + ". " + plain
    Keys.onDeletePressed: Backend.deleteMessage(messageId)
    onClicked: if (clickUrl) root.open(clickUrl)

    background: Rectangle {
        color: root.hovered || root.activeFocus
            ? Qt.alpha(Kirigami.Theme.hoverColor, 0.1) : "transparent"

        Rectangle {
            anchors { left: parent.left; top: parent.top; bottom: parent.bottom }
            width: 3
            visible: root.urgent || root.unread
            color: root.urgent ? Kirigami.Theme.negativeTextColor : Kirigami.Theme.focusColor
        }

        Kirigami.Separator {
            anchors { left: parent.left; right: parent.right; bottom: parent.bottom }
            opacity: 0.5
        }
    }

    contentItem: RowLayout {
        spacing: Kirigami.Units.largeSpacing

        Item {
            Layout.alignment: Qt.AlignTop
            implicitWidth: Kirigami.Units.iconSizes.medium
            implicitHeight: Kirigami.Units.iconSizes.medium

            Image {
                id: appIcon
                anchors.fill: parent
                source: root.iconUrl
                sourceSize: Qt.size(width * Screen.devicePixelRatio, height * Screen.devicePixelRatio)
                fillMode: Image.PreserveAspectFit
                asynchronous: true
            }
            Kirigami.Icon {
                anchors.fill: parent
                visible: appIcon.status !== Image.Ready
                source: "io.github.reanz1.gotibell"
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing

            RowLayout {
                Layout.fillWidth: true
                spacing: Kirigami.Units.smallSpacing

                QQC2.Label {
                    Layout.fillWidth: true
                    text: root.appName
                    textFormat: Text.PlainText
                    font: Kirigami.Theme.smallFont
                    opacity: 0.75
                    elide: Text.ElideRight
                }

                // Same height with and without the buttons, so rows do not jump on hover.
                Item {
                    implicitWidth: root.showActions ? actions.implicitWidth : timeLabel.implicitWidth
                    implicitHeight: Kirigami.Units.iconSizes.smallMedium

                    QQC2.Label {
                        id: timeLabel
                        anchors { right: parent.right; verticalCenter: parent.verticalCenter }
                        visible: !root.showActions
                        text: root.shortDate(root.date)
                        font: Kirigami.Theme.smallFont
                        opacity: 0.75
                    }

                    Row {
                        id: actions
                        readonly property bool hasFocus: openButton.activeFocus || copyButton.activeFocus || deleteButton.activeFocus
                        anchors { right: parent.right; verticalCenter: parent.verticalCenter }
                        opacity: root.showActions ? 1 : 0

                        ActionButton {
                            id: openButton
                            visible: root.clickUrl !== ""
                            icon.name: "internet-services"
                            text: qsTr("Open link")
                            onClicked: root.open(root.clickUrl)
                        }
                        ActionButton {
                            id: copyButton
                            icon.name: "edit-copy"
                            text: qsTr("Copy text")
                            onClicked: {
                                clipboard.text = root.plain;
                                clipboard.selectAll();
                                clipboard.copy();
                                clipboard.clear();
                            }
                        }
                        ActionButton {
                            id: deleteButton
                            icon.name: "edit-delete"
                            text: qsTr("Delete")
                            onClicked: Backend.deleteMessage(root.messageId)
                        }
                    }

                    // The buttons still take input while they are transparent. The
                    // first tap on a touch screen only shows them.
                    MouseArea {
                        anchors.fill: actions
                        enabled: !root.showActions
                        onClicked: root.forceActiveFocus()
                    }
                }
            }

            QQC2.Label {
                Layout.fillWidth: true
                visible: text !== "" && text !== root.appName
                text: root.messageTitle
                textFormat: Text.PlainText
                font.bold: true
                wrapMode: Text.Wrap
                maximumLineCount: 3
                elide: Text.ElideRight
            }

            Item {
                Layout.fillWidth: true
                visible: root.html !== ""
                implicitHeight: root.expanded ? body.implicitHeight : Math.min(body.implicitHeight, root.collapsedHeight)
                clip: true

                QQC2.Label {
                    id: body
                    // The row starts at width 0. Laying out a long word there, one
                    // letter per line, blocks the app for seconds.
                    width: Math.max(parent.width, Kirigami.Units.gridUnit * 12)
                    text: root.html
                    textFormat: Text.RichText
                    wrapMode: Text.Wrap
                    onLinkActivated: link => root.open(link)

                    HoverHandler {
                        cursorShape: body.hoveredLink ? Qt.PointingHandCursor : Qt.ArrowCursor
                    }
                }
            }

            Kirigami.LinkButton {
                visible: body.implicitHeight > root.collapsedHeight
                text: root.expanded ? qsTr("Show less") : qsTr("Show more")
                onClicked: root.expanded = !root.expanded
            }

            Repeater {
                model: root.images

                Image {
                    required property string modelData
                    // Natural size, unless the row is too narrow or the image too high.
                    Layout.fillWidth: true
                    Layout.maximumWidth: implicitWidth * Math.min(1, Kirigami.Units.gridUnit * 12 / Math.max(1, implicitHeight))
                    Layout.preferredHeight: width * implicitHeight / Math.max(1, implicitWidth)
                    visible: status === Image.Ready
                    source: modelData
                    // The size it is decoded to. Without both sides, or with another
                    // fill mode, a tiny file could be scaled up to gigabytes.
                    sourceSize: Qt.size(1024, 1024)
                    asynchronous: true
                }
            }
        }
    }

    FontMetrics {
        id: metrics
        font: body.font
    }

    TextEdit {
        id: clipboard
        visible: false
        textFormat: TextEdit.PlainText
    }

    component ActionButton: QQC2.ToolButton {
        display: QQC2.AbstractButton.IconOnly
        icon.width: Kirigami.Units.iconSizes.small
        icon.height: Kirigami.Units.iconSizes.small
        implicitWidth: Kirigami.Units.iconSizes.medium
        implicitHeight: Kirigami.Units.iconSizes.medium
        QQC2.ToolTip.text: text
        QQC2.ToolTip.visible: hovered || visualFocus
        QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
    }
}
