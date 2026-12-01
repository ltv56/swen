use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::State;

use crate::db::Store;
use crate::feed::{self, Feed, Story};

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

#[derive(Serialize)]
pub struct News {
    /// newest first
    stories: Vec<Story>,
    /// names of the feeds that could not be loaded
    failed: Vec<String>,
}

type FeedResult = (Feed, Result<Vec<Story>, String>);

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

pub(crate) fn lock(store: &Mutex<Store>) -> Result<MutexGuard<'_, Store>, String> {
    store.lock().map_err(|e| e.to_string())
}

/// What is already saved. Does not touch the network.
#[tauri::command]
pub fn saved_stories(store: State<'_, Mutex<Store>>) -> Result<Vec<Story>, String> {
    lock(&store)?.stories()
}

/// Loads every feed, saves the results and returns all saved stories.
#[tauri::command]
pub async fn refresh(store: State<'_, Mutex<Store>>) -> Result<News, String> {
    let results = fetch_all(configured_feeds()?).await?;
    save(&mut *lock(&store)?, results)
}

async fn fetch_all(feeds: Vec<Feed>) -> Result<Vec<FeedResult>, String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("swen/", env!("CARGO_PKG_VERSION")))
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;

    let tasks: Vec<_> = feeds
        .into_iter()
        .map(|feed| {
            let client = client.clone();
            tauri::async_runtime::spawn(async move {
                let result = fetch(&client, &feed).await;
                (feed, result)
            })
        })
        .collect();

    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.map_err(|e| e.to_string())?);
    }
    Ok(results)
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
    feed::parse(feed, &body, unix_now()?)
}

pub(crate) fn unix_now() -> Result<i64, String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    Ok(elapsed.as_secs() as i64)
}

/// The configured feeds, loaded into an empty store.
#[cfg(test)]
pub(crate) async fn load_all() -> Result<Vec<Story>, String> {
    let results = fetch_all(configured_feeds()?).await?;
    let mut store = Store::new(rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?)?;
    Ok(save(&mut store, results)?.stories)
}

/// A feed that failed or came back empty keeps its saved stories.
fn save(store: &mut Store, results: Vec<FeedResult>) -> Result<News, String> {
    let ids: Vec<_> = results.iter().map(|(feed, _)| feed.id.as_str()).collect();
    store.keep_only(&ids)?;
    let mut failed = Vec::new();
    for (feed, result) in results {
        match result {
            // some servers answer with an empty feed now and then
            Ok(stories) if stories.is_empty() => {}
            Ok(stories) => store.save(&feed.id, &stories)?,
            Err(error) => {
                eprintln!("{}: {error}", feed.name);
                failed.push(feed.name);
            }
        }
    }
    Ok(News {
        stories: store.stories()?,
        failed,
    })
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::feed::Kind;

    fn result(id: &str, stories: Result<&[&str], &str>) -> FeedResult {
        let feed = Feed {
            id: id.into(),
            name: format!("name {id}"),
            kind: Kind::Official,
            url: String::new(),
            host: None,
        };
        let stories = stories.map_err(String::from).map(|links| {
            links
                .iter()
                .map(|link| Story {
                    title: "t".into(),
                    link: link.to_string(),
                    summary: String::new(),
                    source: id.into(),
                    published: None,
                })
                .collect()
        });
        (feed, stories)
    }

    #[test]
    fn a_failed_feed_keeps_its_saved_stories() {
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        save(&mut store, vec![result("a", Ok(&["old"]))]).unwrap();
        let news = save(
            &mut store,
            vec![result("a", Err("timeout")), result("b", Ok(&["new"]))],
        )
        .unwrap();
        let links: Vec<_> = news.stories.iter().map(|s| s.link.as_str()).collect();
        assert_eq!(links, ["old", "new"]);
        assert_eq!(news.failed, ["name a"]);
    }

    #[test]
    fn an_empty_answer_keeps_the_saved_stories() {
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        save(&mut store, vec![result("a", Ok(&["old"]))]).unwrap();
        let news = save(&mut store, vec![result("a", Ok(&[]))]).unwrap();
        assert_eq!(news.stories.len(), 1);
    }

    #[test]
    fn the_bundled_feed_list_is_valid() {
        let feeds = configured_feeds().unwrap();
        assert!(!feeds.is_empty());
        // stories are saved under the id
        let ids: std::collections::HashSet<_> = feeds.iter().map(|f| &f.id).collect();
        assert_eq!(ids.len(), feeds.len());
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
        let results =
            tauri::async_runtime::block_on(fetch_all(configured_feeds().unwrap())).unwrap();
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let news = save(&mut store, results).unwrap();
        println!("{} stories, failed: {:?}", news.stories.len(), news.failed);
        assert!(news.failed.is_empty());
    }
}
