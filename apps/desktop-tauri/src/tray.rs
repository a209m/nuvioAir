use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nuvio_app::bundled_icon_png;
use nuvio_daemon::ipc::send_request_with_timeout;
use nuvio_daemon::{DaemonRequest, DaemonResponse, IpcEndpoint, UiResumeState};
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

pub fn remove_tray(app: &AppHandle, tray_slot: &std::sync::Mutex<Option<TrayIcon>>) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_visible(false);
    }
    if let Some(tray) = tray_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = tray.set_visible(false);
        drop(tray);
    }
}

pub fn resolve_daemon_binary() -> PathBuf {
    if let Some(override_bin) = std::env::var_os("NUVIO_DAEMON_BIN").filter(|v| !v.is_empty()) {
        return PathBuf::from(override_bin);
    }
    let bin_name = if cfg!(target_os = "windows") {
        "nuvio-daemon.exe"
    } else {
        "nuvio-daemon"
    };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin_name)))
        .unwrap_or_else(|| PathBuf::from(bin_name))
}

/// Asks an already-running `nuvio-daemon` (if any) to quit so direct UI launches
/// never leave a duplicate tray icon or stale single-instance holder resident.
pub fn dismiss_running_daemon() {
    let endpoint = IpcEndpoint::default_for_user();
    let sent_quit = matches!(
        send_request_with_timeout(&endpoint, &DaemonRequest::Quit, Duration::from_millis(150)),
        Ok(DaemonResponse::Ack { ok: true, .. })
    );
    if !sent_quit {
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        if send_request_with_timeout(&endpoint, &DaemonRequest::Ping, Duration::from_millis(25))
            .is_err()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn spawn_daemon_process() -> Result<(), String> {
    let daemon_bin = resolve_daemon_binary();
    if !daemon_bin.is_file() {
        return Err(format!(
            "nuvio-daemon binary not found at {}",
            daemon_bin.display()
        ));
    }
    Command::new(&daemon_bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn nuvio-daemon: {e}"))?;
    Ok(())
}

/// Spawns `nuvio-daemon` (if not already listening), sends `Handoff` with `resume_state`
/// and `main_pid`, and waits for `Ack { ok: true }` within a bounded timeout.
pub fn handoff_to_daemon(resume_state: UiResumeState, main_pid: u32) -> Result<(), String> {
    let endpoint = IpcEndpoint::default_for_user();
    let ping_ok = matches!(
        send_request_with_timeout(&endpoint, &DaemonRequest::Ping, Duration::from_millis(120)),
        Ok(DaemonResponse::Ack { ok: true, .. })
    );

    if !ping_ok {
        spawn_daemon_process()?;
    }

    let req = DaemonRequest::Handoff {
        resume_state,
        main_pid,
    };
    let started = Instant::now();
    let deadline = started + Duration::from_millis(1500);
    let mut respawned = false;
    loop {
        match send_request_with_timeout(&endpoint, &req, Duration::from_millis(250)) {
            Ok(DaemonResponse::Ack { ok: true, .. }) => return Ok(()),
            Ok(DaemonResponse::Ack { ok: false, message }) => {
                if !respawned && message.contains("shutting down") && Instant::now() < deadline {
                    respawned = true;
                    let wait_until = (Instant::now() + Duration::from_millis(300)).min(deadline);
                    while Instant::now() < wait_until {
                        if send_request_with_timeout(
                            &endpoint,
                            &DaemonRequest::Ping,
                            Duration::from_millis(25),
                        )
                        .is_err()
                        {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    spawn_daemon_process()?;
                    continue;
                }
                return Err(format!("nuvio-daemon rejected handoff: {message}"));
            }
            Err(err) => {
                if Instant::now() >= deadline {
                    return Err(err.to_string());
                }
                if !respawned && started.elapsed() >= Duration::from_millis(400) {
                    respawned = true;
                    if let Err(spawn_err) = spawn_daemon_process() {
                        tracing::warn!(%spawn_err, "nuvio-daemon respawn attempt failed");
                    }
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }
    }
}
