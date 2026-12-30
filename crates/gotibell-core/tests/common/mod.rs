//! An in-process mock Gotify server, fakes and an engine harness.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::ws::{Message as Frame, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State as AxumState};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use gotibell_core::notify::ActionHandler;
use gotibell_core::{
    Command, ConnState, EngineHandle, Event, MessageView, Notification, Notifier, Paths,
    SecretError, SecretStore, Settings, State, Timing, spawn_with_timing,
};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;
use tokio_rustls::rustls::server::{ClientHello, ResolvesServerCert};
use tokio_rustls::rustls::sign::CertifiedKey;
use tokio_rustls::rustls::{ServerConfig, crypto::aws_lc_rs};

pub const TOKEN: &str = "Csecrettoken123";
const WAIT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub enum Push {
    Text(String),
    Drop,
}

#[derive(Default)]
pub struct Data {
    pub messages: BTreeMap<i64, Value>,
    pub apps: Vec<Value>,
    /// Every request as (method and URI, token header).
    pub requests: Vec<(String, Option<String>)>,
    pub reject: bool,
    pub fail_delete: bool,
    pub redirect: Option<String>,
    /// Extra bytes in every message list.
    pub padding: usize,
    /// The stream stops reading, so pings stay unanswered.
    pub mute: bool,
    pub connections: u32,
    /// Delays message lists (built first, so they go stale) and deletions.
    pub delay: Duration,
    pub pages_built: u32,
    /// Deletions are confirmed but the message stays, like a stale page.
    pub keep_deleted: bool,
    pub refuse_stream: bool,
    /// When each stream request arrived.
    pub stream_requests: Vec<Instant>,
    /// Runs once when page 1 is next requested, before and after the page is built.
    pub during_fetch: Option<(Value, Value)>,
}

#[derive(Clone)]
struct Shared {
    data: Arc<Mutex<Data>>,
    push: broadcast::Sender<Push>,
}

pub struct Server {
    shared: Shared,
    pub url: String,
    _runtime: tokio::runtime::Runtime,
}

pub fn message(id: i64, priority: i64) -> Value {
    json!({
        "id": id, "appid": 1, "title": format!("title {id}"), "message": format!("body {id}"),
        "priority": priority, "date": "2026-12-28T10:00:00Z"
    })
}

