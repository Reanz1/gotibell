//! The background engine. One thread with a tokio runtime owns all state.
//! Network and keyring work runs beside it, so commands are never held up.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio::time::{Instant, interval_at, sleep, sleep_until, timeout};
use tokio_tungstenite::tungstenite::Message as Frame;

use crate::api::{ApiError, Client, Page, normalize_url};
use crate::autostart;
use crate::config::{MissedPolicy, Paths, Settings, State, TrayIcon};
use crate::model::{Application, Message, MessageView};
use crate::notify::{Notification, Notifier, NotifyAction, Urgency};
use crate::secrets::{SecretError, SecretStore};
use crate::tls::Trust;
use crate::{PORTAL_TIMEOUT, in_flatpak};

const PAGE_SIZE: u32 = 100;
/// Most messages fetched to catch up after being offline.
const MAX_BACKLOG: usize = 500;
/// The list grows to this size by itself. Loading older messages may exceed it.
const MAX_LIVE: usize = 1000;
/// Most missed messages notified one by one with [`MissedPolicy::Smart`].
const SMART_LIMIT: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnState {
    SignedOut,
    Connecting,
    Online,
    Offline { reason: String },
    AuthFailed,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Command {
    SignIn {
        url: String,
        token: String,
        /// Remember and accept the certificate when the system does not trust it.
        self_signed: bool,
    },
    /// Forgets token, server and local state; does not revoke the token.
    SignOut,
    /// Re-reads page 1, because the stream does not report deletions.
    Refresh,
    LoadMore,
    Delete(i64),
    ClearAll,
    MarkAllRead,
    /// Not saved across restarts.
    SetPaused(bool),
    SetMissed(MissedPolicy),
    SetAutostart(bool),
    SetTrayIcon(TrayIcon),
    /// Whether the tray icon uses the panel's colour.
    SetTrayPlain(bool),
    Shutdown,
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // The URL is left out too: a user may paste a token into it.
            Self::SignIn { .. } => f.write_str("SignIn { .. }"),
            Self::SignOut => f.write_str("SignOut"),
            Self::Refresh => f.write_str("Refresh"),
            Self::LoadMore => f.write_str("LoadMore"),
            Self::Delete(id) => write!(f, "Delete({id})"),
            Self::ClearAll => f.write_str("ClearAll"),
            Self::MarkAllRead => f.write_str("MarkAllRead"),
            Self::SetPaused(on) => write!(f, "SetPaused({on})"),
            Self::SetMissed(policy) => write!(f, "SetMissed({policy:?})"),
            Self::SetAutostart(on) => write!(f, "SetAutostart({on})"),
            Self::SetTrayIcon(icon) => write!(f, "SetTrayIcon({icon:?})"),
            Self::SetTrayPlain(on) => write!(f, "SetTrayPlain({on})"),
            Self::Shutdown => f.write_str("Shutdown"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    State(ConnState),
    /// Human-readable.
    SignInFailed(String),
    Reset {
        messages: Vec<MessageView>,
        has_more: bool,
    },
    /// Newest first.
    Added(MessageView),
    Appended {
        messages: Vec<MessageView>,
        has_more: bool,
    },
    Removed(i64),
    AllRead,
    Unread(u32),
    Paused(bool),
    Settings(Settings),
    ActionFailed(String),
    OpenList {
        activation_token: Option<String>,
    },
    OpenUrl {
        url: String,
        activation_token: Option<String>,
    },
}

/// Delays used by the engine. Tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// A connection that lasted this long resets the backoff.
    pub stable_after: Duration,
    pub ping_every: Duration,
    /// Without any frame for this long the connection is dead.
    pub dead_after: Duration,
    pub request_timeout: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            stable_after: Duration::from_secs(60),
            ping_every: Duration::from_secs(30),
            dead_after: Duration::from_secs(45),
            request_timeout: Duration::from_secs(30),
        }
    }
}

