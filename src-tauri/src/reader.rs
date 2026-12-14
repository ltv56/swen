//! Fetches and extracts a clean reading view of an article for in-app reading.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use std::sync::Mutex;
use tauri::State;

use crate::db::{Preview, Store};
use crate::feed::{is_https_url, is_web_url, upgrade_image_url};
use crate::news::{lock, unix_now};

const TIMEOUT: Duration = Duration::from_secs(8);
const BROWSER_WAIT: Duration = Duration::from_secs(15);
const PREVIEW_WAIT: Duration = Duration::from_secs(12);
const PREVIEW_HEAD_BYTES: usize = 512 * 1024;
const MAX_DESCRIPTION_CHARS: usize = 280;
// a page that gave nothing (blocked, slow) is tried again after a few minutes
const RETRY_EMPTY_SECS: i64 = 600;
const COVER_WAIT: Duration = Duration::from_secs(8);
const POLL_EVERY: Duration = Duration::from_secs(4);
const POLLS: u32 = 3;
const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_PARAGRAPHS: usize = 80;
const MIN_PARAGRAPH_CHARS: usize = 30;
const MIN_SCOPE_CHARS: usize = 100;
const MAX_IMAGES: usize = 12;
const MIN_IMAGE_PX: u32 = 150;

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Block {
    Text { text: String },
    Image { src: String, alt: String },
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Article {
    pub title: String,
    pub url: String,
    pub image: Option<String>,
    pub blocks: Vec<Block>,
}

impl Article {
    fn text_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|b| matches!(b, Block::Text { .. }))
            .count()
    }

    // a bot check or login wall, not the story
    fn is_blocked(&self) -> bool {
        const SIGNS: [&str; 11] = [
            "just a moment",
            "just a quick check",
            "checking your connection",
            "confirm you are human",
            "verify you are human",
            "security check",
            "are you a robot",
            "access denied",
            "enable javascript",
            "unusual traffic",
            "not a bot",
        ];
        let first = self.blocks.iter().find_map(|b| match b {
            Block::Text { text } => Some(text.as_str()),
            Block::Image { .. } => None,
        });
        let head = format!("{} {}", self.title, first.unwrap_or("")).to_lowercase();
        self.text_count() <= 3 && SIGNS.iter().any(|s| head.contains(s))
    }
}

#[tauri::command]
pub async fn fetch_article(app: AppHandle, url: String) -> Result<Article, String> {
    if !is_web_url(&url) {
        return Err("Only http and https links can be opened".into());
    }
    if is_google_news(&url) {
        // google sometimes stalls the redirect, a second try with a new window usually gets through
        return match browser_article(&app, &url).await {
            Ok(article) => Ok(article),
            Err(_) => browser_article(&app, &url).await,
        };
    }
    match fetch_direct(&url).await {
        Ok(article) if article.text_count() >= 2 && !article.is_blocked() => Ok(article),
        // blocked (401/403) or no text: try again as a real browser
        direct => match browser_article(&app, &url).await {
            Ok(article) => Ok(article),
            Err(error) => direct.map_err(|_| error),
        },
    }
}

async fn fetch_html(url: &str, max_bytes: usize) -> Result<(String, String), String> {
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;

    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("Could not load article ({e})"))?;

    let final_url = response.url().to_string();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        body.extend_from_slice(&chunk);
        if body.len() >= max_bytes {
            break;
        }
    }
    Ok((final_url, String::from_utf8_lossy(&body).into_owned()))
}

async fn fetch_direct(url: &str) -> Result<Article, String> {
    let (final_url, html) = fetch_html(url, MAX_HTML_BYTES).await?;
    Ok(extract(&html, &final_url))
}

/// A photo and a line of text for a story that came without them (Google News, Reuters, ...).
#[tauri::command]
pub async fn story_preview(
    app: AppHandle,
    store: State<'_, Mutex<Store>>,
    link: String,
) -> Result<Preview, String> {
    if !is_web_url(&link) {
        return Err("Only http and https links can be opened".into());
    }
    let now = unix_now()?;
    let saved = lock(&store)?.preview(&link)?;
    if let Some((preview, at)) = saved {
        if preview != Preview::default() || now - at < RETRY_EMPTY_SECS {
            return Ok(preview);
        }
    }
    let preview = preview_of(&app, &link).await;
    lock(&store)?.save_preview(&link, &preview, now)?;
    Ok(preview)
}

