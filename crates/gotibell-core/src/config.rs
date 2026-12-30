//! Directories, persisted settings and local state.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Where the application keeps its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    config_dir: PathBuf,
    state_dir: PathBuf,
    autostart_dir: PathBuf,
}

const DIR_NAME: &str = "gotibell";

impl Paths {
    /// Explicit directories, used as given.
    pub fn new(
        config_dir: impl Into<PathBuf>,
        state_dir: impl Into<PathBuf>,
        autostart_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            config_dir: config_dir.into(),
            state_dir: state_dir.into(),
            autostart_dir: autostart_dir.into(),
        }
    }

    /// XDG directories with the standard fallbacks below `$HOME`.
    pub fn from_env() -> io::Result<Self> {
        Self::resolve(|name| std::env::var_os(name))
    }

    fn resolve(var: impl Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        // The XDG specification says relative paths must be ignored.
        let absolute = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let base = |xdg: &str, fallback: &str| {
            absolute(xdg)
                .or_else(|| absolute("HOME").map(|h| h.join(fallback)))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("neither {xdg} nor HOME is set to an absolute path"),
                    )
                })
        };
        let config = base("XDG_CONFIG_HOME", ".config")?;
        let state = base("XDG_STATE_HOME", ".local/state")?;
        Ok(Self::new(
            config.join(DIR_NAME),
            state.join(DIR_NAME),
            config.join("autostart"),
        ))
    }

    pub fn autostart_dir(&self) -> &Path {
        &self.autostart_dir
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn state_file(&self) -> PathBuf {
        self.state_dir.join("state.json")
    }
}

/// What to do with messages that arrived while offline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MissedPolicy {
    /// Up to five individually, otherwise one summary.
    #[default]
    Smart,
    Summary,
    None,
}

/// Shape of the tray icon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrayIcon {
    #[default]
    Message,
    Envelope,
    MessageBell,
    Bell,
    DeskBell,
    Letter,
}

impl TrayIcon {
    pub const ALL: [Self; 6] = [
        Self::Message,
        Self::Envelope,
        Self::MessageBell,
        Self::Bell,
        Self::DeskBell,
        Self::Letter,
    ];

    /// As in the settings file and in the names of the icon files.
    pub fn name(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Envelope => "envelope",
            Self::MessageBell => "message-bell",
            Self::Bell => "bell",
            Self::DeskBell => "desk-bell",
            Self::Letter => "letter",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|icon| icon.name() == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub server_url: String,
    /// SHA-256 fingerprint of the server's self-signed certificate, if the user
    /// accepted one.
    pub certificate: Option<String>,
    pub missed: MissedPolicy,
    pub autostart: bool,
    pub tray_icon: TrayIcon,
    /// Use the panel's text colour instead of the icon's own colours.
    pub tray_plain: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server_url: String::new(),
            certificate: None,
            missed: MissedPolicy::Smart,
            autostart: true,
            tray_icon: TrayIcon::Message,
            tray_plain: false,
        }
    }
}

impl Settings {
    /// Missing or unreadable files give the defaults.
    pub fn load(paths: &Paths) -> Self {
        read_json(&paths.settings_file())
    }

    pub fn save(&self, paths: &Paths) -> io::Result<()> {
        write_json(&paths.settings_file(), self)
    }
}

/// Local read state. `None` means no message list has been fetched yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub last_seen: Option<i64>,
    pub last_read: Option<i64>,
}

impl State {
    pub fn load(paths: &Paths) -> Self {
        read_json(&paths.state_file())
    }

    pub fn save(&self, paths: &Paths) -> io::Result<()> {
        write_json(&paths.state_file(), self)
    }

    pub fn remove(paths: &Paths) -> io::Result<()> {
        remove_if_present(&paths.state_file())
    }
}

fn read_json<T: Default + DeserializeOwned>(path: &Path) -> T {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_atomic(path, &bytes)
}

pub(crate) fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Writes through a temporary file and a rename. The file gets mode 0600.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path"));
    };
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let mut tmp_name = OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = dir.join(tmp_name);
    remove_if_present(&tmp)?;
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gotibell-config-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn xdg_variables_and_fallbacks() {
        let paths = Paths::resolve(|name| match name {
            "HOME" => Some("/home/u".into()),
            "XDG_STATE_HOME" => Some("relative".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(paths.config_dir, Path::new("/home/u/.config/gotibell"));
        assert_eq!(paths.state_dir, Path::new("/home/u/.local/state/gotibell"));
        assert_eq!(paths.autostart_dir(), Path::new("/home/u/.config/autostart"));

        let paths = Paths::resolve(|name| match name {
            "XDG_CONFIG_HOME" => Some("/c".into()),
            "XDG_STATE_HOME" => Some("/s".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(paths.settings_file(), Path::new("/c/gotibell/settings.json"));
        assert_eq!(paths.state_file(), Path::new("/s/gotibell/state.json"));
        assert!(Paths::resolve(|_| None).is_err());
    }

    #[test]
    fn files_are_private_and_round_trip() {
        let dir = temp("roundtrip");
        let paths = Paths::new(dir.join("c"), dir.join("s"), dir.join("a"));
        let settings = Settings {
            server_url: "https://x".into(),
            certificate: Some("ab".into()),
            missed: MissedPolicy::None,
            autostart: false,
            tray_icon: TrayIcon::DeskBell,
            tray_plain: true,
        };
        settings.save(&paths).unwrap();
        settings.save(&paths).unwrap();
        assert_eq!(Settings::load(&paths), settings);
        let mode = fs::metadata(paths.settings_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(
            fs::read_to_string(paths.settings_file())
                .unwrap()
                .contains("\"none\"")
        );
        assert_eq!(fs::read_dir(&paths.config_dir).unwrap().count(), 1);
        fs::create_dir_all(&paths.state_dir).unwrap();
        fs::write(paths.state_file(), "not json").unwrap();
        assert_eq!(State::load(&paths), State::default());
        fs::remove_dir_all(dir).unwrap();
    }
}
