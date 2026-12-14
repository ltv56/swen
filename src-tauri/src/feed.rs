use std::cmp::Reverse;
use std::collections::HashMap;

use reqwest::Url;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone)]
pub struct Feed {
    /// stays the same when the name or URL changes
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub url: String,
    /// Google News only: keep items from this publisher.
    pub host: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Official,
    GoogleNews,
}

#[derive(Serialize, Debug, PartialEq, Clone)]
pub struct Story {
    pub feed: String,
    pub title: String,
    pub link: String,
    pub summary: String,
    pub source: String,
    /// Unix seconds
    pub published: Option<i64>,
    pub image: Option<String>,
}

const MAX_ITEMS: usize = 30;
const MAX_SUMMARY_CHARS: usize = 600;
// dates outside this window are almost always parsing or publisher mistakes
const MAX_AHEAD_SECS: i64 = 36 * 3600;
const MAX_AGE_SECS: i64 = 730 * 86400;

/// `now` is in Unix seconds.
pub fn parse(feed: &Feed, xml: &[u8], now: i64) -> Result<Vec<Story>, String> {
    let parsed = feed_rs::parser::parse(xml).map_err(|e| e.to_string())?;
    let publishers = match feed.kind {
        Kind::GoogleNews => publishers(xml)?,
        Kind::Official => HashMap::new(),
    };

    let stories = parsed.entries.into_iter().filter_map(|entry| {
        // Atom also links to itself and to other things
        let link = entry
            .links
            .iter()
            .find(|l| matches!(l.rel.as_deref(), None | Some("alternate")))?
            .href
            .clone();
        // the UI opens these, so no javascript: or file:
        if !is_web_url(&link) {
            return None;
        }
        let mut title = plain_text(&entry.title?.content);
        let mut source = feed.name.clone();
        let mut summary = String::new();
        let mut raw_html = None;

        if feed.kind == Kind::GoogleNews {
            let publisher = publishers.get(&link);
            if let Some(host) = &feed.host {
                if !publisher.is_some_and(|p| is_on_host(&p.url, host)) {
                    return None;
                }
            }
            if let Some(p) = publisher {
                // headlines come as "Headline - Publisher"
                if let Some(headline) = title.strip_suffix(&format!(" - {}", p.name)) {
                    title = headline.to_string();
                }
                source = p.name.clone();
            }
        } else if let Some(html) = entry
            .summary
            .map(|s| s.content)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| entry.content.and_then(|c| c.body))
        {
            summary = plain_text(&html).chars().take(MAX_SUMMARY_CHARS).collect();
            raw_html = Some(html);
        }

        let image = extract_image(&entry.media, &entry.links, raw_html.as_deref());

        let published = entry
            .published
            .or(entry.updated)
            .map(|date| date.timestamp().as_second())
            .filter(|t| (now - MAX_AGE_SECS..=now + MAX_AHEAD_SECS).contains(t));

        (!title.is_empty()).then_some(Story {
            feed: feed.id.clone(),
            title,
            link,
            summary,
            source,
            published,
            image,
        })
    });

    let mut stories: Vec<_> = stories.collect();
    // not every feed lists the newest first
    stories.sort_by_key(|s| Reverse(s.published));
    stories.truncate(MAX_ITEMS);
    Ok(stories)
}

struct Publisher {
    name: String,
    url: String,
}

/// Google News names the publisher in `<source url="…">`, which feed-rs skips.
/// Keyed by item link.
fn publishers(xml: &[u8]) -> Result<HashMap<String, Publisher>, String> {
    let text = std::str::from_utf8(xml).map_err(|e| e.to_string())?;
    let doc = roxmltree::Document::parse(text).map_err(|e| e.to_string())?;
    let items = doc.descendants().filter(|n| n.has_tag_name("item"));
    Ok(items
        .filter_map(|item| {
            let child = |name| item.children().find(|n| n.has_tag_name(name));
            let link = child("link")?.text()?.trim().to_string();
            let source = child("source")?;
            let publisher = Publisher {
                name: source.text()?.trim().to_string(),
                url: source.attribute("url")?.to_string(),
            };
            Some((link, publisher))
        })
        .collect())
}

pub(crate) fn is_web_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

pub(crate) fn is_https_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| u.scheme() == "https")
}

