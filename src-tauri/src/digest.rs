//! One LLM call turns the recent stories into the daily digest.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use crate::db::Store;
use crate::feed::Story;
use crate::key;
use crate::news::{lock, unix_now};

const URL: &str = "https://api.deepseek.com/chat/completions";
const MODEL: &str = "deepseek-flash";
const PROMPT: &str = include_str!("../prompts/digest.md");
const TIMEOUT: Duration = Duration::from_secs(180);
const MAX_AGE_SECS: i64 = 36 * 3600;
const DEDUP_DIGESTS: usize = 2;
const MAX_INPUT_SUMMARY_CHARS: usize = 600;
const MAX_INPUT_TITLE_CHARS: usize = 300;
const MAX_CARDS: usize = 10;
const OG_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_OG_BYTES: usize = 96 * 1024;

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct Digest {
    /// Unix seconds
    pub created: i64,
    pub cards: Vec<Card>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct Card {
    pub title: String,
    pub summary: String,
    pub sources: Vec<Source>,
    /// digests saved by older versions have none
    #[serde(default)]
    pub status: Option<Status>,
    #[serde(default)]
    pub image: Option<String>,
}

/// How settled a story is, as judged by the model.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Confirmed,
    Conditional,
    Unverified,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct Source {
    pub name: String,
    pub link: String,
}

#[derive(Serialize, Debug)]
pub struct Failure {
    /// the user has to enter another key
    pub rejected_key: bool,
    pub message: String,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            rejected_key: false,
            message,
        }
    }
}

#[tauri::command]
pub fn saved_digest(store: State<'_, Mutex<Store>>) -> Result<Option<Digest>, String> {
    lock(&store)?.digest()
}

#[tauri::command]
pub fn saved_digests(store: State<'_, Mutex<Store>>) -> Result<Vec<Digest>, String> {
    lock(&store)?.digests()
}

const COVER_PARALLEL: usize = 4;

/// Fills missing cover images on the latest saved digest (from saved stories or og:image).
#[tauri::command]
pub async fn fill_digest_images(
    app: tauri::AppHandle,
    store: State<'_, Mutex<Store>>,
) -> Result<Option<Digest>, String> {
    let (mut digest, story_images) = {
        let guard = lock(&store)?;
        let Some(digest) = guard.digest()? else {
            return Ok(None);
        };
        let needs_work = digest.cards.iter().any(|c| match &c.image {
            None => true,
            Some(url) => {
                crate::feed::is_tiny_thumb(url) || crate::feed::upgrade_image_url(url) != *url
            }
        });
        if !needs_work {
            return Ok(Some(digest));
        }
        let map: std::collections::HashMap<String, String> = guard
            .stories()?
            .into_iter()
            .filter_map(|s| s.image.map(|img| (s.link, img)))
            .collect();
        (digest, map)
    };

    let original = digest.clone();
    let mut changed = false;
    for card in &mut digest.cards {
        if let Some(existing) = &card.image {
            let upgraded = crate::feed::upgrade_image_url(existing);
            if crate::feed::is_tiny_thumb(&upgraded) {
                card.image = None;
                changed = true;
            } else if upgraded != *existing {
                card.image = Some(upgraded);
                changed = true;
            }
        }
        if card.image.is_none() {
            if let Some(img) = card
                .sources
                .iter()
                .find_map(|s| story_images.get(&s.link))
                .map(|u| crate::feed::upgrade_image_url(u))
                .filter(|u| !crate::feed::is_tiny_thumb(u))
            {
                card.image = Some(img);
                changed = true;
            }
        }
    }

    if enrich_images(&mut digest.cards).await {
        changed = true;
    }

    // google news links have no photo of their own: open them in hidden windows, a few at a time
    let missing: Vec<usize> = (0..digest.cards.len())
        .filter(|&i| digest.cards[i].image.is_none())
        .collect();
    for batch in missing.chunks(COVER_PARALLEL) {
        let tasks: Vec<_> = batch
            .iter()
            .map(|&idx| {
                let app = app.clone();
                let links: Vec<String> = digest.cards[idx]
                    .sources
                    .iter()
                    .map(|s| s.link.clone())
                    .collect();
                tauri::async_runtime::spawn(async move {
                    for link in links {
                        if let Some(img) = crate::reader::google_cover(&app, &link).await {
                            return (idx, Some(img));
                        }
                    }
                    (idx, None)
                })
            })
            .collect();
        for task in tasks {
            if let Ok((idx, Some(img))) = task.await {
                digest.cards[idx].image = Some(img);
                changed = true;
            }
        }
    }

    if changed && !lock(&store)?.update_digest_if_unchanged(&original, &digest)? {
        return Ok(None);
    }
    Ok(Some(digest))
}

