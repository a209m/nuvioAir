use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use nuvio_app::bundled_icon_png;
use nuvio_os::{AppIconOption, decode_rgba_icon};
use tauri::image::Image;
use tauri::menu::MenuBuilder;
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

pub const TRAY_ID: &str = "main-tray";

pub fn focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        crate::resume_main_window_webview(app);
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn load_tauri_icon(option: AppIconOption) -> Result<Image<'static>, String> {
    let png = bundled_icon_png(option);
    let (w, h, rgba) = decode_rgba_icon(png).map_err(|e| e.to_string())?;
    Ok(Image::new_owned(rgba, w, h))
}

pub fn build_tray(
    app: &AppHandle,
    initial_icon: AppIconOption,
    quitting: Arc<AtomicBool>,
    on_quit: Arc<dyn Fn() + Send + Sync>,
) -> Result<TrayIcon, String> {
    let icon = load_tauri_icon(initial_icon)?;
    let menu = MenuBuilder::new(app)
        .text("open", "Open")
        .separator()
        .text("quit", "Quit")
        .build()
        .map_err(|e| e.to_string())?;

    let tray = TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("nuvioAir")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "open" => focus_main_window(app),
            "quit" => {
                quitting.store(true, Ordering::SeqCst);
                on_quit();
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                focus_main_window(tray.app_handle());
            }
        })
        .build(app)
        .map_err(|e| e.to_string())?;

    Ok(tray)
}

pub fn update_tray_and_window_icon(app: &AppHandle, option: AppIconOption) -> Result<(), String> {
    let img = load_tauri_icon(option)?;
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_icon(Some(img.clone()));
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_icon(img);
    }
    Ok(())
}