fn extract_image(
    media: &[feed_rs::model::MediaObject],
    links: &[feed_rs::model::Link],
    html: Option<&str>,
) -> Option<String> {
    for obj in media {
        for thumb in &obj.thumbnails {
            let uri = upgrade_image_url(thumb.image.uri.trim());
            if is_https_url(&uri) && !is_tiny_thumb(&uri) {
                return Some(uri);
            }
        }
        for content in &obj.content {
            let is_image = content
                .content_type
                .as_ref()
                .is_some_and(|ct| ct.ty().as_str().eq_ignore_ascii_case("image"));
            if let Some(url) = &content.url {
                let s = upgrade_image_url(url.as_str().trim());
                if (is_image || looks_like_image(&s)) && is_https_url(&s) && !is_tiny_thumb(&s) {
                    return Some(s);
                }
            }
        }
    }
    for link in links {
        let is_enclosure = link.rel.as_deref() == Some("enclosure");
        let is_image = link
            .media_type
            .as_deref()
            .is_some_and(|m| m.to_ascii_lowercase().starts_with("image/"));
        if is_enclosure && is_image {
            let s = upgrade_image_url(link.href.trim());
            if is_https_url(&s) && !is_tiny_thumb(&s) {
                return Some(s);
            }
        }
    }
    html.and_then(first_img_src)
}

/// Upgrades known low-res RSS thumbnails (e.g. BBC 240px) to crisp HD sizes.
pub(crate) fn upgrade_image_url(url: &str) -> String {
    if url.contains("ichef.bbci.co.uk/") {
        for small in ["/240/", "/320/", "/480/"] {
            if url.contains(small) {
                return url.replacen(small, "/976/", 1);
            }
        }
    }
    url.to_string()
}

pub(crate) fn is_tiny_thumb(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    ["_180x108", "_120x", "1x1", "spacer.gif", "pixel.gif"]
        .iter()
        .any(|pat| lower.contains(pat))
}

fn looks_like_image(url: &str) -> bool {
    let path = Url::parse(url)
        .ok()
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_default();
    [".jpg", ".jpeg", ".png", ".webp", ".avif"]
        .iter()
        .any(|ext| path.ends_with(ext))
}

fn first_img_src(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("<img") {
        let start = offset + pos;
        let rest_lower = &lower[start..];
        let end = rest_lower.find('>')?;
        let tag = &html[start..start + end];
        let tag_lower = &rest_lower[..end];
        if let Some(src) = attr_value(tag, tag_lower, "src") {
            let decoded = html_escape::decode_html_entities(src.trim());
            let upgraded = upgrade_image_url(decoded.as_ref());
            if is_https_url(&upgraded) && !is_tiny_thumb(&upgraded) {
                return Some(upgraded);
            }
        }
        offset = start + end + 1;
    }
    None
}

fn attr_value<'a>(tag: &'a str, tag_lower: &str, name: &str) -> Option<&'a str> {
    let mut i = 0;
    while let Some(pos) = tag_lower[i..].find(name) {
        let start = i + pos;
        let before_ok = start == 0
            || tag_lower.as_bytes()[start - 1].is_ascii_whitespace()
            || tag_lower.as_bytes()[start - 1] == b'<';
        let after = &tag_lower[start + name.len()..];
        if before_ok {
            let trimmed = after.trim_start();
            if let Some(eq_rest) = trimmed.strip_prefix('=') {
                let eq_offset = tag.len() - eq_rest.len();
                let val_part = tag[eq_offset..].trim_start();
                if let Some(quote) = val_part.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    let inner = &val_part[quote.len_utf8()..];
                    return inner.find(quote).map(|end| &inner[..end]);
                }
                let end = val_part
                    .find(|c: char| c.is_ascii_whitespace() || c == '>')
                    .unwrap_or(val_part.len());
                return Some(&val_part[..end]);
            }
        }
        i = start + name.len();
    }
    None
}

fn is_on_host(url: &str, host: &str) -> bool {
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    url.host_str()
        .is_some_and(|h| h == host || h.strip_suffix(host).is_some_and(|sub| sub.ends_with('.')))
}