static WRITING: OnceLock<tauri::async_runtime::Mutex<()>> = OnceLock::new();

/// Sends the recent saved stories to DeepSeek and saves the result.
/// Returns `Ok(None)` when every recent story was already covered in the last digests.
#[tauri::command]
pub async fn make_digest(store: State<'_, Mutex<Store>>) -> Result<Option<Digest>, Failure> {
    let _writing = WRITING
        .get_or_init(|| tauri::async_runtime::Mutex::new(()))
        .lock()
        .await;
    let (stories, seen) = {
        let guard = lock(&store)?;
        (guard.stories()?, recent_digest_links(&guard.digests()?))
    };
    // the store must not stay locked while we wait for the answer
    let Some(digest) = write(stories, &seen, &key::read()?).await? else {
        return Ok(None);
    };
    Ok(Some(keep(&mut *lock(&store)?, Ok(digest))?))
}

fn keep(store: &mut Store, result: Result<Digest, Failure>) -> Result<Digest, Failure> {
    let digest = result?;
    store.save_digest(&digest)?;
    Ok(digest)
}

async fn write(
    stories: Vec<Story>,
    seen: &HashSet<String>,
    key: &str,
) -> Result<Option<Digest>, Failure> {
    let now = unix_now()?;
    let stories = select_stories(stories, seen, now)?;
    if stories.is_empty() {
        return Ok(None);
    }
    let body = ask(&request(&stories), key).await?;
    let mut cards = cards(&content(&body)?, &stories)?;
    enrich_images(&mut cards).await;
    Ok(Some(Digest {
        // when it was finished: the request may run past midnight
        created: unix_now()?,
        cards,
    }))
}

async fn enrich_images(cards: &mut [Card]) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .timeout(OG_TIMEOUT)
        .build()
    else {
        return false;
    };

    let mut tasks = Vec::new();
    for (idx, card) in cards.iter().enumerate() {
        if card.image.is_some() {
            continue;
        }
        let links: Vec<String> = card.sources.iter().map(|s| s.link.clone()).collect();
        let client = client.clone();
        tasks.push(tauri::async_runtime::spawn(async move {
            for link in links {
                if let Some(img) = fetch_og_image(&client, &link).await {
                    return (idx, Some(img));
                }
            }
            (idx, None)
        }));
    }

    let mut changed = false;
    for task in tasks {
        if let Ok((idx, Some(img))) = task.await {
            cards[idx].image = Some(img);
            changed = true;
        }
    }
    changed
}

async fn fetch_og_image(client: &reqwest::Client, url: &str) -> Option<String> {
    let mut response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        buf.extend_from_slice(&chunk);
        if buf.len() >= MAX_OG_BYTES {
            break;
        }
    }
    let html = String::from_utf8_lossy(&buf);
    extract_og_image(&html)
}

fn extract_og_image(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("<meta") {
        let start = offset + pos;
        let rest_lower = &lower[start..];
        let end = rest_lower.find('>')?;
        let tag = &html[start..start + end];
        let tag_lower = &rest_lower[..end];
        let prop = meta_attr(tag, tag_lower, "property")
            .or_else(|| meta_attr(tag, tag_lower, "name"))
            .map(|s| s.trim().to_ascii_lowercase());
        if matches!(
            prop.as_deref(),
            Some("og:image" | "og:image:secure_url" | "twitter:image" | "twitter:image:src")
        ) {
            if let Some(content) = meta_attr(tag, tag_lower, "content") {
                let decoded = html_escape::decode_html_entities(content.trim());
                let url = decoded.trim();
                if crate::feed::is_https_url(url) && !is_generic_logo(url) {
                    return Some(url.to_string());
                }
            }
        }
        offset = start + end + 1;
    }
    None
}

