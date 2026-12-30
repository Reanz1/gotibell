# Gotibell design

Unofficial Gotify client for the Linux system tray. Rust, MIT.
Done: shared core, the KDE app and its packages. Planned: GNOME app and CI.

## Agreed behaviour

- One server. The user pastes a **client token**. No username/password login. Token lives in the system keyring only, never in a file or log.
- System notification by Gotify priority: `<= 0` none, `1-3` low urgency and no sound, `4-7` normal, `>= 8` critical and stays until dismissed.
- Missed messages after being offline, a setting: `smart` (default: up to 5 individually, otherwise one "12 new messages"), `summary` (always one), `none`.
- Unread is tracked locally. The tray icon shows a mark. Opening the list clears it.
- Tray icon, a setting: six shapes, in their own colours (default) or plain in the panel's colour. File names: `<app id>-tray-<shape>[-plain][-unread].svg`.
- List: app icon, title, text, time, Markdown, images, open link, copy, delete, "Clear all" with confirmation. Deleting removes from the server. No search or filters.
- KDE: left click toggles a popup in the tray corner that closes on focus loss. Right click: Settings, Pause notifications, Quit. The list also opens as a normal window.
- "Start at login" is ticked on the first-run screen and can be turned off.
- Colours, fonts and icons come from the desktop theme. No hard-coded colours.

## Layout

    Cargo.toml                  workspace
    crates/gotibell-core/       everything without a UI toolkit; reused by the GNOME app
    crates/gotibell-kde/        cxx-qt binary `gotibell-kde` and its QML

`gotibell_core::APP_ID` is the single definition of the application ID. It is `io.github.reanz1.gotibell`, so that app stores can check it against this repository.

## Core modules

| File | Responsibility |
|---|---|
| `model.rs` | `Message`, `Application`, `MessageView`, extras parsing |
| `render.rs` | Markdown to safe HTML, plain text, extracted images, URL allow-list |
| `config.rs` | `Paths`, `Settings` (config dir), `State` (state dir), atomic writes, mode 0600 |
| `secrets.rs` | `SecretStore` trait, `Keyring` implementation using `oo7` |
| `api.rs` | HTTP client and websocket connect |
| `tls.rs` | Remembers and checks a self-signed certificate |
| `notify.rs` | `Notifier` trait, `DesktopNotifier` over zbus |
| `engine.rs` | Background thread with a tokio runtime; owns all state |
| `tray.rs` | `ksni` tray item |
| `autostart.rs` | XDG autostart file, or the background portal inside Flatpak |
| `instance.rs` | Single instance through a D-Bus name; second launch asks the first to show its window |

## Core interface

```rust
pub const APP_ID: &str;

pub struct MessageView {
    pub id: i64,
    pub title: String,          // falls back to the app name when empty
    pub html: String,           // safe HTML subset
    pub plain: String,          // for copy and notifications
    pub images: Vec<String>,    // http/https only; bigImageUrl first, then Markdown images
    pub click_url: Option<String>,
    pub app_name: String,
    pub icon_url: Option<String>,
    pub date: String,           // RFC 3339 as sent by the server
    pub priority: i64,
    pub unread: bool,
}

pub enum MissedPolicy { Smart, Summary, None }          // serde: "smart" | "summary" | "none"
pub struct Settings { pub server_url: String, pub certificate: Option<String>, pub missed: MissedPolicy, pub autostart: bool, pub tray_icon: TrayIcon, pub tray_plain: bool }

pub enum ConnState { SignedOut, Connecting, Online, Offline { reason: String }, AuthFailed }

pub enum Command {
    SignIn { url: String, token: String, self_signed: bool },
    SignOut,                    // forgets token, server and local state; does not revoke the token
    Refresh,                    // re-read page 1, because the stream does not report deletions
    LoadMore,
    Delete(i64),
    ClearAll,
    MarkAllRead,
    SetPaused(bool),            // not saved across restarts
    SetMissed(MissedPolicy),
    SetAutostart(bool),
    SetTrayIcon(TrayIcon),
    SetTrayPlain(bool),
    Shutdown,
}

pub enum Event {
    State(ConnState),
    SignInFailed(String),       // human-readable
    Reset { messages: Vec<MessageView>, has_more: bool },
    Added(MessageView),         // newest first
    Appended { messages: Vec<MessageView>, has_more: bool },
    Removed(i64),
    AllRead,
    Unread(u32),
    Paused(bool),
    Settings(Settings),
    ActionFailed(String),
    OpenList { activation_token: Option<String> },
    OpenUrl { url: String, activation_token: Option<String> },
}

pub fn spawn(paths: Paths, secrets: Arc<dyn SecretStore>, notifier: Arc<dyn Notifier>,
             on_event: impl Fn(Event) + Send + Sync + 'static) -> EngineHandle;
impl EngineHandle { pub fn send(&self, cmd: Command); }   // Clone, never blocks
```

