import QtQml
import io.github.reanz1.gotibell

// Owns the windows. Each one is created on demand and destroyed when closed,
// so an idle tray icon keeps no window in memory. They are created without a
// parent because Qt does not show a window whose parent item is in no window.
QtObject {
    id: root

    property var popup: null
    property var list: null
    property var settings: null

    // Closing on focus loss and the tray click that caused it arrive as two
    // events. Without this the click would reopen the popup it just closed.
    property double popupClosedAt: 0

    readonly property Component popupComponent: Component {
        PopupWindow {
            onDismissed: root.closePopup()
            onOpenWindowRequested: root.showList()
            onSettingsRequested: root.showSettings()
        }
    }

    readonly property Component listComponent: Component {
        ListWindow {
            onDismissed: {
                root.list = null;
                destroy();
            }
            onSettingsRequested: root.showSettings()
        }
    }

    readonly property Component settingsComponent: Component {
        SettingsWindow {
            onDismissed: root.closeSettings()
            onSignedOut: {
                root.closeSettings();
                root.showList();
            }
        }
    }

    readonly property Connections backend: Connections {
        target: Backend
        function onTogglePopupRequested(x, y) { root.togglePopup(x, y); }
        function onShowListRequested() { root.showList(); }
        function onShowSettingsRequested() { root.showSettings(); }
    }

    function raise(window) {
        window.show();
        window.raise();
        window.requestActivate();
    }

    function closePopup() {
        if (popup) {
            const window = popup;
            popup = null;
            popupClosedAt = Date.now();
            window.destroy();
        }
    }

    function closeSettings() {
        if (settings) {
            const window = settings;
            settings = null;
            window.destroy();
        }
    }

    function togglePopup(x, y) {
        if (Backend.connState === "signedOut") {
            showList();
        } else if (popup) {
            closePopup();
        } else if (Date.now() - popupClosedAt > 300) {
            popup = popupComponent.createObject(null, { "clickX": x, "clickY": y });
        }
    }

    function showList() {
        closePopup();
        if (!list) {
            list = listComponent.createObject(null);
        }
        raise(list);
    }

    function showSettings() {
        closePopup();
        if (Backend.connState === "signedOut") {
            showList();
            return;
        }
        if (!settings) {
            settings = settingsComponent.createObject(null);
        }
        raise(settings);
    }
}
