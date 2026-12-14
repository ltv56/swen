//! A browser window inside the app for pages Reader View cannot read (bot checks, logins).
//! It shares the app's browser profile, so a login or a solved check is remembered.

use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder};

use crate::feed::is_web_url;

pub const LABEL: &str = "browser";
const MAX_TITLE_CHARS: usize = 80;

fn window_title(title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        return "swen".into();
    }
    title.chars().take(MAX_TITLE_CHARS).collect()
}

/// Only the main window asks "minimize or quit" when it is closed.
pub fn asks_on_close(label: &str) -> bool {
    label != LABEL
}

#[tauri::command]
pub async fn open_in_app(app: AppHandle, url: String, title: String) -> Result<(), String> {
    if !is_web_url(&url) {
        return Err("Only http and https links can be opened".into());
    }
    let target = Url::parse(&url).map_err(|e| e.to_string())?;
    let title = window_title(&title);
    if let Some(window) = app.get_webview_window(LABEL) {
        window.navigate(target).map_err(|e| e.to_string())?;
        window.set_title(&title).map_err(|e| e.to_string())?;
        window.show().map_err(|e| e.to_string())?;
        return window.set_focus().map_err(|e| e.to_string());
    }
    WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::External(target))
        .title(title)
        .inner_size(1100.0, 780.0)
        .min_inner_size(520.0, 400.0)
        .center()
        .build()
        .map(|_| ())
        .map_err(|e| format!("Could not open the browser window ({e})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_title_is_the_story_cut_to_a_sane_length() {
        assert_eq!(window_title("  A headline  "), "A headline");
        assert_eq!(window_title("   "), "swen");
        assert_eq!(
            window_title(&"x".repeat(200)).chars().count(),
            MAX_TITLE_CHARS
        );
    }

    #[test]
    fn closing_the_browser_window_does_not_ask_to_quit() {
        assert!(asks_on_close("main"));
        assert!(!asks_on_close(LABEL));
    }
}
