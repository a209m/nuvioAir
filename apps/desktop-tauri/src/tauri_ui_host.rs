use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use nuvio_app::{
    AppEvent, BoxFuture, FileDialogSpec, PartySyncCommandDto, PlayerTelemetry, ThemeSettings,
    TrailerFrame, UiHost, WindowAction, encode_trailer_frame, validate_external_url,
};
use nuvio_core::AppError;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager};

use crate::tray::focus_main_window;

pub struct TauriUiHost {
    app: AppHandle,
    trailer_frame_channel: Arc<Mutex<Option<Channel<Vec<u8>>>>>,
}

impl TauriUiHost {
    pub fn new(app: AppHandle, trailer_frame_channel: Arc<Mutex<Option<Channel<Vec<u8>>>>>) -> Self {
        Self {
            app,
            trailer_frame_channel,
        }
    }
}

impl UiHost for TauriUiHost {
    fn emit_event(&self, event: AppEvent) {
        match event {
            AppEvent::DeepLink { link } => {
                let _ = self.app.emit("app:deeplink", link);
            }
            AppEvent::LocaleChanged { tag, is_rtl } => {
                let _ = self.app.emit(
                    "app:locale",
                    serde_json::json!({ "tag": tag, "is_rtl": is_rtl }),
                );
            }
            AppEvent::ProfileSwitched {
                active_profile_index,
            } => {
                let _ = self.app.emit(
                    "app:profile",
                    serde_json::json!({ "active_profile_index": active_profile_index }),
                );
            }
            AppEvent::ProfilesChanged {
                profiles,
                active_profile_index: _,
            } => {
                let _ = self.app.emit("app:profiles", profiles);
            }
            AppEvent::AuthChanged { state } => {
                let _ = self.app.emit("app:auth", state);
            }
            AppEvent::SyncStatus { status } => {
                let _ = self.app.emit("sync:status", status);
            }
            AppEvent::NetworkChanged { condition } => {
                let _ = self
                    .app
                    .emit("app:network", serde_json::json!({ "condition": condition }));
            }
            AppEvent::ThemeChanged { theme, amoled } => {
                if let Some(window) = self.app.get_webview_window("main") {
                    let settings = self
                        .app
                        .try_state::<Arc<crate::AppState>>()
                        .and_then(|st| st.facade().ok())
                        .and_then(|f| f.get_theme().ok())
                        .unwrap_or_else(|| ThemeSettings {
                            theme_id: theme.clone(),
                            amoled,
                            ..Default::default()
                        });
                    crate::apply_chrome_for_theme(&window, &settings);
                }
                let _ = self.app.emit(
                    "app:theme",
                    serde_json::json!({ "theme": theme, "amoled": amoled }),
                );
            }
            AppEvent::PlayerStateChanged { active } => {
                let _ = self
                    .app
                    .emit("player:state", serde_json::json!({ "active": active }));
            }
            AppEvent::PackProgress {
                pack,
                phase,
                bytes,
                total_bytes,
                error,
            } => {
                let _ = self.app.emit(
                    "pack:progress",
                    serde_json::json!({
                        "pack_id": pack,
                        "phase": phase,
                        "bytes": bytes,
                        "total_bytes": total_bytes,
                        "error": error,
                    }),
                );
            }
            AppEvent::P2pOpenProgress { progress } => {
                let _ = self.app.emit("p2p:open_progress", progress);
            }
            AppEvent::PartyState { state } => {
                let _ = self.app.emit("party:state", state);
            }
            AppEvent::PartyChat { message } => {
                let _ = self.app.emit("party:chat", message);
            }
            AppEvent::PartySyncCommand { command } => {
                if let Some(st) = self.app.try_state::<Arc<crate::AppState>>() {
                    let guard = st.player.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(player) = guard.as_ref() {
                        match command {
                            PartySyncCommandDto::Seek { position_ms } => {
                                let _ = player.seek_to(position_ms as f64 / 1000.0);
                            }
                            PartySyncCommandDto::SetPaused { paused } => {
                                let _ = player.set_paused(paused);
                            }
                            PartySyncCommandDto::SetRate { rate } => {
                                let _ = player.set_speed(rate as f64);
                            }
                        }
                    }
                }
            }
            AppEvent::PartyNotice { message } => {
                let _ = self.app.emit("party:notice", message);
            }
            AppEvent::Error { message } => {
                tracing::warn!(%message, "app facade emitted error");
                let _ = self
                    .app
                    .emit("app:error", serde_json::json!({ "message": message }));
            }
        }
    }

    fn push_telemetry(&self, _frame: PlayerTelemetry) {}

