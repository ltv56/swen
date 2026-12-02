use std::sync::Mutex;

use tauri::State;

use crate::db::Store;
use crate::news::lock;

pub(crate) const SETTING: &str = "auto_digest";

fn enabled(store: &Store) -> Result<bool, String> {
    Ok(store.setting(SETTING)?.as_deref() != Some("no"))
}

#[tauri::command]
pub fn auto_digest(store: State<'_, Mutex<Store>>) -> Result<bool, String> {
    enabled(&*lock(&store)?)
}

#[tauri::command]
pub fn set_auto_digest(store: State<'_, Mutex<Store>>, enabled: bool) -> Result<(), String> {
    let value = if enabled { "yes" } else { "no" };
    lock(&store)?.set_setting(SETTING, value)
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    #[test]
    fn writes_automatically_until_turned_off() {
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        assert!(enabled(&store).unwrap());
        store.set_setting(SETTING, "no").unwrap();
        assert!(!enabled(&store).unwrap());
    }
}
