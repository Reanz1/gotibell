#include "app.h"

#include <QtCore/QCryptographicHash>
#include <QtCore/QMutex>
#include <QtCore/QTimer>
#include <QtCore/QUrl>
#include <QtGui/QDesktopServices>
#include <QtGui/QIcon>
#include <QtNetwork/QNetworkAccessManager>
#include <QtNetwork/QNetworkReply>
#include <QtNetwork/QNetworkRequest>
#include <QtNetwork/QSslCertificate>
#include <QtNetwork/QSslConfiguration>
#include <QtNetwork/QSslError>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/QQmlNetworkAccessManagerFactory>
#include <QtQuickControls2/QQuickStyle>
#include <QtWidgets/QApplication>

namespace {

QString toQString(rust::Str text)
{
    return QString::fromUtf8(text.data(), static_cast<qsizetype>(text.size()));
}

// The self-signed certificate the user accepted. QML loads images on a thread of
// its own, hence the lock.
struct TrustedCertificate {
    QMutex mutex;
    QUrl server;
    QByteArray sha256;

    bool covers(const QNetworkReply &reply)
    {
        const QUrl url = reply.url();
        const QByteArray shown =
            reply.sslConfiguration().peerCertificate().digest(QCryptographicHash::Sha256);
        const QMutexLocker lock(&mutex);
        return !sha256.isEmpty() && shown == sha256 && url.scheme() == QLatin1String("https")
            && url.host() == server.host() && url.port(443) == server.port(443);
    }
} trusted;

// QML loads the images in messages itself and holds each download in memory.
// Anyone who may send a message picks the address, so limit size and time.
class ImageNetwork : public QNetworkAccessManager
{
public:
    using QNetworkAccessManager::QNetworkAccessManager;

protected:
    QNetworkReply *createRequest(Operation operation, const QNetworkRequest &original, QIODevice *data) override
    {
        constexpr qint64 maxBytes = 10 * 1024 * 1024;
        constexpr int timeoutMs = 20 * 1000;

        QNetworkReply *reply = QNetworkAccessManager::createRequest(operation, original, data);
        // Not setTransferTimeout, which a server can hold off with a slow trickle.
        QTimer::singleShot(timeoutMs, reply, &QNetworkReply::abort);
        connect(reply, &QNetworkReply::sslErrors, reply, [reply](const QList<QSslError> &errors) {
            if (trusted.covers(*reply)) {
                reply->ignoreSslErrors(errors);
            }
        });
        // The hard limit. QML reads only finished replies, so a larger download
        // stalls here until it times out. The signal below just ends it sooner.
        reply->setReadBufferSize(maxBytes);
        connect(reply, &QNetworkReply::downloadProgress, reply, [reply](qint64 received, qint64 total) {
            if (received > maxBytes || total > maxBytes) {
                reply->abort();
            }
        });
        return reply;
    }
};

class ImageNetworkFactory : public QQmlNetworkAccessManagerFactory
{
public:
    QNetworkAccessManager *create(QObject *parent) override
    {
        return new ImageNetwork(parent);
    }
};

}

namespace gotibell {

int run(rust::Str appId, rust::Str version, rust::Str mainQml)
{
    // The KDE style draws through QStyle, so it needs QApplication and not
    // QGuiApplication, which is all that cxx-qt-lib offers.
    static int argc = 1;
    static char name[] = "gotibell-kde";
    static char *argv[] = {name, nullptr};
    QApplication app(argc, argv);

    QApplication::setApplicationName(QStringLiteral("gotibell"));
    QApplication::setApplicationDisplayName(QStringLiteral("Gotibell"));
    QApplication::setApplicationVersion(toQString(version));
    QApplication::setDesktopFileName(toQString(appId));
    QApplication::setWindowIcon(QIcon::fromTheme(toQString(appId)));
    QApplication::setQuitOnLastWindowClosed(false);

    if (qEnvironmentVariableIsEmpty("QT_QUICK_CONTROLS_STYLE")) {
        QQuickStyle::setStyle(QStringLiteral("org.kde.desktop"));
        QQuickStyle::setFallbackStyle(QStringLiteral("Fusion"));
    }

    ImageNetworkFactory network; // must outlive the engine
    QQmlApplicationEngine engine;
    engine.setNetworkAccessManagerFactory(&network);
    engine.load(QUrl(toQString(mainQml)));
    if (engine.rootObjects().isEmpty()) {
        return 1;
    }
    return QApplication::exec();
}

void quit()
{
    QCoreApplication::quit();
}

void setActivationToken(rust::Str token)
{
    // Qt's Wayland plugin reads and clears this variable when a window is activated.
    if (!token.empty()) {
        qputenv("XDG_ACTIVATION_TOKEN", QByteArray(token.data(), static_cast<qsizetype>(token.size())));
    }
}

void trustCertificate(rust::Str url, rust::Str fingerprint)
{
    const QMutexLocker lock(&trusted.mutex);
    trusted.server = QUrl(toQString(url));
    trusted.sha256 = QByteArray::fromHex(QByteArray(fingerprint.data(), static_cast<qsizetype>(fingerprint.size())));
}

void openUrl(rust::Str url, rust::Str activationToken)
{
    setActivationToken(activationToken);
    QDesktopServices::openUrl(QUrl(toQString(url)));
}

}
