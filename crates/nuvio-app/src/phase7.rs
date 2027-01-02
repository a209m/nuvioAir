//! Phase 7 `AppFacade` methods & DTOs: AutoSync V2 / AudioSync and Watch Party.
//! Zero `tauri::*` imports — shared identically by Stack A and future Stack C.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nuvio_autosync::{
    ASR_ORT_VERSION, AffineTimeMapping, AudioSyncConfig, AudioSyncSamplingMode,
    AudioSyncSpotRequest, AudioSyncTracker, AutoSyncCacheKey, AutoSyncConfig, AutoSyncError,
    AutoSyncSubtitleTextRetimer, CANDIDATE_FPS_SCALES, DETECTOR_BIAS_MS, DialogueSpotPlanner,
    HeadlessMpvPcmReader, MIN_SPOT_AUDIO_MS, OPTIMIZED_ORT_ASSETS, PcmSpotReader,
    ProvisionalPolicy, SHERPA_ONNX_VERSION, SPOT_MS, SherpaSubprocessBackend, SileroVad,
    SpeechTimeline, SubtitleAudioAligner, SubtitleSpeechTrack, TrackerOutcome, WordAnchorMatcher,
    align_subtitles_v2, analyze_pcm_into_timeline, asr_ort_pack_specs, content_sha256_hex,
    is_playlist_url, load_container_index_cached, parse_subtitle_cues, sherpa_runner_pack_spec,
};
use nuvio_autosync::asr::AsrBackend;
use nuvio_cloud::party::{
    ActionOrigin, ActiveParty, BufferingAction, CHAT_MAX_HISTORY, COORDINATOR_TICK_MS,
    DEFAULT_MAX_PARTY_MEMBERS, DriftEvalInput, PartyAction, PartyChatMessage, PartyError,
    PartyEvent, PartyMemberStatus, PartyNotice, PartyPresence, SYNC_LOOP_INTERVAL_MS,
    ShareableTarget, StreamShareCandidate, SyncCommand, WatchPartyService, expected_position_ms,
    generate_client_id, is_valid_party_code, normalize_party_code, party_media_key,
    sanitize_chat_body,
};
use nuvio_cloud::{
    AuthRepository, PartyChatPayload, PartyIdentity, PartyMedia, PartyPlayback, PartySource,
    SupabaseClient, SupabaseError, generate_uuid_v4,
};
use nuvio_core::{AppError, AppStorage, LazyBinaryManager, PackProgress, validate_url_for_ssrf};
use nuvio_mpv::{ExternalPlayerKind, TelemetrySnapshot, discover_players};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::facade::{AppFacade, list_profiles_sync};
use crate::host::{AppEvent, UiHost};
use crate::phase6::build_pack_spec_from_env;

const PARTY_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const PARTY_JWT_CHECK_INTERVAL: Duration = Duration::from_secs(60);
const PARTY_JWT_REFRESH_AGE: Duration = Duration::from_secs(45 * 60);
const PARTY_REMOTE_SEEK_SETTLE: Duration = Duration::from_millis(2_500);
const PARTY_SNAPSHOT_DEBOUNCE: Duration = Duration::from_secs(3);
const PARTY_DRIFT_EMIT_INTERVAL: Duration = Duration::from_secs(2);

pub const NS_AUTOSYNC_SETTINGS: &str = "autosync_settings";
pub const KV_PARTY_DEVICE_ID: &str = "party_device_id";
pub const SHERPA_PACK_PROGRESS_ID: &str = "sherpa-onnx";
const PARTY_MIN_MEMBERS: i32 = 2;
const PARTY_MAX_MEMBERS: i32 = 6;
const AUTOSYNC_MAX_TOLERANCE_MS: i64 = 5_000;
const AUDIOSYNC_PCM_TIMEOUT: Duration = Duration::from_secs(90);
const AUDIOSYNC_ASR_TOTAL_TIMEOUT: Duration = Duration::from_secs(90);
const AUDIOSYNC_ASR_CHUNK_TIMEOUT: Duration = Duration::from_secs(30);
const AUDIOSYNC_MAX_SHIFT_MS: f64 = 60_000.0;

