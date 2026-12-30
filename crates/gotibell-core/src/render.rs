//! Conversion of untrusted message text into safe HTML and plain text.

use std::borrow::Cow;

use pulldown_cmark::{CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, html};
use url::Url;

/// Longer message texts are cut before rendering.
pub(crate) const MAX_SOURCE_BYTES: usize = 64 * 1024;
/// How much of that is shown as HTML. Qt needs about a second to lay out one
/// unbroken 64 KiB word, and does so several times when the list opens.
const MAX_SHOWN_BYTES: usize = 16 * 1024;
/// Deeper Markdown is shown as plain text, since it stalls text layout.
const MAX_NESTING: usize = 32;
/// Most images shown for one message.
/// Most table cells. The parser fills short rows with empty cells, so a few bytes
/// can become thousands of them, which takes Qt minutes to lay out.
const MAX_CELLS: usize = 2000;
pub(crate) const MAX_IMAGES: usize = 10;

/// Result of rendering one message body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rendered {
    pub html: String,
    pub plain: String,
    /// Allowed image URLs referenced by the text, without duplicates.
    pub images: Vec<String>,
}

fn allowed(url: &str, schemes: &[&str]) -> Option<String> {
    let parsed = Url::parse(url.trim()).ok()?;
    schemes
        .contains(&parsed.scheme())
        .then(|| parsed.to_string())
}

/// Returns the normalised URL if it may be used as a link. A `mailto:` link
/// keeps only its subject and body, as some mail clients honour `attach`.
pub fn safe_link(url: &str) -> Option<String> {
    let link = allowed(url, &["http", "https", "mailto"])?;
    if !link.starts_with("mailto:") {
        return Some(link);
    }
    let mut url = Url::parse(&link).ok()?;
    let query = url.query().map(|query| {
        query
            .split('&')
            .filter(|pair| {
                let key = pair.split('=').next().unwrap_or_default();
                key.eq_ignore_ascii_case("subject") || key.eq_ignore_ascii_case("body")
            })
            .collect::<Vec<_>>()
            .join("&")
    });
    url.set_query(query.as_deref().filter(|q| !q.is_empty()));
    url.set_fragment(None);
    Some(url.to_string())
}

/// Returns the normalised URL if it may be loaded as an image.
pub fn safe_image(url: &str) -> Option<String> {
    allowed(url, &["http", "https"])
}

/// Escapes text for HTML element content and attributes.
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn truncated(text: &str, max: usize) -> Cow<'_, str> {
    if text.len() <= max {
        return Cow::Borrowed(text);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Cow::Owned(format!("{}…", &text[..end]))
}

/// Renders a plain-text message. Line breaks are kept.
pub fn plain_text(text: &str) -> Rendered {
    let normalised = truncated(text, MAX_SOURCE_BYTES)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    Rendered {
        html: escape_html(&truncated(&normalised, MAX_SHOWN_BYTES)).replace('\n', "<br />\n"),
        plain: normalised,
        images: Vec::new(),
    }
}

struct Link {
    url: Option<String>,
    /// Offset in the plain text where the link text starts.
    start: usize,
}

fn line_break(plain: &mut String) {
    if !plain.is_empty() && !plain.ends_with('\n') {
        plain.push('\n');
    }
}

/// Renders a Markdown message. Raw HTML is escaped and unsafe URLs are dropped.
pub fn markdown(source: &str) -> Rendered {
    let mut shown = render_markdown(&truncated(source, MAX_SHOWN_BYTES));
    if source.len() > MAX_SHOWN_BYTES {
        shown.plain = render_markdown(&truncated(source, MAX_SOURCE_BYTES)).plain;
    }
    shown
}