    fn push_trailer_frame(&self, frame: TrailerFrame) {
        let ch = self
            .trailer_frame_channel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(ch) = ch {
            let bytes = encode_trailer_frame(frame.seq, frame.width, frame.height, &frame.bgra);
            if ch.send(bytes).is_err() {
                let mut guard = self
                    .trailer_frame_channel
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if guard.as_ref().is_some_and(|cur| cur.id() == ch.id()) {
                    *guard = None;
                }
            }
        }
    }

    fn request_window_action(&self, action: WindowAction) {
        match action {
            WindowAction::Focus => focus_main_window(&self.app),
            WindowAction::Tray => {
                if let Some(window) = self.app.get_webview_window("main") {
                    if let Some(st) = self.app.try_state::<Arc<crate::AppState>>() {
                        let _ = crate::hide_main_window_to_tray(&window, &st);
                    } else {
                        let _ = window.hide();
                    }
                }
            }
            WindowAction::ToggleFullscreen => {
                let _ = self
                    .app
                    .emit("window:action", serde_json::json!({ "action": "toggle_fullscreen" }));
            }
            WindowAction::Pip => {
                let _ = self
                    .app
                    .emit("window:action", serde_json::json!({ "action": "pip" }));
            }
            WindowAction::Icon => {
                let _ = self
                    .app
                    .emit("window:action", serde_json::json!({ "action": "icon" }));
            }
        }
    }

    fn open_file_dialog(&self, spec: FileDialogSpec) -> BoxFuture<'static, Option<PathBuf>> {
        let owner_hwnd = main_window_hwnd(&self.app);
        Box::pin(async move {
            run_file_dialog_async(move || {
                if spec.extensions.is_empty() {
                    pick_media_file_native(owner_hwnd)
                } else {
                    let filter_spec = build_win32_filter_spec(&spec.title, &spec.extensions);
                    pick_file_with_filter_native(&filter_spec, owner_hwnd)
                }
            })
            .await
            .map(PathBuf::from)
        })
    }

    fn save_file_dialog(
        &self,
        spec: FileDialogSpec,
        default_name: String,
    ) -> BoxFuture<'static, Option<PathBuf>> {
        let owner_hwnd = main_window_hwnd(&self.app);
        Box::pin(async move {
            run_file_dialog_async(move || {
                save_file_native(&spec.extensions, &default_name, owner_hwnd)
            })
            .await
            .map(PathBuf::from)
        })
    }

    fn open_external_url(&self, url: String) -> Result<(), AppError> {
        let safe = validate_external_url(&url)?;
        open_url_native(&safe)
    }

    fn clipboard_write(&self, text: String) -> Result<(), AppError> {
        clipboard_write_native(&text)
    }

    fn locale_changed(&self, tag: String, is_rtl: bool) {
        tracing::debug!(%tag, is_rtl, "active locale updated");
    }
}

fn build_win32_filter_spec(label: &str, extensions: &[String]) -> String {
    let safe_label = label.replace('\0', " ").trim().to_owned();
    let display = if safe_label.is_empty() {
        "Files"
    } else {
        &safe_label
    };
    let clean_exts: Vec<String> = extensions
        .iter()
        .map(|e| e.trim().trim_start_matches('.').replace('\0', ""))
        .filter(|e| !e.is_empty())
        .collect();
    let pattern = if clean_exts.is_empty() {
        "*.*".to_owned()
    } else {
        clean_exts
            .iter()
            .map(|e| format!("*.{e}"))
            .collect::<Vec<_>>()
            .join(";")
    };
    format!("{display}\0{pattern}\0All Files\0*.*\0\0")
}

#[cfg(not(target_os = "windows"))]
fn parse_filter_extensions(filter_spec: &str) -> Vec<String> {
    filter_spec
        .split('\0')
        .nth(1)
        .unwrap_or("")
        .split(';')
        .filter_map(|p| p.trim().strip_prefix("*."))
        .filter(|e| !e.is_empty() && *e != "*")
        .map(|e| e.to_owned())
        .collect()
}

#[cfg(not(target_os = "windows"))]
fn run_dialog_command(cmd: &str, args: &[String]) -> Option<String> {
    let out = std::process::Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!path.is_empty()).then_some(path)
}

static FILE_DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

struct FileDialogGuard;

