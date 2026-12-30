use std::io::{self, Cursor};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::ipc::{HANDOFF_EXIT_TIMEOUT, wait_for_pid_exit};
use crate::state::validate_deep_link_url;

pub const MENU_ID_OPEN: &str = "open";
pub const MENU_ID_QUIT: &str = "quit";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    DeepLink(String),
    Quit,
}

pub fn resolve_ui_binary() -> PathBuf {
    if let Some(override_bin) = std::env::var_os("NUVIO_UI_BIN").filter(|v| !v.is_empty()) {
        return PathBuf::from(override_bin);
    }
    let bin_name = if cfg!(target_os = "windows") {
        "nuvio-desktop-tauri.exe"
    } else {
        "nuvio-desktop-tauri"
    };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin_name)))
        .unwrap_or_else(|| PathBuf::from(bin_name))
}

fn decode_png_rgba(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| "PNG output buffer size overflow".to_owned())?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let raw = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width as usize) * (info.height as usize) * 4);
            for px in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width as usize) * (info.height as usize) * 4);
            for px in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width as usize) * (info.height as usize) * 4);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        other => return Err(format!("unsupported PNG color type: {other:?}")),
    };
    Ok((info.width, info.height, rgba))
}

pub fn load_tray_icon() -> Result<Icon, String> {
    const ICON_PNG: &[u8] = include_bytes!("../../desktop-tauri/icons/icon.png");
    match decode_png_rgba(ICON_PNG) {
        Ok((w, h, rgba)) => Icon::from_rgba(rgba, w, h).map_err(|e| e.to_string()),
        Err(err) => {
            tracing::warn!(%err, "failed to decode bundled PNG icon; using fallback icon");
            let rgba = [0x14u8, 0x16u8, 0x1Eu8, 0xFFu8].repeat(16 * 16);
            Icon::from_rgba(rgba, 16, 16).map_err(|e| e.to_string())
        }
    }
}

pub fn build_tray_icon() -> Result<(TrayIcon, MenuId, MenuId), String> {
    let open_id = MenuId::new(MENU_ID_OPEN);
    let quit_id = MenuId::new(MENU_ID_QUIT);
    let open_item = MenuItem::with_id(open_id.clone(), "Show NuvioAir", true, None);
    let quit_item = MenuItem::with_id(quit_id.clone(), "Quit", true, None);
    let sep = PredefinedMenuItem::separator();
    let menu = Menu::new();
    menu.append(&open_item).map_err(|e| e.to_string())?;
    menu.append(&sep).map_err(|e| e.to_string())?;
    menu.append(&quit_item).map_err(|e| e.to_string())?;

    let icon = load_tray_icon()?;
    let tray = TrayIconBuilder::new()
        .with_id("nuvio-daemon-tray")
        .with_tooltip("nuvioAir")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())?;
    Ok((tray, open_id, quit_id))
}

/// Waits (bounded) for any exiting main UI PID before launching a fresh UI process.
/// Returns `true` when safe to spawn (`None` or exited); returns `false` on timeout so the
/// caller does NOT exit the daemon while the old UI may still hold the single-instance lock.
pub fn wait_for_pending_main_exit(
    pending_main_pid: &Arc<Mutex<Option<u32>>>,
    timeout: Duration,
) -> bool {
    let pid = *pending_main_pid.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pid) = pid else {
        return true;
    };
    let exited = wait_for_pid_exit(pid, timeout);
    if exited {
        let mut guard = pending_main_pid.lock().unwrap_or_else(|e| e.into_inner());
        if *guard == Some(pid) {
            *guard = None;
        }
        return true;
    }
    tracing::warn!(pid, ?timeout, "timed out waiting for previous UI PID to exit");
    false
}

