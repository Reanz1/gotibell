#pragma once

#include "rust/cxx.h"

namespace gotibell {

// Runs the Qt event loop and returns its exit code, or 1 when the QML does not load.
int run(rust::Str appId, rust::Str version, rust::Str mainQml);

// Ends the event loop. Call it on the Qt thread.
void quit();

// Lets the next window that asks for focus get it, on behalf of the notification
// the user clicked. An empty token does nothing.
void setActivationToken(rust::Str token);

// Lets images load from the server at url although the system does not trust its
// certificate, if it is the one with this SHA-256 fingerprint (hex). An empty
// fingerprint ends that.
void trustCertificate(rust::Str url, rust::Str fingerprint);

// Opens the URL in the default application.
void openUrl(rust::Str url, rust::Str activationToken);

}