async fn preview_of(app: &AppHandle, link: &str) -> Preview {
    if !is_google_news(link) {
        if let Ok((_, html)) = fetch_html(link, PREVIEW_HEAD_BYTES).await {
            let preview = Preview {
                image: extract_meta_image(&html),
                description: meta_description(&html),
            };
            if preview != Preview::default() {
                return preview;
            }
        }
    }
    // google links, and sites that turn plain clients away, need a browser window;
    // google sometimes stalls the redirect, so a second window gets another go
    for _ in 0..2 {
        if let Ok(preview) = browser_wait(app, link, wait_for_preview).await {
            return preview;
        }
    }
    // the reader waits longer and copes with more pages, so its article is the last resort
    match browser_article(app, link).await {
        Ok(article) => preview_from_article(&article),
        Err(_) => Preview::default(),
    }
}

fn preview_from_article(article: &Article) -> Preview {
    let description = article
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Text { text } if text.chars().count() >= 60 => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or_default();
    let first_image = article.blocks.iter().find_map(|b| match b {
        Block::Image { src, .. } => Some(src.clone()),
        _ => None,
    });
    Preview {
        image: article.image.clone().or(first_image),
        description: description.chars().take(MAX_DESCRIPTION_CHARS).collect(),
    }
}

// the head of the page comes first, so the first pages usually have both
fn wait_for_preview(rx: &Pages) -> Result<Preview, String> {
    let deadline = Instant::now() + PREVIEW_WAIT;
    let mut preview = Preview::default();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok((_, html)) = rx.recv_timeout(left) else {
            break;
        };
        if preview.image.is_none() {
            preview.image = extract_meta_image(&html);
        }
        if preview.description.is_empty() {
            preview.description = meta_description(&html);
        }
        if preview.image.is_some() && !preview.description.is_empty() {
            break;
        }
    }
    if preview == Preview::default() {
        return Err("The page gave no preview".into());
    }
    Ok(preview)
}

// og:description first, then twitter's, then the plain one
fn meta_description(html: &str) -> String {
    const NAMES: [&str; 3] = ["og:description", "twitter:description", "description"];
    let lower = html.to_ascii_lowercase();
    let mut found: [Option<String>; 3] = [None, None, None];
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("<meta") {
        let start = offset + pos;
        let Some(len) = lower[start..].find('>') else {
            break;
        };
        let tag = &html[start..start + len];
        let tag_lower = &lower[start..start + len];
        let key = attr(tag, tag_lower, "property")
            .or_else(|| attr(tag, tag_lower, "name"))
            .map(str::to_ascii_lowercase);
        if let (Some(key), Some(content)) = (key, attr(tag, tag_lower, "content")) {
            if let Some(slot) = NAMES.iter().position(|n| *n == key) {
                found[slot].get_or_insert_with(|| strip_tags(content));
            }
        }
        offset = start + len + 1;
    }
    let text = found
        .into_iter()
        .flatten()
        .find(|t| !t.is_empty())
        .unwrap_or_default();
    text.chars().take(MAX_DESCRIPTION_CHARS).collect()
}

/// Cover photo of a Google News story: the link only opens in a browser window.
pub async fn google_cover(app: &AppHandle, url: &str) -> Option<String> {
    if !is_google_news(url) {
        return None;
    }
    browser_wait(app, url, wait_for_cover).await.ok()
}

// the photo is in the page head, so the first page that has one is enough
fn wait_for_cover(rx: &Pages) -> Result<String, String> {
    let deadline = Instant::now() + COVER_WAIT;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok((_, html)) = rx.recv_timeout(left) else {
            break;
        };
        if let Some(image) = extract_meta_image(&html) {
            return Ok(image);
        }
    }
    Err("No cover photo".into())
}

fn is_google_news(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| u.host_str() == Some("news.google.com"))
}

fn is_google(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|h| h == "google.com" || h.ends_with(".google.com"))
}

// the first web page off google is the real article
fn publisher(url: &Url) -> Option<String> {
    (matches!(url.scheme(), "http" | "https") && !is_google(url)).then(|| url.to_string())
}

// google news links only reach the publisher through the page's own js, and some
// sites block plain http clients, so load the page in a hidden browser window
async fn browser_article(app: &AppHandle, url: &str) -> Result<Article, String> {
    browser_wait(app, url, wait_for_article).await
}

// (link, html) snapshots coming from a hidden window
type Pages = mpsc::Receiver<(String, String)>;

