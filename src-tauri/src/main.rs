// no console window in release builds
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod browser;
mod close;
mod db;
mod digest;
mod feed;
mod key;
mod news;
mod open;
mod reader;
mod schedule;
mod startup;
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
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .arg(startup::AUTOSTART_FLAG)
                .build(),
        )
        .setup(|app| {
            key::init();
            // the e2e harness points this at a scratch folder, never the real data
            let dir = match std::env::var_os("SWEN_DATA_DIR") {
                Some(dir) => dir.into(),
                None => app.path().app_data_dir()?,
            };
            let path = dir.join("stories.db");
            let (store, problem) = db::Store::open_or_memory(&path);
            if let Some(problem) = &problem {
                eprintln!("could not open the saved data: {problem}");
            }
            app.manage(db::StoreProblem(problem));
            let args: Vec<_> = std::env::args().collect();
            let hidden = startup::starts_hidden(&args, &store).unwrap_or_else(|error| {
                eprintln!("could not read the startup setting: {error}");
                false
            });
            app.manage(Mutex::new(store));
            tray::add(app)?;
            // the window is created hidden, so it does not flash at startup
            if !hidden {
                tray::show_window(app.handle());
            }
            Ok(())
        })
        .on_window_event(close::on_window_event)
        .invoke_handler(tauri::generate_handler![
            news::saved_stories,
            news::refresh,
            news::feeds,
            news::set_feed_enabled,
            news::add_custom_feed,
            news::remove_custom_feed,
            news::mark_read,
            news::read_links,
            news::saved_items,
            news::toggle_saved,
            news::theme,
            news::set_theme,
            db::store_problem,
            digest::saved_digest,
            digest::saved_digests,
            digest::fill_digest_images,
            digest::make_digest,
            key::has_key,
            key::set_key,
            open::open_link,
            reader::fetch_article,
            reader::story_preview,
            browser::open_in_app,
            close::close_app,
            close::close_choice,
            close::set_close_choice,
            startup::startup,
            startup::set_start_with_windows,
            startup::set_start_hidden,
            schedule::auto_digest,
            schedule::set_auto_digest,
            tray::window_shown,
            tray::start_dragging,
            tray::minimize_window,
            tray::request_close
        ])
        .run(tauri::generate_context!())
        .expect("failed to start swen");
}
