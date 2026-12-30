//! HTTP client and websocket connection for one Gotify server.

use std::fmt;
use std::time::Duration;

use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Method, Response, StatusCode, Upgraded, redirect};
use serde::Deserialize;
use serde_json::Value;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use url::{Host, Url};

use crate::model::{Application, Message};
use crate::tls::{self, Pin, Trust};

/// Largest HTTP body that is read.
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Largest websocket message and frame.
const MAX_STREAM_BYTES: usize = 4 * 1024 * 1024;
/// Most characters of server-supplied text shown in an error.
const MAX_ERROR_CHARS: usize = 200;

/// The websocket of `/stream`.
pub type Stream = WebSocketStream<Upgraded>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    InvalidUrl(String),
    InvalidToken,
    /// HTTP 401 or 403.
    Auth,
    /// The server answered with a redirect, to this target if it is usable.
    Redirect(Option<String>),
    /// An https address whose server speaks plain HTTP.
    NotHttps,
    /// The certificate is self-signed or from an issuer the system does not know.
    UnknownIssuer,
    /// The system does not accept the certificate for another reason.
    Untrusted(String),
    /// The server no longer shows the remembered self-signed certificate.
    CertificateChanged,
    Status(u16),
    Network(String),
    Protocol(String),
    /// More than [`MAX_BODY_BYTES`].
    TooLarge,
}

fn capped(text: &str) -> String {
    let mut out: String = text.chars().take(MAX_ERROR_CHARS).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(why) => write!(f, "Invalid server address: {why}"),
            Self::InvalidToken => f.write_str("The token contains invalid characters"),
            Self::Auth => f.write_str(
                "The server rejected this token. Use a client token, not an app token.",
            ),
            Self::Redirect(Some(target)) => write!(
                f,
                "The server redirects to {}. Use that address instead",
                capped(target)
            ),
            Self::Redirect(None) => f.write_str("The server redirects"),
            Self::NotHttps => f.write_str(
                "The server does not use HTTPS on this port. If that is expected, \
                 enter the address with http:// in front.",
            ),
            Self::UnknownIssuer => f.write_str(
                "The server's certificate is self-signed or from an unknown issuer. If you \
                 did not change it, someone may be intercepting the connection.",
            ),
            Self::Untrusted(why) => write!(
                f,
                "The server's certificate is not valid: {}. If you did not change it, \
                 someone may be intercepting the connection.",
                capped(why)
            ),
            Self::CertificateChanged => f.write_str(
                "The server's certificate has changed. If you renewed it, sign out and sign \
                 in again. If not, someone may be intercepting the connection.",
            ),
            Self::Status(code) => write!(f, "The server answered with HTTP {code}"),
            Self::Network(why) => write!(f, "Cannot reach the server: {}", capped(why)),
            Self::TooLarge => f.write_str("The server's answer is larger than 16 MiB"),
            Self::Protocol(why) => {
                write!(f, "Unexpected answer from the server: {}", capped(why))
            }
        }
    }
}

impl std::error::Error for ApiError {}

