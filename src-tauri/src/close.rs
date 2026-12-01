use std::sync::Mutex;

use serde::Deserialize;
use tauri::{AppHandle, Manager, State, Window, WindowEvent};

use crate::db::Store;
use crate::news::lock;
use crate::tray;

const SETTING: &str = "on_close";

/// What closing the window does, once the user has chosen.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Tray,
    Quit,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Action::Tray => "tray",
            Action::Quit => "quit",
        }
    }
}

/// `None` means ask.
fn remembered(store: &Store) -> Result<Option<Action>, String> {
    Ok(match store.setting(SETTING)?.as_deref() {
        Some("tray") => Some(Action::Tray),
        Some("quit") => Some(Action::Quit),
        _ => None,
    })
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    api.prevent_close();
    let app = window.app_handle();
    let saved = lock(&app.state::<Mutex<Store>>()).and_then(|store| remembered(&store));
    match saved {
        Ok(Some(action)) => run(app, action),
        Ok(None) => ask(app),
        Err(error) => {
            eprintln!("could not read the close setting: {error}");
            ask(app);
        }
    }
}

fn ask(app: &AppHandle) {
    // the window can be minimized when it is closed from the taskbar
    tray::show_window(app);
    let asked = app
        .get_webview_window("main")
        .is_some_and(|window| window.eval("askOnClose()").is_ok());
    if !asked {
        app.exit(0);
    }
}

fn run(app: &AppHandle, action: Action) {
    match action {
        Action::Tray => {
            if let Some(window) = app.get_webview_window("main") {
                if let Err(error) = window.hide() {
                    eprintln!("could not hide the window: {error}");
                }
            }
        }
        Action::Quit => app.exit(0),
    }
}

/// The answer to the question asked on close.
#[tauri::command]
pub fn close_app(app: AppHandle, store: State<'_, Mutex<Store>>, action: Action, remember: bool) {
    if remember {
        let saved = lock(&store).and_then(|mut store| store.set_setting(SETTING, action.name()));
        // still do what was asked; the question just comes back next time
        if let Err(error) = saved {
            eprintln!("could not save the close setting: {error}");
        }
    }
    run(&app, action);
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    #[test]
    fn asks_until_a_known_choice_is_saved() {
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        assert_eq!(remembered(&store).unwrap(), None);
        for action in [Action::Tray, Action::Quit] {
            store.set_setting(SETTING, action.name()).unwrap();
            assert_eq!(remembered(&store).unwrap(), Some(action));
        }
        store.set_setting(SETTING, "something else").unwrap();
        assert_eq!(remembered(&store).unwrap(), None);
    }
}
