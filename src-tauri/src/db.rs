use std::collections::HashSet;
use std::path::Path;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};

use crate::digest::Digest;
use crate::feed::Story;

/// Stories of the last successful load of each feed.
pub struct Store(Connection);

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        Self::new(Connection::open(path).map_err(text)?)
    }

    /// A store that is only kept in memory when the file cannot be used. The file is not touched.
    pub fn open_or_memory(path: &Path) -> (Self, Option<String>) {
        match Self::open(path) {
            Ok(store) => (store, None),
            Err(error) => {
                let memory = Connection::open_in_memory()
                    .map_err(text)
                    .and_then(Self::new)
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
                    PRIMARY KEY (feed, link)
                );
                CREATE TABLE IF NOT EXISTS digest (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS settings (
                    name TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                )",
            )
            .map_err(text)?;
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
                "INSERT OR IGNORE INTO stories VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![feed, s.link, s.title, s.summary, s.source, s.published],
            )
            .map_err(text)?;
        }
        tx.commit().map_err(text)
    }

    /// Deletes the stories of feeds that are not in the list.
    pub fn keep_only(&mut self, feeds: &[&str]) -> Result<(), String> {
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
        self.0
            .execute("INSERT OR REPLACE INTO digest VALUES (1, ?1)", [json])
            .map_err(text)?;
        Ok(())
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
                "SELECT title, link, summary, source, published FROM stories
                 ORDER BY published DESC, rowid",
            )
            .map_err(text)?;
        let rows = query
            .query_map([], |row| {
                Ok(Story {
                    title: row.get(0)?,
                    link: row.get(1)?,
                    summary: row.get(2)?,
                    source: row.get(3)?,
                    published: row.get(4)?,
                })
            })
            .map_err(text)?;
        let mut stories = rows.collect::<Result<Vec<_>, _>>().map_err(text)?;
        let mut seen = HashSet::new();
        stories.retain(|s| seen.insert(s.link.clone()));
        Ok(stories)
    }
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

    fn story(link: &str, published: Option<i64>) -> Story {
        Story {
            title: format!("title {link}"),
            link: link.into(),
            summary: "summary".into(),
            source: "Example".into(),
            published,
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
    fn remembers_a_setting() {
        let mut store = store();
        assert_eq!(store.setting("close").unwrap(), None);
        for value in ["tray", "quit"] {
            store.set_setting("close", value).unwrap();
        }
        assert_eq!(store.setting("close").unwrap().as_deref(), Some("quit"));
    }

    #[test]
    fn a_database_that_cannot_open_gives_a_store_in_memory_and_the_reason() {
        let dir = std::env::temp_dir().join(format!("swen-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stories.db");
        std::fs::write(&path, "this is not a database, just some text".repeat(50)).unwrap();
        let (mut store, problem) = Store::open_or_memory(&path);
        assert!(problem.is_some());
        store.save("a", &[story("x", Some(1))]).unwrap();
        assert_eq!(links(&store), ["x"]);
        assert!(std::fs::read(&path).unwrap().starts_with(b"this is not"));
        std::fs::remove_dir_all(dir).unwrap();
        assert!(
            Store::open_or_memory(&std::env::temp_dir().join("swen-ok.db"))
                .1
                .is_none()
        );
        let _ = std::fs::remove_file(std::env::temp_dir().join("swen-ok.db"));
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
}