fn guard(shared: &Shared, method: &str, uri: &Uri, headers: &HeaderMap) -> Option<Response> {
    let key = headers
        .get("x-gotify-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let mut data = shared.data.lock().unwrap();
    data.requests.push((format!("{method} {uri}"), key.clone()));
    if let Some(target) = &data.redirect {
        let location = format!("{target}{}", uri.path());
        return Some((StatusCode::FOUND, [(header::LOCATION, location)]).into_response());
    }
    (data.reject || key.as_deref() != Some(TOKEN)).then(|| StatusCode::UNAUTHORIZED.into_response())
}

async fn stream(
    AxumState(shared): AxumState<Shared>,
    uri: Uri,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if let Some(refusal) = guard(&shared, "GET", &uri, &headers) {
        return refusal;
    }
    {
        let mut data = shared.data.lock().unwrap();
        data.stream_requests.push(Instant::now());
        if data.refuse_stream {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    }
    let receiver = shared.push.subscribe();
    shared.data.lock().unwrap().connections += 1;
    upgrade.on_upgrade(move |socket| serve_stream(socket, receiver, shared))
}

async fn serve_stream(
    mut socket: WebSocket,
    mut pushes: broadcast::Receiver<Push>,
    shared: Shared,
) {
    loop {
        let mute = shared.data.lock().unwrap().mute;
        tokio::select! {
            push = pushes.recv() => match push {
                Ok(Push::Text(text)) => {
                    if socket.send(Frame::Text(text.into())).await.is_err() {
                        return;
                    }
                }
                _ => return,
            },
            // Reading answers pings.
            frame = socket.recv(), if !mute => {
                if !matches!(frame, Some(Ok(_))) {
                    return;
                }
            }
            () = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
    }
}

async fn list(
    AxumState(shared): AxumState<Shared>,
    Query(query): Query<HashMap<String, i64>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Some(refusal) = guard(&shared, "GET", &uri, &headers) {
        return refusal;
    }
    let since = query.get("since").copied().unwrap_or(0);
    let limit = query.get("limit").copied().unwrap_or(100) as usize;
    let (body, delay) = build_page(&shared, since, limit);
    tokio::time::sleep(delay).await;
    axum::Json(body).into_response()
}

fn build_page(shared: &Shared, since: i64, limit: usize) -> (Value, Duration) {
    let mut data = shared.data.lock().unwrap();
    let hook = if since == 0 {
        data.during_fetch.take()
    } else {
        None
    };
    if let Some((included, _)) = &hook {
        data.messages
            .insert(included["id"].as_i64().unwrap(), included.clone());
        let _ = shared.push.send(Push::Text(included.to_string()));
    }
    let mut older = data
        .messages
        .iter()
        .rev()
        .filter(|(id, _)| since == 0 || **id < since)
        .map(|(_, m)| m.clone());
    let messages: Vec<Value> = older.by_ref().take(limit).collect();
    let next = older.next().map(|_| "http://ignored.invalid/next");
    let body = json!({"messages": messages, "paging": {"size": messages.len(), "next": next}});
    drop(older);
    if let Some((_, late)) = hook {
        data.messages
            .insert(late["id"].as_i64().unwrap(), late.clone());
        let _ = shared.push.send(Push::Text(late.to_string()));
    }
    let mut body = body;
    if data.padding > 0 {
        body["padding"] = Value::from("x".repeat(data.padding));
    }
    data.pages_built += 1;
    (body, data.delay)
}

async fn applications(
    AxumState(shared): AxumState<Shared>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Some(refusal) = guard(&shared, "GET", &uri, &headers) {
        return refusal;
    }
    axum::Json(shared.data.lock().unwrap().apps.clone()).into_response()
}

fn remove(shared: &Shared, id: Option<i64>) -> Response {
    let mut data = shared.data.lock().unwrap();
    if data.fail_delete {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    match id {
        _ if data.keep_deleted => {}
        Some(id) => {
            data.messages.remove(&id);
        }
        None => data.messages.clear(),
    }
    StatusCode::OK.into_response()
}

async fn delete_one(
    AxumState(shared): AxumState<Shared>,
    Path(id): Path<i64>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Some(refusal) = guard(&shared, "DELETE", &uri, &headers) {
        return refusal;
    }
    let delay = shared.data.lock().unwrap().delay;
    tokio::time::sleep(delay).await;
    remove(&shared, Some(id))
}

async fn delete_all(
    AxumState(shared): AxumState<Shared>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    guard(&shared, "DELETE", &uri, &headers).unwrap_or_else(|| remove(&shared, None))
}

impl Server {
    pub fn start() -> Self {
        Self::start_at("")
    }

    /// Serves the API below `prefix`.
    pub fn start_at(prefix: &str) -> Self {
        let shared = Shared {
            data: Arc::new(Mutex::new(Data {
                apps: vec![json!({"id": 1, "name": "App One", "image": "image/one.png"})],
                ..Data::default()
            })),
            push: broadcast::channel(256).0,
        };
        let api = Router::new()
            .route("/stream", get(stream))
            .route("/message", get(list).delete(delete_all))
            .route("/message/{id}", delete(delete_one))
            .route("/application", get(applications));
        let router = if prefix.is_empty() {
            api
        } else {
            Router::new().nest(prefix, api)
        };
        let router = router.with_state(shared.clone());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let url = format!("http://{}{prefix}", listener.local_addr().unwrap());
        runtime.spawn(async move { axum::serve(listener, router).await });
        Self {
            shared,
            url,
            _runtime: runtime,
        }
    }

    pub fn data<R>(&self, f: impl FnOnce(&mut Data) -> R) -> R {
        f(&mut self.shared.data.lock().unwrap())
    }

    /// Stores messages without telling the stream.
    pub fn store(&self, messages: impl IntoIterator<Item = Value>) {
        self.data(|d| {
            for m in messages {
                d.messages.insert(m["id"].as_i64().unwrap(), m);
            }
        });
    }

    /// Stores a message and sends it over the stream.
    pub fn post(&self, message: Value) {
        self.store([message.clone()]);
        self.push(Push::Text(message.to_string()));
    }

    pub fn push(&self, push: Push) {
        let _ = self.shared.push.send(push);
    }

    pub fn count(&self, request: &str) -> usize {
        self.data(|d| {
            d.requests
                .iter()
                .filter(|(r, _)| r.starts_with(request))
                .count()
        })
    }
}

#[derive(Default)]
pub struct FakeSecrets {
    pub token: Mutex<Option<String>>,
    pub broken: Mutex<bool>,
    pub reads: AtomicU32,
}

impl FakeSecrets {
    fn check(&self) -> Result<(), SecretError> {
        if *self.broken.lock().unwrap() {
            Err(SecretError("The system keyring is locked".into()))
        } else {
            Ok(())
        }
    }
}

impl SecretStore for FakeSecrets {
    fn get(&self) -> Result<Option<String>, SecretError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.check()?;
        Ok(self.token.lock().unwrap().clone())
    }
    fn set(&self, token: &str) -> Result<(), SecretError> {
        self.check()?;
        *self.token.lock().unwrap() = Some(token.to_owned());
        Ok(())
    }
    fn delete(&self) -> Result<(), SecretError> {
        self.check()?;
        *self.token.lock().unwrap() = None;
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeNotifier {
    pub shown: Mutex<Vec<Notification>>,
    pub closed: Mutex<Vec<i64>>,
    pub closed_all: AtomicU32,
    pub handler: Mutex<Option<ActionHandler>>,
}

impl Notifier for FakeNotifier {
    fn set_action_handler(&self, handler: ActionHandler) {
        *self.handler.lock().unwrap() = Some(handler);
    }
    fn show(&self, notification: Notification) {
        self.shown.lock().unwrap().push(notification);
    }
    fn close(&self, message_id: i64) {
        self.closed.lock().unwrap().push(message_id);
    }
    fn close_all(&self) {
        self.closed_all.fetch_add(1, Ordering::SeqCst);
    }
}

impl FakeNotifier {
    pub fn shown(&self) -> Vec<Notification> {
        self.shown.lock().unwrap().clone()
    }

    pub fn closed_all(&self) -> u32 {
        self.closed_all.load(Ordering::SeqCst)
    }

    pub fn ids(&self) -> Vec<Option<i64>> {
        self.shown().iter().map(|n| n.message_id).collect()
    }
}

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "gotibell-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    pub fn paths(&self) -> Paths {
        Paths::new(
            self.0.join("config"),
            self.0.join("state"),
            self.0.join("autostart"),
        )
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn timing() -> Timing {
    Timing {
        backoff_min: Duration::from_millis(20),
        backoff_max: Duration::from_millis(80),
        stable_after: Duration::from_secs(5),
        ping_every: Duration::from_millis(100),
        dead_after: Duration::from_millis(600),
        request_timeout: Duration::from_secs(5),
    }
}

/// A new self-signed certificate, for another host name than the tests use.
pub fn certificate() -> CertifiedKey {
    let made = rcgen::generate_simple_self_signed(["elsewhere.example".to_owned()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
    CertifiedKey::new(
        vec![made.cert.der().clone()],
        aws_lc_rs::sign::any_supported_type(&key).unwrap(),
    )
}

/// The same certificate as `known`, from someone who does not have its key.
pub fn stolen(known: &CertifiedKey) -> CertifiedKey {
    CertifiedKey::new(known.cert.clone(), certificate().key)
}

#[derive(Debug)]
struct Shown(Mutex<Arc<CertifiedKey>>);

impl ResolvesServerCert for Shown {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.lock().unwrap().clone())
    }
}

/// HTTPS in front of a [`Server`].
pub struct Https {
    pub url: String,
    shown: Arc<Shown>,
    drop_all: broadcast::Sender<()>,
    _runtime: tokio::runtime::Runtime,
}

impl Https {
    pub fn start(server: &Server, key: CertifiedKey) -> Self {
        let shown = Arc::new(Shown(Mutex::new(Arc::new(key))));
        let mut config = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(shown.clone());
        // Every connection must show a certificate.
        config.send_tls13_tickets = 0;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let target = server.url.trim_start_matches("http://").to_owned();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let url = format!("https://{}", listener.local_addr().unwrap());
        let drop_all = broadcast::channel(1).0;
        let drops = drop_all.clone();
        runtime.spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (acceptor, target, mut dropped) =
                    (acceptor.clone(), target.clone(), drops.subscribe());
                tokio::spawn(async move {
                    let Ok(mut client) = acceptor.accept(client).await else {
                        return;
                    };
                    let mut server = tokio::net::TcpStream::connect(target).await.unwrap();
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut client, &mut server) => {}
                        _ = dropped.recv() => {}
                    }
                });
            }
        });
        Self {
            url,
            shown,
            drop_all,
            _runtime: runtime,
        }
    }

    /// Shows another certificate and closes all connections.
    pub fn show(&self, key: CertifiedKey) {
        *self.shown.0.lock().unwrap() = Arc::new(key);
        let _ = self.drop_all.send(());
    }
}

