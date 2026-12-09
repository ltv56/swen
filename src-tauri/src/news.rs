use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::db::{SavedItem, Store};
use crate::feed::{self, Feed, Kind, Story};

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;
const DISABLED_FEEDS: &str = "disabled_feeds";
const CUSTOM_FEEDS: &str = "custom_feeds";
const THEME_SETTING: &str = "theme";

#[derive(Serialize)]
pub struct FeedInfo {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub custom: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct CustomFeed {
    id: String,
    name: String,
    url: String,
}

#[derive(Serialize)]
pub struct News {
    /// newest first
    stories: Vec<Story>,
    /// names of the feeds that could not be loaded
    failed: Vec<String>,
}

type FeedResult = (Feed, Result<Vec<Story>, String>);

fn bundled_feeds() -> Result<Vec<Feed>, String> {
    serde_json::from_str(include_str!("../../feeds.json")).map_err(|e| e.to_string())
}

fn disabled_feed_ids(store: &Store) -> Result<HashSet<String>, String> {
    let Some(raw) = store.setting(DISABLED_FEEDS)? else {
        return Ok(HashSet::new());
    };
    Ok(serde_json::from_str(&raw).unwrap_or_default())
}

fn custom_feeds(store: &Store) -> Result<Vec<CustomFeed>, String> {
    let Some(raw) = store.setting(CUSTOM_FEEDS)? else {
        return Ok(Vec::new());
    };
    Ok(serde_json::from_str(&raw).unwrap_or_default())
}

fn active_feeds(store: &Store) -> Result<Vec<Feed>, String> {
    let disabled = disabled_feed_ids(store)?;
    let mut list: Vec<Feed> = bundled_feeds()?
        .into_iter()
        .filter(|f| !disabled.contains(&f.id))
        .collect();
    for custom in custom_feeds(store)? {
        if !disabled.contains(&custom.id) {
            list.push(Feed {
                id: custom.id,
                name: custom.name,
                kind: Kind::Official,
                url: custom.url,
                host: None,
            });
        }
    }
    Ok(list)
}

#[tauri::command]
pub fn feeds(store: State<'_, Mutex<Store>>) -> Result<Vec<FeedInfo>, String> {
    let store = lock(&store)?;
    let disabled = disabled_feed_ids(&store)?;
    let mut out: Vec<FeedInfo> = bundled_feeds()?
        .into_iter()
        .map(|f| FeedInfo {
            enabled: !disabled.contains(&f.id),
            id: f.id,
            name: f.name,
            url: f.url,
            custom: false,
        })
        .collect();
    for c in custom_feeds(&store)? {
        out.push(FeedInfo {
            enabled: !disabled.contains(&c.id),
            id: c.id,
            name: c.name,
            url: c.url,
            custom: true,
        });
    }
    Ok(out)
}

#[tauri::command]
pub fn set_feed_enabled(
    id: String,
    enabled: bool,
    store: State<'_, Mutex<Store>>,
) -> Result<(), String> {
    let mut store = lock(&store)?;
    let mut disabled = disabled_feed_ids(&store)?;
    if enabled {
        disabled.remove(&id);
    } else {
        disabled.insert(id);
    }
    let json = serde_json::to_string(&disabled).map_err(|e| e.to_string())?;
    store.set_setting(DISABLED_FEEDS, &json)
}

#[tauri::command]
pub fn add_custom_feed(
    name: String,
    url: String,
    store: State<'_, Mutex<Store>>,
) -> Result<FeedInfo, String> {
    let name = name.trim().to_string();
    let url = url.trim().to_string();
    if name.is_empty() {
        return Err("Enter a feed name".into());
    }
    if !feed::is_https_url(&url) {
        return Err("Feed URL must start with https://".into());
    }
    let mut store = lock(&store)?;
    let mut list = custom_feeds(&store)?;
    if list.iter().any(|c| c.url == url) {
        return Err("This feed URL is already added".into());
    }
    let slug: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let id = format!("custom-{}-{}", slug.trim_matches('-'), unix_now()?);
    let entry = CustomFeed {
        id: id.clone(),
        name: name.clone(),
        url: url.clone(),
    };
    list.push(entry);
    let json = serde_json::to_string(&list).map_err(|e| e.to_string())?;
    store.set_setting(CUSTOM_FEEDS, &json)?;
    Ok(FeedInfo {
        id,
        name,
        url,
        enabled: true,
        custom: true,
    })
}

#[tauri::command]
pub fn remove_custom_feed(id: String, store: State<'_, Mutex<Store>>) -> Result<(), String> {
    let mut store = lock(&store)?;
    let mut list = custom_feeds(&store)?;
    list.retain(|c| c.id != id);
    let json = serde_json::to_string(&list).map_err(|e| e.to_string())?;
    store.set_setting(CUSTOM_FEEDS, &json)?;
    let mut disabled = disabled_feed_ids(&store)?;
    disabled.remove(&id);
    let djson = serde_json::to_string(&disabled).map_err(|e| e.to_string())?;
    store.set_setting(DISABLED_FEEDS, &djson)
}

#[tauri::command]
pub fn mark_read(link: String, store: State<'_, Mutex<Store>>) -> Result<(), String> {
    lock(&store)?.mark_read(&link, unix_now()?)
}

#[tauri::command]
pub fn read_links(store: State<'_, Mutex<Store>>) -> Result<Vec<String>, String> {
    lock(&store)?.read_links()
}

#[tauri::command]
pub fn saved_items(store: State<'_, Mutex<Store>>) -> Result<Vec<SavedItem>, String> {
    lock(&store)?.saved_items()
}

#[tauri::command]
pub fn toggle_saved(
    link: String,
    title: String,
    summary: String,
    source: String,
    image: Option<String>,
    store: State<'_, Mutex<Store>>,
) -> Result<bool, String> {
    let item = SavedItem {
        link,
        title,
        summary,
        source,
        image: image.filter(|u| feed::is_https_url(u)),
        saved_at: unix_now()?,
    };
    lock(&store)?.toggle_saved(&item)
}

#[tauri::command]
pub fn theme(store: State<'_, Mutex<Store>>) -> Result<String, String> {
    Ok(lock(&store)?
        .setting(THEME_SETTING)?
        .filter(|v| v == "light" || v == "dark")
        .unwrap_or_else(|| "dark".into()))
}

#[tauri::command]
pub fn set_theme(theme: String, store: State<'_, Mutex<Store>>) -> Result<(), String> {
    if theme != "dark" && theme != "light" {
        return Err("theme must be dark or light".into());
    }
    lock(&store)?.set_setting(THEME_SETTING, &theme)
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
    let feeds = {
        let guard = lock(&store)?;
        active_feeds(&guard)?
    };
    let results = fetch_all(feeds).await?;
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

async fn get(client: &reqwest::Client, url: &str) -> reqwest::Result<reqwest::Response> {
    client.get(url).send().await?.error_for_status()
}

async fn fetch(client: &reqwest::Client, feed: &Feed) -> Result<Vec<Story>, String> {
    let mut response = match get(client, &feed.url).await {
        // small hosts (hnrss.org) time out now and then, one more try is enough
        Err(error) if error.is_timeout() || error.is_connect() => get(client, &feed.url).await,
        other => other,
    }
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
    let results = fetch_all(bundled_feeds()?).await?;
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
                    feed: id.into(),
                    title: "t".into(),
                    link: link.to_string(),
                    summary: String::new(),
                    source: id.into(),
                    published: None,
                    image: None,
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
        let feeds = bundled_feeds().unwrap();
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
        let results = tauri::async_runtime::block_on(fetch_all(bundled_feeds().unwrap())).unwrap();
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let news = save(&mut store, results).unwrap();
        println!("{} stories, failed: {:?}", news.stories.len(), news.failed);
        assert!(news.failed.is_empty());
    }
}