// loads the page in a hidden window, hands every snapshot to `wait`, then closes it
async fn browser_wait<T: Send + 'static>(
    app: &AppHandle,
    url: &str,
    wait: fn(&Pages) -> Result<T, String>,
) -> Result<T, String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let label = format!("reader-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let start = Url::parse(url).map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel();

    let window = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(start))
        .visible(false)
        .skip_taskbar(true)
        .on_page_load(move |window, page| {
            let Some(link) = publisher(page.url()) else {
                return;
            };
            match page.event() {
                PageLoadEvent::Finished => {
                    snapshot(&window, &link, &tx);
                }
                // some pages never report loaded (ads, trackers) or fill in
                // late, so look at them every few seconds as well
                PageLoadEvent::Started => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        for _ in 0..POLLS {
                            std::thread::sleep(POLL_EVERY);
                            if !snapshot(&window, &link, &tx) {
                                break;
                            }
                        }
                    });
                }
            }
        })
        .build()
        .map_err(|e| format!("Could not open a browser window ({e})"))?;

    let found = tauri::async_runtime::spawn_blocking(move || wait(&rx)).await;
    // destroy, not close: close goes through the app's quit/minimize prompt
    let _ = window.destroy();
    found.map_err(|e| e.to_string())?
}

// false once the window is gone
fn snapshot(window: &WebviewWindow, link: &str, tx: &mpsc::Sender<(String, String)>) -> bool {
    let (link, tx) = (link.to_string(), tx.clone());
    window
        .eval_with_callback("document.documentElement.outerHTML", move |json| {
            if let Some(html) = page_html(&json) {
                let _ = tx.send((link.clone(), html));
            }
        })
        .is_ok()
}

// eval hands back the result as json
fn page_html(json: &str) -> Option<String> {
    serde_json::from_str::<Option<String>>(json).ok().flatten()
}

// a tab can load more than one page (a bot check, then the story),
// so keep waiting for one that has text
fn wait_for_article(rx: &Pages) -> Result<Article, String> {
    let deadline = Instant::now() + BROWSER_WAIT;
    let mut last = None;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok((link, html)) = rx.recv_timeout(left) else {
            break;
        };
        let article = extract(&html, &link);
        if article.text_count() >= 2 && !article.is_blocked() {
            return Ok(article);
        }
        last = Some(article);
    }
    let mut article = last.ok_or("The page did not finish loading in time")?;
    if article.text_count() < 2 {
        article.title.clear();
        article.blocks.clear();
        article.image = None;
    }
    Ok(article)
}

fn extract(html: &str, url: &str) -> Article {
    let cleaned = strip_noise(html);
    let image = extract_meta_image(html);
    let title = extract_title(&cleaned);
    let blocks = collect_blocks(best_scope(&cleaned), image.as_deref(), url);
    Article {
        title,
        url: url.to_string(),
        image,
        blocks,
    }
}

// the article or main block with the most text; pages have teasers in many
// <article> tags and the story is the biggest one
fn best_scope(cleaned: &str) -> &str {
    let mut best: Option<(&str, usize)> = None;
    for tag in ["article", "main"] {
        for block in tag_blocks(cleaned, tag) {
            let chars: usize = scan(block, None)
                .iter()
                .map(|item| match &item.block {
                    Block::Text { text } => text.chars().count(),
                    Block::Image { .. } => 0,
                })
                .sum();
            if best.is_none_or(|(_, most)| chars > most) {
                best = Some((block, chars));
            }
        }
    }
    match best {
        Some((block, chars)) if chars >= MIN_SCOPE_CHARS => block,
        _ => extract_tag_inner(cleaned, "body").unwrap_or(cleaned),
    }
}

fn tag_blocks<'a>(html: &'a str, tag: &str) -> Vec<&'a str> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(found) = lower[pos..].find(&open) {
        let after = pos + found + open.len();
        if !matches!(
            lower.as_bytes().get(after),
            Some(b'>' | b' ' | b'\t' | b'\n' | b'\r')
        ) {
            pos = after;
            continue;
        }
        let Some(gt) = lower[after..].find('>') else {
            break;
        };
        let content = after + gt + 1;
        let Some(len) = lower[content..].find(&close) else {
            break;
        };
        out.push(&html[content..content + len]);
        pos = content + len + close.len();
    }
    out
}