/// What a test sets up before the engine starts.
pub struct Setup {
    pub timing: Timing,
    pub dir: Arc<TempDir>,
    pub secrets: Arc<FakeSecrets>,
    pub notifier: Arc<FakeNotifier>,
}

impl Setup {
    pub fn new() -> Self {
        Self {
            timing: timing(),
            dir: Arc::new(TempDir::new()),
            secrets: Arc::default(),
            notifier: Arc::default(),
        }
    }

    /// Looks like a restart after an earlier sign-in.
    pub fn signed_in(server: &Server, settings: Settings, last_seen: i64, last_read: i64) -> Self {
        let setup = Self::new();
        let paths = setup.dir.paths();
        Settings {
            server_url: server.url.clone(),
            ..settings
        }
        .save(&paths)
        .unwrap();
        State {
            last_seen: Some(last_seen),
            last_read: Some(last_read),
        }
        .save(&paths)
        .unwrap();
        *setup.secrets.token.lock().unwrap() = Some(TOKEN.into());
        setup
    }

    pub fn start(self) -> Harness {
        let (sender, events) = mpsc::channel();
        let sender = Mutex::new(sender);
        let engine = spawn_with_timing(
            self.dir.paths(),
            self.secrets.clone(),
            self.notifier.clone(),
            move |event| {
                let _ = sender.lock().unwrap().send(event);
            },
            self.timing,
        );
        Harness {
            engine,
            events,
            log: Vec::new(),
            secrets: self.secrets,
            notifier: self.notifier,
            dir: self.dir,
        }
    }
}