// ---- Phase 7A: AutoSync V2 & AudioSync DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoSyncSettingsDto {
    pub on_start: bool,
    pub aggressive: bool,
    pub tolerance_ms: i64,
    pub audio_sync_enabled: bool,
    pub audio_sampling_mode: AudioSyncSamplingMode,
    pub asr_installed: bool,
    pub asr_version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AutoSyncSettingsPatch {
    #[serde(default)]
    pub on_start: Option<bool>,
    #[serde(default)]
    pub aggressive: Option<bool>,
    #[serde(default)]
    pub tolerance_ms: Option<i64>,
    #[serde(default)]
    pub audio_sync_enabled: Option<bool>,
    #[serde(default)]
    pub audio_sampling_mode: Option<AudioSyncSamplingMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoSyncRunRequest {
    pub media_url: String,
    pub subtitle_text: String,
    pub subtitle_format: String,
    /// Kept for serde backwards-compatibility; IPC values are ignored in favor of
    /// server-side derivation in `AppFacade::autosync_run`.
    #[serde(default)]
    pub allow_private_network: Option<bool>,
    #[serde(default)]
    pub use_audio_sync: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoSyncRunResultDto {
    pub status: String,
    pub mode: String,
    pub offset_ms: i64,
    pub fps_ratio: f64,
    pub confidence: f64,
    pub retimed_text: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredAutoSyncSettings {
    #[serde(default)]
    config: AutoSyncConfig,
    #[serde(default)]
    audio: AudioSyncConfig,
}

// ---- Phase 7B: Watch Party DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyMemberDto {
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub is_host: bool,
    pub buffering: bool,
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyChatMessageDto {
    pub id: String,
    pub client_id: String,
    pub user_id: String,
    pub display_name: String,
    pub text: String,
    pub created_at_ms: i64,
    pub pending: bool,
    #[serde(default)]
    pub mine: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyMediaDto {
    pub title: String,
    #[serde(default)]
    pub episode_title: Option<String>,
    pub meta_id: String,
    pub meta_type: String,
    #[serde(default)]
    pub video_id: Option<String>,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub poster: Option<String>,
    pub media_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartySharedStreamDto {
    pub media_key: String,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub addon_name: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub video_size: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PartySyncCommandDto {
    Seek { position_ms: i64 },
    SetPaused { paused: bool },
    SetRate { rate: f32 },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PartyPlayerMediaInfo {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub is_server_target: bool,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub meta_id: Option<String>,
    #[serde(default)]
    pub meta_type: Option<String>,
    #[serde(default)]
    pub video_id: Option<String>,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub video_size: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PartyLocalPlayerState {
    pub player_gen: u64,
    pub closed_gen: u64,
    pub media_key: Option<String>,
    pub media_info: Option<PartyPlayerMediaInfo>,
    pub initial_load_completed: bool,
    pub last_local_status: PartyMemberStatus,
    pub last_telemetry_eval_at: Option<Instant>,
    pub last_coord_tick_at: Option<Instant>,
    pub last_remote_seek_at: Option<Instant>,
    pub last_state_emit_at: Option<Instant>,
    pub last_drift_bucket: i8,
    pub last_snapshot_refresh_at: Option<Instant>,
    pub snapshot_refresh_inflight: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartyPlaybackDto {
    pub title: String,
    pub content_id: String,
    pub content_type: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub position_ms: i64,
    pub paused: bool,
    pub rate: f32,
    pub state_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchPartyStateDto {
    pub active: bool,
    pub party_id: Option<String>,
    pub code: Option<String>,
    pub is_host: bool,
    pub host_only: bool,
    pub sharing_enabled: bool,
    pub max_members: i32,
    pub members: Vec<PartyMemberDto>,
    pub messages: Vec<PartyChatMessageDto>,
    pub playback: Option<PartyPlaybackDto>,
    pub clock_offset_ms: i64,
    pub drift_ms: i64,
    pub buffering_peers: Vec<String>,
    pub can_use_external_player: bool,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub self_member_id: Option<String>,
    #[serde(default)]
    pub media: Option<PartyMediaDto>,
    #[serde(default)]
    pub shared_stream: Option<PartySharedStreamDto>,
}

impl WatchPartyStateDto {
    pub fn inactive() -> Self {
        Self {
            active: false,
            party_id: None,
            code: None,
            is_host: false,
            host_only: true,
            sharing_enabled: true,
            max_members: DEFAULT_MAX_PARTY_MEMBERS,
            members: Vec::new(),
            messages: Vec::new(),
            playback: None,
            clock_offset_ms: 0,
            drift_ms: 0,
            buffering_peers: Vec::new(),
            can_use_external_player: true,
            connected: false,
            self_member_id: None,
            media: None,
            shared_stream: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyCreateMediaInput {
    #[serde(default)]
    pub media_type: Option<String>,
    #[serde(default)]
    pub meta_id: Option<String>,
    #[serde(default)]
    pub meta_type: Option<String>,
    #[serde(default)]
    pub video_id: Option<String>,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub episode_title: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareTargetValidationDto {
    pub shareable: bool,
    pub reason: Option<String>,
}

// ---- Helpers ----

pub(crate) fn load_or_create_party_device_id(storage: &AppStorage) -> String {
    if let Ok(Some(raw)) = storage.get_kv(KV_PARTY_DEVICE_ID) {
        let decoded = serde_json::from_str::<String>(&raw).unwrap_or(raw);
        let trimmed = decoded.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let id = generate_uuid_v4();
    if let Ok(json) = serde_json::to_string(&id) {
        let _ = storage.set_kv(KV_PARTY_DEVICE_ID, &json);
    }
    id
}

fn sherpa_runner_pack_name() -> String {
    format!("sherpa-onnx-{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn sherpa_runner_filename() -> String {
    let ext = if std::env::consts::OS.eq_ignore_ascii_case("windows") {
        ".exe"
    } else {
        ""
    };
    format!(
        "sherpa-onnx-offline-{}-{}{ext}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

struct AudioSyncFallbackCtx<'a> {
    media_url: &'a str,
    subtitle_text: &'a str,
    target_cues: &'a [nuvio_autosync::CueInterval],
    stored: &'a StoredAutoSyncSettings,
    allow_private: bool,
    container_reason: &'a str,
    cancel: Arc<CancellationToken>,
}

struct AsrPackPaths {
    runner_binary: PathBuf,
    encoder_path: PathBuf,
    decoder_path: PathBuf,
    joiner_path: PathBuf,
    tokens_path: PathBuf,
}

fn find_asr_pack_paths(storage: &AppStorage) -> Option<AsrPackPaths> {
    let mgr = LazyBinaryManager::new(&storage.paths().data_dir);
    let runner_binary = mgr
        .installed_binary(
            &sherpa_runner_pack_name(),
            SHERPA_ONNX_VERSION,
            &sherpa_runner_filename(),
            None,
        )
        .ok()
        .flatten()?
        .binary_path;
    let model_dir = mgr
        .pack_dir(&format!("sherpa-model-{ASR_ORT_VERSION}"), ASR_ORT_VERSION)
        .ok()?;
    let encoder_path = model_dir.join(OPTIMIZED_ORT_ASSETS[0].name);
    let decoder_path = model_dir.join(OPTIMIZED_ORT_ASSETS[1].name);
    let joiner_path = model_dir.join(OPTIMIZED_ORT_ASSETS[2].name);
    let tokens_path = model_dir.join(OPTIMIZED_ORT_ASSETS[3].name);
    if ![&encoder_path, &decoder_path, &joiner_path, &tokens_path]
        .iter()
        .all(|p| p.is_file())
    {
        return None;
    }
    Some(AsrPackPaths {
        runner_binary,
        encoder_path,
        decoder_path,
        joiner_path,
        tokens_path,
    })
}

fn clear_autosync_cancel_if_matches(
    slot: &Mutex<Option<Arc<CancellationToken>>>,
    token: &Arc<CancellationToken>,
) {
    if let Ok(mut guard) = slot.lock() {
        if guard.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, token)) {
            *guard = None;
        }
    }
}

struct ActiveCancelGuard<'a> {
    slot: &'a Mutex<Option<Arc<CancellationToken>>>,
    token: Arc<CancellationToken>,
}

impl Drop for ActiveCancelGuard<'_> {
    fn drop(&mut self) {
        clear_autosync_cancel_if_matches(self.slot, &self.token);
    }
}

fn upsert_party_chat_message(messages: &mut Vec<PartyChatMessageDto>, msg: PartyChatMessageDto) {
    let existing = messages.iter_mut().find(|cur| {
        cur.id == msg.id
            || (!msg.client_id.is_empty()
                && cur.user_id == msg.user_id
                && cur.client_id == msg.client_id)
    });
    if let Some(slot) = existing {
        *slot = msg;
    } else {
        messages.push(msg);
    }
    if messages.len() > CHAT_MAX_HISTORY {
        let drop_n = messages.len() - CHAT_MAX_HISTORY;
        messages.drain(0..drop_n);
    }
}

fn is_asr_installed(storage: &AppStorage) -> bool {
    let mgr = LazyBinaryManager::new(&storage.paths().data_dir);
    let pack = sherpa_runner_pack_name();
    let filename = sherpa_runner_filename();
    mgr.installed_binary(&pack, SHERPA_ONNX_VERSION, &filename, None)
        .ok()
        .flatten()
        .is_some()
}

fn load_autosync_stored(storage: &AppStorage, profile_index: i64) -> StoredAutoSyncSettings {
    storage
        .get_profile_setting(profile_index, NS_AUTOSYNC_SETTINGS)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<StoredAutoSyncSettings>(&raw).ok())
        .unwrap_or_default()
}

fn build_autosync_dto(storage: &AppStorage, stored: &StoredAutoSyncSettings) -> AutoSyncSettingsDto {
    let installed = is_asr_installed(storage);
    AutoSyncSettingsDto {
        on_start: stored.config.on_start,
        aggressive: stored.config.aggressive,
        tolerance_ms: stored.config.tolerance_ms,
        audio_sync_enabled: stored.audio.fallback_enabled,
        audio_sampling_mode: stored.audio.sampling_mode,
        asr_installed: installed,
        asr_version: installed.then(|| SHERPA_ONNX_VERSION.to_owned()),
    }
}

fn trim_non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn build_party_media_from_input(media: Option<PartyCreateMediaInput>) -> PartyMedia {
    let input = media.unwrap_or_default();
    let title = trim_non_empty(input.title).unwrap_or_else(|| "nuvioAir Watch Party".to_owned());
    let Some(meta_id) = trim_non_empty(input.meta_id) else {
        return PartyMedia {
            media_type: "browsing".to_owned(),
            meta_id: "home".to_owned(),
            meta_type: "movie".to_owned(),
            video_id: None,
            season: None,
            episode: None,
            title,
            episode_title: None,
            description: None,
            poster: None,
            background: None,
            logo: None,
            source: None,
        };
    };
    let has_episode = input.season.is_some() || input.episode.is_some();
    let meta_type = trim_non_empty(input.meta_type).unwrap_or_else(|| {
        if has_episode {
            "series".to_owned()
        } else {
            "movie".to_owned()
        }
    });
    let media_type = trim_non_empty(input.media_type).unwrap_or_else(|| meta_type.clone());
    let source = trim_non_empty(input.filename).map(|filename| PartySource {
        info_hash: None,
        file_idx: None,
        filename: Some(filename),
        video_size: None,
        binge_group: None,
        addon_id: None,
        name: None,
    });
    PartyMedia {
        media_type,
        meta_id,
        meta_type,
        video_id: trim_non_empty(input.video_id),
        season: input.season,
        episode: input.episode,
        title,
        episode_title: trim_non_empty(input.episode_title),
        description: None,
        poster: None,
        background: None,
        logo: None,
        source,
    }
}

fn map_party_error(err: PartyError) -> AppError {
    match err {
        PartyError::InvalidCode => {
            AppError::InvalidArgument("Enter a valid 6-character party code (no 0, O, 1, I).".to_owned())
        }
        PartyError::SignInRequired => {
            AppError::Auth("Sign in to your Nuvio account to use watch parties.".to_owned())
        }
        PartyError::Unavailable => {
            AppError::Platform("Watch parties aren't available right now.".to_owned())
        }
        other => AppError::Platform(other.to_string()),
    }
}

fn map_supabase_err(err: SupabaseError) -> AppError {
    AppError::Platform(err.to_string())
}

fn active_party_to_dto(
    active: &ActiveParty,
    playback: Option<&PartyPlayback>,
    shared_stream: Option<&ShareableTarget>,
    messages: Vec<PartyChatMessageDto>,
    clock_offset_ms: i64,
    drift_ms: i64,
) -> WatchPartyStateDto {
    let buffering_peers: Vec<String> = active
        .presence
        .iter()
        .filter(|(_, p)| matches!(p.status, PartyMemberStatus::Buffering))
        .map(|(id, _)| id.clone())
        .collect();
    let members = active
        .members
        .iter()
        .map(|m| {
            let is_host = active.host_member_id.as_deref() == Some(m.id.as_str());
            let presence = active.presence.get(&m.id);
            let online = if m.id == active.member_id {
                active.connected
            } else {
                presence.is_some()
            };
            let buffering = presence.is_some_and(|p| {
                matches!(p.status, PartyMemberStatus::Buffering)
            });
            PartyMemberDto {
                user_id: m.id.clone(),
                display_name: m.display_name.clone(),
                avatar_url: m.avatar_url.clone(),
                is_host,
                buffering,
                online,
            }
        })
        .collect();
    let playback_dto = playback.map(|p| PartyPlaybackDto {
        title: active.media.title.clone(),
        content_id: active.media.meta_id.clone(),
        content_type: active.media.meta_type.clone(),
        season: active.media.season,
        episode: active.media.episode,
        position_ms: p.position_ms,
        paused: p.paused,
        rate: p.rate,
        state_seq: p.seq,
    });
    let media_dto = PartyMediaDto {
        title: active.media.title.clone(),
        episode_title: active.media.episode_title.clone(),
        meta_id: active.media.meta_id.clone(),
        meta_type: active.media.meta_type.clone(),
        video_id: active.media.video_id.clone(),
        season: active.media.season,
        episode: active.media.episode,
        poster: active.media.poster.clone(),
        media_key: active.media_key(),
    };
    let shared_stream_dto = shared_stream.map(|s| {
        let ps = s.as_party_stream();
        PartySharedStreamDto {
            media_key: ps.media_key.clone(),
            url: ps.url.clone(),
            headers: ps.headers.clone(),
            name: ps.name.clone(),
            addon_name: ps.addon_name.clone(),
            filename: ps.filename.clone(),
            video_size: ps.video_size,
        }
    });
    WatchPartyStateDto {
        active: true,
        party_id: Some(active.id.clone()),
        code: Some(active.code.clone()),
        is_host: active.is_host(),
        host_only: active.host_only,
        sharing_enabled: active.sharing,
        max_members: active.max_members.clamp(PARTY_MIN_MEMBERS, PARTY_MAX_MEMBERS),
        members,
        messages,
        playback: playback_dto,
        clock_offset_ms,
        drift_ms,
        buffering_peers,
        can_use_external_player: false,
        connected: active.connected,
        self_member_id: Some(active.member_id.clone()),
        media: Some(media_dto),
        shared_stream: shared_stream_dto,
    }
}

fn chat_payload_to_dto(p: PartyChatPayload, self_member_id: Option<&str>) -> PartyChatMessageDto {
    let mine = p.mine || self_member_id.is_some_and(|id| id == p.member_id);
    PartyChatMessageDto {
        id: p.id.to_string(),
        client_id: p.client_id.unwrap_or_else(|| p.id.to_string()),
        user_id: p.member_id,
        display_name: p.name,
        text: p.body,
        created_at_ms: p.sent_at,
        pending: false,
        mine,
    }
}

fn party_chat_msg_to_dto(m: PartyChatMessage, self_member_id: Option<&str>) -> PartyChatMessageDto {
    let id = m.id.map(|v| v.to_string()).unwrap_or_else(|| m.key.clone());
    let mine = m.mine || self_member_id.is_some_and(|s| s == m.member_id);
    PartyChatMessageDto {
        id,
        client_id: m.client_id.unwrap_or(m.key),
        user_id: m.member_id,
        display_name: m.name,
        text: m.body,
        created_at_ms: m.sent_at,
        pending: matches!(m.status, nuvio_cloud::party::PartyChatStatus::Sending),
        mine,
    }
}

fn format_party_notice(notice: &PartyNotice) -> String {
    match notice.action {
        PartyAction::Paused => format!("{} paused playback", notice.name),
        PartyAction::Resumed => format!("{} resumed playback", notice.name),
        PartyAction::Seeked => {
            let secs = (notice.position_ms.max(0) / 1000) as i64;
            format!("{} seeked to {}:{:02}", notice.name, secs / 60, secs % 60)
        }
        PartyAction::Speed => format!("{} changed speed to {:.2}x", notice.name, notice.rate),
    }
}

fn drift_bucket(drift_ms: i64) -> i8 {
    let abs = drift_ms.unsigned_abs();
    if abs <= 80 {
        0
    } else if abs <= 1_500 {
        1
    } else {
        2
    }
}

#[derive(Clone)]
struct PartySupervisorCtx {
    host: Arc<dyn UiHost>,
    supabase: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    party_service: Arc<WatchPartyService>,
    party_active: Arc<AtomicBool>,
    party_device_id: String,
    party_cache_state: Arc<Mutex<WatchPartyStateDto>>,
    party_supervisor_gen: Arc<AtomicU64>,
    party_drift_ms: Arc<AtomicI64>,
    party_player_state: Arc<Mutex<PartyLocalPlayerState>>,
    my_gen: u64,
}

fn url_sha256_hex(url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hex::encode(hasher.finalize())
}

// ---- `AppFacade` Phase 7 Methods ----

impl AppFacade {
    // ---- 7A: AutoSync V2 & AudioSync ----

    pub fn autosync_get_settings(&self) -> Result<AutoSyncSettingsDto, AppError> {
        let profile = self.active_profile_index();
        let stored = load_autosync_stored(&self.storage, profile);
        Ok(build_autosync_dto(&self.storage, &stored))
    }

    pub fn autosync_set_settings(
        &self,
        patch: AutoSyncSettingsPatch,
    ) -> Result<AutoSyncSettingsDto, AppError> {
        let profile = self.active_profile_index();
        let mut stored = load_autosync_stored(&self.storage, profile);
        if let Some(on_start) = patch.on_start {
            stored.config.on_start = on_start;
        }
        if let Some(aggressive) = patch.aggressive {
            stored.config.aggressive = aggressive;
        }
        if let Some(tol) = patch.tolerance_ms {
            if !(0..=AUTOSYNC_MAX_TOLERANCE_MS).contains(&tol) {
                return Err(AppError::InvalidArgument(format!(
                    "tolerance_ms must be between 0 and {AUTOSYNC_MAX_TOLERANCE_MS}"
                )));
            }
            stored.config.tolerance_ms = tol;
        }
        if let Some(audio_enabled) = patch.audio_sync_enabled {
            stored.audio.fallback_enabled = audio_enabled;
        }
        if let Some(mode) = patch.audio_sampling_mode {
            stored.audio.sampling_mode = mode;
        }
        let json = serde_json::to_string(&stored)?;
        self.storage
            .set_profile_setting(profile, NS_AUTOSYNC_SETTINGS, &json)?;
        Ok(build_autosync_dto(&self.storage, &stored))
    }

    pub fn autosync_cancel(&self) {
        if let Ok(mut slot) = self.autosync_active_cancel.lock() {
            if let Some(tok) = slot.take() {
                tok.cancel();
            }
        }
        if let Ok(mut delay) = self.autosync_delay_state.lock() {
            delay.cancel_for_track_change_or_dispose();
        }
    }

    pub async fn autosync_run(
        &self,
        req: AutoSyncRunRequest,
    ) -> Result<AutoSyncRunResultDto, AppError> {
        let media_url = req.media_url.trim();
        if media_url.is_empty() {
            return Err(AppError::InvalidArgument("media_url is required".to_owned()));
        }
        if req.subtitle_text.trim().is_empty() {
            return Err(AppError::InvalidArgument("subtitle_text is required".to_owned()));
        }
        let format = req.subtitle_format.trim().to_ascii_lowercase();
        if !matches!(format.as_str(), "srt" | "vtt" | "ass") {
            return Err(AppError::InvalidArgument(format!(
                "unsupported subtitle_format '{format}' (expected srt, vtt, or ass)"
            )));
        }

        let stored = load_autosync_stored(&self.storage, self.active_profile_index());
        let use_audio = req.use_audio_sync.unwrap_or(stored.audio.fallback_enabled);
        let allow_private = self.derive_autosync_allow_private(media_url).await;

        let cancel = {
            let mut delay = self
                .autosync_delay_state
                .lock()
                .map_err(|_| AppError::Platform("autosync delay mutex poisoned".to_owned()))?;
            Arc::new(delay.begin_autosync())
        };
        if let Ok(mut slot) = self.autosync_active_cancel.lock() {
            if let Some(prev) = slot.replace(Arc::clone(&cancel)) {
                prev.cancel();
            }
        }
        let _active_guard = ActiveCancelGuard {
            slot: &self.autosync_active_cancel,
            token: Arc::clone(&cancel),
        };

        if is_playlist_url(media_url) {
            return Ok(AutoSyncRunResultDto {
                status: "skipped".to_owned(),
                mode: "none".to_owned(),
                offset_ms: 0,
                fps_ratio: 1.0,
                confidence: 0.0,
                retimed_text: None,
                reason: Some("HLS/DASH playlists cannot be range-indexed for AutoSync V2.".to_owned()),
            });
        }

        let hint = format!("target.{format}");
        let target_cues = parse_subtitle_cues(&req.subtitle_text, Some(&hint));
        if target_cues.is_empty() {
            return Ok(AutoSyncRunResultDto {
                status: "failed".to_owned(),
                mode: "none".to_owned(),
                offset_ms: 0,
                fps_ratio: 1.0,
                confidence: 0.0,
                retimed_text: None,
                reason: Some("No subtitle cues could be parsed from subtitle_text.".to_owned()),
            });
        }

        let index_res = load_container_index_cached(
            &self.autosync_index_cache,
            media_url,
            HashMap::new(),
            allow_private,
        )
        .await;

        if cancel.is_cancelled() {
            return Ok(AutoSyncRunResultDto {
                status: "cancelled".to_owned(),
                mode: "none".to_owned(),
                offset_ms: 0,
                fps_ratio: 1.0,
                confidence: 0.0,
                retimed_text: None,
                reason: Some("AutoSync cancelled.".to_owned()),
            });
        }

        let container_reason = match index_res {
            Ok(Some(index)) if !index.tracks.is_empty() => {
                let ref_track = index
                    .tracks
                    .iter()
                    .max_by_key(|t| t.cues.len())
                    .expect("non-empty tracks");
                let cache_key = AutoSyncCacheKey::new(
                    url_sha256_hex(media_url),
                    content_sha256_hex(req.subtitle_text.as_bytes()),
                )
                .ok();
                let cached = cache_key
                    .as_ref()
                    .and_then(|k| self.autosync_result_cache.get(k));
                let alignment = match cached {
                    Some(hit) => Ok(Some(hit)),
                    None => align_subtitles_v2(
                        &ref_track.cues,
                        &target_cues,
                        &ref_track.estimated_end_starts_ms,
                        stored.config.aggressive,
                        Some(&cancel),
                    ),
                };

                match alignment {
                    Err(AutoSyncError::Cancelled) => {
                        return Ok(AutoSyncRunResultDto {
                            status: "cancelled".to_owned(),
                            mode: "none".to_owned(),
                            offset_ms: 0,
                            fps_ratio: 1.0,
                            confidence: 0.0,
                            retimed_text: None,
                            reason: Some("AutoSync cancelled.".to_owned()),
                        });
                    }
                    Ok(Some(res)) if res.confident => {
                        if let Some(k) = cache_key {
                            self.autosync_result_cache.insert(k, res.clone());
                        }
                        return Ok(self.finalize_autosync_match(
                            &req.subtitle_text,
                            "container_v2",
                            res.alignment_scale,
                            res.alignment_intercept_ms,
                            res.activity_score,
                            stored.config.tolerance_ms,
                        ));
                    }
                    Ok(_) => "Container reference tracks did not produce a confident alignment.".to_owned(),
                    Err(err) => err.to_string(),
                }
            }
            Ok(_) => "Container exposes no embedded subtitle reference tracks.".to_owned(),
            Err(err) => err.to_string(),
        };

        if use_audio {
            return self
                .run_audio_sync_fallback(AudioSyncFallbackCtx {
                    media_url,
                    subtitle_text: &req.subtitle_text,
                    target_cues: &target_cues,
                    stored: &stored,
                    allow_private,
                    container_reason: &container_reason,
                    cancel: Arc::clone(&cancel),
                })
                .await;
        }

        Ok(AutoSyncRunResultDto {
            status: "skipped".to_owned(),
            mode: "none".to_owned(),
            offset_ms: 0,
            fps_ratio: 1.0,
            confidence: 0.0,
            retimed_text: None,
            reason: Some(container_reason),
        })
    }

    async fn derive_autosync_allow_private(&self, media_url: &str) -> bool {
        let Ok(parsed) = url::Url::parse(media_url) else {
            return false;
        };
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return false;
        }
        if self
            .p2p_backend
            .active_playback_stream_url()
            .await
            .as_deref()
            .is_some_and(|u| u.trim() == media_url)
        {
            return true;
        }
        if let Some((active_url, _)) = self.usenet_sidecar.active_playback_context().await
            && active_url.trim() == media_url
        {
            return true;
        }
        let target_origin = parsed.origin().ascii_serialization();
        self.media_server_store
            .list(self.active_profile_index())
            .ok()
            .is_some_and(|servers| {
                servers.into_iter().any(|c| {
                    c.enabled
                        && url::Url::parse(c.address.trim())
                            .ok()
                            .is_some_and(|u| u.origin().ascii_serialization() == target_origin)
                })
            })
    }

    fn finalize_autosync_match(
        &self,
        subtitle_text: &str,
        mode: &str,
        scale: f64,
        intercept_ms: f64,
        confidence: f64,
        tolerance_ms: i64,
    ) -> AutoSyncRunResultDto {
        let offset_ms = intercept_ms.round() as i64;
        let needs_scale = (scale - 1.0).abs() > 1e-4;
        if offset_ms.abs() <= tolerance_ms && !needs_scale {
            return AutoSyncRunResultDto {
                status: "skipped".to_owned(),
                mode: mode.to_owned(),
                offset_ms,
                fps_ratio: scale,
                confidence,
                retimed_text: None,
                reason: Some("Subtitle timing already within tolerance.".to_owned()),
            };
        }
        let mapper = AffineTimeMapping {
            scale,
            intercept_ms,
        };
        let retimed = AutoSyncSubtitleTextRetimer::retime(subtitle_text, &mapper);
        if let Ok(mut delay) = self.autosync_delay_state.lock() {
            delay.set_autosync_offset_ms(offset_ms);
        }
        AutoSyncRunResultDto {
            status: "applied".to_owned(),
            mode: mode.to_owned(),
            offset_ms,
            fps_ratio: scale,
            confidence,
            retimed_text: retimed,
            reason: None,
        }
    }

    async fn run_audio_sync_fallback(
        &self,
        ctx: AudioSyncFallbackCtx<'_>,
    ) -> Result<AutoSyncRunResultDto, AppError> {
        let AudioSyncFallbackCtx {
            media_url,
            subtitle_text,
            target_cues,
            stored,
            allow_private,
            container_reason,
            cancel,
        } = ctx;
        let asr_paths = find_asr_pack_paths(&self.storage);
        let fallback_mode = if asr_paths.is_some() {
            "audio_asr"
        } else {
            "audio_vad"
        };
        let cancelled = |mode: &str| AutoSyncRunResultDto {
            status: "cancelled".to_owned(),
            mode: mode.to_owned(),
            offset_ms: 0,
            fps_ratio: 1.0,
            confidence: 0.0,
            retimed_text: None,
            reason: Some("AutoSync cancelled.".to_owned()),
        };
        if cancel.is_cancelled() {
            return Ok(cancelled("none"));
        }

        if media_url.contains("://") {
            let parsed = validate_url_for_ssrf(media_url, allow_private)
                .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Ok(AutoSyncRunResultDto {
                    status: "skipped".to_owned(),
                    mode: fallback_mode.to_owned(),
                    offset_ms: 0,
                    fps_ratio: 1.0,
                    confidence: 0.0,
                    retimed_text: None,
                    reason: Some(format!(
                        "{container_reason} AudioSync supports only http/https URLs or local files."
                    )),
                });
            }
        } else if !Path::new(media_url).is_file() {
            return Ok(AutoSyncRunResultDto {
                status: "skipped".to_owned(),
                mode: fallback_mode.to_owned(),
                offset_ms: 0,
                fps_ratio: 1.0,
                confidence: 0.0,
                retimed_text: None,
                reason: Some(format!(
                    "{container_reason} AudioSync media source is neither a valid HTTP(S) URL nor an existing local file."
                )),
            });
        }

        let Some(mpv_bin) = discover_players(None)
            .into_iter()
            .find(|p| p.kind == ExternalPlayerKind::Mpv)
            .map(|p| p.executable)
        else {
            return Ok(AutoSyncRunResultDto {
                status: "skipped".to_owned(),
                mode: fallback_mode.to_owned(),
                offset_ms: 0,
                fps_ratio: 1.0,
                confidence: 0.0,
                retimed_text: None,
                reason: Some(format!(
                    "{container_reason} AudioSync skipped: headless libmpv/mpv binary is unavailable."
                )),
            });
        };

        let track = SubtitleSpeechTrack::from_cues(target_cues);
        if track.is_empty() {
            return Ok(AutoSyncRunResultDto {
                status: "skipped".to_owned(),
                mode: fallback_mode.to_owned(),
                offset_ms: 0,
                fps_ratio: 1.0,
                confidence: 0.0,
                retimed_text: None,
                reason: Some(format!(
                    "{container_reason} AudioSync skipped: no dialogue cues available for spot planning."
                )),
            });
        }

        let duration_ms = track.ends_ms.iter().copied().max().unwrap_or(0);
        let (spot_count, target_bytes, max_bytes) = stored.audio.sampling_mode.spot_budget();
        let spots = DialogueSpotPlanner::plan(
            std::slice::from_ref(&track),
            duration_ms,
            spot_count,
            SPOT_MS,
            0,
        );
        if spots.is_empty() {
            return Ok(AutoSyncRunResultDto {
                status: "skipped".to_owned(),
                mode: fallback_mode.to_owned(),
                offset_ms: 0,
                fps_ratio: 1.0,
                confidence: 0.0,
                retimed_text: None,
                reason: Some(format!(
                    "{container_reason} AudioSync skipped: insufficient media duration for dialogue spot planning."
                )),
            });
        }

        let temp_dir = self.storage.paths().cache_dir.join("autosync-tmp");
        let reader = HeadlessMpvPcmReader::new(mpv_bin, temp_dir.clone());
        let spot_req = AudioSyncSpotRequest {
            url: media_url.to_owned(),
            headers: HashMap::new(),
            spots_ms: spots,
            spot_ms: SPOT_MS,
            target_bytes,
            max_bytes,
            min_spot_ms: MIN_SPOT_AUDIO_MS,
            audio_language: None,
            allow_private_network: allow_private,
        };

        let spot_res = tokio::select! {
            _ = cancel.cancelled() => return Ok(cancelled("none")),
            res = tokio::time::timeout(AUDIOSYNC_PCM_TIMEOUT, reader.read_spots(&spot_req)) => {
                match res {
                    Err(_) => {
                        return Ok(AutoSyncRunResultDto {
                            status: "failed".to_owned(),
                            mode: fallback_mode.to_owned(),
                            offset_ms: 0,
                            fps_ratio: 1.0,
                            confidence: 0.0,
                            retimed_text: None,
                            reason: Some(format!(
                                "{container_reason} AudioSync PCM extraction timed out."
                            )),
                        });
                    }
                    Ok(Err(err)) => {
                        return Ok(AutoSyncRunResultDto {
                            status: "failed".to_owned(),
                            mode: fallback_mode.to_owned(),
                            offset_ms: 0,
                            fps_ratio: 1.0,
                            confidence: 0.0,
                            retimed_text: None,
                            reason: Some(format!(
                                "{container_reason} AudioSync PCM extraction failed: {err}"
                            )),
                        });
                    }
                    Ok(Ok(val)) => val,
                }
            }
        };

        if spot_res.chunks.is_empty() {
            let (status, detail) = match spot_res.failure {
                Some(f) => ("failed", format!("AudioSync PCM extraction failed: {f}")),
                None => ("skipped", "AudioSync decoded no usable PCM speech spots.".to_owned()),
            };
            return Ok(AutoSyncRunResultDto {
                status: status.to_owned(),
                mode: fallback_mode.to_owned(),
                offset_ms: 0,
                fps_ratio: 1.0,
                confidence: 0.0,
                retimed_text: None,
                reason: Some(format!("{container_reason} {detail}")),
            });
        }

        if cancel.is_cancelled() {
            return Ok(cancelled("none"));
        }

        let chunks = Arc::new(spot_res.chunks);
        let chunks_for_vad = Arc::clone(&chunks);
        let cancel_for_vad = Arc::clone(&cancel);
        let vad_timeline = match tokio::task::spawn_blocking(move || {
            let mut vad = SileroVad::embedded()?;
            let timeline = SpeechTimeline::new();
            for chunk in chunks_for_vad.iter() {
                if cancel_for_vad.is_cancelled() {
                    return Err(AutoSyncError::Cancelled);
                }
                analyze_pcm_into_timeline(&mut vad, chunk, &timeline)?;
            }
            Ok::<_, AutoSyncError>(timeline)
        })
        .await
        {
            Ok(Ok(tl)) => tl,
            Ok(Err(AutoSyncError::Cancelled)) => return Ok(cancelled("none")),
            Ok(Err(err)) => {
                return Ok(AutoSyncRunResultDto {
                    status: "failed".to_owned(),
                    mode: fallback_mode.to_owned(),
                    offset_ms: 0,
                    fps_ratio: 1.0,
                    confidence: 0.0,
                    retimed_text: None,
                    reason: Some(format!("{container_reason} Silero VAD failed: {err}")),
                });
            }
            Err(err) => {
                return Ok(AutoSyncRunResultDto {
                    status: "failed".to_owned(),
                    mode: fallback_mode.to_owned(),
                    offset_ms: 0,
                    fps_ratio: 1.0,
                    confidence: 0.0,
                    retimed_text: None,
                    reason: Some(format!("{container_reason} Silero VAD task failed: {err}")),
                });
            }
        };

        let mut asr_note: Option<String> = None;
        if let Some(asr) = asr_paths {
            let backend = SherpaSubprocessBackend {
                runner_binary: asr.runner_binary,
                encoder_path: asr.encoder_path,
                decoder_path: asr.decoder_path,
                joiner_path: asr.joiner_path,
                tokens_path: asr.tokens_path,
                temp_dir,
                num_threads: 2,
                timeout: AUDIOSYNC_ASR_CHUNK_TIMEOUT,
            };
            let chunks_for_asr = Arc::clone(&chunks);
            let cancel_for_asr = Arc::clone(&cancel);
            let asr_outcome = tokio::select! {
                _ = cancel.cancelled() => return Ok(cancelled("none")),
                res = tokio::time::timeout(AUDIOSYNC_ASR_TOTAL_TIMEOUT, async move {
                    let mut heard = Vec::new();
                    let mut last_err: Option<String> = None;
                    for (idx, chunk) in chunks_for_asr.iter().enumerate() {
                        if cancel_for_asr.is_cancelled() {
                            return Err(AutoSyncError::Cancelled);
                        }
                        let start_sec = chunk.start_time_us as f64 / 1_000_000.0;
                        match backend.transcribe(&chunk.samples, idx, start_sec).await {
                            Ok(words) => heard.extend(words),
                            Err(err) => {
                                last_err = Some(err.to_string());
                                break;
                            }
                        }
                    }
                    Ok::<_, AutoSyncError>((heard, last_err))
                }) => res,
            };

            match asr_outcome {
                Ok(Ok((heard, last_err))) => {
                    if let Some(err) = last_err {
                        asr_note = Some(format!("ASR fallback failed ({err})."));
                    }
                    if !heard.is_empty() {
                        let matcher = WordAnchorMatcher::from_cues(target_cues);
                        if let Some(fit) = matcher.fit(&heard, AUDIOSYNC_MAX_SHIFT_MS / 1_000.0)
                            && fit.is_confident()
                        {
                            let confidence = (fit.score / 6.0).clamp(0.0, 1.0);
                            return Ok(self.finalize_autosync_match(
                                subtitle_text,
                                "audio_asr",
                                fit.scale,
                                fit.shift_sec * 1_000.0,
                                confidence,
                                stored.config.tolerance_ms,
                            ));
                        }
                        if asr_note.is_none() {
                            asr_note = Some("ASR produced no confident word-anchor match.".to_owned());
                        }
                    }
                }
                Ok(Err(AutoSyncError::Cancelled)) => return Ok(cancelled("none")),
                Ok(Err(err)) => {
                    asr_note = Some(format!("ASR failed ({err})."));
                }
                Err(_) => {
                    asr_note = Some("ASR transcription timed out.".to_owned());
                }
            }
        }

        if cancel.is_cancelled() {
            return Ok(cancelled("none"));
        }

        let segments = vad_timeline.segments(None);
        if let Some(est) = SubtitleAudioAligner::estimate(
            &segments,
            &track,
            &CANDIDATE_FPS_SCALES,
            -AUDIOSYNC_MAX_SHIFT_MS,
            AUDIOSYNC_MAX_SHIFT_MS,
            DETECTOR_BIAS_MS,
        ) {
            let mut tracker = AudioSyncTracker::new(ProvisionalPolicy::default());
            if let TrackerOutcome::Locked(_model, matched) = tracker.evaluate_estimate(est, None) {
                return Ok(self.finalize_autosync_match(
                    subtitle_text,
                    "audio_vad",
                    matched.scale,
                    matched.shift_ms,
                    matched.peak.clamp(0.0, 1.0),
                    stored.config.tolerance_ms,
                ));
            }
        }

        let reason = match asr_note {
            Some(note) => format!(
                "{container_reason} {note} No speech anchors matched subtitle timing."
            ),
            None => format!(
                "{container_reason} AudioSync found no confident speech-anchor match."
            ),
        };
        Ok(AutoSyncRunResultDto {
            status: "skipped".to_owned(),
            mode: fallback_mode.to_owned(),
            offset_ms: 0,
            fps_ratio: 1.0,
            confidence: 0.0,
            retimed_text: None,
            reason: Some(reason),
        })
    }

    pub async fn autosync_install_asr(&self) -> Result<AutoSyncSettingsDto, AppError> {
        let pack_name = sherpa_runner_pack_name();
        let spec = match build_pack_spec_from_env(
            &pack_name,
            SHERPA_ONNX_VERSION,
            &sherpa_runner_filename(),
            "NUVIO_SHERPA_ONNX",
        ) {
            Ok(base) => sherpa_runner_pack_spec(
                std::env::consts::OS,
                std::env::consts::ARCH,
                &base.download_url,
                &base.expected_sha256_hex,
                base.expected_ed25519_sig_hex.as_deref(),
                base.verifying_key_hex.as_deref(),
                base.max_bytes,
                false,
            ),
            Err(err) => {
                self.host.emit_event(AppEvent::PackProgress {
                    pack: SHERPA_PACK_PROGRESS_ID.to_owned(),
                    phase: "error".to_owned(),
                    bytes: 0,
                    total_bytes: None,
                    error: Some(err.to_string()),
                });
                return Err(err);
            }
        };

        let mgr = LazyBinaryManager::new(&self.storage.paths().data_dir);
        let host = Arc::clone(&self.host);
        if let Err(err) = mgr
            .ensure_installed(&spec, move |p: PackProgress| {
                host.emit_event(AppEvent::PackProgress {
                    pack: SHERPA_PACK_PROGRESS_ID.to_owned(),
                    phase: p.phase,
                    bytes: p.bytes,
                    total_bytes: p.total_bytes,
                    error: None,
                });
            })
            .await
        {
            self.host.emit_event(AppEvent::PackProgress {
                pack: SHERPA_PACK_PROGRESS_ID.to_owned(),
                phase: "error".to_owned(),
                bytes: 0,
                total_bytes: None,
                error: Some(err.to_string()),
            });
            return Err(err);
        }

        let model_pubkey = std::env::var("NUVIO_SHERPA_MODEL_PUBKEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let model_sigs_owned: Option<Vec<String>> = std::env::var("NUVIO_SHERPA_MODEL_SIGS")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|v| v.len() == OPTIMIZED_ORT_ASSETS.len());
        let model_sigs_ref = model_sigs_owned
            .as_ref()
            .map(|v| [v[0].as_str(), v[1].as_str(), v[2].as_str(), v[3].as_str()]);

        for model_spec in asr_ort_pack_specs(model_pubkey.as_deref(), model_sigs_ref, false) {
            let host = Arc::clone(&self.host);
            if let Err(err) = mgr
                .ensure_installed(&model_spec, move |p: PackProgress| {
                    host.emit_event(AppEvent::PackProgress {
                        pack: SHERPA_PACK_PROGRESS_ID.to_owned(),
                        phase: p.phase,
                        bytes: p.bytes,
                        total_bytes: p.total_bytes,
                        error: None,
                    });
                })
                .await
            {
                self.host.emit_event(AppEvent::PackProgress {
                    pack: SHERPA_PACK_PROGRESS_ID.to_owned(),
                    phase: "error".to_owned(),
                    bytes: 0,
                    total_bytes: None,
                    error: Some(err.to_string()),
                });
                return Err(err);
            }
        }

        self.autosync_get_settings()
    }

    pub fn autosync_remove_asr(&self) -> Result<AutoSyncSettingsDto, AppError> {
        let mgr = LazyBinaryManager::new(&self.storage.paths().data_dir);
        mgr.remove_pack(&sherpa_runner_pack_name())?;
        mgr.remove_pack(&format!("sherpa-model-{}", nuvio_autosync::ASR_ORT_VERSION))?;
        self.host.emit_event(AppEvent::PackProgress {
            pack: SHERPA_PACK_PROGRESS_ID.to_owned(),
            phase: "removed".to_owned(),
            bytes: 0,
            total_bytes: None,
            error: None,
        });
        self.autosync_get_settings()
    }

    // ---- 7B: Watch Party ----

    pub fn party_is_active(&self) -> bool {
        self.party_active.load(Ordering::Acquire)
    }

    pub fn party_get_state(&self) -> WatchPartyStateDto {
        let mut dto = self
            .party_cache_state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| WatchPartyStateDto::inactive());
        dto.can_use_external_player = !dto.active;
        dto
    }

    fn current_party_identity(&self) -> PartyIdentity {
        let profile_index = self.active_profile_index();
        let profile = list_profiles_sync(&self.storage)
            .ok()
            .and_then(|list| list.into_iter().find(|p| p.profile_index == profile_index));
        let device_id = self
            .party_device_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "nuvio-desktop".to_owned());
        PartyIdentity {
            device_id,
            display_name: profile
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "Nuvio".to_owned()),
            avatar_url: profile.as_ref().and_then(|p| p.avatar_url.clone()),
            avatar_color: profile.as_ref().map(|p| p.avatar_color_hex.clone()),
            profile_index: Some(profile_index as i32),
        }
    }

    fn publish_party_state(&self, dto: WatchPartyStateDto) -> WatchPartyStateDto {
        self.party_active.store(dto.active, Ordering::Release);
        if let Ok(mut guard) = self.party_cache_state.lock() {
            *guard = dto.clone();
        }
        self.host
            .emit_event(AppEvent::PartyState { state: Box::new(dto.clone()) });
        dto
    }

    fn cancel_party_supervisor(&self) {
        self.party_supervisor_gen.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut slot) = self.party_runtime_cancel.lock() {
            if let Some(tok) = slot.take() {
                tok.cancel();
            }
        }
        self.party_drift_ms.store(0, Ordering::Release);
        if let Ok(mut ps) = self.party_player_state.lock() {
            ps.last_local_status = PartyMemberStatus::Browsing;
            ps.last_remote_seek_at = None;
            ps.last_telemetry_eval_at = None;
            ps.last_coord_tick_at = None;
            ps.last_state_emit_at = None;
            ps.last_drift_bucket = 0;
            ps.snapshot_refresh_inflight = false;
        }
    }

    async fn reset_party_nudge_if_active(&self) {
        if let Some(SyncCommand::SetRate { rate, .. }) =
            self.party_service.reset_nudge_if_active().await
        {
            self.host.emit_event(AppEvent::PartySyncCommand {
                command: PartySyncCommandDto::SetRate { rate },
            });
        }
    }

    fn build_current_local_presence(&self, active: &ActiveParty) -> PartyPresence {
        let (status, media_key) = self
            .party_player_state
            .lock()
            .map(|ps| (ps.last_local_status, ps.media_key.clone()))
            .unwrap_or((PartyMemberStatus::Browsing, None));
        PartyPresence {
            member_id: active.member_id.clone(),
            status,
            media_key: media_key.or_else(|| Some(active.media_key())),
            behind_ms: None,
        }
    }

    fn spawn_party_supervisor(&self) {
        let my_gen = self.party_supervisor_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let cancel = CancellationToken::new();
        if let Ok(mut slot) = self.party_runtime_cancel.lock() {
            if let Some(prev) = slot.replace(cancel.clone()) {
                prev.cancel();
            }
        }
        let device_id = self
            .party_device_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "nuvio-desktop".to_owned());
        let ctx = PartySupervisorCtx {
            host: Arc::clone(&self.host),
            supabase: Arc::clone(&self.supabase),
            auth_repo: Arc::clone(&self.auth_repo),
            party_service: Arc::clone(&self.party_service),
            party_active: Arc::clone(&self.party_active),
            party_device_id: device_id,
            party_cache_state: Arc::clone(&self.party_cache_state),
            party_supervisor_gen: Arc::clone(&self.party_supervisor_gen),
            party_drift_ms: Arc::clone(&self.party_drift_ms),
            party_player_state: Arc::clone(&self.party_player_state),
            my_gen,
        };

        let cancel_run = cancel.clone();
        tokio::spawn(async move {
            run_party_supervisor_loop(ctx, cancel_run).await;
        });
    }

    async fn sync_party_dto_from_service(&self) -> WatchPartyStateDto {
        let Some(active) = self.party_service.active_party().await else {
            return self.publish_party_state(WatchPartyStateDto::inactive());
        };
        let playback = self.party_service.current_playback().await;
        let shared = self.party_service.shared_stream().await;
        let offset_ms = self.party_service.clock_offset_ms().await;
        let drift_ms = self.party_drift_ms.load(Ordering::Acquire);
        let existing_messages = self
            .party_cache_state
            .lock()
            .ok()
            .filter(|g| g.active && g.party_id.as_deref() == Some(active.id.as_str()))
            .map(|g| g.messages.clone())
            .unwrap_or_default();
        let dto = active_party_to_dto(
            &active,
            playback.as_ref(),
            shared.as_ref(),
            existing_messages,
            offset_ms,
            drift_ms,
        );
        self.publish_party_state(dto)
    }

    pub async fn party_create(
        &self,
        max_members: Option<i32>,
        media: Option<PartyCreateMediaInput>,
    ) -> Result<WatchPartyStateDto, AppError> {
        if !self.supabase.server_config().await.capabilities.watch_party {
            return Err(map_party_error(PartyError::Unavailable));
        }
        if !self.auth_repo.state().is_registered_authenticated() {
            return Err(map_party_error(PartyError::SignInRequired));
        }
        let identity = self.current_party_identity();
        let requested_cap = max_members.map(|m| m.clamp(PARTY_MIN_MEMBERS, PARTY_MAX_MEMBERS));
        let party_media = build_party_media_from_input(media);
        self.party_service
            .create_with_max_members(&identity, &party_media, None, requested_cap)
            .await
            .map_err(map_party_error)?;
        self.cancel_party_supervisor();
        self.reset_party_nudge_if_active().await;
        let dto = self.sync_party_dto_from_service().await;
        self.spawn_party_supervisor();
        Ok(dto)
    }

    pub async fn party_check_enabled(&self) -> bool {
        if !self.supabase.server_config().await.capabilities.watch_party {
            return false;
        }
        self.party_service.rpc_enabled().await.unwrap_or(true)
    }

    pub async fn party_join(&self, code: &str) -> Result<WatchPartyStateDto, AppError> {
        if !self.supabase.server_config().await.capabilities.watch_party {
            return Err(map_party_error(PartyError::Unavailable));
        }
        if !self.auth_repo.state().is_registered_authenticated() {
            return Err(map_party_error(PartyError::SignInRequired));
        }
        if !is_valid_party_code(code) {
            return Err(map_party_error(PartyError::InvalidCode));
        }
        let normalized = normalize_party_code(code);
        let identity = self.current_party_identity();
        self.party_service
            .join(&normalized, &identity)
            .await
            .map_err(map_party_error)?;
        self.cancel_party_supervisor();
        self.reset_party_nudge_if_active().await;
        let dto = self.sync_party_dto_from_service().await;
        self.spawn_party_supervisor();
        Ok(dto)
    }

    pub async fn party_leave(&self) -> Result<WatchPartyStateDto, AppError> {
        self.cancel_party_supervisor();
        self.reset_party_nudge_if_active().await;
        self.party_service.leave().await.map_err(map_party_error)?;
        Ok(self.publish_party_state(WatchPartyStateDto::inactive()))
    }

    pub async fn party_end(&self) -> Result<WatchPartyStateDto, AppError> {
        let Some(active) = self.party_service.active_party().await else {
            return Ok(self.publish_party_state(WatchPartyStateDto::inactive()));
        };
        if !active.is_host() {
            return Err(AppError::Auth(
                "Only the Watch Party host can end the watch party.".to_owned(),
            ));
        }
        match self.party_service.end().await {
            Ok(()) => {
                self.cancel_party_supervisor();
                self.reset_party_nudge_if_active().await;
                Ok(self.publish_party_state(WatchPartyStateDto::inactive()))
            }
            Err(PartyError::Ended | PartyError::NotFound | PartyError::Removed) => {
                self.cancel_party_supervisor();
                self.reset_party_nudge_if_active().await;
                let _ = self.party_service.leave().await;
                Ok(self.publish_party_state(WatchPartyStateDto::inactive()))
            }
            Err(err) => Err(map_party_error(err)),
        }
    }

    pub async fn party_set_host_only(&self, enabled: bool) -> Result<WatchPartyStateDto, AppError> {
        self.party_service
            .set_host_only(enabled)
            .await
            .map_err(map_party_error)?;
        Ok(self.sync_party_dto_from_service().await)
    }

    pub async fn party_set_sharing(&self, enabled: bool) -> Result<WatchPartyStateDto, AppError> {
        self.party_service.set_sharing(enabled).await?;
        if enabled {
            self.try_auto_share_current_stream().await;
        }
        Ok(self.sync_party_dto_from_service().await)
    }

    pub async fn party_update_media(
        &self,
        media: PartyCreateMediaInput,
    ) -> Result<WatchPartyStateDto, AppError> {
        let active = self
            .party_service
            .active_party()
            .await
            .ok_or_else(|| map_party_error(PartyError::NotFound))?;
        if !active.is_host() {
            return Err(AppError::Auth(
                "Only the Watch Party host can switch the party title.".to_owned(),
            ));
        }
        let party_media = build_party_media_from_input(Some(media));
        self.reset_party_nudge_if_active().await;
        self.party_service
            .update_media(&party_media, None)
            .await
            .map_err(map_party_error)?;
        if active.sharing {
            self.try_auto_share_current_stream().await;
        }
        Ok(self.sync_party_dto_from_service().await)
    }

    async fn try_auto_share_current_stream(&self) {
        let Some(active) = self.party_service.active_party().await else {
            return;
        };
        if !active.is_host() || !active.sharing {
            return;
        }
        let candidate = {
            let Ok(ps) = self.party_player_state.lock() else {
                return;
            };
            let Some(ref mk) = ps.media_key else {
                return;
            };
            if mk != &active.media_key() {
                return;
            }
            let Some(ref info) = ps.media_info else {
                return;
            };
            StreamShareCandidate {
                media_key: mk.clone(),
                url: info.url.trim().to_owned(),
                headers: info.headers.clone(),
                response_headers: BTreeMap::new(),
                name: None,
                description: None,
                addon_name: String::new(),
                addon_id: String::new(),
                addon_logo: None,
                filename: info.filename.clone(),
                video_size: info.video_size,
                binge_group: None,
                stream_type: None,
                badges: Vec::new(),
                clear_keys: None,
                is_server_target: info.is_server_target,
            }
        };
        match ShareableTarget::try_from(candidate) {
            Ok(target) => {
                if let Err(err) = self.party_service.share_stream(target).await {
                    tracing::debug!(%err, "failed to broadcast shared stream");
                }
            }
            Err(err) => {
                let _ = self.party_service.clear_and_broadcast_shared_stream().await;
                self.host.emit_event(AppEvent::PartyNotice {
                    message: format!("Stream not shared: {err}"),
                });
            }
        }
    }

    pub async fn party_on_player_media_opened(&self, player_gen: u64, info: PartyPlayerMediaInfo) {
        let meta_id_opt = info
            .meta_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let media_key = meta_id_opt.map(|id| {
            let mtype = info
                .meta_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(if info.season.is_some() || info.episode.is_some() {
                    "series"
                } else {
                    "movie"
                });
            party_media_key(mtype, id, info.season, info.episode)
        });
        if let Ok(mut ps) = self.party_player_state.lock() {
            if player_gen < ps.player_gen || player_gen <= ps.closed_gen {
                return;
            }
            ps.player_gen = player_gen;
            ps.media_key = media_key.clone();
            ps.media_info = Some(info.clone());
            ps.initial_load_completed = false;
            ps.last_local_status = PartyMemberStatus::Loading;
            ps.last_remote_seek_at = None;
            ps.last_telemetry_eval_at = None;
            ps.last_coord_tick_at = None;
        }
        if !self.party_is_active() {
            return;
        }
        let Some(active) = self.party_service.active_party().await else {
            return;
        };
        if active.is_host() && active.media.meta_id == "home" {
            if let Some(meta_id) = meta_id_opt {
                let pm = build_party_media_from_input(Some(PartyCreateMediaInput {
                    media_type: info.meta_type.clone(),
                    meta_id: Some(meta_id.to_owned()),
                    meta_type: info.meta_type.clone(),
                    video_id: info.video_id.clone(),
                    season: info.season,
                    episode: info.episode,
                    title: info.title.clone(),
                    episode_title: None,
                    filename: info.filename.clone(),
                }));
                let _ = self.party_service.update_media(&pm, None).await;
                let _ = self.sync_party_dto_from_service().await;
            }
        }
        if active.is_host() && active.sharing {
            self.try_auto_share_current_stream().await;
            let _ = self.sync_party_dto_from_service().await;
        }
        let presence = self.build_current_local_presence(&active);
        let _ = self.party_service.broadcast_status(&presence).await;
    }

    pub async fn party_on_player_closed(&self, player_gen: u64) {
        if let Ok(mut ps) = self.party_player_state.lock() {
            if player_gen < ps.player_gen || player_gen <= ps.closed_gen {
                return;
            }
            ps.player_gen = ps.player_gen.max(player_gen);
            ps.closed_gen = player_gen;
            ps.media_key = None;
            ps.media_info = None;
            ps.initial_load_completed = false;
            ps.last_local_status = PartyMemberStatus::Browsing;
            ps.last_remote_seek_at = None;
            ps.last_telemetry_eval_at = None;
            ps.last_coord_tick_at = None;
        }
        if !self.party_is_active() {
            return;
        }
        self.reset_party_nudge_if_active().await;
        if let Some(active) = self.party_service.active_party().await {
            let presence = self.build_current_local_presence(&active);
            let _ = self.party_service.broadcast_status(&presence).await;
            let _ = self.sync_party_dto_from_service().await;
        }
    }

    pub async fn party_on_local_playback_action(
        &self,
        paused: bool,
        position_ms: i64,
        rate: Option<f32>,
    ) {
        if !self.party_is_active() {
            return;
        }
        let Some(active) = self.party_service.active_party().await else {
            return;
        };
        let local_key = self
            .party_player_state
            .lock()
            .ok()
            .and_then(|ps| ps.media_key.clone());
        if local_key.as_deref() != Some(active.media_key().as_str()) {
            return;
        }
        let effective_rate = match rate {
            Some(r) => r,
            None => self
                .party_service
                .current_playback()
                .await
                .map(|pb| pb.rate)
                .unwrap_or(1.0),
        };
        if let Ok(Some(_)) = self
            .party_service
            .publish_playback(
                paused,
                position_ms.max(0),
                effective_rate,
                false,
                ActionOrigin::Local,
            )
            .await
        {
            let _ = self.sync_party_dto_from_service().await;
        }
    }

    pub async fn party_on_player_telemetry(&self, player_gen: u64, snap: TelemetrySnapshot) {
        if !self.party_is_active() {
            return;
        }
        let now = Instant::now();
        let (local_key, initial_loaded, prev_status, in_remote_seek_settle, should_coord_tick) = {
            let Ok(mut ps) = self.party_player_state.lock() else {
                return;
            };
            if player_gen != ps.player_gen || player_gen <= ps.closed_gen {
                return;
            }
            if ps.last_telemetry_eval_at.is_some_and(|t| {
                now.saturating_duration_since(t) < Duration::from_millis(SYNC_LOOP_INTERVAL_MS)
            }) {
                return;
            }
            ps.last_telemetry_eval_at = Some(now);
            if snap.duration > 0.0 && !snap.buffering {
                ps.initial_load_completed = true;
            }
            let in_settle = ps
                .last_remote_seek_at
                .is_some_and(|t| now.saturating_duration_since(t) < PARTY_REMOTE_SEEK_SETTLE);
            let do_coord = ps.last_coord_tick_at.is_none_or(|t| {
                now.saturating_duration_since(t) >= Duration::from_millis(COORDINATOR_TICK_MS)
            });
            if do_coord {
                ps.last_coord_tick_at = Some(now);
            }
            (
                ps.media_key.clone(),
                ps.initial_load_completed,
                ps.last_local_status,
                in_settle,
                do_coord,
            )
        };

        let Some(active) = self.party_service.active_party().await else {
            return;
        };
        if local_key.as_deref() != Some(active.media_key().as_str()) {
            return;
        }
        if !self.party_service.clock_is_synced().await {
            return;
        }

        // Report local loading/buffering status, ignoring remote-seek cache refills to avoid ping-pong.
        let is_loading_for_buf = snap.buffering && !in_remote_seek_settle;
        let next_status = self
            .party_service
            .local_status_for_loading(initial_loaded, is_loading_for_buf, snap.eof_reached, now)
            .await;
        if next_status != prev_status {
            if let Ok(mut ps) = self.party_player_state.lock() {
                ps.last_local_status = next_status;
            }
            let presence = PartyPresence {
                member_id: active.member_id.clone(),
                status: next_status,
                media_key: Some(active.media_key()),
                behind_ms: None,
            };
            let _ = self.party_service.broadcast_status(&presence).await;
        }

        // Wait until mpv reports duration > 0 so initial seek isn't dropped before file-loaded.
        if snap.duration <= 0.0 || snap.eof_reached {
            return;
        }

        let local_pos_ms = (snap.time_pos.max(0.0) * 1000.0).round() as i64;
        let duration_ms = (snap.duration.max(0.0) * 1000.0).round() as i64;
        let server_now_ms = self.party_service.clock_now_ms().await;
        let current_pb = self.party_service.current_playback().await;
        if current_pb.is_none() && active.is_host() && !snap.buffering {
            if let Ok(Some(_)) = self
                .party_service
                .publish_playback(
                    snap.paused,
                    local_pos_ms,
                    snap.speed as f32,
                    false,
                    ActionOrigin::Local,
                )
                .await
            {
                let _ = self.sync_party_dto_from_service().await;
            }
            return;
        }
        let drift_ms = current_pb
            .as_ref()
            .map(|pb| local_pos_ms.saturating_sub(expected_position_ms(pb, server_now_ms, duration_ms)))
            .unwrap_or(0);
        self.party_drift_ms.store(drift_ms, Ordering::Release);

        let desired_playing = current_pb.as_ref().is_some_and(|pb| !pb.paused);
        let cmds = self
            .party_service
            .drift_evaluate(DriftEvalInput {
                now,
                server_now_ms,
                local_position_ms: local_pos_ms,
                duration_ms,
                local_paused: snap.paused,
                desired_playing,
                local_rate: snap.speed as f32,
                is_loading: snap.buffering || in_remote_seek_settle,
                is_scrubbing: false,
                is_ended: snap.eof_reached,
                can_control: active.can_control(),
            })
            .await;

        for cmd in cmds {
            match cmd {
                SyncCommand::Seek { target_ms, .. } => {
                    if let Ok(mut ps) = self.party_player_state.lock() {
                        ps.last_remote_seek_at = Some(now);
                    }
                    self.host.emit_event(AppEvent::PartySyncCommand {
                        command: PartySyncCommandDto::Seek {
                            position_ms: target_ms,
                        },
                    });
                }
                SyncCommand::SetPaused { paused, .. } => {
                    self.host.emit_event(AppEvent::PartySyncCommand {
                        command: PartySyncCommandDto::SetPaused { paused },
                    });
                }
                SyncCommand::SetRate { rate, .. } => {
                    self.host.emit_event(AppEvent::PartySyncCommand {
                        command: PartySyncCommandDto::SetRate { rate },
                    });
                }
                SyncCommand::PublishState {
                    paused,
                    position_ms,
                    rate,
                } => {
                    let _ = self
                        .party_service
                        .publish_playback(paused, position_ms, rate, false, ActionOrigin::Local)
                        .await;
                }
                SyncCommand::EnterBehind => {
                    if let Ok(mut ps) = self.party_player_state.lock() {
                        ps.last_local_status = PartyMemberStatus::Behind;
                    }
                    let presence = PartyPresence {
                        member_id: active.member_id.clone(),
                        status: PartyMemberStatus::Behind,
                        media_key: Some(active.media_key()),
                        behind_ms: Some(drift_ms.unsigned_abs() as i64),
                    };
                    let _ = self.party_service.broadcast_status(&presence).await;
                }
            }
        }

        if should_coord_tick {
            let waiting = current_pb.as_ref().is_some_and(|pb| pb.waiting);
            match self
                .party_service
                .buffering_tick(snap.paused, waiting, now)
                .await
            {
                BufferingAction::PauseForBuffering { .. } => {
                    let _ = self
                        .party_service
                        .publish_playback(
                            true,
                            local_pos_ms,
                            snap.speed as f32,
                            true,
                            ActionOrigin::Local,
                        )
                        .await;
                }
                BufferingAction::Resume { .. } => {
                    let _ = self
                        .party_service
                        .publish_playback(
                            false,
                            local_pos_ms,
                            snap.speed as f32,
                            false,
                            ActionOrigin::Local,
                        )
                        .await;
                }
                BufferingAction::None => {}
            }
        }

        let bucket = drift_bucket(drift_ms);
        let should_emit = self
            .party_player_state
            .lock()
            .ok()
            .is_some_and(|mut ps| {
                let changed = ps.last_drift_bucket != bucket;
                let periodic = bucket > 0
                    && ps.last_state_emit_at.is_none_or(|t| {
                        now.saturating_duration_since(t) >= PARTY_DRIFT_EMIT_INTERVAL
                    });
                if changed || periodic {
                    ps.last_drift_bucket = bucket;
                    ps.last_state_emit_at = Some(now);
                    true
                } else {
                    false
                }
            });
        if should_emit {
            let _ = self.sync_party_dto_from_service().await;
        }
    }

    // tovmek-ignore: error-handling-weakened — kick RPC/guards delegated to `party_service.remove_member`.
    pub async fn party_kick_member(&self, user_id: &str) -> Result<WatchPartyStateDto, AppError> {
        let target = user_id.trim();
        if target.is_empty() {
            return Err(AppError::InvalidArgument("user_id is required".to_owned()));
        }
        let active = self
            .party_service
            .active_party()
            .await
            .ok_or_else(|| map_party_error(PartyError::NotFound))?;
        if !active.is_host() {
            return Err(AppError::Auth("Only the Watch Party host can kick members.".to_owned()));
        }
        let updated = self
            .party_service
            .remove_member(target)
            .await
            .map_err(map_party_error)?;
        if updated.is_none() {
            self.cancel_party_supervisor();
            return Ok(self.publish_party_state(WatchPartyStateDto::inactive()));
        }
        Ok(self.sync_party_dto_from_service().await)
    }

    pub async fn party_transfer_host(&self, user_id: &str) -> Result<WatchPartyStateDto, AppError> {
        let target = user_id.trim();
        if target.is_empty() {
            return Err(AppError::InvalidArgument("user_id is required".to_owned()));
        }
        let active = self
            .party_service
            .active_party()
            .await
            .ok_or_else(|| map_party_error(PartyError::NotFound))?;
        if !active.is_host() {
            return Err(AppError::Auth("Only the Watch Party host can transfer host.".to_owned()));
        }
        if !active.members.iter().any(|m| m.id == target) {
            return Err(AppError::NotFound(format!("party member '{target}' not found")));
        }
        Err(AppError::Platform(
            "Host transfer is not supported by the current Watch Party server protocol.".to_owned(),
        ))
    }

    pub async fn party_send_chat(&self, text: &str) -> Result<PartyChatMessageDto, AppError> {
        let trimmed = text.trim();
        let char_count = trimmed.chars().count();
        if char_count == 0 || char_count > 500 {
            return Err(AppError::InvalidArgument(
                "Chat message must be between 1 and 500 characters.".to_owned(),
            ));
        }
        let body = sanitize_chat_body(trimmed)
            .ok_or_else(|| AppError::InvalidArgument("Chat message cannot be empty.".to_owned()))?;
        let session_gen = self.party_service.session_gen().await;
        let active = self
            .party_service
            .active_party()
            .await
            .ok_or_else(|| map_party_error(PartyError::NotFound))?;
        let device_id = self
            .party_device_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let client_id = generate_client_id();
        let res = self
            .party_service
            .rpc_send_message(&active.id, &device_id, &body, &client_id)
            .await
            .map_err(map_supabase_err)?;
        if let Some(err) = res.error {
            return Err(AppError::Platform(err));
        }
        let payload = res
            .message
            .ok_or_else(|| AppError::Platform("Server returned empty chat message.".to_owned()))?;
        let msg_dto = chat_payload_to_dto(payload, Some(&active.member_id));

        let still_same = self.party_service.session_gen().await == session_gen
            && self
                .party_service
                .active_party()
                .await
                .is_some_and(|p| p.id == active.id);
        if !still_same {
            return Ok(msg_dto);
        }
        if let Ok(mut guard) = self.party_cache_state.lock() {
            if !guard.active || guard.party_id.as_deref() != Some(active.id.as_str()) {
                return Ok(msg_dto);
            }
            upsert_party_chat_message(&mut guard.messages, msg_dto.clone());
        }
        self.host.emit_event(AppEvent::PartyChat {
            message: msg_dto.clone(),
        });
        Ok(msg_dto)
    }

    pub async fn party_fetch_chat(&self) -> Result<Vec<PartyChatMessageDto>, AppError> {
        let session_gen = self.party_service.session_gen().await;
        let Some(active) = self.party_service.active_party().await else {
            return Ok(Vec::new());
        };
        let device_id = self
            .party_device_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let history = self
            .party_service
            .rpc_list_messages(&active.id, &device_id, None)
            .await
            .map_err(map_supabase_err)?;
        if let Some(err) = history.error {
            return Err(AppError::Platform(err));
        }
        let mut msgs: Vec<PartyChatMessageDto> = history
            .messages
            .into_iter()
            .map(|p| chat_payload_to_dto(p, Some(&active.member_id)))
            .collect();
        if msgs.len() > CHAT_MAX_HISTORY {
            let drop_n = msgs.len() - CHAT_MAX_HISTORY;
            msgs.drain(0..drop_n);
        }
        let still_same = self.party_service.session_gen().await == session_gen
            && self
                .party_service
                .active_party()
                .await
                .is_some_and(|p| p.id == active.id);
        if !still_same {
            return Ok(Vec::new());
        }
        if let Ok(mut guard) = self.party_cache_state.lock() {
            if !guard.active || guard.party_id.as_deref() != Some(active.id.as_str()) {
                return Ok(Vec::new());
            }
            for msg in msgs.iter().cloned() {
                upsert_party_chat_message(&mut guard.messages, msg);
            }
        }
        Ok(msgs)
    }

    /// `P0-11` Watch Party stream-sharing leak guard delegating directly to `ShareableTarget::try_from`.
    pub fn party_validate_share_target(
        &self,
        url: &str,
        is_server_target: bool,
        headers: Option<BTreeMap<String, String>>,
    ) -> ShareTargetValidationDto {
        let candidate = StreamShareCandidate {
            media_key: "validate".to_owned(),
            url: url.trim().to_owned(),
            headers: headers.unwrap_or_default(),
            response_headers: BTreeMap::new(),
            name: None,
            description: None,
            addon_name: String::new(),
            addon_id: String::new(),
            addon_logo: None,
            filename: None,
            video_size: None,
            binge_group: None,
            stream_type: None,
            badges: Vec::new(),
            clear_keys: None,
            is_server_target,
        };
        match ShareableTarget::try_from(candidate) {
            Ok(_) => ShareTargetValidationDto {
                shareable: true,
                reason: None,
            },
            Err(err) => ShareTargetValidationDto {
                shareable: false,
                reason: Some(err.to_string()),
            },
        }
    }

    pub(crate) fn clear_phase78_caches_on_profile_switch(&self) {
        self.autosync_cancel();
        if let Ok(mut g) = self.pending_trakt_auth.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.pending_simkl_auth.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.tracker_last_synced.lock() {
            g.clear();
        }
    }

    pub(crate) fn clear_phase78_caches_on_wipe(&self) {
        self.clear_phase78_caches_on_profile_switch();
        self.cancel_party_supervisor();
        self.party_active.store(false, Ordering::Release);
        if let Ok(mut guard) = self.party_cache_state.lock() {
            *guard = WatchPartyStateDto::inactive();
        }
        self.log_ring.clear();
    }

    pub(crate) async fn shutdown_phase78(&self) {
        self.autosync_cancel();
        self.cancel_party_supervisor();
        self.reset_party_nudge_if_active().await;
        let _ = self.party_service.leave().await;
        self.party_active.store(false, Ordering::Release);
        if let Ok(mut guard) = self.party_cache_state.lock() {
            *guard = WatchPartyStateDto::inactive();
        }
        // Release keep-awake, stop OS media controls, and shut down coalescing Discord RPC worker.
        if let Ok(mut g) = self.keep_awake_guard.lock() {
            let _ = g.take();
        }
        self.media_controls.shutdown();
        if self.discord_worker.is_running() {
            let worker = Arc::clone(&self.discord_worker);
            let _ = tokio::task::spawn_blocking(move || {
                worker.shutdown();
            })
            .await;
        } else {
            self.discord_worker.shutdown();
        }
    }
}

fn party_reconnect_delay(attempt: u32) -> Duration {
    let base_ms = (2_000u64 << attempt.min(4)).min(30_000);
    let jitter_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_millis() as u64)
        .unwrap_or(0)
        % 1_000;
    Duration::from_millis(base_ms + jitter_ms)
}

async fn emit_supervisor_state(ctx: &PartySupervisorCtx) {
    if ctx.party_supervisor_gen.load(Ordering::Acquire) != ctx.my_gen {
        return;
    }
    let Some(active) = ctx.party_service.active_party().await else {
        if let Some(SyncCommand::SetRate { rate, .. }) =
            ctx.party_service.reset_nudge_if_active().await
        {
            ctx.host.emit_event(AppEvent::PartySyncCommand {
                command: PartySyncCommandDto::SetRate { rate },
            });
        }
        if ctx.party_supervisor_gen.load(Ordering::Acquire) != ctx.my_gen {
            return;
        }
        ctx.party_active.store(false, Ordering::Release);
        ctx.party_drift_ms.store(0, Ordering::Release);
        if let Ok(mut ps) = ctx.party_player_state.lock() {
            ps.last_local_status = PartyMemberStatus::Browsing;
            ps.last_remote_seek_at = None;
            ps.last_telemetry_eval_at = None;
            ps.last_coord_tick_at = None;
            ps.last_state_emit_at = None;
            ps.last_drift_bucket = 0;
            ps.snapshot_refresh_inflight = false;
        }
        let inactive = WatchPartyStateDto::inactive();
        if let Ok(mut g) = ctx.party_cache_state.lock() {
            *g = inactive.clone();
        }
        ctx.host.emit_event(AppEvent::PartyState {
            state: Box::new(inactive),
        });
        return;
    };
    let playback = ctx.party_service.current_playback().await;
    let shared = ctx.party_service.shared_stream().await;
    let offset_ms = ctx.party_service.clock_offset_ms().await;
    let drift_ms = ctx.party_drift_ms.load(Ordering::Acquire);
    if ctx.party_supervisor_gen.load(Ordering::Acquire) != ctx.my_gen {
        return;
    }
    let messages = ctx
        .party_cache_state
        .lock()
        .ok()
        .filter(|g| g.active && g.party_id.as_deref() == Some(active.id.as_str()))
        .map(|g| g.messages.clone())
        .unwrap_or_default();
    let dto = active_party_to_dto(
        &active,
        playback.as_ref(),
        shared.as_ref(),
        messages,
        offset_ms,
        drift_ms,
    );
    if ctx.party_supervisor_gen.load(Ordering::Acquire) != ctx.my_gen {
        return;
    }
    if let Ok(mut g) = ctx.party_cache_state.lock() {
        *g = dto.clone();
    }
    ctx.host
        .emit_event(AppEvent::PartyState { state: Box::new(dto) });
}

fn spawn_debounced_snapshot_refresh(ctx: PartySupervisorCtx, cancel: CancellationToken) {
    let should_run = ctx.party_player_state.lock().ok().is_some_and(|mut ps| {
        let now = Instant::now();
        if ps.snapshot_refresh_inflight {
            return false;
        }
        if ps
            .last_snapshot_refresh_at
            .is_some_and(|t| now.saturating_duration_since(t) < PARTY_SNAPSHOT_DEBOUNCE)
        {
            return false;
        }
        ps.snapshot_refresh_inflight = true;
        ps.last_snapshot_refresh_at = Some(now);
        true
    });
    if !should_run {
        return;
    }
    tokio::spawn(async move {
        if !cancel.is_cancelled() && ctx.party_supervisor_gen.load(Ordering::Acquire) == ctx.my_gen
        {
            let _ = ctx.party_service.refresh_snapshot().await;
            emit_supervisor_state(&ctx).await;
        }
        if ctx.party_supervisor_gen.load(Ordering::Acquire) == ctx.my_gen {
            if let Ok(mut ps) = ctx.party_player_state.lock() {
                ps.snapshot_refresh_inflight = false;
            }
        }
    });
}

async fn run_party_supervisor_loop(ctx: PartySupervisorCtx, cancel: CancellationToken) {
    // 1. Hydrate chat history once (non-fatal on transient failure).
    if let Some(active) = ctx.party_service.active_party().await {
        if let Ok(history) = ctx
            .party_service
            .rpc_list_messages(&active.id, &ctx.party_device_id, None)
            .await
        {
            if !cancel.is_cancelled()
                && ctx.party_supervisor_gen.load(Ordering::Acquire) == ctx.my_gen
            {
                let mut msgs: Vec<PartyChatMessageDto> = history
                    .messages
                    .into_iter()
                    .map(|p| chat_payload_to_dto(p, Some(&active.member_id)))
                    .collect();
                if msgs.len() > CHAT_MAX_HISTORY {
                    msgs.drain(0..(msgs.len() - CHAT_MAX_HISTORY));
                }
                if let Ok(mut g) = ctx.party_cache_state.lock() {
                    if g.active && g.party_id.as_deref() == Some(active.id.as_str()) {
                        for m in msgs {
                            upsert_party_chat_message(&mut g.messages, m);
                        }
                    }
                }
                emit_supervisor_state(&ctx).await;
            }
        }
    }

    // 2. Run 4-sample min-RTT clock sync in parallel so WS join is not delayed.
    {
        let clock_ctx = ctx.clone();
        let clock_cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = clock_cancel.cancelled() => return,
                _ = clock_ctx.party_service.sync_clock_default() => {}
            }
            emit_supervisor_state(&clock_ctx).await;
        });
    }

    // 3. Start 2-minute room heartbeat RPC loop.
    let hb_ended = ctx.party_service.start_heartbeat_loop().await;

    // 4. Realtime WS connect + heartbeat + JWT refresh + reconnect loop.
    let mut terminal = false;
    let mut jwt_refreshed_on_join_error = false;
    let mut reconnect_attempt: u32 = 0;
    'outer: loop {
        if cancel.is_cancelled() || ctx.party_supervisor_gen.load(Ordering::Acquire) != ctx.my_gen {
            break;
        }
        if hb_ended.is_cancelled() {
            if let Some(SyncCommand::SetRate { rate, .. }) =
                ctx.party_service.reset_nudge_if_active().await
            {
                ctx.host.emit_event(AppEvent::PartySyncCommand {
                    command: PartySyncCommandDto::SetRate { rate },
                });
            }
            emit_supervisor_state(&ctx).await;
            terminal = true;
            break;
        }
        let Some(active) = ctx.party_service.active_party().await else {
            emit_supervisor_state(&ctx).await;
            terminal = true;
            break;
        };

        ctx.party_service.sync_realtime_endpoint().await;
        if let Err(err) = ctx.party_service.realtime().connect().await {
            tracing::warn!(%err, "watch party realtime connect failed");
            ctx.party_service.set_connected(false).await;
            emit_supervisor_state(&ctx).await;
            let delay = party_reconnect_delay(reconnect_attempt);
            reconnect_attempt = reconnect_attempt.saturating_add(1);
            tokio::select! {
                _ = cancel.cancelled() => break 'outer,
                _ = hb_ended.cancelled() => {
                    if let Some(SyncCommand::SetRate { rate, .. }) =
                        ctx.party_service.reset_nudge_if_active().await
                    {
                        ctx.host.emit_event(AppEvent::PartySyncCommand {
                            command: PartySyncCommandDto::SetRate { rate },
                        });
                    }
                    emit_supervisor_state(&ctx).await;
                    terminal = true;
                    break 'outer;
                }
                _ = tokio::time::sleep(delay) => continue 'outer,
            }
        }
        if let Err(err) = ctx
            .party_service
            .join_channel(&active.id, &active.member_id, false)
            .await
        {
            tracing::warn!(%err, "watch party phx_join send failed");
            ctx.party_service.realtime().disconnect().await;
            ctx.party_service.set_connected(false).await;
            emit_supervisor_state(&ctx).await;
            let delay = party_reconnect_delay(reconnect_attempt);
            reconnect_attempt = reconnect_attempt.saturating_add(1);
            tokio::select! {
                _ = cancel.cancelled() => break 'outer,
                _ = hb_ended.cancelled() => {
                    if let Some(SyncCommand::SetRate { rate, .. }) =
                        ctx.party_service.reset_nudge_if_active().await
                    {
                        ctx.host.emit_event(AppEvent::PartySyncCommand {
                            command: PartySyncCommandDto::SetRate { rate },
                        });
                    }
                    emit_supervisor_state(&ctx).await;
                    terminal = true;
                    break 'outer;
                }
                _ = tokio::time::sleep(delay) => continue 'outer,
            }
        }

        let mut last_sent_jwt = ctx.supabase.access_token().await;
        let mut last_jwt_refresh = Instant::now();
        let mut hb_interval = tokio::time::interval(PARTY_HEARTBEAT_INTERVAL);
        hb_interval.tick().await;
        let mut jwt_interval = tokio::time::interval(PARTY_JWT_CHECK_INTERVAL);
        jwt_interval.tick().await;
        let mut pending_hb_ref: Option<String> = None;

        'ws: loop {
            tokio::select! {
                _ = cancel.cancelled() => break 'outer,
                _ = hb_ended.cancelled() => {
                    if let Some(SyncCommand::SetRate { rate, .. }) =
                        ctx.party_service.reset_nudge_if_active().await
                    {
                        ctx.host.emit_event(AppEvent::PartySyncCommand {
                            command: PartySyncCommandDto::SetRate { rate },
                        });
                    }
                    emit_supervisor_state(&ctx).await;
                    terminal = true;
                    break 'outer;
                }
                _ = hb_interval.tick() => {
                    if pending_hb_ref.is_some()
                        && ctx.party_service.realtime().unanswered_heartbeat_ref().await == pending_hb_ref
                    {
                        tracing::warn!("watch party heartbeat unanswered; reconnecting");
                        ctx.party_service.realtime().disconnect().await;
                        ctx.party_service.set_connected(false).await;
                        emit_supervisor_state(&ctx).await;
                        break 'ws;
                    }
                    match ctx.party_service.send_phoenix_heartbeat().await {
                        Ok(ref_id) => pending_hb_ref = Some(ref_id),
                        Err(_) => {
                            ctx.party_service.realtime().disconnect().await;
                            ctx.party_service.set_connected(false).await;
                            emit_supervisor_state(&ctx).await;
                            break 'ws;
                        }
                    }
                }
                _ = jwt_interval.tick() => {
                    let cur_jwt = ctx.supabase.access_token().await;
                    if let Some(tok) = cur_jwt.clone() {
                        if last_jwt_refresh.elapsed() >= PARTY_JWT_REFRESH_AGE {
                            if let Ok(session) = ctx.auth_repo.refresh_session(&tok).await {
                                last_jwt_refresh = Instant::now();
                                last_sent_jwt = Some(session.access_token.clone());
                                let _ = ctx.party_service.push_access_token(&session.access_token).await;
                            }
                        } else if cur_jwt != last_sent_jwt {
                            last_sent_jwt = Some(tok.clone());
                            let _ = ctx.party_service.push_access_token(&tok).await;
                        }
                    }
                }
                recv = ctx.party_service.realtime().recv() => {
                    let Ok(Some(msg)) = recv else {
                        ctx.party_service.set_connected(false).await;
                        emit_supervisor_state(&ctx).await;
                        break 'ws;
                    };
                    if msg.topic == "phoenix" && msg.event == "phx_reply" {
                        if pending_hb_ref.as_deref() == msg.ref_id.as_deref() {
                            pending_hb_ref = None;
                        }
                        continue;
                    }
                    let is_join_reply_error = msg.event == "phx_reply"
                        && msg.payload.get("status").and_then(|v| v.as_str()) != Some("ok");
                    let events = match ctx.party_service.handle_realtime_message(&msg).await {
                        Ok(evs) => evs,
                        Err(err) => {
                            tracing::debug!(%err, "watch party realtime message handling error");
                            continue;
                        }
                    };
                    for ev in events {
                        match ev {
                            PartyEvent::ConnectionChanged { connected: true } => {
                                jwt_refreshed_on_join_error = false;
                                reconnect_attempt = 0;
                                if let Some(cur) = ctx.party_service.active_party().await {
                                    let (status, mk) = ctx
                                        .party_player_state
                                        .lock()
                                        .map(|ps| (ps.last_local_status, ps.media_key.clone()))
                                        .unwrap_or((PartyMemberStatus::Browsing, None));
                                    let presence = PartyPresence {
                                        member_id: cur.member_id.clone(),
                                        status,
                                        media_key: mk,
                                        behind_ms: None,
                                    };
                                    let _ = ctx.party_service.track_presence(&presence).await;
                                    let _ = ctx.party_service.request_state().await;
                                    if cur.is_host() {
                                        let topic =
                                            nuvio_cloud::realtime::watch_party_topic(&cur.id);
                                        if let Some(pb) = ctx.party_service.current_playback().await
                                            && let Ok(val) = serde_json::to_value(&pb)
                                        {
                                            let _ = ctx
                                                .party_service
                                                .broadcast_event(&topic, "state", val)
                                                .await;
                                        }
                                        if cur.sharing
                                            && let Some(stream) =
                                                ctx.party_service.shared_stream().await
                                            && let Ok(val) =
                                                serde_json::to_value(stream.as_party_stream())
                                        {
                                            let _ = ctx
                                                .party_service
                                                .broadcast_event(
                                                    &topic,
                                                    "stream",
                                                    serde_json::json!({
                                                        "member_id": cur.member_id,
                                                        "stream": val,
                                                    }),
                                                )
                                                .await;
                                        }
                                    }
                                }
                                emit_supervisor_state(&ctx).await;
                            }
                            PartyEvent::ConnectionChanged { connected: false } => {
                                ctx.party_service.realtime().disconnect().await;
                                emit_supervisor_state(&ctx).await;
                                if is_join_reply_error && !jwt_refreshed_on_join_error {
                                    if let Some(tok) = ctx.supabase.access_token().await {
                                        jwt_refreshed_on_join_error = true;
                                        let _ = ctx.auth_repo.refresh_session(&tok).await;
                                    }
                                }
                                break 'ws;
                            }
                            PartyEvent::PresenceChanged => {
                                if ctx.party_service.has_unknown_presence_members().await {
                                    spawn_debounced_snapshot_refresh(ctx.clone(), cancel.clone());
                                }
                                emit_supervisor_state(&ctx).await;
                            }
                            PartyEvent::MemberJoined { name } => {
                                spawn_debounced_snapshot_refresh(ctx.clone(), cancel.clone());
                                ctx.host.emit_event(AppEvent::PartyNotice {
                                    message: format!("{name} joined the party"),
                                });
                                emit_supervisor_state(&ctx).await;
                            }
                            PartyEvent::MemberLeft { name } => {
                                ctx.host.emit_event(AppEvent::PartyNotice {
                                    message: format!("{name} left the party"),
                                });
                                emit_supervisor_state(&ctx).await;
                            }
                            PartyEvent::Removed => {
                                if let Some(SyncCommand::SetRate { rate, .. }) =
                                    ctx.party_service.reset_nudge_if_active().await
                                {
                                    ctx.host.emit_event(AppEvent::PartySyncCommand {
                                        command: PartySyncCommandDto::SetRate { rate },
                                    });
                                }
                                ctx.party_active.store(false, Ordering::Release);
                                ctx.host.emit_event(AppEvent::PartyNotice {
                                    message: "You were removed from the watch party".to_owned(),
                                });
                                emit_supervisor_state(&ctx).await;
                                terminal = true;
                                break 'outer;
                            }
                            PartyEvent::Ended => {
                                if let Some(SyncCommand::SetRate { rate, .. }) =
                                    ctx.party_service.reset_nudge_if_active().await
                                {
                                    ctx.host.emit_event(AppEvent::PartySyncCommand {
                                        command: PartySyncCommandDto::SetRate { rate },
                                    });
                                }
                                ctx.party_active.store(false, Ordering::Release);
                                ctx.host.emit_event(AppEvent::PartyNotice {
                                    message: "The watch party has ended".to_owned(),
                                });
                                emit_supervisor_state(&ctx).await;
                                terminal = true;
                                break 'outer;
                            }
                            PartyEvent::ControlChanged { host_only } => {
                                ctx.host.emit_event(AppEvent::PartyNotice {
                                    message: if host_only {
                                        "Only the host can control playback".to_owned()
                                    } else {
                                        "Everyone can control playback".to_owned()
                                    },
                                });
                                emit_supervisor_state(&ctx).await;
                            }
                            PartyEvent::MediaChanged { media } => {
                                if let Some(SyncCommand::SetRate { rate, .. }) =
                                    ctx.party_service.reset_nudge_if_active().await
                                {
                                    ctx.host.emit_event(AppEvent::PartySyncCommand {
                                        command: PartySyncCommandDto::SetRate { rate },
                                    });
                                }
                                ctx.host.emit_event(AppEvent::PartyNotice {
                                    message: format!("Party switched to {}", media.title),
                                });
                                emit_supervisor_state(&ctx).await;
                            }
                            PartyEvent::StreamChanged { .. } => {
                                emit_supervisor_state(&ctx).await;
                            }
                            PartyEvent::ChatReceived { message } => {
                                let Some((active_id, self_id)) = ctx
                                    .party_service
                                    .active_party()
                                    .await
                                    .map(|a| (a.id, a.member_id))
                                else {
                                    continue;
                                };
                                if ctx.party_supervisor_gen.load(Ordering::Acquire) != ctx.my_gen {
                                    break 'outer;
                                }
                                let dto = party_chat_msg_to_dto(message, Some(&self_id));
                                if let Ok(mut g) = ctx.party_cache_state.lock() {
                                    if g.active && g.party_id.as_deref() == Some(active_id.as_str())
                                    {
                                        upsert_party_chat_message(&mut g.messages, dto.clone());
                                    }
                                }
                                ctx.host.emit_event(AppEvent::PartyChat { message: dto });
                            }
                            PartyEvent::PlaybackChanged { notice, .. } => {
                                if let Some(n) = notice {
                                    ctx.host.emit_event(AppEvent::PartyNotice {
                                        message: format_party_notice(&n),
                                    });
                                }
                                emit_supervisor_state(&ctx).await;
                            }
                        }
                    }
                }
            }
        }

        if terminal || cancel.is_cancelled() {
            break 'outer;
        }
        let delay = party_reconnect_delay(reconnect_attempt);
        reconnect_attempt = reconnect_attempt.saturating_add(1);
        tokio::select! {
            _ = cancel.cancelled() => break 'outer,
            _ = hb_ended.cancelled() => {
                if let Some(SyncCommand::SetRate { rate, .. }) =
                    ctx.party_service.reset_nudge_if_active().await
                {
                    ctx.host.emit_event(AppEvent::PartySyncCommand {
                        command: PartySyncCommandDto::SetRate { rate },
                    });
                }
                emit_supervisor_state(&ctx).await;
                terminal = true;
                break 'outer;
            }
            _ = tokio::time::sleep(delay) => {}
        }
    }

    if (cancel.is_cancelled() || terminal)
        && ctx.party_supervisor_gen.load(Ordering::Acquire) == ctx.my_gen
    {
        ctx.party_service.realtime().reset().await;
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use nuvio_core::{AppPaths, MasterKeyProvider};
    use nuvio_mpv::ExternalPlayerKind;

    use super::*;
    use crate::host::{BoxFuture, FileDialogSpec, PlayerTelemetry, TrailerFrame, UiHost, WindowAction};
    use crate::phase5::ExternalPlayerLaunchInput;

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

    #[derive(Default)]
    struct CaptureHost(Mutex<Vec<AppEvent>>);
    impl UiHost for CaptureHost {
        fn emit_event(&self, event: AppEvent) {
            self.0.lock().unwrap().push(event);
        }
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
            let p = std::env::temp_dir().join(format!("nuvio-p7-{tag}-{}-{id}", std::process::id()));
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

    fn setup(tag: &str) -> (TempDir, Arc<CaptureHost>, AppFacade) {
        let dir = TempDir::new(tag);
        let paths = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let storage = AppStorage::open_with_key_provider(paths, Arc::new(MemKey(Mutex::new(None)))).unwrap();
        let host = Arc::new(CaptureHost::default());
        let facade = AppFacade::from_storage(storage, host.clone(), None).unwrap();
        (dir, host, facade)
    }

    #[test]
    fn phase7_dtos_match_frozen_wire_contract() {
        let as_dto = AutoSyncSettingsDto {
            on_start: true,
            aggressive: true,
            tolerance_ms: 300,
            audio_sync_enabled: false,
            audio_sampling_mode: AudioSyncSamplingMode::Low,
            asr_installed: false,
            asr_version: None,
        };
        let as_json = serde_json::to_value(&as_dto).unwrap();
        assert_eq!(as_json["audio_sampling_mode"], "low");
        assert_eq!(as_json["tolerance_ms"], 300);
        for key in ["on_start", "aggressive", "tolerance_ms", "audio_sync_enabled", "audio_sampling_mode", "asr_installed", "asr_version"] {
            assert!(as_json.get(key).is_some(), "missing {key}");
        }
        let round: AutoSyncSettingsDto = serde_json::from_value(as_json).unwrap();
        assert_eq!(round, as_dto);

        let party = WatchPartyStateDto::inactive();
        let p_json = serde_json::to_value(&party).unwrap();
        for key in [
            "active", "party_id", "code", "is_host", "host_only", "sharing_enabled",
            "max_members", "members", "messages", "playback", "clock_offset_ms",
            "drift_ms", "buffering_peers", "can_use_external_player",
        ] {
            assert!(p_json.get(key).is_some(), "missing {key}");
        }
        assert_eq!(p_json["can_use_external_player"], true);
    }

    #[test]
    fn autosync_settings_persist_and_validate() {
        let (_dir, _host, facade) = setup("autosync-settings");
        let defaults = facade.autosync_get_settings().unwrap();
        assert!(defaults.on_start);
        assert!(defaults.aggressive);
        assert_eq!(defaults.tolerance_ms, 300);
        assert!(!defaults.audio_sync_enabled);
        assert_eq!(defaults.audio_sampling_mode, AudioSyncSamplingMode::Low);
        assert!(!defaults.asr_installed);

        let updated = facade
            .autosync_set_settings(AutoSyncSettingsPatch {
                on_start: Some(false),
                aggressive: Some(false),
                tolerance_ms: Some(150),
                audio_sync_enabled: Some(true),
                audio_sampling_mode: Some(AudioSyncSamplingMode::High),
            })
            .unwrap();
        assert!(!updated.on_start);
        assert!(!updated.aggressive);
        assert_eq!(updated.tolerance_ms, 150);
        assert!(updated.audio_sync_enabled);
        assert_eq!(updated.audio_sampling_mode, AudioSyncSamplingMode::High);

        assert!(facade
            .autosync_set_settings(AutoSyncSettingsPatch {
                tolerance_ms: Some(-5),
                ..Default::default()
            })
            .is_err());
    }

    #[test]
    fn party_validate_share_target_blocks_private_server_and_token_urls() {
        let (_dir, _host, facade) = setup("share-guard");
        assert!(!facade.party_validate_share_target("http://127.0.0.1:8096/v.mp4", false, None).shareable);
        assert!(!facade.party_validate_share_target("http://192.168.1.50/v.mp4", false, None).shareable);
        assert!(!facade.party_validate_share_target("https://cdn.example.com/v.mp4?token=secret123", false, None).shareable);
        assert!(!facade.party_validate_share_target("https://cdn.example.com/v.mp4", true, None).shareable);
        assert!(!facade.party_validate_share_target("https://user:pass@cdn.example.com/v.mp4", false, None).shareable);

        let ok = facade.party_validate_share_target("https://cdn.example.com/video.mp4", false, None);
        assert!(ok.shareable);
        assert!(ok.reason.is_none());
    }

    #[test]
    fn external_player_launch_blocked_when_watch_party_active() {
        let (_dir, host, facade) = setup("ext-party");
        let mut active = WatchPartyStateDto::inactive();
        active.active = true;
        active.party_id = Some("party-1".to_owned());
        active.code = Some("NUV234".to_owned());
        active.can_use_external_player = false;
        facade.publish_party_state(active);
        assert!(!facade.party_get_state().can_use_external_player);

        let req = ExternalPlayerLaunchInput {
            kind: ExternalPlayerKind::Vlc,
            source_url: "https://cdn.example.com/movie.mp4".to_owned(),
            title: Some("Movie".to_owned()),
            start_position_ms: None,
            subtitles: Vec::new(),
            headers: BTreeMap::new(),
            custom_executable: None,
            has_clear_key: false,
            content_id: None,
            content_type: None,
            season: None,
            episode: None,
        };
        let err = facade.external_player_build_launch_plan(&req).unwrap_err();
        assert!(err.to_string().to_lowercase().contains("watch party"));
        assert!(host.0.lock().unwrap().iter().any(|e| matches!(e, AppEvent::PartyState { .. })));
    }

    #[test]
    fn autosync_cancel_clear_respects_token_identity() {
        let tok1 = Arc::new(CancellationToken::new());
        let tok2 = Arc::new(CancellationToken::new());
        let slot: Mutex<Option<Arc<CancellationToken>>> = Mutex::new(Some(Arc::clone(&tok1)));

        // Simulate a newer run replacing tok1 before the older run finishes and clears.
        *slot.lock().unwrap() = Some(Arc::clone(&tok2));
        clear_autosync_cancel_if_matches(&slot, &tok1);
        assert!(
            slot.lock()
                .unwrap()
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, &tok2)),
            "stale run must not clear active token belonging to newer run"
        );

        clear_autosync_cancel_if_matches(&slot, &tok2);
        assert!(slot.lock().unwrap().is_none());
    }

    #[test]
    fn party_chat_upsert_deduplicates_by_id_and_client_id() {
        let mut msgs = vec![PartyChatMessageDto {
            id: "temp-1".to_owned(),
            client_id: "cid-1".to_owned(),
            user_id: "u1".to_owned(),
            display_name: "Alice".to_owned(),
            text: "hi".to_owned(),
            created_at_ms: 1,
            pending: true,
            mine: false,
        }];

        // Matching client_id updates pending message in place rather than appending.
        upsert_party_chat_message(
            &mut msgs,
            PartyChatMessageDto {
                id: "srv-1".to_owned(),
                client_id: "cid-1".to_owned(),
                user_id: "u1".to_owned(),
                display_name: "Alice".to_owned(),
                text: "hi".to_owned(),
                created_at_ms: 2,
                pending: false,
                mine: false,
            },
        );
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].id, "srv-1");
        assert!(!msgs[0].pending);

        // Matching id updates in place without duplicating.
        upsert_party_chat_message(
            &mut msgs,
            PartyChatMessageDto {
                id: "srv-1".to_owned(),
                client_id: "cid-other".to_owned(),
                user_id: "u1".to_owned(),
                display_name: "Alice".to_owned(),
                text: "hi edited".to_owned(),
                created_at_ms: 3,
                pending: false,
                mine: false,
            },
        );
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "hi edited");

        // Empty client_id must not falsely collide with another empty client_id.
        upsert_party_chat_message(
            &mut msgs,
            PartyChatMessageDto {
                id: "srv-2".to_owned(),
                client_id: String::new(),
                user_id: "u2".to_owned(),
                display_name: "Bob".to_owned(),
                text: "first".to_owned(),
                created_at_ms: 4,
                pending: false,
                mine: false,
            },
        );
        upsert_party_chat_message(
            &mut msgs,
            PartyChatMessageDto {
                id: "srv-3".to_owned(),
                client_id: String::new(),
                user_id: "u2".to_owned(),
                display_name: "Bob".to_owned(),
                text: "second".to_owned(),
                created_at_ms: 5,
                pending: false,
                mine: false,
            },
        );
        assert_eq!(msgs.len(), 3);
    }

    #[test]
    fn party_create_media_input_deserializes_snake_case_json_and_trims_empty() {
        let input: PartyCreateMediaInput = serde_json::from_str(
            r#"{"media_type":"movie","meta_id":"tt1160419","meta_type":"movie","title":"  Dune: Part Three  ","episode_title":"   ","filename":" Dune.mkv "}"#,
        )
        .unwrap();
        let media = build_party_media_from_input(Some(input));
        assert_eq!(media.media_type, "movie");
        assert_eq!(media.meta_id, "tt1160419");
        assert_eq!(media.meta_type, "movie");
        assert_eq!(media.title, "Dune: Part Three");
        assert_eq!(media.episode_title, None);
        assert_eq!(
            media.source.as_ref().and_then(|s| s.filename.as_deref()),
            Some("Dune.mkv")
        );

        let fallback = build_party_media_from_input(Some(PartyCreateMediaInput {
            meta_id: Some("   ".to_owned()),
            title: Some("  Local Video  ".to_owned()),
            ..Default::default()
        }));
        assert_eq!(fallback.media_type, "browsing");
        assert_eq!(fallback.meta_id, "home");
        assert_eq!(fallback.title, "Local Video");
        assert!(fallback.source.is_none());
    }

    #[tokio::test]
    async fn party_create_requires_registered_auth_and_end_inactive_returns_inactive() {
        let (_dir, _host, facade) = setup("party-auth-guard");
        let err = facade.party_create(None, None).await.unwrap_err();
        match err {
            AppError::Auth(msg) => assert!(msg.to_lowercase().contains("sign in"), "{msg}"),
            other => panic!("expected AppError::Auth, got {other:?}"),
        }

        let ended = facade.party_end().await.unwrap();
        assert!(!ended.active);
    }

    #[test]
    fn active_party_to_dto_reports_honest_online_connected_media_and_mine() {
        let mut active = ActiveParty {
            id: "p1".to_owned(),
            code: "4GUP4J".to_owned(),
            member_id: "self-id".to_owned(),
            host_member_id: Some("peer-id".to_owned()),
            members: vec![
                nuvio_cloud::PartyMember {
                    id: "self-id".to_owned(),
                    display_name: "Me".to_owned(),
                    avatar_url: None,
                    avatar_color: None,
                },
                nuvio_cloud::PartyMember {
                    id: "peer-id".to_owned(),
                    display_name: "Host".to_owned(),
                    avatar_url: Some("https://cdn.example.com/a.png".to_owned()),
                    avatar_color: None,
                },
            ],
            presence: BTreeMap::new(),
            media: PartyMedia {
                media_type: "series".to_owned(),
                meta_id: "tt5626028".to_owned(),
                meta_type: "series".to_owned(),
                video_id: Some("tt5626028:1:1".to_owned()),
                season: Some(1),
                episode: Some(1),
                title: "Boku no Hero Academia".to_owned(),
                episode_title: Some("Izuku Midoriya: Origin".to_owned()),
                description: None,
                poster: None,
                background: None,
                logo: None,
                source: None,
            },
            max_members: 6,
            connected: true,
            host_only: false,
            sharing: false,
        };
        let dto = active_party_to_dto(&active, None, None, Vec::new(), 120, -45);
        assert!(dto.connected);
        assert_eq!(dto.self_member_id.as_deref(), Some("self-id"));
        assert!(dto.members[0].online);
        assert!(!dto.members[1].online, "peer without presence must be offline");
        assert_eq!(dto.media.as_ref().unwrap().title, "Boku no Hero Academia");

        active.presence.insert(
            "peer-id".to_owned(),
            PartyPresence {
                member_id: "peer-id".to_owned(),
                status: PartyMemberStatus::Ready,
                media_key: Some(active.media_key()),
                behind_ms: None,
            },
        );
        let dto2 = active_party_to_dto(&active, None, None, Vec::new(), 120, -45);
        assert!(dto2.members[1].online);

        let own_msg = chat_payload_to_dto(
            PartyChatPayload {
                id: 1,
                member_id: "self-id".to_owned(),
                name: "Me".to_owned(),
                avatar_url: None,
                avatar_color: None,
                body: "yo".to_owned(),
                client_id: Some("c1".to_owned()),
                sent_at: 100,
                mine: false,
            },
            Some("self-id"),
        );
        assert!(own_msg.mine);
    }

    #[test]
    fn party_reconnect_delay_bounds_exponential_backoff_with_jitter() {
        let d0 = party_reconnect_delay(0);
        assert!(d0 >= Duration::from_secs(2) && d0 < Duration::from_secs(3), "{d0:?}");
        let d1 = party_reconnect_delay(1);
        assert!(d1 >= Duration::from_secs(4) && d1 < Duration::from_secs(5), "{d1:?}");
        let d4 = party_reconnect_delay(4);
        assert!(d4 >= Duration::from_secs(30) && d4 < Duration::from_secs(31), "{d4:?}");
        let d20 = party_reconnect_delay(20);
        assert!(d20 >= Duration::from_secs(30) && d20 < Duration::from_secs(31), "{d20:?}");
    }

    #[tokio::test]
    async fn party_player_gen_fencing_blocks_stale_close_and_emit_clears_inactive_cache() {
        let (_dir, host, facade) = setup("party-gen-fence");
        let info = PartyPlayerMediaInfo {
            url: "https://cdn.example.com/movie.mp4".to_owned(),
            headers: BTreeMap::new(),
            is_server_target: false,
            title: Some("Movie".to_owned()),
            meta_id: Some("tt1234567".to_owned()),
            meta_type: Some("movie".to_owned()),
            video_id: None,
            season: None,
            episode: None,
            filename: None,
            video_size: None,
        };
        facade.party_on_player_media_opened(2, info.clone()).await;
        facade.party_on_player_closed(1).await;
        assert_eq!(
            facade.party_player_state.lock().unwrap().media_key.as_deref(),
            Some("movie|tt1234567||")
        );
        facade.party_on_player_closed(2).await;
        assert!(facade.party_player_state.lock().unwrap().media_key.is_none());

        // Same-gen close-before-open race: delayed open(3) must not resurrect closed gen 3.
        facade.party_on_player_closed(3).await;
        facade.party_on_player_media_opened(3, info.clone()).await;
        assert!(
            facade.party_player_state.lock().unwrap().media_key.is_none(),
            "delayed same-gen open after close must be ignored"
        );
        facade.party_on_player_media_opened(4, info).await;
        assert_eq!(
            facade.party_player_state.lock().unwrap().media_key.as_deref(),
            Some("movie|tt1234567||")
        );

        // Seed stale active party + chat in cache; stale supervisor gen must NOT clobber it.
        let mut stale = WatchPartyStateDto::inactive();
        stale.active = true;
        stale.party_id = Some("old-party".to_owned());
        stale.messages.push(PartyChatMessageDto {
            id: "1".to_owned(),
            client_id: "c1".to_owned(),
            user_id: "u1".to_owned(),
            display_name: "Old".to_owned(),
            text: "stale".to_owned(),
            created_at_ms: 1,
            pending: false,
            mine: false,
        });
        facade.publish_party_state(stale);
        facade.party_drift_ms.store(900, Ordering::Release);

        let host_dyn: Arc<dyn UiHost> = host;
        let current_gen = facade.party_supervisor_gen.load(Ordering::Acquire);
        let stale_ctx = PartySupervisorCtx {
            host: Arc::clone(&host_dyn),
            supabase: Arc::clone(&facade.supabase),
            auth_repo: Arc::clone(&facade.auth_repo),
            party_service: Arc::clone(&facade.party_service),
            party_active: Arc::clone(&facade.party_active),
            party_device_id: "dev".to_owned(),
            party_cache_state: Arc::clone(&facade.party_cache_state),
            party_supervisor_gen: Arc::clone(&facade.party_supervisor_gen),
            party_drift_ms: Arc::clone(&facade.party_drift_ms),
            party_player_state: Arc::clone(&facade.party_player_state),
            my_gen: current_gen.wrapping_add(1),
        };
        emit_supervisor_state(&stale_ctx).await;
        assert!(facade.party_get_state().active, "stale supervisor gen must not clobber cache");
        assert_eq!(facade.party_drift_ms.load(Ordering::Acquire), 900);

        let ctx = PartySupervisorCtx {
            host: host_dyn,
            supabase: Arc::clone(&facade.supabase),
            auth_repo: Arc::clone(&facade.auth_repo),
            party_service: Arc::clone(&facade.party_service),
            party_active: Arc::clone(&facade.party_active),
            party_device_id: "dev".to_owned(),
            party_cache_state: Arc::clone(&facade.party_cache_state),
            party_supervisor_gen: Arc::clone(&facade.party_supervisor_gen),
            party_drift_ms: Arc::clone(&facade.party_drift_ms),
            party_player_state: Arc::clone(&facade.party_player_state),
            my_gen: current_gen,
        };
        emit_supervisor_state(&ctx).await;

        let cleared = facade.party_get_state();
        assert!(!cleared.active);
        assert!(cleared.messages.is_empty());
        assert_eq!(facade.party_drift_ms.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn party_create_join_end_preserve_supervisor_until_rpc_succeeds() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 0 = fail with 500, 1 = return valid host snapshot on create, 2 = return party_ended on end
        let mode = Arc::new(std::sync::atomic::AtomicU8::new(1));
        let mode_srv = Arc::clone(&mode);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mode_srv = Arc::clone(&mode_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let m = mode_srv.load(Ordering::SeqCst);
                    let (status, body) = if req.contains("watch_party_create") && m == 1 {
                        (
                            200,
                            serde_json::json!({
                                "member_id": "m-host",
                                "members": [{ "id": "m-host", "display_name": "Host" }],
                                "server_time_ms": 1_000_000,
                                "party": {
                                    "id": "party-1",
                                    "code": "NUV234",
                                    "host_member_id": "m-host",
                                    "host_only": false,
                                    "max_members": 4,
                                    "media": {
                                        "type": "movie",
                                        "meta_id": "tt1234567",
                                        "meta_type": "movie",
                                        "title": "Test Film"
                                    }
                                }
                            })
                            .to_string(),
                        )
                    } else if req.contains("watch_party_end") && m == 2 {
                        (200, r#"{"error":"party_ended"}"#.to_owned())
                    } else {
                        (500, r#"{"message":"rpc failed"}"#.to_owned())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let dir = TempDir::new("party-rpc-fail");
        let paths = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let storage =
            AppStorage::open_with_key_provider(paths, Arc::new(MemKey(Mutex::new(None)))).unwrap();
        let host = Arc::new(CaptureHost::default());
        let base_url = format!("http://{addr}");
        let cfg = nuvio_core::RuntimeConfig {
            supabase_url: base_url.clone(),
            supabase_anon_key: "anon".to_owned(),
            ..Default::default()
        };
        let facade = AppFacade::from_storage_with_config(
            storage,
            host,
            cfg,
            nuvio_cloud::NetworkProbeConfig {
                primary_internet_url: format!("{base_url}/probe"),
                fallback_internet_url: format!("{base_url}/probe"),
                request_timeout: Duration::from_secs(2),
                confirm_failure_delay: Duration::from_millis(10),
            },
            &base_url,
            &base_url,
        )
        .unwrap();
        facade
            .auth_repo
            .import_session(nuvio_cloud::AuthSession {
                access_token: "tok-access".to_owned(),
                refresh_token: "tok-refresh".to_owned(),
                token_type: "bearer".to_owned(),
                expires_in: 3600,
                expires_at: None,
                user: nuvio_cloud::AuthUser {
                    id: "user-1".to_owned(),
                    email: Some("u@example.com".to_owned()),
                    role: None,
                },
            })
            .await
            .unwrap();

        // Seed active host party directly on party_service (no background WS spawned).
        let identity = facade.current_party_identity();
        let media = build_party_media_from_input(None);
        facade
            .party_service
            .create_with_max_members(&identity, &media, None, Some(4))
            .await
            .unwrap();
        let tok = CancellationToken::new();
        *facade.party_runtime_cancel.lock().unwrap() = Some(tok.clone());
        facade.party_drift_ms.store(420, Ordering::Release);
        let prev_gen = facade.party_supervisor_gen.load(Ordering::Acquire);

        mode.store(0, Ordering::SeqCst);
        assert!(facade.party_create(Some(4), None).await.is_err());
        assert!(!tok.is_cancelled());
        assert_eq!(facade.party_supervisor_gen.load(Ordering::Acquire), prev_gen);
        assert_eq!(facade.party_drift_ms.load(Ordering::Acquire), 420);

        assert!(facade.party_join("NUV234").await.is_err());
        assert!(!tok.is_cancelled());
        assert_eq!(facade.party_supervisor_gen.load(Ordering::Acquire), prev_gen);
        assert_eq!(facade.party_drift_ms.load(Ordering::Acquire), 420);

        assert!(facade.party_end().await.is_err());
        assert!(!tok.is_cancelled());
        assert_eq!(facade.party_supervisor_gen.load(Ordering::Acquire), prev_gen);
        assert_eq!(facade.party_drift_ms.load(Ordering::Acquire), 420);

        // party_end returning party_ended cancels supervisor and publishes inactive state.
        mode.store(2, Ordering::SeqCst);
        let ended = facade.party_end().await.unwrap();
        assert!(!ended.active);
        assert!(tok.is_cancelled());
        assert!(facade.party_supervisor_gen.load(Ordering::Acquire) > prev_gen);
        assert_eq!(facade.party_drift_ms.load(Ordering::Acquire), 0);

        server.abort();
    }

    #[tokio::test]
    async fn party_join_requires_registered_auth_and_watch_party_capability() {
        let (_dir, _host, facade) = setup("party-join-guards");
        let err = facade.party_join("NUV234").await.unwrap_err();
        match err {
            AppError::Auth(msg) => assert!(msg.to_lowercase().contains("sign in"), "{msg}"),
            other => panic!("expected AppError::Auth, got {other:?}"),
        }

        facade.auth_repo.sign_in_anonymously().await.unwrap();
        let anon_err = facade.party_join("NUV234").await.unwrap_err();
        assert!(matches!(anon_err, AppError::Auth(ref m) if m.to_lowercase().contains("sign in")));

        let mut cfg = facade.supabase.server_config().await;
        cfg.capabilities.watch_party = false;
        facade.supabase.reset_for_server_switch(cfg).await;
        let cap_err = facade.party_join("NUV234").await.unwrap_err();
        assert!(matches!(cap_err, AppError::Platform(ref m) if m.to_lowercase().contains("available")));
    }

    #[tokio::test]
    async fn party_on_player_telemetry_seeds_host_initial_playback_and_chat_scopes_user_id() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let _ = sock.read(&mut buf).await;
                    let body = serde_json::json!({
                        "member_id": "m-host",
                        "members": [{ "id": "m-host", "display_name": "Host" }],
                        "server_time_ms": 1_000_000,
                        "party": {
                            "id": "party-seed",
                            "code": "NUV234",
                            "host_member_id": "m-host",
                            "host_only": false,
                            "max_members": 3,
                            "media": {
                                "type": "movie",
                                "meta_id": "tt1234567",
                                "meta_type": "movie",
                                "title": "Seed Film"
                            }
                        }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let dir = TempDir::new("party-seed-telemetry");
        let paths = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let storage =
            AppStorage::open_with_key_provider(paths, Arc::new(MemKey(Mutex::new(None)))).unwrap();
        let host = Arc::new(CaptureHost::default());
        let base_url = format!("http://{addr}");
        let cfg = nuvio_core::RuntimeConfig {
            supabase_url: base_url.clone(),
            supabase_anon_key: "anon".to_owned(),
            ..Default::default()
        };
        let facade = AppFacade::from_storage_with_config(
            storage,
            host,
            cfg,
            nuvio_cloud::NetworkProbeConfig {
                primary_internet_url: format!("{base_url}/probe"),
                fallback_internet_url: format!("{base_url}/probe"),
                request_timeout: Duration::from_secs(2),
                confirm_failure_delay: Duration::from_millis(10),
            },
            &base_url,
            &base_url,
        )
        .unwrap();
        let identity = facade.current_party_identity();
        let media = build_party_media_from_input(Some(PartyCreateMediaInput {
            meta_id: Some("tt1234567".to_owned()),
            meta_type: Some("movie".to_owned()),
            title: Some("Seed Film".to_owned()),
            ..Default::default()
        }));
        facade
            .party_service
            .create_with_max_members(&identity, &media, None, None)
            .await
            .unwrap();
        facade.sync_party_dto_from_service().await;
        assert!(facade.party_service.current_playback().await.is_none());

        facade
            .party_on_player_media_opened(
                1,
                PartyPlayerMediaInfo {
                    url: "https://cdn.example.com/movie.mp4".to_owned(),
                    meta_id: Some("tt1234567".to_owned()),
                    meta_type: Some("movie".to_owned()),
                    title: Some("Seed Film".to_owned()),
                    ..Default::default()
                },
            )
            .await;

        let mut snap = TelemetrySnapshot::default();
        snap.duration = 120.0;
        snap.time_pos = 33.5;
        snap.paused = true;
        snap.speed = 1.25;
        snap.buffering = false;
        facade.party_on_player_telemetry(1, snap).await;

        let seeded = facade
            .party_service
            .current_playback()
            .await
            .expect("host telemetry should seed initial playback");
        assert_eq!(seeded.seq, 1);
        assert!(seeded.paused);
        assert_eq!(seeded.position_ms, 33_500);
        assert!((seeded.rate - 1.25).abs() < 0.01);

        // Chat client_id dedup is scoped to matching user_id.
        let mut msgs = Vec::new();
        upsert_party_chat_message(
            &mut msgs,
            PartyChatMessageDto {
                id: "m1".to_owned(),
                client_id: "same-cid".to_owned(),
                user_id: "u1".to_owned(),
                display_name: "Alice".to_owned(),
                text: "from alice".to_owned(),
                created_at_ms: 1,
                pending: false,
                mine: false,
            },
        );
        upsert_party_chat_message(
            &mut msgs,
            PartyChatMessageDto {
                id: "m2".to_owned(),
                client_id: "same-cid".to_owned(),
                user_id: "u2".to_owned(),
                display_name: "Bob".to_owned(),
                text: "from bob".to_owned(),
                created_at_ms: 2,
                pending: false,
                mine: false,
            },
        );
        assert_eq!(msgs.len(), 2);

        server.abort();
    }

    #[tokio::test]
    async fn autosync_run_ignores_ipc_allow_private_network_for_unconfigured_loopback() {
        use std::sync::atomic::AtomicUsize;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let accepted_srv = Arc::clone(&accepted);
        let srv = tokio::spawn(async move {
            loop {
                if listener.accept().await.is_ok() {
                    accepted_srv.fetch_add(1, Ordering::Release);
                }
            }
        });

        let (_dir, _host, facade) = setup("autosync-ssrf");
        let media_url = format!("http://{addr}/movie.mkv");
        let subtitle_text = "1\n00:00:01,000 --> 00:00:03,000\nHello world\n".to_owned();

        // With audio sync fallback disabled: returns skipped with SSRF error reason and 0 socket hits.
        let res = facade
            .autosync_run(AutoSyncRunRequest {
                media_url: media_url.clone(),
                subtitle_text: subtitle_text.clone(),
                subtitle_format: "srt".to_owned(),
                allow_private_network: Some(true),
                use_audio_sync: Some(false),
            })
            .await
            .unwrap();
        assert_eq!(res.status, "skipped");
        assert!(
            res.reason
                .as_deref()
                .is_some_and(|r| r.to_ascii_lowercase().contains("ssrf")
                    || r.to_ascii_lowercase().contains("non-public")),
            "expected SSRF block reason, got {:?}",
            res.reason
        );

        // With audio sync fallback enabled: returns InvalidArgument error and 0 socket hits.
        let err = facade
            .autosync_run(AutoSyncRunRequest {
                media_url,
                subtitle_text,
                subtitle_format: "srt".to_owned(),
                allow_private_network: Some(true),
                use_audio_sync: Some(true),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, AppError::InvalidArgument(_)),
            "expected InvalidArgument from audio fallback SSRF gate, got {err:?}"
        );

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            accepted.load(Ordering::Acquire),
            0,
            "autosync_run must ignore IPC allow_private_network and make 0 loopback connections"
        );

        srv.abort();
    }
}
