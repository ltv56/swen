use std::cmp::Reverse;
use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::feed::{self, Feed, Story};

const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize)]
pub struct News {
    /// newest first
    stories: Vec<Story>,
    /// names of the feeds that could not be loaded
    failed: Vec<String>,
}

const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

fn configured_feeds() -> Result<Vec<Feed>, String> {
    serde_json::from_str(include_str!("../../feeds.json")).map_err(|e| e.to_string())
}

fn append(body: &mut Vec<u8>, chunk: &[u8]) -> Result<(), String> {
    if body.len() + chunk.len() > MAX_BODY_BYTES {
        return Err("feed is too large".into());
    }
    body.extend_from_slice(chunk);
    Ok(())
}

#[tauri::command]
pub async fn get_news() -> Result<News, String> {
    let feeds = configured_feeds()?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("swen/", env!("CARGO_PKG_VERSION")))
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;

    let tasks: Vec<_> = feeds
        .into_iter()
        .map(|feed| {
            let client = client.clone();
            let name = feed.name.clone();
            let task = tauri::async_runtime::spawn(async move { fetch(&client, &feed).await });
            (name, task)
        })
        .collect();

    let mut results = Vec::new();
    for (name, task) in tasks {
        let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
        results.push((name, result));
    }
    Ok(combine(results))
}

async fn fetch(client: &reqwest::Client, feed: &Feed) -> Result<Vec<Story>, String> {
    let mut response = client
        .get(&feed.url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.to_string())?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        append(&mut body, &chunk)?;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs() as i64;
    feed::parse(feed, &body, now)
}

/// One broken feed must not hide the others.
fn combine(results: Vec<(String, Result<Vec<Story>, String>)>) -> News {
    let mut news = News {
        stories: Vec::new(),
        failed: Vec::new(),
    };
    for (name, result) in results {
        match result {
            Ok(stories) => news.stories.extend(stories),
            Err(error) => {
                eprintln!("{name}: {error}");
                news.failed.push(name);
            }
        }
    }
    // undated stories go last
    news.stories.sort_by_key(|s| Reverse(s.published));
    // two feeds can carry the same article; keep the first
    let mut seen = HashSet::new();
    news.stories.retain(|s| seen.insert(s.link.clone()));
    news
}

#[cfg(test)]
mod tests {
    use super::*;

    fn story(title: &str, published: Option<i64>) -> Story {
        Story {
            title: title.into(),
            link: format!("https://example.com/{published:?}"),
            summary: String::new(),
            source: "Example".into(),
            published,
        }
    }

    #[test]
    fn keeps_good_feeds_and_sorts_newest_first() {
        let news = combine(vec![
            (
                "a".into(),
                Ok(vec![story("undated", None), story("old", Some(1))]),
            ),
            ("broken".into(), Err("timeout".into())),
            ("b".into(), Ok(vec![story("new", Some(2))])),
        ]);
        let titles: Vec<_> = news.stories.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["new", "old", "undated"]);
        assert_eq!(news.failed, ["broken"]);
    }

    #[test]
    fn the_bundled_feed_list_is_valid() {
        assert!(!configured_feeds().unwrap().is_empty());
    }

    #[test]
    fn shows_a_link_only_once() {
        let news = combine(vec![
            ("a".into(), Ok(vec![story("first", Some(2))])),
            (
                "b".into(),
                Ok(vec![Story {
                    link: "https://example.com/Some(2)".into(),
                    ..story("again", Some(1))
                }]),
            ),
        ]);
        assert_eq!(news.stories.len(), 1);
        assert_eq!(news.stories[0].title, "first");
    }

    #[test]
    fn stops_reading_an_oversized_feed() {
        let mut body = vec![0; MAX_BODY_BYTES - 1];
        assert!(append(&mut body, &[0]).is_ok());
        assert!(append(&mut body, &[0]).is_err());
    }

    /// Hits the real feeds: `cargo test -- --ignored --nocapture`
    #[test]
    #[ignore = "needs the network"]
    fn loads_the_configured_feeds() {
        let news = tauri::async_runtime::block_on(get_news()).unwrap();
        let mut counts = std::collections::BTreeMap::new();
        for s in &news.stories {
            *counts.entry(s.source.as_str()).or_insert(0) += 1;
        }
        println!("{} stories, failed: {:?}", news.stories.len(), news.failed);
        println!("{counts:?}");
        for s in news.stories.iter().take(5) {
            println!("{} | {} | {:.100}", s.source, s.title, s.summary);
        }
        assert!(news.failed.is_empty());
    }
}
