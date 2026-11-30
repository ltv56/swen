use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

use crate::feed::is_web_url;

/// Opens an article in the default browser.
#[tauri::command]
pub fn open_link(app: AppHandle, link: String) -> Result<(), String> {
    check(&link)?;
    app.opener()
        .open_url(link, None::<&str>)
        .map_err(|e| e.to_string())
}

// this goes to the Windows shell, which would also run files and other apps
fn check(link: &str) -> Result<(), String> {
    if is_web_url(link) {
        Ok(())
    } else {
        Err("only web links can be opened".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_links_may_be_opened() {
        assert!(check("https://example.com/a").is_ok());
        assert!(check("http://example.com/a").is_ok());
        for link in [
            "file:///c:/windows/system32/calc.exe",
            "javascript:alert(1)",
            "ms-settings:privacy",
            "C:\\Windows",
            "",
        ] {
            assert!(check(link).is_err(), "{link}");
        }
    }
}
