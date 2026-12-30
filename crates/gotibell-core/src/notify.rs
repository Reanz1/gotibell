//! System notifications through `org.freedesktop.Notifications`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::Variant;

use crate::APP_ID;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    Low,
    Normal,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// `None` for a summary of several messages.
    pub message_id: Option<i64>,
    /// Plain text.
    pub title: String,
    /// Plain text, not yet escaped.
    pub body: String,
    pub urgency: Urgency,
    /// Opened by the default action. Without it the action asks for the list.
    pub click_url: Option<String>,
}

/// The user activated a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyAction {
    pub click_url: Option<String>,
    pub activation_token: Option<String>,
}

pub type ActionHandler = Arc<dyn Fn(NotifyAction) + Send + Sync>;

/// No method may block.
pub trait Notifier: Send + Sync {
    /// Called by the engine when it starts.
    fn set_action_handler(&self, handler: ActionHandler);
    fn show(&self, notification: Notification);
    /// Closes the notification of a message, if there is one.
    fn close(&self, message_id: i64);
    fn close_all(&self);
}

enum Request {
    Show(Notification),
    Close(i64),
    CloseAll,
}

/// Talks to the notification server from its own thread.
pub struct DesktopNotifier {
    requests: mpsc::UnboundedSender<Request>,
    handler: Arc<Mutex<Option<ActionHandler>>>,
}

impl Default for DesktopNotifier {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopNotifier {
    pub fn new() -> Self {
        let (requests, receiver) = mpsc::unbounded_channel();
        let handler: Arc<Mutex<Option<ActionHandler>>> = Arc::default();
        let worker_handler = handler.clone();
        let spawned = std::thread::Builder::new()
            .name("gotibell-notify".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(run(receiver, worker_handler)),
                    Err(e) => eprintln!("gotibell: notifications unavailable: {e}"),
                }
            });
        if let Err(e) = spawned {
            eprintln!("gotibell: notifications unavailable: {e}");
        }
        Self { requests, handler }
    }
}

impl Notifier for DesktopNotifier {
    fn set_action_handler(&self, handler: ActionHandler) {
        if let Ok(mut slot) = self.handler.lock() {
            *slot = Some(handler);
        }
    }

    fn show(&self, notification: Notification) {
        let _ = self.requests.send(Request::Show(notification));
    }

    fn close(&self, message_id: i64) {
        let _ = self.requests.send(Request::Close(message_id));
    }

