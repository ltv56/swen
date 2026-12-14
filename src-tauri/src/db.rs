use std::collections::HashSet;
use std::path::Path;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::digest::Digest;
use crate::feed::Story;
use crate::schedule::SETTING as AUTO_DIGEST;

const MAX_DIGEST_HISTORY: usize = 14;
const MAX_READ_LINKS: usize = 1000;

/// What the story's own page says about itself: a photo and a line of text.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default)]
pub struct Preview {
    pub image: Option<String>,
    pub description: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct SavedItem {
    pub link: String,
    pub title: String,
    pub summary: String,
    pub source: String,
    pub image: Option<String>,
    /// Unix seconds
    pub saved_at: i64,
}

/// Stories of the last successful load of each feed.
pub struct Store(Connection);

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let connection = Connection::open(path).map_err(text)?;
        // one transaction, so a file that turns out to be unusable is left as it was
        connection.execute_batch("BEGIN").map_err(text)?;
        let store = Self::new(connection).and_then(|store| {
            // a table with other columns, or a damaged page, only fails on first use
            store.stories()?;
            store.digest()?;
            store.setting("probe")?;
            Ok(store)
        });
        match store {
            Ok(store) => {
                store.0.execute_batch("COMMIT").map_err(text)?;
                Ok(store)
            }
            Err(error) => Err(error),
        }
    }

    /// A store that is only kept in memory when the file cannot be used. The file is not touched.
    pub fn open_or_memory(path: &Path) -> (Self, Option<String>) {
        match Self::open(path) {
            Ok(store) => (store, None),
            Err(error) => {
                let memory = Connection::open_in_memory()
                    .map_err(text)
                    .and_then(Self::new)
                    .and_then(|mut store| {
                        // nothing would remember a choice made before, so no paid request on its own
                        store.set_setting(AUTO_DIGEST, "no")?;
                        Ok(store)
                    })
                    .expect("an in-memory database always opens");
                (memory, Some(error))
            }
        }
    }

    pub(crate) fn new(connection: Connection) -> Result<Self, String> {
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS stories (
                    feed TEXT NOT NULL,
                    link TEXT NOT NULL,
                    title TEXT NOT NULL,
                    summary TEXT NOT NULL,
                    source TEXT NOT NULL,
                    published INTEGER,
                    image TEXT,
                    PRIMARY KEY (feed, link)
                );
                CREATE TABLE IF NOT EXISTS digest (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS digest_history (
                    created INTEGER PRIMARY KEY,
                    json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS read_links (
                    link TEXT PRIMARY KEY,
                    read_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS saved_items (
                    link TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    summary TEXT NOT NULL,
                    source TEXT NOT NULL,
                    image TEXT,
                    saved_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS previews (
                    link TEXT PRIMARY KEY,
                    image TEXT,
                    description TEXT NOT NULL,
                    fetched_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS settings (
                    name TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                )",
            )
            .map_err(text)?;
        migrate_stories_image(&connection)?;
        Ok(Self(connection))
    }

    /// Replaces everything stored for this feed.
    pub fn save(&mut self, feed: &str, stories: &[Story]) -> Result<(), String> {
        let tx = self.0.transaction().map_err(text)?;
        tx.execute("DELETE FROM stories WHERE feed = ?1", [feed])
            .map_err(text)?;
        for s in stories {
            // a feed may list the same link twice
            tx.execute(
                "INSERT OR IGNORE INTO stories (feed, link, title, summary, source, published, image)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![feed, s.link, s.title, s.summary, s.source, s.published, s.image],
            )
            .map_err(text)?;
        }
        tx.commit().map_err(text)
    }

    /// Deletes the stories of feeds that are not in the list.
    pub fn keep_only(&mut self, feeds: &[&str]) -> Result<(), String> {
        if feeds.is_empty() {
            self.0.execute("DELETE FROM stories", []).map_err(text)?;
            return Ok(());
        }
        let marks = vec!["?"; feeds.len()].join(", ");
        self.0
            .execute(
                &format!("DELETE FROM stories WHERE feed NOT IN ({marks})"),
                params_from_iter(feeds),
            )
            .map_err(text)?;
        Ok(())
    }

    pub fn save_digest(&mut self, digest: &Digest) -> Result<(), String> {
        let json = serde_json::to_string(digest).map_err(|e| e.to_string())?;
        let tx = self.0.transaction().map_err(text)?;
        // preserve a legacy digest row in history on the first save after upgrading
        let history_count: i64 = tx
            .query_row("SELECT COUNT(*) FROM digest_history", [], |row| row.get(0))
            .map_err(text)?;
        if history_count == 0 {
            if let Some(prev_json) = tx
                .query_row("SELECT json FROM digest", [], |row| row.get::<_, String>(0))
                .optional()
                .map_err(text)?
            {
                if let Ok(prev) = serde_json::from_str::<Digest>(&prev_json) {
                    tx.execute(
                        "INSERT OR IGNORE INTO digest_history (created, json) VALUES (?1, ?2)",
                        params![prev.created, &prev_json],
                    )
                    .map_err(text)?;
                }
            }
        }
        tx.execute("INSERT OR REPLACE INTO digest VALUES (1, ?1)", [&json])
            .map_err(text)?;
        tx.execute(
            "INSERT OR REPLACE INTO digest_history (created, json) VALUES (?1, ?2)",
            params![digest.created, &json],
        )
        .map_err(text)?;
        tx.execute(
            "DELETE FROM digest_history WHERE created NOT IN (
                 SELECT created FROM digest_history ORDER BY created DESC LIMIT ?1
             )",
            [MAX_DIGEST_HISTORY as i64],
        )
        .map_err(text)?;
        tx.commit().map_err(text)
    }

    /// Replaces the latest digest only if it still matches `original`.
    /// Used by slow image backfills so they never overwrite a newer digest.
    pub fn update_digest_if_unchanged(
        &mut self,
        original: &Digest,
        updated: &Digest,
    ) -> Result<bool, String> {
        let json = serde_json::to_string(updated).map_err(|e| e.to_string())?;
        let tx = self.0.transaction().map_err(text)?;
        let current = tx
            .query_row("SELECT json FROM digest", [], |row| row.get::<_, String>(0))
            .optional()
            .map_err(text)?
            .and_then(|s| serde_json::from_str::<Digest>(&s).ok());
        if current.as_ref() != Some(original) {
            return Ok(false);
        }
        tx.execute("INSERT OR REPLACE INTO digest VALUES (1, ?1)", [&json])
            .map_err(text)?;
        tx.execute(
            "INSERT OR REPLACE INTO digest_history (created, json) VALUES (?1, ?2)",
            params![updated.created, &json],
        )
        .map_err(text)?;
        tx.commit().map_err(text)?;
        Ok(true)
    }

    /// The latest one. One that cannot be read counts as none, so a new one gets made.
    pub fn digest(&self) -> Result<Option<Digest>, String> {
        let json: Option<String> = self
            .0
            .query_row("SELECT json FROM digest", [], |row| row.get(0))
            .optional()
            .map_err(text)?;
        Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
    }

    /// Up to 14 saved digests, newest first.
    pub fn digests(&self) -> Result<Vec<Digest>, String> {
        let mut query = self
            .0
            .prepare("SELECT json FROM digest_history ORDER BY created DESC LIMIT ?1")
            .map_err(text)?;
        let rows = query
            .query_map([MAX_DIGEST_HISTORY as i64], |row| row.get::<_, String>(0))
            .map_err(text)?;
        let mut list: Vec<Digest> = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(text)?
            .into_iter()
            .filter_map(|json| serde_json::from_str(&json).ok())
            .collect();
        if list.is_empty() {
            if let Some(latest) = self.digest()? {
                list.push(latest);
            }
        }
        Ok(list)
    }

    pub fn mark_read(&mut self, link: &str, now: i64) -> Result<(), String> {
        let tx = self.0.transaction().map_err(text)?;
        tx.execute(
            "INSERT OR REPLACE INTO read_links (link, read_at) VALUES (?1, ?2)",
            params![link, now],
        )
        .map_err(text)?;
        tx.execute(
            "DELETE FROM read_links WHERE link NOT IN (
                 SELECT link FROM read_links ORDER BY read_at DESC LIMIT ?1
             )",
            [MAX_READ_LINKS as i64],
        )
        .map_err(text)?;
        tx.commit().map_err(text)
    }

    pub fn read_links(&self) -> Result<Vec<String>, String> {
        let mut query = self
            .0
            .prepare("SELECT link FROM read_links ORDER BY read_at DESC")
            .map_err(text)?;
        let rows = query
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(text)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(text)
    }

    pub fn saved_items(&self) -> Result<Vec<SavedItem>, String> {
        let mut query = self
            .0
            .prepare(
                "SELECT link, title, summary, source, image, saved_at FROM saved_items
                 ORDER BY saved_at DESC",
            )
            .map_err(text)?;
        let rows = query
            .query_map([], |row| {
                Ok(SavedItem {
                    link: row.get(0)?,
                    title: row.get(1)?,
                    summary: row.get(2)?,
                    source: row.get(3)?,
                    image: row.get(4)?,
                    saved_at: row.get(5)?,
                })
            })
            .map_err(text)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(text)
    }

    /// Saves the item if absent, removes it if already saved. Returns true when now saved.
    pub fn toggle_saved(&mut self, item: &SavedItem) -> Result<bool, String> {
        let removed = self
            .0
            .execute("DELETE FROM saved_items WHERE link = ?1", [&item.link])
            .map_err(text)?;
        if removed > 0 {
            return Ok(false);
        }
        self.0
            .execute(
                "INSERT INTO saved_items (link, title, summary, source, image, saved_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    item.link,
                    item.title,
                    item.summary,
                    item.source,
                    item.image,
                    item.saved_at
                ],
            )
            .map_err(text)?;
        Ok(true)
    }

    /// The saved preview and when it was fetched.
    pub fn preview(&self, link: &str) -> Result<Option<(Preview, i64)>, String> {
        self.0
            .query_row(
                "SELECT image, description, fetched_at FROM previews WHERE link = ?1",
                [link],
                |row| {
                    Ok((
                        Preview {
                            image: row.get(0)?,
                            description: row.get(1)?,
                        },
                        row.get(2)?,
                    ))
                },
            )
            .optional()
            .map_err(text)
    }

    pub fn save_preview(&mut self, link: &str, preview: &Preview, now: i64) -> Result<(), String> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO previews (link, image, description, fetched_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![link, preview.image, preview.description, now],
            )
            .map_err(text)?;
        Ok(())
    }

    pub fn set_setting(&mut self, name: &str, value: &str) -> Result<(), String> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO settings VALUES (?1, ?2)",
                [name, value],
            )
            .map_err(text)?;
        Ok(())
    }

    pub fn setting(&self, name: &str) -> Result<Option<String>, String> {
        self.0
            .query_row(
                "SELECT value FROM settings WHERE name = ?1",
                [name],
                |row| row.get(0),
            )
            .optional()
            .map_err(text)
    }

    /// Newest first, undated last, each link once.
    pub fn stories(&self) -> Result<Vec<Story>, String> {
        let mut query = self
            .0
            .prepare(
                "SELECT feed, title, link, summary, source, published, image FROM stories
                 ORDER BY published DESC, rowid",
            )
            .map_err(text)?;
        let rows = query
            .query_map([], |row| {
                Ok(Story {
                    feed: row.get(0)?,
                    title: row.get(1)?,
                    link: row.get(2)?,
                    summary: row.get(3)?,
                    source: row.get(4)?,
                    published: row.get(5)?,
                    image: row.get(6)?,
                })
            })
            .map_err(text)?;
        let mut stories = rows.collect::<Result<Vec<_>, _>>().map_err(text)?;
        let mut seen = HashSet::new();
        stories.retain(|s| seen.insert(s.link.clone()));
        Ok(stories)
    }
}

