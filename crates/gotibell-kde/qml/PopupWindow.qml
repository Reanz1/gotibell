import QtQuick
import org.kde.kirigami as Kirigami
import org.kde.layershell as LayerShell

Window {
    id: root

    property int clickX: 0
    property int clickY: 0

    signal dismissed
    signal openWindowRequested
    signal settingsRequested

    // The tray reports where it was clicked. Use the nearest screen corner,
    // or bottom right when the position is unknown.
    readonly property bool clickKnown: clickX > 0 || clickY > 0
    readonly property bool atLeft: clickKnown && clickX - Screen.virtualX < Screen.width / 2
    readonly property bool atTop: clickKnown && clickY - Screen.virtualY < Screen.height / 2

    property bool wasActive: false

    width: Kirigami.Units.gridUnit * 24
    height: Math.min(Kirigami.Units.gridUnit * 34, Screen.height * 0.8)
    color: "transparent"
    flags: Qt.FramelessWindowHint
    title: "Gotibell"
    visible: true

    LayerShell.Window.scope: "gotibell-popup"
    LayerShell.Window.layer: LayerShell.Window.LayerTop
    LayerShell.Window.keyboardInteractivity: LayerShell.Window.KeyboardInteractivityOnDemand
    LayerShell.Window.anchors: (atTop ? LayerShell.Window.AnchorTop : LayerShell.Window.AnchorBottom)
        | (atLeft ? LayerShell.Window.AnchorLeft : LayerShell.Window.AnchorRight)

    onActiveChanged: {
        if (active) {
            wasActive = true;
        } else if (wasActive) {
            root.dismissed();
        }
    }

    Kirigami.ShadowedRectangle {
        anchors.fill: parent
        anchors.margins: Kirigami.Units.largeSpacing
        Kirigami.Theme.colorSet: Kirigami.Theme.Window
        Kirigami.Theme.inherit: false
        color: Kirigami.Theme.backgroundColor
        radius: Kirigami.Units.cornerRadius
        border.width: 1
        border.color: Kirigami.ColorUtils.linearInterpolation(Kirigami.Theme.backgroundColor, Kirigami.Theme.textColor, Kirigami.Theme.frameContrast)
        shadow.size: Kirigami.Units.largeSpacing
        shadow.yOffset: 2
        shadow.color: Qt.rgba(0, 0, 0, 0.3)

        MessageList {
            anchors.fill: parent
            anchors.margins: 1
            inPopup: true
            focus: true
            onCloseRequested: root.dismissed()
            onOpenWindowRequested: root.openWindowRequested()
            onSettingsRequested: root.settingsRequested()
        }
    }
}