    fn close_all(&self) {
        let _ = self.requests.send(Request::CloseAll);
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;

    fn close_notification(&self, id: u32) -> zbus::Result<()>;
}

struct Shown {
    message_id: Option<i64>,
    click_url: Option<String>,
    activation_token: Option<String>,
}

const MAX_TRACKED: usize = 500;
const MAX_BODY_CHARS: usize = 600;
const MAX_TITLE_CHARS: usize = 200;

/// At most [`MAX_TITLE_CHARS`] characters, the ellipsis included.
fn title_text(title: &str) -> String {
    if title.chars().nth(MAX_TITLE_CHARS).is_none() {
        return title.to_owned();
    }
    let mut text: String = title.chars().take(MAX_TITLE_CHARS - 1).collect();
    text.push('…');
    text
}

fn body_text(body: &str, markup: bool) -> String {
    let mut text: String = body.chars().take(MAX_BODY_CHARS).collect();
    if body.chars().nth(MAX_BODY_CHARS).is_some() {
        text.push('…');
    }
    if markup {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    } else {
        text
    }
}

/// Returns the notification ID and the unique name of the server that gave it.
async fn show(
    proxy: &NotificationsProxy<'_>,
    notification: &Notification,
) -> zbus::Result<(u32, Option<String>)> {
    let capabilities = proxy.get_capabilities().await.unwrap_or_default();
    let markup = capabilities.iter().any(|c| c == "body-markup");
    let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
    hints.insert("desktop-entry", Variant::from(APP_ID));
    let (urgency, timeout) = match notification.urgency {
        Urgency::Low => (0u8, -1),
        Urgency::Normal => (1u8, -1),
        Urgency::Critical => (2u8, 0),
    };
    hints.insert("urgency", Variant::from(urgency));
    if notification.urgency == Urgency::Low {
        hints.insert("suppress-sound", Variant::from(true));
    }
    // Called by hand because the generated method hides who replied.
    let reply = proxy
        .inner()
        .call_method(
            "Notify",
            &(
                "Gotibell",
                0u32,
                APP_ID,
                title_text(&notification.title),
                body_text(&notification.body, markup),
                ["default", "Open"].as_slice(),
                hints,
                timeout,
            ),
        )
        .await?;
    let server = reply.header().sender().map(ToString::to_string);
    Ok((reply.body().deserialize()?, server))
}

type Bus = (
    NotificationsProxy<'static>,
    zbus::proxy::SignalStream<'static>,
    zbus::proxy::OwnerChangedStream<'static>,
);

async fn connect() -> zbus::Result<Bus> {
    let connection = zbus::Connection::session().await?;
    let proxy = NotificationsProxy::new(&connection).await?;
    // One stream for all signals keeps their order.
    let signals = proxy.inner().receive_all_signals().await?;
    let owners = proxy.inner().receive_owner_changed().await?;
    Ok((proxy, signals, owners))
}

async fn run(
    mut requests: mpsc::UnboundedReceiver<Request>,
    handler: Arc<Mutex<Option<ActionHandler>>>,
) {
    let mut bus: Option<Bus> = None;
    // Keyed by the server's notification ID.
    let mut shown: BTreeMap<u32, Shown> = BTreeMap::new();
    // The server that gave out those IDs. Another one may reuse them.
    let mut server: Option<String> = None;
    loop {
        let event = async {
            match &mut bus {
                Some((_, signals, owners)) => {
                    tokio::select! {
                        biased;
                        owner = owners.next() => {
                            owner.map(|o| BusEvent::Owner(o.map(|name| name.to_string())))
                        }
                        signal = signals.next() => signal.map(BusEvent::Signal),
                    }
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            event = event => match event {
                Some(BusEvent::Owner(owner)) => change_server(&mut server, owner, &mut shown),
                Some(BusEvent::Signal(message)) => {
                    let sender = message.header().sender().map(ToString::to_string);
                    if sender == server {
                        on_signal(&message, &mut shown, &handler);
                    }
                }
                None => bus = None,
            },
            request = requests.recv() => {
                let Some(request) = request else { return };
                if bus.is_none() {
                    match connect().await {
                        Ok(connected) => bus = Some(connected),
                        Err(e) => {
                            eprintln!("gotibell: cannot reach the session bus: {e}");
                            continue;
                        }
                    }
                }
                let Some((proxy, _, _)) = &bus else { continue };
                match request {
                    Request::Show(notification) => match show(proxy, &notification).await {
                        Ok((id, replied)) => {
                            change_server(&mut server, replied, &mut shown);
                            shown.insert(id, Shown {
                                message_id: notification.message_id,
                                click_url: notification.click_url,
                                activation_token: None,
                            });
                            while shown.len() > MAX_TRACKED {
                                shown.pop_first();
                            }
                        }
                        Err(e) => eprintln!("gotibell: cannot show a notification: {e}"),
                    },
                    Request::Close(message_id) => {
                        let ids: Vec<u32> = shown
                            .iter()
                            .filter(|(_, s)| s.message_id == Some(message_id))
                            .map(|(id, _)| *id)
                            .collect();
                        for id in ids {
                            shown.remove(&id);
                            let _ = proxy.close_notification(id).await;
                        }
                    }
                    Request::CloseAll => {
                        for id in std::mem::take(&mut shown).into_keys() {
                            let _ = proxy.close_notification(id).await;
                        }
                    }
                }
            }
        }
    }
}

enum BusEvent {
    Owner(Option<String>),
    Signal(zbus::Message),
}

fn change_server(
    server: &mut Option<String>,
    new: Option<String>,
    shown: &mut BTreeMap<u32, Shown>,
) {
    if *server != new {
        shown.clear();
        *server = new;
    }
}

fn on_signal(
    message: &zbus::Message,
    shown: &mut BTreeMap<u32, Shown>,
    handler: &Mutex<Option<ActionHandler>>,
) {
    let header = message.header();
    let Some(member) = header.member() else {
        return;
    };
    let body = message.body();
    match member.as_str() {
        "ActivationToken" => {
            if let Ok((id, token)) = body.deserialize::<(u32, String)>()
                && let Some(entry) = shown.get_mut(&id)
            {
                entry.activation_token = Some(token);
            }
        }
        "ActionInvoked" => {
            if let Ok((id, action)) = body.deserialize::<(u32, String)>()
                && action == "default"
                && let Some(entry) = shown.get_mut(&id)
            {
                let action = NotifyAction {
                    click_url: entry.click_url.clone(),
                    activation_token: entry.activation_token.take(),
                };
                let callback = handler.lock().ok().and_then(|h| h.clone());
                if let Some(callback) = callback {
                    callback(action);
                }
            }
        }
        "NotificationClosed" => {
            // Expired notifications (reason 1) may stay in the history.
            if let Ok((id, reason)) = body.deserialize::<(u32, u32)>()
                && reason != 1
            {
                shown.remove(&id);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_is_capped() {
        assert_eq!(title_text(&"é".repeat(200)), "é".repeat(200));
        let cut = title_text(&"é".repeat(5000));
        assert_eq!(cut.chars().count(), 200);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn body_is_escaped_only_with_markup_support() {
        assert_eq!(body_text("<a href=x>&", true), "&lt;a href=x&gt;&amp;");
        assert_eq!(body_text("<a>&", false), "<a>&");
        assert_eq!(body_text(&"é".repeat(700), false).chars().count(), 601);
    }
}
