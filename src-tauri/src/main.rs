// no console window in release builds
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod db;
mod digest;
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
            key::init();
            let path = app.path().app_data_dir()?.join("stories.db");
            app.manage(Mutex::new(db::Store::open(&path)?));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            news::saved_stories,
            news::refresh,
            digest::saved_digest,
            digest::make_digest,
            key::has_key,
            key::set_key,
            open::open_link
        ])
        .run(tauri::generate_context!())
        .expect("failed to start swen");
}