impl FileDialogGuard {
    fn try_acquire() -> Option<Self> {
        FILE_DIALOG_OPEN
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for FileDialogGuard {
    fn drop(&mut self) {
        FILE_DIALOG_OPEN.store(false, Ordering::Release);
    }
}

pub fn main_window_hwnd(app: &AppHandle) -> Option<isize> {
    #[cfg(target_os = "windows")]
    {
        app.get_webview_window("main")
            .and_then(|w| w.hwnd().ok())
            .map(|h| h.0 as isize)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        None
    }
}

#[cfg(target_os = "windows")]
fn run_in_sta_apartment<R>(f: impl FnOnce() -> R) -> R {
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut std::ffi::c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
    }

    struct ComUninitGuard;
    impl Drop for ComUninitGuard {
        fn drop(&mut self) {
            // SAFETY: Matches successful CoInitializeEx on this dedicated STA thread.
            unsafe { CoUninitialize() };
        }
    }

    // SAFETY: Fresh dedicated OS thread has no pre-existing COM apartment.
    let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
    let _com_guard = if hr >= 0 {
        Some(ComUninitGuard)
    } else {
        if hr != RPC_E_CHANGED_MODE {
            tracing::warn!(hr, "CoInitializeEx(COINIT_APARTMENTTHREADED) failed for file dialog");
        }
        None
    };
    f()
}

#[cfg(not(target_os = "windows"))]
fn run_in_sta_apartment<R>(f: impl FnOnce() -> R) -> R {
    f()
}

/// Runs a native file dialog on a dedicated STA thread while preventing overlapping dialogs.
pub async fn run_file_dialog_async<F>(f: F) -> Option<String>
where
    F: FnOnce() -> Option<String> + Send + 'static,
{
    let guard = FileDialogGuard::try_acquire()?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let spawn_res = std::thread::Builder::new()
        .name("nuvio-file-dialog".to_owned())
        .spawn(move || {
            let _guard = guard;
            let result = run_in_sta_apartment(f);
            drop(_guard);
            let _ = tx.send(result);
        });
    if let Err(err) = spawn_res {
        tracing::warn!(%err, "failed to spawn native file dialog thread");
        return None;
    }
    rx.await.ok().flatten()
}

pub fn pick_file_with_filter_native(filter_spec: &str, owner_hwnd: Option<isize>) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };
        let filter: Vec<u16> = filter_spec.encode_utf16().collect();
        let mut file_buf = vec![0u16; 1024];
        let hwnd_owner = owner_hwnd
            .filter(|&h| h != 0)
            .map_or(std::ptr::null_mut(), |h| h as windows_sys::Win32::Foundation::HWND);
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: hwnd_owner,
            lpstrFilter: filter.as_ptr(),
            lpstrFile: file_buf.as_mut_ptr(),
            nMaxFile: file_buf.len() as u32,
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..unsafe { std::mem::zeroed() }
        };
        let ok = unsafe { GetOpenFileNameW(&mut ofn) };
        if ok != 0 {
            let end = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            return Some(String::from_utf16_lossy(&file_buf[..end]));
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let _ = owner_hwnd;
        let exts = parse_filter_extensions(filter_spec);
        let script = if exts.is_empty() {
            "POSIX path of (choose file)".to_owned()
        } else {
            let list = exts
                .iter()
                .map(|e| format!("\"{}\"", e.replace('\\', "").replace('"', "")))
                .collect::<Vec<_>>()
                .join(", ");
            format!("POSIX path of (choose file of type {{{list}}})")
        };
        run_dialog_command("osascript", &["-e".to_owned(), script])
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = owner_hwnd;
        let exts = parse_filter_extensions(filter_spec);
        let mut zenity_args = vec!["--file-selection".to_owned()];
        if !exts.is_empty() {
            let glob = exts
                .iter()
                .map(|e| format!("*.{e}"))
                .collect::<Vec<_>>()
                .join(" ");
            zenity_args.push(format!("--file-filter=Files | {glob}"));
        }
        run_dialog_command("zenity", &zenity_args).or_else(|| {
            let filter = if exts.is_empty() {
                "*".to_owned()
            } else {
                exts.iter()
                    .map(|e| format!("*.{e}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            run_dialog_command(
                "kdialog",
                &["--getopenfilename".to_owned(), ".".to_owned(), filter],
            )
        })
    }
}

pub fn pick_media_file_native(owner_hwnd: Option<isize>) -> Option<String> {
    pick_file_with_filter_native(
        "Media Files\0*.mp4;*.mkv;*.mov;*.webm;*.avi;*.m4v;*.ts;*.m3u8\0All Files\0*.*\0\0",
        owner_hwnd,
    )
}

pub fn pick_executable_native(owner_hwnd: Option<isize>) -> Option<String> {
    pick_file_with_filter_native("Executables\0*.exe\0All Files\0*.*\0\0", owner_hwnd)
}

pub fn pick_font_file_native(owner_hwnd: Option<isize>) -> Option<String> {
    pick_file_with_filter_native("Font Files\0*.ttf;*.otf\0All Files\0*.*\0\0", owner_hwnd)
}

pub fn save_file_native(
    extensions: &[String],
    default_name: &str,
    owner_hwnd: Option<isize>,
) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Controls::Dialogs::{
            GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };
        let pattern = if extensions.is_empty() {
            "*.*".to_owned()
        } else {
            extensions
                .iter()
                .map(|e| format!("*.{}", e.trim_start_matches('.')))
                .collect::<Vec<_>>()
                .join(";")
        };
        let filter_spec = format!("Export Files\0{pattern}\0All Files\0*.*\0\0");
        let filter: Vec<u16> = filter_spec.encode_utf16().collect();
        let mut file_buf = vec![0u16; 1024];
        for (idx, unit) in default_name.encode_utf16().take(file_buf.len() - 1).enumerate() {
            file_buf[idx] = unit;
        }
        let hwnd_owner = owner_hwnd
            .filter(|&h| h != 0)
            .map_or(std::ptr::null_mut(), |h| h as windows_sys::Win32::Foundation::HWND);
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: hwnd_owner,
            lpstrFilter: filter.as_ptr(),
            lpstrFile: file_buf.as_mut_ptr(),
            nMaxFile: file_buf.len() as u32,
            Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..unsafe { std::mem::zeroed() }
        };
        let ok = unsafe { GetSaveFileNameW(&mut ofn) };
        if ok != 0 {
            let end = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            return Some(String::from_utf16_lossy(&file_buf[..end]));
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let _ = owner_hwnd;
        let safe_name = default_name.replace('\\', "").replace('"', "");
        let script = format!("POSIX path of (choose file name default name \"{safe_name}\")");
        run_dialog_command("osascript", &["-e".to_owned(), script])
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (extensions, owner_hwnd);
        let mut zenity_args = vec![
            "--file-selection".to_owned(),
            "--save".to_owned(),
            "--confirm-overwrite".to_owned(),
        ];
        if !default_name.is_empty() {
            zenity_args.push(format!("--filename={default_name}"));
        }
        run_dialog_command("zenity", &zenity_args).or_else(|| {
            run_dialog_command(
                "kdialog",
                &[
                    "--getsavefilename".to_owned(),
                    if default_name.is_empty() {
                        ".".to_owned()
                    } else {
                        default_name.to_owned()
                    },
                ],
            )
        })
    }
}