/// Sends commands to the engine. The engine stops when all handles are gone.
#[derive(Clone, Debug)]
pub struct EngineHandle {
    commands: mpsc::UnboundedSender<Command>,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl EngineHandle {
    /// Never blocks.
    pub fn send(&self, cmd: Command) {
        let _ = self.commands.send(cmd);
    }

    /// Blocks until the engine has stopped after [`Command::Shutdown`]. Do not
    /// call it from the event callback.
    pub fn join(&self) {
        let thread = self.thread.lock().ok().and_then(|mut t| t.take());
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }
}

type EventSink = Box<dyn Fn(Event) + Send + Sync>;

/// Starts the engine with the default [`Timing`].
///
/// # Panics
///
/// Panics if the operating system cannot create a thread or an async runtime.
pub fn spawn(
    paths: Paths,
    secrets: Arc<dyn SecretStore>,
    notifier: Arc<dyn Notifier>,
    on_event: impl Fn(Event) + Send + Sync + 'static,
) -> EngineHandle {
    spawn_with_timing(paths, secrets, notifier, on_event, Timing::default())
}

/// Like [`spawn`], with explicit delays. `on_event` runs on the engine thread.
///
/// # Panics
///
/// Panics if the operating system cannot create a thread or an async runtime.
pub fn spawn_with_timing(
    paths: Paths,
    secrets: Arc<dyn SecretStore>,
    notifier: Arc<dyn Notifier>,
    on_event: impl Fn(Event) + Send + Sync + 'static,
    timing: Timing,
) -> EngineHandle {
    let (commands, command_rx) = mpsc::unbounded_channel();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("cannot create the async runtime");
    let thread = std::thread::Builder::new()
        .name("gotibell-engine".into())
        .spawn(move || {
            let (internal, internal_rx) = mpsc::unbounded_channel();
            runtime.block_on(async {
                let engine = Engine::new(
                    paths,
                    secrets,
                    notifier,
                    Box::new(on_event),
                    timing,
                    internal,
                );
                engine.run(command_rx, internal_rx).await;
            });
            runtime.shutdown_background();
        })
        .expect("cannot create the engine thread");
    EngineHandle {
        commands,
        thread: Arc::new(Mutex::new(Some(thread))),
    }
}

/// Results of work done beside the engine loop.
enum Msg {
    StoredToken(u64, Result<Option<String>, SecretError>),
    Verified(u64, Client, String, Result<(), ApiError>),
    TokenSaved(u64, Client, Result<(), SecretError>),
    TokenDeleted(Result<(), SecretError>),
    Connection(u64, ConnMsg),
    Refreshed(u64, i64, Result<Fetched, ApiError>),
    Loaded(u64, u64, Result<Fetched, ApiError>),
    Deleted(u64, i64, Result<(), ApiError>),
    Cleared(u64, i64, Result<(), ApiError>),
    Autostart(bool, Result<(), String>),
    Clicked(NotifyAction),
}

struct Fetched {
    page: Page,
    apps: Vec<Application>,
}

enum ConnMsg {
    Connecting,
    /// The websocket is open. Asks how far back to page.
    Opened(oneshot::Sender<Option<i64>>),
    Backlog(Fetched),
    Apps(Vec<Application>),
    Message(Message),
    Offline(String),
    AuthFailed,
}

type SecretJob = Box<dyn FnOnce(&dyn SecretStore) + Send>;

struct Engine {
    paths: Paths,
    notifier: Arc<dyn Notifier>,
    on_event: EventSink,
    timing: Timing,
    internal: mpsc::UnboundedSender<Msg>,
    /// One worker keeps keyring operations in order.
    secret_jobs: std::sync::mpsc::Sender<SecretJob>,
    secrets_done: std::sync::mpsc::Receiver<()>,

    settings: Settings,
    state: State,
    paused: bool,
    conn: ConnState,

    /// Present while signed in and the token is accepted.
    client: Option<Client>,
    /// Results from an earlier session are ignored.
    session: u64,
    /// The same for events of a replaced connection.
    link: u64,
    /// Newer sign-in or sign-out requests cancel older ones.
    auth: u64,
    /// Bumped when the stored token is replaced or forgotten.
    token_era: u64,
    reading_token: bool,
    /// The current backoff while the keyring fails.
    keyring_delay: Option<Duration>,
    retry_at: Option<Instant>,
    connection: Option<AbortHandle>,