/// Drops tags, decodes entities and collapses whitespace.
fn plain_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        let (before, tag) = rest.split_at(start);
        text.push_str(before);
        // a "<" that does not start a tag is just text
        let is_tag = tag[1..].starts_with(|c: char| c.is_ascii_alphabetic() || "/!".contains(c));
        match tag.find('>').filter(|_| is_tag) {
            Some(end) => {
                if is_block(&tag[1..end]) {
                    text.push(' ');
                }
                rest = &tag[end + 1..];
            }
            None => {
                text.push('<');
                rest = &tag[1..];
            }
        }
    }
    text.push_str(rest);
    let decoded = html_escape::decode_html_entities(&text);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_block(tag: &str) -> bool {
    let name = tag
        .trim_start_matches('/')
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default();
    [
        "p",
        "br",
        "div",
        "li",
        "ul",
        "ol",
        "tr",
        "h1",
        "h2",
        "h3",
        "h4",
        "blockquote",
    ]
    .iter()
    .any(|block| name.eq_ignore_ascii_case(block))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Mon, 30 Nov 2026 12:00:00 UTC
    const NOW: i64 = 1_796_040_000;

    fn feed(kind: Kind, host: Option<&str>) -> Feed {
        Feed {
            id: "example".into(),
            name: "Example".into(),
            kind,
            url: "https://example.com/rss".into(),
            host: host.map(Into::into),
        }
    }

    fn rss(items: &str) -> Vec<Story> {
        let xml = format!(
            r#"<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/"><channel><title>t</title>{items}</channel></rss>"#
        );
        parse(&feed(Kind::Official, None), xml.as_bytes(), NOW).unwrap()
    }

    fn item(title: &str, link: &str, extra: &str) -> String {
        format!("<item><title>{title}</title><link>{link}</link>{extra}</item>")
    }

    #[test]
    fn reads_an_rss_item() {
        let stories = rss(&item(
            "Hello",
            "https://example.com/a",
            "<description>Short text</description><pubDate>Mon, 30 Nov 2026 10:00:00 GMT</pubDate>",
        ));
        assert_eq!(
            stories,
            [Story {
                feed: "example".into(),
                title: "Hello".into(),
                link: "https://example.com/a".into(),
                summary: "Short text".into(),
                source: "Example".into(),
                published: Some(NOW - 7200),
                image: None,
            }]
        );
    }

    #[test]
    fn atom_uses_the_article_link_not_self() {
        let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>t</title><id>f</id>
            <entry><id>1</id><title>A</title>
            <link rel="self" href="https://example.com/feed"/>
            <link rel="alternate" href="https://example.com/post"/></entry></feed>"#;
        let stories = parse(&feed(Kind::Official, None), xml.as_bytes(), NOW).unwrap();
        assert_eq!(stories[0].link, "https://example.com/post");
    }

    #[test]
    fn reads_rdf_items_and_dc_date() {
        let xml = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
            xmlns="http://purl.org/rss/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/">
            <channel rdf:about="x"><title>t</title></channel>
            <item rdf:about="y"><title>R</title><link>https://example.com/r</link>
            <dc:date>2026-11-30T11:00:00Z</dc:date></item></rdf:RDF>"#;
        let stories = parse(&feed(Kind::Official, None), xml.as_bytes(), NOW).unwrap();
        assert_eq!(stories[0].published, Some(NOW - 3600));
    }

    #[test]
    fn falls_back_to_content_encoded() {
        let stories = rss(&item(
            "A",
            "https://example.com/a",
            "<content:encoded><![CDATA[<p>Body</p>]]></content:encoded>",
        ));
        assert_eq!(stories[0].summary, "Body");
    }

    #[test]
    fn keeps_only_items_with_a_title_and_a_web_link() {
        let items = [
            item("bad", "javascript:alert(1)", ""),
            item("file", "file:///c:/x", ""),
            item("", "https://example.com/untitled", ""),
            "<item><title>no link</title></item>".into(),
            item("ok", "http://example.com/ok", ""),
        ];
        let titles: Vec<_> = rss(&items.concat()).into_iter().map(|s| s.title).collect();
        assert_eq!(titles, ["ok"]);
    }

    #[test]
    fn summary_is_plain_text() {
        let stories = rss(&item(
            "Tom &amp;amp; Jerry",
            "https://example.com/a",
            "<description><![CDATA[<p>One&nbsp;<b>two</b></p><p>three &amp; four</p>]]></description>",
        ));
        assert_eq!(stories[0].title, "Tom & Jerry");
        assert_eq!(stories[0].summary, "One two three & four");
    }

    #[test]
    fn summary_is_cut_by_characters() {
        let long = "ệ".repeat(700);
        let stories = rss(&item(
            "A",
            "https://example.com/a",
            &format!("<description>{long}</description>"),
        ));
        assert_eq!(stories[0].summary.chars().count(), 600);
    }

    #[test]
    fn drops_impossible_dates() {
        for date in [
            "Fri, 04 Dec 2026 12:00:00 GMT",
            "Mon, 01 Jan 2001 12:00:00 GMT",
        ] {
            let stories = rss(&item(
                "A",
                "https://example.com/a",
                &format!("<pubDate>{date}</pubDate>"),
            ));
            assert_eq!(stories[0].published, None, "{date}");
        }
    }

    #[test]
    fn takes_at_most_30_items() {
        let items: String = (0..40)
            .map(|i| item("A", &format!("https://example.com/{i}"), ""))
            .collect();
        assert_eq!(rss(&items).len(), 30);
    }

    #[test]
    fn keeps_the_newest_items_when_a_feed_is_not_sorted() {
        let old = "<pubDate>Sun, 29 Nov 2026 10:00:00 GMT</pubDate>";
        let mut items: String = (0..30)
            .map(|i| item("old", &format!("https://example.com/{i}"), old))
            .collect();
        items.push_str(&item(
            "new",
            "https://example.com/new",
            "<pubDate>Mon, 30 Nov 2026 10:00:00 GMT</pubDate>",
        ));
        assert_eq!(rss(&items)[0].title, "new");
    }

    #[test]
    fn empty_description_falls_back_to_content() {
        let stories = rss(&item(
            "A",
            "https://example.com/a",
            "<description></description><content:encoded><![CDATA[<p>Body</p>]]></content:encoded>",
        ));
        assert_eq!(stories[0].summary, "Body");
    }

    #[test]
    fn a_lone_less_than_sign_is_text() {
        let stories = rss(&item("a &amp;lt;é b", "https://example.com/a", ""));
        assert_eq!(stories[0].title, "a <é b");
    }

    #[test]
    fn rejects_a_page_that_is_not_a_feed() {
        let page = b"<html><body>blocked</body></html>";
        assert!(parse(&feed(Kind::Official, None), page, NOW).is_err());
    }

    fn google(title: &str, guid: &str, publisher: &str, url: &str) -> String {
        item(
            title,
            &format!("https://news.google.com/rss/articles/{guid}"),
            &format!(
                r#"<guid isPermaLink="false">{guid}</guid><description>&lt;a href="x"&gt;{title}&lt;/a&gt;</description><source url="{url}">{publisher}</source>"#
            ),
        )
    }

    fn google_feed(host: Option<&str>, items: &str) -> Vec<Story> {
        let xml = format!(r#"<rss version="2.0"><channel><title>t</title>{items}</channel></rss>"#);
        parse(&feed(Kind::GoogleNews, host), xml.as_bytes(), NOW).unwrap()
    }

    #[test]
    fn google_news_shows_the_publisher() {
        let stories = google_feed(
            None,
            &google(
                "Rates - what next - The Daily",
                "1",
                "The Daily",
                "https://daily.example",
            ),
        );
        assert_eq!(stories[0].title, "Rates - what next");
        assert_eq!(stories[0].source, "The Daily");
        // the description only repeats the headline
        assert_eq!(stories[0].summary, "");
    }

    #[test]
    fn google_news_filters_by_publisher_host() {
        let items = [
            google("a - Reuters", "1", "Reuters", "https://www.reuters.com"),
            google("b - Other", "2", "Other", "https://notreuters.com"),
            google("c - Fake", "3", "Fake", "https://reuters.com.evil.example"),
        ];
        let stories = google_feed(Some("reuters.com"), &items.concat());
        assert_eq!(stories.len(), 1);
        assert_eq!(stories[0].title, "a");
    }

    #[test]
    fn extracts_https_image_from_media_enclosure_or_html() {
        let xml = r#"<rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/">
            <channel><title>t</title>
                <item>
                    <title>Thumb</title>
                    <link>https://example.com/1</link>
                    <media:thumbnail url="https://cdn.example.com/a.jpg"/>
                </item>
                <item>
                    <title>Enclosure</title>
                    <link>https://example.com/2</link>
                    <enclosure url="https://cdn.example.com/b.png" type="image/png" length="123"/>
                </item>
                <item>
                    <title>Inline</title>
                    <link>https://example.com/3</link>
                    <description><![CDATA[<p><img src="https://cdn.example.com/c.webp?x=1&amp;y=2" alt=""/>Hi</p>]]></description>
                </item>
                <item>
                    <title>Unsafe</title>
                    <link>https://example.com/4</link>
                    <description><![CDATA[<img src="http://insecure.example.com/d.jpg"/>]]></description>
                </item>
            </channel></rss>"#;
        let stories = parse(&feed(Kind::Official, None), xml.as_bytes(), NOW).unwrap();
        assert_eq!(stories[0].feed, "example");
        assert_eq!(
            stories[0].image.as_deref(),
            Some("https://cdn.example.com/a.jpg")
        );
        assert_eq!(
            stories[1].image.as_deref(),
            Some("https://cdn.example.com/b.png")
        );
        assert_eq!(
            stories[2].image.as_deref(),
            Some("https://cdn.example.com/c.webp?x=1&y=2")
        );
        assert_eq!(stories[3].image, None);
    }
}