fn extract_tag_inner<'a>(html: &'a str, tag: &str) -> Option<&'a str> {
    let lower = html.to_ascii_lowercase();
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let mut pos = 0;
    while let Some(found) = lower[pos..].find(&open_pat) {
        let start = pos + found;
        let after = start + open_pat.len();
        let next_ch = lower.as_bytes().get(after).copied();
        if matches!(next_ch, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r')) {
            let open_end = lower[after..].find('>')? + after + 1;
            let close_start = lower[open_end..].find(&close_pat)? + open_end;
            return Some(&html[open_end..close_start]);
        }
        pos = after;
    }
    None
}

fn strip_noise(html: &str) -> String {
    let mut out = html.to_string();
    for tag in [
        "script", "style", "noscript", "svg", "nav", "footer", "aside", "form", "button",
    ] {
        out = remove_tag_blocks(&out, tag);
    }
    out
}

fn remove_tag_blocks(html: &str, tag: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let mut result = String::with_capacity(html.len());
    let mut cursor = 0;

    while let Some(found) = lower[cursor..].find(&open_pat) {
        let start = cursor + found;
        let after = start + open_pat.len();
        let next_ch = lower.as_bytes().get(after).copied();
        if matches!(next_ch, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
            result.push_str(&html[cursor..start]);
            if let Some(close) = lower[after..].find(&close_pat) {
                cursor = after + close + close_pat.len();
            } else {
                cursor = html.len();
                break;
            }
        } else {
            result.push_str(&html[cursor..after]);
            cursor = after;
        }
    }
    result.push_str(&html[cursor..]);
    result
}

struct Item {
    start: usize,
    end: usize,
    block: Block,
}