    apps: BTreeMap<i64, Application>,
    messages: BTreeMap<i64, Message>,
    unread: BTreeSet<i64>,
    /// Keeps a slower fetch from bringing deleted messages back.
    deleted: HashSet<i64>,
    /// "Clear all" removed every message up to this ID.
    cleared_through: i64,
    has_more: bool,
    /// Changes whenever the list is replaced.
    revision: u64,
    loading_more: bool,
    /// A request to the background portal is waiting for its answer.
    portal_busy: bool,
    /// The latest choice made while the portal was busy.
    autostart_next: Option<bool>,
    refreshing: bool,
}

impl Engine {
    fn new(
        paths: Paths,
        secrets: Arc<dyn SecretStore>,
        notifier: Arc<dyn Notifier>,
        on_event: EventSink,
        timing: Timing,
        internal: mpsc::UnboundedSender<Msg>,
    ) -> Self {
        let (secret_jobs, jobs) = std::sync::mpsc::channel::<SecretJob>();
        let (done, secrets_done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for job in jobs {
                job(secrets.as_ref());
            }
            let _ = done.send(());
        });
        let clicks = internal.clone();
        notifier.set_action_handler(Arc::new(move |action| {
            let _ = clicks.send(Msg::Clicked(action));
        }));
        Self {
            settings: Settings::load(&paths),
            state: State::load(&paths),
            paths,
            notifier,
            on_event,
            timing,
            internal,
            secret_jobs,
            secrets_done,
            paused: false,
            conn: ConnState::SignedOut,
            client: None,
            session: 0,
            link: 0,
            auth: 0,
            token_era: 0,
            reading_token: false,
            keyring_delay: None,
            retry_at: None,
            connection: None,
            apps: BTreeMap::new(),
            messages: BTreeMap::new(),
            unread: BTreeSet::new(),
            deleted: HashSet::new(),
            cleared_through: 0,
            has_more: false,
            revision: 0,
            loading_more: false,
            portal_busy: false,
            autostart_next: None,
            refreshing: false,
        }
    }

    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut internal: mpsc::UnboundedReceiver<Msg>,
    ) {
        self.emit(Event::Settings(self.settings.clone()));
        self.emit(Event::Paused(false));
        self.emit_unread();
        if self.settings.server_url.is_empty() {
            // `conn` already is `SignedOut`, so announce it directly.
            self.emit(Event::State(ConnState::SignedOut));
        } else {
            self.read_stored_token();
        }
        loop {
            let retry_at = self.retry_at;
            let retry = async move {
                match retry_at {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = retry => self.read_stored_token(),
                command = commands.recv() => match command {
                    None | Some(Command::Shutdown) => break,
                    Some(command) => self.command(command),
                },
                Some(message) = internal.recv() => self.message(message),
            }
        }
        self.stop_session();
        drop(self.secret_jobs);
        // Lets a pending sign-out reach the keyring, without hanging on a prompt.
        let _ = self.secrets_done.recv_timeout(Duration::from_secs(5));
    }

    fn emit(&self, event: Event) {
        (self.on_event)(event);
    }

    fn emit_unread(&self) {
        let count = u32::try_from(self.unread.len()).unwrap_or(u32::MAX);
        self.emit(Event::Unread(count));
    }

    fn set_conn(&mut self, conn: ConnState) {
        if self.conn != conn {
            self.conn = conn.clone();
            self.emit(Event::State(conn));
        }
    }

    fn secret_job(&self, job: impl FnOnce(&dyn SecretStore) -> Msg + Send + 'static) {
        let internal = self.internal.clone();
        let _ = self.secret_jobs.send(Box::new(move |store| {
            let _ = internal.send(job(store));
        }));
    }

    fn save_state(&self) {
        if let Err(e) = self.state.save(&self.paths) {
            eprintln!("gotibell: cannot save the read state: {e}");
        }
    }

    fn save_settings(&self) {
        if let Err(e) = self.settings.save(&self.paths) {
            self.emit(Event::ActionFailed(format!("Cannot save the settings: {e}")));
        }
    }

    fn view(&self, message: &Message) -> MessageView {
        let base = self
            .client
            .as_ref()
            .map_or(self.settings.server_url.as_str(), Client::base);
        MessageView::new(
            message,
            self.apps.get(&message.appid),
            base,
            self.unread.contains(&message.id),
        )
    }

    fn emit_reset(&mut self) {
        self.revision += 1;
        let messages = self.messages.values().rev().map(|m| self.view(m)).collect();
        self.emit(Event::Reset {
            messages,
            has_more: self.has_more,
        });
        self.emit_unread();
    }

    fn clear_list(&mut self) {
        self.apps.clear();
        self.messages.clear();
        self.unread.clear();
        self.deleted.clear();
        self.cleared_through = 0;
        self.has_more = false;
    }

    fn stop_session(&mut self) {
        self.session += 1;
        self.link += 1;
        if let Some(connection) = self.connection.take() {
            connection.abort();
        }
        self.client = None;
        self.loading_more = false;
        self.refreshing = false;
    }

    fn start_session(&mut self, client: Client) {
        self.stop_session();
        self.client = Some(client.clone());
        self.connect(client);
    }

    fn connect(&mut self, client: Client) {
        if let Some(connection) = self.connection.take() {
            connection.abort();
        }
        // Drops anything still queued from the connection just replaced, but
        // not the results of pending requests.
        self.link += 1;
        let link = Link {
            internal: self.internal.clone(),
            id: self.link,
        };
        self.set_conn(ConnState::Connecting);
        self.connection = Some(tokio::spawn(connection(client, link, self.timing)).abort_handle());
    }

    fn read_stored_token(&mut self) {
        self.retry_at = None;
        if self.reading_token {
            return;
        }
        self.reading_token = true;
        // Retries are silent.
        if self.keyring_delay.is_none() {
            self.set_conn(ConnState::Connecting);
        }
        let era = self.token_era;
        self.secret_job(move |store| Msg::StoredToken(era, store.get()));
    }

    fn stop_keyring_retries(&mut self) {
        self.keyring_delay = None;
        self.retry_at = None;
    }

    /// The keyring may only be late, as after login. Try again with backoff.
    fn keyring_failed(&mut self, error: &SecretError) {
        self.set_conn(ConnState::SignedOut);
        let delay = match self.keyring_delay {
            Some(delay) => (delay * 2).min(self.timing.backoff_max),
            None => {
                self.emit(Event::SignInFailed(error.to_string()));
                self.timing.backoff_min
            }
        };
        self.keyring_delay = Some(delay);
        self.retry_at = Some(Instant::now() + jitter(delay));
    }

    fn stored_token(&mut self, token: Option<String>) {
        self.stop_keyring_retries();
        let Some(token) = token else {
            return self.set_conn(ConnState::SignedOut);
        };
        let url = &self.settings.server_url;
        let trust = match &self.settings.certificate {
            Some(fingerprint) => Trust::Pinned(fingerprint.clone()),
            None => Trust::System,
        };
        match Client::new(url, &token, self.timing.request_timeout, trust) {
            Ok(client) => self.start_session(client),
            Err(e) => {
                self.set_conn(ConnState::SignedOut);
                self.emit(Event::SignInFailed(e.to_string()));
            }
        }
    }

    fn auth_failed(&mut self) {
        self.stop_session();
        self.set_conn(ConnState::AuthFailed);
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::SignIn {
                url,
                token,
                self_signed,
            } => self.sign_in(&url, token.trim(), self_signed),
            Command::SignOut => self.sign_out(),
            Command::Refresh => self.refresh(),
            Command::LoadMore => self.load_more(),
            Command::Delete(id) => self.delete(id),
            Command::ClearAll => self.clear_all(),
            Command::MarkAllRead => self.mark_all_read(),
            Command::SetPaused(paused) => {
                self.paused = paused;
                self.emit(Event::Paused(paused));
            }
            Command::SetMissed(missed) => {
                self.settings.missed = missed;
                self.save_settings();
                self.emit(Event::Settings(self.settings.clone()));
            }
            Command::SetAutostart(enabled) => {
                if in_flatpak() {
                    self.ask_portal_autostart(enabled);
                } else {
                    let result = autostart::set(&self.paths, enabled);
                    self.autostart_set(enabled, result.map_err(|e| e.to_string()));
                }
            }
            Command::SetTrayIcon(icon) => {
                self.settings.tray_icon = icon;
                self.save_settings();
                self.emit(Event::Settings(self.settings.clone()));
            }
            Command::SetTrayPlain(plain) => {
                self.settings.tray_plain = plain;
                self.save_settings();
                self.emit(Event::Settings(self.settings.clone()));
            }
            Command::Shutdown => {}
        }
    }

    /// One request at a time, so that the last choice is also the last request.
    fn ask_portal_autostart(&mut self, enabled: bool) {
        if self.portal_busy {
            self.autostart_next = Some(enabled);
            return;
        }
        self.portal_busy = true;
        let internal = self.internal.clone();
        tokio::spawn(async move {
            let result = tokio::time::timeout(PORTAL_TIMEOUT, autostart::set_by_portal(enabled))
                .await
                .unwrap_or_else(|_| Err("the desktop did not answer".to_owned()));
            let _ = internal.send(Msg::Autostart(enabled, result));
        });
    }

    fn portal_autostart_done(&mut self, enabled: bool, result: Result<(), String>) {
        self.portal_busy = false;
        match self.autostart_next.take() {
            Some(next) => {
                if result.is_ok() {
                    self.settings.autostart = enabled;
                }
                self.ask_portal_autostart(next);
            }
            None => self.autostart_set(enabled, result),
        }
    }

    fn autostart_set(&mut self, enabled: bool, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.settings.autostart = enabled;
                self.save_settings();
            }
            Err(e) => self.emit(Event::ActionFailed(format!(
                "Cannot change start at login: {e}"
            ))),
        }
        self.emit(Event::Settings(self.settings.clone()));
    }

    /// A known server must still show the remembered certificate. Signing out
    /// forgets it.
    fn trust_for(&self, url: &str, self_signed: bool) -> Trust {
        match &self.settings.certificate {
            _ if !self_signed => Trust::System,
            Some(known) if self.settings.server_url == url => Trust::Pinned(known.clone()),
            _ => Trust::FirstUse,
        }
    }

    fn sign_in(&mut self, url: &str, token: &str, self_signed: bool) {
        self.auth += 1;
        let client = if token.is_empty() {
            Err("Paste a client token".to_owned())
        } else {
            normalize_url(url)
                .and_then(|url| {
                    let trust = self.trust_for(&url, self_signed);
                    Client::new(&url, token, self.timing.request_timeout, trust)
                })
                .map_err(|e| e.to_string())
        };
        let client = match client {
            Ok(client) => client,
            Err(reason) => return self.emit(Event::SignInFailed(reason)),
        };
        let auth = self.auth;
        let token = token.to_owned();
        let internal = self.internal.clone();
        tokio::spawn(async move {
            // Needs a client token; application tokens are rejected.
            let result = client.applications().await.map(drop);
            let _ = internal.send(Msg::Verified(auth, client, token, result));
        });
    }

    fn sign_out(&mut self) {
        self.auth += 1;
        self.token_era += 1;
        self.stop_keyring_retries();
        self.stop_session();
        self.secret_job(|store| Msg::TokenDeleted(store.delete()));
        self.state = State::default();
        if let Err(e) = State::remove(&self.paths) {
            self.emit(Event::ActionFailed(format!(
                "Cannot remove the read state: {e}"
            )));
        }
        self.settings.server_url.clear();
        self.settings.certificate = None;
        self.save_settings();
        self.clear_list();
        self.notifier.close_all();
        self.set_conn(ConnState::SignedOut);
        self.emit_reset();
        self.emit(Event::Settings(self.settings.clone()));
    }

    fn signed_in(&mut self, client: Client) {
        self.token_era += 1;
        self.stop_keyring_retries();
        self.stop_session();
        if self.settings.server_url != client.base() {
            self.state = State::default();
            self.save_state();
        }
        self.settings.server_url = client.base().to_owned();
        self.settings.certificate = client.certificate().map(str::to_owned);
        self.save_settings();
        self.clear_list();
        self.notifier.close_all();
        self.emit_reset();
        self.emit(Event::Settings(self.settings.clone()));
        self.start_session(client);
    }

    fn refresh(&mut self) {
        match (&self.client, &self.conn) {
            (Some(client), ConnState::Online) => {
                if self.refreshing {
                    return;
                }
                self.refreshing = true;
                let client = client.clone();
                let internal = self.internal.clone();
                let (session, seen) = (self.session, self.state.last_seen.unwrap_or(0));
                tokio::spawn(async move {
                    let result = fetch(&client, None).await;
                    let _ = internal.send(Msg::Refreshed(session, seen, result));
                });
            }
            // Do not wait for the backoff.
            (Some(client), ConnState::Offline { .. }) => {
                let client = client.clone();
                self.connect(client);
            }
            (Some(_), _) => {}
            // The keyring was locked, or the token was rejected.
            (None, _) => {
                if !self.settings.server_url.is_empty() {
                    self.read_stored_token();
                }
            }
        }
    }

    fn load_more(&mut self) {
        if self.loading_more {
            return;
        }
        let Some(client) = self.client.clone().filter(|_| self.has_more) else {
            return self.emit(Event::Appended {
                messages: Vec::new(),
                has_more: self.has_more,
            });
        };
        self.loading_more = true;
        let since = self.messages.keys().next().copied();
        let internal = self.internal.clone();
        let (session, revision) = (self.session, self.revision);
        tokio::spawn(async move {
            let result = fetch(&client, since).await;
            let _ = internal.send(Msg::Loaded(session, revision, result));
        });
    }

    fn delete(&mut self, id: i64) {
        let Some(client) = self.client.clone() else {
            return self.emit(Event::ActionFailed("Not signed in".into()));
        };
        let internal = self.internal.clone();
        let session = self.session;
        tokio::spawn(async move {
            let result = client.delete_message(id).await;
            let _ = internal.send(Msg::Deleted(session, id, result));
        });
    }

    fn clear_all(&mut self) {
        let Some(client) = self.client.clone() else {
            return self.emit(Event::ActionFailed("Not signed in".into()));
        };
        let internal = self.internal.clone();
        let session = self.session;
        let ceiling = self.newest().max(self.state.last_seen.unwrap_or(0));
        tokio::spawn(async move {
            let result = client.delete_all().await;
            let _ = internal.send(Msg::Cleared(session, ceiling, result));
        });
    }

    fn newest(&self) -> i64 {
        self.messages.keys().next_back().copied().unwrap_or(0)
    }

    fn mark_all_read(&mut self) {
        if self.state.last_seen.is_none() {
            return;
        }
        let newest = self.newest().max(self.state.last_seen.unwrap_or(0));
        self.state.last_read = Some(newest);
        self.save_state();
        self.unread.clear();
        self.emit(Event::AllRead);
        self.emit_unread();
    }

    /// Reports a failed server action. A rejected token ends the session.
    fn failed(&mut self, what: &str, error: &ApiError) {
        self.emit(Event::ActionFailed(format!("{what}: {error}")));
        if *error == ApiError::Auth {
            self.auth_failed();
        }
    }

    fn message(&mut self, message: Msg) {
        match message {
            Msg::StoredToken(era, result) => {
                self.reading_token = false;
                if era == self.token_era {
                    match result {
                        Ok(token) => self.stored_token(token),
                        Err(e) => self.keyring_failed(&e),
                    }
                }
            }
            Msg::Verified(auth, client, token, result) if auth == self.auth => match result {
                Ok(()) => self.secret_job(move |store| {
                    Msg::TokenSaved(auth, client, store.set(&token))
                }),
                // Only here, because later it would more likely be an attack.
                Err(ApiError::UnknownIssuer) => self.emit(Event::SignInFailed(
                    "The server's certificate is self-signed or from an unknown issuer. If \
                     this is your own server, tick \"Accept a self-signed certificate\"."
                        .into(),
                )),
                Err(e) => self.emit(Event::SignInFailed(e.to_string())),
            },
            Msg::TokenSaved(auth, client, result) if auth == self.auth => match result {
                Ok(()) => self.signed_in(client),
                Err(e) => self.emit(Event::SignInFailed(e.to_string())),
            },
            Msg::TokenDeleted(Err(e)) => {
                self.emit(Event::ActionFailed(format!("Cannot forget the token: {e}")));
            }
            Msg::Connection(link, message) if link == self.link => {
                self.connection_message(message);
            }
            Msg::Refreshed(session, seen, result) if session == self.session => {
                self.refreshing = false;
                match result {
                    Ok(fetched) => self.refreshed(seen, fetched),
                    Err(e) => self.failed("Cannot refresh", &e),
                }
            }
            Msg::Loaded(session, revision, result) if session == self.session => {
                self.loading_more = false;
                match result {
                    Ok(fetched) => self.loaded(revision, fetched),
                    Err(e) => self.failed("Cannot load older messages", &e),
                }
            }
            Msg::Deleted(session, id, result) if session == self.session => match result {
                Ok(()) => {
                    self.deleted.insert(id);
                    self.messages.remove(&id);
                    self.unread.remove(&id);
                    self.notifier.close(id);
                    self.emit(Event::Removed(id));
                    self.emit_unread();
                }
                Err(e) => self.failed("Cannot delete the message", &e),
            },
            Msg::Autostart(enabled, result) => self.portal_autostart_done(enabled, result),
            Msg::Cleared(session, ceiling, result) if session == self.session => match result {
                Ok(()) => {
                    let newer = self.messages.split_off(&ceiling.saturating_add(1));
                    let gone = std::mem::replace(&mut self.messages, newer);
                    self.deleted.extend(gone.into_keys());
                    self.cleared_through = self.cleared_through.max(ceiling);
                    self.unread.retain(|id| *id > ceiling);
                    self.has_more = false;
                    self.notifier.close_all();
                    self.emit_reset();
                    // Messages that arrived meanwhile may or may not be gone.
                    if !self.messages.is_empty() {
                        self.refresh();
                    }
                }
                Err(e) => self.failed("Cannot delete the messages", &e),
            },
            Msg::Clicked(NotifyAction {
                click_url,
                activation_token,
            }) => self.emit(match click_url {
                Some(url) => Event::OpenUrl {
                    url,
                    activation_token,
                },
                None => Event::OpenList { activation_token },
            }),
            // Outdated results.
            _ => {}
        }
    }

    fn connection_message(&mut self, message: ConnMsg) {
        match message {
            ConnMsg::Connecting => self.set_conn(ConnState::Connecting),
            ConnMsg::Opened(reply) => {
                let floor = self
                    .state
                    .last_seen
                    .map(|seen| seen.min(self.state.last_read.unwrap_or(seen)));
                let _ = reply.send(floor);
            }
            ConnMsg::Backlog(fetched) => {
                self.backlog(fetched);
                self.set_conn(ConnState::Online);
            }
            ConnMsg::Apps(apps) => self.set_apps(apps),
            ConnMsg::Message(message) => self.live(message),
            ConnMsg::Offline(reason) => self.set_conn(ConnState::Offline { reason }),
            ConnMsg::AuthFailed => self.auth_failed(),
        }
    }

    fn set_apps(&mut self, apps: Vec<Application>) {
        self.apps = apps.into_iter().map(|a| (a.id, a)).collect();
    }

    /// Handles a server whose newest ID went backwards.
    fn lower_marks(&mut self, newest: i64) {
        self.state.last_seen = Some(newest);
        self.state.last_read = Some(self.state.last_read.unwrap_or(newest).min(newest));
    }

    /// Forgets deletions, since a reset server may use the IDs again. Call it
    /// only after the fetched page was filtered.
    fn forget_deletions(&mut self) {
        self.deleted.clear();
        self.cleared_through = 0;
    }

    fn is_gone(&self, id: i64) -> bool {
        id <= self.cleared_through || self.deleted.contains(&id)
    }

    /// The first fetch of a connection.
    fn backlog(&mut self, fetched: Fetched) {
        self.set_apps(fetched.apps);
        let page = fetched.page;
        let newest = page.messages.iter().map(|m| m.id).max().unwrap_or(0);
        let reset = self.state.last_seen.is_some_and(|seen| newest < seen);
        match self.state.last_seen {
            // First sign-in: nothing is old news.
            None => {
                self.state.last_seen = Some(newest);
                self.state.last_read = Some(newest);
            }
            Some(seen) if newest < seen => self.lower_marks(newest),
            Some(_) => {}
        }
        let seen = self.state.last_seen.unwrap_or(newest);
        let read = self.state.last_read.unwrap_or(seen);

        let old = std::mem::take(&mut self.messages);
        let cleared = page.messages.iter().any(|m| m.id <= self.cleared_through);
        self.messages = page
            .messages
            .into_iter()
            .filter(|m| !self.is_gone(m.id))
            .map(|m| (m.id, m))
            .collect();
        self.has_more = page.has_more && !cleared;
        if reset {
            self.forget_deletions();
        }
        self.close_vanished(&old);

        self.unread = self
            .messages
            .keys()
            .copied()
            .filter(|id| *id > read)
            .collect();
        let missed: Vec<Message> = self
            .messages
            .values()
            .filter(|m| m.id > seen)
            .cloned()
            .collect();
        // Older missed messages exist if paging stopped above the last seen one.
        let capped = self.has_more && self.messages.keys().next().is_some_and(|id| *id > seen);
        self.state.last_seen = Some(seen.max(newest));
        self.save_state();
        self.emit_reset();
        self.notify_missed(&missed, capped);
    }

    /// Closes notifications of messages deleted elsewhere.
    fn close_vanished(&self, old: &BTreeMap<i64, Message>) {
        let oldest = self.messages.keys().next().copied().unwrap_or(i64::MAX);
        for id in old.keys() {
            if !self.messages.contains_key(id) && (!self.has_more || *id >= oldest) {
                self.notifier.close(*id);
            }
        }
    }

    fn refreshed(&mut self, seen_at_start: i64, fetched: Fetched) {
        self.set_apps(fetched.apps);
        let page = fetched.page;
        let newest = page.messages.iter().map(|m| m.id).max().unwrap_or(0);
        let oldest = page.messages.iter().map(|m| m.id).min().unwrap_or(i64::MAX);
        // Messages from the stream that are newer than this page stay.
        let arrived = self
            .messages
            .split_off(&newest.max(seen_at_start).saturating_add(1));
        let old = std::mem::take(&mut self.messages);
        let reset = newest < seen_at_start;
        if reset {
            self.lower_marks(arrived.keys().next_back().copied().unwrap_or(newest));
        }
        let seen = if reset {
            newest
        } else {
            self.state.last_seen.unwrap_or(newest)
        };
        let read = self.state.last_read.unwrap_or(seen);
        let mut missed: Vec<Message> = page
            .messages
            .iter()
            .filter(|m| m.id > seen && !self.is_gone(m.id))
            .cloned()
            .collect();
        missed.sort_by_key(|m| m.id);

        let cleared = page.messages.iter().any(|m| m.id <= self.cleared_through);
        self.messages = page
            .messages
            .into_iter()
            .filter(|m| !self.is_gone(m.id))
            .map(|m| (m.id, m))
            .collect();
        self.messages.extend(arrived);
        self.has_more = page.has_more && !cleared;
        if reset {
            self.forget_deletions();
        }
        self.close_vanished(&old);

        // Unread messages older than the page are kept in the count.
        let has_more = self.has_more;
        self.unread.retain(|id| has_more && *id < oldest);
        self.unread
            .extend(self.messages.keys().copied().filter(|id| *id > read));

        self.state.last_seen = Some(self.state.last_seen.unwrap_or(0).max(newest));
        self.save_state();
        self.emit_reset();
        // These arrived while online; the missed policy does not apply.
        if !self.paused {
            for message in &missed {
                self.notify(&self.view(message));
            }
        }
    }

    fn loaded(&mut self, revision: u64, fetched: Fetched) {
        if revision != self.revision {
            // The list was replaced meanwhile; this page would leave a gap.
            return self.emit(Event::Appended {
                messages: Vec::new(),
                has_more: self.has_more,
            });
        }
        self.set_apps(fetched.apps);
        self.has_more = fetched.page.has_more;
        let read = self.state.last_read.unwrap_or(i64::MAX);
        let mut added = BTreeSet::new();
        for message in fetched.page.messages {
            let id = message.id;
            if self.is_gone(id) || self.messages.contains_key(&id) {
                continue;
            }
            if id > read {
                self.unread.insert(id);
            }
            self.messages.insert(id, message);
            added.insert(id);
        }
        let messages = added
            .iter()
            .rev()
            .filter_map(|id| self.messages.get(id))
            .map(|m| self.view(m))
            .collect();
        self.emit(Event::Appended {
            messages,
            has_more: self.has_more,
        });
        self.emit_unread();
    }

    /// A message from the stream.
    fn live(&mut self, message: Message) {
        let id = message.id;
        if self.messages.contains_key(&id) || self.is_gone(id) {
            return;
        }
        self.unread.insert(id);
        let view = self.view(&message);
        self.state.last_seen = Some(self.state.last_seen.unwrap_or(0).max(id));
        self.save_state();
        if !self.paused {
            self.notify(&view);
        }
        self.messages.insert(id, message);
        self.emit(Event::Added(view));
        if self.messages.len() > MAX_LIVE
            && let Some((oldest, _)) = self.messages.pop_first()
        {
            self.emit(Event::Removed(oldest));
            // It can be loaded again.
            self.has_more = true;
            self.emit(Event::Appended {
                messages: Vec::new(),
                has_more: true,
            });
        }
        self.emit_unread();
    }

    fn notify(&self, view: &MessageView) {
        if let Some(urgency) = urgency(view.priority) {
            self.notifier.show(Notification {
                message_id: Some(view.id),
                title: view.title.clone(),
                body: view.plain.clone(),
                urgency,
                click_url: view.click_url.clone(),
            });
        }
    }

    /// `missed` is in ID order.
    fn notify_missed(&self, missed: &[Message], capped: bool) {
        if self.paused || self.settings.missed == MissedPolicy::None {
            return;
        }
        let counted: Vec<&Message> = missed.iter().filter(|m| m.priority > 0).collect();
        let Some(highest) = counted.iter().map(|m| m.priority).max() else {
            return;
        };
        if self.settings.missed == MissedPolicy::Smart && counted.len() <= SMART_LIMIT && !capped {
            for message in counted {
                self.notify(&self.view(message));
            }
            return;
        }
        let title = match (counted.len(), capped) {
            (n, true) => format!("{n}+ new messages"),
            (1, false) => "1 new message".to_owned(),
            (n, false) => format!("{n} new messages"),
        };
        if let Some(urgency) = urgency(highest) {
            self.notifier.show(Notification {
                message_id: None,
                title,
                body: String::new(),
                urgency,
                click_url: None,
            });
        }
    }
}

