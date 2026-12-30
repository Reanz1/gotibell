import QtQuick
import org.kde.kirigami as Kirigami
import io.github.reanz1.gotibell

// Shows actions that failed, such as a message that could not be deleted.
Kirigami.InlineMessage {
    id: root

    type: Kirigami.MessageType.Error
    showCloseButton: true

    Connections {
        target: Backend
        function onActionFailed(message) {
            root.text = Backend.toInlineText(message);
            root.visible = true;
        }
    }
}
