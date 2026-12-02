//! One LLM call turns the recent stories into the daily digest.

use std::collections::HashSet;
use std::sync::Mutex;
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
const MAX_INPUT_SUMMARY_CHARS: usize = 200;
const MAX_INPUT_TITLE_CHARS: usize = 300;
const MAX_CARDS: usize = 10;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Digest {
    /// Unix seconds
    pub created: i64,
    pub cards: Vec<Card>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Card {
    pub title: String,
    pub summary: String,
    pub sources: Vec<Source>,
    /// digests saved by older versions have none
    #[serde(default)]
    pub status: Option<Status>,
}

/// How settled a story is, as judged by the model.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Confirmed,
    Conditional,
    Unverified,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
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

/// Sends the recent saved stories to DeepSeek and saves the result.
#[tauri::command]
pub async fn make_digest(store: State<'_, Mutex<Store>>) -> Result<Digest, Failure> {
    let stories = lock(&store)?.stories()?;
    // the store must not stay locked while we wait for the answer
    let result = write(stories, &key::read()?).await;
    keep(&mut *lock(&store)?, result)
}

fn keep(store: &mut Store, result: Result<Digest, Failure>) -> Result<Digest, Failure> {
    let digest = result?;
    store.save_digest(&digest)?;
    Ok(digest)
}

async fn write(stories: Vec<Story>, key: &str) -> Result<Digest, Failure> {
    let now = unix_now()?;
    let stories = recent(stories, now);
    if stories.is_empty() {
        return Err(String::from("no stories from the last 36 hours").into());
    }
    let body = ask(&request(&stories), key).await?;
    Ok(Digest {
        // when it was finished: the request may run past midnight
        created: unix_now()?,
        cards: cards(&content(&body)?, &stories)?,
    })
}

fn recent(mut stories: Vec<Story>, now: i64) -> Vec<Story> {
    stories.retain(|s| s.published.is_some_and(|t| t >= now - MAX_AGE_SECS));
    stories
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
            let sources: Vec<_> = entry
                .ids
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| {
                    let index = usize::try_from(id.as_i64()?).ok()?.checked_sub(1)?;
                    let story = stories.get(index)?;
                    (used.insert(index) && names.insert(&story.source)).then(|| Source {
                        name: story.source.clone(),
                        link: story.link.clone(),
                    })
                })
                .collect();
            (!sources.is_empty()).then(|| Card {
                title: title.into(),
                summary: summary.into(),
                sources,
                status: status(&entry.status),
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
            title: format!("title {link}"),
            link: link.into(),
            summary: String::new(),
            source: source.into(),
            published,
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
}
