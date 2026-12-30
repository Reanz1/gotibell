//! Hands what `main` prepared to the `Backend`, which the QML engine creates.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use gotibell_core::{Notifier, Paths, SecretStore};

pub struct Startup {
    pub paths: Paths,
    pub secrets: Arc<dyn SecretStore>,
    pub notifier: Arc<dyn Notifier>,
    /// Activation tokens of later launches that ask for the window.
    pub show_requests: Receiver<Option<String>>,
    pub show_window: bool,
}

static STARTUP: Mutex<Option<Startup>> = Mutex::new(None);

pub fn set(startup: Startup) {
    *STARTUP.lock().unwrap() = Some(startup);
}

/// Panics when called twice; the QML engine creates one `Backend` only.
pub fn take() -> Startup {
    STARTUP.lock().unwrap().take().expect("startup data is set once")
}

/// Where to find the tray icons when the app runs from the source tree.
/// Installed builds find them in the icon theme.
pub fn icon_path() -> Option<PathBuf> {
    let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons"));
    (cfg!(debug_assertions) && path.is_dir()).then_some(path)
}