fn urgency(priority: i64) -> Option<Urgency> {
    match priority {
        ..=0 => None,
        1..=3 => Some(Urgency::Low),
        4..=7 => Some(Urgency::Normal),
        _ => Some(Urgency::Critical),
    }
}

/// One page of messages with the current applications.
async fn fetch(client: &Client, since: Option<i64>) -> Result<Fetched, ApiError> {
    let page = client.messages(PAGE_SIZE, since).await?;
    let apps = client.applications().await?;
    Ok(Fetched { page, apps })
}

/// Page 1, then older pages until `floor` or [`MAX_BACKLOG`] is reached.
async fn fetch_backlog(client: &Client, floor: Option<i64>) -> Result<Fetched, ApiError> {
    let mut page = client.messages(PAGE_SIZE, None).await?;
    while let Some(floor) = floor {
        let Some(oldest) = page.messages.iter().map(|m| m.id).min() else {
            break;
        };
        let room = MAX_BACKLOG.saturating_sub(page.messages.len());
        if !page.has_more || oldest <= floor || room == 0 {
            break;
        }
        let limit = PAGE_SIZE.min(u32::try_from(room).unwrap_or(PAGE_SIZE));
        let mut next = client.messages(limit, Some(oldest)).await?;
        next.messages.retain(|m| m.id < oldest);
        page.has_more = next.has_more && !next.messages.is_empty();
        page.messages.append(&mut next.messages);
    }
    // Fetched last, so that it covers the applications of all messages.
    let apps = client.applications().await?;
    Ok(Fetched { page, apps })
}