/// Adds the `image` column to older valid 6-column `stories` tables without touching broken schemas.
fn migrate_stories_image(connection: &Connection) -> Result<(), String> {
    let mut query = connection
        .prepare("PRAGMA table_info(stories)")
        .map_err(text)?;
    let cols: HashSet<String> = query
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(text)?
        .collect::<Result<HashSet<_>, _>>()
        .map_err(text)?;
    let has_base = ["feed", "link", "title", "summary", "source", "published"]
        .iter()
        .all(|c| cols.contains(*c));
    if has_base && !cols.contains("image") {
        connection
            .execute("ALTER TABLE stories ADD COLUMN image TEXT", [])
            .map_err(text)?;
    }
    Ok(())
}

/// Why the saved data could not be opened, if it could not.
pub struct StoreProblem(pub Option<String>);

#[tauri::command]
pub fn store_problem(problem: tauri::State<'_, StoreProblem>) -> Option<String> {
    problem.0.clone()
}

fn text(error: rusqlite::Error) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::new(Connection::open_in_memory().unwrap()).unwrap()
    }

    #[test]
    fn a_preview_is_kept_by_link_and_replaced_on_save() {
        let mut store = store();
        assert_eq!(store.preview("https://a.example/1").unwrap(), None);
        let first = Preview {
            image: Some("https://cdn.example.com/a.jpg".into()),
            description: "About it".into(),
        };
        store
            .save_preview("https://a.example/1", &first, 100)
            .unwrap();
        assert_eq!(
            store.preview("https://a.example/1").unwrap(),
            Some((first.clone(), 100))
        );
        let empty = Preview::default();
        store
            .save_preview("https://a.example/1", &empty, 200)
            .unwrap();
        assert_eq!(
            store.preview("https://a.example/1").unwrap(),
            Some((empty, 200))
        );
        assert_eq!(store.preview("https://a.example/2").unwrap(), None);
    }

    fn story(link: &str, published: Option<i64>) -> Story {
        Story {
            feed: "a".into(),
            title: format!("title {link}"),
            link: link.into(),
            summary: "summary".into(),
            source: "Example".into(),
            published,
            image: None,
        }
    }

    fn links(store: &Store) -> Vec<String> {
        store
            .stories()
            .unwrap()
            .into_iter()
            .map(|s| s.link)
            .collect()
    }

    #[test]
    fn returns_saved_stories_newest_first() {
        let mut store = store();
        let saved = [story("old", Some(1)), story("undated", None)];
        store.save("a", &saved).unwrap();
        store.save("b", &[story("new", Some(2))]).unwrap();
        assert_eq!(links(&store), ["new", "old", "undated"]);
        assert_eq!(store.stories().unwrap()[1], saved[0]);
    }

    #[test]
    fn saving_a_feed_replaces_only_its_stories() {
        let mut store = store();
        store.save("a", &[story("a1", Some(1))]).unwrap();
        store.save("b", &[story("b1", Some(2))]).unwrap();
        store.save("a", &[story("a2", Some(3))]).unwrap();
        assert_eq!(links(&store), ["a2", "b1"]);
    }

    #[test]
    fn shows_a_link_only_once() {
        let mut store = store();
        let twice = [story("x", Some(1)), story("x", Some(1))];
        store.save("a", &twice).unwrap();
        store.save("b", &[story("x", Some(1))]).unwrap();
        assert_eq!(links(&store), ["x"]);
    }

    #[test]
    fn forgets_feeds_that_were_removed() {
        let mut store = store();
        store.save("kept", &[story("k", Some(1))]).unwrap();
        store.save("gone", &[story("g", Some(2))]).unwrap();
        store.keep_only(&["kept"]).unwrap();
        assert_eq!(links(&store), ["k"]);
    }

    #[test]
    fn keeps_only_the_latest_digest() {
        let mut store = store();
        assert_eq!(store.digest().unwrap(), None);
        for created in [1, 2] {
            let digest = Digest {
                created,
                cards: Vec::new(),
            };
            store.save_digest(&digest).unwrap();
        }
        assert_eq!(store.digest().unwrap().unwrap().created, 2);
    }

    #[test]
    fn a_stale_digest_update_does_not_replace_a_newer_one() {
        let mut store = store();
        let card = |title: &str, image: Option<&str>| crate::digest::Card {
            title: title.into(),
            summary: "S".into(),
            sources: Vec::new(),
            status: None,
            image: image.map(String::from),
        };
        let original = Digest {
            created: 100,
            cards: vec![card("Old", None)],
        };
        store.save_digest(&original).unwrap();

        // updates when still current
        let filled = Digest {
            created: 100,
            cards: vec![card("Old", Some("https://cdn.example/a.jpg"))],
        };
        assert!(store
            .update_digest_if_unchanged(&original, &filled)
            .unwrap());
        assert_eq!(store.digest().unwrap(), Some(filled.clone()));

        // a newer digest arrives (even with the same or earlier timestamp after clock rollback)
        for next_created in [200, 100, 50] {
            let newer = Digest {
                created: next_created,
                cards: vec![card("New", None)],
            };
            store.save_digest(&newer).unwrap();
            assert_eq!(store.digest().unwrap(), Some(newer.clone()));

            // a late backfill based on `original` must not overwrite `newer`
            assert!(!store
                .update_digest_if_unchanged(&original, &filled)
                .unwrap());
            assert_eq!(store.digest().unwrap(), Some(newer));
        }
    }

    #[test]
    fn remembers_a_setting() {
        let mut store = store();
        assert_eq!(store.setting("close").unwrap(), None);
        for value in ["tray", "quit"] {
            store.set_setting("close", value).unwrap();
        }
        assert_eq!(store.setting("close").unwrap().as_deref(), Some("quit"));
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("swen-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("stories.db")
    }

    fn fallback(path: &Path, content: &[u8]) -> (Store, Option<String>) {
        std::fs::write(path, content).unwrap();
        let result = Store::open_or_memory(path);
        assert_eq!(std::fs::read(path).unwrap(), content);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        result
    }

    #[test]
    fn a_database_that_cannot_open_gives_a_store_in_memory_and_the_reason() {
        let text = "this is not a database, just some text".repeat(50);
        let (mut store, problem) = fallback(&temp_path("bad"), text.as_bytes());
        assert!(problem.is_some());
        store.save("a", &[story("x", Some(1))]).unwrap();
        assert_eq!(links(&store), ["x"]);
    }

    #[test]
    fn a_usable_database_opens_without_a_problem() {
        let path = temp_path("ok");
        assert!(Store::open_or_memory(&path).1.is_none());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_table_with_the_wrong_columns_counts_as_unusable() {
        let path = temp_path("columns");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("CREATE TABLE stories (only_this TEXT)")
            .unwrap();
        drop(connection);
        let bytes = std::fs::read(&path).unwrap();
        let (_, problem) = fallback(&path, &bytes);
        assert!(problem.is_some());
    }

    #[test]
    fn the_memory_store_does_not_write_digests_by_itself() {
        let path = temp_path("auto");
        let (store, problem) = fallback(&path, b"not a database at all, not at all");
        assert!(problem.is_some());
        assert_eq!(store.setting("auto_digest").unwrap().as_deref(), Some("no"));
    }

    #[test]
    fn stories_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("swen-test-{}", std::process::id()));
        let path = dir.join("stories.db");
        Store::open(&path)
            .unwrap()
            .save("a", &[story("x", Some(1))])
            .unwrap();
        assert_eq!(links(&Store::open(&path).unwrap()), ["x"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrates_old_stories_table_without_image_column() {
        let path = temp_path("migrate");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE stories (
                feed TEXT NOT NULL,
                link TEXT NOT NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                source TEXT NOT NULL,
                published INTEGER,
                PRIMARY KEY (feed, link)
            );
            INSERT INTO stories VALUES ('bbc', 'https://bbc.example/1', 'Old', 'Sum', 'BBC', 10);",
        )
        .unwrap();
        drop(conn);
        let store = Store::open(&path).unwrap();
        let rows = store.stories().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].feed, "bbc");
        assert_eq!(rows[0].image, None);
        drop(store);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn keeps_digest_history_newest_first() {
        let mut store = store();
        for created in 1..=16 {
            store
                .save_digest(&Digest {
                    created,
                    cards: Vec::new(),
                })
                .unwrap();
        }
        let history = store.digests().unwrap();
        assert_eq!(history.len(), MAX_DIGEST_HISTORY);
        assert_eq!(history[0].created, 16);
        assert_eq!(history.last().unwrap().created, 3);
    }

    #[test]
    fn backfills_legacy_digest_into_history_on_first_save() {
        let mut store = store();
        let legacy = Digest {
            created: 100,
            cards: Vec::new(),
        };
        let legacy_json = serde_json::to_string(&legacy).unwrap();
        store
            .0
            .execute("INSERT INTO digest VALUES (1, ?1)", [&legacy_json])
            .unwrap();
        let next = Digest {
            created: 200,
            cards: Vec::new(),
        };
        store.save_digest(&next).unwrap();
        let created: Vec<_> = store
            .digests()
            .unwrap()
            .into_iter()
            .map(|d| d.created)
            .collect();
        assert_eq!(created, [200, 100]);
    }

    #[test]
    fn tracks_read_links_and_saved_items() {
        let mut store = store();
        store.mark_read("https://a.example", 10).unwrap();
        store.mark_read("https://b.example", 20).unwrap();
        assert_eq!(
            store.read_links().unwrap(),
            ["https://b.example", "https://a.example"]
        );

        let item = SavedItem {
            link: "https://a.example".into(),
            title: "A".into(),
            summary: "S".into(),
            source: "BBC".into(),
            image: Some("https://cdn.example/a.jpg".into()),
            saved_at: 100,
        };
        assert!(store.toggle_saved(&item).unwrap());
        assert_eq!(
            store.saved_items().unwrap().as_slice(),
            std::slice::from_ref(&item)
        );
        assert!(!store.toggle_saved(&item).unwrap());
        assert!(store.saved_items().unwrap().is_empty());
    }
}