pub fn spawn_ui(
    deep_link: Option<&str>,
    pending_main_pid: &Arc<Mutex<Option<u32>>>,
) -> io::Result<()> {
    if !wait_for_pending_main_exit(pending_main_pid, HANDOFF_EXIT_TIMEOUT) {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "previous nuvio-desktop-tauri process has not exited yet",
        ));
    }
    let bin = resolve_ui_binary();
    let mut cmd = Command::new(&bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(raw) = deep_link {
        let valid = validate_deep_link_url(raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        cmd.arg(valid);
    }
    cmd.spawn()?;
    Ok(())
}

pub fn run_tray_loop(
    action_tx: mpsc::Sender<TrayAction>,
    action_rx: mpsc::Receiver<TrayAction>,
    pending_main_pid: Arc<Mutex<Option<u32>>>,
    wake_main: Arc<dyn Fn() + Send + Sync>,
    on_exit: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    gtk::init().map_err(|e| format!("gtk::init failed: {e}"))?;

    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
        use objc2_foundation::MainThreadMarker;
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| "tray daemon must run on macOS main thread".to_owned())?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }

    let (tray, open_id, quit_id) = build_tray_icon()?;

    let menu_tx = action_tx.clone();
    let menu_wake = Arc::clone(&wake_main);
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == open_id {
            let _ = menu_tx.send(TrayAction::Open);
            menu_wake();
        } else if event.id == quit_id {
            let _ = menu_tx.send(TrayAction::Quit);
            menu_wake();
        }
    })));

    #[cfg(target_os = "macos")]
    let macos_stop_tx = action_tx.clone();
    let icon_tx = action_tx;
    let icon_wake = Arc::clone(&wake_main);
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = icon_tx.send(TrayAction::Open);
            icon_wake();
        }
    }));

    let handle_action = |action: TrayAction| -> bool {
        match action {
            TrayAction::Open => {
                if let Err(err) = spawn_ui(None, &pending_main_pid) {
                    tracing::error!(%err, "failed to launch nuvio-desktop-tauri");
                    return false;
                }
                true
            }
            TrayAction::DeepLink(url) => {
                if let Err(err) = spawn_ui(Some(&url), &pending_main_pid) {
                    tracing::error!(%err, "failed to launch nuvio-desktop-tauri for deep link");
                    return false;
                }
                true
            }
            TrayAction::Quit => true,
        }
    };

    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, MSG, TranslateMessage,
        };
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        let mut should_exit = false;
        while !should_exit {
            while let Ok(action) = action_rx.try_recv() {
                if handle_action(action) {
                    should_exit = true;
                    break;
                }
            }
            if should_exit {
                break;
            }
            let ret = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if ret <= 0 {
                break;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        let rx_cell = std::rc::Rc::new(action_rx);
        let pending = Arc::clone(&pending_main_pid);
        let _ = handle_action;
        gtk::glib::timeout_add_local(Duration::from_millis(100), move || {
            while let Ok(action) = rx_cell.try_recv() {
                let done = match action {
                    TrayAction::Open => match spawn_ui(None, &pending) {
                        Ok(()) => true,
                        Err(err) => {
                            tracing::error!(%err, "failed to launch nuvio-desktop-tauri");
                            false
                        }
                    },
                    TrayAction::DeepLink(url) => match spawn_ui(Some(&url), &pending) {
                        Ok(()) => true,
                        Err(err) => {
                            tracing::error!(
                                %err,
                                "failed to launch nuvio-desktop-tauri for deep link"
                            );
                            false
                        }
                    },
                    TrayAction::Quit => true,
                };
                if done {
                    gtk::main_quit();
                    return gtk::glib::ControlFlow::Break;
                }
            }
            gtk::glib::ControlFlow::Continue
        });
        gtk::main();
    }

    #[cfg(target_os = "macos")]
    {
        use dispatch2::DispatchQueue;
        use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
        use objc2_foundation::{MainThreadMarker, NSPoint};
        let _ = wake_main;
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| "tray daemon must run on macOS main thread".to_owned())?;
        let app = NSApplication::sharedApplication(mtm);
        // Spawn watcher thread to unblock `app.run()` when IPC or tray fires an action.
        // Run `on_exit` once before stopping the run loop so the Unix socket and IPC thread clean up,
        // then dispatch `NSApplication::stop(None)` on the main thread followed by a synthetic
        // ApplicationDefined NSEvent so `app.run()` returns cleanly and tray teardown executes.
        let exit_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let exit_ran_w = Arc::clone(&exit_ran);
        let exit_hook = Arc::clone(&on_exit);
        let watcher = std::thread::spawn(move || {
            while let Ok(action) = action_rx.recv() {
                if handle_action(action) {
                    break;
                }
            }
            if !exit_ran_w.swap(true, std::sync::atomic::Ordering::AcqRel) {
                exit_hook();
            }
            DispatchQueue::main().exec_async(|| {
                if let Some(mtm) = MainThreadMarker::new() {
                    let app = NSApplication::sharedApplication(mtm);
                    app.stop(None);
                    if let Some(event) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                        NSEventType::ApplicationDefined,
                        NSPoint::new(0.0, 0.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        0,
                        None,
                        0,
                        0,
                        0,
                    ) {
                        app.postEvent_atStart(&event, true);
                    }
                }
            });
        });
        app.run();
        // Wake watcher if macOS terminated `app.run()` externally (Cmd+Q / logout).
        let _ = macos_stop_tx.send(TrayAction::Quit);
        let _ = watcher.join();
        if !exit_ran.swap(true, std::sync::atomic::Ordering::AcqRel) {
            on_exit();
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        while let Ok(action) = action_rx.recv() {
            if handle_action(action) {
                break;
            }
        }
    }

    let _ = tray.set_visible(false);
    drop(tray);
    let _ = &on_exit;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_icon_decodes_cleanly() {
        let icon = load_tray_icon();
        assert!(icon.is_ok(), "bundled icon must decode without error");
    }
}
