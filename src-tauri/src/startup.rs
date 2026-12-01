use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_autostart::ManagerExt;

use crate::db::Store;
use crate::news::lock;

/// Windows starts swen with this argument.
pub const AUTOSTART_FLAG: &str = "--autostart";
const HIDDEN: &str = "start_hidden";

#[derive(Serialize)]
pub struct Startup {
    enabled: bool,
    hidden: bool,
}

fn hidden(store: &Store) -> Result<bool, String> {
    Ok(store.setting(HIDDEN)?.as_deref() != Some("no"))
}

/// Opening swen yourself always shows the window.
pub fn starts_hidden(args: &[String], store: &Store) -> Result<bool, String> {
    Ok(args.iter().any(|arg| arg == AUTOSTART_FLAG) && hidden(store)?)
}

#[tauri::command]
pub fn startup(app: AppHandle, store: State<'_, Mutex<Store>>) -> Result<Startup, String> {
    Ok(Startup {
        // Windows keeps this one, and the user can change it outside swen
        enabled: app.autolaunch().is_enabled().map_err(|e| e.to_string())?,
        hidden: hidden(&*lock(&store)?)?,
    })
}

#[tauri::command]
pub fn set_start_with_windows(app: AppHandle, enabled: bool) -> Result<(), String> {
    let launcher = app.autolaunch();
    let result = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    result.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_start_hidden(store: State<'_, Mutex<Store>>, hidden: bool) -> Result<(), String> {
    let value = if hidden { "yes" } else { "no" };
    lock(&store)?.set_setting(HIDDEN, value)
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    #[test]
    fn hides_only_when_windows_started_it() {
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        let by_windows = ["swen.exe".to_string(), AUTOSTART_FLAG.to_string()];
        let by_hand = ["swen.exe".to_string()];
        // hidden is the default
        assert!(starts_hidden(&by_windows, &store).unwrap());
        assert!(!starts_hidden(&by_hand, &store).unwrap());
        store.set_setting(HIDDEN, "no").unwrap();
        assert!(!starts_hidden(&by_windows, &store).unwrap());
    }
}
