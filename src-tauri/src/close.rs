use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, Window, WindowEvent};

use crate::db::Store;
use crate::news::lock;
use crate::tray;

const SETTING: &str = "on_close";

/// What closing the window does, once the user has chosen.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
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

fn remember(store: &mut Store, choice: Option<Action>) -> Result<(), String> {
    store.set_setting(SETTING, choice.map_or("ask", Action::name))
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    if !crate::browser::asks_on_close(window.label()) {
        return;
    }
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
    tray::raise_window(app);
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
pub fn close_app(
    app: AppHandle,
    store: State<'_, Mutex<Store>>,
    action: Action,
    remember_it: bool,
) {
    if remember_it {
        let saved = lock(&store).and_then(|mut store| remember(&mut store, Some(action)));
        // still do what was asked; the question just comes back next time
        if let Err(error) = saved {
            eprintln!("could not save the close setting: {error}");
        }
    }
    run(&app, action);
}

#[tauri::command]
pub fn close_choice(store: State<'_, Mutex<Store>>) -> Result<Option<Action>, String> {
    remembered(&*lock(&store)?)
}

#[tauri::command]
pub fn set_close_choice(
    store: State<'_, Mutex<Store>>,
    choice: Option<Action>,
) -> Result<(), String> {
    remember(&mut *lock(&store)?, choice)
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    #[test]
    fn asks_until_a_known_choice_is_saved() {
        let mut store = Store::new(Connection::open_in_memory().unwrap()).unwrap();
        assert_eq!(remembered(&store).unwrap(), None);
        // `None` is picking "Ask every time" again
        for choice in [Some(Action::Tray), Some(Action::Quit), None] {
            remember(&mut store, choice).unwrap();
            assert_eq!(remembered(&store).unwrap(), choice);
        }
        store.set_setting(SETTING, "something else").unwrap();
        assert_eq!(remembered(&store).unwrap(), None);
    }
}