fn is_generic_logo(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("lh3.googleusercontent.com/j6_cofb")
        || lower.contains("news.google.com")
        || lower.ends_with(".svg")
}

fn meta_attr<'a>(tag: &'a str, tag_lower: &str, name: &str) -> Option<&'a str> {
    let mut i = 0;
    while let Some(pos) = tag_lower[i..].find(name) {
        let start = i + pos;
        let before_ok = start == 0 || tag_lower.as_bytes()[start - 1].is_ascii_whitespace();
        let after = &tag_lower[start + name.len()..];
        if before_ok {
            if let Some(eq_rest) = after.trim_start().strip_prefix('=') {
                let eq_offset = tag.len() - eq_rest.len();
                let val_part = tag[eq_offset..].trim_start();
                if let Some(q) = val_part.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    let inner = &val_part[q.len_utf8()..];
                    return inner.find(q).map(|end| &inner[..end]);
                }
                let end = val_part
                    .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
                    .unwrap_or(val_part.len());
                return Some(&val_part[..end]);
            }
        }
        i = start + name.len();
    }
    None
}

fn recent(mut stories: Vec<Story>, now: i64) -> Vec<Story> {
    stories.retain(|s| s.published.is_some_and(|t| t >= now - MAX_AGE_SECS));
    stories
}

fn recent_digest_links(digests: &[Digest]) -> HashSet<String> {
    digests
        .iter()
        .take(DEDUP_DIGESTS)
        .flat_map(|d| &d.cards)
        .flat_map(|c| &c.sources)
        .map(|s| s.link.clone())
        .collect()
}

fn select_stories(
    stories: Vec<Story>,
    seen: &HashSet<String>,
    now: i64,
) -> Result<Vec<Story>, String> {
    let mut stories = recent(stories, now);
    if stories.is_empty() {
        return Err("no stories from the last 36 hours".into());
    }
    stories.retain(|s| !seen.contains(&s.link));
    Ok(stories)
}

fn request(stories: &[Story]) -> Value {
    let items: Vec<_> = stories
        .iter()
        .zip(1..)
        .map(|(s, number)| {
            let text: String = s.summary.chars().take(MAX_INPUT_SUMMARY_CHARS).collect();
            let title: String = s.title.chars().take(MAX_INPUT_TITLE_CHARS).collect();
            let source: String = s.source.chars().take(MAX_INPUT_TITLE_CHARS).collect();
            format!("{number}. [{source}] {title} | {text}")
        })
        .collect();
    json!({
        "model": MODEL,
        "messages": [
            {"role": "system", "content": PROMPT},
            {"role": "user", "content": items.join("\n")},
        ],
        "response_format": {"type": "json_object"},
        // without thinking it merges events that are only related
        "thinking": {"type": "enabled"},
        "reasoning_effort": "low",
    })
}

/// The body of a successful answer.
async fn ask(request: &Value, key: &str) -> Result<String, Failure> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("swen/", env!("CARGO_PKG_VERSION")))
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .post(URL)
        .bearer_auth(key)
        .header("content-type", "application/json")
        .body(request.to_string())
        .send()
        .await
        .map_err(|e| format!("no answer from DeepSeek ({e})"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(status_failure(status.as_u16()));
    }
    Ok(response.text().await.map_err(|e| e.to_string())?)
}

fn status_failure(status: u16) -> Failure {
    let message = match status {
        401 => "DeepSeek rejected the API key".into(),
        402 => "the DeepSeek account has no balance left".into(),
        _ => format!("DeepSeek answered with error {status}"),
    };
    Failure {
        rejected_key: status == 401,
        message,
    }
}