struct Link {
    internal: mpsc::UnboundedSender<Msg>,
    id: u64,
}

impl Link {
    fn send(&self, message: ConnMsg) {
        let _ = self.internal.send(Msg::Connection(self.id, message));
    }
}

/// A random delay between half of `delay` and `delay`.
fn jitter(delay: Duration) -> Duration {
    let random = getrandom::u32().unwrap_or(u32::MAX);
    let half = delay / 2;
    half + half.mul_f64(f64::from(random) / f64::from(u32::MAX))
}

/// Keeps one stream connection alive until the token is rejected.
async fn connection(client: Client, link: Link, timing: Timing) {
    let mut delay = timing.backoff_min;
    loop {
        link.send(ConnMsg::Connecting);
        let mut online_since = None;
        let error = match stream(&client, &link, timing, &mut online_since).await {
            Err(ApiError::Auth) => return link.send(ConnMsg::AuthFailed),
            Err(error) => error,
        };
        link.send(ConnMsg::Offline(error.to_string()));
        if online_since.is_some_and(|t: Instant| t.elapsed() >= timing.stable_after) {
            delay = timing.backoff_min;
        }
        sleep(jitter(delay)).await;
        delay = (delay * 2).min(timing.backoff_max);
    }
}

fn lost(why: impl fmt::Display) -> ApiError {
    ApiError::Network(why.to_string())
}