pub struct Harness {
    pub engine: EngineHandle,
    events: mpsc::Receiver<Event>,
    pub log: Vec<Event>,
    pub secrets: Arc<FakeSecrets>,
    pub notifier: Arc<FakeNotifier>,
    pub dir: Arc<TempDir>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.engine.send(Command::Shutdown);
        self.engine.join();
    }
}

impl Harness {
    /// Starts an engine and signs in to `server`.
    pub fn sign_in(server: &Server) -> Self {
        let mut harness = Setup::new().start();
        harness.engine.send(Command::SignIn {
            url: server.url.clone(),
            token: TOKEN.into(),
            self_signed: false,
        });
        harness.online();
        harness
    }

    /// Stops the engine and returns what a new one needs.
    pub fn stop(self) -> Setup {
        Setup {
            timing: timing(),
            dir: self.dir.clone(),
            secrets: self.secrets.clone(),
            notifier: self.notifier.clone(),
        }
    }

    pub fn wait<R>(&mut self, mut matches: impl FnMut(&Event) -> Option<R>) -> R {
        let end = Instant::now() + WAIT;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let event = self
                .events
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("expected event did not arrive; got {:#?}", self.log));
            self.log.push(event.clone());
            if let Some(result) = matches(&event) {
                return result;
            }
        }
    }

    pub fn expect(&mut self, wanted: Event) {
        self.wait(|e| (*e == wanted).then_some(()));
    }

    pub fn online(&mut self) {
        self.expect(Event::State(ConnState::Online));
    }

    pub fn state(&mut self, wanted: ConnState) {
        self.expect(Event::State(wanted));
    }

    /// Lets the engine settle and returns what else it reported.
    pub fn drain(&mut self) -> Vec<Event> {
        let mut new = Vec::new();
        while let Ok(event) = self.events.recv_timeout(Duration::from_millis(250)) {
            self.log.push(event.clone());
            new.push(event);
        }
        new
    }

    pub fn added(&mut self) -> MessageView {
        self.wait(|e| match e {
            Event::Added(view) => Some(view.clone()),
            _ => None,
        })
    }

    pub fn reset(&mut self) -> (Vec<MessageView>, bool) {
        self.wait(|e| match e {
            Event::Reset { messages, has_more } => Some((messages.clone(), *has_more)),
            _ => None,
        })
    }

    pub fn last_reset(&self) -> Vec<MessageView> {
        self.log
            .iter()
            .rev()
            .find_map(|e| match e {
                Event::Reset { messages, .. } => Some(messages.clone()),
                _ => None,
            })
            .expect("no Reset event")
    }

    pub fn last_unread(&self) -> u32 {
        self.log
            .iter()
            .rev()
            .find_map(|e| match e {
                Event::Unread(n) => Some(*n),
                _ => None,
            })
            .expect("no Unread event")
    }

    pub fn stored_state(&self) -> State {
        State::load(&self.dir.paths())
    }
}

pub fn ids(views: &[MessageView]) -> Vec<i64> {
    views.iter().map(|v| v.id).collect()
}
