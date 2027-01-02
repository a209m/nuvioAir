#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod protocols;
mod tauri_ui_host;
mod tray;
mod windows_uri;

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use nuvio_app::{
    AddAddonResultDto, AppFacade, AuthStateDto, AvatarCatalogItemDto, BootstrapState,
    CalendarStateDto, CatalogOpenReq, CatalogPageDto, CloudLibraryItemDto,
    CollectionImportResultDto, CollectionModelDto, CustomListDto, DebridDeviceAuthDto,
    DebridDevicePollDto, DebridProviderStatusDto, DebridResolveDto, DebridResolveReq,
    DeviceLinkPollDto, DeviceLinkSessionDto, DiscoverInitDto, DiscoverQueryReq,
    DiscoveredServerDto, EntityBrowseDto, EntityBrowseReq, FolderDetailDto, HomeLoadDto,
    HomeRowDto, HomeSettingsDto, HomeSettingsPatchDto, LibraryItemDto, LibraryItemInputDto,
    LibraryQueryReq, LibraryStateDto, LocaleOption, LocaleState, ManagedAddonDto,
    MdbListDeviceAuthDto, MdbListDevicePollDto, MdbListSettingsDto, MdbListSettingsPatch,
    MemberAccessDto, MetaDetailsDto, MetaScreenSettingsDto, MetaScreenSettingsPatchDto,
    PersonDetailDto, PinVerifyResultDto, PluginSettingsResponseDto, PluginSettingsSaveReq,
    PluginTestResultDto, PluginsStateDto, ProfileBackgroundItemDto, ProfileCreateInput,
    ProfileSummary, ProfileSwitchResult, ProfileUpdateInput, RuntimeInfo, SearchSectionEventDto,
    SearchStartedDto, SecretStatus, ServerStatusDto, ShellPrefs, ShellPrefsPatch, ShufflePickDto,
    StreamsOpenReq, StreamsSessionDto, StreamsUpdateEventDto, SyncStatusDto, ThemeSettings,
    TmdbSettingsDto, TmdbSettingsPatch, ToggleWatchedReq, VideoSurfaceTarget, theme_bg_rgb,
    // Phase 5+6
    DispatchOutcomeDto, DownloadEnqueueInput, DownloadEnqueueOutcomeDto, DownloadItem,
    DownloadProgressEventDto, ExternalLaunchPlanDto, ExternalPlayerInfoDto,
    ExternalPlayerLaunchInput, JellyfinEmbySignInInput, OnlineSubtitleDto,
    OnlineSubtitlesRequestDto, P2pCacheClearResult, P2pSettings, P2pStatsSnapshot, P2pStatusDto,
    P2pStreamHandle, P2pStreamRequest,
    ParentalGuideResult, PipState, PipStateDto, PlayerAction, PlayerStreamInfo, PlexPinPollDto,
    PlexPinStartDto, ServerConnectionDto, SiloLoginInput, SkipIntervalsQuery, SkipInterval,
    SubmitIntroRequest, SubtitleFontDto, SubtitleStyle, TrailerStartResultDto,
    TuneRecommendationDto, UsenetSourcesDto, UsenetSourcesSaveInput, UsenetStatusDto,
    UsenetTestResultDto, parse_pip_resize_edge,
    // Phase 7+8
    AutoSyncRunRequest, AutoSyncRunResultDto, AutoSyncSettingsDto, AutoSyncSettingsPatch,
    FullSettingsDto, LayoutSettingsDto, LayoutSettingsPatch, LicenseNoticeDto, LogEntryDto,
    MembershipOverviewDto, PartyChatMessageDto, PartyCreateMediaInput, PartyPlayerMediaInfo,
    PlaybackSettingsDto,
    PlaybackSettingsPatch,
    ResumePromptDto, ShareTargetValidationDto, SupporterEntryDto, SystemSettingsDto,
    SystemSettingsPatch, TrackerAuthPollDto, TrackerDeviceAuthDto, TrackerSyncSettingsDto,
    TrackerSyncSettingsPatch, TrackersStatusDto, UpdateCheckDto, UpdateInstallResultDto,
    WatchPartyStateDto,
};
use nuvio_core::{AppPaths, NetworkBufferMode};
use nuvio_mpv::pip::{PipAspectLock, PipBounds, WorkArea, current_pip_capability};
use nuvio_mpv::surface::windows::{NUVIO_CHROME_TEXT_RGB, VideoHostMode};
use nuvio_mpv::{
    ActionLane, MpvHandle, MpvOptionsConfig, MpvPlayerConfig, TelemetrySnapshot,
    VLC_DEFAULT_POLL_INTERVAL, is_local_media_target, monitor_mpv_ipc, monitor_vlc_telnet,
};
use nuvio_os::{
    AppIconMetadata, AppIconOption, GamepadEvent, GamepadPoller, IconApplyResult,
    MediaControlCommand, MIN_USABLE_SIZE, MonitorWorkArea, WindowBounds, should_persist_bounds,
    validate_restore_bounds,
};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, State, WebviewWindow, WindowEvent,
};

use crate::tauri_ui_host::{
    TauriUiHost, main_window_hwnd, pick_executable_native, pick_font_file_native,
    pick_media_file_native, run_file_dialog_async,
};
use crate::tray::{build_tray, focus_main_window, update_tray_and_window_icon};

struct CliArgs {
    bench_startup: bool,
    auto_exit_ms: Option<u64>,
    play_path: Option<String>,
    raw_args: Vec<String>,
}

impl CliArgs {
    fn parse() -> Self {
        let raw_args: Vec<String> = std::env::args().skip(1).collect();
        let mut iter = raw_args.iter();
        let mut bench_startup = false;
        let mut auto_exit_ms = None;
        let mut play_path = None;
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--bench-startup" => bench_startup = true,
                "--auto-exit-ms" => {
                    if let Some(val) = iter.next() {
                        auto_exit_ms = val.parse::<u64>().ok();
                    }
                }
                "--play" => {
                    play_path = iter.next().cloned();
                }
                _ => {}
            }
        }
        Self {
            bench_startup,
            auto_exit_ms,
            play_path,
            raw_args,
        }
    }
}

pub(crate) struct AppState {
    started_at: Instant,
    startup_ms: Mutex<Option<f64>>,
    bench_startup: bool,
    auto_exit_ms: Option<u64>,
    bench_reported: AtomicBool,
    auto_play_path: Option<String>,
    video_host_mode: VideoHostMode,
    surface_target: Mutex<Option<VideoSurfaceTarget>>,
    surface_ready: (Mutex<bool>, Condvar),
    child_video_hwnd: Mutex<Option<isize>>,
    player: Mutex<Option<MpvHandle>>,
    player_gen: AtomicU64,
    party_last_telemetry_ms: Arc<AtomicU64>,
    party_telemetry_inflight: Arc<AtomicBool>,
    party_seek_debounce_seq: Arc<AtomicU64>,
    party_pending_seek: Arc<Mutex<Option<(u64, i64)>>>,
    window_destroyed: AtomicBool,
    quitting: Arc<AtomicBool>,
    shutdown_started: AtomicBool,
    shutdown_done: Arc<(Mutex<bool>, Condvar)>,
    tray_available: AtomicBool,
    webview_suspend_gen: AtomicU64,
    webview_hidden_to_tray: AtomicBool,
    webview_hidden_for_idle_playback: AtomicBool,
    overlay_idle_requested: AtomicBool,
    overlay_idle_skip_windows: Mutex<Option<Vec<(f64, f64)>>>,
    webview_idle_hide_gen: AtomicU64,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    idle_hide_started_at: Mutex<Option<Instant>>,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    idle_hide_cursor_packed: AtomicI64,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    idle_subclass_installed: AtomicBool,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    idle_top_subclass_installed: AtomicBool,
    idle_wake_count: AtomicU64,
    bench_telemetry_last_write: Mutex<Option<Instant>>,
    bench_telemetry_last_snap: Mutex<Option<TelemetrySnapshot>>,
    bench_telemetry_path: Option<std::path::PathBuf>,
    fullscreen_restore_maximized: Mutex<bool>,
    fullscreen: AtomicBool,
    maximized: AtomicBool,
    pip_active: AtomicBool,
    pending_bounds: Mutex<Option<WindowBounds>>,
    last_bounds_save: Mutex<Instant>,
    facade: OnceLock<Arc<AppFacade>>,
    pip_state: Mutex<PipState>,
    pip_transition_lock: Mutex<()>,
    trailer_frame_channel: Arc<Mutex<Option<Channel<Vec<u8>>>>>,
    trailer_session_gen: AtomicU64,
    trailer_reap_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    p2p_stats_task: Mutex<Option<(u64, tauri::async_runtime::JoinHandle<()>)>>,
    p2p_stats_sub_id: AtomicU64,
    downloads_progress_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    downloads_progress_sub_id: AtomicU64,
    media_controls_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    gamepad_channel: Arc<Mutex<Option<Channel<GamepadEvent>>>>,
    gamepad_poller: Mutex<Option<GamepadPoller>>,
    _tray: Mutex<Option<tauri::tray::TrayIcon>>,
}

impl AppState {
    pub(crate) fn facade(&self) -> Result<Arc<AppFacade>, String> {
        self.facade
            .get()
            .cloned()
            .ok_or_else(|| "Application facade is not initialized.".to_owned())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum PlayerCommand {
    Play,
    Pause,
    TogglePause,
    SeekAbs { position: f64 },
    SeekRel { delta: f64 },
    SetVolume { volume: f64 },
    SetSpeed { speed: f64 },
    SetRtxVsr { enabled: bool },
    SetRtxHdr { enabled: bool },
    Stop,
}

#[tauri::command]
async fn app_ready(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<BootstrapState, String> {
    let ms = state.started_at.elapsed().as_secs_f64() * 1000.0;
    let startup_ms = {
        let mut slot = state.startup_ms.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(ms);
        }
        slot.unwrap_or(ms)
    };
    let runtime = RuntimeInfo::collect(
        state.video_host_mode.as_str().to_owned(),
        Some(startup_ms),
        state.auto_play_path.clone(),
    );

    if (state.bench_startup || state.auto_exit_ms.is_some())
        && !state.bench_reported.swap(true, Ordering::SeqCst)
    {
        let summary = serde_json::json!({
            "event": "startup_bench",
            "startup_ms": runtime.startup_ms.unwrap_or(ms),
            "os": runtime.os,
            "arch": runtime.arch,
            "video_host": runtime.video_host_mode,
            "libmpv_loaded": runtime.libmpv.loaded,
            "libmpv_api": runtime.libmpv.api_version,
            "ram_tier": runtime.ram_tier,
            "demuxer_max_bytes_mib": runtime.demuxer_budget.max_bytes_mib,
        });
        println!("{summary}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        if let Some(exit_ms) = state.auto_exit_ms {
            let state_exit = Arc::clone(&state);
            let app_exit = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(exit_ms));
                if let Some(snap) = state_exit
                    .player
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .map(|p| p.snapshot())
                {
                    if let Ok(line) = serde_json::to_string(&serde_json::json!({
                        "event": "player_bench",
                        "telemetry": snap,
                    })) {
                        println!("{line}");
                        let _ = std::io::Write::flush(&mut std::io::stdout());
                    }
                }
                state_exit.quitting.store(true, Ordering::SeqCst);
                teardown_player(&app_exit, &state_exit);
                shutdown_facade_blocking(&state_exit);
                app_exit.exit(0);
            });
        }
    }

    let facade = state.facade()?;
    facade.hydrate_local_startup_state().await;
    facade
        .bootstrap(startup_ms, runtime)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_runtime_info(state: State<'_, Arc<AppState>>) -> RuntimeInfo {
    RuntimeInfo::collect(
        state.video_host_mode.as_str().to_owned(),
        *state.startup_ms.lock().unwrap_or_else(|e| e.into_inner()),
        state.auto_play_path.clone(),
    )
}

#[tauri::command]
fn get_locale_bundle(state: State<'_, Arc<AppState>>, code: String) -> Result<LocaleState, String> {
    Ok(state.facade()?.get_locale_bundle(&code))
}