fn render_markdown(source: &str) -> Rendered {
    let mut depth = 0usize;
    let mut cells = 0usize;
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut events: Vec<Event> = Vec::new();
    let mut plain = String::new();
    let mut images: Vec<String> = Vec::new();
    let mut links: Vec<Link> = Vec::new();
    let mut image_depth = 0usize;

    for event in Parser::new_ext(source, options) {
        match &event {
            // A list counts once, not once more for its items.
            Event::Start(Tag::Item) | Event::End(TagEnd::Item) => {}
            Event::Start(tag) => {
                depth += 1;
                cells += usize::from(matches!(tag, Tag::TableCell));
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > MAX_NESTING || cells > MAX_CELLS {
            return plain_text(source);
        }
        // Everything inside an image is its alt text.
        if image_depth > 0 {
            match event {
                Event::Start(Tag::Image { .. }) => image_depth += 1,
                Event::End(TagEnd::Image) => image_depth -= 1,
                Event::Text(text)
                | Event::Code(text)
                | Event::Html(text)
                | Event::InlineHtml(text) => {
                    plain.push_str(&text);
                    // Kept inside a link so that a linked image stays clickable.
                    if !links.is_empty() {
                        events.push(Event::Text(text));
                    }
                }
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => {
                image_depth = 1;
                if let Some(url) = safe_image(&dest_url)
                    && images.len() < MAX_IMAGES
                    && !images.contains(&url)
                {
                    images.push(url);
                }
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let url = if link_type == LinkType::Email {
                    safe_link(&format!("mailto:{dest_url}"))
                } else {
                    safe_link(&dest_url)
                };
                if let Some(url) = &url {
                    events.push(Event::Start(Tag::Link {
                        link_type: LinkType::Inline,
                        dest_url: CowStr::from(url.clone()),
                        title,
                        id,
                    }));
                }
                links.push(Link {
                    url,
                    start: plain.len(),
                });
            }
            Event::End(TagEnd::Link) => {
                if let Some(Link {
                    url: Some(url),
                    start,
                }) = links.pop()
                {
                    let text = &plain[start..];
                    let bare = url.strip_prefix("mailto:").unwrap_or(&url);
                    if text != bare && format!("{text}/") != url {
                        plain.push_str(&format!(" ({bare})"));
                    }
                    events.push(Event::End(TagEnd::Link));
                }
            }
            Event::Start(Tag::HtmlBlock) => events.push(Event::Start(Tag::Paragraph)),
            Event::End(TagEnd::HtmlBlock) => {
                if matches!(events.last(), Some(Event::HardBreak)) {
                    events.pop();
                }
                events.push(Event::End(TagEnd::Paragraph));
                line_break(&mut plain);
            }
            // It held only images, which are shown below the text.
            Event::End(TagEnd::Paragraph)
                if matches!(events.last(), Some(Event::Start(Tag::Paragraph))) =>
            {
                events.pop();
                line_break(&mut plain);
            }
            Event::Html(text) => {
                plain.push_str(&text);
                for line in text.split_inclusive('\n') {
                    let body = line.trim_end_matches(['\r', '\n']);
                    events.push(Event::Text(CowStr::from(body.to_owned())));
                    if body.len() < line.len() {
                        events.push(Event::HardBreak);
                    }
                }
            }
            Event::InlineHtml(text) => {
                plain.push_str(&text);
                events.push(Event::Text(text));
            }
            other => {
                match &other {
                    Event::Text(text) | Event::Code(text) => plain.push_str(text),
                    Event::SoftBreak | Event::HardBreak => plain.push('\n'),
                    Event::Start(Tag::Item) => {
                        line_break(&mut plain);
                        plain.push_str("- ");
                    }
                    Event::Start(Tag::List(_) | Tag::CodeBlock(_)) => line_break(&mut plain),
                    Event::End(TagEnd::TableCell) => plain.push(' '),
                    Event::End(
                        TagEnd::Paragraph
                        | TagEnd::Heading(_)
                        | TagEnd::Item
                        | TagEnd::TableHead
                        | TagEnd::TableRow
                        | TagEnd::CodeBlock,
                    ) => line_break(&mut plain),
                    Event::Rule => line_break(&mut plain),
                    _ => {}
                }
                events.push(other);
            }
        }
    }

    let mut out = String::new();
    html::push_html(&mut out, events.into_iter());
    Rendered {
        html: out.trim_end().to_owned(),
        plain: plain.trim_end().to_owned(),
        images,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_html_is_escaped() {
        let r = markdown("<img src=x onerror=alert(1)>\n\nhi <script>bad()</script> there");
        assert!(!r.html.contains("<img"), "{}", r.html);
        assert!(!r.html.contains("<script"), "{}", r.html);
        assert!(r.html.contains("&lt;script&gt;"), "{}", r.html);
        assert!(r.html.contains("&lt;img"), "{}", r.html);
    }

    #[test]
    fn unsafe_links_are_dropped() {
        for source in [
            "[go](javascript:alert(1))",
            "[go](JavaScript:alert(1))",
            "[go](&#106;avascript:alert(1))",
            "[go](file:///etc/passwd)",
            "[go](data:text/html,x)",
            "[go](relative/path)",
            "<javascript:alert(1)>",
        ] {
            let r = markdown(source);
            assert!(!r.html.contains("<a "), "{source}: {}", r.html);
            assert!(!r.html.contains("href"), "{source}: {}", r.html);
        }
        assert!(markdown("[go](javascript:x)").html.contains("go"));
    }

    #[test]
    fn allowed_links_are_kept() {
        let r = markdown("[a](https://example.org/x) <me@example.org> [b](mailto:b@example.org)");
        assert!(r.html.contains("href=\"https://example.org/x\""));
        assert!(r.html.contains("href=\"mailto:me@example.org\""));
        assert!(r.html.contains("href=\"mailto:b@example.org\""));
        assert!(r.plain.contains("a (https://example.org/x)"), "{}", r.plain);
    }

    #[test]
    fn link_attributes_cannot_break_out() {
        let r = markdown("[a](https://e.org/\"onclick=x \"t\\\"<b>\")");
        assert!(!r.html.contains("\"onclick"), "{}", r.html);
        assert!(!r.html.contains("<b>"), "{}", r.html);
    }

    #[test]
    fn images_are_extracted_and_filtered() {
        let r = markdown(
            "![a](https://e.org/a.png) ![f](file:///etc/passwd) ![d](data:image/png,x) \
             ![a](https://e.org/a.png) [![l](http://e.org/l.png)](https://e.org)",
        );
        assert_eq!(r.images, ["https://e.org/a.png", "http://e.org/l.png"]);
        assert!(!r.html.contains("<img"), "{}", r.html);
        assert!(!r.html.contains("file:"), "{}", r.html);
        assert!(r.html.contains(">l</a>"), "{}", r.html);
    }

    #[test]
    fn plain_messages_are_escaped_and_keep_line_breaks() {
        let r = plain_text("a <b> & \"c\"\r\nd **e**");
        assert_eq!(r.html, "a &lt;b&gt; &amp; &quot;c&quot;<br />\nd **e**");
        assert_eq!(r.plain, "a <b> & \"c\"\nd **e**");
        assert!(r.images.is_empty());
    }

    #[test]
    fn deep_nesting_falls_back_to_plain_text() {
        for source in [
            "- ".repeat(12_000) + "x",
            ">".repeat(20_000),
            "> ".repeat(33) + "x",
        ] {
            let r = markdown(&source);
            assert!(!r.html.contains("<ul>") && !r.html.contains("<blockquote>"));
            assert_eq!(r, plain_text(&source));
        }
        assert!(markdown(&("> ".repeat(30) + "**x**")).html.contains("<blockquote>"));
    }

    #[test]
    fn long_sources_are_cut_on_a_character_boundary() {
        let source = format!("a{}", "é".repeat(MAX_SOURCE_BYTES));
        for r in [plain_text(&source), markdown(&source)] {
            assert!(r.plain.ends_with("é…"));
            assert!(r.plain.len() <= MAX_SOURCE_BYTES + '…'.len_utf8());
            assert!(r.plain.len() > MAX_SHOWN_BYTES * 3);
            assert!(r.html.len() <= MAX_SHOWN_BYTES + 32, "{}", r.html.len());
            assert!(r.html.contains("é…"));
        }
        assert!(!plain_text(&"x".repeat(MAX_SOURCE_BYTES)).plain.ends_with('…'));
    }

    #[test]
    fn images_are_limited() {
        let source: String = (0..30).map(|i| format!("![](https://e.org/{i}) ")).collect();
        assert_eq!(markdown(&source).images.len(), 10);
    }

    #[test]
    fn mailto_keeps_only_subject_and_body() {
        assert_eq!(
            safe_link("mailto:a@e.org?subject=Hi%20you&attach=/etc/passwd&Body=x+y&%61ttach=z"),
            Some("mailto:a@e.org?subject=Hi%20you&Body=x+y".into())
        );
        assert_eq!(
            safe_link("mailto:a@e.org?attachment=/x#f"),
            Some("mailto:a@e.org".into())
        );
        let r = markdown("<mailto:a@e.org?attach=/x>");
        assert!(r.html.contains("href=\"mailto:a@e.org\""), "{}", r.html);
        assert_eq!(
            safe_link("https://e.org/?attach=1"),
            Some("https://e.org/?attach=1".into())
        );
    }

    #[test]
    fn markdown_plain_text() {
        let r = markdown("# Title\n\n**bold** `code`\n\n- one\n- two");
        assert_eq!(r.plain, "Title\nbold code\n- one\n- two");
        assert!(r.html.contains("<strong>bold</strong>"));
    }

    #[test]
    fn a_paragraph_of_images_leaves_no_gap() {
        let shown = markdown("Text\n\n![a](https://e.org/a.png)\n\nMore");
        assert_eq!(shown.html, "<p>Text</p>\n<p>More</p>");
        assert_eq!(shown.plain, "Text\na\nMore");
        assert_eq!(shown.images, ["https://e.org/a.png"]);
    }

    #[test]
    fn tables_with_many_empty_cells_become_plain_text() {
        // Short rows are filled up with empty cells: 1 KB would become 90,000.
        let row = |cell: &str| format!("|{}\n", cell.repeat(300));
        let table = row("a|") + &row("-|") + &"|x|\n".repeat(300);
        let shown = markdown(&format!("{table}\n\n{table}"));
        assert!(!shown.html.contains("<table>"), "{}", shown.html.len());
        assert!(shown.html.len() < 20_000, "{}", shown.html.len());
        assert!(markdown("|a|b|\n|-|-|\n|1|2|").html.contains("<table>"));
    }
}
