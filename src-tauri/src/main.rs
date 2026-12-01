// no console window in release builds
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod close;
mod db;
mod digest;
mod feed;
mod key;
mod news;
mod open;
mod tray;

use std::sync::Mutex;

use tauri::Manager;

fn main() {
    tauri::Builder::default()
        // has to be the first plugin
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            tray::show_window(app)
        }))
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            key::init();
            let path = app.path().app_data_dir()?.join("stories.db");
            app.manage(Mutex::new(db::Store::open(&path)?));
            tray::add(app)?;
            Ok(())
        })
        .on_window_event(close::on_window_event)
        .invoke_handler(tauri::generate_handler![
            news::saved_stories,
            news::refresh,
            digest::saved_digest,
            digest::make_digest,
            key::has_key,
            key::set_key,
            open::open_link,
            close::close_app,
            close::close_choice,
            close::set_close_choice
        ])
        .run(tauri::generate_context!())
        .expect("failed to start swen");
}
