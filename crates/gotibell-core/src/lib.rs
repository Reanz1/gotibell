//! Toolkit-independent core of Gotibell, an unofficial Gotify client.
//!
//! The UI creates an engine with [`spawn`], sends it [`Command`]s and reacts to
//! [`Event`]s. See `docs/design.md`.

pub mod api;
pub mod autostart;
pub mod config;
pub mod engine;
pub mod instance;
pub mod model;
pub mod notify;
pub mod render;
pub mod secrets;
pub mod tls;
pub mod tray;

/// The single definition of the application ID.
pub const APP_ID: &str = "io.github.reanz1.gotibell";

/// How long a desktop portal may take. The user may have to answer a dialog.
pub(crate) const PORTAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Whether this process runs inside a Flatpak sandbox.
pub(crate) fn in_flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

pub use config::{MissedPolicy, Paths, Settings, State, TrayIcon};
pub use engine::{Command, ConnState, EngineHandle, Event, Timing, spawn, spawn_with_timing};
pub use model::{Application, Message, MessageView};
pub use notify::{DesktopNotifier, Notification, Notifier, NotifyAction, Urgency};
pub use secrets::{Keyring, SecretError, SecretStore};