/// Runs one connection. Returns only when it ends.
async fn stream(
    client: &Client,
    link: &Link,
    timing: Timing,
    online_since: &mut Option<Instant>,
) -> Result<std::convert::Infallible, ApiError> {
    // The websocket opens before page 1 is read, which leaves no gap.
    let mut socket = client.connect().await?;
    let (reply, floor) = oneshot::channel();
    link.send(ConnMsg::Opened(reply));
    let floor = floor.await.map_err(|_| lost("stopped"))?;
    let fetched = fetch_backlog(client, floor).await?;
    let mut known: HashSet<i64> = fetched.apps.iter().map(|a| a.id).collect();
    link.send(ConnMsg::Backlog(fetched));
    *online_since = Some(Instant::now());

    let mut ping = interval_at(Instant::now() + timing.ping_every, timing.ping_every);
    let mut last_frame = Instant::now();
    loop {
        tokio::select! {
            biased;
            frame = socket.next() => {
                let frame = frame.ok_or_else(|| lost("the server closed the connection"))?
                    .map_err(lost)?;
                last_frame = Instant::now();
                let text = match frame {
                    Frame::Text(text) => text,
                    Frame::Close(_) => return Err(lost("the server closed the connection")),
                    _ => continue,
                };
                // A malformed message is skipped.
                let Ok(message) = serde_json::from_str::<Message>(&text) else {
                    continue;
                };
                if !known.contains(&message.appid) {
                    match client.applications().await {
                        Ok(apps) => {
                            known = apps.iter().map(|a| a.id).collect();
                            // Also remembers deleted applications.
                            known.insert(message.appid);
                            link.send(ConnMsg::Apps(apps));
                        }
                        Err(ApiError::Auth) => return Err(ApiError::Auth),
                        Err(_) => {}
                    }
                    last_frame = Instant::now();
                }
                link.send(ConnMsg::Message(message));
            }
            () = sleep_until(last_frame + timing.dead_after) => {
                return Err(lost("no answer from the server"));
            }
            _ = ping.tick() => {
                timeout(timing.dead_after, socket.send(Frame::Ping(Default::default())))
                    .await
                    .map_err(|_| lost("no answer from the server"))?
                    .map_err(lost)?;
            }
        }
    }
}
