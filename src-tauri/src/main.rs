// no console window in release builds
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod db;
mod feed;
mod key;
mod news;
mod open;

use std::sync::Mutex;

use tauri::Manager;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // without a store the app still shows news, and Settings reports the error
            match windows_native_keyring_store::Store::new() {
                Ok(store) => keyring_core::set_default_store(store),
                Err(error) => eprintln!("credential store: {error}"),
            }
            let path = app.path().app_data_dir()?.join("stories.db");
            app.manage(Mutex::new(db::Store::open(&path)?));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            news::saved_stories,
            news::refresh,
            key::has_key,
            key::set_key,
            open::open_link
        ])
        .run(tauri::generate_context!())
        .expect("failed to start swen");
}