## Rules that are easy to get wrong

1. **Token.** Sent only in the `X-Gotify-Key` header, never in a URL. Redirects are not followed, because a custom header would go to the new host. A redirect gives an error that names the target. `Debug` output and errors must not contain the token.
2. **Server URL.** Missing scheme means `https://`. Trailing slashes are trimmed. A sub-path (`https://host/gotify`) is kept. `ws`/`wss` is derived from it. Only http and https are accepted.
3. **TLS** trusts the system certificate store, so private CAs installed on the system work. With "Accept a self-signed certificate" at sign-in, the first certificate decides: if the system does not trust it, its fingerprint is stored in the settings and only that one is accepted; otherwise the system store stays in charge (`tls.rs`). The image loader in `app.cpp` uses the same fingerprint, for the Gotify server only. Signing out forgets it.
4. **Connect order.** Open the websocket first, then fetch page 1, then process. This leaves no gap. Deduplicate by ID.
5. **First sign-in** never notifies for old messages: last seen and last read become the newest ID.
6. **Missed messages** are those with ID above `last_seen`. Page back until reached, at most 500 messages. Priority `<= 0` is not counted. A summary uses the highest priority among them.
7. **Server reset.** If the newest ID on the server is below `last_seen`, lower `last_seen` and `last_read` to it.
8. **Paused** suppresses notifications only. Messages still arrive and count as unread. Resuming does not replay them.
9. **Reconnect** with backoff from 1 s to 60 s with jitter; reset after a connection has been stable. HTTP 401/403 stops retrying and gives `AuthFailed`. Send a ping every 30 s; with no frame for 45 s, treat the connection as dead (covers sleep and network changes).
10. **Untrusted text.** Messages come from arbitrary senders. Raw HTML in Markdown is escaped, not passed through. Links allow `http`, `https`, `mailto`; images allow `http`, `https`. Notification body text is markup-escaped. Plain-text messages keep line breaks.
11. **Delete and Clear all** change the list only after the server confirms. On failure: `ActionFailed`.
12. **Unknown or null fields** in server JSON must not break parsing (`extras`, `priority` and `title` may be missing). One malformed stream message is skipped, not fatal.
13. **Locked or missing keyring** gives a readable error, not a crash.
14. **Size limits.** Any app token holder can send anything, so everything is bounded: 16 MiB per HTTP reply, 4 MiB per websocket message, 64 KiB of text per message (16 KiB shown), 32 nesting levels, 10 images per message, 10 MiB and 20 s per image, which is decoded to at most 1024x1024, 2000 table cells per message, and 1000 messages in the list unless the user loads more. If a page is over the limit, the client asks for fewer messages. A single message over 16 MiB still keeps it offline until someone deletes it on the server. `MessageDelegate.qml` never lays text out at width 0, because one long word would then block the app.
15. **InlineMessage** renders HTML. Pass text that may come from the server through `Backend.toInlineText`.
