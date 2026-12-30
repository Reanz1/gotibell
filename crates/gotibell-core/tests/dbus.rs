//! D-Bus code against fake services on a private bus. Every test runs itself
//! again under `dbus-run-session`, so the user's bus is never used.

use std::collections::HashMap;
use std::process;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use gotibell_core::instance::{Instance, acquire};
use gotibell_core::TrayIcon;
use gotibell_core::tray::{self, TrayEvent};
use gotibell_core::{
    APP_ID, ConnState, DesktopNotifier, Keyring, Notification, Notifier, NotifyAction, SecretStore,
    Urgency,
};
use zbus::{Connection, OwnedVariant};

const MARK: &str = "GOTIBELL_PRIVATE_BUS";

/// Returns true in the child process that has its own bus.
fn on_private_bus(test: &str) -> bool {
    in_child(test, &["dbus-run-session", "--"], None)
}

/// Re-runs `test` through `wrapper`, with a temporary home and never with the
/// user's bus. Returns true in that child.
fn in_child(test: &str, wrapper: &[&str], bus_address: Option<&str>) -> bool {
    if std::env::var_os(MARK).is_some() {
        return true;
    }
    let home = std::env::temp_dir().join(format!("gotibell-bus-{}-{test}", process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let mut command = process::Command::new("timeout");
    command
        .arg("60")
        .args(wrapper)
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(MARK, "1")
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &home)
        .env("XDG_ACTIVATION_TOKEN", "launch-token")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY");
    if let Some(address) = bus_address {
        command.env("DBUS_SESSION_BUS_ADDRESS", address);
    }
    let status = command
        .status()
        .expect("timeout and dbus-run-session are required for this test");
    let _ = std::fs::remove_dir_all(&home);
    assert!(status.success(), "{test} failed on the private bus");
    false
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

async fn until<T>(mut check: impl AsyncFnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(Instant::now() < end, "condition was never met");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn missing_bus_gives_errors_not_crashes() {
    let nowhere = Some("unix:path=/nonexistent/gotibell-bus");
    if !in_child("missing_bus_gives_errors_not_crashes", &[], nowhere) {
        return;
    }
    let error = Keyring.get().unwrap_err();
    assert!(error.0.contains("keyring"), "{error}");
    assert!(Keyring.set("t").is_err());
    assert!(tray::spawn(None, |_| {}).is_err());
    assert!(acquire(|_| {}).is_err());
    let notifier = DesktopNotifier::new();
    notifier.close_all();
}

#[test]
fn second_instance_asks_the_first_to_show() {
    if !on_private_bus("second_instance_asks_the_first_to_show") {
        return;
    }
    let (shown, tokens) = mpsc::channel();
    let shown = Mutex::new(shown);
    let first = acquire(move |token| shown.lock().unwrap().send(token).unwrap()).unwrap();
    assert!(matches!(first, Instance::Primary(_)));
    let second = acquire(|_| panic!("the second instance must not be asked")).unwrap();
    assert!(matches!(second, Instance::AlreadyRunning));
    assert_eq!(
        tokens.recv_timeout(Duration::from_secs(5)).unwrap(),
        Some("launch-token".to_owned())
    );
    drop(first);
    assert!(matches!(acquire(|_| {}).unwrap(), Instance::Primary(_)));
}

#[derive(Debug, Clone)]
struct Sent {
    id: u32,
    app_icon: String,
    title: String,
    body: String,
    actions: Vec<String>,
    urgency: u8,
    silent: bool,
    desktop_entry: String,
    timeout: i32,
}

#[derive(Default, Clone)]
struct FakeServer {
    sent: Arc<Mutex<Vec<Sent>>>,
    closed: Arc<Mutex<Vec<u32>>>,
    markup: Arc<Mutex<bool>>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl FakeServer {
    fn get_capabilities(&self) -> Vec<String> {
        let mut capabilities = vec!["body".to_owned(), "actions".to_owned()];
        if *self.markup.lock().unwrap() {
            capabilities.push("body-markup".to_owned());
        }
        capabilities
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app_name: String,
        _replaces_id: u32,
        app_icon: String,
        title: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        timeout: i32,
    ) -> u32 {
        let mut sent = self.sent.lock().unwrap();
        let id = sent.len() as u32 + 1;
        let get = |key: &str| hints.get(key);
        sent.push(Sent {
            id,
            app_icon,
            title,
            body,
            actions,
            urgency: get("urgency").unwrap().downcast_ref().unwrap(),
            silent: get("suppress-sound").is_some_and(|v| v.downcast_ref().unwrap()),
            desktop_entry: get("desktop-entry")
                .unwrap()
                .downcast_ref::<String>()
                .unwrap(),
            timeout,
        });
        id
    }

    fn close_notification(&self, id: u32) {
        self.closed.lock().unwrap().push(id);
    }
}

async fn emit<B: serde::Serialize + zbus::wire::DynamicType>(
    bus: &Connection,
    signal: &str,
    body: &B,
) {
    bus.emit_signal(
        None::<&str>,
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        signal,
        body,
    )
    .await
    .unwrap();
}

#[test]
fn desktop_notifier() {
    if !on_private_bus("desktop_notifier") {
        return;
    }
    block_on(async {
        let server = FakeServer::default();
        let bus = notification_server(server.clone()).await;
        let notifier = DesktopNotifier::new();
        let actions: Arc<Mutex<Vec<NotifyAction>>> = Arc::default();
        let log = actions.clone();
        notifier.set_action_handler(Arc::new(move |a| log.lock().unwrap().push(a)));
        let notification = |id, urgency, click: Option<&str>| Notification {
            message_id: Some(id),
            title: "<t>".into(),
            body: "a <b> & c".into(),
            urgency,
            click_url: click.map(str::to_owned),
        };
        notifier.show(notification(10, Urgency::Low, Some("https://e.org/")));
        until(async || (server.sent.lock().unwrap().len() == 1).then_some(())).await;
        *server.markup.lock().unwrap() = true;
        notifier.show(notification(11, Urgency::Critical, None));
        notifier.show(notification(12, Urgency::Normal, None));
        until(async || (server.sent.lock().unwrap().len() == 3).then_some(())).await;

        let sent = server.sent.lock().unwrap().clone();
        assert_eq!(sent[0].body, "a <b> & c");
        assert_eq!(sent[1].body, "a &lt;b&gt; &amp; c");
        assert_eq!(sent[0].title, "<t>");
        assert_eq!(sent[0].app_icon, APP_ID);
        assert_eq!(sent[0].desktop_entry, APP_ID);
        assert_eq!(sent[0].actions, ["default", "Open"]);
        let hints: Vec<_> = sent.iter().map(|s| (s.urgency, s.silent, s.timeout)).collect();
        assert_eq!(hints, [(0, true, -1), (2, false, 0), (1, false, -1)]);

        emit(&bus, "ActivationToken", &(sent[0].id, "tok")).await;
        emit(&bus, "ActionInvoked", &(sent[0].id, "default")).await;
        emit(&bus, "NotificationClosed", &(sent[0].id, 2u32)).await;
        emit(&bus, "ActionInvoked", &(999u32, "default")).await;
        emit(&bus, "ActionInvoked", &(sent[1].id, "default")).await;
        until(async || (actions.lock().unwrap().len() == 2).then_some(())).await;
        assert_eq!(
            *actions.lock().unwrap(),
            [
                NotifyAction {
                    click_url: Some("https://e.org/".into()),
                    activation_token: Some("tok".into()),
                },
                NotifyAction {
                    click_url: None,
                    activation_token: None,
                },
            ]
        );

        notifier.close(10); // already dismissed
        notifier.close(11);
        until(async || (*server.closed.lock().unwrap() == [sent[1].id]).then_some(())).await;
        notifier.close_all();
        until(async || (*server.closed.lock().unwrap() == [sent[1].id, sent[2].id]).then_some(()))
            .await;
    });
}

async fn notification_server(server: FakeServer) -> Connection {
    zbus::connection::Builder::session()
        .serve_at("/org/freedesktop/Notifications", server)
        .name("org.freedesktop.Notifications")
        .build()
        .await
        .unwrap()
}

#[test]
fn a_restarted_notification_server_cannot_trigger_old_actions() {
    if !on_private_bus("a_restarted_notification_server_cannot_trigger_old_actions") {
        return;
    }
    block_on(async {
        let first = FakeServer::default();
        let first_bus = notification_server(first.clone()).await;
        let notifier = DesktopNotifier::new();
        let actions: Arc<Mutex<Vec<NotifyAction>>> = Arc::default();
        let log = actions.clone();
        notifier.set_action_handler(Arc::new(move |a| log.lock().unwrap().push(a)));
        let notification = |id, url: &str| Notification {
            message_id: Some(id),
            title: "t".into(),
            body: String::new(),
            urgency: Urgency::Normal,
            click_url: Some(url.to_owned()),
        };
        notifier.show(notification(1, "https://old.example/"));
        until(async || (first.sent.lock().unwrap().len() == 1).then_some(())).await;
        // A signal from someone who is not the server is ignored.
        let stranger = Connection::session().await.unwrap();
        emit(&stranger, "ActionInvoked", &(1u32, "default")).await;

        first_bus.close().await.unwrap();
        let second = FakeServer::default();
        let second_bus = notification_server(second.clone()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        // The same ID now belongs to somebody else's notification.
        emit(&second_bus, "ActionInvoked", &(1u32, "default")).await;
        notifier.close(1);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(actions.lock().unwrap().is_empty(), "{actions:?}");
        assert!(second.closed.lock().unwrap().is_empty());

        notifier.show(notification(2, "https://new.example/"));
        until(async || (second.sent.lock().unwrap().len() == 1).then_some(())).await;
        emit(&second_bus, "ActionInvoked", &(1u32, "default")).await;
        until(async || (!actions.lock().unwrap().is_empty()).then_some(())).await;
        assert_eq!(
            actions.lock().unwrap()[0].click_url.as_deref(),
            Some("https://new.example/")
        );
    });
}

#[derive(Default, Clone)]
struct FakeWatcher {
    items: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl FakeWatcher {
    fn register_status_notifier_item(&self, service: String) {
        self.items.lock().unwrap().push(service);
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
}

async fn property(bus: &Connection, item: &str, name: &str) -> OwnedVariant {
    bus.call_method(
        Some(item),
        "/StatusNotifierItem",
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &("org.kde.StatusNotifierItem", name),
    )
    .await
    .unwrap()
    .body()
    .deserialize()
    .unwrap()
}

async fn text(bus: &Connection, item: &str, name: &str) -> String {
    property(bus, item, name)
        .await
        .downcast_ref::<String>()
        .unwrap()
}

type Layout = (
    i32,
    HashMap<String, OwnedVariant>,
    Vec<OwnedVariant>,
);

/// The top-level menu entries as (ID, label, checked).
async fn menu(bus: &Connection, item: &str) -> Vec<(i32, String, i32)> {
    let (_, root): (u32, Layout) = bus
        .call_method(
            Some(item),
            "/MenuBar",
            Some("com.canonical.dbusmenu"),
            "GetLayout",
            &(0i32, -1i32, Vec::<&str>::new()),
        )
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    root.2
        .into_iter()
        .map(|child| {
            let (id, properties, _): Layout = child.try_into().unwrap();
            let label = properties
                .get("label")
                .map(|v| v.downcast_ref::<String>().unwrap())
                .unwrap_or_default();
            let checked = properties
                .get("toggle-state")
                .map_or(-1, |v| v.downcast_ref::<i32>().unwrap());
            (id, label, checked)
        })
        .collect()
}

#[test]
fn tray_without_and_with_a_host() {
    if !on_private_bus("tray_without_and_with_a_host") {
        return;
    }
    let (sender, events) = mpsc::channel();
    let sender = Mutex::new(sender);
    // No watcher yet: not an error.
    let handle = tray::spawn(Some("/icons".into()), move |e| {
        sender.lock().unwrap().send(e).unwrap()
    })
    .unwrap();

    block_on(async {
        let watcher = FakeWatcher::default();
        let bus = zbus::connection::Builder::session()
            .serve_at("/StatusNotifierWatcher", watcher.clone())
            .name("org.kde.StatusNotifierWatcher")
            .build()
            .await
            .unwrap();
        let item = until(async || watcher.items.lock().unwrap().first().cloned()).await;

        assert_eq!(text(&bus, &item, "Id").await, APP_ID);
        assert_eq!(text(&bus, &item, "Title").await, "Gotibell");
        assert_eq!(text(&bus, &item, "IconThemePath").await, "/icons");
        assert_eq!(text(&bus, &item, "IconName").await, "io.github.reanz1.gotibell-tray-message");
        let is_menu: bool = property(&bus, &item, "ItemIsMenu")
            .await
            .downcast_ref()
            .unwrap();
        assert!(!is_menu);

        handle.set_unread(3);
        handle.set_state(ConnState::Online);
        handle.set_paused(true);
        until(async || {
            let tip = property(&bus, &item, "ToolTip").await;
            let (_, _, _, description): (String, Vec<(i32, i32, Vec<u8>)>, String, String) =
                OwnedVariant::try_into(tip).unwrap();
            (description == "3 unread messages. Online, notifications paused").then_some(())
        })
        .await;
        assert_eq!(
            text(&bus, &item, "IconName").await,
            "io.github.reanz1.gotibell-tray-message-unread"
        );
        handle.set_icon(TrayIcon::DeskBell, true);
        until(async || {
            (text(&bus, &item, "IconName").await
                == "io.github.reanz1.gotibell-tray-desk-bell-plain-unread")
                .then_some(())
        })
        .await;

        let entries = menu(&bus, &item).await;
        let labels: Vec<&str> = entries.iter().map(|e| e.1.as_str()).collect();
        assert_eq!(labels, ["Settings", "Pause notifications", "", "Quit"]);
        assert_eq!(entries[1].2, 1);

        bus.call_method(
            Some(item.as_str()),
            "/StatusNotifierItem",
            Some("org.kde.StatusNotifierItem"),
            "ProvideXdgActivationToken",
            &"tray-token",
        )
        .await
        .unwrap();
        bus.call_method(
            Some(item.as_str()),
            "/StatusNotifierItem",
            Some("org.kde.StatusNotifierItem"),
            "Activate",
            &(3i32, 4i32),
        )
        .await
        .unwrap();
        for index in [0, 1, 3] {
            bus.call_method(
                Some(item.as_str()),
                "/MenuBar",
                Some("com.canonical.dbusmenu"),
                "Event",
                &(entries[index].0, "clicked", zbus::Variant::from(0i32), 0u32),
            )
            .await
            .unwrap();
        }
    });
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        next(),
        TrayEvent::Activate {
            x: 3,
            y: 4,
            activation_token: Some("tray-token".into()),
        }
    );
    assert_eq!(next(), TrayEvent::OpenSettings);
    assert_eq!(next(), TrayEvent::TogglePause);
    assert_eq!(next(), TrayEvent::Quit);
    handle.shutdown();
}