#[derive(Clone, Copy)]
enum Kind {
    Text(&'static str),
    Image,
}

// paragraphs, and with a base url also pictures, in page order. Some sites
// (Reuters) write paragraphs as <div data-testid="paragraph-N"> instead of <p>.
fn scan(html: &str, base: Option<&Url>) -> Vec<Item> {
    let lower = html.to_ascii_lowercase();
    let mut kinds = vec![
        ("<p", true, Kind::Text("</p>")),
        (
            r#"<div data-testid="paragraph"#,
            false,
            Kind::Text("</div>"),
        ),
    ];
    if base.is_some() {
        kinds.push(("<img", true, Kind::Image));
    }
    // next hit of each pattern, searched again only once passed
    let mut next: Vec<Option<Option<usize>>> = vec![None; kinds.len()];
    let mut items = Vec::new();
    let mut cursor = 0;
    loop {
        let mut pick: Option<(usize, Kind)> = None;
        for (slot, (pattern, boundary, kind)) in next.iter_mut().zip(&kinds) {
            if slot.is_none_or(|hit| hit.is_some_and(|p| p < cursor)) {
                *slot = Some(find_open(&lower, cursor, pattern, *boundary));
            }
            if let Some(Some(p)) = *slot {
                if pick.is_none_or(|(best, _)| p < best) {
                    pick = Some((p, *kind));
                }
            }
        }
        let Some((start, kind)) = pick else {
            break;
        };
        let Some(gt) = lower[start..].find('>') else {
            break;
        };
        let content = start + gt + 1;
        match kind {
            Kind::Text(close) => {
                let Some(len) = lower[content..].find(close) else {
                    cursor = content;
                    continue;
                };
                let text = strip_tags(&html[content..content + len]);
                cursor = content + len + close.len();
                if text.chars().count() >= MIN_PARAGRAPH_CHARS && !is_boilerplate(&text) {
                    items.push(Item {
                        start,
                        end: cursor,
                        block: Block::Text { text },
                    });
                }
            }
            Kind::Image => {
                cursor = content;
                if let Some(block) =
                    base.and_then(|b| image_block(&html[start..content], &lower[start..content], b))
                {
                    items.push(Item {
                        start,
                        end: cursor,
                        block,
                    });
                }
            }
        }
    }
    items
}

fn find_open(lower: &str, from: usize, pattern: &str, boundary: bool) -> Option<usize> {
    let mut pos = from;
    while let Some(found) = lower.get(pos..)?.find(pattern) {
        let start = pos + found;
        let after = start + pattern.len();
        if !boundary
            || matches!(
                lower.as_bytes().get(after),
                Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')
            )
        {
            return Some(start);
        }
        pos = after;
    }
    None
}

// pictures only count between the first and last paragraph: that leaves out
// logos, related-story thumbnails and ads around the story
fn collect_blocks(scope: &str, cover: Option<&str>, url: &str) -> Vec<Block> {
    let base = Url::parse(url).ok();
    let items = scan(scope, base.as_ref());
    let is_text = |item: &&Item| matches!(item.block, Block::Text { .. });
    let (Some(first), Some(last)) = (
        items.iter().find(is_text).map(|i| i.start),
        items.iter().rev().find(is_text).map(|i| i.end),
    ) else {
        return Vec::new();
    };
    let mut seen: HashSet<String> = cover.map(image_key).into_iter().collect();
    let (mut texts, mut images) = (0, 0);
    let mut out = Vec::new();
    for item in items {
        if item.start < first || item.end > last {
            continue;
        }
        match item.block {
            Block::Text { .. } => {
                if texts >= MAX_PARAGRAPHS {
                    break;
                }
                texts += 1;
                out.push(item.block);
            }
            Block::Image { ref src, .. } => {
                if images < MAX_IMAGES && seen.insert(image_key(src)) {
                    images += 1;
                    out.push(item.block);
                }
            }
        }
    }
    out
}

// the same picture comes in many sizes: compare without the query
fn image_key(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or(url).to_string()
}

fn image_block(tag: &str, tag_lower: &str, base: &Url) -> Option<Block> {
    let raw = ["data-src", "data-lazy-src", "data-original"]
        .iter()
        .find_map(|name| attr(tag, tag_lower, name))
        .or_else(|| attr(tag, tag_lower, "srcset").and_then(biggest_of_srcset))
        .or_else(|| attr(tag, tag_lower, "src"))?;
    let decoded = html_escape::decode_html_entities(raw.trim());
    let joined = base.join(decoded.trim()).ok()?;
    let src = upgrade_image_url(joined.as_str());
    let small = ["width", "height"].iter().any(|name| {
        attr(tag, tag_lower, name)
            .and_then(|v| v.trim().trim_end_matches("px").parse::<u32>().ok())
            .is_some_and(|px| px < MIN_IMAGE_PX)
    });
    if small || !is_https_url(&src) || is_decoration(&src) {
        return None;
    }
    let alt = attr(tag, tag_lower, "alt")
        .map(strip_tags)
        .unwrap_or_default();
    Some(Block::Image { src, alt })
}

// srcset is "url 320w, url 640w": the last one is normally the largest
fn biggest_of_srcset(srcset: &str) -> Option<&str> {
    srcset.rsplit(", ").next()?.split_whitespace().next()
}

// "w140h79" in the path or "w=120" / "width=120" in the query: a thumbnail
fn is_thumbnail(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let from_query = parsed
        .query_pairs()
        .find(|(key, _)| key == "w" || key == "width")
        .and_then(|(_, value)| value.parse::<u32>().ok());
    let from_path = parsed.path().split('/').find_map(|part| {
        let digits = part.strip_prefix('w')?;
        let (width, rest) = digits.split_once('h')?;
        rest.parse::<u32>().ok()?;
        width.parse::<u32>().ok()
    });
    from_query.or(from_path).is_some_and(|px| px < MIN_IMAGE_PX)
}

fn is_decoration(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    is_thumbnail(url)
        || [
            ".svg",
            ".gif",
            "logo",
            "icon",
            "avatar",
            "sprite",
            "pixel",
            "tracking",
            "blank",
            "placeholder",
            "spacer",
            "1x1",
            "badge",
            "emoji",
        ]
        .iter()
        .any(|word| lower.contains(word))
}

fn attr<'a>(tag: &'a str, tag_lower: &str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(found) = tag_lower[from..].find(name) {
        let start = from + found;
        let after = start + name.len();
        from = after;
        if start == 0 || !tag_lower.as_bytes()[start - 1].is_ascii_whitespace() {
            continue;
        }
        let rest = tag_lower[after..].trim_start();
        if !rest.starts_with('=') {
            continue;
        }
        let value = tag[tag_lower.len() - rest.len() + 1..].trim_start();
        return match value.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let inner = &value[1..];
                inner.find(q).map(|end| &inner[..end])
            }
            _ => value.split([' ', '>']).next(),
        };
    }
    None
}

fn is_boilerplate(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "all rights reserved",
        "cookie policy",
        "accept all cookies",
        "sign up for our newsletter",
        "sign up here",
        "click here to download",
        "subscribe to continue reading",
        "trust principles",
    ]
    .iter()
    .any(|b| lower.contains(b))
}

