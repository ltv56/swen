use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Window};

pub fn add(app: &App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open swen", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &separator, &quit])?;

    let mut tray = TrayIconBuilder::new()
        .tooltip("swen")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// For when the user opens swen, so it also asks for today's digest.
pub fn show_window(app: &AppHandle) {
    raise_window(app);
    if let Some(window) = app.get_webview_window("main") {
        // does nothing while the page is still loading
        let _ = window.eval("window.windowOpened?.()");
    }
}

pub fn raise_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    // nothing useful to do if one of these fails
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

/// False after a hidden start.
#[tauri::command]
pub fn window_shown(window: Window) -> Result<bool, String> {
    window.is_visible().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn start_dragging(window: Window) -> Result<(), String> {
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn minimize_window(window: Window) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn request_close(window: Window) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}