/// Normalises a server address: `https://` by default, no trailing slash,
/// sub-paths kept, only http and https.
pub fn normalize_url(input: &str) -> Result<String, ApiError> {
    let input = input.trim();
    let invalid = |why: &str| ApiError::InvalidUrl(why.to_owned());
    if input.is_empty() {
        return Err(invalid("it is empty"));
    }
    let full = if input.contains("://") {
        input.to_owned()
    } else {
        format!("https://{input}")
    };
    let url = Url::parse(&full).map_err(|e| invalid(&e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("only http and https are supported"));
    }
    if url.host().is_none() {
        return Err(invalid("there is no host name"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("it must not contain a user name or password"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("it must not contain '?' or '#'"));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// One page of `GET /message`, newest first.
#[derive(Debug, Default)]
pub struct Page {
    pub messages: Vec<Message>,
    /// Whether older messages exist.
    pub has_more: bool,
}

#[derive(Deserialize)]
struct RawPage {
    #[serde(default)]
    messages: Option<Vec<Value>>,
    #[serde(default)]
    paging: Option<Value>,
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    timeout: Duration,
    pin: Option<Pin>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn network(error: reqwest::Error) -> ApiError {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    // What rustls reports when the answer to its hello is not TLS.
    if text.contains("InvalidContentType") {
        return ApiError::NotHttps;
    }
    if text.contains(tls::CHANGED) {
        return ApiError::CertificateChanged;
    }
    if let Some((_, why)) = text.split_once("invalid peer certificate: ") {
        // The second one is what a self-signed certificate made by OpenSSL gives.
        if why.starts_with("UnknownIssuer") || why.contains("CaUsedAsEndEntity") {
            return ApiError::UnknownIssuer;
        }
        return ApiError::Untrusted(why.to_owned());
    }
    ApiError::Network(text)
}

/// A redirect target worth showing: http or https, without credentials or query.
fn redirect_target(base: &Url, location: &str) -> Option<String> {
    let mut url = base.join(location).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    Some(url.to_string())
}

impl Client {
    /// `url` is normalised with [`normalize_url`].
    pub fn new(
        url: &str,
        token: &str,
        timeout: Duration,
        trust: Trust,
    ) -> Result<Self, ApiError> {
        let base = normalize_url(url)?;
        let mut key = HeaderValue::from_str(token).map_err(|_| ApiError::InvalidToken)?;
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("x-gotify-key", key);
        let mut builder = reqwest::Client::builder()
            .default_headers(headers)
            .user_agent(concat!("gotibell/", env!("CARGO_PKG_VERSION")))
            .redirect(redirect::Policy::none())
            .connect_timeout(timeout);
        if Url::parse(&base).is_ok_and(|u| is_loopback(&u)) {
            builder = builder.no_proxy();
        }
        let tls = tls::config(trust).map_err(|e| ApiError::Network(e.to_string()))?;
        let mut pin = None;
        if let Some((config, accepted)) = tls {
            builder = builder.tls_backend_preconfigured(config);
            pin = Some(accepted);
        }
        Ok(Self {
            http: builder.build().map_err(network)?,
            base,
            timeout,
            pin,
        })
    }

    /// The fingerprint of the self-signed certificate this client accepts, once
    /// the server has shown one.
    pub fn certificate(&self) -> Option<&str> {
        self.pin.as_ref()?.get()?.as_deref()
    }

    /// The normalised server address.
    pub fn base(&self) -> &str {
        &self.base
    }

    fn check(&self, response: Response) -> Result<Response, ApiError> {
        let status = response.status();
        if status.is_redirection() {
            let target = response
                .headers()
                .get(header::LOCATION)
                .and_then(|l| l.to_str().ok())
                .and_then(|l| redirect_target(response.url(), l));
            return Err(ApiError::Redirect(target));
        }
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(ApiError::Auth),
            s if s.is_success() || s == StatusCode::SWITCHING_PROTOCOLS => Ok(response),
            s => Err(ApiError::Status(s.as_u16())),
        }
    }

    async fn send(&self, method: Method, path: &str) -> Result<Response, ApiError> {
        let response = self
            .http
            .request(method, format!("{}/{path}", self.base))
            .timeout(self.timeout)
            .send()
            .await
            .map_err(network)?;
        self.check(response)
    }

    async fn json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, ApiError> {
        let mut response = self.send(Method::GET, path).await?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            if body.len() + chunk.len() > MAX_BODY_BYTES {
                return Err(ApiError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|e| ApiError::Protocol(e.to_string()))
    }

    /// Messages with an ID below `since`, or the newest ones. Malformed
    /// entries are skipped. Gives fewer than `limit` if they are very large.
    pub async fn messages(&self, limit: u32, since: Option<i64>) -> Result<Page, ApiError> {
        let since = since.map_or(String::new(), |id| format!("&since={id}"));
        let mut limit = limit;
        let raw: RawPage = loop {
            match self.json(&format!("message?limit={limit}{since}")).await {
                Err(ApiError::TooLarge) if limit > 1 => limit /= 2,
                result => break result?,
            }
        };
        let Some(values) = raw.messages else {
            return Err(ApiError::Protocol("no message list".into()));
        };
        let has_more = raw
            .paging
            .as_ref()
            .and_then(|p| p.get("next"))
            .and_then(Value::as_str)
            .is_some_and(|next| !next.is_empty());
        Ok(Page {
            messages: values
                .into_iter()
                .filter_map(|v| serde_json::from_value(v).ok())
                .collect(),
            has_more,
        })
    }

    pub async fn applications(&self) -> Result<Vec<Application>, ApiError> {
        let values: Vec<Value> = self.json("application").await?;
        Ok(values
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect())
    }

    /// A message that is already gone counts as deleted.
    pub async fn delete_message(&self, id: i64) -> Result<(), ApiError> {
        match self.send(Method::DELETE, &format!("message/{id}")).await {
            Ok(_) | Err(ApiError::Status(404)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub async fn delete_all(&self) -> Result<(), ApiError> {
        self.send(Method::DELETE, "message").await.map(drop)
    }

    /// Opens `/stream` through the same HTTP and TLS stack as the other calls.
    pub async fn connect(&self) -> Result<Stream, ApiError> {
        let key = generate_key();
        let handshake = async {
            let response = self
                .http
                .get(format!("{}/stream", self.base))
                .header(header::CONNECTION, "Upgrade")
                .header(header::UPGRADE, "websocket")
                .header(header::SEC_WEBSOCKET_VERSION, "13")
                .header(header::SEC_WEBSOCKET_KEY, &key)
                .send()
                .await
                .map_err(network)?;
            let response = self.check(response)?;
            let accepted = response.status() == StatusCode::SWITCHING_PROTOCOLS
                && response
                    .headers()
                    .get(header::SEC_WEBSOCKET_ACCEPT)
                    .is_some_and(|v| v.as_bytes() == derive_accept_key(key.as_bytes()).as_bytes());
            if !accepted {
                return Err(ApiError::Protocol(
                    "the websocket was not accepted; check the address and any proxy".into(),
                ));
            }
            let upgraded = response.upgrade().await.map_err(network)?;
            let limits = WebSocketConfig::default()
                .max_message_size(Some(MAX_STREAM_BYTES))
                .max_frame_size(Some(MAX_STREAM_BYTES));
            Ok(WebSocketStream::from_raw_socket(upgraded, Role::Client, Some(limits)).await)
        };
        tokio::time::timeout(self.timeout, handshake)
            .await
            .map_err(|_| ApiError::Network("the connection timed out".into()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_normalisation() {
        for (input, expected) in [
            ("example.org", "https://example.org"),
            (" example.org:8443/ ", "https://example.org:8443"),
            ("http://host/gotify///", "http://host/gotify"),
            ("https://host/gotify", "https://host/gotify"),
            ("HTTPS://Host/", "https://host"),
        ] {
            assert_eq!(normalize_url(input).unwrap(), expected, "{input}");
        }
        for input in [
            "",
            "ftp://host",
            "ws://host",
            "file:///etc/passwd",
            "https://user:pw@host",
            "https://host/?token=x",
            "https://",
        ] {
            assert!(normalize_url(input).is_err(), "{input}");
        }
    }

    #[test]
    fn redirect_targets_and_server_text_are_limited() {
        let base = Url::parse("https://host/application").unwrap();
        assert_eq!(
            redirect_target(&base, "/new?x=1").as_deref(),
            Some("https://host/new")
        );
        assert_eq!(
            redirect_target(&base, "http://u:p@other/").as_deref(),
            Some("http://other/")
        );
        for bad in ["javascript:alert(1)", "file:///etc/passwd", "https://[bad"] {
            assert_eq!(redirect_target(&base, bad), None, "{bad}");
        }
        assert_eq!(
            ApiError::Redirect(None).to_string(),
            "The server redirects"
        );
        let long = "x".repeat(1000);
        for error in [
            ApiError::Redirect(Some(long.clone())),
            ApiError::Network(long.clone()),
            ApiError::Protocol(long),
        ] {
            assert!(error.to_string().chars().count() < 280, "{error}");
        }
    }

    #[test]
    fn debug_and_errors_do_not_contain_the_token() {
        let client = Client::new("example.org", "s3cret-token", Duration::from_secs(1), Trust::System).unwrap();
        assert!(!format!("{client:?}").contains("s3cret"));
        assert!(!format!("{:?}", client.http).contains("s3cret"));
        let bad = "s3cret\ntoken";
        let error = Client::new("example.org", bad, Duration::from_secs(1), Trust::System).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("s3cret"));
    }
}
