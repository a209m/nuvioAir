//! Phase 8 `AppFacade` methods & DTOs: Trackers (Trakt/Simkl/MDBList), Watch Progress Resume,
//! Full 5-Root Settings, Membership Overview, OS Integrations (SMTC/MPRIS2/NowPlaying, Keep-Awake,
//! Discord RPC, Sentry, Redacted Log Ring/Exporter, Verified Updater), and About Notices.
//! Zero `tauri::*` imports — shared identically by Stack A and future Stack C.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use nuvio_catalog::mdblist::auth::load_stored_auth as load_mdblist_phase2_auth;
use nuvio_cloud::trackers::{
    SimklPinPollResult, SimklRewatchMode, TraktDevicePollResult, progress_percent,
    should_store_progress,
};
use nuvio_cloud::{MemberTier, render_qr_svg};
use nuvio_core::{AppError, AppStorage, read_bounded_bytes, shared_ssrf_http_client};
use nuvio_os::{
    DEFAULT_MAX_UPDATE_BYTES, DISCORD_DEFAULT_CLIENT_ID, DISCORD_RECONNECT_BACKOFF, DiscordIpcClient,
    LogLevel, MAX_MANIFEST_BYTES, MAX_SIG_BYTES, MediaControlCommand, MediaMetadata,
    MediaPlaybackStatus, PresenceSnapshot, UpdateInstallerKind, download_verified_artifact_atomic,
    is_flatpak_environment, parse_sha256sums, scrub_sensitive_text, select_best_update_artifact,
    snapshot_to_discord_activity, sync_crash_hook,
    updater::send_ssrf_get_manual_redirects_tracked_with_timeout, verify_checksums_signature,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::facade::AppFacade;
use crate::host::FileDialogSpec;
use crate::ipc::ShellPrefsPatch;
use crate::phase2::member_access_to_dto;

const DISCORD_MIN_UPDATE_INTERVAL: Duration = Duration::from_millis(500);

enum DiscordWorkerCmd {
    Update(PresenceSnapshot),
    Clear,
}

#[derive(Default)]
struct DiscordWorkerState {
    pending: Option<DiscordWorkerCmd>,
    shutdown: bool,
    thread_running: bool,
    has_active_or_connected: bool,
    last_update_sent: Option<Instant>,
    join: Option<std::thread::JoinHandle<()>>,
}

struct DiscordWorkerShared {
    state: Mutex<DiscordWorkerState>,
    cvar: Condvar,
    client: Mutex<DiscordIpcClient>,
}

/// Single persistent coalescing worker thread for Discord Rich Presence IPC.
/// Never spawns a thread while disabled and disconnected.
pub(crate) struct DiscordRpcWorker {
    shared: Arc<DiscordWorkerShared>,
}

impl DiscordRpcWorker {
    pub(crate) fn new() -> Self {
        Self::with_client(DiscordIpcClient::new(DISCORD_DEFAULT_CLIENT_ID))
    }

    pub(crate) fn with_client(client: DiscordIpcClient) -> Self {
        Self {
            shared: Arc::new(DiscordWorkerShared {
                state: Mutex::new(DiscordWorkerState::default()),
                cvar: Condvar::new(),
                client: Mutex::new(client),
            }),
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.shared
            .state
            .lock()
            .map(|g| g.thread_running)
            .unwrap_or(false)
    }

    pub(crate) fn send_update(&self, snapshot: PresenceSnapshot) {
        let mut st = match self.shared.state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if st.shutdown {
            return;
        }
        st.pending = Some(DiscordWorkerCmd::Update(snapshot));
        st.has_active_or_connected = true;
        if !st.thread_running {
            let shared = Arc::clone(&self.shared);
            match std::thread::Builder::new()
                .name("nuvio-discord-worker".to_owned())
                .spawn(move || run_discord_worker_loop(shared))
            {
                Ok(handle) => {
                    st.thread_running = true;
                    st.join = Some(handle);
                }
                Err(_) => {
                    st.has_active_or_connected = false;
                }
            }
            return;
        }
        self.shared.cvar.notify_one();
    }

    pub(crate) fn clear(&self) {
        let mut st = match self.shared.state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if st.shutdown || (!st.thread_running && !st.has_active_or_connected) {
            return;
        }
        st.pending = Some(DiscordWorkerCmd::Clear);
        self.shared.cvar.notify_one();
    }

    pub(crate) fn shutdown(&self) {
        let handle = match self.shared.state.lock() {
            Ok(mut st) => {
                st.shutdown = true;
                self.shared.cvar.notify_one();
                st.join.take()
            }
            Err(_) => None,
        };
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

impl Drop for DiscordRpcWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_discord_worker_loop(shared: Arc<DiscordWorkerShared>) {
    let mut last_connect_attempt: Option<Instant> = None;
    loop {
        let cmd = {
            let mut st = match shared.state.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            loop {
                if st.shutdown {
                    st.pending = None;
                    st.thread_running = false;
                    st.has_active_or_connected = false;
                    drop(st);
                    if let Ok(mut client) = shared.client.lock() {
                        if client.is_connected() {
                            client.clear_and_disconnect();
                        }
                    }
                    return;
                }
                match st.pending.as_ref() {
                    Some(DiscordWorkerCmd::Clear) => {
                        break st.pending.take();
                    }
                    Some(DiscordWorkerCmd::Update(_)) => {
                        if let Some(last) = st.last_update_sent {
                            let elapsed = last.elapsed();
                            if elapsed < DISCORD_MIN_UPDATE_INTERVAL {
                                let wait_for = DISCORD_MIN_UPDATE_INTERVAL - elapsed;
                                let (guard, _) = match shared.cvar.wait_timeout(st, wait_for) {
                                    Ok(pair) => pair,
                                    Err(_) => return,
                                };
                                st = guard;
                                continue;
                            }
                        }
                        st.last_update_sent = Some(Instant::now());
                        break st.pending.take();
                    }
                    None => {
                        st = match shared.cvar.wait(st) {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                    }
                }
            }
        };

        match cmd {
            Some(DiscordWorkerCmd::Update(snapshot)) => {
                if let Ok(mut client) = shared.client.lock() {
                    if !client.is_connected() {
                        let cooling_down = last_connect_attempt
                            .is_some_and(|t| t.elapsed() < DISCORD_RECONNECT_BACKOFF);
                        if cooling_down {
                            continue;
                        }
                        last_connect_attempt = Some(Instant::now());
                        if !matches!(client.connect(), Ok(true)) {
                            continue;
                        }
                    }
                    let activity = snapshot_to_discord_activity(
                        &snapshot,
                        chrono::Utc::now().timestamp(),
                    );
                    let _ = client.publish_activity(&activity);
                }
            }
            Some(DiscordWorkerCmd::Clear) => {
                if let Ok(mut client) = shared.client.lock() {
                    if client.is_connected() {
                        client.clear_and_disconnect();
                    }
                }
                if let Ok(mut st) = shared.state.lock() {
                    if st.pending.is_none() {
                        st.has_active_or_connected = false;
                    }
                }
            }
            None => {}
        }
    }
}

pub const NS_TRACKER_SYNC_SETTINGS: &str = "tracker_sync_settings";
pub const NS_DESKTOP_LAYOUT_SETTINGS: &str = "desktop_layout_settings";
pub const NS_PLAYBACK_CLOUD_SETTINGS: &str = "playback_cloud_settings";
pub const KV_PLAYBACK_LOCAL_SETTINGS: &str = "playback_local_settings";
pub const KV_SYSTEM_SETTINGS: &str = "desktop_system_settings";

// ---- Phase 8A: Trackers & Watch Progress DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerAccountDto {
    pub connected: bool,
    pub username: Option<String>,
    pub plan: Option<String>,
    pub last_synced_ms: Option<i64>,
    pub rate_limited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerSyncSettingsDto {
    pub auto_scrobble: bool,
    pub local_completion_percent: u32,
    pub tracker_completion_percent: u32,
    pub simkl_rewatch_mode: String,
    pub prefer_furthest_episode: bool,
}

impl Default for TrackerSyncSettingsDto {
    fn default() -> Self {
        Self {
            auto_scrobble: true,
            local_completion_percent: 90,
            tracker_completion_percent: 80,
            simkl_rewatch_mode: "off".to_owned(),
            prefer_furthest_episode: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackerSyncSettingsPatch {
    #[serde(default)]
    pub auto_scrobble: Option<bool>,
    #[serde(default)]
    pub local_completion_percent: Option<u32>,
    #[serde(default)]
    pub tracker_completion_percent: Option<u32>,
    #[serde(default)]
    pub simkl_rewatch_mode: Option<String>,
    #[serde(default)]
    pub prefer_furthest_episode: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackersStatusDto {
    pub trakt: TrackerAccountDto,
    pub simkl: TrackerAccountDto,
    pub mdblist: TrackerAccountDto,
    pub sync_settings: TrackerSyncSettingsDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerDeviceAuthDto {
    pub user_code: String,
    pub verification_url: String,
    pub qr_svg: String,
    pub expires_in: u64,
    pub interval_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerAuthPollDto {
    pub status: String,
    pub username: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResumePromptDto {
    pub position_ms: i64,
    pub duration_ms: i64,
    pub percent: f64,
    pub updated_at_ms: i64,
}

// ---- Phase 8B: Full 5-Root Settings, Membership, Diagnostics, Updater & About DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutSettingsDto {
    pub layout_mode: String,
    pub nav_bar_style: String,
    pub poster_shape: String,
    pub poster_radius: u32,
    pub show_poster_labels: bool,
    pub show_ratings_on_posters: bool,
    pub show_watched_badges: bool,
    pub hover_preview_enabled: bool,
    pub hover_preview_delay_ms: u32,
    pub hover_preview_muted: bool,
    pub continue_watching_rows: u32,
    pub show_cw_progress_bar: bool,
    pub hero_autoplay: bool,
    pub meta_blur_unwatched_episodes: bool,
    pub meta_show_cast: bool,
    pub meta_show_trailers: bool,
    pub streams_auto_group: bool,
    pub streams_show_badges: bool,
}

impl Default for LayoutSettingsDto {
    fn default() -> Self {
        Self {
            layout_mode: "sidebar".to_owned(),
            nav_bar_style: "adaptive".to_owned(),
            poster_shape: "poster".to_owned(),
            poster_radius: 12,
            show_poster_labels: true,
            show_ratings_on_posters: true,
            show_watched_badges: true,
            hover_preview_enabled: true,
            hover_preview_delay_ms: 2000,
            hover_preview_muted: true,
            continue_watching_rows: 1,
            show_cw_progress_bar: true,
            hero_autoplay: false,
            meta_blur_unwatched_episodes: false,
            meta_show_cast: true,
            meta_show_trailers: true,
            streams_auto_group: true,
            streams_show_badges: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayoutSettingsPatch {
    pub layout_mode: Option<String>,
    pub nav_bar_style: Option<String>,
    pub poster_shape: Option<String>,
    pub poster_radius: Option<u32>,
    pub show_poster_labels: Option<bool>,
    pub show_ratings_on_posters: Option<bool>,
    pub show_watched_badges: Option<bool>,
    pub hover_preview_enabled: Option<bool>,
    pub hover_preview_delay_ms: Option<u32>,
    pub hover_preview_muted: Option<bool>,
    pub continue_watching_rows: Option<u32>,
    pub show_cw_progress_bar: Option<bool>,
    pub hero_autoplay: Option<bool>,
    pub meta_blur_unwatched_episodes: Option<bool>,
    pub meta_show_cast: Option<bool>,
    pub meta_show_trailers: Option<bool>,
    pub streams_auto_group: Option<bool>,
    pub streams_show_badges: Option<bool>,
}

fn default_network_buffer_mode() -> String {
    "balanced".to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackSettingsDto {
    pub auto_play_next_episode: bool,
    pub up_next_trigger_secs: u32,
    pub still_watching_enabled: bool,
    pub still_watching_episodes: u32,
    pub skip_intro_mode: String,
    pub skip_recap_mode: String,
    pub skip_outro_mode: String,
    pub hw_decode: String,
    #[serde(default = "default_network_buffer_mode")]
    pub network_buffer_mode: String,
    pub rtx_vsr_enabled: bool,
    pub rtx_hdr_enabled: bool,
    pub default_audio_lang: String,
    pub default_sub_lang: String,
    pub night_mode_default: bool,
    pub audio_boost_db: f64,
    pub keep_awake_during_playback: bool,
    pub os_media_controls_enabled: bool,
}

impl Default for PlaybackSettingsDto {
    fn default() -> Self {
        Self {
            auto_play_next_episode: true,
            up_next_trigger_secs: 45,
            still_watching_enabled: false,
            still_watching_episodes: 3,
            skip_intro_mode: "ask".to_owned(),
            skip_recap_mode: "ask".to_owned(),
            skip_outro_mode: "off".to_owned(),
            hw_decode: "auto".to_owned(),
            network_buffer_mode: default_network_buffer_mode(),
            rtx_vsr_enabled: false,
            rtx_hdr_enabled: false,
            default_audio_lang: "en".to_owned(),
            default_sub_lang: "en".to_owned(),
            night_mode_default: false,
            audio_boost_db: 0.0,
            keep_awake_during_playback: true,
            os_media_controls_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlaybackSettingsPatch {
    pub auto_play_next_episode: Option<bool>,
    pub up_next_trigger_secs: Option<u32>,
    pub still_watching_enabled: Option<bool>,
    pub still_watching_episodes: Option<u32>,
    pub skip_intro_mode: Option<String>,
    pub skip_recap_mode: Option<String>,
    pub skip_outro_mode: Option<String>,
    pub hw_decode: Option<String>,
    pub network_buffer_mode: Option<String>,
    pub rtx_vsr_enabled: Option<bool>,
    pub rtx_hdr_enabled: Option<bool>,
    pub default_audio_lang: Option<String>,
    pub default_sub_lang: Option<String>,
    pub night_mode_default: Option<bool>,
    pub audio_boost_db: Option<f64>,
    pub keep_awake_during_playback: Option<bool>,
    pub os_media_controls_enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemSettingsDto {
    pub minimize_to_tray: bool,
    #[serde(default)]
    pub ultra_low_tray_ram: bool,
    pub start_on_boot: bool,
    pub renderer_backend: String,
    pub discord_rpc_enabled: bool,
    pub sentry_enabled: bool,
    pub controller_enabled: bool,
    pub controller_sfx_enabled: bool,
    pub auto_check_updates: bool,
    pub is_flatpak: bool,
}

impl Default for SystemSettingsDto {
    fn default() -> Self {
        Self {
            minimize_to_tray: false,
            ultra_low_tray_ram: false,
            start_on_boot: false,
            renderer_backend: "gpu-next".to_owned(),
            discord_rpc_enabled: false,
            sentry_enabled: false,
            controller_enabled: true,
            controller_sfx_enabled: true,
            auto_check_updates: true,
            is_flatpak: is_flatpak_environment(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SystemSettingsPatch {
    pub minimize_to_tray: Option<bool>,
    pub ultra_low_tray_ram: Option<bool>,
    pub start_on_boot: Option<bool>,
    pub renderer_backend: Option<String>,
    pub discord_rpc_enabled: Option<bool>,
    pub sentry_enabled: Option<bool>,
    pub controller_enabled: Option<bool>,
    pub controller_sfx_enabled: Option<bool>,
    pub auto_check_updates: Option<bool>,
    pub is_flatpak: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FullSettingsDto {
    pub layout: LayoutSettingsDto,
    pub playback: PlaybackSettingsDto,
    pub system: SystemSettingsDto,
}

/// Exact 22 fields of `nuvio_cloud::MembershipOverview` + `cosmetics: Vec<String>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembershipOverviewDto {
    pub status: String,
    pub tier: Option<MemberTier>,
    pub verified_at: Option<String>,
    pub supporter_since: Option<String>,
    pub provider_connected: bool,
    pub has_subscription: bool,
    pub subscription_active: bool,
    pub subscription_status: Option<String>,
    pub billing_provider: Option<String>,
    pub membership_level: Option<MemberTier>,
    pub current_period_end: Option<String>,
    pub cancels_at_period_end: bool,
    pub monthly_amount_cents: Option<i32>,
    pub currency_code: Option<String>,
    pub has_active_grant: bool,
    pub grant_is_lifetime: bool,
    pub grant_expires_at: Option<String>,
    pub grant_kind: Option<String>,
    pub grant_tier: Option<MemberTier>,
    pub grant_source: Option<String>,
    pub has_lifetime_grant: bool,
    pub lifetime_grant_tier: Option<MemberTier>,
    pub cosmetics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntryDto {
    pub timestamp: String,
    pub level: String,
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckDto {
    pub available: bool,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_notes: Option<String>,
    pub download_url: Option<String>,
    pub is_flatpak: bool,
    pub verified_signature: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInstallResultDto {
    pub action: String,
    pub version: String,
    pub filename: String,
    pub installed_path: String,
    pub message: String,
    pub should_exit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseNoticeDto {
    pub name: String,
    pub license: String,
    pub copyright: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupporterEntryDto {
    pub name: String,
    pub tier: String,
    pub role: String,
}

// ---- Storage structs separating cloud-eligible vs desktop-local settings ----

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CloudPlaybackSettings {
    auto_play_next_episode: bool,
    up_next_trigger_secs: u32,
    still_watching_enabled: bool,
    still_watching_episodes: u32,
    skip_intro_mode: String,
    skip_recap_mode: String,
    skip_outro_mode: String,
    default_audio_lang: String,
    default_sub_lang: String,
    night_mode_default: bool,
    audio_boost_db: f64,
}

impl Default for CloudPlaybackSettings {
    fn default() -> Self {
        let d = PlaybackSettingsDto::default();
        Self {
            auto_play_next_episode: d.auto_play_next_episode,
            up_next_trigger_secs: d.up_next_trigger_secs,
            still_watching_enabled: d.still_watching_enabled,
            still_watching_episodes: d.still_watching_episodes,
            skip_intro_mode: d.skip_intro_mode,
            skip_recap_mode: d.skip_recap_mode,
            skip_outro_mode: d.skip_outro_mode,
            default_audio_lang: d.default_audio_lang,
            default_sub_lang: d.default_sub_lang,
            night_mode_default: d.night_mode_default,
            audio_boost_db: d.audio_boost_db,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LocalPlaybackSettings {
    hw_decode: String,
    #[serde(default = "default_network_buffer_mode")]
    network_buffer_mode: String,
    #[serde(default)]
    network_buffer_mode_explicit: Option<bool>,
    rtx_vsr_enabled: bool,
    rtx_hdr_enabled: bool,
    keep_awake_during_playback: bool,
    os_media_controls_enabled: bool,
}

impl Default for LocalPlaybackSettings {
    fn default() -> Self {
        let d = PlaybackSettingsDto::default();
        Self {
            hw_decode: d.hw_decode,
            network_buffer_mode: d.network_buffer_mode,
            network_buffer_mode_explicit: None,
            rtx_vsr_enabled: d.rtx_vsr_enabled,
            rtx_hdr_enabled: d.rtx_hdr_enabled,
            keep_awake_during_playback: d.keep_awake_during_playback,
            os_media_controls_enabled: d.os_media_controls_enabled,
        }
    }
}

fn is_network_buffer_mode_explicit(local: &LocalPlaybackSettings) -> bool {
    match local.network_buffer_mode_explicit {
        Some(explicit) => explicit,
        None => {
            validate_network_buffer_mode(&local.network_buffer_mode)
                .ok()
                .as_deref()
                != Some("balanced")
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LocalSystemSettings {
    #[serde(default)]
    ultra_low_tray_ram: bool,
    start_on_boot: bool,
    renderer_backend: String,
    #[serde(default)]
    renderer_backend_explicit: Option<bool>,
    discord_rpc_enabled: bool,
    sentry_enabled: bool,
    auto_check_updates: bool,
}

impl Default for LocalSystemSettings {
    fn default() -> Self {
        let d = SystemSettingsDto::default();
        Self {
            ultra_low_tray_ram: d.ultra_low_tray_ram,
            start_on_boot: d.start_on_boot,
            renderer_backend: d.renderer_backend,
            renderer_backend_explicit: None,
            discord_rpc_enabled: d.discord_rpc_enabled,
            sentry_enabled: d.sentry_enabled,
            auto_check_updates: d.auto_check_updates,
        }
    }
}

fn validate_skip_mode(mode: &str) -> Result<String, AppError> {
    let trimmed = mode.trim().to_ascii_lowercase();
    if matches!(trimmed.as_str(), "off" | "ask" | "auto") {
        Ok(trimmed)
    } else {
        Err(AppError::InvalidArgument(format!(
            "unsupported skip mode '{mode}' (expected off, ask, or auto)"
        )))
    }
}

fn validate_hw_decode(mode: &str) -> Result<String, AppError> {
    let trimmed = mode.trim().to_ascii_lowercase();
    if matches!(
        trimmed.as_str(),
        "auto" | "no" | "d3d11va" | "videotoolbox" | "vaapi"
    ) {
        Ok(trimmed)
    } else {
        Err(AppError::InvalidArgument(format!(
            "unsupported hw_decode mode '{mode}'"
        )))
    }
}

fn validate_network_buffer_mode(mode: &str) -> Result<String, AppError> {
    let trimmed = mode.trim().to_ascii_lowercase();
    if matches!(trimmed.as_str(), "low" | "balanced" | "large") {
        Ok(trimmed)
    } else {
        Err(AppError::InvalidArgument(format!(
            "unsupported network_buffer_mode '{mode}' (expected low, balanced, or large)"
        )))
    }
}

fn validate_renderer_backend(mode: &str) -> Result<String, AppError> {
    let trimmed = mode.trim().to_ascii_lowercase();
    if matches!(trimmed.as_str(), "gpu" | "gpu-next") {
        Ok(trimmed)
    } else {
        Err(AppError::InvalidArgument(format!(
            "unsupported renderer_backend '{mode}' (expected gpu or gpu-next)"
        )))
    }
}

fn parse_simkl_rewatch_mode(raw: &str) -> Result<SimklRewatchMode, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" => Ok(SimklRewatchMode::Off),
        "automatic" => Ok(SimklRewatchMode::Automatic),
        "semi_automatic" => Ok(SimklRewatchMode::SemiAutomatic),
        other => Err(AppError::InvalidArgument(format!(
            "unsupported simkl_rewatch_mode '{other}'"
        ))),
    }
}

pub(crate) fn load_system_settings_sync(
    storage: &AppStorage,
    profile_index: i64,
) -> SystemSettingsDto {
    let local = storage
        .get_kv(KV_SYSTEM_SETTINGS)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<LocalSystemSettings>(&raw).ok())
        .unwrap_or_default();
    let shell =
        crate::facade::load_shell_prefs_for_profile_sync(storage, profile_index).unwrap_or_default();
    let renderer_backend = if local.renderer_backend_explicit == Some(true) {
        validate_renderer_backend(&local.renderer_backend)
            .unwrap_or_else(|_| "gpu-next".to_owned())
    } else {
        "gpu-next".to_owned()
    };
    SystemSettingsDto {
        minimize_to_tray: shell.close_to_tray,
        ultra_low_tray_ram: local.ultra_low_tray_ram,
        start_on_boot: local.start_on_boot,
        renderer_backend,
        discord_rpc_enabled: local.discord_rpc_enabled,
        sentry_enabled: local.sentry_enabled,
        controller_enabled: shell.controller_enabled,
        controller_sfx_enabled: shell.controller_sound,
        auto_check_updates: local.auto_check_updates,
        is_flatpak: is_flatpak_environment(),
    }
}

fn load_tracker_sync_settings(storage: &AppStorage, profile: i64) -> TrackerSyncSettingsDto {
    storage
        .get_profile_setting(profile, NS_TRACKER_SYNC_SETTINGS)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<TrackerSyncSettingsDto>(&raw).ok())
        .unwrap_or_default()
}

fn load_playback_settings_sync(storage: &AppStorage, profile: i64) -> PlaybackSettingsDto {
    let cloud = storage
        .get_profile_setting(profile, NS_PLAYBACK_CLOUD_SETTINGS)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<CloudPlaybackSettings>(&raw).ok())
        .unwrap_or_default();
    let local = storage
        .get_kv(KV_PLAYBACK_LOCAL_SETTINGS)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<LocalPlaybackSettings>(&raw).ok())
        .unwrap_or_default();
    PlaybackSettingsDto {
        auto_play_next_episode: cloud.auto_play_next_episode,
        up_next_trigger_secs: cloud.up_next_trigger_secs,
        still_watching_enabled: cloud.still_watching_enabled,
        still_watching_episodes: cloud.still_watching_episodes,
        skip_intro_mode: cloud.skip_intro_mode,
        skip_recap_mode: cloud.skip_recap_mode,
        skip_outro_mode: cloud.skip_outro_mode,
        hw_decode: local.hw_decode,
        network_buffer_mode: validate_network_buffer_mode(&local.network_buffer_mode)
            .unwrap_or_else(|_| default_network_buffer_mode()),
        rtx_vsr_enabled: local.rtx_vsr_enabled,
        rtx_hdr_enabled: local.rtx_hdr_enabled,
        default_audio_lang: cloud.default_audio_lang,
        default_sub_lang: cloud.default_sub_lang,
        night_mode_default: cloud.night_mode_default,
        audio_boost_db: cloud.audio_boost_db,
        keep_awake_during_playback: local.keep_awake_during_playback,
        os_media_controls_enabled: local.os_media_controls_enabled,
    }
}

pub(crate) struct UpdaterRequestEnv<'a> {
    is_flatpak: bool,
    manifest_url: &'a str,
    sig_url_override: &'a str,
    pubkey_hex: &'a str,
    current_version: &'a str,
    target_os: &'a str,
    target_arch: &'a str,
    appimage_path: Option<&'a std::path::Path>,
    expected_version: Option<&'a str>,
    allow_private_network: bool,
    launch_installer: bool,
}

// ---- `AppFacade` Phase 8 Methods ----

impl AppFacade {
    // ---- 8A: Trackers & Watch Progress ----

    pub async fn trackers_get_status(&self) -> TrackersStatusDto {
        let profile = self.active_profile_index();
        let sync_settings = load_tracker_sync_settings(&self.storage, profile);
        let (trakt_ts, simkl_ts, mdblist_ts) = self
            .tracker_last_synced
            .lock()
            .map(|g| {
                (
                    g.get(&(profile, "trakt".to_owned())).copied(),
                    g.get(&(profile, "simkl".to_owned())).copied(),
                    g.get(&(profile, "mdblist".to_owned())).copied(),
                )
            })
            .unwrap_or((None, None, None));

        let trakt_tokens = self.trakt_client.load_tokens(profile).await.ok().flatten();
        let simkl_tokens = self.simkl_client.load_tokens(profile).await.ok().flatten();
        let mdblist_tracker = self
            .mdblist_tracker_client
            .load_tokens(profile)
            .await
            .ok()
            .flatten();
        let mdblist_phase2 = load_mdblist_phase2_auth(self.storage.vault(), profile)
            .ok()
            .filter(|a| a.tokens.is_some());

        let mdblist_connected = mdblist_tracker.is_some() || mdblist_phase2.is_some();
        let mdblist_username = mdblist_phase2
            .as_ref()
            .and_then(|a| a.user.as_ref())
            .and_then(|u| u.username.clone());

        TrackersStatusDto {
            trakt: TrackerAccountDto {
                connected: trakt_tokens.is_some(),
                username: None,
                plan: None,
                last_synced_ms: trakt_ts,
                rate_limited: false,
            },
            simkl: TrackerAccountDto {
                connected: simkl_tokens.is_some(),
                username: None,
                plan: simkl_tokens
                    .as_ref()
                    .and_then(|t| t.account_type.clone())
                    .or_else(|| Some("free".to_owned())),
                last_synced_ms: simkl_ts,
                rate_limited: false,
            },
            mdblist: TrackerAccountDto {
                connected: mdblist_connected,
                username: mdblist_username,
                plan: None,
                last_synced_ms: mdblist_ts,
                rate_limited: false,
            },
            sync_settings,
        }
    }

    pub fn trackers_set_settings(
        &self,
        patch: TrackerSyncSettingsPatch,
    ) -> Result<TrackerSyncSettingsDto, AppError> {
        let profile = self.active_profile_index();
        let mut settings = load_tracker_sync_settings(&self.storage, profile);
        if let Some(auto_scrobble) = patch.auto_scrobble {
            settings.auto_scrobble = auto_scrobble;
        }
        if let Some(pct) = patch.local_completion_percent {
            // Lift-only policy matching `nuvio-cloud::trackers::policies`: never lower below 90%.
            settings.local_completion_percent = pct.clamp(90, 100);
        }
        if let Some(pct) = patch.tracker_completion_percent {
            if !(50..=100).contains(&pct) {
                return Err(AppError::InvalidArgument(
                    "tracker_completion_percent must be between 50 and 100".to_owned(),
                ));
            }
            settings.tracker_completion_percent = pct;
        }
        if let Some(mode) = patch.simkl_rewatch_mode {
            let parsed = parse_simkl_rewatch_mode(&mode)?;
            settings.simkl_rewatch_mode = match parsed {
                SimklRewatchMode::Off => "off",
                SimklRewatchMode::Automatic => "automatic",
                SimklRewatchMode::SemiAutomatic => "semi_automatic",
            }
            .to_owned();
            self.simkl_client.set_rewatch_mode(parsed, self.simkl_client.account_type());
        }
        if let Some(prefer) = patch.prefer_furthest_episode {
            settings.prefer_furthest_episode = prefer;
        }
        let json = serde_json::to_string(&settings)?;
        self.storage
            .set_profile_setting(profile, NS_TRACKER_SYNC_SETTINGS, &json)?;
        self.schedule_profile_settings_push(profile);
        Ok(settings)
    }

    pub async fn trackers_trakt_auth_start(&self) -> Result<TrackerDeviceAuthDto, AppError> {
        if self.runtime_config.trakt_client_id.trim().is_empty()
            || self.runtime_config.trakt_client_secret.trim().is_empty()
        {
            return Err(AppError::InvalidArgument(
                "Trakt credentials are not configured (set NUVIO_TRAKT_CLIENT_ID and NUVIO_TRAKT_CLIENT_SECRET).".to_owned(),
            ));
        }
        let code = self
            .trakt_client
            .request_device_code()
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let qr_svg = render_qr_svg(&code.verification_url).unwrap_or_default();
        let init_profile = self.active_profile_index();
        if let Ok(mut slot) = self.pending_trakt_auth.lock() {
            *slot = Some((init_profile, code.clone()));
        }
        Ok(TrackerDeviceAuthDto {
            user_code: code.user_code,
            verification_url: code.verification_url,
            qr_svg,
            expires_in: code.expires_in,
            interval_secs: code.interval,
        })
    }

    pub async fn trackers_trakt_auth_poll(&self) -> Result<TrackerAuthPollDto, AppError> {
        let profile = self.active_profile_index();
        let pending = {
            let mut slot = self
                .pending_trakt_auth
                .lock()
                .map_err(|_| AppError::Platform("trakt pending auth mutex poisoned".to_owned()))?;
            match slot.clone() {
                Some((init_profile, _code)) if init_profile != profile => {
                    *slot = None;
                    return Err(AppError::Auth(
                        "Active profile changed during Trakt authentication.".to_owned(),
                    ));
                }
                Some((_, code)) => Some(code),
                None => None,
            }
        };
        let Some(code) = pending else {
            return Ok(TrackerAuthPollDto {
                status: "expired".to_owned(),
                username: None,
            });
        };
        match self
            .trakt_client
            .poll_device_token(profile, &code.device_code)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?
        {
            TraktDevicePollResult::Authorized(_) => {
                if let Ok(mut slot) = self.pending_trakt_auth.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|(p, c)| *p == profile && c.device_code == code.device_code)
                {
                    *slot = None;
                }
                self.record_log(LogLevel::Info, "nuvio_app::trackers", "Trakt account connected");
                Ok(TrackerAuthPollDto {
                    status: "authorized".to_owned(),
                    username: None,
                })
            }
            TraktDevicePollResult::Pending | TraktDevicePollResult::SlowDown => {
                Ok(TrackerAuthPollDto {
                    status: "pending".to_owned(),
                    username: None,
                })
            }
            TraktDevicePollResult::Expired => {
                if let Ok(mut slot) = self.pending_trakt_auth.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|(p, c)| *p == profile && c.device_code == code.device_code)
                {
                    *slot = None;
                }
                Ok(TrackerAuthPollDto {
                    status: "expired".to_owned(),
                    username: None,
                })
            }
            TraktDevicePollResult::Denied => {
                if let Ok(mut slot) = self.pending_trakt_auth.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|(p, c)| *p == profile && c.device_code == code.device_code)
                {
                    *slot = None;
                }
                Ok(TrackerAuthPollDto {
                    status: "denied".to_owned(),
                    username: None,
                })
            }
        }
    }

    pub async fn trackers_trakt_disconnect(&self) -> Result<TrackersStatusDto, AppError> {
        let profile = self.active_profile_index();
        let _ = self.trakt_client.revoke_token(profile).await;
        self.trakt_client
            .clear_tokens(profile)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        if let Ok(mut slot) = self.pending_trakt_auth.lock() {
            *slot = None;
        }
        if let Ok(mut ts) = self.tracker_last_synced.lock() {
            ts.remove(&(profile, "trakt".to_owned()));
        }
        Ok(self.trackers_get_status().await)
    }

    pub async fn trackers_simkl_auth_start(&self) -> Result<TrackerDeviceAuthDto, AppError> {
        if self.runtime_config.simkl_client_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "Simkl client ID is not configured (set NUVIO_SIMKL_CLIENT_ID).".to_owned(),
            ));
        }
        let pin = self
            .simkl_client
            .start_pin_auth()
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let qr_svg = render_qr_svg(&pin.verification_url).unwrap_or_default();
        let init_profile = self.active_profile_index();
        if let Ok(mut slot) = self.pending_simkl_auth.lock() {
            *slot = Some((init_profile, pin.clone()));
        }
        Ok(TrackerDeviceAuthDto {
            user_code: pin.user_code,
            verification_url: pin.verification_url,
            qr_svg,
            expires_in: pin.expires_in,
            interval_secs: pin.interval,
        })
    }

    pub async fn trackers_simkl_auth_poll(&self) -> Result<TrackerAuthPollDto, AppError> {
        let profile = self.active_profile_index();
        let pending = {
            let mut slot = self
                .pending_simkl_auth
                .lock()
                .map_err(|_| AppError::Platform("simkl pending auth mutex poisoned".to_owned()))?;
            match slot.clone() {
                Some((init_profile, _pin)) if init_profile != profile => {
                    *slot = None;
                    return Err(AppError::Auth(
                        "Active profile changed during Simkl authentication.".to_owned(),
                    ));
                }
                Some((_, pin)) => Some(pin),
                None => None,
            }
        };
        let Some(pin) = pending else {
            return Ok(TrackerAuthPollDto {
                status: "expired".to_owned(),
                username: None,
            });
        };
        match self
            .simkl_client
            .poll_pin_auth(profile, &pin.user_code)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?
        {
            SimklPinPollResult::Authorized(_) => {
                if let Ok(mut slot) = self.pending_simkl_auth.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|(p, c)| *p == profile && c.user_code == pin.user_code)
                {
                    *slot = None;
                }
                self.record_log(LogLevel::Info, "nuvio_app::trackers", "Simkl account connected");
                Ok(TrackerAuthPollDto {
                    status: "authorized".to_owned(),
                    username: None,
                })
            }
            SimklPinPollResult::Pending => Ok(TrackerAuthPollDto {
                status: "pending".to_owned(),
                username: None,
            }),
            SimklPinPollResult::Expired => {
                if let Ok(mut slot) = self.pending_simkl_auth.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|(p, c)| *p == profile && c.user_code == pin.user_code)
                {
                    *slot = None;
                }
                Ok(TrackerAuthPollDto {
                    status: "expired".to_owned(),
                    username: None,
                })
            }
            SimklPinPollResult::Failed => {
                if let Ok(mut slot) = self.pending_simkl_auth.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|(p, c)| *p == profile && c.user_code == pin.user_code)
                {
                    *slot = None;
                }
                Ok(TrackerAuthPollDto {
                    status: "denied".to_owned(),
                    username: None,
                })
            }
        }
    }

    pub async fn trackers_simkl_disconnect(&self) -> Result<TrackersStatusDto, AppError> {
        let profile = self.active_profile_index();
        self.simkl_client
            .clear_tokens(profile)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        if let Ok(mut slot) = self.pending_simkl_auth.lock() {
            *slot = None;
        }
        if let Ok(mut ts) = self.tracker_last_synced.lock() {
            ts.remove(&(profile, "simkl".to_owned()));
        }
        Ok(self.trackers_get_status().await)
    }

    pub async fn trackers_sync_now(
        &self,
        provider: Option<String>,
    ) -> Result<TrackersStatusDto, AppError> {
        let profile = self.active_profile_index();
        let target = provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let now_ms = chrono::Utc::now().timestamp_millis();

        let do_all = target.is_none();
        if do_all || target.as_deref() == Some("trakt") {
            if self.trakt_client.load_tokens(profile).await.ok().flatten().is_some() {
                let _ = self
                    .trakt_client
                    .delta_sync(profile)
                    .await
                    .map_err(|e| AppError::Platform(e.to_string()))?;
                if let Ok(mut ts) = self.tracker_last_synced.lock() {
                    ts.insert((profile, "trakt".to_owned()), now_ms);
                }
            }
        }
        if do_all || target.as_deref() == Some("simkl") {
            if self.simkl_client.load_tokens(profile).await.ok().flatten().is_some() {
                let _ = self
                    .simkl_client
                    .fetch_all_item_ids_only(profile)
                    .await
                    .map_err(|e| AppError::Platform(e.to_string()))?;
                if let Ok(mut ts) = self.tracker_last_synced.lock() {
                    ts.insert((profile, "simkl".to_owned()), now_ms);
                }
            }
        }
        if do_all || target.as_deref() == Some("mdblist") {
            if self
                .mdblist_tracker_client
                .load_tokens(profile)
                .await
                .ok()
                .flatten()
                .is_some()
            {
                let _ = self
                    .mdblist_tracker_client
                    .fetch_last_activities(profile)
                    .await
                    .map_err(|e| AppError::Platform(e.to_string()))?;
                if let Ok(mut ts) = self.tracker_last_synced.lock() {
                    ts.insert((profile, "mdblist".to_owned()), now_ms);
                }
            }
        }

        if let Some(ref p) = target {
            if !matches!(p.as_str(), "trakt" | "simkl" | "mdblist") {
                return Err(AppError::InvalidArgument(format!(
                    "unsupported tracker provider '{p}'"
                )));
            }
        }

        Ok(self.trackers_get_status().await)
    }

    pub fn watching_check_resume(
        &self,
        content_id: &str,
        content_type: &str,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> Result<Option<ResumePromptDto>, AppError> {
        let cid = content_id.trim();
        if cid.is_empty() {
            return Err(AppError::InvalidArgument("content_id is required".to_owned()));
        }
        let _ = content_type;
        let profile = self.active_profile_index();
        let progress_key = match (season, episode) {
            (Some(s), Some(e)) => format!("{cid}:{s}:{e}"),
            _ => cid.to_owned(),
        };
        let row: Option<(i64, i64, i64)> = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT position_ms, duration_ms, last_watched
                 FROM watch_progress
                 WHERE profile_index = ?1 AND progress_key = ?2",
            )?;
            let mut rows = stmt.query((profile, progress_key))?;
            if let Some(r) = rows.next()? {
                Ok(Some((r.get(0)?, r.get(1)?, r.get(2)?)))
            } else {
                Ok(None)
            }
        })?;
        let Some((position_ms, duration_ms, updated_at_ms)) = row else {
            return Ok(None);
        };
        if !should_store_progress(position_ms, duration_ms) || duration_ms <= 0 {
            return Ok(None);
        }
        let sync_settings = load_tracker_sync_settings(&self.storage, profile);
        let local_threshold = f64::from(sync_settings.local_completion_percent.clamp(90, 100));
        let percent = progress_percent(position_ms, duration_ms);
        if percent >= local_threshold {
            return Ok(None);
        }
        Ok(Some(ResumePromptDto {
            position_ms,
            duration_ms,
            percent,
            updated_at_ms,
        }))
    }

    // ---- 8B: Full 5-Root Settings ----

    pub fn settings_get_all(&self) -> Result<FullSettingsDto, AppError> {
        let profile = self.active_profile_index();
        let shell = self.load_shell_prefs_for_profile(profile)?;
        let mut layout = self
            .storage
            .get_profile_setting(profile, NS_DESKTOP_LAYOUT_SETTINGS)?
            .and_then(|raw| serde_json::from_str::<LayoutSettingsDto>(&raw).ok())
            .unwrap_or_default();
        layout.layout_mode = shell.layout_mode;
        layout.nav_bar_style = shell.nav_bar_style;

        let playback = load_playback_settings_sync(&self.storage, profile);
        let system = load_system_settings_sync(&self.storage, profile);
        Ok(FullSettingsDto {
            layout,
            playback,
            system,
        })
    }

    pub fn settings_update_layout(
        &self,
        patch: LayoutSettingsPatch,
    ) -> Result<LayoutSettingsDto, AppError> {
        let profile = self.active_profile_index();
        let mut current = self.settings_get_all()?.layout;

        let mut shell_patch = ShellPrefsPatch::default();
        let mut shell_dirty = false;
        if let Some(mode) = patch.layout_mode {
            shell_patch.layout_mode = Some(mode.clone());
            current.layout_mode = mode;
            shell_dirty = true;
        }
        if let Some(style) = patch.nav_bar_style {
            shell_patch.nav_bar_style = Some(style.clone());
            current.nav_bar_style = style;
            shell_dirty = true;
        }
        if shell_dirty {
            let updated_shell = self.set_shell_prefs(shell_patch)?;
            current.layout_mode = updated_shell.layout_mode;
            current.nav_bar_style = updated_shell.nav_bar_style;
        }

        if let Some(shape) = patch.poster_shape {
            let norm = shape.trim().to_ascii_lowercase();
            if !matches!(norm.as_str(), "poster" | "landscape" | "square") {
                return Err(AppError::InvalidArgument(format!("unsupported poster_shape '{shape}'")));
            }
            current.poster_shape = norm;
        }
        if let Some(radius) = patch.poster_radius {
            current.poster_radius = radius.min(32);
        }
        if let Some(v) = patch.show_poster_labels { current.show_poster_labels = v; }
        if let Some(v) = patch.show_ratings_on_posters { current.show_ratings_on_posters = v; }
        if let Some(v) = patch.show_watched_badges { current.show_watched_badges = v; }
        if let Some(v) = patch.hover_preview_enabled { current.hover_preview_enabled = v; }
        if let Some(v) = patch.hover_preview_delay_ms { current.hover_preview_delay_ms = v.clamp(250, 10_000); }
        if let Some(v) = patch.hover_preview_muted { current.hover_preview_muted = v; }
        if let Some(v) = patch.continue_watching_rows { current.continue_watching_rows = v.clamp(1, 5); }
        if let Some(v) = patch.show_cw_progress_bar { current.show_cw_progress_bar = v; }
        if let Some(v) = patch.hero_autoplay { current.hero_autoplay = v; }
        if let Some(v) = patch.meta_blur_unwatched_episodes { current.meta_blur_unwatched_episodes = v; }
        if let Some(v) = patch.meta_show_cast { current.meta_show_cast = v; }
        if let Some(v) = patch.meta_show_trailers { current.meta_show_trailers = v; }
        if let Some(v) = patch.streams_auto_group { current.streams_auto_group = v; }
        if let Some(v) = patch.streams_show_badges { current.streams_show_badges = v; }

        let json = serde_json::to_string(&current)?;
        self.storage
            .set_profile_setting(profile, NS_DESKTOP_LAYOUT_SETTINGS, &json)?;
        self.schedule_profile_settings_push(profile);
        Ok(current)
    }

    pub fn playback_settings(&self) -> PlaybackSettingsDto {
        load_playback_settings_sync(&self.storage, self.active_profile_index())
    }

    pub fn explicit_network_buffer_mode(&self) -> Option<nuvio_core::NetworkBufferMode> {
        let local = self
            .storage
            .get_kv(KV_PLAYBACK_LOCAL_SETTINGS)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<LocalPlaybackSettings>(&raw).ok())
            .unwrap_or_default();
        if is_network_buffer_mode_explicit(&local) {
            nuvio_core::NetworkBufferMode::parse(&local.network_buffer_mode)
        } else {
            None
        }
    }

    pub fn system_settings(&self) -> SystemSettingsDto {
        load_system_settings_sync(&self.storage, self.active_profile_index())
    }

    pub fn settings_update_playback(
        &self,
        patch: PlaybackSettingsPatch,
    ) -> Result<PlaybackSettingsDto, AppError> {
        let profile = self.active_profile_index();
        let mut current = load_playback_settings_sync(&self.storage, profile);
        let prev_local = self
            .storage
            .get_kv(KV_PLAYBACK_LOCAL_SETTINGS)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<LocalPlaybackSettings>(&raw).ok())
            .unwrap_or_default();
        let mut buffer_explicit = is_network_buffer_mode_explicit(&prev_local);
        let mut cloud_dirty = false;
        let mut local_dirty = false;

        if let Some(v) = patch.auto_play_next_episode { current.auto_play_next_episode = v; cloud_dirty = true; }
        if let Some(v) = patch.up_next_trigger_secs { current.up_next_trigger_secs = v.clamp(5, 300); cloud_dirty = true; }
        if let Some(v) = patch.still_watching_enabled { current.still_watching_enabled = v; cloud_dirty = true; }
        if let Some(v) = patch.still_watching_episodes { current.still_watching_episodes = v.clamp(1, 20); cloud_dirty = true; }
        if let Some(v) = patch.skip_intro_mode { current.skip_intro_mode = validate_skip_mode(&v)?; cloud_dirty = true; }
        if let Some(v) = patch.skip_recap_mode { current.skip_recap_mode = validate_skip_mode(&v)?; cloud_dirty = true; }
        if let Some(v) = patch.skip_outro_mode { current.skip_outro_mode = validate_skip_mode(&v)?; cloud_dirty = true; }
        if let Some(v) = patch.default_audio_lang { current.default_audio_lang = v.trim().to_owned(); cloud_dirty = true; }
        if let Some(v) = patch.default_sub_lang { current.default_sub_lang = v.trim().to_owned(); cloud_dirty = true; }
        if let Some(v) = patch.night_mode_default { current.night_mode_default = v; cloud_dirty = true; }
        if let Some(v) = patch.audio_boost_db {
            if !v.is_finite() || !(-12.0..=24.0).contains(&v) {
                return Err(AppError::InvalidArgument(
                    "audio_boost_db must be finite between -12.0 and 24.0".to_owned(),
                ));
            }
            current.audio_boost_db = v;
            cloud_dirty = true;
        }

        if let Some(v) = patch.hw_decode { current.hw_decode = validate_hw_decode(&v)?; local_dirty = true; }
        if let Some(v) = patch.network_buffer_mode {
            current.network_buffer_mode = validate_network_buffer_mode(&v)?;
            buffer_explicit = true;
            local_dirty = true;
        }
        if let Some(v) = patch.rtx_vsr_enabled { current.rtx_vsr_enabled = v; local_dirty = true; }
        if let Some(v) = patch.rtx_hdr_enabled { current.rtx_hdr_enabled = v; local_dirty = true; }
        if let Some(v) = patch.keep_awake_during_playback {
            current.keep_awake_during_playback = v;
            local_dirty = true;
            if !v {
                if let Ok(mut g) = self.keep_awake_guard.lock() {
                    let _ = g.take();
                }
            }
        }
        if let Some(v) = patch.os_media_controls_enabled {
            current.os_media_controls_enabled = v;
            local_dirty = true;
            if !v {
                let _ = self.media_controls.clear();
            }
        }

        if cloud_dirty {
            let cloud = CloudPlaybackSettings {
                auto_play_next_episode: current.auto_play_next_episode,
                up_next_trigger_secs: current.up_next_trigger_secs,
                still_watching_enabled: current.still_watching_enabled,
                still_watching_episodes: current.still_watching_episodes,
                skip_intro_mode: current.skip_intro_mode.clone(),
                skip_recap_mode: current.skip_recap_mode.clone(),
                skip_outro_mode: current.skip_outro_mode.clone(),
                default_audio_lang: current.default_audio_lang.clone(),
                default_sub_lang: current.default_sub_lang.clone(),
                night_mode_default: current.night_mode_default,
                audio_boost_db: current.audio_boost_db,
            };
            self.storage.set_profile_setting(
                profile,
                NS_PLAYBACK_CLOUD_SETTINGS,
                &serde_json::to_string(&cloud)?,
            )?;
            self.schedule_profile_settings_push(profile);
        }
        if local_dirty {
            let local = LocalPlaybackSettings {
                hw_decode: current.hw_decode.clone(),
                network_buffer_mode: current.network_buffer_mode.clone(),
                network_buffer_mode_explicit: Some(buffer_explicit),
                rtx_vsr_enabled: current.rtx_vsr_enabled,
                rtx_hdr_enabled: current.rtx_hdr_enabled,
                keep_awake_during_playback: current.keep_awake_during_playback,
                os_media_controls_enabled: current.os_media_controls_enabled,
            };
            self.storage.set_kv(
                KV_PLAYBACK_LOCAL_SETTINGS,
                &serde_json::to_string(&local)?,
            )?;
        }
        Ok(current)
    }

    pub fn settings_update_system(
        &self,
        patch: SystemSettingsPatch,
    ) -> Result<SystemSettingsDto, AppError> {
        let mut current = load_system_settings_sync(&self.storage, self.active_profile_index());
        let prev_local = self
            .storage
            .get_kv(KV_SYSTEM_SETTINGS)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<LocalSystemSettings>(&raw).ok())
            .unwrap_or_default();
        let mut renderer_backend_explicit = prev_local.renderer_backend_explicit == Some(true);
        let mut shell_patch = ShellPrefsPatch::default();
        let mut shell_dirty = false;
        if let Some(v) = patch.minimize_to_tray {
            shell_patch.close_to_tray = Some(v);
            current.minimize_to_tray = v;
            shell_dirty = true;
        }
        if let Some(v) = patch.controller_enabled {
            shell_patch.controller_enabled = Some(v);
            current.controller_enabled = v;
            shell_dirty = true;
        }
        if let Some(v) = patch.controller_sfx_enabled {
            shell_patch.controller_sound = Some(v);
            current.controller_sfx_enabled = v;
            shell_dirty = true;
        }
        if shell_dirty {
            let _ = self.set_shell_prefs(shell_patch)?;
        }

        let mut local_dirty = false;
        if let Some(v) = patch.ultra_low_tray_ram {
            current.ultra_low_tray_ram = v;
            local_dirty = true;
        }
        if let Some(v) = patch.start_on_boot { current.start_on_boot = v; local_dirty = true; }
        if let Some(v) = patch.renderer_backend {
            current.renderer_backend = validate_renderer_backend(&v)?;
            renderer_backend_explicit = true;
            local_dirty = true;
        }
        if let Some(v) = patch.discord_rpc_enabled {
            current.discord_rpc_enabled = v;
            local_dirty = true;
            if !v {
                self.discord_worker.clear();
            }
        }
        if let Some(v) = patch.sentry_enabled {
            current.sentry_enabled = v;
            local_dirty = true;
            if let Ok(mut cfg) = self.sentry_config.lock() {
                cfg.enabled = v;
                cfg.traces_sample_rate = 0.0;
                cfg.send_default_pii = false;
                sync_crash_hook(cfg.clone(), Some(self.log_ring.clone()));
            }
        }
        if let Some(v) = patch.auto_check_updates { current.auto_check_updates = v; local_dirty = true; }
        // `is_flatpak` is strictly read-only environment state and cannot be overridden via patch.
        current.is_flatpak = is_flatpak_environment();

        if local_dirty {
            let local = LocalSystemSettings {
                ultra_low_tray_ram: current.ultra_low_tray_ram,
                start_on_boot: current.start_on_boot,
                renderer_backend: current.renderer_backend.clone(),
                renderer_backend_explicit: Some(renderer_backend_explicit),
                discord_rpc_enabled: current.discord_rpc_enabled,
                sentry_enabled: current.sentry_enabled,
                auto_check_updates: current.auto_check_updates,
            };
            self.storage
                .set_kv(KV_SYSTEM_SETTINGS, &serde_json::to_string(&local)?)?;
        }
        Ok(current)
    }

    /// Evicts cached Continue Watching / home snapshots without deleting user `watch_progress`.
    pub fn settings_clear_cw_cache(&self) -> Result<u64, AppError> {
        let profile = self.active_profile_index();
        let mut evicted = 0u64;
        if let Ok(mut cache) = self.home_cache.lock() {
            self.home_cache_epoch
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            if cache.contains_key(&profile) {
                evicted += 1;
            }
            cache.clear();
        }
        self.invalidate_cw_enrichment_cache();
        let kv_deleted = self.storage.with_conn(|conn| {
            let n = conn.execute(
                "DELETE FROM kv_global WHERE key LIKE 'cw_cache:%'",
                [],
            )?;
            Ok(n as u64)
        })?;
        evicted += kv_deleted;
        self.record_log(
            LogLevel::Info,
            "nuvio_app::settings",
            &format!("Cleared {evicted} continue watching cache entries"),
        );
        Ok(evicted)
    }

    // ---- Membership ----

    pub async fn membership_get_overview(&self) -> MembershipOverviewDto {
        let access = self.member_access_repo.access().await;
        let cosmetics = member_access_to_dto(&access).entitlements;
        let overview = if self.auth_repo.state().is_registered_authenticated() {
            self.member_access_repo
                .fetch_overview()
                .await
                .unwrap_or_default()
        } else {
            Default::default()
        };
        MembershipOverviewDto {
            status: overview.status,
            tier: overview.tier,
            verified_at: overview.verified_at,
            supporter_since: overview.supporter_since,
            provider_connected: overview.provider_connected,
            has_subscription: overview.has_subscription,
            subscription_active: overview.subscription_active,
            subscription_status: overview.subscription_status,
            billing_provider: overview.billing_provider,
            membership_level: overview.membership_level,
            current_period_end: overview.current_period_end,
            cancels_at_period_end: overview.cancels_at_period_end,
            monthly_amount_cents: overview.monthly_amount_cents,
            currency_code: overview.currency_code,
            has_active_grant: overview.has_active_grant,
            grant_is_lifetime: overview.grant_is_lifetime,
            grant_expires_at: overview.grant_expires_at,
            grant_kind: overview.grant_kind,
            grant_tier: overview.grant_tier,
            grant_source: overview.grant_source,
            has_lifetime_grant: overview.has_lifetime_grant,
            lifetime_grant_tier: overview.lifetime_grant_tier,
            cosmetics,
        }
    }

    // ---- Diagnostics & Redacted Log Ring (`P1-23`) ----

    pub fn record_log(&self, level: LogLevel, target: &str, message: &str) {
        self.log_ring.push(level, target, message);
    }

    pub fn diagnostics_list_logs(&self, limit: Option<usize>) -> Vec<LogEntryDto> {
        let mut entries = self.log_ring.entries();
        if let Some(max) = limit.filter(|&n| n > 0) {
            if entries.len() > max {
                let drop_n = entries.len() - max;
                entries.drain(0..drop_n);
            }
        }
        entries
            .into_iter()
            .map(|e| LogEntryDto {
                timestamp: e.timestamp,
                level: e.level.as_str().to_owned(),
                target: scrub_sensitive_text(&e.target),
                message: scrub_sensitive_text(&e.message),
            })
            .collect()
    }

    pub fn diagnostics_clear_logs(&self) {
        self.log_ring.clear();
    }

    pub async fn diagnostics_export_logs(&self) -> Result<Option<String>, AppError> {
        let Some(path) = self
            .host
            .save_file_dialog(
                FileDialogSpec {
                    title: "Export Redacted Diagnostics Logs".to_owned(),
                    extensions: vec!["log".to_owned(), "txt".to_owned()],
                },
                "nuvioair-diagnostics.log".to_owned(),
            )
            .await
        else {
            return Ok(None);
        };
        let export_ring = self.log_ring.clone();
        let path_clone = path.clone();
        tokio::task::spawn_blocking(move || export_ring.export_to_file(&path_clone))
            .await
            .map_err(|e| AppError::Platform(e.to_string()))??;
        Ok(Some(path.display().to_string()))
    }

    // ---- Verified Ed25519 + SHA-256 Updater (`P0-03`, `P1-17`) ----

    pub async fn updater_check(&self) -> Result<UpdateCheckDto, AppError> {
        let appimage = std::env::var_os("APPIMAGE")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from);
        let env = UpdaterRequestEnv {
            is_flatpak: is_flatpak_environment(),
            manifest_url: &self.runtime_config.update_manifest_url,
            sig_url_override: &self.runtime_config.update_sig_url,
            pubkey_hex: &self.runtime_config.update_pubkey,
            current_version: env!("CARGO_PKG_VERSION"),
            target_os: std::env::consts::OS,
            target_arch: std::env::consts::ARCH,
            appimage_path: appimage.as_deref(),
            expected_version: None,
            allow_private_network: false,
            launch_installer: false,
        };
        self.updater_check_with_env(&env).await
    }

    #[cfg(test)]
    pub(crate) async fn updater_check_with_flatpak(
        &self,
        is_flatpak: bool,
    ) -> Result<UpdateCheckDto, AppError> {
        let appimage = std::env::var_os("APPIMAGE")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from);
        let env = UpdaterRequestEnv {
            is_flatpak,
            manifest_url: &self.runtime_config.update_manifest_url,
            sig_url_override: &self.runtime_config.update_sig_url,
            pubkey_hex: &self.runtime_config.update_pubkey,
            current_version: env!("CARGO_PKG_VERSION"),
            target_os: std::env::consts::OS,
            target_arch: std::env::consts::ARCH,
            appimage_path: appimage.as_deref(),
            expected_version: None,
            allow_private_network: false,
            launch_installer: false,
        };
        self.updater_check_with_env(&env).await
    }

    pub(crate) async fn updater_check_with_env(
        &self,
        env: &UpdaterRequestEnv<'_>,
    ) -> Result<UpdateCheckDto, AppError> {
        let current_version = env.current_version.to_owned();
        if env.is_flatpak {
            return Ok(UpdateCheckDto {
                available: false,
                current_version,
                latest_version: None,
                release_notes: None,
                download_url: None,
                is_flatpak: true,
                verified_signature: true,
            });
        }
        let manifest_url = env.manifest_url.trim();
        let pubkey_hex = env.pubkey_hex.trim();
        if manifest_url.is_empty() || pubkey_hex.is_empty() {
            return Ok(UpdateCheckDto {
                available: false,
                current_version,
                latest_version: None,
                release_notes: None,
                download_url: None,
                is_flatpak: false,
                verified_signature: false,
            });
        }

        let client = shared_ssrf_http_client(env.allow_private_network)?;
        let req_timeout = Some(Duration::from_secs(10));
        let (manifest_resp, pinned_release) = send_ssrf_get_manual_redirects_tracked_with_timeout(
            &client,
            manifest_url,
            env.allow_private_network,
            req_timeout,
        )
        .await?;
        let manifest_bytes = read_bounded_bytes(manifest_resp, MAX_MANIFEST_BYTES).await?;
        let effective_base_dir = pinned_release
            .as_ref()
            .map(|(base, _)| base.as_str())
            .unwrap_or_else(|| {
                manifest_url
                    .rsplit_once('/')
                    .map(|(prefix, _)| prefix)
                    .unwrap_or(manifest_url)
            });
        let sig_override = env.sig_url_override.trim();
        let effective_sig_url = if !sig_override.is_empty() {
            sig_override.to_owned()
        } else if pinned_release.is_some() {
            format!("{effective_base_dir}/SHA256SUMS.txt.sig")
        } else {
            format!("{manifest_url}.sig")
        };
        let (sig_resp, _) = send_ssrf_get_manual_redirects_tracked_with_timeout(
            &client,
            &effective_sig_url,
            env.allow_private_network,
            req_timeout,
        )
        .await?;
        let sig_bytes = read_bounded_bytes(sig_resp, MAX_SIG_BYTES).await?;

        verify_checksums_signature(&manifest_bytes, &sig_bytes, pubkey_hex)?;
        let text = String::from_utf8(manifest_bytes)
            .map_err(|_| AppError::InvalidArgument("update manifest is not UTF-8".to_owned()))?;
        let entries = parse_sha256sums(&text)?;
        let pinned_tag = pinned_release.as_ref().map(|(_, tag)| tag.as_str());
        let Some(selected) = select_best_update_artifact(
            &entries,
            &current_version,
            env.target_os,
            env.target_arch,
            env.appimage_path.is_some(),
            pinned_tag,
        ) else {
            return Ok(UpdateCheckDto {
                available: false,
                current_version,
                latest_version: None,
                release_notes: None,
                download_url: None,
                is_flatpak: false,
                verified_signature: true,
            });
        };
        Ok(UpdateCheckDto {
            available: true,
            current_version,
            latest_version: Some(selected.version),
            release_notes: None,
            download_url: Some(format!("{effective_base_dir}/{}", selected.filename)),
            is_flatpak: false,
            verified_signature: true,
        })
    }

    pub async fn updater_install(
        &self,
        expected_version: Option<String>,
    ) -> Result<UpdateInstallResultDto, AppError> {
        let appimage_path = std::env::var_os("APPIMAGE")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from);
        let env = UpdaterRequestEnv {
            is_flatpak: is_flatpak_environment(),
            manifest_url: &self.runtime_config.update_manifest_url,
            sig_url_override: &self.runtime_config.update_sig_url,
            pubkey_hex: &self.runtime_config.update_pubkey,
            current_version: env!("CARGO_PKG_VERSION"),
            target_os: std::env::consts::OS,
            target_arch: std::env::consts::ARCH,
            appimage_path: appimage_path.as_deref(),
            expected_version: expected_version.as_deref(),
            allow_private_network: false,
            launch_installer: true,
        };
        self.updater_install_with_env(&env).await
    }

    pub(crate) async fn updater_install_with_env(
        &self,
        env: &UpdaterRequestEnv<'_>,
    ) -> Result<UpdateInstallResultDto, AppError> {
        if env.is_flatpak {
            return Err(AppError::Platform(
                "Updates are managed by Flatpak. Run `flatpak update` to update nuvioAir."
                    .to_owned(),
            ));
        }
        let _install_guard = self.updater_install_lock.try_lock().map_err(|_| {
            AppError::InvalidArgument("An update installation is already in progress.".to_owned())
        })?;
        if self
            .updater_exit_scheduled
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(AppError::InvalidArgument(
                "An update installation is already launching; please wait for restart.".to_owned(),
            ));
        }

        let manifest_url = env.manifest_url.trim();
        let pubkey_hex = env.pubkey_hex.trim();
        if manifest_url.is_empty() || pubkey_hex.is_empty() {
            return Err(AppError::Crypto(
                "This build has no compiled-in Ed25519 updater key; install updates manually."
                    .to_owned(),
            ));
        }

        let client = shared_ssrf_http_client(env.allow_private_network)?;
        let req_timeout = Some(Duration::from_secs(15));
        let (manifest_resp, pinned_release) = send_ssrf_get_manual_redirects_tracked_with_timeout(
            &client,
            manifest_url,
            env.allow_private_network,
            req_timeout,
        )
        .await?;
        let manifest_bytes = read_bounded_bytes(manifest_resp, MAX_MANIFEST_BYTES).await?;
        let effective_base_dir = pinned_release
            .as_ref()
            .map(|(base, _)| base.as_str())
            .unwrap_or_else(|| {
                manifest_url
                    .rsplit_once('/')
                    .map(|(prefix, _)| prefix)
                    .unwrap_or(manifest_url)
            });
        let sig_override = env.sig_url_override.trim();
        let effective_sig_url = if !sig_override.is_empty() {
            sig_override.to_owned()
        } else if pinned_release.is_some() {
            format!("{effective_base_dir}/SHA256SUMS.txt.sig")
        } else {
            format!("{manifest_url}.sig")
        };
        let (sig_resp, _) = send_ssrf_get_manual_redirects_tracked_with_timeout(
            &client,
            &effective_sig_url,
            env.allow_private_network,
            req_timeout,
        )
        .await?;
        let sig_bytes = read_bounded_bytes(sig_resp, MAX_SIG_BYTES).await?;
        verify_checksums_signature(&manifest_bytes, &sig_bytes, pubkey_hex)?;

        let text = String::from_utf8(manifest_bytes)
            .map_err(|_| AppError::InvalidArgument("update manifest is not UTF-8".to_owned()))?;
        let entries = parse_sha256sums(&text)?;
        let pinned_tag = pinned_release.as_ref().map(|(_, tag)| tag.as_str());
        let is_appimage = env.appimage_path.is_some();
        let selected = select_best_update_artifact(
            &entries,
            env.current_version,
            env.target_os,
            env.target_arch,
            is_appimage,
            pinned_tag,
        )
        .ok_or_else(|| {
            AppError::NotFound("No compatible newer verified update found for this platform.".to_owned())
        })?;

        if let Some(exp) = env.expected_version.map(str::trim).filter(|s| !s.is_empty())
            && selected.version != exp
        {
            return Err(AppError::InvalidArgument(format!(
                "A newer version ({}) was published since your last check; check for updates again before installing.",
                selected.version
            )));
        }

        let updates_dir = self.storage.paths().cache_dir.join("updates");
        let selected_kind = selected.kind;
        let selected_filename = selected.filename.clone();
        let raw_appimage = env.appimage_path.map(std::path::Path::to_path_buf);
        let (target_path, replaced_appimage) = tokio::task::spawn_blocking(move || {
            if let Ok(meta) = std::fs::symlink_metadata(&updates_dir)
                && (meta.file_type().is_symlink() || !meta.is_dir())
            {
                return Err(AppError::InvalidPath(
                    "refusing update staging into symlinked updates directory".to_owned(),
                ));
            }
            if selected_kind == UpdateInstallerKind::LinuxAppImage
                && let Some(ai) = raw_appimage
                && let Ok(canonical) = std::fs::canonicalize(ai)
                && let Some(parent) = canonical.parent()
                && parent.is_dir()
            {
                let probe = parent.join(format!(".nuvio-write-probe-{}", std::process::id()));
                if std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&probe)
                    .is_ok()
                {
                    let _ = std::fs::remove_file(&probe);
                    return Ok((canonical, true));
                }
            }
            std::fs::create_dir_all(&updates_dir)?;
            Ok::<_, AppError>((updates_dir.join(&selected_filename), false))
        })
        .await
        .map_err(|e| AppError::Platform(format!("update staging prep join error: {e}")))??;

        let verified = download_verified_artifact_atomic(
            &selected.filename,
            &format!("{effective_base_dir}/{}", selected.filename),
            &selected.sha256_hex,
            &target_path,
            DEFAULT_MAX_UPDATE_BYTES,
            env.allow_private_network,
        )
        .await?;
        let installed_path_str = verified.target_path.to_string_lossy().into_owned();
        let launch_installer = env.launch_installer;

        let (action, message, should_exit) = match selected.kind {
            UpdateInstallerKind::WindowsNsis => {
                if launch_installer {
                    std::process::Command::new(&verified.target_path)
                        .args(["/P", "/UPDATE", "/R"])
                        .spawn()
                        .map_err(|e| {
                            AppError::Platform(format!("failed to launch NSIS updater: {e}"))
                        })?;
                }
                (
                    "installer_launched",
                    "Update verified — launching installer and restarting nuvioAir…".to_owned(),
                    launch_installer,
                )
            }
            UpdateInstallerKind::WindowsMsi => {
                if launch_installer {
                    std::process::Command::new("msiexec.exe")
                        .arg("/i")
                        .arg(&verified.target_path)
                        .arg("/passive")
                        .spawn()
                        .map_err(|e| {
                            AppError::Platform(format!("failed to launch Windows Installer: {e}"))
                        })?;
                }
                (
                    "installer_launched",
                    "Update verified — Windows Installer launched. Reopen nuvioAir once installation finishes.".to_owned(),
                    launch_installer,
                )
            }
            UpdateInstallerKind::LinuxAppImage if replaced_appimage => {
                if launch_installer {
                    // Wait until this process exits (releasing single-instance lock) before launching new AppImage.
                    let pid = std::process::id().to_string();
                    std::process::Command::new("sh")
                        .args([
                            "-c",
                            "i=0; while kill -0 \"$1\" 2>/dev/null && [ \"$i\" -lt 50 ]; do sleep 0.1; i=$((i+1)); done; exec \"$2\"",
                            "_",
                            &pid,
                        ])
                        .arg(&verified.target_path)
                        .env_remove("APPIMAGE")
                        .env_remove("APPDIR")
                        .env_remove("ARGV0")
                        .env_remove("OWD")
                        .spawn()
                        .map_err(|e| {
                            AppError::Platform(format!("failed to relaunch AppImage: {e}"))
                        })?;
                }
                (
                    "relaunch_required",
                    "Updated AppImage verified — restarting nuvioAir…".to_owned(),
                    launch_installer,
                )
            }
            UpdateInstallerKind::MacOsDmg => {
                if launch_installer {
                    std::process::Command::new("open")
                        .arg(&verified.target_path)
                        .spawn()
                        .map_err(|e| AppError::Platform(format!("failed to open DMG: {e}")))?;
                }
                (
                    "dmg_opened",
                    "Verified disk image opened — drag nuvioAir to Applications to finish updating.".to_owned(),
                    false,
                )
            }
            UpdateInstallerKind::LinuxAppImage | UpdateInstallerKind::LinuxPackage => (
                "downloaded",
                format!(
                    "Verified update saved to {installed_path_str}. Install it manually to finish updating."
                ),
                false,
            ),
        };

        if should_exit {
            self.updater_exit_scheduled
                .store(true, std::sync::atomic::Ordering::Release);
        }

        Ok(UpdateInstallResultDto {
            action: action.to_owned(),
            version: selected.version,
            filename: verified.filename,
            installed_path: installed_path_str,
            message,
            should_exit,
        })
    }

    // ---- About Notices (`P0-12`, matching THIRD_PARTY_LICENSES.md) ----

    pub fn about_get_licenses(&self) -> Vec<LicenseNoticeDto> {
        vec![
            LicenseNoticeDto {
                name: "nuvioAir".to_owned(),
                license: "GPL-3.0-or-later".to_owned(),
                copyright: "nuvioAir Contributors".to_owned(),
                url: "https://github.com/a209m/nuvioAir".to_owned(),
            },
            LicenseNoticeDto {
                name: "NuvioDesktop (upstream baseline)".to_owned(),
                license: "GPL-3.0".to_owned(),
                copyright: "Nuvio Media".to_owned(),
                url: "https://github.com/NuvioMedia/NuvioDesktop".to_owned(),
            },
            LicenseNoticeDto {
                name: "libmpv (0.41.0)".to_owned(),
                license: "GPL-3.0-or-later".to_owned(),
                copyright: "mpv Developers".to_owned(),
                url: "https://mpv.io".to_owned(),
            },
            LicenseNoticeDto {
                name: "FFmpeg (8.0.4, trimmed GPLv3)".to_owned(),
                license: "GPL-3.0-or-later".to_owned(),
                copyright: "FFmpeg Developers".to_owned(),
                url: "https://ffmpeg.org".to_owned(),
            },
            LicenseNoticeDto {
                name: "nuvio_engine (v0.1.9)".to_owned(),
                license: "GPL-3.0-or-later".to_owned(),
                copyright: "Nuvio Media".to_owned(),
                url: "https://github.com/NuvioMedia/nuvio-engine".to_owned(),
            },
            LicenseNoticeDto {
                name: "nuvio-usenet".to_owned(),
                license: "GPL-3.0".to_owned(),
                copyright: "Nuvio Media".to_owned(),
                url: "https://github.com/NuvioMedia/nuvio-usenet-engine".to_owned(),
            },
            LicenseNoticeDto {
                name: "silero-vad (v5)".to_owned(),
                license: "MIT".to_owned(),
                copyright: "Silero Team".to_owned(),
                url: "https://github.com/snakers4/silero-vad".to_owned(),
            },
            LicenseNoticeDto {
                name: "sherpa-onnx (v1.13.8)".to_owned(),
                license: "Apache-2.0".to_owned(),
                copyright: "k2-fsa Contributors".to_owned(),
                url: "https://github.com/k2-fsa/sherpa-onnx".to_owned(),
            },
            LicenseNoticeDto {
                name: "rquickjs / quickjs-ng".to_owned(),
                license: "MIT".to_owned(),
                copyright: "DelSkayn & QuickJS-ng Contributors".to_owned(),
                url: "https://github.com/DelSkayn/rquickjs".to_owned(),
            },
            LicenseNoticeDto {
                name: "rustls".to_owned(),
                license: "Apache-2.0 OR ISC OR MIT".to_owned(),
                copyright: "Rustls Contributors".to_owned(),
                url: "https://github.com/rustls/rustls".to_owned(),
            },
            LicenseNoticeDto {
                name: "ring".to_owned(),
                license: "ISC".to_owned(),
                copyright: "Brian Smith".to_owned(),
                url: "https://github.com/briansmith/ring".to_owned(),
            },
            LicenseNoticeDto {
                name: "Tauri (v2)".to_owned(),
                license: "MIT OR Apache-2.0".to_owned(),
                copyright: "Tauri Programme".to_owned(),
                url: "https://tauri.app".to_owned(),
            },
            LicenseNoticeDto {
                name: "SolidJS".to_owned(),
                license: "MIT".to_owned(),
                copyright: "Ryan Carniato & Contributors".to_owned(),
                url: "https://www.solidjs.com".to_owned(),
            },
            LicenseNoticeDto {
                name: "@tanstack/solid-virtual".to_owned(),
                license: "MIT".to_owned(),
                copyright: "Tanner Linsley & Contributors".to_owned(),
                url: "https://tanstack.com/virtual".to_owned(),
            },
            LicenseNoticeDto {
                name: "SQLite".to_owned(),
                license: "Public Domain".to_owned(),
                copyright: "SQLite Consortium".to_owned(),
                url: "https://www.sqlite.org/copyright.html".to_owned(),
            },
        ]
    }

    pub fn about_get_supporters(&self) -> Vec<SupporterEntryDto> {
        vec![SupporterEntryDto {
            name: "NuvioMedia Community".to_owned(),
            tier: "Community".to_owned(),
            role: "Upstream NuvioDesktop contributors & testers".to_owned(),
        }]
    }

    // ---- OS Integrations Lifecycle (SMTC/MPRIS2/NowPlaying, Keep-Awake, Discord RPC) ----

    pub fn os_attach_media_controls_hwnd(&self, hwnd: isize) -> Result<(), AppError> {
        self.media_controls.attach_hwnd(hwnd)
    }

    pub fn os_subscribe_media_commands(&self) -> UnboundedReceiver<MediaControlCommand> {
        self.media_controls.subscribe_commands()
    }

    pub fn os_on_playback_state(
        &self,
        playing: bool,
        title: Option<&str>,
        position_ms: u64,
        duration_ms: Option<u64>,
    ) {
        let profile = self.active_profile_index();
        let playback = load_playback_settings_sync(&self.storage, profile);
        let system = load_system_settings_sync(&self.storage, profile);

        let incoming_title = title.map(str::trim).filter(|s| !s.is_empty());
        let resolved_title = if let Some(t) = incoming_title {
            if let Ok(mut cached) = self.active_playback_title.lock() {
                *cached = Some(t.to_owned());
            }
            Some(t.to_owned())
        } else {
            self.active_playback_title
                .lock()
                .ok()
                .and_then(|g| g.clone())
        };

        // Keep-Awake: acquire RAII guard only while actively playing and opted in.
        if playing && playback.keep_awake_during_playback {
            if let Ok(mut g) = self.keep_awake_guard.lock() {
                if g.is_none() {
                    if let Ok(guard) = self.keep_awake.acquire() {
                        *g = Some(guard);
                    }
                }
            }
        } else if let Ok(mut g) = self.keep_awake_guard.lock() {
            let _ = g.take();
        }

        // OS Media Controls (SMTC / MPRIS2 / NowPlaying).
        if playback.os_media_controls_enabled {
            if let Some(t) = resolved_title.as_deref() {
                let meta = MediaMetadata {
                    title: t.to_owned(),
                    duration_ms,
                    position_ms,
                    ..Default::default()
                };
                let _ = self.media_controls.update_metadata(&meta);
            }
            let status = if playing {
                MediaPlaybackStatus::Playing
            } else {
                MediaPlaybackStatus::Paused
            };
            let _ = self.media_controls.set_status(status);
        }

        // Discord Rich Presence (strictly opt-in, default false; single coalescing worker).
        if system.discord_rpc_enabled {
            let title_owned = resolved_title.unwrap_or_else(|| "nuvioAir".to_owned());
            let snapshot = PresenceSnapshot::Player {
                title: title_owned,
                episode_label: None,
                poster_url: None,
                position_ms,
                duration_ms: duration_ms.unwrap_or(0),
                is_playing: playing,
            };
            self.discord_worker.send_update(snapshot);
        } else {
            self.discord_worker.clear();
        }
    }

    pub fn os_on_playback_stopped(&self) {
        if let Ok(mut cached) = self.active_playback_title.lock() {
            *cached = None;
        }
        if let Ok(mut g) = self.keep_awake_guard.lock() {
            let _ = g.take();
        }
        let _ = self.media_controls.clear();
        self.discord_worker.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use nuvio_core::{AppPaths, MasterKeyProvider};

    use super::*;
    use crate::host::{AppEvent, BoxFuture, FileDialogSpec, PlayerTelemetry, TrailerFrame, UiHost, WindowAction};

    struct MemKey(Mutex<Option<[u8; 32]>>);
    impl MasterKeyProvider for MemKey {
        fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
            Ok(*self.0.lock().unwrap())
        }
        fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
            *self.0.lock().unwrap() = Some(*key);
            Ok(())
        }
        fn delete_key(&self) -> Result<(), AppError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    struct NoopHost;
    impl UiHost for NoopHost {
        fn emit_event(&self, _event: AppEvent) {}
        fn push_telemetry(&self, _frame: PlayerTelemetry) {}
        fn push_trailer_frame(&self, _frame: TrailerFrame) {}
        fn request_window_action(&self, _action: WindowAction) {}
        fn open_file_dialog(&self, _spec: FileDialogSpec) -> BoxFuture<'static, Option<PathBuf>> {
            Box::pin(async { None })
        }
        fn open_external_url(&self, _url: String) -> Result<(), AppError> { Ok(()) }
        fn clipboard_write(&self, _text: String) -> Result<(), AppError> { Ok(()) }
        fn locale_changed(&self, _tag: String, _is_rtl: bool) {}
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("nuvio-p8-{tag}-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn setup(tag: &str) -> (TempDir, AppFacade) {
        let dir = TempDir::new(tag);
        let paths = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let storage = AppStorage::open_with_key_provider(paths, Arc::new(MemKey(Mutex::new(None)))).unwrap();
        let facade = AppFacade::from_storage(storage, Arc::new(NoopHost), None).unwrap();
        (dir, facade)
    }

    #[test]
    fn phase8_dtos_match_frozen_wire_contract() {
        let full = FullSettingsDto {
            layout: LayoutSettingsDto::default(),
            playback: PlaybackSettingsDto::default(),
            system: SystemSettingsDto::default(),
        };
        let v = serde_json::to_value(&full).unwrap();
        assert_eq!(v["system"]["discord_rpc_enabled"], false);
        assert_eq!(v["system"]["sentry_enabled"], false);
        assert_eq!(v["playback"]["keep_awake_during_playback"], true);
        assert_eq!(v["playback"]["hw_decode"], "auto");
        assert_eq!(v["playback"]["network_buffer_mode"], "balanced");
        assert_eq!(v["layout"]["poster_shape"], "poster");

        let round: FullSettingsDto = serde_json::from_value(v).unwrap();
        assert_eq!(round, full);
    }

    static SENTRY_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn settings_update_persists_across_reload() {
        let _sentry_guard = SENTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = TempDir::new("settings-persist");
        let paths1 = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let key_provider = Arc::new(MemKey(Mutex::new(None)));
        {
            let storage = AppStorage::open_with_key_provider(paths1.clone(), key_provider.clone()).unwrap();
            let facade = AppFacade::from_storage(storage, Arc::new(NoopHost), None).unwrap();
            facade
                .settings_update_layout(LayoutSettingsPatch {
                    poster_shape: Some("landscape".to_owned()),
                    hover_preview_delay_ms: Some(1500),
                    ..Default::default()
                })
                .unwrap();
            facade
                .settings_update_playback(PlaybackSettingsPatch {
                    hw_decode: Some("d3d11va".to_owned()),
                    network_buffer_mode: Some("large".to_owned()),
                    skip_intro_mode: Some("auto".to_owned()),
                    audio_boost_db: Some(6.0),
                    ..Default::default()
                })
                .unwrap();
            assert!(facade
                .settings_update_playback(PlaybackSettingsPatch {
                    network_buffer_mode: Some("invalid".to_owned()),
                    ..Default::default()
                })
                .is_err());
            facade
                .settings_update_system(SystemSettingsPatch {
                    renderer_backend: Some("gpu-next".to_owned()),
                    discord_rpc_enabled: Some(true),
                    sentry_enabled: Some(true),
                    ..Default::default()
                })
                .unwrap();
        }
        let storage2 = AppStorage::open_with_key_provider(paths1, key_provider).unwrap();
        let facade2 = AppFacade::from_storage(storage2, Arc::new(NoopHost), None).unwrap();
        let all = facade2.settings_get_all().unwrap();
        assert_eq!(all.layout.poster_shape, "landscape");
        assert_eq!(all.layout.hover_preview_delay_ms, 1500);
        assert_eq!(all.playback.hw_decode, "d3d11va");
        assert_eq!(all.playback.network_buffer_mode, "large");
        assert_eq!(all.playback.skip_intro_mode, "auto");
        assert_eq!(all.playback.audio_boost_db, 6.0);
        assert_eq!(all.system.renderer_backend, "gpu-next");
        assert!(all.system.discord_rpc_enabled);
        assert!(all.system.sentry_enabled);
    }

    #[test]
    fn explicit_network_buffer_mode_tracks_user_override() {
        let (_dir, facade) = setup("buffer-explicit");
        assert_eq!(facade.explicit_network_buffer_mode(), None);

        facade
            .settings_update_playback(PlaybackSettingsPatch {
                hw_decode: Some("d3d11va".to_owned()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(facade.explicit_network_buffer_mode(), None);

        facade
            .settings_update_playback(PlaybackSettingsPatch {
                network_buffer_mode: Some("balanced".to_owned()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            facade.explicit_network_buffer_mode(),
            Some(nuvio_core::NetworkBufferMode::Balanced)
        );

        facade
            .settings_update_playback(PlaybackSettingsPatch {
                network_buffer_mode: Some("large".to_owned()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            facade.explicit_network_buffer_mode(),
            Some(nuvio_core::NetworkBufferMode::Large)
        );
    }

    #[test]
    fn legacy_network_buffer_mode_preserves_non_default_selection() {
        let (_dir, facade) = setup("buffer-legacy");
        for (mode, expected) in [
            ("large", Some(nuvio_core::NetworkBufferMode::Large)),
            ("low", Some(nuvio_core::NetworkBufferMode::Low)),
            ("balanced", None),
        ] {
            let legacy = serde_json::json!({
                "hw_decode": "auto",
                "network_buffer_mode": mode,
                "rtx_vsr_enabled": false,
                "rtx_hdr_enabled": false,
                "keep_awake_during_playback": true,
                "os_media_controls_enabled": true
            });
            facade
                .storage()
                .set_kv(KV_PLAYBACK_LOCAL_SETTINGS, &legacy.to_string())
                .unwrap();
            assert_eq!(facade.explicit_network_buffer_mode(), expected, "mode={mode}");
        }
    }

    #[test]
    fn legacy_renderer_backend_defaults_to_gpu_next_until_explicit() {
        let (_dir, facade) = setup("renderer-legacy");
        let legacy = serde_json::json!({
            "start_on_boot": false,
            "renderer_backend": "gpu",
            "discord_rpc_enabled": false,
            "sentry_enabled": false,
            "auto_check_updates": true
        });
        facade
            .storage()
            .set_kv(KV_SYSTEM_SETTINGS, &legacy.to_string())
            .unwrap();
        assert_eq!(facade.system_settings().renderer_backend, "gpu-next");

        facade
            .settings_update_system(SystemSettingsPatch {
                renderer_backend: Some("gpu".to_owned()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(facade.system_settings().renderer_backend, "gpu");
    }

    #[test]
    fn diagnostics_list_logs_scrubs_secrets() {
        let (_dir, facade) = setup("diag-scrub");
        facade.record_log(
            LogLevel::Warn,
            "nuvio_test::auth",
            "Authorization: Bearer super_secret_token_999 api_key=MY_SECRET_KEY",
        );
        let logs = facade.diagnostics_list_logs(Some(10));
        let joined: String = logs.iter().map(|l| l.message.as_str()).collect::<Vec<_>>().join(" ");
        assert!(!joined.contains("super_secret_token_999"));
        assert!(!joined.contains("MY_SECRET_KEY"));
        assert!(joined.contains("[REDACTED]"));

        facade.diagnostics_clear_logs();
        assert!(facade.diagnostics_list_logs(None).is_empty());
    }

    #[tokio::test]
    async fn updater_check_respects_is_flatpak() {
        let (_dir, facade) = setup("updater-flatpak");
        let fp = facade.updater_check_with_flatpak(true).await.unwrap();
        assert!(fp.is_flatpak);
        assert!(!fp.available);
        assert!(fp.download_url.is_none());
    }

    #[tokio::test]
    async fn updater_check_and_install_verify_ed25519_sha256_and_version_guard() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // Deterministic test-only Ed25519 vector (seed = 0x42 * 32).
        const TEST_PUB: &str = "2152f8d19b791d24453242e15f2eab6cb7cffa7b6a5ed30097960e069881db12";
        const TEST_SIG: &str = "f5abbacbfd3c56ac040c9c06b62500bfd1e7dfc2bd792ab6c2ad2db24847533dd72fc4b7c17b6ef0dfee462f167817c49404a497990eeeaf9270121157f06b03";
        const TEST_HASH: &str = "6c75d99044c18a047b3b1436dad695ef60ef16530e67c0b60db618a848b41d8f";
        const PAYLOAD: &[u8] = b"fake-nsis-payload";
        let manifest = format!(
            "{TEST_HASH}  nuvioAir_0.2.0_x64-setup.exe\n{}  nuvioAir_0.2.0_x64_en-US.msi\n{}  nuvioAir_0.2.0_amd64.AppImage\n{}  nuvioAir_0.2.0_amd64.AppImage.zsync\n",
            "b".repeat(64),
            "c".repeat(64),
            "d".repeat(64),
        );

        let tamper_sig = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tamper_payload = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ts = Arc::clone(&tamper_sig);
        let tp = Arc::clone(&tamper_payload);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let manifest_srv = manifest.clone();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let first_line = raw.lines().next().unwrap_or("");
                let (status, body): (&str, Vec<u8>) = if first_line.contains("SHA256SUMS.txt.sig") {
                    let s = if ts.load(std::sync::atomic::Ordering::SeqCst) {
                        format!("00{}", &TEST_SIG[2..])
                    } else {
                        TEST_SIG.to_owned()
                    };
                    ("200 OK", s.into_bytes())
                } else if first_line.contains("SHA256SUMS.txt") {
                    ("200 OK", manifest_srv.as_bytes().to_vec())
                } else if first_line.contains("nuvioAir_0.2.0_x64-setup.exe") {
                    let b = if tp.load(std::sync::atomic::Ordering::SeqCst) {
                        b"corrupted-payload".to_vec()
                    } else {
                        PAYLOAD.to_vec()
                    };
                    ("200 OK", b)
                } else {
                    ("404 Not Found", b"nope".to_vec())
                };
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(header.as_bytes()).await;
                let _ = sock.write_all(&body).await;
            }
        });

        let (_dir, facade) = setup("updater-e2e");
        let manifest_url = format!("http://{addr}/SHA256SUMS.txt");

        let base_env = UpdaterRequestEnv {
            is_flatpak: false,
            manifest_url: &manifest_url,
            sig_url_override: "",
            pubkey_hex: TEST_PUB,
            current_version: "0.1.0",
            target_os: "windows",
            target_arch: "x86_64",
            appimage_path: None,
            expected_version: None,
            allow_private_network: true,
            launch_installer: false,
        };

        // 1. Valid signature selects Windows NSIS -setup.exe over .msi/.AppImage/.zsync.
        let ok_check = facade.updater_check_with_env(&base_env).await.unwrap();
        assert!(ok_check.available);
        assert!(ok_check.verified_signature);
        assert_eq!(ok_check.latest_version.as_deref(), Some("0.2.0"));
        assert!(
            ok_check
                .download_url
                .as_deref()
                .is_some_and(|u| u.ends_with("/nuvioAir_0.2.0_x64-setup.exe"))
        );

        // 2. Tampered .sig fails closed.
        tamper_sig.store(true, std::sync::atomic::Ordering::SeqCst);
        let bad_sig = facade.updater_check_with_env(&base_env).await;
        assert!(bad_sig.is_err());
        tamper_sig.store(false, std::sync::atomic::Ordering::SeqCst);

        // 3. expected_version mismatch aborts before download (consent TOCTOU guard).
        let mismatch_env = UpdaterRequestEnv {
            expected_version: Some("0.1.9"),
            ..base_env
        };
        let mismatch = facade.updater_install_with_env(&mismatch_env).await;
        assert!(mismatch.is_err());

        // 4. SHA-256 mismatch rejects and does not leave staged file behind.
        let install_env = UpdaterRequestEnv {
            expected_version: Some("0.2.0"),
            ..base_env
        };
        tamper_payload.store(true, std::sync::atomic::Ordering::SeqCst);
        let bad_sha = facade.updater_install_with_env(&install_env).await;
        assert!(bad_sha.is_err());
        let staged = facade
            .storage
            .paths()
            .cache_dir
            .join("updates")
            .join("nuvioAir_0.2.0_x64-setup.exe");
        assert!(!staged.exists());
        tamper_payload.store(false, std::sync::atomic::Ordering::SeqCst);

        // 5. Valid install stages verified artifact cleanly without launching OS installer.
        let installed = facade.updater_install_with_env(&install_env).await.unwrap();
        assert_eq!(installed.action, "installer_launched");
        assert_eq!(installed.version, "0.2.0");
        assert!(!installed.should_exit);
        assert_eq!(std::fs::read(&installed.installed_path).unwrap(), PAYLOAD);

        srv.abort();
    }

    #[test]
    fn about_get_licenses_covers_required_components() {
        let (_dir, facade) = setup("licenses");
        let notices = facade.about_get_licenses();
        let names: Vec<&str> = notices.iter().map(|n| n.name.as_str()).collect();
        for required in ["libmpv", "nuvio_engine", "silero-vad", "sherpa-onnx", "FFmpeg", "rquickjs"] {
            assert!(
                names.iter().any(|n| n.contains(required)),
                "missing license notice for {required}"
            );
        }
    }

    #[test]
    fn default_sentry_disabled_does_not_install_crash_hook() {
        let _sentry_guard = SENTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_dir, facade) = setup("sentry-default-off");
        assert!(!SystemSettingsDto::default().sentry_enabled);
        {
            let mut cfg = facade.sentry_config.lock().unwrap();
            assert!(!cfg.enabled);
            cfg.dsn = "https://abc123@example.com/1".to_owned();
        }
        assert!(!facade.install_sentry_crash_hook_if_enabled());
    }

    #[test]
    fn settings_update_system_toggles_runtime_sentry_hook() {
        let _sentry_guard = SENTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_dir, facade) = setup("sentry-toggle");
        assert!(!SystemSettingsDto::default().sentry_enabled);
        {
            let mut cfg = facade.sentry_config.lock().unwrap();
            cfg.dsn = "https://key@o0.ingest.sentry.io/1".to_owned();
        }

        let enabled = facade
            .settings_update_system(SystemSettingsPatch {
                sentry_enabled: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert!(enabled.sentry_enabled);
        assert!(nuvio_os::is_sentry_runtime_enabled());

        let disabled = facade
            .settings_update_system(SystemSettingsPatch {
                sentry_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert!(!disabled.sentry_enabled);
        assert!(!nuvio_os::is_sentry_runtime_enabled());
    }

    #[test]
    fn system_settings_respects_profile_2() {
        let (_dir, facade) = setup("sys-profile-2");
        facade
            .storage()
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO profiles (profile_index, id, name, avatar_color_hex, pin_enabled)
                     VALUES (2, 'profile-2', 'Profile Two', '#42A5F5', 0)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let _ = facade.switch_profile(2).unwrap();
        let updated = facade
            .settings_update_system(SystemSettingsPatch {
                minimize_to_tray: Some(true),
                ultra_low_tray_ram: Some(true),
                controller_enabled: Some(false),
                controller_sfx_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert!(updated.minimize_to_tray);
        assert!(updated.ultra_low_tray_ram);
        assert!(!updated.controller_enabled);
        assert!(!updated.controller_sfx_enabled);

        let loaded = load_system_settings_sync(facade.storage(), 2);
        assert!(loaded.minimize_to_tray);
        assert!(loaded.ultra_low_tray_ram);
        assert!(!loaded.controller_enabled);
        assert!(!loaded.controller_sfx_enabled);
        assert_eq!(facade.settings_get_all().unwrap().system, loaded);
    }

    #[test]
    fn ultra_low_tray_ram_defaults_false_for_legacy_json() {
        assert!(!SystemSettingsDto::default().ultra_low_tray_ram);
        let legacy_dto = serde_json::json!({
            "minimize_to_tray": true,
            "start_on_boot": false,
            "renderer_backend": "gpu-next",
            "discord_rpc_enabled": false,
            "sentry_enabled": false,
            "controller_enabled": true,
            "controller_sfx_enabled": true,
            "auto_check_updates": true,
            "is_flatpak": false
        });
        let parsed: SystemSettingsDto = serde_json::from_value(legacy_dto).unwrap();
        assert!(!parsed.ultra_low_tray_ram);

        let (_dir, facade) = setup("ultra-low-legacy");
        let legacy_local = serde_json::json!({
            "start_on_boot": false,
            "renderer_backend": "gpu-next",
            "discord_rpc_enabled": false,
            "sentry_enabled": false,
            "auto_check_updates": true
        });
        facade
            .storage()
            .set_kv(KV_SYSTEM_SETTINGS, &legacy_local.to_string())
            .unwrap();
        assert!(!facade.system_settings().ultra_low_tray_ram);
    }

    #[test]
    fn playback_state_caches_title_across_pause_resume_and_clears_on_stop() {
        let (_dir, facade) = setup("title-cache");
        facade.os_on_playback_state(true, Some("Dune: Part Two"), 10_000, Some(120_000));
        assert_eq!(
            facade.media_controls.current_metadata().title,
            "Dune: Part Two"
        );
        facade.os_on_playback_state(false, None, 15_000, Some(120_000));
        assert_eq!(
            facade.media_controls.current_metadata().title,
            "Dune: Part Two"
        );
        assert_eq!(
            facade.active_playback_title.lock().unwrap().as_deref(),
            Some("Dune: Part Two")
        );
        facade.os_on_playback_stopped();
        assert!(facade.active_playback_title.lock().unwrap().is_none());
        assert!(!facade.discord_worker.is_running());
    }

    #[test]
    fn tracker_local_completion_clamps_to_90_and_governs_resume_prompt() {
        let (_dir, facade) = setup("completion-policy");
        let clamped = facade
            .trackers_set_settings(TrackerSyncSettingsPatch {
                local_completion_percent: Some(60),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(clamped.local_completion_percent, 90);

        let raised = facade
            .trackers_set_settings(TrackerSyncSettingsPatch {
                local_completion_percent: Some(95),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(raised.local_completion_percent, 95);

        facade
            .storage()
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO watch_progress (profile_index, progress_key, content_id, content_type, position_ms, duration_ms, last_watched)
                     VALUES (1, 'tt999', 'tt999', 'movie', 920000, 1000000, 12345)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        // 92% is below raised 95% threshold -> resume prompt still shown.
        let resume = facade
            .watching_check_resume("tt999", "movie", None, None)
            .unwrap();
        assert!(resume.is_some());

        // Lowering threshold back to 90% marks 92% complete -> no resume prompt.
        let _ = facade
            .trackers_set_settings(TrackerSyncSettingsPatch {
                local_completion_percent: Some(90),
                ..Default::default()
            })
            .unwrap();
        let none = facade
            .watching_check_resume("tt999", "movie", None, None)
            .unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn discord_worker_coalesces_updates_and_never_spawns_when_disabled() {
        let (_dir, facade) = setup("discord-worker-off");
        facade.os_on_playback_state(true, Some("Film"), 0, Some(600_000));
        facade.os_on_playback_stopped();
        assert!(!facade.discord_worker.is_running());

        let connect_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let connect_calls_ref = Arc::clone(&connect_calls);
        let client = DiscordIpcClient::with_transport_factory(
            DISCORD_DEFAULT_CLIENT_ID,
            Box::new(move || {
                connect_calls_ref.fetch_add(1, Ordering::SeqCst);
                None
            }),
        );
        let worker = DiscordRpcWorker::with_client(client);
        assert!(!worker.is_running());
        worker.clear();
        assert!(!worker.is_running());
        for i in 0..5 {
            worker.send_update(PresenceSnapshot::Player {
                title: format!("Title {i}"),
                episode_label: None,
                poster_url: None,
                position_ms: i * 1_000,
                duration_ms: 600_000,
                is_playing: true,
            });
        }
        assert!(worker.is_running());
        worker.shutdown();
        assert!(!worker.is_running());
        assert!(connect_calls.load(Ordering::SeqCst) <= 1);
    }
}
