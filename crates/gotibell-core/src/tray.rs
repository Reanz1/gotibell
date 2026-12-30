//! The StatusNotifierItem tray icon.

use std::path::PathBuf;
use std::sync::Arc;

use ksni::TrayMethods;
use ksni::menu::{CheckmarkItem, MenuItem, StandardItem};
use tokio::sync::mpsc;

use crate::APP_ID;
use crate::config::TrayIcon;
use crate::engine::ConnState;

/// Flatpak only exports icons whose names start with the application ID. They are
/// not named "-symbolic", because KDE would then remove the colour of the mark.
fn icon_name(icon: TrayIcon, plain: bool, unread: bool) -> String {
    format!(
        "{APP_ID}-tray-{}{}{}",
        icon.name(),
        if plain { "-plain" } else { "" },
        if unread { "-unread" } else { "" }
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    /// Left click at this screen position.
    Activate {
        x: i32,
        y: i32,
        /// Lets a window come to the front on Wayland.
        activation_token: Option<String>,
    },
    OpenSettings,
    TogglePause,
    Quit,
}

type Callback = Arc<dyn Fn(TrayEvent) + Send + Sync>;

struct Item {
    theme_path: String,
    icon: TrayIcon,
    plain: bool,
    unread: u32,
    paused: bool,
    state: ConnState,
    on_event: Callback,
}

impl Item {
    fn description(&self) -> String {
        let unread = match self.unread {
            0 => "No unread messages".to_owned(),
            1 => "1 unread message".to_owned(),
            n => format!("{n} unread messages"),
        };
        let state = match &self.state {
            ConnState::SignedOut => "Signed out",
            ConnState::Connecting => "Connecting",
            ConnState::Online => "Online",
            ConnState::Offline { .. } => "Offline",
            ConnState::AuthFailed => "Sign-in failed",
        };
        let paused = if self.paused {
            ", notifications paused"
        } else {
            ""
        };
        format!("{unread}. {state}{paused}")
    }

    fn entry(label: &str, event: TrayEvent) -> MenuItem<Self> {
        StandardItem {
            label: label.to_owned(),
            activate: Box::new(move |item: &mut Self, _| (item.on_event)(event.clone())),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for Item {
    // ItemIsMenu stays false, so a left click reaches `activate`.
    const MENU_ON_ACTIVATE: bool = false;

    fn id(&self) -> String {
        APP_ID.to_owned()
    }

    fn title(&self) -> String {
        "Gotibell".to_owned()
    }

    fn icon_theme_path(&self) -> String {
        self.theme_path.clone()
    }

    fn icon_name(&self) -> String {
        icon_name(self.icon, self.plain, self.unread > 0)
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            icon_name: self.icon_name(),
            icon_pixmap: Vec::new(),
            title: "Gotibell".to_owned(),
            description: self.description(),
        }
    }

    fn activate(&mut self, x: i32, y: i32, activation_token: Option<String>) {
        (self.on_event)(TrayEvent::Activate {
            x,
            y,
            activation_token,
        });
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            Self::entry("Settings", TrayEvent::OpenSettings),
            CheckmarkItem {
                label: "Pause notifications".to_owned(),
                checked: self.paused,
                activate: Box::new(|item: &mut Self, _| (item.on_event)(TrayEvent::TogglePause)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            Self::entry("Quit", TrayEvent::Quit),
        ]
    }
}

#[derive(Debug)]
enum Update {
    Icon(TrayIcon, bool),
    Unread(u32),
    Paused(bool),
    State(ConnState),
    Shutdown,
}

/// Updates the tray icon. No method blocks. Dropping all handles removes it.
#[derive(Clone, Debug)]
pub struct TrayHandle {
    updates: mpsc::UnboundedSender<Update>,
}

impl TrayHandle {
    fn send(&self, update: Update) {
        let _ = self.updates.send(update);
    }

    /// `plain` uses the panel's text colour instead of the icon's own colours.
    pub fn set_icon(&self, icon: TrayIcon, plain: bool) {
        self.send(Update::Icon(icon, plain));
    }

    pub fn set_unread(&self, unread: u32) {
        self.send(Update::Unread(unread));
    }

    pub fn set_paused(&self, paused: bool) {
        self.send(Update::Paused(paused));
    }

    pub fn set_state(&self, state: ConnState) {
        self.send(Update::State(state));
    }

    pub fn shutdown(&self) {
        self.send(Update::Shutdown);
    }
}

/// Starts the tray icon. A missing tray host is not an error: the icon appears
/// when one starts. Fails only without a usable session bus.
///
/// `on_event` runs on the tray thread and must not block. This function blocks
/// until the icon is registered, so do not call it from async code.
pub fn spawn(
    icon_theme_path: Option<PathBuf>,
    on_event: impl Fn(TrayEvent) + Send + Sync + 'static,
) -> Result<TrayHandle, String> {
    let (updates, mut receiver) = mpsc::unbounded_channel::<Update>();
    let (report, result) = std::sync::mpsc::channel();
    let item = Item {
        theme_path: icon_theme_path
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        icon: TrayIcon::default(),
        plain: false,
        unread: 0,
        paused: false,
        state: ConnState::SignedOut,
        on_event: Arc::new(on_event),
    };
    std::thread::Builder::new()
        .name("gotibell-tray".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = report.send(Err(e.to_string()));
                    return;
                }
            };
            runtime.block_on(async {
                // A sandbox may not own the per-process bus name.
                let sandboxed = crate::in_flatpak();
                let handle = match item
                    .disable_dbus_name(sandboxed)
                    .assume_sni_available(true)
                    .spawn()
                    .await
                {
                    Ok(handle) => handle,
                    Err(e) => {
                        let _ = report.send(Err(e.to_string()));
                        return;
                    }
                };
                let _ = report.send(Ok(()));
                while let Some(update) = receiver.recv().await {
                    let applied = match update {
                        Update::Icon(icon, plain) => {
                            handle
                                .update(|i: &mut Item| (i.icon, i.plain) = (icon, plain))
                                .await
                        }
                        Update::Unread(n) => handle.update(|i: &mut Item| i.unread = n).await,
                        Update::Paused(p) => handle.update(|i: &mut Item| i.paused = p).await,
                        Update::State(s) => handle.update(|i: &mut Item| i.state = s).await,
                        Update::Shutdown => break,
                    };
                    if applied.is_none() {
                        break;
                    }
                }
                handle.shutdown().await;
            });
        })
        .map_err(|e| e.to_string())?;
    match result.recv() {
        Ok(Ok(())) => Ok(TrayHandle { updates }),
        Ok(Err(e)) => Err(format!("Cannot create the tray icon: {e}")),
        Err(_) => Err("Cannot create the tray icon".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_style_has_its_icon_files() {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/icons/hicolor/scalable/apps"
        );
        for icon in TrayIcon::ALL {
            assert_eq!(TrayIcon::from_name(icon.name()), Some(icon));
            // The settings file uses the same names.
            assert_eq!(serde_json::to_value(icon).unwrap(), icon.name());
            for (plain, unread) in [(false, false), (false, true), (true, false), (true, true)] {
                let file = format!("{dir}/{}.svg", icon_name(icon, plain, unread));
                assert!(std::path::Path::new(&file).is_file(), "{file}");
            }
        }
    }
}