/// The text the model wrote.
fn content(body: &str) -> Result<String, String> {
    let body: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let choice = &body["choices"][0];
    if choice["finish_reason"] != "stop" {
        return Err("DeepSeek did not finish its answer".into());
    }
    let content = choice["message"]["content"].as_str();
    content
        .map(String::from)
        .ok_or_else(|| "DeepSeek sent no text".into())
}

#[derive(Deserialize)]
struct Reply {
    stories: Vec<Entry>,
}

// the model may leave things out
#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
struct Entry {
    title: String,
    summary: String,
    // any JSON, so that bad ids do not spoil the whole reply
    ids: Value,
    // any JSON, so that a bad one does not spoil the whole reply
    status: Value,
}

fn status(value: &Value) -> Option<Status> {
    let word = value.as_str()?.trim().to_lowercase();
    serde_json::from_value(word.into()).ok()
}

/// `stories` are the ones sent, numbered from 1.
fn cards(reply: &str, stories: &[Story]) -> Result<Vec<Card>, String> {
    let reply: Reply = serde_json::from_str(reply)
        .map_err(|e| format!("DeepSeek's answer could not be read ({e})"))?;
    let mut used = HashSet::new();
    let cards: Vec<_> = reply
        .stories
        .into_iter()
        .filter_map(|entry| {
            let (title, summary) = (entry.title.trim(), entry.summary.trim());
            if title.is_empty() || summary.is_empty() {
                return None;
            }
            let mut names = HashSet::new();
            let mut image = None;
            let sources: Vec<_> = entry
                .ids
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| {
                    let index = usize::try_from(id.as_i64()?).ok()?.checked_sub(1)?;
                    let story = stories.get(index)?;
                    (used.insert(index) && names.insert(&story.source)).then(|| {
                        if image.is_none() {
                            image.clone_from(&story.image);
                        }
                        Source {
                            name: story.source.clone(),
                            link: story.link.clone(),
                        }
                    })
                })
                .collect();
            (!sources.is_empty()).then(|| Card {
                title: title.into(),
                summary: summary.into(),
                sources,
                status: status(&entry.status),
                image,
            })
        })
        .take(MAX_CARDS)
        .collect();
    if cards.is_empty() {
        return Err("DeepSeek's answer had no stories".into());
    }
    Ok(cards)
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use serde_json::json;

    use super::*;

    fn story(link: &str, source: &str, published: Option<i64>) -> Story {
        Story {
            feed: "test".into(),
            title: format!("title {link}"),
            link: link.into(),
            summary: String::new(),
            source: source.into(),
            published,
            image: None,
        }
    }

    fn three() -> Vec<Story> {
        vec![
            story("a", "BBC", Some(1)),
            story("b", "Reuters", Some(1)),
            story("c", "BBC", Some(1)),
        ]
    }

    fn entry(title: &str, ids: &[i64]) -> serde_json::Value {
        json!({"title": title, "summary": "s", "ids": ids})
    }

    fn read(entries: Vec<serde_json::Value>) -> Result<Vec<Card>, String> {
        cards(&json!({ "stories": entries }).to_string(), &three())
    }

    fn links(card: &Card) -> Vec<&str> {
        card.sources.iter().map(|s| s.link.as_str()).collect()
    }

    #[test]
    fn only_stories_of_the_last_36_hours_are_sent() {
        let now = 1_000_000;
        let stories = vec![
            story("new", "x", Some(now - MAX_AGE_SECS)),
            story("old", "x", Some(now - MAX_AGE_SECS - 1)),
            story("undated", "x", None),
        ];
        let kept: Vec<_> = recent(stories, now).into_iter().map(|s| s.link).collect();
        assert_eq!(kept, ["new"]);
    }

    #[test]
    fn drops_links_from_the_last_two_digests() {
        let now = 1_000_000;
        let digest_with = |created: i64, link: &str| Digest {
            created,
            cards: vec![Card {
                title: "T".into(),
                summary: "S".into(),
                sources: vec![Source {
                    name: "BBC".into(),
                    link: link.into(),
                }],
                status: None,
                image: None,
            }],
        };
        // newest first: d3 and d2 are deduped, d1 (3rd) is outside the window
        let history = vec![
            digest_with(300, "a"),
            digest_with(200, "b"),
            digest_with(100, "c"),
        ];
        let seen = recent_digest_links(&history);
        let stories = vec![
            story("a", "BBC", Some(now)),
            story("b", "BBC", Some(now)),
            story("c", "BBC", Some(now)),
            story("d", "BBC", Some(now)),
            story("old", "BBC", Some(now - MAX_AGE_SECS - 1)),
        ];
        let kept: Vec<_> = select_stories(stories, &seen, now)
            .unwrap()
            .into_iter()
            .map(|s| s.link)
            .collect();
        assert_eq!(kept, ["c", "d"]);

        let all_seen = vec![story("a", "BBC", Some(now))];
        assert!(select_stories(all_seen, &seen, now).unwrap().is_empty());

        let only_old = vec![story("x", "BBC", Some(now - MAX_AGE_SECS - 1))];
        assert_eq!(
            select_stories(only_old, &seen, now).unwrap_err(),
            "no stories from the last 36 hours"
        );
    }

    #[test]
    fn links_and_names_come_from_our_stories() {
        let cards = read(vec![entry("T", &[2, 1])]).unwrap();
        assert_eq!(cards[0].title, "T");
        assert_eq!(links(&cards[0]), ["b", "a"]);
        assert_eq!(cards[0].sources[0].name, "Reuters");
    }

    #[test]
    fn a_publisher_is_listed_once() {
        let cards = read(vec![entry("T", &[1, 3])]).unwrap();
        assert_eq!(links(&cards[0]), ["a"]);
    }

    #[test]
    fn drops_unknown_and_reused_numbers() {
        let cards = read(vec![
            entry("first", &[1, 0, 9, -1]),
            entry("reuses", &[1]),
            entry("second", &[1, 2]),
        ])
        .unwrap();
        let titles: Vec<_> = cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["first", "second"]);
        assert_eq!(links(&cards[0]), ["a"]);
        assert_eq!(links(&cards[1]), ["b"]);
    }

    #[test]
    fn a_bad_number_does_not_spoil_the_reply() {
        let mut story = entry("T", &[]);
        story["ids"] = json!(["x", null, 1.5, 2]);
        let cards = read(vec![story]).unwrap();
        assert_eq!(links(&cards[0]), ["b"]);
    }

    #[test]
    fn ids_that_are_not_a_list_leave_the_other_entries_alone() {
        for bad in [json!(null), json!({"a": 1}), json!(2)] {
            let mut broken = entry("broken", &[]);
            broken["ids"] = bad;
            let cards = read(vec![broken, entry("ok", &[1])]).unwrap();
            assert_eq!(cards.len(), 1);
            assert_eq!(cards[0].title, "ok");
        }
    }

    #[test]
    fn a_long_headline_is_cut_before_it_is_sent() {
        let mut long = story("a", "BBC", Some(1));
        long.title = "x".repeat(100_000);
        let body = request(&[long]);
        let sent = body["messages"][1]["content"].as_str().unwrap();
        assert_eq!(
            sent,
            format!("1. [BBC] {} | ", "x".repeat(MAX_INPUT_TITLE_CHARS))
        );
    }

    #[test]
    fn drops_entries_without_text() {
        let cards = read(vec![
            entry("  ", &[1]),
            json!({"title": "no summary", "ids": [2]}),
            entry("ok", &[2]),
        ])
        .unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].title, "ok");
    }

    #[test]
    fn a_status_reaches_the_card() {
        for (word, status) in [
            ("confirmed", Status::Confirmed),
            ("conditional", Status::Conditional),
            ("unverified", Status::Unverified),
        ] {
            let mut story = entry("T", &[1]);
            story["status"] = json!(word);
            assert_eq!(read(vec![story]).unwrap()[0].status, Some(status));
        }
    }

    #[test]
    fn the_case_and_spaces_of_a_status_do_not_matter() {
        let mut story = entry("T", &[1]);
        story["status"] = json!(" Unverified ");
        assert_eq!(
            read(vec![story]).unwrap()[0].status,
            Some(Status::Unverified)
        );
    }

    #[test]
    fn an_unusable_status_gives_no_label_and_keeps_the_card() {
        for bad in [json!("rumour"), json!(null), json!(3)] {
            let mut story = entry("T", &[1]);
            story["status"] = bad;
            assert_eq!(read(vec![story]).unwrap()[0].status, None);
        }
        assert_eq!(read(vec![entry("T", &[1])]).unwrap()[0].status, None);
    }

    #[test]
    fn a_card_saved_without_a_status_still_loads() {
        let saved = json!({"title": "T", "summary": "s", "sources": []});
        let card: Card = serde_json::from_value(saved).unwrap();
        assert_eq!(card.status, None);
    }

    #[test]
    fn keeps_at_most_10_entries() {
        let stories: Vec<_> = (0..12)
            .map(|i| story(&i.to_string(), "x", Some(1)))
            .collect();
        let entries: Vec<_> = (1..=12).map(|i| entry("T", &[i])).collect();
        let reply = json!({ "stories": entries }).to_string();
        assert_eq!(cards(&reply, &stories).unwrap().len(), 10);
    }

    #[test]
    fn a_failed_run_keeps_the_old_digest() {
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let old = Digest {
            created: 1,
            cards: read(vec![entry("old", &[1])]).unwrap(),
        };
        keep(&mut store, Ok(old)).unwrap();
        assert!(keep(&mut store, Err(status_failure(500))).is_err());
        assert_eq!(store.digest().unwrap().unwrap().created, 1);
    }

    #[test]
    fn a_401_means_the_key_was_rejected() {
        assert!(status_failure(401).rejected_key);
        assert!(!status_failure(402).rejected_key);
        assert!(status_failure(402).message.contains("balance"));
    }

    #[test]
    fn a_cut_off_answer_is_an_error() {
        let body = |reason: &str| {
            json!({"choices": [{"finish_reason": reason, "message": {"content": "x"}}]}).to_string()
        };
        assert_eq!(content(&body("stop")).unwrap(), "x");
        assert!(content(&body("length")).is_err());
        assert!(content("{}").is_err());
    }

    /// Real feeds and a real call with the saved key (costs money):
    /// `cargo test writes_a_real_digest -- --ignored --nocapture`
    #[test]
    #[ignore = "needs the network and a saved key"]
    fn writes_a_real_digest() {
        key::init();
        tauri::async_runtime::block_on(async {
            let stories = crate::news::load_all().await.unwrap();
            let sent = recent(stories, unix_now().unwrap());
            let started = std::time::Instant::now();
            let body = ask(&request(&sent), &key::read().unwrap()).await.unwrap();
            println!("{} stories sent, {:?}", sent.len(), started.elapsed());
            println!(
                "usage: {}",
                serde_json::from_str::<Value>(&body).unwrap()["usage"]
            );
            for card in cards(&content(&body).unwrap(), &sent).unwrap() {
                println!("\n{} [{:?}]\n{}", card.title, card.status, card.summary);
                for source in card.sources {
                    let story = sent.iter().find(|s| s.link == source.link).unwrap();
                    println!("  - {}: {}", source.name, story.title);
                }
            }
        });
    }

    #[test]
    fn an_unusable_reply_is_an_error() {
        assert!(cards("not json", &three()).is_err());
        assert!(read(vec![]).is_err());
        assert!(read(vec![entry("T", &[99])]).is_err());
    }

    #[test]
    fn extracts_og_and_twitter_images() {
        let html = r#"<html><head>
            <meta content="https://cdn.example.com/hero.jpg?a=1&amp;b=2" property="og:image">
        </head></html>"#;
        assert_eq!(
            extract_og_image(html).as_deref(),
            Some("https://cdn.example.com/hero.jpg?a=1&b=2")
        );
        let tw = r#"<meta name="twitter:image" content="https://cdn.example.com/tw.png"/>"#;
        assert_eq!(
            extract_og_image(tw).as_deref(),
            Some("https://cdn.example.com/tw.png")
        );
        let logo = r#"<meta property="og:image" content="https://news.google.com/logo.png"/>"#;
        assert_eq!(extract_og_image(logo), None);
    }
}
