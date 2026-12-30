//! Server data types and their view for the UI.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::render;

/// Name shown when the application of a message is not known.
pub(crate) const UNKNOWN_APP: &str = "Gotify";

fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Longest title in characters.
const MAX_TITLE_CHARS: usize = 500;
/// Longest link in the extras.
const MAX_URL_BYTES: usize = 8 * 1024;

fn title<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let title: String = null_default(deserializer)?;
    Ok(title.chars().take(MAX_TITLE_CHARS).collect())
}

/// Keeps a little more than the renderer uses, so that it still marks the text
/// as cut.
fn text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let mut text: String = null_default(deserializer)?;
    text.truncate(text.floor_char_boundary(render::MAX_SOURCE_BYTES + 4));
    text.shrink_to_fit();
    Ok(text)
}

/// The extras that are in use.
#[derive(Debug, Clone, Default)]
pub struct Extras {
    markdown: bool,
    click_url: Option<String>,
    big_image_url: Option<String>,
}

fn extras<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Extras, D::Error> {
    let all = Value::deserialize(deserializer)?;
    let get = |key: &str, path: &str| all.get(key)?.pointer(path)?.as_str();
    let url = |path| get("client::notification", path).filter(|url| url.len() <= MAX_URL_BYTES);
    Ok(Extras {
        markdown: get("client::display", "/contentType")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("text/markdown")),
        click_url: url("/click/url").and_then(render::safe_link),
        big_image_url: url("/bigImageUrl").and_then(render::safe_image),
    })
}

/// A message as sent by the server. Unknown and null fields are tolerated, and
/// long ones are cut, because all messages in the list stay in memory.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Message {
    pub id: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub appid: i64,
    #[serde(default, deserialize_with = "text")]
    pub message: String,
    #[serde(default, deserialize_with = "title")]
    pub title: String,
    #[serde(default, deserialize_with = "null_default")]
    pub priority: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub date: String,
    #[serde(default, deserialize_with = "extras")]
    pub extras: Extras,
}

/// An application registered on the server.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Application {
    pub id: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub image: String,
}

impl Application {
    /// Absolute icon URL below the server `base` (no trailing slash).
    pub fn icon_url(&self, base: &str) -> Option<String> {
        if self.image.is_empty() {
            None
        } else if self.image.contains("://") {
            render::safe_image(&self.image)
        } else {
            render::safe_image(&format!("{base}/{}", self.image.trim_start_matches('/')))
        }
    }
}

/// A message prepared for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageView {
    pub id: i64,
    /// Falls back to the app name when empty.
    pub title: String,
    /// Safe HTML subset.
    pub html: String,
    /// For copy and notifications.
    pub plain: String,
    /// http/https only; bigImageUrl first, then Markdown images.
    pub images: Vec<String>,
    pub click_url: Option<String>,
    pub app_name: String,
    pub icon_url: Option<String>,
    /// RFC 3339 as sent by the server.
    pub date: String,
    pub priority: i64,
    pub unread: bool,
}

impl MessageView {
    pub fn new(message: &Message, app: Option<&Application>, base: &str, unread: bool) -> Self {
        let rendered = if message.extras.markdown {
            render::markdown(&message.message)
        } else {
            render::plain_text(&message.message)
        };
        let app_name = app
            .map(|a| a.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| UNKNOWN_APP.to_owned());
        let mut images: Vec<String> = message.extras.big_image_url.clone().into_iter().collect();
        for image in rendered.images {
            if !images.contains(&image) {
                images.push(image);
            }
        }
        images.truncate(render::MAX_IMAGES);
        Self {
            id: message.id,
            title: if message.title.trim().is_empty() {
                app_name.clone()
            } else {
                message.title.clone()
            },
            html: rendered.html,
            plain: rendered.plain,
            images,
            click_url: message.extras.click_url.clone(),
            app_name,
            icon_url: app.and_then(|a| a.icon_url(base)),
            date: message.date.clone(),
            priority: message.priority,
            unread,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn oversized_fields_are_cut_when_parsing() {
        let message: Message = serde_json::from_value(json!({
            "id": 1,
            "title": "é".repeat(100_000),
            "message": "é".repeat(100_000),
            "extras": {"unused": "x".repeat(100_000), "client::notification": {
                "click": {"url": format!("https://e.org/{}", "x".repeat(100_000))},
                "bigImageUrl": "https://e.org/a.png",
            }},
        }))
        .unwrap();
        assert_eq!(message.title.chars().count(), 500);
        assert!(message.message.len() <= 64 * 1024 + 4);
        // Still marked as cut when it is shown.
        let view = MessageView::new(&message, None, "https://e.org", true);
        assert!(view.plain.ends_with('…'));
        assert_eq!(view.click_url, None);
        assert_eq!(view.images, ["https://e.org/a.png"]);
    }
}
