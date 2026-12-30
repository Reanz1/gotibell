//! Gotibell for KDE Plasma.

mod app;
mod backend;
mod startup;

use std::process::ExitCode;
use std::sync::{Arc, mpsc};

use gotibell_core::instance::{self, Instance};
use gotibell_core::{APP_ID, DesktopNotifier, Keyring, Paths, SecretStore};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAIN_QML: &str = "qrc:/qt/qml/io/github/reanz1/gotibell/qml/Main.qml";
const HELP: &str = "\
Gotibell shows messages from your Gotify server in the system tray.

Usage: gotibell-kde [OPTIONS]

Options:
      --background  Start in the tray without opening a window
  -h, --help        Show this help
  -V, --version     Show the version

If Gotibell is already running, its window is shown.

Exit codes: 0 success, 1 error, 2 wrong usage";

fn main() -> ExitCode {
    let mut background = false;
    for argument in std::env::args_os().skip(1) {
        match argument.to_str() {
            Some("--background") => background = true,
            Some("-h" | "--help") => {
                println!("{HELP}");
                return ExitCode::SUCCESS;
            }
            Some("-V" | "--version") => {
                println!("gotibell-kde {VERSION}");
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("gotibell-kde: unknown option {argument:?}\n\n{HELP}");
                return ExitCode::from(2);
            }
        }
    }

    match run(background) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("gotibell-kde: {message}");
            ExitCode::FAILURE
        }
    }
}

fn secret_store() -> Arc<dyn SecretStore> {
    #[cfg(debug_assertions)]
    if let Ok(token) = std::env::var("GOTIBELL_TEST_TOKEN") {
        return Arc::new(test_store::MemoryStore(Some(token).into()));
    }
    Arc::new(Keyring)
}

/// Lets debug builds run on test systems that have no keyring.
#[cfg(debug_assertions)]
mod test_store {
    use std::sync::Mutex;

    use gotibell_core::{SecretError, SecretStore};

    pub struct MemoryStore(pub Mutex<Option<String>>);

    impl SecretStore for MemoryStore {
        fn get(&self) -> Result<Option<String>, SecretError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn set(&self, token: &str) -> Result<(), SecretError> {
            *self.0.lock().unwrap() = Some(token.to_owned());
            Ok(())
        }
        fn delete(&self) -> Result<(), SecretError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }
}

fn run(background: bool) -> Result<ExitCode, String> {
    let paths = Paths::from_env().map_err(|error| error.to_string())?;

    // Requests that arrive before the UI exists wait in the channel.
    let (show, show_requests) = mpsc::channel();
    let _instance = match instance::acquire(move |token| {
        let _ = show.send(token);
    }) {
        Ok(Instance::Primary(guard)) => Some(guard),
        Ok(Instance::AlreadyRunning) => return Ok(ExitCode::SUCCESS),
        Err(error) => {
            // The app still works, only without the single-instance check.
            eprintln!("gotibell-kde: {error}");
            None
        }
    };

    startup::set(startup::Startup {
        paths,
        secrets: secret_store(),
        notifier: Arc::new(DesktopNotifier::new()),
        show_requests,
        show_window: !background,
    });

    match app::ffi::run(APP_ID, VERSION, MAIN_QML) {
        0 => Ok(ExitCode::SUCCESS),
        _ => Err("the user interface did not start".into()),
    }
}