fn open_url_native(url: &str) -> Result<(), AppError> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let wide_url: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                wide_url.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if result <= 32 {
            return Err(AppError::Platform(format!(
                "ShellExecuteW failed with code {result}"
            )));
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(AppError::Io)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(AppError::Io)?;
        Ok(())
    }
}

fn clipboard_write_native(text: &str) -> Result<(), AppError> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::GlobalFree;
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows_sys::Win32::System::Memory::{
            GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
        };

        const CF_UNICODETEXT: u32 = 13;
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * std::mem::size_of::<u16>();

        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return Err(AppError::Platform("OpenClipboard failed".to_owned()));
            }
            if EmptyClipboard() == 0 {
                let _ = CloseClipboard();
                return Err(AppError::Platform("EmptyClipboard failed".to_owned()));
            }
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem.is_null() {
                let _ = CloseClipboard();
                return Err(AppError::Platform("GlobalAlloc failed".to_owned()));
            }
            let locked = GlobalLock(hmem);
            if locked.is_null() {
                let _ = GlobalFree(hmem);
                let _ = CloseClipboard();
                return Err(AppError::Platform("GlobalLock failed".to_owned()));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), locked.cast::<u16>(), wide.len());
            let _ = GlobalUnlock(hmem);
            if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                let _ = GlobalFree(hmem);
                let _ = CloseClipboard();
                return Err(AppError::Platform("SetClipboardData failed".to_owned()));
            }
            let _ = CloseClipboard();
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        pipe_to_command("pbcopy", &[], text)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        pipe_to_command("wl-copy", &[], text)
            .or_else(|_| pipe_to_command("xclip", &["-selection", "clipboard"], text))
            .or_else(|_| pipe_to_command("xsel", &["--clipboard", "--input"], text))
    }
}

#[cfg(not(target_os = "windows"))]
fn pipe_to_command(cmd: &str, args: &[&str], text: &str) -> Result<(), AppError> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(AppError::Io)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes()).map_err(AppError::Io)?;
    }
    let status = child.wait().map_err(AppError::Io)?;
    if !status.success() {
        return Err(AppError::Platform(format!("{cmd} exited with {status}")));
    }
    Ok(())
}