fn extract_title(cleaned: &str) -> String {
    for tag in ["h1", "title"] {
        if let Some(inner) = extract_tag_inner(cleaned, tag) {
            let text = strip_tags(inner);
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

fn extract_meta_image(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("<meta") {
        let start = offset + pos;
        let rest_lower = &lower[start..];
        let end = rest_lower.find('>')?;
        let tag = &html[start..start + end];
        let tag_lower = &rest_lower[..end];
        let is_og = tag_lower.contains("og:image") || tag_lower.contains("twitter:image");
        if is_og {
            if let Some(content) = attr_content(tag, tag_lower) {
                let decoded = html_escape::decode_html_entities(content.trim());
                let url = upgrade_image_url(decoded.trim());
                if is_https_url(&url) {
                    return Some(url);
                }
            }
        }
        offset = start + end + 1;
    }
    None
}

fn attr_content<'a>(tag: &'a str, tag_lower: &str) -> Option<&'a str> {
    let pos = tag_lower.find("content")?;
    let after = tag_lower[pos + 7..].trim_start().strip_prefix('=')?;
    let val_part = tag[tag.len() - after.len()..].trim_start();
    if let Some(q) = val_part.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let inner = &val_part[q.len_utf8()..];
        return inner.find(q).map(|end| &inner[..end]);
    }
    None
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(end) = after.find('>') {
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    out.push_str(rest);
    let decoded = html_escape::decode_html_entities(&out);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    const P1: &str = "First real paragraph with enough length to be kept cleanly in reader mode.";
    const P2: &str = "Second paragraph with enough length to be kept cleanly in reader mode too.";

    fn page(first: &str, second: &str) -> String {
        format!("<html><body><article><p>{first}</p><p>{second}</p></article></body></html>")
    }

    fn texts(article: &Article) -> Vec<&str> {
        article
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(text.as_str()),
                Block::Image { .. } => None,
            })
            .collect()
    }

    fn images(article: &Article) -> Vec<&str> {
        article
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Image { src, .. } => Some(src.as_str()),
                Block::Text { .. } => None,
            })
            .collect()
    }

    #[test]
    fn waits_past_a_bot_check_for_the_real_story() {
        let (tx, rx) = mpsc::channel();
        let check = page(
            "We are checking your connection to prevent automated abuse.",
            "Just a moment while the page loads for you, please wait.",
        );
        tx.send(("https://check.example/".into(), check)).unwrap();
        tx.send(("https://news.example/a".into(), page(P1, P2)))
            .unwrap();
        let article = wait_for_article(&rx).unwrap();
        assert_eq!(article.url, "https://news.example/a");
        assert_eq!(texts(&article), [P1, P2]);
    }

    #[test]
    fn a_bot_check_alone_leaves_nothing_to_show() {
        let (tx, rx) = mpsc::channel();
        let check = "<html><head><title>Just a quick check</title></head><body><main>\
            <h1>Just a quick check</h1><p>We are checking your connection to prevent abuse.</p>\
            </main></body></html>";
        tx.send(("https://check.example/".into(), check.into()))
            .unwrap();
        drop(tx);
        let article = wait_for_article(&rx).unwrap();
        assert_eq!(article.title, "");
        assert!(article.blocks.is_empty());
        assert_eq!(article.image, None);
    }

    #[test]
    fn a_page_with_too_little_text_shows_nothing() {
        let (tx, rx) = mpsc::channel();
        let one = "<html><body><article><p>Only one real paragraph on this page, nothing else.</p></article></body></html>";
        tx.send(("https://short.example/".into(), one.into()))
            .unwrap();
        drop(tx);
        let article = wait_for_article(&rx).unwrap();
        assert_eq!(article.title, "");
        assert!(article.blocks.is_empty());
    }

    #[test]
    fn the_cover_comes_from_the_first_page_that_has_one() {
        let (tx, rx) = mpsc::channel();
        let none = "<html><head></head><body></body></html>".to_string();
        let with = r#"<html><head><meta property="og:image" content="https://cdn.example.com/a.jpg"></head></html>"#;
        tx.send(("https://a.example/".into(), none)).unwrap();
        tx.send(("https://a.example/".into(), with.into())).unwrap();
        assert_eq!(
            wait_for_cover(&rx).as_deref(),
            Ok("https://cdn.example.com/a.jpg")
        );
        drop(tx);
        assert!(wait_for_cover(&rx).is_err());
    }

    #[test]
    fn reads_the_description_a_page_gives_about_itself() {
        let html = r#"<head><meta name="description" content="Plain &amp; short."><meta property="og:description" content="  The   story in a line. "></head>"#;
        assert_eq!(meta_description(html), "The story in a line.");
        let only = r#"<meta name="description" content="Plain &amp; short.">"#;
        assert_eq!(meta_description(only), "Plain & short.");
        assert_eq!(meta_description("<head></head>"), "");
        let long = format!(
            r#"<meta property="og:description" content="{}">"#,
            "x".repeat(500)
        );
        assert_eq!(
            meta_description(&long).chars().count(),
            MAX_DESCRIPTION_CHARS
        );
    }

    #[test]
    fn a_preview_waits_for_the_image_and_the_description() {
        let (tx, rx) = mpsc::channel();
        let bare = "<html><head></head></html>".to_string();
        let image = r#"<meta property="og:image" content="https://cdn.example.com/a.jpg">"#;
        let text = r#"<meta property="og:description" content="What happened.">"#;
        tx.send(("https://a.example/".into(), bare)).unwrap();
        tx.send(("https://a.example/".into(), image.into()))
            .unwrap();
        tx.send(("https://a.example/".into(), text.into())).unwrap();
        let preview = wait_for_preview(&rx).unwrap();
        assert_eq!(
            preview.image.as_deref(),
            Some("https://cdn.example.com/a.jpg")
        );
        assert_eq!(preview.description, "What happened.");
    }

    #[test]
    fn a_preview_keeps_what_it_has_when_the_page_ends() {
        let (tx, rx) = mpsc::channel();
        let text = r#"<meta property="og:description" content="Only text.">"#;
        tx.send(("https://a.example/".into(), text.into())).unwrap();
        drop(tx);
        let preview = wait_for_preview(&rx).unwrap();
        assert_eq!(preview.image, None);
        assert_eq!(preview.description, "Only text.");
        let (tx, rx) = mpsc::channel::<(String, String)>();
        drop(tx);
        assert!(wait_for_preview(&rx).is_err());
    }

    #[test]
    fn an_article_gives_a_preview_when_the_head_did_not() {
        let article = Article {
            title: "T".into(),
            url: "https://a.example/".into(),
            image: None,
            blocks: vec![
                Block::Text {
                    text: "short".into(),
                },
                Block::Image {
                    src: "https://cdn.example.com/p.jpg".into(),
                    alt: String::new(),
                },
                Block::Text {
                    text: "A long enough first paragraph that says what happened today.".into(),
                },
            ],
        };
        let preview = preview_from_article(&article);
        assert_eq!(
            preview.image.as_deref(),
            Some("https://cdn.example.com/p.jpg")
        );
        assert!(preview.description.starts_with("A long enough"));
    }

    #[test]
    fn nothing_loaded_is_an_error() {
        let (tx, rx) = mpsc::channel::<(String, String)>();
        drop(tx);
        assert!(wait_for_article(&rx).is_err());
    }

    #[test]
    fn reads_the_html_the_browser_hands_back() {
        assert_eq!(page_html(r#""<p>hi</p>""#).as_deref(), Some("<p>hi</p>"));
        assert_eq!(page_html("null"), None);
        assert_eq!(page_html("not json"), None);
    }

    #[test]
    fn google_news_links_need_resolving() {
        assert!(is_google_news(
            "https://news.google.com/rss/articles/CBMiAbc?oc=5"
        ));
        assert!(!is_google_news("https://www.reuters.com/world/story"));
        assert!(!is_google_news("https://news.google.com.evil.example/a"));
        assert!(!is_google_news("not a url"));
    }

    #[test]
    fn the_first_page_off_google_is_the_publisher() {
        assert_eq!(
            publisher(&url("https://www.reuters.com/world/story?x=1")).as_deref(),
            Some("https://www.reuters.com/world/story?x=1")
        );
        for stay in [
            "https://news.google.com/rss/articles/CBMiAbc",
            "https://consent.google.com/ml?continue=x",
            "https://google.com/sorry",
            "about:blank",
            "data:text/html,hi",
        ] {
            assert_eq!(publisher(&url(stay)), None, "{stay}");
        }
    }

    #[test]
    fn extracts_clean_article_paragraphs_and_strips_scripts() {
        let html = r#"<html><head>
            <title>Fallback</title>
            <meta property="og:image" content="https://cdn.example.com/photo.jpg">
        </head><body>
            <nav><p>Navigation links that should never appear in the reader view.</p></nav>
            <article>
                <h1>Main Headline</h1>
                <script><p>alert("not text")</p></script>
                <p>Short</p>
                <p>First real paragraph with enough length to be kept cleanly in reader mode.</p>
                <p>Second paragraph with <strong>bold</strong> &amp; entities for clean reading.</p>
                <p>Copyright 2026 Example Corp. All rights reserved.</p>
            </article>
        </body></html>"#;
        let article = extract(html, "https://example.com/story");
        assert_eq!(article.title, "Main Headline");
        assert_eq!(
            article.image.as_deref(),
            Some("https://cdn.example.com/photo.jpg")
        );
        assert_eq!(
            texts(&article),
            [
                "First real paragraph with enough length to be kept cleanly in reader mode.",
                "Second paragraph with bold & entities for clean reading."
            ]
        );
    }

    #[test]
    fn reads_paragraphs_written_as_divs() {
        let html = r#"<html><body><article><h1>Story</h1>
            <div data-testid="paragraph-0" class="x">BRUSSELS (Reuters) - The Commission will propose <a href="/a">new tools</a> on Wednesday.</div>
            <div data-testid="paragraph-1" class="x">A second paragraph that is long enough to be kept by the reader view.</div>
            <div data-testid="Body">Not a paragraph block, only a label for something else here.</div>
            </article></body></html>"#;
        let article = extract(html, "https://www.reuters.com/a");
        assert_eq!(
            texts(&article),
            [
                "BRUSSELS (Reuters) - The Commission will propose new tools on Wednesday.",
                "A second paragraph that is long enough to be kept by the reader view."
            ]
        );
    }

    #[test]
    fn the_biggest_article_is_the_story_not_a_teaser() {
        let html = format!(
            r#"<html><body>
            <article><p>A teaser for another story that is long enough to count here.</p></article>
            <article><h1>Real</h1><p>{P1}</p><p>{P2}</p></article>
            <article><p>Another teaser for yet another story, also long enough to count.</p></article>
            </body></html>"#
        );
        let article = extract(&html, "https://news.example/a");
        assert_eq!(texts(&article), [P1, P2]);
    }

    #[test]
    fn falls_back_to_the_whole_page_when_no_article_has_text() {
        let html = format!(
            "<html><body><article></article><div><p>{P1}</p><p>{P2}</p></div></body></html>"
        );
        let article = extract(&html, "https://news.example/a");
        assert_eq!(texts(&article), [P1, P2]);
    }

    #[test]
    fn the_title_is_not_taken_from_a_script() {
        let html = format!(
            r#"<html><head><title>Site - Story</title></head><body>
            <script>var w = "<h1>Notice</h1>";</script>
            <article><h1>Story headline</h1><p>{P1}</p><p>{P2}</p></article></body></html>"#
        );
        assert_eq!(
            extract(&html, "https://news.example/a").title,
            "Story headline"
        );
    }

    #[test]
    fn keeps_pictures_inside_the_story_in_order() {
        let html = format!(
            r#"<html><head><meta property="og:image" content="https://cdn.example.com/lead.jpg?w=1200"></head><body>
            <img src="https://cdn.example.com/before.jpg">
            <article>
              <img src="https://cdn.example.com/lead.jpg?w=300">
              <p>{P1}</p>
              <figure><img src="/photos/one.jpg" srcset="/photos/one-320.jpg 320w, /photos/one-960.jpg 960w" alt="A &amp; B"></figure>
              <img data-src="https://cdn.example.com/lazy.jpg" src="data:image/gif;base64,AAAA">
              <img src="https://cdn.example.com/logo.png">
              <img src="https://cdn.example.com/tiny.jpg" width="16" height="16">
              <img src="https://media.example.com/w140h79/thumb.jpg">
              <img src="https://cdn.example.com/thumb.jpg?w=120&q=80">
              <img src="https://static.example.com/img/clear.gif">
              <img src="https://news.example/photos/one-960.jpg?size=big">
              <img src="http://insecure.example.com/x.jpg">
              <p>{P2}</p>
              <img src="https://cdn.example.com/after.jpg">
            </article></body></html>"#
        );
        let article = extract(&html, "https://news.example/story/1");
        assert_eq!(
            images(&article),
            [
                "https://news.example/photos/one-960.jpg",
                "https://cdn.example.com/lazy.jpg",
            ]
        );
        let order: Vec<bool> = article
            .blocks
            .iter()
            .map(|b| matches!(b, Block::Text { .. }))
            .collect();
        assert_eq!(order, [true, false, false, true]);
        assert!(matches!(&article.blocks[1], Block::Image { alt, .. } if alt == "A & B"));
    }
}
