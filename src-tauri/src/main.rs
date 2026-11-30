// no console window in release builds
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod feed;
mod news;

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![news::get_news])
        .run(tauri::generate_context!())
        .expect("failed to start swen");
}
