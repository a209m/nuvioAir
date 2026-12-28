//! Phase 7 `AppFacade` methods & DTOs: AutoSync V2 / AudioSync and Watch Party.
//! Zero `tauri::*` imports — shared identically by Stack A and future Stack C.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    ActiveParty, CHAT_MAX_HISTORY, DEFAULT_MAX_PARTY_MEMBERS, PartyError, ShareableTarget,
    StreamShareCandidate, generate_client_id, is_valid_party_code, normalize_party_code,
    sanitize_chat_body,
};
use nuvio_cloud::{
    PartyChatPayload, PartyIdentity, PartyMedia, PartyPlayback, PartySource, SupabaseError,
    generate_uuid_v4,
};
use nuvio_core::{AppError, AppStorage, LazyBinaryManager, PackProgress, validate_url_for_ssrf};
use nuvio_mpv::{ExternalPlayerKind, discover_players};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::facade::{AppFacade, list_profiles_sync};
use crate::host::AppEvent;
use crate::phase6::build_pack_spec_from_env;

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
        cur.id == msg.id || (!msg.client_id.is_empty() && cur.client_id == msg.client_id)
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
    messages: Vec<PartyChatMessageDto>,
    clock_offset_ms: i64,
    drift_ms: i64,
) -> WatchPartyStateDto {
    let buffering_peers: Vec<String> = active
        .presence
        .iter()
        .filter(|(_, p)| matches!(p.status, nuvio_cloud::party::PartyMemberStatus::Buffering))
        .map(|(id, _)| id.clone())
        .collect();
    let members = active
        .members
        .iter()
        .map(|m| {
            let is_host = active.host_member_id.as_deref() == Some(m.id.as_str());
            let presence = active.presence.get(&m.id);
            let online = m.id == active.member_id || presence.is_some() || active.connected;
            let buffering = presence.is_some_and(|p| {
                matches!(p.status, nuvio_cloud::party::PartyMemberStatus::Buffering)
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
    }
}

fn chat_payload_to_dto(p: PartyChatPayload) -> PartyChatMessageDto {
    PartyChatMessageDto {
        id: p.id.to_string(),
        client_id: p.client_id.unwrap_or_else(|| p.id.to_string()),
        user_id: p.member_id,
        display_name: p.name,
        text: p.body,
        created_at_ms: p.sent_at,
        pending: false,
    }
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
        let allow_private = req.allow_private_network.unwrap_or(false);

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

    async fn sync_party_dto_from_service(
        &self,
        override_max_members: Option<i32>,
    ) -> WatchPartyStateDto {
        let Some(active) = self.party_service.active_party().await else {
            return self.publish_party_state(WatchPartyStateDto::inactive());
        };
        let playback = self.party_service.current_playback().await;
        let existing_messages = self
            .party_cache_state
            .lock()
            .map(|g| g.messages.clone())
            .unwrap_or_default();
        let mut dto = active_party_to_dto(&active, playback.as_ref(), existing_messages, 0, 0);
        if let Some(cap) = override_max_members {
            dto.max_members = cap.clamp(PARTY_MIN_MEMBERS, PARTY_MAX_MEMBERS);
        }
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
        let cap = max_members
            .unwrap_or(DEFAULT_MAX_PARTY_MEMBERS)
            .clamp(PARTY_MIN_MEMBERS, PARTY_MAX_MEMBERS);
        let party_media = build_party_media_from_input(media);
        self.party_service
            .create(&identity, &party_media, None)
            .await
            .map_err(map_party_error)?;
        Ok(self.sync_party_dto_from_service(Some(cap)).await)
    }

    pub async fn party_check_enabled(&self) -> bool {
        if !self.supabase.server_config().await.capabilities.watch_party {
            return false;
        }
        self.party_service.rpc_enabled().await.unwrap_or(true)
    }

    pub async fn party_join(&self, code: &str) -> Result<WatchPartyStateDto, AppError> {
        if !is_valid_party_code(code) {
            return Err(map_party_error(PartyError::InvalidCode));
        }
        let normalized = normalize_party_code(code);
        let identity = self.current_party_identity();
        self.party_service
            .join(&normalized, &identity)
            .await
            .map_err(map_party_error)?;
        Ok(self.sync_party_dto_from_service(None).await)
    }

    pub async fn party_leave(&self) -> Result<WatchPartyStateDto, AppError> {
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
            Ok(()) => Ok(self.publish_party_state(WatchPartyStateDto::inactive())),
            Err(PartyError::Ended | PartyError::NotFound | PartyError::Removed) => {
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
        Ok(self.sync_party_dto_from_service(None).await)
    }

    pub async fn party_set_sharing(&self, enabled: bool) -> Result<WatchPartyStateDto, AppError> {
        self.party_service.set_sharing(enabled).await?;
        Ok(self.sync_party_dto_from_service(None).await)
    }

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
        let device_id = self
            .party_device_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let snapshot = self
            .party_service
            .rpc_remove_member(&active.id, &device_id, target)
            .await
            .map_err(map_supabase_err)?;
        let Some(updated) = ActiveParty::from_snapshot(&snapshot) else {
            return Ok(self.publish_party_state(WatchPartyStateDto::inactive()));
        };
        let playback = self.party_service.current_playback().await;
        let existing_messages = self
            .party_cache_state
            .lock()
            .map(|g| g.messages.clone())
            .unwrap_or_default();
        let dto = active_party_to_dto(&updated, playback.as_ref(), existing_messages, 0, 0);
        Ok(self.publish_party_state(dto))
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
        let msg_dto = chat_payload_to_dto(payload);

        if let Ok(mut guard) = self.party_cache_state.lock() {
            upsert_party_chat_message(&mut guard.messages, msg_dto.clone());
        }
        self.host.emit_event(AppEvent::PartyChat {
            message: msg_dto.clone(),
        });
        Ok(msg_dto)
    }

    pub async fn party_fetch_chat(&self) -> Result<Vec<PartyChatMessageDto>, AppError> {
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
            .map(chat_payload_to_dto)
            .collect();
        if msgs.len() > CHAT_MAX_HISTORY {
            let drop_n = msgs.len() - CHAT_MAX_HISTORY;
            msgs.drain(0..drop_n);
        }
        if let Ok(mut guard) = self.party_cache_state.lock() {
            guard.messages = msgs.clone();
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
    }

    pub(crate) fn clear_phase78_caches_on_wipe(&self) {
        self.clear_phase78_caches_on_profile_switch();
        self.party_active.store(false, Ordering::Release);
        if let Ok(mut guard) = self.party_cache_state.lock() {
            *guard = WatchPartyStateDto::inactive();
        }
        if let Ok(mut g) = self.tracker_last_synced.lock() {
            *g = (None, None, None);
        }
        self.log_ring.clear();
    }

    pub(crate) async fn shutdown_phase78(&self) {
        self.autosync_cancel();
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
}