#[tauri::command]
fn set_locale(state: State<'_, Arc<AppState>>, code: String) -> Result<LocaleState, String> {
    state.facade()?.set_locale(&code).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_locales(state: State<'_, Arc<AppState>>) -> Result<Vec<LocaleOption>, String> {
    Ok(state.facade()?.list_locales())
}

#[tauri::command]
fn set_theme(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    theme: String,
) -> Result<ThemeSettings, String> {
    let settings = state.facade()?.set_theme(&theme).map_err(|e| e.to_string())?;
    apply_chrome_for_theme(&window, &settings);
    Ok(settings)
}

#[tauri::command]
fn set_amoled(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<ThemeSettings, String> {
    let settings = state
        .facade()?
        .set_amoled(enabled)
        .map_err(|e| e.to_string())?;
    apply_chrome_for_theme(&window, &settings);
    Ok(settings)
}

#[tauri::command]
fn set_custom_theme_gradient(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    colors: [String; 3],
) -> Result<ThemeSettings, String> {
    let settings = state
        .facade()?
        .set_custom_theme_gradient(colors)
        .map_err(|e| e.to_string())?;
    apply_chrome_for_theme(&window, &settings);
    Ok(settings)
}

#[cfg(any(target_os = "windows", test))]
fn should_wake_on_gamepad_event(ev: &GamepadEvent) -> bool {
    matches!(ev, GamepadEvent::Nav { .. } | GamepadEvent::Action { .. })
}

fn sync_gamepad_poller(app: &AppHandle, state: &Arc<AppState>, enabled: bool) {
    let mut slot = state.gamepad_poller.lock().unwrap_or_else(|e| e.into_inner());
    if enabled {
        if slot.is_none() {
            let pad_channel = Arc::clone(&state.gamepad_channel);
            #[cfg(target_os = "windows")]
            let app_clone = app.clone();
            #[cfg(target_os = "windows")]
            let state_clone = Arc::clone(state);
            #[cfg(not(target_os = "windows"))]
            let _ = app;
            let poller = GamepadPoller::start(move |ev| {
                #[cfg(target_os = "windows")]
                if should_wake_on_gamepad_event(&ev)
                    && state_clone
                        .webview_hidden_for_idle_playback
                        .load(Ordering::Acquire)
                {
                    trigger_idle_wake(&app_clone, &state_clone, "gamepad", None);
                }
                let mut guard = pad_channel.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(ch) = guard.as_ref() {
                    if ch.send(ev).is_err() {
                        *guard = None;
                    }
                }
            });
            poller.set_enabled(true);
            *slot = Some(poller);
        } else if let Some(poller) = slot.as_ref() {
            poller.set_enabled(true);
        }
    } else {
        let old = slot.take();
        drop(slot);
        drop(old);
    }
}

fn trim_after_player_teardown(state: &AppState) {
    if let Ok(facade) = state.facade() {
        facade.storage().shrink_memory();
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
        let heap = GetProcessHeap();
        if !heap.is_null() {
            let _ = HeapCompact(heap, 0);
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

fn trim_after_tray_hide(state: &AppState) {
    trim_after_player_teardown(state);
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[tauri::command]
fn set_shell_prefs(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    prefs: ShellPrefsPatch,
) -> Result<ShellPrefs, String> {
    let updated = state
        .facade()?
        .set_shell_prefs(prefs)
        .map_err(|e| e.to_string())?;
    sync_gamepad_poller(&app, &state, updated.controller_enabled);
    Ok(updated)
}

#[tauri::command]
fn set_app_icon(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    key: String,
) -> Result<IconApplyResult, String> {
    let result = state
        .facade()?
        .set_app_icon(&key)
        .map_err(|e| e.to_string())?;
    update_tray_and_window_icon(&app, result.icon)?;
    Ok(result)
}

#[tauri::command]
fn list_app_icons(state: State<'_, Arc<AppState>>) -> Result<Vec<AppIconMetadata>, String> {
    Ok(state.facade()?.list_app_icons())
}

#[tauri::command]
async fn switch_profile(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    index: i64,
) -> Result<ProfileSwitchResult, String> {
    let result = state
        .facade()?
        .switch_profile_async(index)
        .await
        .map_err(|e| e.to_string())?;
    apply_chrome_for_theme(&window, &result.theme);
    Ok(result)
}

// ---- Phase 2: Auth & Server (15) ----

#[tauri::command]
async fn auth_get_state(state: State<'_, Arc<AppState>>) -> Result<AuthStateDto, String> {
    Ok(state.facade()?.auth_get_state().await)
}

#[tauri::command]
async fn member_get_access(state: State<'_, Arc<AppState>>) -> Result<MemberAccessDto, String> {
    Ok(state.facade()?.member_get_access().await)
}

#[tauri::command]
async fn auth_sign_in_email(
    state: State<'_, Arc<AppState>>,
    email: String,
    password: String,
) -> Result<AuthStateDto, String> {
    state
        .facade()?
        .auth_sign_in_email(&email, &password)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn auth_sign_up_email(
    state: State<'_, Arc<AppState>>,
    email: String,
    password: String,
) -> Result<AuthStateDto, String> {
    state
        .facade()?
        .auth_sign_up_email(&email, &password)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn auth_sign_in_offline_guest(
    state: State<'_, Arc<AppState>>,
) -> Result<AuthStateDto, String> {
    state
        .facade()?
        .auth_sign_in_offline_guest()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn auth_sign_out(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<AuthStateDto, String> {
    let dto = state
        .facade()?
        .auth_sign_out()
        .await
        .map_err(|e| e.to_string())?;
    *state
        .pending_bounds
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    apply_chrome_for_theme(&window, &ThemeSettings::default());
    let icon = state
        .facade()
        .map(|f| f.get_active_icon())
        .unwrap_or_default();
    let _ = update_tray_and_window_icon(&app, icon);
    Ok(dto)
}

#[tauri::command]
async fn auth_delete_account(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<AuthStateDto, String> {
    let dto = state
        .facade()?
        .auth_delete_account()
        .await
        .map_err(|e| e.to_string())?;
    *state
        .pending_bounds
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    apply_chrome_for_theme(&window, &ThemeSettings::default());
    let icon = state
        .facade()
        .map(|f| f.get_active_icon())
        .unwrap_or_default();
    let _ = update_tray_and_window_icon(&app, icon);
    Ok(dto)
}

#[tauri::command]
async fn auth_dismiss_signed_out_notice(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    state
        .facade()?
        .auth_dismiss_signed_out_notice()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn auth_device_link_start(
    state: State<'_, Arc<AppState>>,
) -> Result<DeviceLinkSessionDto, String> {
    state
        .facade()?
        .auth_device_link_start()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn auth_device_link_poll(
    state: State<'_, Arc<AppState>>,
    device_code: String,
) -> Result<DeviceLinkPollDto, String> {
    state
        .facade()?
        .auth_device_link_poll(&device_code)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn auth_device_link_cancel(
    state: State<'_, Arc<AppState>>,
    device_code: String,
) -> Result<(), String> {
    state
        .facade()?
        .auth_device_link_cancel(&device_code)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn server_get_status(state: State<'_, Arc<AppState>>) -> Result<ServerStatusDto, String> {
    Ok(state.facade()?.server_get_status().await)
}

#[tauri::command]
async fn server_discover(
    state: State<'_, Arc<AppState>>,
    url: String,
) -> Result<DiscoveredServerDto, String> {
    state
        .facade()?
        .server_discover(&url)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn server_use_custom(
    state: State<'_, Arc<AppState>>,
    config: DiscoveredServerDto,
) -> Result<ServerStatusDto, String> {
    state
        .facade()?
        .server_use_custom(config)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn server_use_official(state: State<'_, Arc<AppState>>) -> Result<ServerStatusDto, String> {
    state
        .facade()?
        .server_use_official()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn network_refresh_status(
    state: State<'_, Arc<AppState>>,
    force: Option<bool>,
) -> Result<String, String> {
    Ok(state
        .facade()?
        .network_refresh_status(force.unwrap_or(false))
        .await)
}

// ---- Phase 2: Profiles & PIN (12) ----

#[tauri::command]
async fn profile_list(state: State<'_, Arc<AppState>>) -> Result<Vec<ProfileSummary>, String> {
    state
        .facade()?
        .profile_list()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_create(
    state: State<'_, Arc<AppState>>,
    input: ProfileCreateInput,
) -> Result<ProfileSummary, String> {
    state
        .facade()?
        .profile_create(input)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_update(
    state: State<'_, Arc<AppState>>,
    input: ProfileUpdateInput,
) -> Result<ProfileSummary, String> {
    state
        .facade()?
        .profile_update(input)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_delete(
    state: State<'_, Arc<AppState>>,
    index: i64,
) -> Result<Vec<ProfileSummary>, String> {
    state
        .facade()?
        .profile_delete(index)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_preload(state: State<'_, Arc<AppState>>, index: i64) -> Result<(), String> {
    state
        .facade()?
        .profile_preload(index)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_set_remember_last(
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<bool, String> {
    state
        .facade()?
        .profile_set_remember_last(enabled)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_verify_pin(
    state: State<'_, Arc<AppState>>,
    index: i64,
    pin: String,
) -> Result<PinVerifyResultDto, String> {
    state
        .facade()?
        .profile_verify_pin(index, &pin)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_set_pin(
    state: State<'_, Arc<AppState>>,
    index: i64,
    pin: String,
    current_pin: Option<String>,
) -> Result<PinVerifyResultDto, String> {
    state
        .facade()?
        .profile_set_pin(index, &pin, current_pin.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_clear_pin(
    state: State<'_, Arc<AppState>>,
    index: i64,
    current_pin: Option<String>,
) -> Result<PinVerifyResultDto, String> {
    state
        .facade()?
        .profile_clear_pin(index, current_pin.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_clear_pin_with_password(
    state: State<'_, Arc<AppState>>,
    index: i64,
    account_password: String,
) -> Result<PinVerifyResultDto, String> {
    state
        .facade()?
        .profile_clear_pin_with_password(index, &account_password)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_list_avatars(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<AvatarCatalogItemDto>, String> {
    state
        .facade()?
        .profile_list_avatars()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_list_backgrounds(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<ProfileBackgroundItemDto>, String> {
    state
        .facade()?
        .profile_list_backgrounds()
        .await
        .map_err(|e| e.to_string())
}

// ---- Phase 2: Cloud Sync (2) ----

#[tauri::command]
fn sync_get_status(state: State<'_, Arc<AppState>>) -> Result<SyncStatusDto, String> {
    Ok(state.facade()?.sync_get_status())
}

#[tauri::command]
async fn sync_pull_now(
    state: State<'_, Arc<AppState>>,
    scope: Option<String>,
) -> Result<SyncStatusDto, String> {
    state
        .facade()?
        .sync_pull_now(scope.as_deref())
        .await
        .map_err(|e| e.to_string())
}

// ---- Phase 2: Metadata Settings (9) ----

#[tauri::command]
async fn metadata_get_tmdb_settings(
    state: State<'_, Arc<AppState>>,
) -> Result<TmdbSettingsDto, String> {
    state
        .facade()?
        .metadata_get_tmdb_settings()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn metadata_set_tmdb_settings(
    state: State<'_, Arc<AppState>>,
    patch: TmdbSettingsPatch,
) -> Result<TmdbSettingsDto, String> {
    state
        .facade()?
        .metadata_set_tmdb_settings(patch)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn metadata_set_tmdb_api_key(
    state: State<'_, Arc<AppState>>,
    api_key: String,
) -> Result<TmdbSettingsDto, String> {
    state
        .facade()?
        .metadata_set_tmdb_api_key(&api_key)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn metadata_get_mdblist_settings(
    state: State<'_, Arc<AppState>>,
) -> Result<MdbListSettingsDto, String> {
    state
        .facade()?
        .metadata_get_mdblist_settings()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn metadata_set_mdblist_settings(
    state: State<'_, Arc<AppState>>,
    patch: MdbListSettingsPatch,
) -> Result<MdbListSettingsDto, String> {
    state
        .facade()?
        .metadata_set_mdblist_settings(patch)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn metadata_set_mdblist_api_key(
    state: State<'_, Arc<AppState>>,
    api_key: String,
) -> Result<MdbListSettingsDto, String> {
    state
        .facade()?
        .metadata_set_mdblist_api_key(&api_key)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn metadata_mdblist_oauth_start(
    state: State<'_, Arc<AppState>>,
) -> Result<MdbListDeviceAuthDto, String> {
    state
        .facade()?
        .metadata_mdblist_oauth_start()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn metadata_mdblist_oauth_poll(
    state: State<'_, Arc<AppState>>,
    device_code: String,
) -> Result<MdbListDevicePollDto, String> {
    state
        .facade()?
        .metadata_mdblist_oauth_poll(&device_code)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn metadata_mdblist_oauth_disconnect(
    state: State<'_, Arc<AppState>>,
) -> Result<MdbListSettingsDto, String> {
    state
        .facade()?
        .metadata_mdblist_oauth_disconnect()
        .await
        .map_err(|e| e.to_string())
}

// ---- Phase 3: Discovery / Home / Catalog / Search / Details / Person / EntityBrowse (18) ----

#[tauri::command]
async fn catalog_home_load(
    state: State<'_, Arc<AppState>>,
    force: bool,
) -> Result<HomeLoadDto, String> {
    state
        .facade()?
        .catalog_home_load(force)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn catalog_home_complete_rows(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<HomeRowDto>, String> {
    state
        .facade()?
        .catalog_home_complete_rows()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn catalog_home_settings_get(state: State<'_, Arc<AppState>>) -> Result<HomeSettingsDto, String> {
    state
        .facade()?
        .catalog_home_settings_get()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn catalog_home_settings_patch(
    state: State<'_, Arc<AppState>>,
    patch: HomeSettingsPatchDto,
) -> Result<HomeSettingsDto, String> {
    state
        .facade()?
        .catalog_home_settings_patch(patch)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn catalog_open(
    state: State<'_, Arc<AppState>>,
    req: CatalogOpenReq,
) -> Result<CatalogPageDto, String> {
    state
        .facade()?
        .catalog_open(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn catalog_load_more(
    state: State<'_, Arc<AppState>>,
    launch_id: i64,
) -> Result<CatalogPageDto, String> {
    state
        .facade()?
        .catalog_load_more(launch_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn catalog_save_scroll(
    state: State<'_, Arc<AppState>>,
    launch_id: i64,
    offset: f64,
) -> Result<(), String> {
    state
        .facade()?
        .catalog_save_scroll(launch_id, offset)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn catalog_discover_init(
    state: State<'_, Arc<AppState>>,
) -> Result<DiscoverInitDto, String> {
    state
        .facade()?
        .catalog_discover_init()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn catalog_discover_query(
    state: State<'_, Arc<AppState>>,
    req: DiscoverQueryReq,
) -> Result<CatalogPageDto, String> {
    state
        .facade()?
        .catalog_discover_query(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn catalog_search_start(
    state: State<'_, Arc<AppState>>,
    query: String,
    on_section: Channel<SearchSectionEventDto>,
) -> Result<SearchStartedDto, String> {
    state
        .facade()?
        .catalog_search_start(query, move |ev| {
            let _ = on_section.send(ev);
        })
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn catalog_search_cancel(state: State<'_, Arc<AppState>>, req_id: u64) -> Result<(), String> {
    state
        .facade()?
        .catalog_search_cancel(req_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn catalog_search_history_get(state: State<'_, Arc<AppState>>) -> Result<Vec<String>, String> {
    state
        .facade()?
        .catalog_search_history_get()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn catalog_search_history_remove(
    state: State<'_, Arc<AppState>>,
    query: String,
) -> Result<Vec<String>, String> {
    state
        .facade()?
        .catalog_search_history_remove(&query)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn catalog_search_history_clear(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    state
        .facade()?
        .catalog_search_history_clear()
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn catalog_details_load(
    state: State<'_, Arc<AppState>>,
    media_type: String,
    id: String,
) -> Result<MetaDetailsDto, String> {
    state
        .facade()?
        .catalog_details_load(&media_type, &id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn catalog_details_settings_patch(
    state: State<'_, Arc<AppState>>,
    patch: MetaScreenSettingsPatchDto,
) -> Result<MetaScreenSettingsDto, String> {
    state
        .facade()?
        .catalog_details_settings_patch(patch)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn catalog_person_load(
    state: State<'_, Arc<AppState>>,
    person_id: i64,
) -> Result<PersonDetailDto, String> {
    state
        .facade()?
        .catalog_person_load(person_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn catalog_entity_browse_load(
    state: State<'_, Arc<AppState>>,
    req: EntityBrowseReq,
) -> Result<EntityBrowseDto, String> {
    state
        .facade()?
        .catalog_entity_browse_load(req)
        .await
        .map_err(|e| e.to_string())
}

// ---- Phase 3: Library / Collections / Calendar / Shuffle (19) ----

#[tauri::command]
fn library_get_state(
    state: State<'_, Arc<AppState>>,
    req: LibraryQueryReq,
) -> Result<LibraryStateDto, String> {
    state
        .facade()?
        .library_get_state(req)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn library_add_item(
    state: State<'_, Arc<AppState>>,
    item: LibraryItemInputDto,
) -> Result<LibraryItemDto, String> {
    state
        .facade()?
        .library_add_item(item)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn library_remove_item(
    state: State<'_, Arc<AppState>>,
    content_type: String,
    content_id: String,
) -> Result<(), String> {
    state
        .facade()?
        .library_remove_item(&content_type, &content_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn library_set_status(
    state: State<'_, Arc<AppState>>,
    content_type: String,
    content_id: String,
    status: String,
) -> Result<(), String> {
    state
        .facade()?
        .library_set_status(&content_type, &content_id, &status)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn library_toggle_watched(
    state: State<'_, Arc<AppState>>,
    req: ToggleWatchedReq,
) -> Result<(), String> {
    state
        .facade()?
        .library_toggle_watched(req)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn library_mark_previous_watched(
    state: State<'_, Arc<AppState>>,
    content_id: String,
    season: i32,
    episode: i32,
) -> Result<u32, String> {
    state
        .facade()?
        .library_mark_previous_watched(&content_id, season, episode)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn library_mark_season_watched(
    state: State<'_, Arc<AppState>>,
    content_id: String,
    season: i32,
    watched: bool,
) -> Result<u32, String> {
    state
        .facade()?
        .library_mark_season_watched(&content_id, season, watched)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn library_list_upsert(
    state: State<'_, Arc<AppState>>,
    list: CustomListDto,
) -> Result<Vec<CustomListDto>, String> {
    state
        .facade()?
        .library_list_upsert(list)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn library_list_delete(
    state: State<'_, Arc<AppState>>,
    list_id: String,
) -> Result<Vec<CustomListDto>, String> {
    state
        .facade()?
        .library_list_delete(&list_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn collections_list(state: State<'_, Arc<AppState>>) -> Result<Vec<CollectionModelDto>, String> {
    state.facade()?.collections_list().map_err(|e| e.to_string())
}

#[tauri::command]
fn collections_save(
    state: State<'_, Arc<AppState>>,
    collection: CollectionModelDto,
) -> Result<Vec<CollectionModelDto>, String> {
    state
        .facade()?
        .collections_save(collection)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn collections_delete(
    state: State<'_, Arc<AppState>>,
    collection_id: String,
) -> Result<Vec<CollectionModelDto>, String> {
    state
        .facade()?
        .collections_delete(&collection_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn collections_reorder(
    state: State<'_, Arc<AppState>>,
    ordered_ids: Vec<String>,
) -> Result<Vec<CollectionModelDto>, String> {
    state
        .facade()?
        .collections_reorder(ordered_ids)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn collections_export_json(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    state
        .facade()?
        .collections_export_json()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn collections_import_json(
    state: State<'_, Arc<AppState>>,
    raw_json: String,
) -> Result<CollectionImportResultDto, String> {
    state
        .facade()?
        .collections_import_json(&raw_json)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn collections_folder_load(
    state: State<'_, Arc<AppState>>,
    collection_id: String,
    folder_id: String,
    source_index: Option<usize>,
    skip: usize,
) -> Result<FolderDetailDto, String> {
    state
        .facade()?
        .collections_folder_load(&collection_id, &folder_id, source_index, skip)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn calendar_get(
    state: State<'_, Arc<AppState>>,
    mode: String,
    year: Option<i32>,
    month: Option<u32>,
) -> Result<CalendarStateDto, String> {
    state
        .facade()?
        .calendar_get(&mode, year, month)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn calendar_refresh(
    state: State<'_, Arc<AppState>>,
    mode: Option<String>,
    year: Option<i32>,
    month: Option<u32>,
) -> Result<CalendarStateDto, String> {
    state
        .facade()?
        .calendar_refresh(mode.as_deref(), year, month)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn shuffle_pick(
    state: State<'_, Arc<AppState>>,
    content_id: String,
    surface: String,
    include_watched: bool,
    current_video_id: Option<String>,
) -> Result<ShufflePickDto, String> {
    state
        .facade()?
        .shuffle_pick(&content_id, &surface, include_watched, current_video_id.as_deref())
        .await
        .map_err(|e| e.to_string())
}

// ---- Phase 4: Addons / Plugins / Streams / Debrid (24) ----

#[tauri::command]
fn addons_list(state: State<'_, Arc<AppState>>) -> Result<Vec<ManagedAddonDto>, String> {
    state.facade()?.addons_list().map_err(|e| e.to_string())
}

#[tauri::command]
async fn addons_add(
    state: State<'_, Arc<AppState>>,
    manifest_url: String,
) -> Result<AddAddonResultDto, String> {
    state
        .facade()?
        .addons_add(&manifest_url)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn addons_confirm_tracking(
    state: State<'_, Arc<AppState>>,
    manifest_url: String,
    granted: bool,
) -> Result<ManagedAddonDto, String> {
    state
        .facade()?
        .addons_confirm_tracking(&manifest_url, granted)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn addons_remove(
    state: State<'_, Arc<AppState>>,
    manifest_url: String,
) -> Result<Vec<ManagedAddonDto>, String> {
    state
        .facade()?
        .addons_remove(&manifest_url)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn addons_set_enabled(
    state: State<'_, Arc<AppState>>,
    manifest_url: String,
    enabled: bool,
) -> Result<Vec<ManagedAddonDto>, String> {
    state
        .facade()?
        .addons_set_enabled(&manifest_url, enabled)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn addons_reorder(
    state: State<'_, Arc<AppState>>,
    ordered_urls: Vec<String>,
) -> Result<Vec<ManagedAddonDto>, String> {
    state
        .facade()?
        .addons_reorder(ordered_urls)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn addons_refresh(
    state: State<'_, Arc<AppState>>,
    manifest_url: Option<String>,
) -> Result<Vec<ManagedAddonDto>, String> {
    state
        .facade()?
        .addons_refresh(manifest_url.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn plugins_list(state: State<'_, Arc<AppState>>) -> Result<PluginsStateDto, String> {
    state.facade()?.plugins_list().map_err(|e| e.to_string())
}

#[tauri::command]
async fn plugins_add_repo(
    state: State<'_, Arc<AppState>>,
    manifest_url: String,
) -> Result<PluginsStateDto, String> {
    state
        .facade()?
        .plugins_add_repo(&manifest_url)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn plugins_remove_repo(
    state: State<'_, Arc<AppState>>,
    manifest_url: String,
) -> Result<PluginsStateDto, String> {
    state
        .facade()?
        .plugins_remove_repo(&manifest_url)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn plugins_refresh(
    state: State<'_, Arc<AppState>>,
    manifest_url: Option<String>,
) -> Result<PluginsStateDto, String> {
    state
        .facade()?
        .plugins_refresh(manifest_url.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn plugins_set_scraper_enabled(
    state: State<'_, Arc<AppState>>,
    scraper_id: String,
    enabled: bool,
) -> Result<PluginsStateDto, String> {
    state
        .facade()?
        .plugins_set_scraper_enabled(&scraper_id, enabled)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn plugins_get_settings(
    state: State<'_, Arc<AppState>>,
    scraper_id: String,
) -> Result<PluginSettingsResponseDto, String> {
    state
        .facade()?
        .plugins_get_settings(&scraper_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn plugins_save_settings(
    state: State<'_, Arc<AppState>>,
    req: PluginSettingsSaveReq,
) -> Result<PluginSettingsResponseDto, String> {
    state
        .facade()?
        .plugins_save_settings(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn plugins_test_scraper(
    state: State<'_, Arc<AppState>>,
    scraper_id: String,
) -> Result<PluginTestResultDto, String> {
    state
        .facade()?
        .plugins_test_scraper(&scraper_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn streams_open(
    state: State<'_, Arc<AppState>>,
    req: StreamsOpenReq,
    on_update: Channel<StreamsUpdateEventDto>,
) -> Result<StreamsSessionDto, String> {
    state
        .facade()?
        .streams_open(req, move |ev| {
            let _ = on_update.send(ev);
        })
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn streams_cancel(state: State<'_, Arc<AppState>>, launch_id: i64) -> Result<(), String> {
    state
        .facade()?
        .streams_cancel(launch_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn streams_resolve_debrid(
    state: State<'_, Arc<AppState>>,
    req: DebridResolveReq,
) -> Result<DebridResolveDto, String> {
    state
        .facade()?
        .streams_resolve_debrid(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn debrid_status(state: State<'_, Arc<AppState>>) -> Result<Vec<DebridProviderStatusDto>, String> {
    state.facade()?.debrid_status().map_err(|e| e.to_string())
}

#[tauri::command]
fn debrid_set_key(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
    api_key: String,
) -> Result<DebridProviderStatusDto, String> {
    state
        .facade()?
        .debrid_set_key(&provider_id, &api_key)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn debrid_disconnect(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
) -> Result<DebridProviderStatusDto, String> {
    state
        .facade()?
        .debrid_disconnect(&provider_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn debrid_device_start(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
) -> Result<DebridDeviceAuthDto, String> {
    state
        .facade()?
        .debrid_device_start(&provider_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn debrid_device_poll(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
    device_code: String,
) -> Result<DebridDevicePollDto, String> {
    state
        .facade()?
        .debrid_device_poll(&provider_id, &device_code)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn debrid_cloud_library(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
    item_type: Option<String>,
    query: Option<String>,
) -> Result<Vec<CloudLibraryItemDto>, String> {
    state
        .facade()?
        .debrid_cloud_library(&provider_id, item_type.as_deref(), query.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn debrid_cloud_resolve_file(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
    item_id: String,
    file_id: String,
    item_type: Option<String>,
) -> Result<DebridResolveDto, String> {
    state
        .facade()?
        .debrid_cloud_resolve_file(&provider_id, &item_id, &file_id, item_type.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn play_sfx(state: State<'_, Arc<AppState>>, kind: String) -> Result<(), String> {
    state.facade()?.play_sfx(&kind).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_secret(
    state: State<'_, Arc<AppState>>,
    key: String,
    value: String,
) -> Result<SecretStatus, String> {
    state
        .facade()?
        .set_secret(&key, &value)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn has_secret(state: State<'_, Arc<AppState>>, key: String) -> Result<SecretStatus, String> {
    state.facade()?.has_secret(&key).map_err(|e| e.to_string())
}

#[tauri::command]
fn clear_secret(state: State<'_, Arc<AppState>>, key: String) -> Result<SecretStatus, String> {
    state
        .facade()?
        .clear_secret(&key)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn wipe_local_data(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    teardown_player(&app, &state);
    state
        .facade()?
        .wipe_local_data_async()
        .await
        .map_err(|e| e.to_string())?;
    *state
        .pending_bounds
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    sync_gamepad_poller(&app, &state, true);
    apply_chrome_for_theme(&window, &ThemeSettings::default());
    let _ = update_tray_and_window_icon(&app, AppIconOption::default());
    Ok(())
}

#[tauri::command]
fn get_splash_data(state: State<'_, Arc<AppState>>) -> Result<serde_json::Value, String> {
    state.facade()?.get_splash_data().map_err(|e| e.to_string())
}

#[tauri::command]
fn subscribe_gamepad(state: State<'_, Arc<AppState>>, on_event: Channel<GamepadEvent>) {
    *state
        .gamepad_channel
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(on_event);
}

#[tauri::command]
fn open_external_url(state: State<'_, Arc<AppState>>, url: String) -> Result<(), String> {
    state
        .facade()?
        .open_external_url(&url)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn copy_clipboard(state: State<'_, Arc<AppState>>, text: String) -> Result<(), String> {
    state
        .facade()?
        .copy_clipboard(&text)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn window_minimize(window: WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_toggle_maximize(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<bool, String> {
    if state.fullscreen.load(Ordering::SeqCst)
        || window.is_fullscreen().unwrap_or(false)
        || state
            .pip_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
    {
        return Ok(false);
    }
    let currently_max = window.is_maximized().map_err(|e| e.to_string())?;
    if currently_max {
        window.unmaximize().map_err(|e| e.to_string())?;
    } else {
        window.maximize().map_err(|e| e.to_string())?;
    }
    let next = window.is_maximized().unwrap_or(!currently_max);
    let prev = state.maximized.swap(next, Ordering::SeqCst);
    #[cfg(target_os = "windows")]
    if let Ok(hwnd) = window.hwnd() {
        nuvio_mpv::surface::windows::apply_window_corner_preference(hwnd.0 as isize, !next);
    }
    if prev != next {
        let _ = window.emit("window:maximized-changed", next);
    }
    Ok(next)
}

#[tauri::command]
fn window_is_maximized(window: WebviewWindow) -> Result<bool, String> {
    window.is_maximized().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_start_dragging(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if state.fullscreen.load(Ordering::SeqCst) || window.is_fullscreen().unwrap_or(false) {
        return Ok(());
    }
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_close_or_hide(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    flush_pending_bounds(&state);
    let close_to_tray = state
        .facade()
        .ok()
        .and_then(|f| f.get_shell_prefs().ok())
        .map(|p| p.close_to_tray)
        .unwrap_or(false);
    if close_to_tray
        && state.tray_available.load(Ordering::SeqCst)
        && !state.quitting.load(Ordering::SeqCst)
    {
        hide_main_window_to_tray(&window, &state)
    } else {
        state.quitting.store(true, Ordering::SeqCst);
        sync_windows_idle_playback_visibility(&app, &window, &state, false);
        teardown_player(&app, &state);
        window.close().map_err(|e| e.to_string())
    }
}

#[tauri::command]
fn window_toggle_fullscreen(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<bool, String> {
    toggle_fullscreen_inner(&window, &state)
}

#[tauri::command]
async fn pick_media_file(app: AppHandle) -> Option<String> {
    let owner_hwnd = main_window_hwnd(&app);
    run_file_dialog_async(move || pick_media_file_native(owner_hwnd)).await
}

fn validate_player_open_target(target: &str) -> Result<(), String> {
    if target.is_empty() {
        return Err("Provide a local file path or media URL.".to_owned());
    }
    if target.chars().any(|c| c.is_control()) {
        return Err("Media target contains invalid control characters.".to_owned());
    }
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let rest = target
            .split_once("://")
            .map(|(_, r)| r)
            .unwrap_or_default();
        if rest.is_empty() || rest.starts_with('/') {
            return Err("Provide a valid http:// or https:// media URL.".to_owned());
        }
        return Ok(());
    }
    if let Some(colon_idx) = target.find(':') {
        let prefix = &target[..colon_idx];
        let after_colon = &target[colon_idx + 1..];
        let has_sep_before_colon = prefix.contains('/') || prefix.contains('\\');
        if !has_sep_before_colon && (prefix.len() >= 2 || after_colon.starts_with("//")) {
            let mut chars = prefix.chars();
            let is_scheme = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
                && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
            if is_scheme {
                if prefix.eq_ignore_ascii_case("magnet") {
                    return Err(
                        "Magnet links cannot be opened directly in the player. Use the P2P stream launcher."
                            .to_owned(),
                    );
                }
                return Err(format!("Unsupported media URI scheme: {prefix}:"));
            }
        }
    }
    Ok(())
}

fn format_player_http_headers(
    target: &str,
    headers: Option<std::collections::BTreeMap<String, String>>,
) -> Vec<String> {
    let lower = target.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Vec::new();
    }
    if nuvio_core::is_loopback_url(target) {
        return Vec::new();
    }
    let Some(map) = headers else {
        return Vec::new();
    };
    map.into_iter()
        .filter_map(|(k, v)| {
            let key = k.trim();
            let val = v.trim();
            if key.is_empty()
                || val.is_empty()
                || key.contains(':')
                || key.chars().any(char::is_whitespace)
                || key.chars().any(char::is_control)
                || val.chars().any(char::is_control)
            {
                return None;
            }
            Some(format!("{key}: {val}"))
        })
        .collect()
}

fn notify_party_local_playback(
    state: &Arc<AppState>,
    paused: bool,
    pos_ms: i64,
    rate: Option<f32>,
    is_seek: bool,
) {
    let Ok(facade) = state.facade() else {
        return;
    };
    if !facade.party_is_active() {
        return;
    }
    let seq = state.party_seek_debounce_seq.fetch_add(1, Ordering::AcqRel) + 1;
    if is_seek {
        *state
            .party_pending_seek
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((seq, pos_ms));
        let pending_seek = Arc::clone(&state.party_pending_seek);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let target = {
                let mut slot = pending_seek.lock().unwrap_or_else(|e| e.into_inner());
                match *slot {
                    Some((s, target_pos)) if s == seq => {
                        *slot = None;
                        target_pos
                    }
                    _ => return,
                }
            };
            if !facade.party_is_active() {
                return;
            }
            facade
                .party_on_local_playback_action(paused, target, rate)
                .await;
        });
    } else {
        let pending_pos = state
            .party_pending_seek
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .map(|(_, p)| p);
        let effective_pos_ms = pending_pos.unwrap_or(pos_ms);
        tauri::async_runtime::spawn(async move {
            facade
                .party_on_local_playback_action(paused, effective_pos_ms, rate)
                .await;
        });
    }
}

#[tauri::command]
async fn player_open(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    path: String,
    title: Option<String>,
    p2p_stream_id: Option<String>,
    rtx_vsr: Option<bool>,
    rtx_hdr: Option<bool>,
    has_clear_key: Option<bool>,
    headers: Option<std::collections::BTreeMap<String, String>>,
    meta_id: Option<String>,
    meta_type: Option<String>,
    video_id: Option<String>,
    season: Option<i32>,
    episode: Option<i32>,
    filename: Option<String>,
    video_size_bytes: Option<i64>,
    is_server_target: Option<bool>,
    on_telemetry: Channel<TelemetrySnapshot>,
) -> Result<TelemetrySnapshot, String> {
    let trimmed = path.trim().to_owned();
    let party_media_info = PartyPlayerMediaInfo {
        url: trimmed.clone(),
        headers: headers.clone().unwrap_or_default(),
        is_server_target: is_server_target.unwrap_or(false),
        title: title.clone(),
        meta_id,
        meta_type,
        video_id,
        season,
        episode,
        filename,
        video_size: video_size_bytes,
    };
    let requested_p2p = p2p_stream_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if let Err(err) = validate_player_open_target(&trimmed) {
        if let (Ok(facade), Some(sid)) = (state.facade(), requested_p2p.as_deref()) {
            let _ = facade.p2p_close_stream(Some(sid)).await;
        }
        return Err(err);
    }
    if let Ok(facade) = state.facade() {
        if let Some(prev_id) = facade.active_p2p_stream_id() {
            if requested_p2p.as_deref() != Some(prev_id.as_str()) {
                if let Some((_, task)) = state
                    .p2p_stats_task
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    task.abort();
                }
                let _ = facade.p2p_close_stream(Some(&prev_id)).await;
            }
        }
        facade.set_current_stream_clear_key(has_clear_key.unwrap_or(false));
    }
    let state_arc = Arc::clone(state.inner());
    // Run blocking libmpv init / Condvar wait off the main UI thread so `with_webview` and Win32 messages never deadlock.
    let (my_gen, result) = tauri::async_runtime::spawn_blocking(move || {
        player_open_blocking(
            app,
            window,
            state_arc,
            trimmed,
            title,
            rtx_vsr,
            rtx_hdr,
            headers,
            on_telemetry,
        )
    })
    .await
    .map_err(|e| format!("player_open task failed: {e}"))?;

    if result.is_err() {
        if let Ok(facade) = state.facade() {
            if let Some(sid) = requested_p2p.as_deref() {
                let _ = facade.p2p_close_stream(Some(sid)).await;
            }
            if my_gen > 0 {
                facade.party_on_player_closed(my_gen).await;
            }
        }
    } else if let Ok(facade) = state.facade() {
        facade
            .party_on_player_media_opened(my_gen, party_media_info)
            .await;
    }
    result
}

fn player_open_blocking(
    app: AppHandle,
    window: WebviewWindow,
    state: Arc<AppState>,
    trimmed: String,
    title: Option<String>,
    rtx_vsr: Option<bool>,
    rtx_hdr: Option<bool>,
    headers: Option<std::collections::BTreeMap<String, String>>,
    on_telemetry: Channel<TelemetrySnapshot>,
) -> (u64, Result<TelemetrySnapshot, String>) {
    if state.window_destroyed.load(Ordering::SeqCst) {
        return (0, Err("Window is closing.".to_owned()));
    }

    let my_gen = state.player_gen.fetch_add(1, Ordering::SeqCst) + 1;
    state.overlay_idle_requested.store(false, Ordering::Release);
    if let Ok(mut w) = state.overlay_idle_skip_windows.lock() {
        *w = None;
    }
    sync_windows_idle_playback_visibility(&app, &window, &state, false);
    teardown_player_preserve_gen(&app, &state, false);
    let restore_memory_level_on_err = || {
        if state.player_gen.load(Ordering::SeqCst) == my_gen {
            set_windows_webview2_transparent(&window, &state, false, Some(my_gen));
            sync_windows_webview2_memory_level(&window, &state);
        }
    };
    if let Err(e) = ensure_surface_captured(&window, &state) {
        restore_memory_level_on_err();
        return (my_gen, Err(e));
    }

    let (wid, created_child_hwnd) = match resolve_player_wid(&app, &window, &state) {
        Ok(pair) => pair,
        Err(e) => {
            restore_memory_level_on_err();
            return (my_gen, Err(e));
        }
    };
    let playback_cfg = state
        .facade()
        .ok()
        .map(|f| f.playback_settings())
        .unwrap_or_default();
    let demuxer_override = state
        .facade()
        .ok()
        .and_then(|f| f.explicit_network_buffer_mode())
        .map(NetworkBufferMode::demuxer_budget);
    let renderer_backend = state
        .facade()
        .ok()
        .map(|f| f.system_settings().renderer_backend);
    let gpu_shader_cache_dir = state.facade().ok().map(|f| {
        let dir = f.storage().paths().cache_dir.join("mpv-shaders");
        let _ = std::fs::create_dir_all(&dir);
        dir.to_string_lossy().into_owned()
    });
    let cfg = MpvPlayerConfig {
        wid,
        options: MpvOptionsConfig {
            demuxer_override,
            is_local_media: is_local_media_target(&trimmed),
            gpu_shader_cache_dir,
            sub_codepage: std::env::var("NUVIO_SUB_CODEPAGE").ok(),
            ..Default::default()
        },
        hw_decode: Some(playback_cfg.hw_decode),
        renderer_backend,
        rtx_vsr: rtx_vsr.unwrap_or(playback_cfg.rtx_vsr_enabled),
        rtx_hdr: rtx_hdr.unwrap_or(playback_cfg.rtx_hdr_enabled),
        headers: format_player_http_headers(&trimmed, headers),
        ..Default::default()
    };

    let cleanup_owned_child = |owned: Option<isize>| {
        if let Some(hwnd) = owned {
            let mut slot = state
                .child_video_hwnd
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let owned_still_current = *slot == Some(hwnd);
            if owned_still_current {
                *slot = None;
            }
            drop(slot);
            if owned_still_current {
                destroy_specific_child_hwnd_on_main(&app, hwnd);
            }
        }
    };

    set_windows_webview2_transparent(&window, &state, true, Some(my_gen));
    let party_facade = state.facade().ok();
    let party_last_ms = Arc::clone(&state.party_last_telemetry_ms);
    let party_inflight = Arc::clone(&state.party_telemetry_inflight);
    let party_started_at = state.started_at;
    let bench_state = Arc::clone(&state);
    let handle = match MpvHandle::create(
        cfg,
        Arc::new(move |snap| {
            struct ResetOnDrop(Arc<AtomicBool>);
            impl Drop for ResetOnDrop {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            if let Some(ref facade) = party_facade {
                if facade.party_is_active() {
                    let now_ms = party_started_at.elapsed().as_millis() as u64;
                    let prev_ms = party_last_ms.load(Ordering::Acquire);
                    if now_ms.saturating_sub(prev_ms) >= 250
                        && party_inflight
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                    {
                        if party_last_ms
                            .compare_exchange(prev_ms, now_ms, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                        {
                            let guard = ResetOnDrop(Arc::clone(&party_inflight));
                            let f = Arc::clone(facade);
                            let s = snap.clone();
                            tauri::async_runtime::spawn(async move {
                                let _guard = guard;
                                f.party_on_player_telemetry(my_gen, s).await;
                            });
                        } else {
                            party_inflight.store(false, Ordering::Release);
                        }
                    }
                }
            }
            write_bench_telemetry(&bench_state, Some(&snap), false);
            let _ = on_telemetry.send(snap);
        }),
    ) {
        Ok(h) => h,
        Err(e) => {
            cleanup_owned_child(created_child_hwnd);
            restore_memory_level_on_err();
            return (my_gen, Err(e.to_string()));
        }
    };

    if state.player_gen.load(Ordering::SeqCst) != my_gen
        || state.window_destroyed.load(Ordering::SeqCst)
    {
        drop(handle);
        cleanup_owned_child(created_child_hwnd);
        restore_memory_level_on_err();
        return (my_gen, Err("Player open superseded or cancelled.".to_owned()));
    }

    if let Err(e) = handle.load_file(&trimmed) {
        drop(handle);
        cleanup_owned_child(created_child_hwnd);
        restore_memory_level_on_err();
        return (my_gen, Err(e.to_string()));
    }

    let initial = handle.snapshot();
    let (installed, stale_handle) = {
        let mut slot = state.player.lock().unwrap_or_else(|e| e.into_inner());
        if state.player_gen.load(Ordering::SeqCst) != my_gen
            || state.window_destroyed.load(Ordering::SeqCst)
        {
            (false, Some(handle))
        } else {
            let prev = slot.replace(handle);
            (true, prev)
        }
    };
    // Always drop MpvHandle outside `state.player` lock to avoid lock-order deadlocks.
    drop(stale_handle);
    if !installed {
        cleanup_owned_child(created_child_hwnd);
        restore_memory_level_on_err();
        return (my_gen, Err("Player open cancelled during startup.".to_owned()));
    }
    sync_windows_webview2_memory_level(&window, &state);
    let replay_idle = {
        let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
        if state.overlay_idle_requested.load(Ordering::Acquire) {
            let saved_windows = state
                .overlay_idle_skip_windows
                .lock()
                .ok()
                .and_then(|mut g| g.take());
            if let Some(player) = guard.as_ref() {
                player.set_overlay_idle(true, saved_windows);
            }
            true
        } else {
            false
        }
    };
    if replay_idle && state.overlay_idle_requested.load(Ordering::Acquire) {
        sync_windows_idle_playback_visibility(&app, &window, &state, true);
    }
    if let Ok(facade) = state.facade() {
        facade.trim_caches_for_playback();
        let lower = trimmed.to_ascii_lowercase();
        let is_url = lower.starts_with("http://") || lower.starts_with("https://");
        let fallback_title = if is_url {
            "nuvioAir"
        } else {
            std::path::Path::new(&trimmed)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("nuvioAir")
        };
        let display_title = title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_title);
        facade.os_on_playback_state(true, Some(display_title), 0, None);
    }
    (my_gen, Ok(initial))
}

#[tauri::command]
fn player_set_overlay_idle(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    idle: bool,
    skip_windows: Option<Vec<(f64, f64)>>,
) {
    let effective_idle = idle && !state.facade().ok().is_some_and(|f| f.party_is_active());
    state
        .overlay_idle_requested
        .store(effective_idle, Ordering::Release);
    if let Ok(mut saved) = state.overlay_idle_skip_windows.lock() {
        *saved = if effective_idle {
            skip_windows.clone()
        } else {
            None
        };
    }
    if let Some(player) = state
        .player
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        player.set_overlay_idle(effective_idle, if effective_idle { skip_windows } else { None });
    }
    sync_windows_idle_playback_visibility(&app, &window, &state, effective_idle);
}

#[tauri::command]
fn player_command(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    command: PlayerCommand,
) -> Result<(), String> {
    if matches!(command, PlayerCommand::Stop) {
        teardown_player(&app, &state);
        return Ok(());
    }
    let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
    let Some(player) = guard.as_ref() else {
        return Err("No active player session.".to_owned());
    };
    let mut toggled_paused: Option<bool> = None;
    let res = match command {
        PlayerCommand::Play => player.set_paused(false),
        PlayerCommand::Pause => player.set_paused(true),
        PlayerCommand::TogglePause => match player.toggle_pause() {
            Ok(next) => {
                toggled_paused = Some(next);
                Ok(())
            }
            Err(e) => Err(e),
        },
        PlayerCommand::SeekAbs { position } => player.seek_to(position),
        PlayerCommand::SeekRel { delta } => player.seek_by(delta),
        PlayerCommand::SetVolume { volume } => player.set_volume(volume),
        PlayerCommand::SetSpeed { speed } => player.set_speed(speed),
        PlayerCommand::SetRtxVsr { enabled } => player.set_rtx_vsr(enabled),
        PlayerCommand::SetRtxHdr { enabled } => player.set_rtx_hdr(enabled),
        PlayerCommand::Stop => Ok(()),
    };
    if res.is_ok() {
        let snap = player.snapshot();
        drop(guard);
        let pos_ms = (snap.time_pos.max(0.0) * 1000.0).round() as i64;
        let effective_paused = commanded_effective_paused(&command, toggled_paused, snap.paused);
        if let Ok(facade) = state.facade() {
            let dur_ms = (snap.duration > 0.0).then(|| (snap.duration * 1000.0).round() as u64);
            facade.os_on_playback_state(!effective_paused, None, pos_ms.max(0) as u64, dur_ms);
        }
        let target = match command {
            PlayerCommand::Play => Some((false, pos_ms, None, false)),
            PlayerCommand::Pause => Some((true, pos_ms, None, false)),
            PlayerCommand::TogglePause => Some((effective_paused, pos_ms, None, false)),
            PlayerCommand::SeekAbs { position } => {
                Some((snap.paused, (position.max(0.0) * 1000.0).round() as i64, None, true))
            }
            PlayerCommand::SeekRel { delta } => {
                Some((snap.paused, ((snap.time_pos + delta).max(0.0) * 1000.0).round() as i64, None, true))
            }
            PlayerCommand::SetSpeed { speed } => Some((snap.paused, pos_ms, Some(speed as f32), false)),
            PlayerCommand::SetVolume { .. }
            | PlayerCommand::SetRtxVsr { .. }
            | PlayerCommand::SetRtxHdr { .. }
            | PlayerCommand::Stop => None,
        };
        if let Some((paused, target_pos_ms, rate, is_seek)) = target {
            notify_party_local_playback(&state, paused, target_pos_ms, rate, is_seek);
        }
    }
    res.map_err(|e| e.to_string())
}

fn commanded_effective_paused(
    command: &PlayerCommand,
    toggled_paused: Option<bool>,
    snapshot_paused: bool,
) -> bool {
    match command {
        PlayerCommand::Play => false,
        PlayerCommand::Pause => true,
        PlayerCommand::TogglePause => toggled_paused.unwrap_or(snapshot_paused),
        _ => snapshot_paused,
    }
}

// ---- Phase 5: Player 3-lane dispatch, PiP, External Players, Trailers, Skip & Subtitles (23) ----

fn current_window_bounds_and_work_area(window: &WebviewWindow) -> (PipBounds, WorkArea) {
    let pos = window.outer_position().unwrap_or(PhysicalPosition::new(80, 80));
    let size = window.inner_size().unwrap_or(PhysicalSize::new(1280, 820));
    let bounds = PipBounds {
        x: pos.x,
        y: pos.y,
        width: size.width as i32,
        height: size.height as i32,
    };
    let work_area = window
        .current_monitor()
        .ok()
        .flatten()
        .map(|m| {
            let area = m.work_area();
            WorkArea {
                x: area.position.x,
                y: area.position.y,
                width: area.size.width as i32,
                height: area.size.height as i32,
            }
        })
        .unwrap_or(WorkArea {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        });
    (bounds, work_area)
}

fn apply_pip_window_geometry(
    window: &WebviewWindow,
    bounds: PipBounds,
    active: bool,
    emit_change: bool,
) {
    let _ = window.set_always_on_top(active);
    #[cfg(not(target_os = "windows"))]
    let _ = window.set_decorations(!active);
    #[cfg(target_os = "windows")]
    {
        if !active {
            let _ = window.set_shadow(true);
        }
        if let Ok(hwnd) = window.hwnd() {
            nuvio_mpv::pip::set_pip_topmost(hwnd.0 as isize, active);
            if active {
                nuvio_mpv::pip::apply_pip_rounded_corners(hwnd.0 as isize);
            } else {
                let is_max = window.is_maximized().unwrap_or(false);
                nuvio_mpv::surface::windows::apply_window_corner_preference(
                    hwnd.0 as isize,
                    !is_max,
                );
            }
        }
    }
    let _ = window.set_position(PhysicalPosition::new(bounds.x, bounds.y));
    let _ = window.set_size(PhysicalSize::new(
        bounds.width.max(1) as u32,
        bounds.height.max(1) as u32,
    ));
    if emit_change {
        let _ = window.emit("window:pip-changed", active);
    }
}

fn sync_pip_aspect_from_player(state: &AppState) {
    if let Some(aspect) = state
        .player
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|p| p.aspect_lock().load())
    {
        state
            .pip_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update_video_aspect(aspect);
    }
}

fn set_fullscreen_locked(
    window: &WebviewWindow,
    state: &AppState,
    restore_maximized: &mut bool,
    target: bool,
    allow_restore_maximized: bool,
) -> Result<bool, String> {
    let cur = window
        .is_fullscreen()
        .unwrap_or_else(|_| state.fullscreen.load(Ordering::SeqCst));
    if cur == target {
        if !target {
            *restore_maximized = false;
            let was_stale = state.fullscreen.swap(false, Ordering::SeqCst);
            if was_stale {
                let is_max = window.is_maximized().unwrap_or(false);
                #[cfg(target_os = "windows")]
                if let Ok(hwnd) = window.hwnd() {
                    nuvio_mpv::surface::windows::apply_window_corner_preference(
                        hwnd.0 as isize,
                        !is_max,
                    );
                }
                let _ = window.emit("window:fullscreen-changed", false);
                let prev = state.maximized.swap(is_max, Ordering::SeqCst);
                if prev != is_max {
                    let _ = window.emit("window:maximized-changed", is_max);
                }
            }
        } else {
            state.fullscreen.store(true, Ordering::SeqCst);
        }
        return Ok(target);
    }
    let mut unmaximized_for_fs = false;
    if target {
        // Mark fullscreen before unminimizing/unmaximizing/`set_fullscreen(true)` so transition
        // `WindowEvent::Resized` events never clobber corners, maximized state, or saved bounds.
        state.fullscreen.store(true, Ordering::SeqCst);
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        let was_max = window.is_maximized().unwrap_or(false);
        *restore_maximized = was_max;
        if was_max {
            let _ = window.unmaximize();
            unmaximized_for_fs = true;
        }
    }
    if let Err(err) = window.set_fullscreen(target) {
        if target {
            *restore_maximized = false;
            if unmaximized_for_fs {
                let _ = window.maximize();
            }
            state.fullscreen.store(cur, Ordering::SeqCst);
        }
        return Err(err.to_string());
    }
    if !target {
        let should_restore_max = std::mem::replace(restore_maximized, false);
        if allow_restore_maximized && should_restore_max {
            let _ = window.maximize();
        }
    }
    // `is_maximized()` round-trips through the main event loop behind `SetFullscreen`
    // (and optional `Maximize`), ensuring `tao` has applied styles/placement before
    // reading state or updating DWM corner preference.
    let is_max = window.is_maximized().unwrap_or(false);
    if !target {
        state.fullscreen.store(false, Ordering::SeqCst);
    }
    #[cfg(target_os = "windows")]
    if let Ok(hwnd) = window.hwnd() {
        nuvio_mpv::surface::windows::apply_window_corner_preference(
            hwnd.0 as isize,
            !target && !is_max,
        );
    }
    let _ = window.emit("window:fullscreen-changed", target);
    if !target {
        let prev = state.maximized.swap(is_max, Ordering::SeqCst);
        if prev != is_max {
            let _ = window.emit("window:maximized-changed", is_max);
        }
    }
    Ok(target)
}

fn set_fullscreen_inner(
    window: &WebviewWindow,
    state: &AppState,
    target: bool,
    allow_restore_maximized: bool,
) -> Result<bool, String> {
    let mut restore_maximized = state
        .fullscreen_restore_maximized
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    set_fullscreen_locked(
        window,
        state,
        &mut restore_maximized,
        target,
        allow_restore_maximized,
    )
}

fn toggle_fullscreen_inner(window: &WebviewWindow, state: &AppState) -> Result<bool, String> {
    let mut restore_maximized = state
        .fullscreen_restore_maximized
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cur = window
        .is_fullscreen()
        .unwrap_or_else(|_| state.fullscreen.load(Ordering::SeqCst));
    set_fullscreen_locked(window, state, &mut restore_maximized, !cur, true)
}

fn toggle_pip_inner(window: &WebviewWindow, state: &AppState) -> Result<PipStateDto, String> {
    let _pip_tx = state
        .pip_transition_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    sync_pip_aspect_from_player(state);
    let already_active = state
        .pip_state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active;
    if !already_active
        && (state.fullscreen.load(Ordering::SeqCst) || window.is_fullscreen().unwrap_or(false))
    {
        let _ = set_fullscreen_inner(window, state, false, false);
    }
    #[cfg(target_os = "windows")]
    if !already_active && window.is_maximized().unwrap_or(false) {
        let _ = window.unmaximize();
        let prev_max = state.maximized.swap(false, Ordering::SeqCst);
        if prev_max {
            let _ = window.emit("window:maximized-changed", false);
        }
    }
    let (main_bounds, work_area) = current_window_bounds_and_work_area(window);
    let (dto, next_bounds, active) = {
        let mut pip = state.pip_state.lock().unwrap_or_else(|e| e.into_inner());
        if pip.active {
            let restore = pip.exit();
            (PipStateDto::from(&*pip), restore, false)
        } else {
            let entered = pip.enter(main_bounds, work_area);
            (PipStateDto::from(&*pip), entered, pip.active)
        }
    };
    if let Some(bounds) = next_bounds {
        let changed = state.pip_active.swap(active, Ordering::SeqCst) != active;
        apply_pip_window_geometry(window, bounds, active, changed);
    }
    Ok(dto)
}

fn set_pip_locked_inner(state: &AppState, locked: bool) -> PipStateDto {
    let mut pip = state.pip_state.lock().unwrap_or_else(|e| e.into_inner());
    pip.set_locked(locked);
    PipStateDto::from(&*pip)
}

fn resize_pip_inner(
    window: &WebviewWindow,
    state: &AppState,
    edge_raw: &str,
    delta_x: i32,
    delta_y: i32,
) -> Result<PipStateDto, String> {
    let edge = parse_pip_resize_edge(edge_raw).map_err(|e| e.to_string())?;
    let _pip_tx = state
        .pip_transition_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    sync_pip_aspect_from_player(state);
    let (_, work_area) = current_window_bounds_and_work_area(window);
    let (dto, updated) = {
        let mut pip = state.pip_state.lock().unwrap_or_else(|e| e.into_inner());
        let cur = pip.bounds;
        let candidate = match edge {
            nuvio_app::PipResizeEdge::Left => PipBounds {
                x: cur.x.saturating_add(delta_x),
                y: cur.y,
                width: cur.width.saturating_sub(delta_x),
                height: cur.height,
            },
            nuvio_app::PipResizeEdge::Right => PipBounds {
                x: cur.x,
                y: cur.y,
                width: cur.width.saturating_add(delta_x),
                height: cur.height,
            },
            nuvio_app::PipResizeEdge::Top => PipBounds {
                x: cur.x,
                y: cur.y.saturating_add(delta_y),
                width: cur.width,
                height: cur.height.saturating_sub(delta_y),
            },
            nuvio_app::PipResizeEdge::Bottom => PipBounds {
                x: cur.x,
                y: cur.y,
                width: cur.width,
                height: cur.height.saturating_add(delta_y),
            },
            nuvio_app::PipResizeEdge::TopLeft => PipBounds {
                x: cur.x.saturating_add(delta_x),
                y: cur.y.saturating_add(delta_y),
                width: cur.width.saturating_sub(delta_x),
                height: cur.height.saturating_sub(delta_y),
            },
            nuvio_app::PipResizeEdge::TopRight => PipBounds {
                x: cur.x,
                y: cur.y.saturating_add(delta_y),
                width: cur.width.saturating_add(delta_x),
                height: cur.height.saturating_sub(delta_y),
            },
            nuvio_app::PipResizeEdge::BottomLeft => PipBounds {
                x: cur.x.saturating_add(delta_x),
                y: cur.y,
                width: cur.width.saturating_sub(delta_x),
                height: cur.height.saturating_add(delta_y),
            },
            nuvio_app::PipResizeEdge::BottomRight => PipBounds {
                x: cur.x,
                y: cur.y,
                width: cur.width.saturating_add(delta_x),
                height: cur.height.saturating_add(delta_y),
            },
        };
        let next = pip.resize(edge, candidate, work_area);
        (PipStateDto::from(&*pip), next)
    };
    if let Some(bounds) = updated {
        apply_pip_window_geometry(window, bounds, true, false);
    }
    Ok(dto)
}

#[tauri::command]
fn player_action(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    action: PlayerAction,
) -> Result<DispatchOutcomeDto, String> {
    if let Err(reason) = action.validate() {
        return Ok(DispatchOutcomeDto::Rejected(reason.to_owned()));
    }
    match action.lane() {
        ActionLane::MpvCore => {
            if let Ok(facade) = state.facade() {
                let _ = facade.apply_subtitle_style_action(&action);
            }
            let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
            let Some(player) = guard.as_ref() else {
                return Ok(DispatchOutcomeDto::Rejected("no active player".to_owned()));
            };
            let snap_before = player.snapshot();
            let party_target = match &action {
                PlayerAction::SetPlaybackState { playing }
                | PlayerAction::SetPlaybackStateQuiet { playing } => Some((
                    !*playing,
                    (snap_before.time_pos.max(0.0) * 1000.0).round() as i64,
                    None,
                    false,
                )),
                PlayerAction::KeyboardToggle => Some((
                    !snap_before.paused,
                    (snap_before.time_pos.max(0.0) * 1000.0).round() as i64,
                    None,
                    false,
                )),
                PlayerAction::SeekBack | PlayerAction::KeyboardSeekBack => Some((
                    snap_before.paused,
                    ((snap_before.time_pos - 10.0).max(0.0) * 1000.0).round() as i64,
                    None,
                    true,
                )),
                PlayerAction::SeekForward | PlayerAction::KeyboardSeekForward => Some((
                    snap_before.paused,
                    ((snap_before.time_pos + 10.0).max(0.0) * 1000.0).round() as i64,
                    None,
                    true,
                )),
                PlayerAction::SeekRelative { delta_secs } => Some((
                    snap_before.paused,
                    ((snap_before.time_pos + *delta_secs).max(0.0) * 1000.0).round() as i64,
                    None,
                    true,
                )),
                PlayerAction::ScrubFinish { position_ms } => Some((
                    snap_before.paused,
                    position_ms.max(0.0).round() as i64,
                    None,
                    true,
                )),
                PlayerAction::SetPlaybackSpeed { speed } => Some((
                    snap_before.paused,
                    (snap_before.time_pos.max(0.0) * 1000.0).round() as i64,
                    Some(*speed as f32),
                    false,
                )),
                _ => None,
            };
            let outcome = DispatchOutcomeDto::from(player.dispatch_action(action));
            drop(guard);
            if matches!(
                outcome,
                DispatchOutcomeDto::QueuedMpv | DispatchOutcomeDto::CoalescedMpv
            ) {
                if let Some((paused, pos_ms, rate, is_seek)) = party_target {
                    notify_party_local_playback(&state, paused, pos_ms, rate, is_seek);
                }
            }
            Ok(outcome)
        }
        ActionLane::SurfacePip => {
            match &action {
                PlayerAction::ToggleFullscreen { .. } => {
                    let _ = toggle_fullscreen_inner(&window, &state);
                }
                PlayerAction::PictureInPicture => {
                    let _ = toggle_pip_inner(&window, &state);
                }
                PlayerAction::SetPipLocked { locked } => {
                    let _ = set_pip_locked_inner(&state, *locked);
                }
                PlayerAction::DragWindow => {
                    let locked = state
                        .pip_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .locked;
                    if !locked {
                        let _ = window.start_dragging();
                    }
                }
                PlayerAction::ResizeWindow { hit_test } => {
                    let edge_name = match *hit_test {
                        10 => Some("left"),
                        11 => Some("right"),
                        12 => Some("top"),
                        13 => Some("top_left"),
                        14 => Some("top_right"),
                        15 => Some("bottom"),
                        16 => Some("bottom_left"),
                        17 => Some("bottom_right"),
                        _ => None,
                    };
                    if let Some(name) = edge_name {
                        let _ = window.emit("player:chrome", serde_json::json!({ "resize_edge": name }));
                    }
                }
                PlayerAction::KeepChromeVisible
                | PlayerAction::HideChrome
                | PlayerAction::ToggleChrome => {
                    let _ = window.emit("player:chrome", &action);
                }
                _ => {}
            }
            Ok(DispatchOutcomeDto::ForwardSurfacePip)
        }
        ActionLane::AppHost => {
            if let Ok(facade) = state.facade() {
                if let Ok(Some(reset_style)) = facade.apply_subtitle_style_action(&action) {
                    if let Some(player) = state
                        .player
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                    {
                        let _ = player.dispatch_action(PlayerAction::SetSubtitleStyle {
                            style: reset_style,
                        });
                    }
                }
            }
            let _ = window.emit("player:host-action", &action);
            Ok(DispatchOutcomeDto::ForwardAppHost)
        }
    }
}

#[tauri::command]
fn player_get_stream_info(state: State<'_, Arc<AppState>>) -> Result<PlayerStreamInfo, String> {
    let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
    let Some(player) = guard.as_ref() else {
        return Ok(PlayerStreamInfo::default());
    };
    Ok(player.stream_info())
}

#[tauri::command]
fn player_toggle_pip(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<PipStateDto, String> {
    toggle_pip_inner(&window, &state)
}

#[tauri::command]
fn player_set_pip_locked(
    state: State<'_, Arc<AppState>>,
    locked: bool,
) -> Result<PipStateDto, String> {
    Ok(set_pip_locked_inner(&state, locked))
}

#[tauri::command]
fn player_drag_pip_start(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let (active, locked) = {
        let pip = state.pip_state.lock().unwrap_or_else(|e| e.into_inner());
        (pip.active, pip.locked)
    };
    if !active || locked {
        return Ok(());
    }
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
fn player_resize_pip(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    edge: String,
    delta_x: i32,
    delta_y: i32,
) -> Result<PipStateDto, String> {
    resize_pip_inner(&window, &state, &edge, delta_x, delta_y)
}

#[tauri::command]
fn external_players_list(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<ExternalPlayerInfoDto>, String> {
    Ok(state.facade()?.external_players_list())
}

#[tauri::command]
fn external_players_set_custom(
    state: State<'_, Arc<AppState>>,
    path: Option<String>,
) -> Result<Vec<ExternalPlayerInfoDto>, String> {
    state
        .facade()?
        .external_players_set_custom(path)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn external_players_launch(
    state: State<'_, Arc<AppState>>,
    input: ExternalPlayerLaunchInput,
) -> Result<ExternalLaunchPlanDto, String> {
    let facade = state.facade()?;
    let (player, plan) = facade
        .external_player_build_launch_plan(&input)
        .map_err(|e| e.to_string())?;
    let dto = ExternalLaunchPlanDto::from(&plan);
    std::process::Command::new(&plan.executable)
        .args(&plan.args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to launch external player: {e}"))?;

    if player.supports_ipc {
        let profile_index = facade.active_profile_index();
        let content_id = input.content_id.clone();
        let content_type = input.content_type.clone().unwrap_or_default();
        let season = input.season;
        let episode = input.episode;
        let save_progress = move |facade_ref: &AppFacade, upd: nuvio_mpv::ExternalPlaybackUpdate| {
            if upd.should_save_progress {
                if let Some(cid) = content_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    let _ = facade_ref.record_watch_progress(
                        profile_index,
                        cid,
                        &content_type,
                        season,
                        episode,
                        upd.position_ms,
                        upd.duration_ms,
                        upd.timestamp_ms,
                    );
                }
            }
        };

        if let Some(endpoint) = plan.ipc_endpoint.clone() {
            let commands = plan.ipc_bootstrap_commands.clone();
            let facade_bg = Arc::clone(&facade);
            tauri::async_runtime::spawn(async move {
                let res = tauri::async_runtime::spawn_blocking(move || {
                    monitor_mpv_ipc(&endpoint, &commands, None, |upd| {
                        save_progress(&facade_bg, upd);
                    })
                })
                .await;
                if let Ok(Err(err)) = res {
                    tracing::debug!(%err, "mpv external IPC monitor ended");
                }
            });
        } else if let (Some(addr), Some(password)) =
            (plan.vlc_telnet_addr.clone(), plan.vlc_telnet_password.clone())
        {
            let facade_bg = Arc::clone(&facade);
            tauri::async_runtime::spawn(async move {
                let res = tauri::async_runtime::spawn_blocking(move || {
                    monitor_vlc_telnet(&addr, &password, None, VLC_DEFAULT_POLL_INTERVAL, |upd| {
                        save_progress(&facade_bg, upd);
                    })
                })
                .await;
                if let Ok(Err(err)) = res {
                    tracing::debug!(%err, "VLC telnet monitor ended");
                }
            });
        }
    }
    Ok(dto)
}

#[tauri::command]
async fn external_player_pick_custom(app: AppHandle) -> Result<Option<String>, String> {
    let owner_hwnd = main_window_hwnd(&app);
    Ok(run_file_dialog_async(move || pick_executable_native(owner_hwnd)).await)
}

#[tauri::command]
async fn trailer_resolve(
    state: State<'_, Arc<AppState>>,
    url_or_key: String,
    is_hover: bool,
) -> Result<TrailerStartResultDto, String> {
    Ok(state.facade()?.trailer_resolve(&url_or_key, is_hover).await)
}

#[derive(serde::Serialize)]
struct TrailerOpenResponse {
    #[serde(flatten)]
    result: TrailerStartResultDto,
    session_gen: u64,
}

#[tauri::command]
async fn trailer_open_embedded(
    state: State<'_, Arc<AppState>>,
    url_or_key: String,
    muted: bool,
    on_frame: Channel<Vec<u8>>,
) -> Result<TrailerOpenResponse, String> {
    let session_gen = state.trailer_session_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let facade = state.facade()?;
    facade.trailer_set_muted(muted);
    let resolved = facade.trailer_resolve(&url_or_key, false).await;
    if state.trailer_session_gen.load(Ordering::SeqCst) == session_gen {
        if resolved.mode == "mpv_frames" {
            *state
                .trailer_frame_channel
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(on_frame);
        } else {
            *state
                .trailer_frame_channel
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }
    Ok(TrailerOpenResponse {
        result: resolved,
        session_gen,
    })
}

#[tauri::command]
fn trailer_set_muted(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    muted: bool,
) -> Result<(), String> {
    let facade = state.facade()?;
    facade.trailer_set_muted(muted);
    let _ = app.emit("trailer:muted", serde_json::json!({ "muted": muted }));
    Ok(())
}

#[tauri::command]
fn trailer_close(
    state: State<'_, Arc<AppState>>,
    session_gen: Option<u64>,
) -> Result<(), String> {
    if let Some(expected_gen) = session_gen {
        if state.trailer_session_gen.load(Ordering::SeqCst) != expected_gen {
            return Ok(());
        }
    }
    *state
        .trailer_frame_channel
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    if let Ok(facade) = state.facade() {
        let mut eng = facade
            .trailer_engine()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let generation = eng.current_generation();
        eng.release(generation, Instant::now());
    }
    Ok(())
}

#[tauri::command]
async fn skip_fetch_intervals(
    state: State<'_, Arc<AppState>>,
    req: SkipIntervalsQuery,
) -> Result<Vec<SkipInterval>, String> {
    state
        .facade()?
        .skip_fetch_intervals(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn skip_submit_intro(
    state: State<'_, Arc<AppState>>,
    req: SubmitIntroRequest,
) -> Result<(), String> {
    state
        .facade()?
        .skip_submit_intro(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn skip_parental_guide(
    state: State<'_, Arc<AppState>>,
    imdb_id: String,
) -> Result<ParentalGuideResult, String> {
    state
        .facade()?
        .skip_parental_guide(&imdb_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn subtitles_fetch_online(
    state: State<'_, Arc<AppState>>,
    req: OnlineSubtitlesRequestDto,
) -> Result<Vec<OnlineSubtitleDto>, String> {
    state
        .facade()?
        .subtitles_fetch_online(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn subtitles_get_style(state: State<'_, Arc<AppState>>) -> Result<SubtitleStyle, String> {
    state
        .facade()?
        .subtitles_get_style()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn subtitles_set_style(
    state: State<'_, Arc<AppState>>,
    style: SubtitleStyle,
) -> Result<SubtitleStyle, String> {
    let saved = state
        .facade()?
        .subtitles_set_style(style)
        .map_err(|e| e.to_string())?;
    if let Some(player) = state
        .player
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        let _ = player.dispatch_action(PlayerAction::SetSubtitleStyle {
            style: saved.clone(),
        });
    }
    Ok(saved)
}

#[tauri::command]
fn subtitles_list_fonts(state: State<'_, Arc<AppState>>) -> Result<Vec<SubtitleFontDto>, String> {
    state
        .facade()?
        .subtitles_list_fonts()
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn subtitles_import_font(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Option<SubtitleFontDto>, String> {
    let owner_hwnd = main_window_hwnd(&app);
    let Some(path) = run_file_dialog_async(move || pick_font_file_native(owner_hwnd)).await else {
        return Ok(None);
    };
    let dto = state
        .facade()?
        .subtitles_import_font_from_path(std::path::Path::new(&path))
        .map_err(|e| e.to_string())?;
    Ok(Some(dto))
}

#[tauri::command]
fn subtitles_remove_font(
    state: State<'_, Arc<AppState>>,
    filename: String,
) -> Result<Vec<SubtitleFontDto>, String> {
    state
        .facade()?
        .subtitles_remove_font(&filename)
        .map_err(|e| e.to_string())
}

// ---- Phase 6: P2P, Usenet, 4 Media Servers & Resumable Downloads (35) ----

#[tauri::command]
async fn p2p_status(state: State<'_, Arc<AppState>>) -> Result<P2pStatusDto, String> {
    state.facade()?.p2p_status().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn p2p_install_engine(state: State<'_, Arc<AppState>>) -> Result<P2pStatusDto, String> {
    state
        .facade()?
        .p2p_install_engine()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn p2p_set_consent(
    state: State<'_, Arc<AppState>>,
    accepted: bool,
) -> Result<P2pStatusDto, String> {
    state
        .facade()?
        .p2p_set_consent(accepted)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn p2p_set_settings(
    state: State<'_, Arc<AppState>>,
    settings: P2pSettings,
) -> Result<P2pStatusDto, String> {
    state
        .facade()?
        .p2p_set_settings(settings)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn p2p_clear_cache(state: State<'_, Arc<AppState>>) -> Result<P2pCacheClearResult, String> {
    state
        .facade()?
        .p2p_clear_cache()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn p2p_open_stream(
    state: State<'_, Arc<AppState>>,
    request: P2pStreamRequest,
) -> Result<P2pStreamHandle, String> {
    state
        .facade()?
        .p2p_open_stream(request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn p2p_close_stream(
    state: State<'_, Arc<AppState>>,
    stream_id: Option<String>,
) -> Result<(), String> {
    state
        .facade()?
        .p2p_close_stream(stream_id.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn p2p_subscribe_stats(
    state: State<'_, Arc<AppState>>,
    on_stats: Channel<P2pStatsSnapshot>,
) -> Result<u64, String> {
    let facade = state.facade()?;
    let sub_id = state.p2p_stats_sub_id.fetch_add(1, Ordering::AcqRel) + 1;
    let state_cleanup = Arc::clone(state.inner());
    let handle = tauri::async_runtime::spawn(async move {
        loop {
            AppFacade::p2p_wait_stats_tick().await;
            if let Some(snap) = facade.p2p_poll_active_stats().await {
                if on_stats.send(snap).is_err() {
                    let mut slot = state_cleanup
                        .p2p_stats_task
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if slot.as_ref().is_some_and(|(id, _)| *id == sub_id) {
                        *slot = None;
                    }
                    break;
                }
            }
        }
    });
    if let Some((_, prev)) = state
        .p2p_stats_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace((sub_id, handle))
    {
        prev.abort();
    }
    Ok(sub_id)
}

fn unsubscribe_p2p_stats_inner(state: &AppState, sub_id: u64) -> bool {
    let mut slot = state
        .p2p_stats_task
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if slot
        .as_ref()
        .is_some_and(|(id, _)| sub_id == 0 || *id == sub_id)
    {
        if let Some((_, task)) = slot.take() {
            task.abort();
        }
        return true;
    }
    false
}

#[tauri::command]
fn p2p_unsubscribe_stats(state: State<'_, Arc<AppState>>, sub_id: u64) -> Result<(), String> {
    let _ = unsubscribe_p2p_stats_inner(&state, sub_id);
    Ok(())
}

#[tauri::command]
async fn usenet_status(state: State<'_, Arc<AppState>>) -> Result<UsenetStatusDto, String> {
    state
        .facade()?
        .usenet_status()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn usenet_install_sidecar(state: State<'_, Arc<AppState>>) -> Result<UsenetStatusDto, String> {
    state
        .facade()?
        .usenet_install_sidecar()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn usenet_get_sources(state: State<'_, Arc<AppState>>) -> Result<UsenetSourcesDto, String> {
    state
        .facade()?
        .usenet_get_sources()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn usenet_save_sources(
    state: State<'_, Arc<AppState>>,
    input: UsenetSourcesSaveInput,
) -> Result<UsenetSourcesDto, String> {
    state
        .facade()?
        .usenet_save_sources(input)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn usenet_test_nntp(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
) -> Result<UsenetTestResultDto, String> {
    state
        .facade()?
        .usenet_test_nntp(&provider_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn usenet_tune_nntp(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
) -> Result<TuneRecommendationDto, String> {
    state
        .facade()?
        .usenet_tune_nntp(&provider_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn usenet_get_diagnostics(
    state: State<'_, Arc<AppState>>,
) -> Result<serde_json::Value, String> {
    Ok(state.facade()?.usenet_get_diagnostics().await)
}

#[tauri::command]
async fn usenet_get_stats(state: State<'_, Arc<AppState>>) -> Result<serde_json::Value, String> {
    Ok(state.facade()?.usenet_get_stats().await)
}

#[tauri::command]
fn usenet_clear_unplayable(state: State<'_, Arc<AppState>>) -> Result<u64, String> {
    state
        .facade()?
        .usenet_clear_unplayable()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn servers_list(state: State<'_, Arc<AppState>>) -> Result<Vec<ServerConnectionDto>, String> {
    state.facade()?.servers_list().map_err(|e| e.to_string())
}

#[tauri::command]
async fn servers_sign_in_jellyfin_emby(
    state: State<'_, Arc<AppState>>,
    input: JellyfinEmbySignInInput,
) -> Result<ServerConnectionDto, String> {
    state
        .facade()?
        .servers_sign_in_jellyfin_emby(input)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn servers_plex_pin_start(state: State<'_, Arc<AppState>>) -> Result<PlexPinStartDto, String> {
    state
        .facade()?
        .servers_plex_pin_start()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn servers_plex_pin_poll(
    state: State<'_, Arc<AppState>>,
    pin_id: u64,
) -> Result<PlexPinPollDto, String> {
    state
        .facade()?
        .servers_plex_pin_poll(pin_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn servers_plex_connect(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    name: String,
    address: String,
) -> Result<ServerConnectionDto, String> {
    state
        .facade()?
        .servers_plex_connect(&server_id, &name, &address)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn servers_silo_login(
    state: State<'_, Arc<AppState>>,
    input: SiloLoginInput,
) -> Result<ServerConnectionDto, String> {
    state
        .facade()?
        .servers_silo_login(input)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn servers_toggle(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    enabled: bool,
) -> Result<Vec<ServerConnectionDto>, String> {
    state
        .facade()?
        .servers_toggle(&connection_id, enabled)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn servers_remove(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
) -> Result<Vec<ServerConnectionDto>, String> {
    state
        .facade()?
        .servers_remove(&connection_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn servers_select_libraries(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    library_ids: Vec<String>,
) -> Result<ServerConnectionDto, String> {
    state
        .facade()?
        .servers_select_libraries(&connection_id, library_ids)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn downloads_list(state: State<'_, Arc<AppState>>) -> Result<Vec<DownloadItem>, String> {
    state.facade()?.downloads_list().map_err(|e| e.to_string())
}

#[tauri::command]
async fn downloads_enqueue(
    state: State<'_, Arc<AppState>>,
    req: DownloadEnqueueInput,
) -> Result<DownloadEnqueueOutcomeDto, String> {
    state
        .facade()?
        .downloads_enqueue(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn downloads_pause(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Vec<DownloadItem>, String> {
    state
        .facade()?
        .downloads_pause(&id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn downloads_resume(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Vec<DownloadItem>, String> {
    state
        .facade()?
        .downloads_resume(&id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn downloads_retry(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Vec<DownloadItem>, String> {
    state
        .facade()?
        .downloads_retry(&id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn downloads_cancel(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Vec<DownloadItem>, String> {
    state
        .facade()?
        .downloads_cancel(&id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn downloads_remove(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Vec<DownloadItem>, String> {
    state
        .facade()?
        .downloads_remove(&id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn downloads_open_folder(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    state
        .facade()?
        .downloads_open_folder()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn downloads_find_playable(
    state: State<'_, Arc<AppState>>,
    meta_id: String,
    season: Option<i32>,
    episode: Option<i32>,
    video_id: Option<String>,
) -> Result<Option<DownloadItem>, String> {
    state
        .facade()?
        .downloads_find_playable(&meta_id, season, episode, video_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn downloads_set_concurrency(
    state: State<'_, Arc<AppState>>,
    limit: usize,
) -> Result<usize, String> {
    state
        .facade()?
        .downloads_set_concurrency(limit)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn downloads_subscribe_progress(
    state: State<'_, Arc<AppState>>,
    on_progress: Channel<DownloadProgressEventDto>,
) -> Result<u64, String> {
    let sub_id = state
        .downloads_progress_sub_id
        .fetch_add(1, Ordering::SeqCst)
        + 1;
    let mut rx = state.facade()?.subscribe_download_progress();
    let handle = tauri::async_runtime::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if on_progress.send(ev).is_err() {
                        break;
                    }
                }
                Err(nuvio_app::BroadcastRecvError::Lagged(_)) => continue,
                Err(nuvio_app::BroadcastRecvError::Closed) => break,
            }
        }
    });
    if let Some(prev) = state
        .downloads_progress_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(handle)
    {
        prev.abort();
    }
    Ok(sub_id)
}

#[tauri::command]
fn downloads_unsubscribe_progress(
    state: State<'_, Arc<AppState>>,
    sub_id: u64,
) -> Result<(), String> {
    if state.downloads_progress_sub_id.load(Ordering::SeqCst) == sub_id {
        if let Some(task) = state
            .downloads_progress_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            task.abort();
        }
    }
    Ok(())
}

pub(crate) fn apply_chrome_for_theme(window: &WebviewWindow, theme: &ThemeSettings) {
    #[cfg(target_os = "windows")]
    {
        let bg = theme_bg_rgb(&theme.theme_id, theme.amoled, &theme.custom_gradient);
        if let Ok(hwnd) = window.hwnd() {
            nuvio_mpv::surface::windows::apply_dwm_dark_chrome(
                hwnd.0 as isize,
                bg,
                bg,
                NUVIO_CHROME_TEXT_RGB,
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, theme, theme_bg_rgb("white", false, &["#B75AFF".into(), "#EC70A9".into(), "#FFB37A".into()]), NUVIO_CHROME_TEXT_RGB);
    }
}

fn restore_window_bounds(window: &WebviewWindow, facade: &AppFacade) -> bool {
    let monitors: Vec<MonitorWorkArea> = window
        .available_monitors()
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            let area = m.work_area();
            MonitorWorkArea {
                x: area.position.x,
                y: area.position.y,
                width: area.size.width as i32,
                height: area.size.height as i32,
                scale_factor: m.scale_factor(),
            }
        })
        .collect();
    let saved = facade.load_window_bounds();
    let bounds = validate_restore_bounds(saved.as_ref(), &monitors);
    let _ = window.set_position(PhysicalPosition::new(bounds.x, bounds.y));
    let _ = window.set_size(PhysicalSize::new(
        bounds.width.max(1) as u32,
        bounds.height.max(1) as u32,
    ));
    bounds.maximized
}

fn record_floating_bounds(window: &tauri::Window, state: &AppState) {
    let pip_active = state
        .pip_state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active;
    if pip_active {
        return;
    }
    let is_minimized = window.is_minimized().unwrap_or(false);
    let is_fullscreen = state.fullscreen.load(Ordering::SeqCst)
        || window.is_fullscreen().unwrap_or(false);
    if is_minimized || is_fullscreen {
        return;
    }

    let is_maximized = window.is_maximized().unwrap_or(false);
    if is_maximized {
        // Preserve last known floating rect alongside `maximized: true`.
        let mut pending = state
            .pending_bounds
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base = (*pending).or_else(|| state.facade().ok().and_then(|f| f.load_window_bounds()));
        let next = if let Some(mut b) = base {
            if b.maximized {
                None
            } else {
                b.maximized = true;
                Some(b)
            }
        } else if let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) {
            let w = size.width as i32;
            let h = size.height as i32;
            let scale = window.scale_factor().unwrap_or(1.0).max(1.0);
            let min_usable = (f64::from(MIN_USABLE_SIZE) * scale).round() as i32;
            (w >= min_usable && h >= min_usable).then_some(WindowBounds {
                x: pos.x,
                y: pos.y,
                width: w,
                height: h,
                maximized: true,
            })
        } else {
            None
        };
        if let Some(b) = next {
            *pending = Some(b);
            drop(pending);
            *state
                .last_bounds_save
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Instant::now();
            flush_pending_bounds(state);
        }
        return;
    }

    // Save `inner_size()` (client area), matching `window.set_size(...)` on restore.
    let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) else {
        return;
    };
    let w = size.width as i32;
    let h = size.height as i32;
    let scale = window.scale_factor().unwrap_or(1.0).max(1.0);
    let logical_w = (f64::from(w) / scale).round() as i32;
    let logical_h = (f64::from(h) / scale).round() as i32;
    if !should_persist_bounds(is_minimized, is_fullscreen, is_maximized, logical_w, logical_h) {
        return;
    }

    let mut x = pos.x;
    let mut y = pos.y;
    // On Linux Wayland, global coordinates are unavailable and often reported as (0, 0).
    if std::env::var_os("WAYLAND_DISPLAY").is_some() && x == 0 && y == 0 {
        let prev = (*state
            .pending_bounds
            .lock()
            .unwrap_or_else(|e| e.into_inner()))
            .or_else(|| state.facade().ok().and_then(|f| f.load_window_bounds()));
        if let Some(p) = prev {
            if p.x != 0 || p.y != 0 {
                x = p.x;
                y = p.y;
            }
        }
    }

    let bounds = WindowBounds {
        x,
        y,
        width: w,
        height: h,
        maximized: false,
    };
    *state
        .pending_bounds
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(bounds);

    let should_flush = {
        let mut last = state
            .last_bounds_save
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if last.elapsed() >= Duration::from_millis(500) {
            *last = Instant::now();
            true
        } else {
            false
        }
    };
    if should_flush {
        flush_pending_bounds(state);
    }
}

fn flush_pending_bounds(state: &AppState) {
    let Some(bounds) = *state
        .pending_bounds
        .lock()
        .unwrap_or_else(|e| e.into_inner())
    else {
        return;
    };
    if let Ok(facade) = state.facade() {
        let _ = facade.save_window_bounds(bounds);
    }
}

// ---- Phase 7: AutoSync V2 / AudioSync & Watch Party (17) ----

#[tauri::command]
fn autosync_get_settings(state: State<'_, Arc<AppState>>) -> Result<AutoSyncSettingsDto, String> {
    state
        .facade()?
        .autosync_get_settings()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn autosync_set_settings(
    state: State<'_, Arc<AppState>>,
    patch: AutoSyncSettingsPatch,
) -> Result<AutoSyncSettingsDto, String> {
    state
        .facade()?
        .autosync_set_settings(patch)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn autosync_run(
    state: State<'_, Arc<AppState>>,
    mut req: AutoSyncRunRequest,
) -> Result<AutoSyncRunResultDto, String> {
    req.allow_private_network = None;
    state
        .facade()?
        .autosync_run(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn autosync_cancel(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    state.facade()?.autosync_cancel();
    Ok(())
}

#[tauri::command]
async fn autosync_install_asr(
    state: State<'_, Arc<AppState>>,
) -> Result<AutoSyncSettingsDto, String> {
    state
        .facade()?
        .autosync_install_asr()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn autosync_remove_asr(state: State<'_, Arc<AppState>>) -> Result<AutoSyncSettingsDto, String> {
    state
        .facade()?
        .autosync_remove_asr()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn party_get_state(state: State<'_, Arc<AppState>>) -> Result<WatchPartyStateDto, String> {
    Ok(state.facade()?.party_get_state())
}

#[tauri::command]
async fn party_create(
    state: State<'_, Arc<AppState>>,
    max_members: Option<i32>,
    media: Option<PartyCreateMediaInput>,
) -> Result<WatchPartyStateDto, String> {
    state
        .facade()?
        .party_create(max_members, media)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_end(state: State<'_, Arc<AppState>>) -> Result<WatchPartyStateDto, String> {
    state
        .facade()?
        .party_end()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_check_enabled(state: State<'_, Arc<AppState>>) -> Result<bool, String> {
    Ok(state.facade()?.party_check_enabled().await)
}

#[tauri::command]
async fn party_join(
    state: State<'_, Arc<AppState>>,
    code: String,
) -> Result<WatchPartyStateDto, String> {
    state
        .facade()?
        .party_join(&code)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_leave(state: State<'_, Arc<AppState>>) -> Result<WatchPartyStateDto, String> {
    state
        .facade()?
        .party_leave()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_set_host_only(
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<WatchPartyStateDto, String> {
    state
        .facade()?
        .party_set_host_only(enabled)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_set_sharing(
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<WatchPartyStateDto, String> {
    state
        .facade()?
        .party_set_sharing(enabled)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_update_media(
    state: State<'_, Arc<AppState>>,
    media: PartyCreateMediaInput,
) -> Result<WatchPartyStateDto, String> {
    state
        .facade()?
        .party_update_media(media)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_kick_member(
    state: State<'_, Arc<AppState>>,
    user_id: String,
) -> Result<WatchPartyStateDto, String> {
    state
        .facade()?
        .party_kick_member(&user_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_transfer_host(
    state: State<'_, Arc<AppState>>,
    user_id: String,
) -> Result<WatchPartyStateDto, String> {
    state
        .facade()?
        .party_transfer_host(&user_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_send_chat(
    state: State<'_, Arc<AppState>>,
    text: String,
) -> Result<PartyChatMessageDto, String> {
    state
        .facade()?
        .party_send_chat(&text)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn party_fetch_chat(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<PartyChatMessageDto>, String> {
    state
        .facade()?
        .party_fetch_chat()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn party_validate_share_target(
    state: State<'_, Arc<AppState>>,
    url: String,
    is_server_target: bool,
    headers: Option<std::collections::BTreeMap<String, String>>,
) -> Result<ShareTargetValidationDto, String> {
    Ok(state
        .facade()?
        .party_validate_share_target(&url, is_server_target, headers))
}

// ---- Phase 8: Trackers, Settings, Membership, Diagnostics, Updater & About (22) ----

#[tauri::command]
fn system_get_uri_handler_status() -> windows_uri::UriHandlerStatusDto {
    windows_uri::get_nuvio_uri_handler_status()
}

#[tauri::command]
fn system_register_uri_handler() -> Result<windows_uri::UriHandlerStatusDto, String> {
    windows_uri::set_nuvio_as_default_handler()
}

#[tauri::command]
async fn trackers_get_status(state: State<'_, Arc<AppState>>) -> Result<TrackersStatusDto, String> {
    Ok(state.facade()?.trackers_get_status().await)
}

#[tauri::command]
fn trackers_set_settings(
    state: State<'_, Arc<AppState>>,
    patch: TrackerSyncSettingsPatch,
) -> Result<TrackerSyncSettingsDto, String> {
    state
        .facade()?
        .trackers_set_settings(patch)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn trackers_trakt_auth_start(
    state: State<'_, Arc<AppState>>,
) -> Result<TrackerDeviceAuthDto, String> {
    state
        .facade()?
        .trackers_trakt_auth_start()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn trackers_trakt_auth_poll(
    state: State<'_, Arc<AppState>>,
) -> Result<TrackerAuthPollDto, String> {
    state
        .facade()?
        .trackers_trakt_auth_poll()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn trackers_trakt_disconnect(
    state: State<'_, Arc<AppState>>,
) -> Result<TrackersStatusDto, String> {
    state
        .facade()?
        .trackers_trakt_disconnect()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn trackers_simkl_auth_start(
    state: State<'_, Arc<AppState>>,
) -> Result<TrackerDeviceAuthDto, String> {
    state
        .facade()?
        .trackers_simkl_auth_start()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn trackers_simkl_auth_poll(
    state: State<'_, Arc<AppState>>,
) -> Result<TrackerAuthPollDto, String> {
    state
        .facade()?
        .trackers_simkl_auth_poll()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn trackers_simkl_disconnect(
    state: State<'_, Arc<AppState>>,
) -> Result<TrackersStatusDto, String> {
    state
        .facade()?
        .trackers_simkl_disconnect()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn trackers_sync_now(
    state: State<'_, Arc<AppState>>,
    provider: Option<String>,
) -> Result<TrackersStatusDto, String> {
    state
        .facade()?
        .trackers_sync_now(provider)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn watching_check_resume(
    state: State<'_, Arc<AppState>>,
    content_id: String,
    content_type: String,
    season: Option<i32>,
    episode: Option<i32>,
) -> Result<Option<ResumePromptDto>, String> {
    state
        .facade()?
        .watching_check_resume(&content_id, &content_type, season, episode)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn settings_get_all(state: State<'_, Arc<AppState>>) -> Result<FullSettingsDto, String> {
    state
        .facade()?
        .settings_get_all()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn settings_update_layout(
    state: State<'_, Arc<AppState>>,
    patch: LayoutSettingsPatch,
) -> Result<LayoutSettingsDto, String> {
    state
        .facade()?
        .settings_update_layout(patch)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn settings_update_playback(
    state: State<'_, Arc<AppState>>,
    patch: PlaybackSettingsPatch,
) -> Result<PlaybackSettingsDto, String> {
    state
        .facade()?
        .settings_update_playback(patch)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn settings_update_system(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    patch: SystemSettingsPatch,
) -> Result<SystemSettingsDto, String> {
    let updated = state
        .facade()?
        .settings_update_system(patch)
        .map_err(|e| e.to_string())?;
    sync_gamepad_poller(&app, &state, updated.controller_enabled);
    Ok(updated)
}

#[tauri::command]
fn settings_clear_cw_cache(state: State<'_, Arc<AppState>>) -> Result<u64, String> {
    state
        .facade()?
        .settings_clear_cw_cache()
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn membership_get_overview(
    state: State<'_, Arc<AppState>>,
) -> Result<MembershipOverviewDto, String> {
    Ok(state.facade()?.membership_get_overview().await)
}

#[tauri::command]
fn diagnostics_list_logs(
    state: State<'_, Arc<AppState>>,
    limit: Option<usize>,
) -> Result<Vec<LogEntryDto>, String> {
    Ok(state.facade()?.diagnostics_list_logs(limit))
}

#[tauri::command]
fn diagnostics_clear_logs(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    state.facade()?.diagnostics_clear_logs();
    Ok(())
}

#[tauri::command]
async fn diagnostics_export_logs(
    state: State<'_, Arc<AppState>>,
) -> Result<Option<String>, String> {
    state
        .facade()?
        .diagnostics_export_logs()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn updater_check(state: State<'_, Arc<AppState>>) -> Result<UpdateCheckDto, String> {
    state
        .facade()?
        .updater_check()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn updater_install(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    expected_version: Option<String>,
) -> Result<UpdateInstallResultDto, String> {
    let res = state
        .facade()?
        .updater_install(expected_version)
        .await
        .map_err(|e| e.to_string())?;
    if res.should_exit {
        let exit_handle = app.clone();
        let exit_state = Arc::clone(state.inner());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(350));
            run_graceful_app_shutdown(&exit_handle, &exit_state);
            exit_handle.exit(0);
        });
    }
    Ok(res)
}

#[tauri::command]
fn about_get_licenses(state: State<'_, Arc<AppState>>) -> Result<Vec<LicenseNoticeDto>, String> {
    Ok(state.facade()?.about_get_licenses())
}

#[tauri::command]
fn about_get_supporters(state: State<'_, Arc<AppState>>) -> Result<Vec<SupporterEntryDto>, String> {
    Ok(state.facade()?.about_get_supporters())
}

fn handle_os_media_command(app: &AppHandle, state: &Arc<AppState>, cmd: MediaControlCommand) {
    match cmd {
        MediaControlCommand::Play => {
            let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(player) = guard.as_ref() {
                let _ = player.set_paused(false);
                let snap = player.snapshot();
                drop(guard);
                let pos_ms = (snap.time_pos.max(0.0) * 1000.0).round() as i64;
                if let Ok(facade) = state.facade() {
                    let dur_ms =
                        (snap.duration > 0.0).then(|| (snap.duration * 1000.0).round() as u64);
                    facade.os_on_playback_state(true, None, pos_ms.max(0) as u64, dur_ms);
                }
                notify_party_local_playback(state, false, pos_ms, None, false);
            }
        }
        MediaControlCommand::Pause => {
            let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(player) = guard.as_ref() {
                let _ = player.set_paused(true);
                let snap = player.snapshot();
                drop(guard);
                let pos_ms = (snap.time_pos.max(0.0) * 1000.0).round() as i64;
                if let Ok(facade) = state.facade() {
                    let dur_ms =
                        (snap.duration > 0.0).then(|| (snap.duration * 1000.0).round() as u64);
                    facade.os_on_playback_state(false, None, pos_ms.max(0) as u64, dur_ms);
                }
                notify_party_local_playback(state, true, pos_ms, None, false);
            }
        }
        MediaControlCommand::TogglePlayPause => {
            let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(player) = guard.as_ref() {
                let next_paused = player.toggle_pause().ok();
                let snap = player.snapshot();
                drop(guard);
                let effective_paused = next_paused.unwrap_or(snap.paused);
                let pos_ms = (snap.time_pos.max(0.0) * 1000.0).round() as i64;
                if let Ok(facade) = state.facade() {
                    let dur_ms =
                        (snap.duration > 0.0).then(|| (snap.duration * 1000.0).round() as u64);
                    facade.os_on_playback_state(!effective_paused, None, pos_ms.max(0) as u64, dur_ms);
                }
                notify_party_local_playback(state, effective_paused, pos_ms, None, false);
            }
        }
        MediaControlCommand::Stop => {
            teardown_player(app, state);
            let _ = app.emit("player:stopped", ());
        }
        MediaControlCommand::SeekRelativeMs(delta_ms) => {
            let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(player) = guard.as_ref() {
                let snap = player.snapshot();
                let _ = player.seek_by(delta_ms as f64 / 1000.0);
                drop(guard);
                let target_ms = ((snap.time_pos * 1000.0) + delta_ms as f64).max(0.0).round() as i64;
                notify_party_local_playback(state, snap.paused, target_ms, None, true);
            }
        }
        MediaControlCommand::SetPositionMs(pos_ms) => {
            let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(player) = guard.as_ref() {
                let snap = player.snapshot();
                let _ = player.seek_to(pos_ms as f64 / 1000.0);
                drop(guard);
                notify_party_local_playback(state, snap.paused, pos_ms as i64, None, true);
            }
        }
        MediaControlCommand::SetRate(rate) => {
            if !rate.is_finite() || rate <= 0.0 {
                return;
            }
            let clamped = nuvio_mpv::clamp_speed(rate);
            let party_target = {
                let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(player) = guard.as_ref() {
                    let snap = player.snapshot();
                    let outcome =
                        player.dispatch_action(PlayerAction::SetPlaybackSpeed { speed: clamped });
                    matches!(
                        outcome,
                        nuvio_mpv::DispatchOutcome::QueuedMpv
                            | nuvio_mpv::DispatchOutcome::CoalescedMpv
                    )
                    .then(|| {
                        (
                            snap.paused,
                            (snap.time_pos.max(0.0) * 1000.0).round() as i64,
                        )
                    })
                } else {
                    None
                }
            };
            if let Some((paused, pos_ms)) = party_target {
                notify_party_local_playback(state, paused, pos_ms, Some(clamped as f32), false);
            }
        }
        MediaControlCommand::SetVolume(vol) => {
            let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(player) = guard.as_ref() {
                let _ = player.set_volume((vol * 100.0).clamp(0.0, 100.0));
            }
        }
        MediaControlCommand::Next => {
            let _ = app.emit("player:host-action", &PlayerAction::PlayNextEpisode);
        }
        MediaControlCommand::Previous => {
            let guard = state.player.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(player) = guard.as_ref() {
                let snap = player.snapshot();
                let _ = player.seek_to(0.0);
                drop(guard);
                notify_party_local_playback(state, snap.paused, 0, None, true);
            }
        }
        MediaControlCommand::Raise => focus_main_window(app),
        MediaControlCommand::Quit => {
            state.quitting.store(true, Ordering::SeqCst);
            teardown_player(app, state);
            shutdown_facade_blocking(state);
            app.exit(0);
        }
    }
}

fn teardown_player(app: &AppHandle, state: &Arc<AppState>) {
    let teardown_gen = state.player_gen.fetch_add(1, Ordering::SeqCst) + 1;
    state.overlay_idle_requested.store(false, Ordering::Release);
    if let Ok(mut w) = state.overlay_idle_skip_windows.lock() {
        *w = None;
    }
    if let Some((_, task)) = state
        .p2p_stats_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        task.abort();
    }
    if let Ok(facade) = state.facade() {
        if let Some(prev_id) = facade.cancel_and_take_p2p_stream() {
            tauri::async_runtime::spawn(async move {
                let _ = facade.p2p_close_stream(Some(&prev_id)).await;
            });
        }
    }
    *state
        .trailer_frame_channel
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    teardown_player_preserve_gen(app, state, true);
    let _pip_tx = state
        .pip_transition_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let exit_pip_bounds = {
        let mut pip = state.pip_state.lock().unwrap_or_else(|e| e.into_inner());
        if pip.active {
            pip.exit()
        } else {
            None
        }
    };
    let was_pip = state.pip_active.swap(false, Ordering::SeqCst);
    if !state.quitting.load(Ordering::SeqCst)
        && !state.window_destroyed.load(Ordering::SeqCst)
        && let Some(window) = app.get_webview_window("main")
    {
        if let Some(bounds) = exit_pip_bounds {
            apply_pip_window_geometry(&window, bounds, false, was_pip);
        } else if was_pip {
            let _ = window.emit("window:pip-changed", false);
        }
        set_windows_webview2_transparent(&window, state, false, Some(teardown_gen));
        sync_windows_idle_playback_visibility(app, &window, state, false);
        sync_windows_webview2_memory_level(&window, state);
        #[cfg(target_os = "macos")]
        prune_macos_wkwebview_caches(&window, state);
    } else {
        state.webview_idle_hide_gen.fetch_add(1, Ordering::AcqRel);
        state
            .webview_hidden_for_idle_playback
            .store(false, Ordering::Release);
    }
    write_bench_telemetry(state, None, true);
    if !state.quitting.load(Ordering::SeqCst) {
        trim_after_player_teardown(state);
    }
}

fn abort_subscription_tasks(state: &AppState) {
    if let Some(task) = state
        .trailer_reap_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        task.abort();
    }
    if let Some((_, task)) = state
        .p2p_stats_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        task.abort();
    }
    if let Some(task) = state
        .downloads_progress_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        task.abort();
    }
    if let Some(task) = state
        .media_controls_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        task.abort();
    }
}

const FACADE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

fn wait_shutdown_done(done_pair: &(Mutex<bool>, Condvar), timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut done = done_pair.0.lock().unwrap_or_else(|e| e.into_inner());
    while !*done {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if remaining.is_zero() {
            return false;
        }
        let (next, res) = done_pair
            .1
            .wait_timeout(done, remaining)
            .unwrap_or_else(|e| e.into_inner());
        done = next;
        if res.timed_out() && !*done {
            return false;
        }
    }
    true
}

fn mark_shutdown_done(done_pair: &(Mutex<bool>, Condvar)) {
    let mut done = done_pair.0.lock().unwrap_or_else(|e| e.into_inner());
    *done = true;
    done_pair.1.notify_all();
}

struct NotifyShutdownDone(Arc<(Mutex<bool>, Condvar)>);
impl Drop for NotifyShutdownDone {
    fn drop(&mut self) {
        mark_shutdown_done(&self.0);
    }
}

fn shutdown_facade_blocking_once(state: &Arc<AppState>, timeout: Duration) -> bool {
    if state.shutdown_started.swap(true, Ordering::AcqRel) {
        if !wait_shutdown_done(&state.shutdown_done, timeout) {
            tracing::warn!(
                timeout_ms = timeout.as_millis() as u64,
                "timed out waiting for in-flight facade shutdown"
            );
        }
        return false;
    }
    abort_subscription_tasks(state);
    if let Ok(facade) = state.facade() {
        let done_pair = Arc::clone(&state.shutdown_done);
        match std::thread::Builder::new()
            .name("nuvio-shutdown".to_owned())
            .spawn(move || {
                let _notify = NotifyShutdownDone(done_pair);
                tauri::async_runtime::block_on(async move {
                    facade.shutdown().await;
                });
            }) {
            Ok(_handle) => {
                if !wait_shutdown_done(&state.shutdown_done, timeout) {
                    tracing::warn!(
                        timeout_ms = timeout.as_millis() as u64,
                        "timed out waiting for facade shutdown during exit"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(%err, "failed to spawn facade shutdown thread");
                mark_shutdown_done(&state.shutdown_done);
            }
        }
    } else {
        mark_shutdown_done(&state.shutdown_done);
    }
    true
}

fn shutdown_facade_blocking(state: &Arc<AppState>) {
    let _ = shutdown_facade_blocking_once(state, FACADE_SHUTDOWN_TIMEOUT);
}

fn run_graceful_app_shutdown_with(state: &Arc<AppState>, stop_ui_and_player: impl FnOnce()) {
    state.quitting.store(true, Ordering::SeqCst);
    flush_pending_bounds(state);
    stop_ui_and_player();
    shutdown_facade_blocking(state);
}

fn run_graceful_app_shutdown(app: &AppHandle, state: &Arc<AppState>) {
    run_graceful_app_shutdown_with(state, || {
        crate::tray::remove_tray(app, &state._tray);
        teardown_player(app, state);
    });
}

fn teardown_player_preserve_gen(app: &AppHandle, state: &Arc<AppState>, notify_party_closed: bool) {
    *state
        .party_pending_seek
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    if let Ok(facade) = state.facade() {
        facade.set_current_stream_clear_key(false);
        facade.os_on_playback_stopped();
        if notify_party_closed {
            let close_gen = state.player_gen.load(Ordering::SeqCst);
            let f = Arc::clone(&facade);
            tauri::async_runtime::spawn(async move {
                f.party_on_player_closed(close_gen).await;
            });
        }
    }
    let old = state.player.lock().unwrap_or_else(|e| e.into_inner()).take();
    // Drop MpvHandle outside the mutex so event-loop shutdown cannot deadlock.
    drop(old);
    destroy_child_hwnd_on_main(app, state);
}

fn destroy_specific_child_hwnd_on_main(app: &AppHandle, hwnd: isize) {
    #[cfg(target_os = "windows")]
    {
        // Win32 DestroyWindow must execute on the owning UI thread.
        let _ = app.run_on_main_thread(move || {
            nuvio_mpv::surface::windows::destroy_child_hwnd(hwnd);
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (app, hwnd);
}

fn destroy_child_hwnd_on_main(app: &AppHandle, state: &Arc<AppState>) {
    let hwnd = state
        .child_video_hwnd
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(hwnd) = hwnd {
        destroy_specific_child_hwnd_on_main(app, hwnd);
    }
}

fn ensure_surface_captured(window: &WebviewWindow, state: &Arc<AppState>) -> Result<(), String> {
    if *state.surface_ready.0.lock().unwrap_or_else(|e| e.into_inner()) {
        return Ok(());
    }
    let _ = window;
    #[cfg(target_os = "windows")]
    {
        configure_windows_webview2(window, Arc::clone(state));
        let (lock, cvar) = &state.surface_ready;
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, wait_res) = cvar
            .wait_timeout_while(guard, Duration::from_millis(500), |ready| !*ready)
            .unwrap_or_else(|e| e.into_inner());
        if wait_res.timed_out() && !*guard {
            return Err("Timed out waiting for video surface capture; please retry.".to_owned());
        }
    }
    Ok(())
}

fn resolve_player_wid(
    app: &AppHandle,
    window: &WebviewWindow,
    state: &Arc<AppState>,
) -> Result<(Option<i64>, Option<isize>), String> {
    let target = *state.surface_target.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(target_os = "windows")]
    {
        let parent_hwnd = match target {
            Some(VideoSurfaceTarget::Win32Hwnd(hwnd)) => hwnd,
            _ => window.hwnd().map_err(|e| e.to_string())?.0 as isize,
        };
        if state.video_host_mode == VideoHostMode::ChildHwnd {
            let size = window.inner_size().map_err(|e| e.to_string())?;
            // Create child HWND on the main UI thread so creation and DestroyWindow share thread affinity.
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let w = size.width as i32;
            let h = size.height as i32;
            app.run_on_main_thread(move || {
                let res = nuvio_mpv::surface::windows::create_child_video_hwnd(parent_hwnd, w, h)
                    .map_err(|e| e.to_string());
                let _ = tx.send(res);
            })
            .map_err(|e| e.to_string())?;
            let child = rx
                .recv_timeout(Duration::from_millis(1000))
                .map_err(|_| "Timed out creating child video HWND on UI thread.".to_owned())??;
            let prev = state
                .child_video_hwnd
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replace(child);
            if let Some(prev) = prev {
                destroy_specific_child_hwnd_on_main(app, prev);
            }
            return Ok((Some(child as i64), Some(child)));
        }
        Ok((Some(parent_hwnd as i64), None))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, window);
        Ok((
            match target {
                Some(VideoSurfaceTarget::Win32Hwnd(h)) => Some(h as i64),
                Some(VideoSurfaceTarget::LinuxX11Window(xid)) => Some(xid as i64),
                _ => None,
            },
            None,
        ))
    }
}

#[cfg(any(target_os = "windows", test))]
fn pack_point(x: i32, y: i32) -> i64 {
    ((x as i64) << 32) | (y as u32 as i64)
}

#[cfg(any(target_os = "windows", test))]
fn unpack_point(p: i64) -> (i32, i32) {
    ((p >> 32) as i32, p as i32)
}

#[cfg(any(target_os = "windows", test))]
fn should_wake_on_mouse_move(
    seed_x: i32,
    seed_y: i32,
    cur_x: i32,
    cur_y: i32,
    elapsed_ms: u128,
) -> bool {
    let dx = (i64::from(cur_x) - i64::from(seed_x)).abs();
    let dy = (i64::from(cur_y) - i64::from(seed_y)).abs();
    elapsed_ms >= 120 && (dx > 2 || dy > 2)
}

#[cfg(any(target_os = "windows", test))]
fn should_ignore_keydown_repeat(vk: u32, lparam: isize) -> bool {
    (lparam & 0x4000_0000) != 0
        && matches!(
            vk,
            0x20 | 0x1B | 0x46 | 0x4B | 0x4D | 0x50 | 0x43 | 0x41 | 0x49 | 0x53 | 0x7A
        )
}

fn write_bench_telemetry(state: &AppState, snap: Option<&TelemetrySnapshot>, force: bool) {
    let Some(ref path) = state.bench_telemetry_path else {
        return;
    };
    if let Some(s) = snap {
        if let Ok(mut last_snap) = state.bench_telemetry_last_snap.try_lock() {
            *last_snap = Some(s.clone());
        }
    }
    if !force {
        let Ok(mut last_write) = state.bench_telemetry_last_write.try_lock() else {
            return;
        };
        if last_write.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        *last_write = Some(Instant::now());
    } else if let Ok(mut last_write) = state.bench_telemetry_last_write.try_lock() {
        *last_write = Some(Instant::now());
    }
    let owned_snap;
    let active_snap = if let Some(s) = snap {
        Some(s)
    } else {
        owned_snap = state
            .bench_telemetry_last_snap
            .try_lock()
            .ok()
            .and_then(|g| g.clone());
        owned_snap.as_ref()
    };
    let player_active = state
        .player
        .try_lock()
        .ok()
        .is_some_and(|g| g.is_some());
    let payload = serde_json::json!({
        "vo": active_snap.map(|s| s.vo.as_str()).unwrap_or(""),
        "gpu_api_env": std::env::var("NUVIO_MPV_GPU_API").unwrap_or_default(),
        "hwdec": active_snap.map(|s| s.hwdec.as_str()).unwrap_or(""),
        "dropped_frames": active_snap.map(|s| s.dropped_frames).unwrap_or(0),
        "gamma": active_snap.map(|s| s.gamma.as_str()).unwrap_or(""),
        "fps": active_snap.map(|s| s.fps).unwrap_or(0.0),
        "paused": active_snap.map(|s| s.paused).unwrap_or(false),
        "overlay_idle_hidden": state.webview_hidden_for_idle_playback.load(Ordering::Acquire),
        "wake_count": state.idle_wake_count.load(Ordering::Relaxed),
        "player_active": player_active,
    });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let _ = std::fs::write(path, bytes);
    }
}

#[cfg(target_os = "windows")]
const OPAQUE_BG_COLOR: webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_COLOR =
    webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_COLOR {
        A: 255,
        R: 13,
        G: 13,
        B: 13,
    };

#[cfg(target_os = "windows")]
const TRANSPARENT_BG_COLOR: webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_COLOR =
    webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_COLOR {
        A: 0,
        R: 0,
        G: 0,
        B: 0,
    };

#[cfg(target_os = "windows")]
const IDLE_WAKE_SUBCLASS_ID: usize = 0x4E55_5649;
#[cfg(target_os = "windows")]
const IDLE_WAKE_TOP_SUBCLASS_ID: usize = 0x4E55_5650;

#[cfg(target_os = "windows")]
struct IdleWakeContext {
    app: AppHandle,
    state: Arc<AppState>,
}

#[cfg(target_os = "windows")]
unsafe fn set_mpv_child_hwnd_enabled(
    parent_hwnd: windows_sys::Win32::Foundation::HWND,
    enabled: bool,
) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GWL_STYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_DISABLED,
    };

    // Toggle `WS_DISABLED` directly via `SetWindowLongPtrW` (no cross-thread synchronous `WM_ENABLE`
    // deadlock into libmpv's VO thread). Also recurse direct children to cover `ChildHwnd` mode
    // where `"mpv"` sits as a grandchild inside the `"STATIC"` host HWND.
    const MPV_CLASS: [u16; 4] = [b'm' as u16, b'p' as u16, b'v' as u16, 0];
    unsafe fn toggle_direct(
        parent: windows_sys::Win32::Foundation::HWND,
        enabled: bool,
    ) {
        let mut prev: windows_sys::Win32::Foundation::HWND = std::ptr::null_mut();
        loop {
            let child = unsafe { FindWindowExW(parent, prev, MPV_CLASS.as_ptr(), std::ptr::null()) };
            if child.is_null() {
                break;
            }
            let style = unsafe { GetWindowLongPtrW(child, GWL_STYLE) };
            let disabled_bit = WS_DISABLED as isize;
            let next_style = if enabled {
                style & !disabled_bit
            } else {
                style | disabled_bit
            };
            if next_style != style {
                let _ = unsafe { SetWindowLongPtrW(child, GWL_STYLE, next_style) };
            }
            prev = child;
        }
    }

    unsafe {
        toggle_direct(parent_hwnd, enabled);
        let mut prev: windows_sys::Win32::Foundation::HWND = std::ptr::null_mut();
        loop {
            let child = FindWindowExW(parent_hwnd, prev, std::ptr::null(), std::ptr::null());
            if child.is_null() {
                break;
            }
            toggle_direct(child, enabled);
            prev = child;
        }
    }
}

#[cfg(target_os = "windows")]
unsafe fn root_hwnd_or_self(
    hwnd: windows_sys::Win32::Foundation::HWND,
) -> windows_sys::Win32::Foundation::HWND {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor};

    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    if root.is_null() { hwnd } else { root }
}

#[cfg(target_os = "windows")]
unsafe fn restore_windows_webview2_visibility_and_focus(
    controller: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC;
    use windows::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    unsafe {
        let mut parent_hwnd = HWND::default();
        let has_parent = controller.ParentWindow(&mut parent_hwnd).is_ok() && !parent_hwnd.is_invalid();
        if has_parent {
            set_mpv_child_hwnd_enabled(parent_hwnd.0, true);
        }
        let _ = controller.SetIsVisible(true);
        if has_parent && GetForegroundWindow() == root_hwnd_or_self(parent_hwnd.0) {
            let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
    }
}

#[cfg(target_os = "windows")]
fn trigger_idle_wake(
    app: &AppHandle,
    state: &Arc<AppState>,
    reason: &'static str,
    vk: Option<u32>,
) {
    state.webview_idle_hide_gen.fetch_add(1, Ordering::AcqRel);
    state.overlay_idle_requested.store(false, Ordering::Release);
    if !state
        .webview_hidden_for_idle_playback
        .swap(false, Ordering::AcqRel)
    {
        return;
    }
    state.idle_wake_count.fetch_add(1, Ordering::Relaxed);
    let app_clone = app.clone();
    let st = Arc::clone(state);
    let _ = app.run_on_main_thread(move || {
        if !st.webview_hidden_to_tray.load(Ordering::SeqCst)
            && !st.window_destroyed.load(Ordering::SeqCst)
            && !st.quitting.load(Ordering::SeqCst)
            && let Some(window) = app_clone.get_webview_window("main")
        {
            let st_wv = Arc::clone(&st);
            let _ = window.with_webview(move |wv| {
                if st_wv.webview_hidden_to_tray.load(Ordering::SeqCst)
                    || st_wv
                        .webview_hidden_for_idle_playback
                        .load(Ordering::Acquire)
                    || st_wv.window_destroyed.load(Ordering::SeqCst)
                    || st_wv.quitting.load(Ordering::SeqCst)
                {
                    return;
                }
                unsafe {
                    restore_windows_webview2_visibility_and_focus(&wv.controller());
                }
            });
            let _ = window.emit(
                "player://overlay-wake",
                serde_json::json!({ "reason": reason, "vk": vk }),
            );
            write_bench_telemetry(&st, None, true);
        }
    });
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn idle_playback_subclass_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    uid: usize,
    ref_data: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, SIZE_MAXIMIZED, SIZE_RESTORED, WM_ACTIVATE, WM_EXITSIZEMOVE, WM_KEYDOWN,
        WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
        WM_MOUSEWHEEL, WM_NCDESTROY, WM_RBUTTONDOWN, WM_SIZE, WM_SYSKEYDOWN,
    };

    if msg == WM_NCDESTROY {
        let res = unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(idle_playback_subclass_proc), uid);
            if ref_data != 0 {
                let ctx = &*(ref_data as *const IdleWakeContext);
                if uid == IDLE_WAKE_SUBCLASS_ID {
                    ctx.state
                        .idle_subclass_installed
                        .store(false, Ordering::Release);
                } else if uid == IDLE_WAKE_TOP_SUBCLASS_ID {
                    ctx.state
                        .idle_top_subclass_installed
                        .store(false, Ordering::Release);
                }
            }
            let res = DefSubclassProc(hwnd, msg, wparam, lparam);
            if ref_data != 0 {
                drop(Box::from_raw(ref_data as *mut IdleWakeContext));
            }
            res
        };
        return res;
    }

    let mut refocus_on_activate = false;
    if ref_data != 0 {
        let ctx = unsafe { &*(ref_data as *const IdleWakeContext) };
        if ctx
            .state
            .webview_hidden_for_idle_playback
            .load(Ordering::Acquire)
        {
            match msg {
                WM_ACTIVATE => {
                    // Only refocus after DefSubclassProc when activating a non-minimized window.
                    if (wparam & 0xFFFF) != 0 && ((wparam >> 16) & 0xFFFF) == 0 {
                        refocus_on_activate = true;
                    }
                }
                WM_MOUSEMOVE => {
                    let mut pt = POINT { x: 0, y: 0 };
                    if unsafe { GetCursorPos(&mut pt) } != 0 {
                        let (seed_x, seed_y) = unpack_point(
                            ctx.state.idle_hide_cursor_packed.load(Ordering::Acquire),
                        );
                        let elapsed_ms = ctx
                            .state
                            .idle_hide_started_at
                            .try_lock()
                            .ok()
                            .and_then(|g| g.map(|t| t.elapsed().as_millis()))
                            .unwrap_or(0);
                        if should_wake_on_mouse_move(seed_x, seed_y, pt.x, pt.y, elapsed_ms) {
                            trigger_idle_wake(&ctx.app, &ctx.state, "mousemove", None);
                        }
                    }
                }
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                    trigger_idle_wake(&ctx.app, &ctx.state, "click", None);
                }
                WM_LBUTTONDBLCLK => {
                    trigger_idle_wake(&ctx.app, &ctx.state, "dblclick", None);
                }
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                    trigger_idle_wake(&ctx.app, &ctx.state, "wheel", None);
                }
                WM_KEYDOWN => {
                    let vk = wparam as u32;
                    if !should_ignore_keydown_repeat(vk, lparam) {
                        trigger_idle_wake(&ctx.app, &ctx.state, "keydown", Some(vk));
                    }
                }
                WM_EXITSIZEMOVE => {
                    trigger_idle_wake(&ctx.app, &ctx.state, "resizemove", None);
                }
                WM_SYSKEYDOWN => {
                    // Omit vk so Alt+Enter / Alt+<key> wakes WebView2 without firing bare shortcuts.
                    trigger_idle_wake(&ctx.app, &ctx.state, "syskeydown", None);
                }
                WM_SIZE => {
                    if wparam == SIZE_MAXIMIZED as usize || wparam == SIZE_RESTORED as usize {
                        trigger_idle_wake(&ctx.app, &ctx.state, "size", None);
                    }
                }
                _ => {}
            }
        }
    }
    let res = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    if refocus_on_activate {
        unsafe {
            let _ = SetFocus(hwnd);
        }
    }
    res
}

#[cfg(target_os = "windows")]
fn set_windows_webview2_transparent(
    window: &WebviewWindow,
    state: &Arc<AppState>,
    transparent: bool,
    expected_gen: Option<u64>,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller2;
    use windows_core::Interface;

    if state.window_destroyed.load(Ordering::SeqCst) || state.quitting.load(Ordering::SeqCst) {
        return;
    }
    let st = Arc::clone(state);
    let _ = window.with_webview(move |wv| {
        if st.window_destroyed.load(Ordering::SeqCst) || st.quitting.load(Ordering::SeqCst) {
            return;
        }
        if let Some(target_gen) = expected_gen
            && st.player_gen.load(Ordering::SeqCst) != target_gen
        {
            return;
        }
        let color = if transparent {
            TRANSPARENT_BG_COLOR
        } else {
            OPAQUE_BG_COLOR
        };
        unsafe {
            if let Ok(c2) = wv.controller().cast::<ICoreWebView2Controller2>() {
                let _ = c2.SetDefaultBackgroundColor(color);
            }
        }
    });
}

#[cfg(not(target_os = "windows"))]
fn set_windows_webview2_transparent(
    _window: &WebviewWindow,
    _state: &Arc<AppState>,
    _transparent: bool,
    _expected_gen: Option<u64>,
) {
}

fn can_hide_webview_for_idle_playback(state: &AppState) -> bool {
    state.overlay_idle_requested.load(Ordering::Acquire)
        && state
            .player
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        && !state.webview_hidden_to_tray.load(Ordering::SeqCst)
        && !state.pip_active.load(Ordering::SeqCst)
        && !state.window_destroyed.load(Ordering::SeqCst)
        && !state.quitting.load(Ordering::SeqCst)
        && !state.facade().ok().is_some_and(|f| f.party_is_active())
        && state.idle_subclass_installed.load(Ordering::Acquire)
}

fn sync_windows_idle_playback_visibility(
    _app: &AppHandle,
    window: &WebviewWindow,
    state: &Arc<AppState>,
    idle: bool,
) {
    if !idle {
        state.webview_idle_hide_gen.fetch_add(1, Ordering::AcqRel);
        let was_hidden = state
            .webview_hidden_for_idle_playback
            .swap(false, Ordering::AcqRel);
        if was_hidden
            && !state.webview_hidden_to_tray.load(Ordering::SeqCst)
            && !state.window_destroyed.load(Ordering::SeqCst)
            && !state.quitting.load(Ordering::SeqCst)
        {
            #[cfg(target_os = "windows")]
            {
                let st = Arc::clone(state);
                let _ = window.with_webview(move |wv| {
                    if st.webview_hidden_to_tray.load(Ordering::SeqCst)
                        || st
                            .webview_hidden_for_idle_playback
                            .load(Ordering::Acquire)
                        || st.window_destroyed.load(Ordering::SeqCst)
                        || st.quitting.load(Ordering::SeqCst)
                    {
                        return;
                    }
                    unsafe {
                        restore_windows_webview2_visibility_and_focus(&wv.controller());
                    }
                });
            }
            write_bench_telemetry(state, None, true);
        }
        return;
    }

    if !can_hide_webview_for_idle_playback(state) {
        let _ = window;
        return;
    }
    let my_gen = state.webview_idle_hide_gen.fetch_add(1, Ordering::AcqRel) + 1;
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::HWND;
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow};

        let st = Arc::clone(state);
        let _ = window.with_webview(move |wv| {
            if st.webview_idle_hide_gen.load(Ordering::Acquire) != my_gen
                || !can_hide_webview_for_idle_playback(&st)
            {
                return;
            }
            unsafe {
                let mut pt = POINT { x: 0, y: 0 };
                if GetCursorPos(&mut pt) != 0 {
                    st.idle_hide_cursor_packed
                        .store(pack_point(pt.x, pt.y), Ordering::Release);
                }
                if let Ok(mut started) = st.idle_hide_started_at.lock() {
                    *started = Some(Instant::now());
                }
                st.webview_hidden_for_idle_playback
                    .store(true, Ordering::Release);
                let controller = wv.controller();
                let mut parent_hwnd = HWND::default();
                let has_parent =
                    controller.ParentWindow(&mut parent_hwnd).is_ok() && !parent_hwnd.is_invalid();
                if has_parent {
                    set_mpv_child_hwnd_enabled(parent_hwnd.0, false);
                }
                let _ = controller.SetIsVisible(false);
                if has_parent {
                    let top_hwnd = root_hwnd_or_self(parent_hwnd.0);
                    if GetForegroundWindow() == top_hwnd {
                        let _ = SetFocus(top_hwnd);
                    }
                }
            }
            write_bench_telemetry(&st, None, true);
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (window, my_gen);
}

#[cfg(target_os = "windows")]
fn configure_windows_webview2(window: &WebviewWindow, state: Arc<AppState>) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller2;
    use windows::Win32::Foundation::HWND;
    use windows_core::Interface;
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;

    let app_handle = window.app_handle().clone();
    let _ = window.with_webview(move |wv| {
        let controller = wv.controller();
        unsafe {
            // Keep WebView2 opaque during browsing; flip transparent only while libmpv is active.
            if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
                let _ = c2.SetDefaultBackgroundColor(OPAQUE_BG_COLOR);
            }
            let mut parent_hwnd = HWND::default();
            if controller.ParentWindow(&mut parent_hwnd).is_ok() && !parent_hwnd.is_invalid() {
                *state
                    .surface_target
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) =
                    Some(VideoSurfaceTarget::Win32Hwnd(parent_hwnd.0 as isize));
                if state
                    .idle_subclass_installed
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    let ctx_ptr = Box::into_raw(Box::new(IdleWakeContext {
                        app: app_handle.clone(),
                        state: Arc::clone(&state),
                    }));
                    let installed = SetWindowSubclass(
                        parent_hwnd.0,
                        Some(idle_playback_subclass_proc),
                        IDLE_WAKE_SUBCLASS_ID,
                        ctx_ptr as usize,
                    );
                    if installed == 0 {
                        drop(Box::from_raw(ctx_ptr));
                        state
                            .idle_subclass_installed
                            .store(false, Ordering::Release);
                        tracing::warn!(
                            "SetWindowSubclass failed; idle WebView2 surface hide disabled"
                        );
                    } else {
                        let top_hwnd = root_hwnd_or_self(parent_hwnd.0);
                        if !top_hwnd.is_null() && top_hwnd != parent_hwnd.0 {
                            if state
                                .idle_top_subclass_installed
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_ok()
                            {
                                let top_ctx_ptr = Box::into_raw(Box::new(IdleWakeContext {
                                    app: app_handle.clone(),
                                    state: Arc::clone(&state),
                                }));
                                let top_installed = SetWindowSubclass(
                                    top_hwnd,
                                    Some(idle_playback_subclass_proc),
                                    IDLE_WAKE_TOP_SUBCLASS_ID,
                                    top_ctx_ptr as usize,
                                );
                                if top_installed == 0 {
                                    drop(Box::from_raw(top_ctx_ptr));
                                    state
                                        .idle_top_subclass_installed
                                        .store(false, Ordering::Release);
                                    let removed =
                                        windows_sys::Win32::UI::Shell::RemoveWindowSubclass(
                                            parent_hwnd.0,
                                            Some(idle_playback_subclass_proc),
                                            IDLE_WAKE_SUBCLASS_ID,
                                        );
                                    if should_free_subclass_ctx_after_remove(removed) {
                                        drop(Box::from_raw(ctx_ptr));
                                        state
                                            .idle_subclass_installed
                                            .store(false, Ordering::Release);
                                        tracing::warn!(
                                            "SetWindowSubclass on top-level HWND failed; idle WebView2 surface hide disabled"
                                        );
                                    } else {
                                        tracing::error!(
                                            "RemoveWindowSubclass failed during top-level rollback; keeping subclass context alive to prevent UAF"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let (lock, cvar) = &state.surface_ready;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cvar.notify_all();
    });
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn should_free_subclass_ctx_after_remove(removed: i32) -> bool {
    removed != 0
}

fn can_suspend_webview_flags(
    player_active: bool,
    pip_active: bool,
    party_active: bool,
    p2p_active: bool,
) -> bool {
    !player_active && !pip_active && !party_active && !p2p_active
}

fn can_suspend_webview(state: &AppState) -> bool {
    let player_active = state
        .player
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    let pip_active = state
        .pip_state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active;
    let party_active = state.facade().ok().is_some_and(|f| f.party_is_active());
    let p2p_active = state
        .p2p_stats_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|(_, h)| !h.inner().is_finished())
        || state
            .facade()
            .ok()
            .is_some_and(|f| f.active_p2p_stream_id().is_some());
    can_suspend_webview_flags(player_active, pip_active, party_active, p2p_active)
}

#[cfg(target_os = "windows")]
pub(crate) fn sync_windows_webview2_memory_level(window: &WebviewWindow, state: &Arc<AppState>) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        ICoreWebView2_19,
    };
    use windows_core::Interface;

    if state.window_destroyed.load(Ordering::SeqCst) || state.quitting.load(Ordering::SeqCst) {
        return;
    }
    let st = Arc::clone(state);
    let _ = window.with_webview(move |wv| {
        if st.window_destroyed.load(Ordering::SeqCst) || st.quitting.load(Ordering::SeqCst) {
            return;
        }
        let low = st.webview_hidden_to_tray.load(Ordering::SeqCst)
            || st
                .player
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some();
        let level = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        let controller = wv.controller();
        unsafe {
            if let Ok(core) = controller.CoreWebView2()
                && let Ok(wv19) = core.cast::<ICoreWebView2_19>()
            {
                let _ = wv19.SetMemoryUsageTargetLevel(level);
            }
        }
    });
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn sync_windows_webview2_memory_level(_window: &WebviewWindow, _state: &Arc<AppState>) {}

#[cfg(target_os = "linux")]
fn apply_linux_prelaunch_memory_pressure() {
    use webkit2gtk::{MemoryPressureSettings, WebsiteDataManager};

    let tier = nuvio_core::RamTier::from_total_bytes(nuvio_core::detect_total_ram_bytes());
    let policy = nuvio_mpv::surface::linux::resolve_webkit_memory_policy(tier);
    let mut settings = MemoryPressureSettings::new();
    settings.set_memory_limit(policy.memory_limit_mb);
    settings.set_conservative_threshold(policy.conservative_threshold);
    settings.set_strict_threshold(policy.strict_threshold);
    settings.set_poll_interval(policy.poll_interval_secs);
    settings.set_kill_threshold(policy.kill_threshold);
    // Applies to WebKit network processes created after this call. Tauri v2 /
    // tauri-runtime-wry 2.14.0 constructs `WebContext` internally without exposing
    // the construct-only `memory-pressure-settings` property for WebProcesses.
    WebsiteDataManager::set_memory_pressure_settings(&mut settings);
    tracing::debug!(?tier, ?policy, "configured WebKitGTK memory pressure policy");
}

#[cfg(target_os = "linux")]
fn configure_linux_webkitgtk(window: &WebviewWindow) {
    let _ = window.with_webview(move |wv| {
        use webkit2gtk::{CacheModel, WebContextExt, WebViewExt};
        let wk_webview = wv.inner();
        if let Some(context) = wk_webview.context() {
            context.set_cache_model(CacheModel::DocumentViewer);
        }
    });
}

#[cfg(target_os = "macos")]
fn prune_macos_wkwebview_caches(window: &WebviewWindow, state: &Arc<AppState>) {
    if state.window_destroyed.load(Ordering::SeqCst) || state.quitting.load(Ordering::SeqCst) {
        return;
    }
    let st = Arc::clone(state);
    let _ = window.with_webview(move |_wv| {
        if st.window_destroyed.load(Ordering::SeqCst) || st.quitting.load(Ordering::SeqCst) {
            return;
        }
        use objc2_foundation::{MainThreadMarker, NSDate, NSSet, NSString};
        use objc2_web_kit::{
            WKWebsiteDataStore, WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache,
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        unsafe {
            let store = WKWebsiteDataStore::defaultDataStore(mtm);
            // Prune only regenerable disk/memory caches; never touch cookies or web storage.
            let types: objc2::rc::Retained<NSSet<NSString>> = NSSet::from_slice(&[
                WKWebsiteDataTypeDiskCache,
                WKWebsiteDataTypeMemoryCache,
            ]);
            let since = NSDate::dateWithTimeIntervalSince1970(0.0);
            let handler: block2::RcBlock<dyn Fn()> = block2::RcBlock::new(|| {});
            store.removeDataOfTypes_modifiedSince_completionHandler(&types, &since, &handler);
        }
    });
}

fn has_active_background_jobs(state: &AppState) -> bool {
    let Ok(facade) = state.facade() else {
        return true;
    };
    if facade.party_is_active() {
        return true;
    }
    let p2p_active = state
        .p2p_stats_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|(_, h)| !h.inner().is_finished())
        || facade.active_p2p_stream_id().is_some();
    if p2p_active {
        return true;
    }
    let downloads_active = facade.has_active_downloads_any_profile().unwrap_or(true);
    if downloads_active {
        return true;
    }
    if tokio::runtime::Handle::try_current().is_ok() {
        // Defer daemon handoff when already inside a Tokio runtime to avoid nested block_on panic.
        return true;
    }
    let f = Arc::clone(&facade);
    tauri::async_runtime::block_on(async move {
        tokio::time::timeout(Duration::from_millis(50), f.usenet_get_stats()).await
    })
    .ok()
    .and_then(|v| v.get("running").and_then(|b| b.as_bool()))
    .unwrap_or(true)
}

fn current_resume_state_path() -> Result<std::path::PathBuf, String> {
    let data_dir = nuvio_daemon::resolve_app_data_dir()
        .ok_or_else(|| "cannot resolve NuvioAir app data directory".to_owned())?;
    Ok(nuvio_daemon::resume_state_path(&data_dir))
}

#[tauri::command]
fn save_ui_resume_state(
    state: State<'_, Arc<AppState>>,
    route: String,
    profile_index: i64,
    scroll_anchor: f64,
) -> Result<(), String> {
    let path = current_resume_state_path()?;
    let ultra_low_active = state
        .facade()
        .ok()
        .map(|f| {
            let sys = f.system_settings();
            sys.minimize_to_tray && sys.ultra_low_tray_ram
        })
        .unwrap_or(false);
    if !ultra_low_active {
        // Keep ordinary launches clean: remove any stale resume state file when disabled.
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    let active_profile = if profile_index >= 1 {
        profile_index
    } else {
        state
            .facade()
            .ok()
            .map(|f| f.active_profile_index())
            .unwrap_or(1)
    };
    let resume = nuvio_daemon::UiResumeState {
        route,
        profile_index: active_profile,
        scroll_anchor,
        updated_at_ms: nuvio_daemon::now_epoch_ms(),
    };
    nuvio_daemon::save_resume_state_atomic(&path, &resume).map_err(|e| e.to_string())
}

#[tauri::command]
fn take_ui_resume_state() -> Result<Option<nuvio_daemon::UiResumeState>, String> {
    let path = current_resume_state_path()?;
    Ok(nuvio_daemon::take_resume_state(
        &path,
        nuvio_daemon::now_epoch_ms(),
    ))
}

pub(crate) fn hide_main_window_to_tray(
    window: &WebviewWindow,
    state: &Arc<AppState>,
) -> Result<(), String> {
    // When Ultra-Low Tray RAM mode is enabled and all playback/background jobs are idle,
    // hand tray ownership off to `nuvio-daemon` and exit cleanly to release 100% of WebView RAM.
    if state.tray_available.load(Ordering::SeqCst)
        && !state.quitting.load(Ordering::SeqCst)
        && let Ok(facade) = state.facade()
    {
        let sys = facade.system_settings();
        if sys.minimize_to_tray && sys.ultra_low_tray_ram {
            let can_suspend = can_suspend_webview(state);
            let busy = if can_suspend {
                has_active_background_jobs(state)
            } else {
                true
            };
            if nuvio_daemon::should_handoff_to_daemon(sys.ultra_low_tray_ram, can_suspend, busy) {
                let now_ms = nuvio_daemon::now_epoch_ms();
                let resume_state = current_resume_state_path()
                    .ok()
                    .and_then(|p| nuvio_daemon::load_resume_state(&p, now_ms))
                    .unwrap_or_else(|| {
                        nuvio_daemon::UiResumeState::fallback(facade.active_profile_index(), now_ms)
                    });
                match crate::tray::handoff_to_daemon(resume_state, std::process::id()) {
                    Ok(()) => {
                        let app = window.app_handle().clone();
                        state.quitting.store(true, Ordering::SeqCst);
                        flush_pending_bounds(state);
                        crate::tray::remove_tray(&app, &state._tray);
                        sync_windows_idle_playback_visibility(&app, window, state, false);
                        teardown_player(&app, state);
                        shutdown_facade_blocking(state);
                        app.exit(0);
                        return Ok(());
                    }
                    Err(err) => {
                        tracing::warn!(
                            %err,
                            "nuvio-daemon handoff failed; falling back to in-process tray hide"
                        );
                    }
                }
            }
        }
    }

    window.hide().map_err(|e| e.to_string())?;
    state.webview_idle_hide_gen.fetch_add(1, Ordering::AcqRel);
    state
        .webview_hidden_for_idle_playback
        .store(false, Ordering::Release);
    let was_hidden = state.webview_hidden_to_tray.swap(true, Ordering::SeqCst);
    if was_hidden {
        return Ok(());
    }
    if !can_suspend_webview(state)
        || state.window_destroyed.load(Ordering::SeqCst)
        || state.quitting.load(Ordering::SeqCst)
    {
        return Ok(());
    }
    trim_after_tray_hide(state);
    let my_gen = state.webview_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
    #[cfg(target_os = "windows")]
    {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, ICoreWebView2_3, ICoreWebView2_19,
        };
        use webview2_com::TrySuspendCompletedHandler;
        use windows_core::Interface;

        let app = window.app_handle().clone();
        let st = Arc::clone(state);
        let _ = window.with_webview(move |wv| {
            if st.webview_suspend_gen.load(Ordering::SeqCst) != my_gen
                || !st.webview_hidden_to_tray.load(Ordering::SeqCst)
                || !can_suspend_webview(&st)
                || st.window_destroyed.load(Ordering::SeqCst)
                || st.quitting.load(Ordering::SeqCst)
            {
                return;
            }
            let controller = wv.controller();
            unsafe {
                if let Ok(core) = controller.CoreWebView2() {
                    if let Ok(wv19) = core.cast::<ICoreWebView2_19>() {
                        let _ = wv19.SetMemoryUsageTargetLevel(
                            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
                        );
                    }
                    let _ = controller.SetIsVisible(false);
                    if let Ok(wv3) = core.cast::<ICoreWebView2_3>() {
                        let handler = TrySuspendCompletedHandler::create(Box::new(move |hr, ok| {
                            if st.webview_suspend_gen.load(Ordering::SeqCst) != my_gen {
                                if !st.webview_hidden_to_tray.load(Ordering::SeqCst) {
                                    resume_main_window_webview(&app);
                                }
                            } else if hr.is_err() || !ok {
                                tracing::debug!(?hr, ok, "WebView2 TrySuspend did not suspend");
                            }
                            Ok(())
                        }));
                        let _ = wv3.TrySuspend(&handler);
                    }
                } else {
                    let _ = controller.SetIsVisible(false);
                }
            }
        });
    }
    #[cfg(target_os = "macos")]
    prune_macos_wkwebview_caches(window, state);
    #[cfg(not(target_os = "windows"))]
    let _ = my_gen;
    Ok(())
}

pub(crate) fn resume_main_window_webview(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    if state.window_destroyed.load(Ordering::SeqCst) || state.quitting.load(Ordering::SeqCst) {
        return;
    }
    let my_gen = state.webview_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
    state.webview_idle_hide_gen.fetch_add(1, Ordering::AcqRel);
    state
        .webview_hidden_for_idle_playback
        .store(false, Ordering::Release);
    state.overlay_idle_requested.store(false, Ordering::Release);
    state.webview_hidden_to_tray.store(false, Ordering::SeqCst);
    #[cfg(target_os = "windows")]
    {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, ICoreWebView2_3, ICoreWebView2_19,
        };
        use windows_core::Interface;

        let st = Arc::clone(&state);
        let win_clone = window.clone();
        let _ = window.with_webview(move |wv| {
            if st.webview_suspend_gen.load(Ordering::SeqCst) != my_gen
                || st.webview_hidden_to_tray.load(Ordering::SeqCst)
                || st.window_destroyed.load(Ordering::SeqCst)
                || st.quitting.load(Ordering::SeqCst)
            {
                return;
            }
            let player_active = st
                .player
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some();
            let level = if player_active {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            };
            let controller = wv.controller();
            unsafe {
                if player_active {
                    restore_windows_webview2_visibility_and_focus(&controller);
                } else {
                    let _ = controller.SetIsVisible(true);
                }
                if let Ok(core) = controller.CoreWebView2() {
                    if let Ok(wv3) = core.cast::<ICoreWebView2_3>() {
                        let _ = wv3.Resume();
                    }
                    if let Ok(wv19) = core.cast::<ICoreWebView2_19>() {
                        let _ = wv19.SetMemoryUsageTargetLevel(level);
                    }
                }
            }
            if player_active {
                let _ = win_clone.emit(
                    "player://overlay-wake",
                    serde_json::json!({ "reason": "tray_resume", "vk": null }),
                );
                write_bench_telemetry(&st, None, true);
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (window, my_gen);
}

fn forward_deep_links<'a>(state: &AppState, args: impl IntoIterator<Item = &'a str>) {
    let Ok(facade) = state.facade() else {
        return;
    };
    for arg in args {
        let _ = facade.handle_deep_link_raw(arg);
    }
}

fn main() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        // Cap glibc malloc arenas before Tokio/GTK/libmpv spawn worker threads.
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    // Set C numeric locale once before any threads (Tauri/Tokio/tracing) start (MT-Safety).
    nuvio_mpv::init_process_locale_early();
    nuvio_core::ensure_rustls_ring_provider();
    let _tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .thread_name("nuvio-tokio")
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
    tauri::async_runtime::set(_tokio_rt.handle().clone());
    let started_at = Instant::now();
    let cli = CliArgs::parse();

    // Linux runtime probe must execute before GTK/WebKitGTK initializes.
    #[cfg(target_os = "linux")]
    {
        let probe = nuvio_mpv::surface::linux::collect_system_probe();
        let plan = nuvio_mpv::surface::linux::probe_linux_plan(&probe);
        nuvio_mpv::surface::linux::apply_boot_env(&plan);
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    #[cfg(target_os = "linux")]
    apply_linux_prelaunch_memory_pressure();

    let state = Arc::new(AppState {
        started_at,
        startup_ms: Mutex::new(None),
        bench_startup: cli.bench_startup,
        auto_exit_ms: cli.auto_exit_ms,
        bench_reported: AtomicBool::new(false),
        auto_play_path: cli.play_path,
        video_host_mode: VideoHostMode::from_env(),
        surface_target: Mutex::new(None),
        surface_ready: (Mutex::new(false), Condvar::new()),
        child_video_hwnd: Mutex::new(None),
        player: Mutex::new(None),
        player_gen: AtomicU64::new(0),
        party_last_telemetry_ms: Arc::new(AtomicU64::new(0)),
        party_telemetry_inflight: Arc::new(AtomicBool::new(false)),
        party_seek_debounce_seq: Arc::new(AtomicU64::new(0)),
        party_pending_seek: Arc::new(Mutex::new(None)),
        window_destroyed: AtomicBool::new(false),
        quitting: Arc::new(AtomicBool::new(false)),
        shutdown_started: AtomicBool::new(false),
        shutdown_done: Arc::new((Mutex::new(false), Condvar::new())),
        tray_available: AtomicBool::new(false),
        webview_suspend_gen: AtomicU64::new(0),
        webview_hidden_to_tray: AtomicBool::new(false),
        webview_hidden_for_idle_playback: AtomicBool::new(false),
        overlay_idle_requested: AtomicBool::new(false),
        overlay_idle_skip_windows: Mutex::new(None),
        webview_idle_hide_gen: AtomicU64::new(0),
        idle_hide_started_at: Mutex::new(None),
        idle_hide_cursor_packed: AtomicI64::new(0),
        idle_subclass_installed: AtomicBool::new(false),
        idle_top_subclass_installed: AtomicBool::new(false),
        idle_wake_count: AtomicU64::new(0),
        bench_telemetry_last_write: Mutex::new(None),
        bench_telemetry_last_snap: Mutex::new(None),
        bench_telemetry_path: std::env::var_os("NUVIO_BENCH_TELEMETRY_FILE")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from),
        fullscreen_restore_maximized: Mutex::new(false),
        fullscreen: AtomicBool::new(false),
        maximized: AtomicBool::new(false),
        pip_active: AtomicBool::new(false),
        pending_bounds: Mutex::new(None),
        last_bounds_save: Mutex::new(Instant::now()),
        facade: OnceLock::new(),
        pip_state: Mutex::new(PipState::new(
            Arc::new(PipAspectLock::default()),
            current_pip_capability(),
        )),
        pip_transition_lock: Mutex::new(()),
        trailer_frame_channel: Arc::new(Mutex::new(None)),
        trailer_reap_task: Mutex::new(None),
        trailer_session_gen: AtomicU64::new(0),
        p2p_stats_task: Mutex::new(None),
        p2p_stats_sub_id: AtomicU64::new(0),
        downloads_progress_task: Mutex::new(None),
        downloads_progress_sub_id: AtomicU64::new(0),
        media_controls_task: Mutex::new(None),
        gamepad_channel: Arc::new(Mutex::new(None)),
        gamepad_poller: Mutex::new(None),
        _tray: Mutex::new(None),
    });

    let cold_start_args = cli.raw_args;
    let setup_state = Arc::clone(&state);
    let event_state = Arc::clone(&state);
    let run_state = Arc::clone(&state);

    let app = tauri::Builder::default()
        // Register single-instance FIRST so second launches forward argv and focus cleanly (`P1-04`).
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(st) = app.try_state::<Arc<AppState>>() {
                forward_deep_links(&st, argv.iter().skip(1).map(String::as_str));
            }
            focus_main_window(app);
        }))
        .plugin(tauri_plugin_deep_link::init())
        .register_asynchronous_uri_scheme_protocol("nuvio-img", |ctx, request, responder| {
            let Some(st) = ctx.app_handle().try_state::<Arc<AppState>>() else {
                responder.respond(
                    tauri::http::Response::builder()
                        .status(503)
                        .body(Vec::new())
                        .expect("503 response"),
                );
                return;
            };
            let Ok(facade) = st.facade() else {
                responder.respond(
                    tauri::http::Response::builder()
                        .status(503)
                        .body(Vec::new())
                        .expect("503 response"),
                );
                return;
            };
            protocols::handle_img_request(facade.images_cache_dir(), facade, request, responder);
        })
        .register_asynchronous_uri_scheme_protocol("nuvio-palette", |ctx, request, responder| {
            let Some(st) = ctx.app_handle().try_state::<Arc<AppState>>() else {
                responder.respond(
                    tauri::http::Response::builder()
                        .status(503)
                        .body(Vec::new())
                        .expect("503 response"),
                );
                return;
            };
            let Ok(facade) = st.facade() else {
                responder.respond(
                    tauri::http::Response::builder()
                        .status(503)
                        .body(Vec::new())
                        .expect("503 response"),
                );
                return;
            };
            protocols::handle_palette_request(facade.images_cache_dir(), facade, request, responder);
        })
        .register_asynchronous_uri_scheme_protocol("nuvio-asset", |ctx, request, responder| {
            let Some(st) = ctx.app_handle().try_state::<Arc<AppState>>() else {
                responder.respond(
                    tauri::http::Response::builder()
                        .status(503)
                        .body(Vec::new())
                        .expect("503 response"),
                );
                return;
            };
            let Ok(facade) = st.facade() else {
                responder.respond(
                    tauri::http::Response::builder()
                        .status(503)
                        .body(Vec::new())
                        .expect("503 response"),
                );
                return;
            };
            protocols::handle_asset_request(facade, request, responder);
        })
        .register_asynchronous_uri_scheme_protocol("nuvio-sub", |ctx, request, responder| {
            let Some(st) = ctx.app_handle().try_state::<Arc<AppState>>() else {
                responder.respond(
                    tauri::http::Response::builder()
                        .status(503)
                        .body(Vec::new())
                        .expect("503 response"),
                );
                return;
            };
            let Ok(facade) = st.facade() else {
                responder.respond(
                    tauri::http::Response::builder()
                        .status(503)
                        .body(Vec::new())
                        .expect("503 response"),
                );
                return;
            };
            protocols::handle_sub_request(facade, request, responder);
        })
        .manage(state)
        .setup(move |app| {
            let paths = AppPaths::resolve().map_err(|e| e.to_string())?;
            let ui_host = Arc::new(TauriUiHost::new(
                app.handle().clone(),
                Arc::clone(&setup_state.trailer_frame_channel),
            ));
            let facade = Arc::new(AppFacade::open(paths, ui_host).map_err(|e| e.to_string())?);
            let _ = setup_state.facade.set(Arc::clone(&facade));
            let facade_bg = Arc::clone(&facade);
            tauri::async_runtime::spawn(async move {
                facade_bg.run_background_startup().await;
            });

            let reap_facade = Arc::clone(&facade);
            let reap_quitting = Arc::clone(&setup_state.quitting);
            let reap_handle = tauri::async_runtime::spawn(async move {
                loop {
                    AppFacade::wait_trailer_reap_tick().await;
                    if reap_quitting.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(mut eng) = reap_facade.trailer_engine().lock() {
                        eng.reap_if_idle(Instant::now());
                    }
                }
            });
            *setup_state
                .trailer_reap_task
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(reap_handle);

            // Queue any cold-start deep-link CLI arguments to drain during `app_ready`.
            forward_deep_links(&setup_state, cold_start_args.iter().map(String::as_str));

            if let Err(err) = windows_uri::register_windows_uri_schemes() {
                tracing::warn!(%err, "failed to register Windows HKCU URI schemes");
            }

            let initial_theme = facade.get_theme().unwrap_or_default();
            let initial_prefs = facade.get_shell_prefs().unwrap_or_default();
            let initial_icon = facade.get_active_icon();

            sync_gamepad_poller(app.handle(), &setup_state, initial_prefs.controller_enabled);

            let quit_app = app.handle().clone();
            let quit_state = Arc::clone(&setup_state);
            let on_quit = Arc::new(move || {
                flush_pending_bounds(&quit_state);
                teardown_player(&quit_app, &quit_state);
                shutdown_facade_blocking(&quit_state);
            });
            crate::tray::dismiss_running_daemon();
            match build_tray(
                app.handle(),
                initial_icon,
                Arc::clone(&setup_state.quitting),
                on_quit,
            ) {
                Ok(tray_icon) => {
                    *setup_state._tray.lock().unwrap_or_else(|e| e.into_inner()) = Some(tray_icon);
                    setup_state.tray_available.store(true, Ordering::SeqCst);
                }
                Err(err) => {
                    setup_state.tray_available.store(false, Ordering::SeqCst);
                    tracing::warn!(%err, "system tray initialization failed; continuing without tray");
                }
            }

            if let Some(window) = app.get_webview_window("main") {
                #[cfg(target_os = "windows")]
                {
                    let _ = window.set_decorations(false);
                    let _ = window.set_shadow(true);
                }
                let should_maximize = restore_window_bounds(&window, &facade);
                apply_chrome_for_theme(&window, &initial_theme);
                let _ = update_tray_and_window_icon(app.handle(), initial_icon);
                #[cfg(target_os = "windows")]
                {
                    configure_windows_webview2(&window, Arc::clone(&setup_state));
                    if let Ok(hwnd) = window.hwnd() {
                        if let Err(err) = facade.os_attach_media_controls_hwnd(hwnd.0 as isize) {
                            tracing::warn!(%err, "failed to attach Windows SMTC to main HWND");
                        }
                        setup_state.maximized.store(should_maximize, Ordering::SeqCst);
                        nuvio_mpv::surface::windows::apply_window_corner_preference(
                            hwnd.0 as isize,
                            !should_maximize,
                        );
                    }
                }
                #[cfg(target_os = "linux")]
                configure_linux_webkitgtk(&window);
                #[cfg(not(target_os = "windows"))]
                {
                    if let Err(err) = facade.os_attach_media_controls_hwnd(0) {
                        tracing::warn!(%err, "failed to initialize OS media controls");
                    }
                }
                if should_maximize {
                    let _ = window.maximize();
                }
                if !window.is_visible().unwrap_or(false) {
                    let _ = window.show();
                }
            }
            let mut media_rx = facade.os_subscribe_media_commands();
            let media_app = app.handle().clone();
            let media_state = Arc::clone(&setup_state);
            let media_handle = tauri::async_runtime::spawn(async move {
                while let Some(cmd) = media_rx.recv().await {
                    handle_os_media_command(&media_app, &media_state, cmd);
                }
            });
            *setup_state
                .media_controls_task
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(media_handle);
            Ok(())
        })
        .on_window_event(move |window, event| match event {
            WindowEvent::Resized(size) => {
                #[cfg(target_os = "windows")]
                {
                    let child_hwnd = *event_state
                        .child_video_hwnd
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Some(child) = child_hwnd {
                        nuvio_mpv::surface::windows::resize_child_hwnd(
                            child,
                            size.width as i32,
                            size.height as i32,
                        );
                    }
                }
                let (pip_active, pip_correction) = {
                    let mut pip = event_state
                        .pip_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let correction = if pip.active {
                        if size.width > 0 && size.height > 0 {
                            let aspect = f64::from(pip.aspect_lock().load());
                            let target_h = (f64::from(size.width) / aspect).round().max(1.0) as i32;
                            if (size.height as i32 - target_h).abs() > 2 {
                                pip.bounds.width = size.width as i32;
                                pip.bounds.height = target_h;
                                Some(PhysicalSize::new(size.width, target_h as u32))
                            } else {
                                pip.bounds.width = size.width as i32;
                                pip.bounds.height = size.height as i32;
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    (pip.active, correction)
                };
                if let Some(corrected) = pip_correction {
                    let _ = window.set_size(corrected);
                }
                let actual_fs = window.is_fullscreen().unwrap_or(false);
                if !actual_fs && event_state.fullscreen.load(Ordering::SeqCst) {
                    if let Ok(mut restore_max) = event_state.fullscreen_restore_maximized.try_lock() {
                        *restore_max = false;
                        event_state.fullscreen.store(false, Ordering::SeqCst);
                        #[cfg(target_os = "windows")]
                        if let Ok(hwnd) = window.hwnd() {
                            let is_max = window.is_maximized().unwrap_or(false);
                            nuvio_mpv::surface::windows::apply_window_corner_preference(
                                hwnd.0 as isize,
                                !is_max,
                            );
                        }
                        let _ = window.emit("window:fullscreen-changed", false);
                    }
                }
                if !event_state.fullscreen.load(Ordering::SeqCst) && !actual_fs && !pip_active {
                    let is_max = window.is_maximized().unwrap_or(false);
                    let prev = event_state.maximized.swap(is_max, Ordering::SeqCst);
                    if prev != is_max {
                        #[cfg(target_os = "windows")]
                        if let Ok(hwnd) = window.hwnd() {
                            nuvio_mpv::surface::windows::apply_window_corner_preference(
                                hwnd.0 as isize,
                                !is_max,
                            );
                        }
                        let _ = window.emit("window:maximized-changed", is_max);
                    }
                }
                record_floating_bounds(window, &event_state);
            }
            WindowEvent::Moved(_) => {
                let pip_active = event_state
                    .pip_state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active;
                if !pip_active {
                    record_floating_bounds(window, &event_state);
                }
            }
            WindowEvent::Focused(focused) => {
                if let Some(poller) = event_state
                    .gamepad_poller
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                {
                    poller.set_window_focused(*focused);
                }
                if *focused {
                    if event_state.webview_hidden_to_tray.load(Ordering::SeqCst) {
                        resume_main_window_webview(window.app_handle());
                    }
                    if let Ok(facade) = event_state.facade() {
                        tauri::async_runtime::spawn(async move {
                            facade.run_foreground_refresh_throttled().await;
                        });
                    }
                }
            }
            WindowEvent::CloseRequested { api, .. } => {
                flush_pending_bounds(&event_state);
                let close_to_tray = event_state
                    .facade()
                    .ok()
                    .and_then(|f| f.get_shell_prefs().ok())
                    .map(|p| p.close_to_tray)
                    .unwrap_or(false);
                if close_to_tray
                    && event_state.tray_available.load(Ordering::SeqCst)
                    && !event_state.quitting.load(Ordering::SeqCst)
                {
                    api.prevent_close();
                    if let Some(wv_win) = window.app_handle().get_webview_window(window.label()) {
                        let _ = hide_main_window_to_tray(&wv_win, &event_state);
                    } else {
                        let _ = window.hide();
                    }
                } else {
                    event_state.quitting.store(true, Ordering::SeqCst);
                    if let Some(wv_win) = window.app_handle().get_webview_window(window.label()) {
                        sync_windows_idle_playback_visibility(
                            window.app_handle(),
                            &wv_win,
                            &event_state,
                            false,
                        );
                    } else {
                        event_state
                            .webview_idle_hide_gen
                            .fetch_add(1, Ordering::AcqRel);
                        event_state
                            .webview_hidden_for_idle_playback
                            .store(false, Ordering::Release);
                    }
                    teardown_player(window.app_handle(), &event_state);
                    shutdown_facade_blocking(&event_state);
                }
            }
            WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
                if let Some(first) = paths.first() {
                    let _ = window.emit("nuvio://file-drop", first.display().to_string());
                }
            }
            WindowEvent::Destroyed => {
                flush_pending_bounds(&event_state);
                event_state.window_destroyed.store(true, Ordering::SeqCst);
                abort_subscription_tasks(&event_state);
                teardown_player(window.app_handle(), &event_state);
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            app_ready,
            get_runtime_info,
            get_locale_bundle,
            set_locale,
            list_locales,
            set_theme,
            set_amoled,
            set_custom_theme_gradient,
            set_shell_prefs,
            set_app_icon,
            list_app_icons,
            switch_profile,
            play_sfx,
            set_secret,
            has_secret,
            clear_secret,
            wipe_local_data,
            get_splash_data,
            subscribe_gamepad,
            open_external_url,
            copy_clipboard,
            window_toggle_fullscreen,
            window_minimize,
            window_toggle_maximize,
            window_is_maximized,
            window_start_dragging,
            window_close_or_hide,
            pick_media_file,
            player_open,
            player_set_overlay_idle,
            player_command,
            // Phase 2: Auth & Server (16)
            auth_get_state,
            member_get_access,
            auth_sign_in_email,
            auth_sign_up_email,
            auth_sign_in_offline_guest,
            auth_sign_out,
            auth_delete_account,
            auth_dismiss_signed_out_notice,
            auth_device_link_start,
            auth_device_link_poll,
            auth_device_link_cancel,
            server_get_status,
            server_discover,
            server_use_custom,
            server_use_official,
            network_refresh_status,
            // Phase 2: Profiles & PIN (12)
            profile_list,
            profile_create,
            profile_update,
            profile_delete,
            profile_preload,
            profile_set_remember_last,
            profile_verify_pin,
            profile_set_pin,
            profile_clear_pin,
            profile_clear_pin_with_password,
            profile_list_avatars,
            profile_list_backgrounds,
            // Phase 2: Cloud Sync (2)
            sync_get_status,
            sync_pull_now,
            // Phase 2: Metadata Settings (9)
            metadata_get_tmdb_settings,
            metadata_set_tmdb_settings,
            metadata_set_tmdb_api_key,
            metadata_get_mdblist_settings,
            metadata_set_mdblist_settings,
            metadata_set_mdblist_api_key,
            metadata_mdblist_oauth_start,
            metadata_mdblist_oauth_poll,
            metadata_mdblist_oauth_disconnect,
            // Phase 3: Discovery / Home / Catalog / Search / Details / Person / EntityBrowse (18)
            catalog_home_load,
            catalog_home_complete_rows,
            catalog_home_settings_get,
            catalog_home_settings_patch,
            catalog_open,
            catalog_load_more,
            catalog_save_scroll,
            catalog_discover_init,
            catalog_discover_query,
            catalog_search_start,
            catalog_search_cancel,
            catalog_search_history_get,
            catalog_search_history_remove,
            catalog_search_history_clear,
            catalog_details_load,
            catalog_details_settings_patch,
            catalog_person_load,
            catalog_entity_browse_load,
            // Phase 3: Library / Collections / Calendar / Shuffle (19)
            library_get_state,
            library_add_item,
            library_remove_item,
            library_set_status,
            library_toggle_watched,
            library_mark_previous_watched,
            library_mark_season_watched,
            library_list_upsert,
            library_list_delete,
            collections_list,
            collections_save,
            collections_delete,
            collections_reorder,
            collections_export_json,
            collections_import_json,
            collections_folder_load,
            calendar_get,
            calendar_refresh,
            shuffle_pick,
            // Phase 4: Addons / Plugins / Streams / Debrid (24)
            addons_list,
            addons_add,
            addons_confirm_tracking,
            addons_remove,
            addons_set_enabled,
            addons_reorder,
            addons_refresh,
            plugins_list,
            plugins_add_repo,
            plugins_remove_repo,
            plugins_refresh,
            plugins_set_scraper_enabled,
            plugins_get_settings,
            plugins_save_settings,
            plugins_test_scraper,
            streams_open,
            streams_cancel,
            streams_resolve_debrid,
            debrid_status,
            debrid_set_key,
            debrid_disconnect,
            debrid_device_start,
            debrid_device_poll,
            debrid_cloud_library,
            debrid_cloud_resolve_file,
            // Phase 5: Player, PiP, External Players, Trailers, Skip & Subtitles (23)
            player_action,
            player_get_stream_info,
            player_toggle_pip,
            player_set_pip_locked,
            player_drag_pip_start,
            player_resize_pip,
            external_players_list,
            external_players_set_custom,
            external_players_launch,
            external_player_pick_custom,
            trailer_resolve,
            trailer_open_embedded,
            trailer_set_muted,
            trailer_close,
            skip_fetch_intervals,
            skip_submit_intro,
            skip_parental_guide,
            subtitles_fetch_online,
            subtitles_get_style,
            subtitles_set_style,
            subtitles_list_fonts,
            subtitles_import_font,
            subtitles_remove_font,
            // Phase 6: P2P, Usenet, 4 Media Servers & Resumable Downloads (35)
            p2p_status,
            p2p_install_engine,
            p2p_set_consent,
            p2p_set_settings,
            p2p_clear_cache,
            p2p_open_stream,
            p2p_close_stream,
            p2p_subscribe_stats,
            p2p_unsubscribe_stats,
            usenet_status,
            usenet_install_sidecar,
            usenet_get_sources,
            usenet_save_sources,
            usenet_test_nntp,
            usenet_tune_nntp,
            usenet_get_diagnostics,
            usenet_get_stats,
            usenet_clear_unplayable,
            servers_list,
            servers_sign_in_jellyfin_emby,
            servers_plex_pin_start,
            servers_plex_pin_poll,
            servers_plex_connect,
            servers_silo_login,
            servers_toggle,
            servers_remove,
            servers_select_libraries,
            downloads_list,
            downloads_enqueue,
            downloads_pause,
            downloads_resume,
            downloads_retry,
            downloads_cancel,
            downloads_remove,
            downloads_open_folder,
            downloads_find_playable,
            downloads_set_concurrency,
            downloads_subscribe_progress,
            downloads_unsubscribe_progress,
            // Phase 7: AutoSync V2 / AudioSync & Watch Party (17)
            autosync_get_settings,
            autosync_set_settings,
            autosync_run,
            autosync_cancel,
            autosync_install_asr,
            autosync_remove_asr,
            party_get_state,
            party_create,
            party_join,
            party_leave,
            party_end,
            party_check_enabled,
            party_set_host_only,
            party_set_sharing,
            party_update_media,
            party_kick_member,
            party_transfer_host,
            party_send_chat,
            party_fetch_chat,
            party_validate_share_target,
            system_get_uri_handler_status,
            system_register_uri_handler,
            // Phase 8: Trackers, Settings, Membership, Diagnostics, Updater & About (22)
            trackers_get_status,
            trackers_set_settings,
            trackers_trakt_auth_start,
            trackers_trakt_auth_poll,
            trackers_trakt_disconnect,
            trackers_simkl_auth_start,
            trackers_simkl_auth_poll,
            trackers_simkl_disconnect,
            trackers_sync_now,
            watching_check_resume,
            settings_get_all,
            settings_update_layout,
            settings_update_playback,
            settings_update_system,
            settings_clear_cw_cache,
            membership_get_overview,
            diagnostics_list_logs,
            diagnostics_clear_logs,
            diagnostics_export_logs,
            updater_check,
            updater_install,
            about_get_licenses,
            about_get_supporters,
            save_ui_resume_state,
            take_ui_resume_state,
        ])
        .build(tauri::generate_context!())
        .expect("error building nuvioAir desktop host");

    app.run(move |app_handle, event| match event {
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Opened { urls } => {
            if let Some(st) = app_handle.try_state::<Arc<AppState>>() {
                forward_deep_links(&st, urls.iter().map(|u| u.as_str()));
            }
            focus_main_window(app_handle);
        }
        tauri::RunEvent::ExitRequested { .. } => {
            flush_pending_bounds(&run_state);
            run_state.quitting.store(true, Ordering::SeqCst);
            teardown_player(app_handle, &run_state);
            shutdown_facade_blocking(&run_state);
        }
        tauri::RunEvent::Exit => {
            run_state.quitting.store(true, Ordering::SeqCst);
            abort_subscription_tasks(&run_state);
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::{
        GamepadEvent, can_suspend_webview_flags, format_player_http_headers, pack_point,
        should_ignore_keydown_repeat, should_wake_on_gamepad_event, should_wake_on_mouse_move,
        unpack_point, validate_player_open_target,
    };
    use nuvio_os::{GamepadButton, NavDirection};

    #[test]
    fn pack_unpack_point_round_trips_signed_coordinates() {
        for (x, y) in [(0, 0), (1920, 1080), (-1920, -240), (i32::MIN, i32::MAX)] {
            assert_eq!(unpack_point(pack_point(x, y)), (x, y));
        }
    }

    #[test]
    fn should_wake_on_mouse_move_filters_jitter_and_debounce() {
        assert!(!should_wake_on_mouse_move(100, 100, 100, 100, 500));
        assert!(!should_wake_on_mouse_move(100, 100, 102, 98, 500));
        assert!(!should_wake_on_mouse_move(100, 100, 150, 150, 119));
        assert!(should_wake_on_mouse_move(100, 100, 103, 100, 120));
        assert!(should_wake_on_mouse_move(100, 100, 100, 97, 250));
        assert!(should_wake_on_mouse_move(i32::MIN, 0, i32::MAX, 0, 120));
    }

    #[test]
    fn should_ignore_keydown_repeat_only_ignores_repeated_toggle_keys() {
        let repeat = 0x4000_0000isize;
        for vk in [0x20, 0x1B, 0x46, 0x4B, 0x4D, 0x50, 0x43, 0x41, 0x49, 0x53, 0x7A] {
            assert!(should_ignore_keydown_repeat(vk, repeat));
            assert!(!should_ignore_keydown_repeat(vk, 0));
        }
        assert!(!should_ignore_keydown_repeat(0x25, repeat)); // VK_LEFT
        assert!(!should_ignore_keydown_repeat(0x27, repeat)); // VK_RIGHT
        assert!(!should_ignore_keydown_repeat(0x26, repeat)); // VK_UP
    }

    #[test]
    fn format_player_http_headers_scopes_to_http_and_strips_controls() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("Referer".to_owned(), "https://example.com/".to_owned());
        map.insert("Referer: https://evil.example/?".to_owned(), "1".to_owned());
        map.insert("Bad Key".to_owned(), "1".to_owned());
        map.insert("Bad\r\nKey".to_owned(), "val".to_owned());
        map.insert("X-Bad-Val".to_owned(), "ok\nInjected: 1".to_owned());
        map.insert("Empty".to_owned(), "   ".to_owned());
        map.insert("Accept".to_owned(), "video/*, */*".to_owned());

        assert!(format_player_http_headers(r"C:\Movies\test.mkv", Some(map.clone())).is_empty());
        assert!(format_player_http_headers("/tmp/test.mkv", Some(map.clone())).is_empty());
        assert!(format_player_http_headers("http://127.0.0.1:8080/stream", Some(map.clone())).is_empty());
        assert!(format_player_http_headers("http://localhost:8080/stream", Some(map.clone())).is_empty());
        assert!(format_player_http_headers("http://[::1]:8080/stream", Some(map.clone())).is_empty());
        assert_eq!(
            format_player_http_headers("https://cdn.example.com/v.m3u8", Some(map)),
            vec![
                "Accept: video/*, */*".to_owned(),
                "Referer: https://example.com/".to_owned(),
            ]
        );
    }

    #[test]
    fn can_suspend_webview_flags_requires_all_activity_inactive() {
        assert!(can_suspend_webview_flags(false, false, false, false));
        assert!(!can_suspend_webview_flags(true, false, false, false));
        assert!(!can_suspend_webview_flags(false, true, false, false));
        assert!(!can_suspend_webview_flags(false, false, true, false));
        assert!(!can_suspend_webview_flags(false, false, false, true));
    }

    #[test]
    fn daemon_handoff_requires_ultra_low_idle_and_no_background_jobs() {
        assert!(nuvio_daemon::should_handoff_to_daemon(true, true, false));
        assert!(!nuvio_daemon::should_handoff_to_daemon(false, true, false));
        assert!(!nuvio_daemon::should_handoff_to_daemon(true, false, false));
        assert!(!nuvio_daemon::should_handoff_to_daemon(true, true, true));
    }

    #[test]
    fn validate_player_open_target_allows_http_and_local_paths_and_rejects_other_schemes() {
        assert!(validate_player_open_target("http://127.0.0.1:12345/stream").is_ok());
        assert!(validate_player_open_target("https://cdn.example.com/movie.mkv").is_ok());
        assert!(validate_player_open_target(r"C:\Movies\test.mkv").is_ok());
        assert!(validate_player_open_target("C:/Movies/test.mkv").is_ok());
        assert!(validate_player_open_target("/tmp/test.mkv").is_ok());
        assert!(validate_player_open_target("/tmp/dir:name/test.mkv").is_ok());

        for bad in [
            "",
            "http://",
            "https://",
            "magnet:?xt=urn:btih:f8fbe0647f697440692205118faf01c179686427",
            "MAGNET:?xt=urn:btih:abc",
            "a://foo",
            "stremio://detail/movie/tt0111070",
            "javascript:alert(1)",
            "file:///C:/Movies/test.mkv",
            "http:///no-host",
            "http://example.com/\nfoo",
            "C:\\Movies\\bad\x07.mkv",
        ] {
            assert!(
                validate_player_open_target(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn should_wake_on_gamepad_event_only_wakes_on_nav_and_action() {
        assert!(should_wake_on_gamepad_event(&GamepadEvent::Nav {
            dir: NavDirection::Left,
            repeated: false,
        }));
        assert!(should_wake_on_gamepad_event(&GamepadEvent::Nav {
            dir: NavDirection::Right,
            repeated: true,
        }));
        assert!(should_wake_on_gamepad_event(&GamepadEvent::Action {
            button: GamepadButton::South,
        }));
        assert!(!should_wake_on_gamepad_event(&GamepadEvent::Connected {
            id: 0,
            name: "Pad".to_owned(),
        }));
        assert!(!should_wake_on_gamepad_event(&GamepadEvent::Disconnected {
            id: 0,
        }));
        assert!(!should_wake_on_gamepad_event(&GamepadEvent::Scroll {
            delta_y: 1.5,
        }));
    }

    #[test]
    fn trim_helpers_keep_working_set_trim_tray_only() {
        let src = include_str!("main.rs")
            .split("#[cfg(test)]")
            .next()
            .expect("main.rs contains #[cfg(test)]");
        let fn_body = |sig: &str| {
            let start = src.find(sig).unwrap_or_else(|| panic!("missing {sig}"));
            let rest = &src[start..];
            let end = rest.find("\n}\r\n").or_else(|| rest.find("\n}\n")).unwrap();
            &rest[..end]
        };

        let teardown_body = fn_body("fn trim_after_player_teardown(state: &AppState)");
        assert!(!teardown_body.contains("SetProcessWorkingSetSize"));
        assert!(!teardown_body.contains("trim_after_tray_hide"));
        assert!(teardown_body.contains("shrink_memory()"));
        assert!(teardown_body.contains("HeapCompact"));

        let tray_body = fn_body("fn trim_after_tray_hide(state: &AppState)");
        assert!(tray_body.contains("trim_after_player_teardown(state)"));
        assert!(
            tray_body.contains("SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX)")
        );

        let legacy_name = concat!("trim_host_memory_", "after_idle_or_teardown");
        assert!(!src.contains(legacy_name));
    }

    #[test]
    fn platform_memory_hooks_guardrails() {
        let src = include_str!("main.rs")
            .split("#[cfg(test)]")
            .next()
            .expect("main.rs contains #[cfg(test)]");
        let fn_body = |sig: &str| {
            let start = src.find(sig).unwrap_or_else(|| panic!("missing {sig}"));
            let rest = &src[start..];
            let end = rest.find("\n}\r\n").or_else(|| rest.find("\n}\n")).unwrap();
            &rest[..end]
        };

        let guard = "#[cfg(all(target_os = \"linux\", target_env = \"gnu\"))]";
        for needle in ["libc::mallopt(libc::M_ARENA_MAX, 2);", "libc::malloc_trim(0);"] {
            let idx = src
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle}"));
            let before = &src[idx.saturating_sub(240)..idx];
            assert!(
                before.contains(guard),
                "{needle} must be guarded by {guard}"
            );
        }

        assert!(!src.contains("WKProcessPool"));
        assert!(!src.contains("mimalloc"));

        let prune_body = fn_body("fn prune_macos_wkwebview_caches(window: &WebviewWindow, state: &Arc<AppState>)");
        assert!(prune_body.contains("WKWebsiteDataTypeDiskCache"));
        assert!(prune_body.contains("WKWebsiteDataTypeMemoryCache"));
        for forbidden in [
            "Cookies",
            "LocalStorage",
            "IndexedDB",
            "SessionStorage",
            "allWebsiteDataTypes",
        ] {
            assert!(
                !prune_body.contains(forbidden),
                "prune_macos_wkwebview_caches must not reference {forbidden}"
            );
        }
    }

    fn make_test_app_state() -> std::sync::Arc<super::AppState> {
        use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64};
        use std::sync::{Arc, Condvar, Mutex, OnceLock};
        use std::time::Instant;

        use nuvio_mpv::pip::{PipAspectLock, PipState, current_pip_capability};
        use nuvio_mpv::surface::windows::VideoHostMode;

        Arc::new(super::AppState {
            started_at: Instant::now(),
            startup_ms: Mutex::new(None),
            bench_startup: false,
            auto_exit_ms: None,
            bench_reported: AtomicBool::new(false),
            auto_play_path: None,
            video_host_mode: VideoHostMode::SameHwnd,
            surface_target: Mutex::new(None),
            surface_ready: (Mutex::new(false), Condvar::new()),
            child_video_hwnd: Mutex::new(None),
            player: Mutex::new(None),
            player_gen: AtomicU64::new(0),
            party_last_telemetry_ms: Arc::new(AtomicU64::new(0)),
            party_telemetry_inflight: Arc::new(AtomicBool::new(false)),
            party_seek_debounce_seq: Arc::new(AtomicU64::new(0)),
            party_pending_seek: Arc::new(Mutex::new(None)),
            window_destroyed: AtomicBool::new(false),
            quitting: Arc::new(AtomicBool::new(false)),
            shutdown_started: AtomicBool::new(false),
            shutdown_done: Arc::new((Mutex::new(false), Condvar::new())),
            tray_available: AtomicBool::new(false),
            webview_suspend_gen: AtomicU64::new(0),
            webview_hidden_to_tray: AtomicBool::new(false),
            webview_hidden_for_idle_playback: AtomicBool::new(false),
            overlay_idle_requested: AtomicBool::new(false),
            overlay_idle_skip_windows: Mutex::new(None),
            webview_idle_hide_gen: AtomicU64::new(0),
            idle_hide_started_at: Mutex::new(None),
            idle_hide_cursor_packed: AtomicI64::new(0),
            idle_subclass_installed: AtomicBool::new(false),
            idle_top_subclass_installed: AtomicBool::new(false),
            idle_wake_count: AtomicU64::new(0),
            bench_telemetry_last_write: Mutex::new(None),
            bench_telemetry_last_snap: Mutex::new(None),
            bench_telemetry_path: None,
            fullscreen_restore_maximized: Mutex::new(false),
            fullscreen: AtomicBool::new(false),
            maximized: AtomicBool::new(false),
            pip_active: AtomicBool::new(false),
            pending_bounds: Mutex::new(None),
            last_bounds_save: Mutex::new(Instant::now()),
            facade: OnceLock::new(),
            pip_state: Mutex::new(PipState::new(
                Arc::new(PipAspectLock::default()),
                current_pip_capability(),
            )),
            pip_transition_lock: Mutex::new(()),
            trailer_frame_channel: Arc::new(Mutex::new(None)),
            trailer_session_gen: AtomicU64::new(0),
            trailer_reap_task: Mutex::new(None),
            p2p_stats_task: Mutex::new(None),
            p2p_stats_sub_id: AtomicU64::new(0),
            downloads_progress_task: Mutex::new(None),
            downloads_progress_sub_id: AtomicU64::new(0),
            media_controls_task: Mutex::new(None),
            gamepad_channel: Arc::new(Mutex::new(None)),
            gamepad_poller: Mutex::new(None),
            _tray: Mutex::new(None),
        })
    }

    #[test]
    fn shutdown_facade_blocking_is_run_once_idempotent() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};
        use std::time::{Duration, Instant};

        use super::{shutdown_facade_blocking, shutdown_facade_blocking_once};

        let state = make_test_app_state();

        assert!(!state.shutdown_started.load(Ordering::Acquire));
        let threads = 8usize;
        let barrier = Arc::new(Barrier::new(threads));
        let ran_count = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let st = Arc::clone(&state);
            let bar = Arc::clone(&barrier);
            let cnt = Arc::clone(&ran_count);
            handles.push(std::thread::spawn(move || {
                bar.wait();
                if shutdown_facade_blocking_once(&st, Duration::from_millis(200)) {
                    cnt.fetch_add(1, Ordering::AcqRel);
                }
            }));
        }
        for h in handles {
            h.join().expect("shutdown test thread panicked");
        }
        assert_eq!(ran_count.load(Ordering::Acquire), 1);
        assert!(state.shutdown_started.load(Ordering::Acquire));
        assert!(*state.shutdown_done.0.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(!shutdown_facade_blocking_once(&state, Duration::from_millis(200)));
        shutdown_facade_blocking(&state);
        assert!(state.shutdown_started.load(Ordering::Acquire));

        // Reset gate to verify a concurrent second caller blocks until shutdown_done signals.
        state.shutdown_started.store(true, Ordering::Release);
        *state.shutdown_done.0.lock().unwrap_or_else(|e| e.into_inner()) = false;
        let waiter_state = Arc::clone(&state);
        let waiter = std::thread::spawn(move || {
            let started = Instant::now();
            let ran = shutdown_facade_blocking_once(&waiter_state, Duration::from_millis(500));
            (ran, started.elapsed())
        });
        std::thread::sleep(Duration::from_millis(60));
        super::mark_shutdown_done(&state.shutdown_done);
        let (waiter_ran, waited) = waiter.join().expect("waiter thread panicked");
        assert!(!waiter_ran);
        assert!(waited >= Duration::from_millis(45), "expected concurrent caller to wait, got {waited:?}");
    }

    #[test]
    fn should_free_subclass_ctx_after_remove_checks_win32_bool() {
        use super::should_free_subclass_ctx_after_remove;

        assert!(!should_free_subclass_ctx_after_remove(0));
        assert!(should_free_subclass_ctx_after_remove(1));
    }

    #[test]
    fn run_graceful_app_shutdown_sets_quitting_and_runs_idempotent_shutdown() {
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        use super::{run_graceful_app_shutdown_with, shutdown_facade_blocking_once};

        let state = make_test_app_state();
        assert!(!state.quitting.load(Ordering::SeqCst));
        assert!(!state.shutdown_started.load(Ordering::Acquire));

        let mut stopped = false;
        run_graceful_app_shutdown_with(&state, || {
            assert!(state.quitting.load(Ordering::SeqCst));
            stopped = true;
        });
        assert!(stopped);
        assert!(state.quitting.load(Ordering::SeqCst));
        assert!(state.shutdown_started.load(Ordering::Acquire));
        assert!(*state.shutdown_done.0.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(!shutdown_facade_blocking_once(&state, Duration::from_millis(200)));
    }

    #[test]
    fn unsubscribe_p2p_stats_matches_id_or_zero_and_allows_suspend() {
        use super::{can_suspend_webview, unsubscribe_p2p_stats_inner};

        let state = make_test_app_state();
        assert!(can_suspend_webview(&state));

        let pending = tauri::async_runtime::spawn(async {
            std::future::pending::<()>().await;
        });
        *state
            .p2p_stats_task
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((42, pending));
        assert!(!can_suspend_webview(&state));

        assert!(!unsubscribe_p2p_stats_inner(&state, 41));
        assert!(
            state
                .p2p_stats_task
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
        );
        assert!(!can_suspend_webview(&state));

        assert!(unsubscribe_p2p_stats_inner(&state, 42));
        assert!(
            state
                .p2p_stats_task
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
        );
        assert!(can_suspend_webview(&state));

        let pending_wildcard = tauri::async_runtime::spawn(async {
            std::future::pending::<()>().await;
        });
        *state
            .p2p_stats_task
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((7, pending_wildcard));
        assert!(unsubscribe_p2p_stats_inner(&state, 0));
        assert!(can_suspend_webview(&state));

        // Calling unsubscribe on empty slot returns false without error.
        assert!(!unsubscribe_p2p_stats_inner(&state, 0));
    }

    #[test]
    fn can_suspend_webview_ignores_finished_p2p_stats_task() {
        use super::can_suspend_webview;

        let state = make_test_app_state();
        let done = tauri::async_runtime::spawn(async {});
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !done.inner().is_finished() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(done.inner().is_finished());
        *state
            .p2p_stats_task
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((99, done));
        assert!(can_suspend_webview(&state));
    }

    #[test]
    fn commanded_effective_paused_overrides_stale_snapshot() {
        use super::{PlayerCommand, commanded_effective_paused};

        assert!(!commanded_effective_paused(&PlayerCommand::Play, None, true));
        assert!(commanded_effective_paused(&PlayerCommand::Pause, None, false));
        assert!(commanded_effective_paused(
            &PlayerCommand::TogglePause,
            Some(true),
            false
        ));
        assert!(!commanded_effective_paused(
            &PlayerCommand::TogglePause,
            Some(false),
            true
        ));
        assert!(commanded_effective_paused(
            &PlayerCommand::TogglePause,
            None,
            true
        ));
        assert!(commanded_effective_paused(
            &PlayerCommand::SeekAbs { position: 12.0 },
            None,
            true
        ));
        assert!(!commanded_effective_paused(
            &PlayerCommand::SeekAbs { position: 12.0 },
            None,
            false
        ));
    }
}
