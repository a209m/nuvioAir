//! Simkl PIN OAuth, lock-free global rate spacing (`100ms` GET / `1_000ms` POST-DELETE),
//! `user_limit_exceeded` halt, `sync/all-items` + `simkl_ids_only`, typed whole-series wipe guard
//! (`NonEmptyEpisodes`), and `pro`/`vip` Rewatch Mode (`48h` gap, `[3s, 10s, 25s]` settle,
//! `SEMI_AUTOMATIC` `10s` prompt state).

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nuvio_core::{
    AppStorage, DEFAULT_REQUEST_TIMEOUT, build_http_client, parse_retry_after_ms,
    read_bounded_bytes,
};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::trackers::policies::{
    TRACKER_COMPLETION_PERCENT, TRACKER_RESPONSE_MAX_BYTES, should_scrobble_start,
    tracker_completion_threshold_for,
};
use crate::trackers::types::{
    ExternalIds, ScrobbleAction, ScrobbleEvent, ScrobbleOutcome, SeekScrobblePolicy, TrackerClock,
    TrackerError, TrackerMediaItem, TrackerMediaKind, TrackerScrobbler, TrackingProviderId,
    redact_token, system_clock, vault_delete, vault_get_json, vault_set_json,
};

pub const SIMKL_DEFAULT_BASE_URL: &str = "https://api.simkl.com";
pub const SIMKL_GET_SPACING: Duration = Duration::from_millis(100);
pub const SIMKL_POST_SPACING: Duration = Duration::from_millis(1_000);
pub const SIMKL_REWATCH_MIN_GAP_SECS: i64 = 48 * 3600;
pub const SIMKL_SETTLE_DELAYS_SECS: [u64; 3] = [3, 10, 25];
pub const SIMKL_SEMI_AUTO_PROMPT_TIMEOUT_SECS: i64 = 10;
pub const SIMKL_MIN_PROGRESS_MIN_PERCENT: i32 = 50;
pub const SIMKL_MIN_PROGRESS_MAX_PERCENT: i32 = 100;
pub const SIMKL_RUNNING_SESSION_TTL_MS: i64 = 6 * 60 * 60 * 1_000;

const MAX_ATTEMPTS: usize = 5;
const SYNC_WRITE_LOCK_RETRY_MS: u64 = 3_000;

pub fn simkl_auth_vault_key(profile_id: i64) -> String {
    format!("p{profile_id}:tracker:simkl:auth")
}

#[derive(Clone)]
pub struct SimklConfig {
    pub base_url: String,
    pub client_id: String,
    pub app_name: String,
    pub app_version: String,
}

impl SimklConfig {
    pub fn new(client_id: impl Into<String>) -> Self {
        Self {
            base_url: SIMKL_DEFAULT_BASE_URL.to_owned(),
            client_id: client_id.into(),
            app_name: "nuvio".to_owned(),
            app_version: nuvio_core::AppVersionPolicy::VERSION_NAME.to_owned(),
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }
}

impl fmt::Debug for SimklConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimklConfig")
            .field("base_url", &self.base_url)
            .field("client_id", &redact_token(&self.client_id))
            .field("app_name", &self.app_name)
            .field("app_version", &self.app_version)
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SimklAuthTokens {
    pub access_token: String,
    #[serde(default)]
    pub account_type: Option<String>,
}

impl fmt::Debug for SimklAuthTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimklAuthTokens")
            .field("access_token", &redact_token(&self.access_token))
            .field("account_type", &self.account_type)
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SimklPinCode {
    pub user_code: String,
    #[serde(alias = "verification_uri")]
    pub verification_url: String,
    #[serde(default = "default_pin_expires")]
    pub expires_in: u64,
    #[serde(default = "default_pin_interval")]
    pub interval: u64,
}

fn default_pin_expires() -> u64 {
    900
}

fn default_pin_interval() -> u64 {
    5
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimklPinPollResult {
    Authorized(SimklAuthTokens),
    Pending,
    Expired,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimklMediaType {
    Movies,
    Shows,
    Anime,
}

impl SimklMediaType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::Shows => "shows",
            Self::Anime => "anime",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SimklRewatchMode {
    #[default]
    Off,
    SemiAutomatic,
    Automatic,
}

pub fn is_rewatch_plan_eligible(account_type: Option<&str>) -> bool {
    account_type
        .map(str::trim)
        .is_some_and(|t| t.eq_ignore_ascii_case("pro") || t.eq_ignore_ascii_case("vip"))
}

pub fn is_rewatch_gap_satisfied(last_watched_epoch_ms: i64, now_epoch_ms: i64) -> bool {
    now_epoch_ms.saturating_sub(last_watched_epoch_ms) >= SIMKL_REWATCH_MIN_GAP_SECS * 1_000
}

pub fn simkl_settle_delays() -> [Duration; 3] {
    SIMKL_SETTLE_DELAYS_SECS.map(Duration::from_secs)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewatchPromptState {
    pub series_key: String,
    pub shown_at_ms: i64,
    pub expires_at_ms: i64,
}

/// In-memory `SEMI_AUTOMATIC` rewatch confirmation state (`10s` prompt timeout, never persisted).
#[derive(Default)]
pub struct SimklRewatchConsentState {
    active_prompt: Option<RewatchPromptState>,
    consented_series: std::collections::HashSet<String>,
}

impl SimklRewatchConsentState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request_prompt(
        &mut self,
        series_key: impl Into<String>,
        account_type: Option<&str>,
        last_watched_epoch_ms: i64,
        now_ms: i64,
    ) -> Option<RewatchPromptState> {
        let key = series_key.into();
        if !is_rewatch_plan_eligible(account_type)
            || !is_rewatch_gap_satisfied(last_watched_epoch_ms, now_ms)
            || self.consented_series.contains(&key)
        {
            return None;
        }
        let prompt = RewatchPromptState {
            series_key: key,
            shown_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(SIMKL_SEMI_AUTO_PROMPT_TIMEOUT_SECS * 1_000),
        };
        self.active_prompt = Some(prompt.clone());
        Some(prompt)
    }

    pub fn active_prompt(&mut self, now_ms: i64) -> Option<&RewatchPromptState> {
        if self
            .active_prompt
            .as_ref()
            .is_some_and(|p| now_ms >= p.expires_at_ms)
        {
            self.active_prompt = None;
        }
        self.active_prompt.as_ref()
    }

    pub fn respond(&mut self, series_key: &str, accepted: bool, now_ms: i64) -> bool {
        let Some(active) = self.active_prompt(now_ms) else {
            return false;
        };
        if active.series_key != series_key {
            return false;
        }
        self.active_prompt = None;
        if accepted {
            self.consented_series.insert(series_key.to_owned());
        }
        true
    }

    pub fn is_consented(&self, series_key: &str) -> bool {
        self.consented_series.contains(series_key)
    }

    pub fn clear(&mut self) {
        self.active_prompt = None;
        self.consented_series.clear();
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SimklIds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub simkl: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imdb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tvdb: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mal: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anilist: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anidb: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kitsu: Option<i64>,
}

impl From<&ExternalIds> for SimklIds {
    fn from(ids: &ExternalIds) -> Self {
        Self {
            simkl: ids.simkl,
            imdb: ids.imdb.clone(),
            tmdb: ids.tmdb,
            tvdb: ids.tvdb,
            mal: ids.mal,
            anilist: ids.anilist,
            anidb: ids.anidb,
            kitsu: ids.kitsu,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SimklEpisodeRef {
    pub season: i32,
    pub episode: i32,
}

/// Non-empty episode list making accidental whole-series wipes on `/sync/history/remove` unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NonEmptyEpisodes(Vec<SimklEpisodeRef>);

impl NonEmptyEpisodes {
    pub fn new(episodes: Vec<SimklEpisodeRef>) -> Result<Self, TrackerError> {
        if episodes.is_empty() {
            return Err(TrackerError::InvalidInput(
                "episode list for Simkl history removal must be non-empty".to_owned(),
            ));
        }
        Ok(Self(episodes))
    }

    pub fn as_slice(&self) -> &[SimklEpisodeRef] {
        &self.0
    }

    pub fn into_inner(self) -> Vec<SimklEpisodeRef> {
        self.0
    }
}

/// Typed removal target enforcing that shows can only remove explicit non-empty episode lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveTarget {
    Movie(SimklIds),
    Episodes {
        show: SimklIds,
        episodes: NonEmptyEpisodes,
    },
}

/// Lock-free global rate spacer: holds `std::sync::Mutex` ONLY to reserve a slot `Instant`,
/// strictly releasing the lock BEFORE `tokio::time::sleep_until(...).await`.
struct RateSpacer {
    next_get: Mutex<Option<Instant>>,
    next_write: Mutex<Option<Instant>>,
    get_spacing: Duration,
    write_spacing: Duration,
}

impl RateSpacer {
    fn new(get_spacing: Duration, write_spacing: Duration) -> Self {
        Self {
            next_get: Mutex::new(None),
            next_write: Mutex::new(None),
            get_spacing,
            write_spacing,
        }
    }

    fn reserve_slot(&self, is_write: bool, now: Instant) -> Instant {
        let (slot, spacing) = if is_write {
            (&self.next_write, self.write_spacing)
        } else {
            (&self.next_get, self.get_spacing)
        };
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        let scheduled = guard.map_or(now, |prev| prev.max(now));
        *guard = Some(scheduled + spacing);
        scheduled
    }

    async fn acquire(&self, is_write: bool) {
        let target = self.reserve_slot(is_write, Instant::now());
        if target > Instant::now() {
            tokio::time::sleep_until(target.into()).await;
        }
    }
}

struct SimklReq<'a> {
    method: Method,
    path: &'a str,
    extra_query: &'a [(&'a str, &'a str)],
    body: Option<&'a Value>,
    access_token: Option<&'a str>,
    is_sync_write: bool,
    max_attempts: usize,
    conflict_is_soft_success: bool,
}

#[derive(Default)]
struct RewatchRuntime {
    mode: SimklRewatchMode,
    account_type: Option<String>,
    watched_threshold_percent: i32,
    consent: SimklRewatchConsentState,
    running_sessions: HashMap<(i64, String), i64>,
}

fn prune_running_sessions(sessions: &mut HashMap<(i64, String), i64>, now_ms: i64) {
    sessions.retain(|_, &mut started_ms| {
        (0..SIMKL_RUNNING_SESSION_TTL_MS).contains(&now_ms.saturating_sub(started_ms))
    });
}

pub struct SimklClient {
    config: SimklConfig,
    http: Client,
    storage: Arc<AppStorage>,
    spacer: Arc<RateSpacer>,
    rewatch: Mutex<RewatchRuntime>,
    clock: TrackerClock,
}

impl SimklClient {
    pub fn new(config: SimklConfig, storage: Arc<AppStorage>) -> Result<Self, TrackerError> {
        let http = build_http_client(false, DEFAULT_REQUEST_TIMEOUT)?;
        Ok(Self::with_http_client(http, config, storage))
    }

    pub fn with_http_client(http: Client, config: SimklConfig, storage: Arc<AppStorage>) -> Self {
        Self {
            config,
            http,
            storage,
            spacer: Arc::new(RateSpacer::new(SIMKL_GET_SPACING, SIMKL_POST_SPACING)),
            rewatch: Mutex::new(RewatchRuntime {
                watched_threshold_percent: TRACKER_COMPLETION_PERCENT as i32,
                ..Default::default()
            }),
            clock: system_clock(),
        }
    }

    pub fn with_clock(mut self, clock: TrackerClock) -> Self {
        self.clock = clock;
        self
    }

    pub fn set_rewatch_mode(&self, mode: SimklRewatchMode, account_type: Option<String>) {
        let mut guard = self.rewatch.lock().unwrap_or_else(|e| e.into_inner());
        guard.mode = mode;
        guard.account_type = account_type;
    }

    pub fn mark_plan_as_free(&self) {
        let mut guard = self.rewatch.lock().unwrap_or_else(|e| e.into_inner());
        guard.account_type = Some("free".to_owned());
    }

    pub fn account_type(&self) -> Option<String> {
        self.rewatch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .account_type
            .clone()
    }

    pub fn request_rewatch_prompt(
        &self,
        series_key: &str,
        last_watched_epoch_ms: i64,
    ) -> Option<RewatchPromptState> {
        let now = (self.clock)();
        let mut guard = self.rewatch.lock().unwrap_or_else(|e| e.into_inner());
        if guard.mode != SimklRewatchMode::SemiAutomatic {
            return None;
        }
        let account_type = guard.account_type.clone();
        guard
            .consent
            .request_prompt(series_key, account_type.as_deref(), last_watched_epoch_ms, now)
    }

    pub fn respond_rewatch_prompt(&self, series_key: &str, accepted: bool) -> bool {
        let now = (self.clock)();
        let mut guard = self.rewatch.lock().unwrap_or_else(|e| e.into_inner());
        guard.consent.respond(series_key, accepted, now)
    }

    pub fn reset_rewatch_consent(&self) {
        self.rewatch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .consent
            .clear();
    }

    pub async fn load_tokens(&self, profile_id: i64) -> Result<Option<SimklAuthTokens>, TrackerError> {
        vault_get_json(&self.storage, simkl_auth_vault_key(profile_id)).await
    }

    pub async fn save_tokens(
        &self,
        profile_id: i64,
        tokens: &SimklAuthTokens,
    ) -> Result<(), TrackerError> {
        vault_set_json(&self.storage, simkl_auth_vault_key(profile_id), tokens).await
    }

    pub async fn clear_tokens(&self, profile_id: i64) -> Result<(), TrackerError> {
        vault_delete(&self.storage, simkl_auth_vault_key(profile_id)).await
    }

    pub async fn start_pin_auth(&self) -> Result<SimklPinCode, TrackerError> {
        let (_, bytes) = self
            .execute_raw(SimklReq {
                method: Method::GET,
                path: "/oauth/pin",
                extra_query: &[],
                body: None,
                access_token: None,
                is_sync_write: false,
                max_attempts: 1,
                conflict_is_soft_success: false,
            })
            .await?;
        let raw: Value =
            serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))?;
        let result = raw.get("result").and_then(Value::as_str).unwrap_or("");
        if !result.eq_ignore_ascii_case("OK") {
            return Err(TrackerError::Decode("Simkl PIN result was not OK".to_owned()));
        }
        serde_json::from_value(raw).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    pub async fn poll_pin_auth(
        &self,
        profile_id: i64,
        user_code: &str,
    ) -> Result<SimklPinPollResult, TrackerError> {
        let encoded_code: String = user_code
            .bytes()
            .flat_map(|b| {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    vec![b as char]
                } else {
                    format!("%{b:02X}").chars().collect()
                }
            })
            .collect();
        let path = format!("/oauth/pin/{encoded_code}");
        let (_, bytes) = self
            .execute_raw(SimklReq {
                method: Method::GET,
                path: &path,
                extra_query: &[],
                body: None,
                access_token: None,
                is_sync_write: false,
                max_attempts: 1,
                conflict_is_soft_success: false,
            })
            .await?;
        let raw: Value =
            serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))?;
        if raw
            .get("device_code")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return Ok(SimklPinPollResult::Expired);
        }
        let result = raw.get("result").and_then(Value::as_str).unwrap_or("");
        if result.eq_ignore_ascii_case("OK")
            && let Some(token) = raw
                .get("access_token")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let tokens = SimklAuthTokens {
                access_token: token.to_owned(),
                account_type: None,
            };
            self.save_tokens(profile_id, &tokens).await?;
            return Ok(SimklPinPollResult::Authorized(tokens));
        }
        if result.eq_ignore_ascii_case("KO") {
            Ok(SimklPinPollResult::Pending)
        } else {
            Ok(SimklPinPollResult::Failed)
        }
    }

    pub async fn fetch_all_items(
        &self,
        profile_id: i64,
        media_type: Option<SimklMediaType>,
        date_from: Option<&str>,
    ) -> Result<Value, TrackerError> {
        let token = self.require_access_token(profile_id).await?;
        let path = match media_type {
            Some(t) => format!("/sync/all-items/{}", t.as_str()),
            None => "/sync/all-items".to_owned(),
        };
        let mut query = vec![
            ("extended", "full_anime_seasons"),
            ("episode_watched_at", "yes"),
            ("episode_tvdb_id", "yes"),
            ("include_all_episodes", "yes"),
            ("language", "en"),
        ];
        if let Some(df) = date_from {
            query.push(("date_from", df));
        }
        let (_, bytes) = self
            .execute_raw(SimklReq {
                method: Method::GET,
                path: &path,
                extra_query: &query,
                body: None,
                access_token: Some(&token),
                is_sync_write: false,
                max_attempts: MAX_ATTEMPTS,
                conflict_is_soft_success: false,
            })
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    pub async fn fetch_all_item_ids_only(&self, profile_id: i64) -> Result<Value, TrackerError> {
        let token = self.require_access_token(profile_id).await?;
        let (_, bytes) = self
            .execute_raw(SimklReq {
                method: Method::GET,
                path: "/sync/all-items",
                extra_query: &[("extended", "simkl_ids_only")],
                body: None,
                access_token: Some(&token),
                is_sync_write: false,
                max_attempts: MAX_ATTEMPTS,
                conflict_is_soft_success: false,
            })
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    pub async fn fetch_rewatch_sessions(
        &self,
        profile_id: i64,
        media_type: SimklMediaType,
        date_from: Option<&str>,
    ) -> Result<Value, TrackerError> {
        let token = self.require_access_token(profile_id).await?;
        let path = format!("/sync/all-items/{}", media_type.as_str());
        let mut query = vec![
            ("extended", "full_anime_seasons"),
            ("episode_tvdb_id", "yes"),
            ("allow_rewatch", "yes"),
            ("episode_watched_at", "yes"),
            ("language", "en"),
        ];
        if let Some(df) = date_from {
            query.push(("date_from", df));
        }
        let (_, bytes) = self
            .execute_raw(SimklReq {
                method: Method::GET,
                path: &path,
                extra_query: &query,
                body: None,
                access_token: Some(&token),
                is_sync_write: false,
                max_attempts: MAX_ATTEMPTS,
                conflict_is_soft_success: false,
            })
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    /// Settle polling after rewatch writes using `[3s, 10s, 25s]` by default (or caller-supplied delays).
    pub async fn poll_rewatch_settle(
        &self,
        profile_id: i64,
        media_type: SimklMediaType,
        date_from: Option<&str>,
        delays: &[Duration],
    ) -> Result<Vec<Value>, TrackerError> {
        let mut snapshots = Vec::with_capacity(delays.len());
        for delay in delays {
            tokio::time::sleep(*delay).await;
            snapshots.push(
                self.fetch_rewatch_sessions(profile_id, media_type, date_from)
                    .await?,
            );
        }
        Ok(snapshots)
    }

    /// Removes movies or explicit non-empty episode sets from `/sync/history/remove`.
    /// Whole-series wipes are unrepresentable via `RemoveTarget::Episodes { episodes: NonEmptyEpisodes }`.
    pub async fn remove_from_history(
        &self,
        profile_id: i64,
        targets: &[RemoveTarget],
    ) -> Result<Value, TrackerError> {
        if targets.is_empty() {
            return Err(TrackerError::InvalidInput(
                "Simkl history removal targets must be non-empty".to_owned(),
            ));
        }
        let token = self.require_access_token(profile_id).await?;
        let body = build_simkl_remove_body(targets);
        let (_, bytes) = self
            .execute_raw(SimklReq {
                method: Method::POST,
                path: "/sync/history/remove",
                extra_query: &[],
                body: Some(&body),
                access_token: Some(&token),
                is_sync_write: true,
                max_attempts: MAX_ATTEMPTS,
                conflict_is_soft_success: false,
            })
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    pub async fn delete_playback(&self, profile_id: i64, session_id: i64) -> Result<(), TrackerError> {
        let token = self.require_access_token(profile_id).await?;
        let path = format!("/sync/playback/{session_id}");
        let _ = self
            .execute_raw(SimklReq {
                method: Method::DELETE,
                path: &path,
                extra_query: &[],
                body: None,
                access_token: Some(&token),
                is_sync_write: false,
                max_attempts: MAX_ATTEMPTS,
                conflict_is_soft_success: false,
            })
            .await?;
        Ok(())
    }

    pub fn should_send_allow_rewatch(
        &self,
        action: ScrobbleAction,
        progress_percent: f64,
        threshold_percent: f64,
        series_key: &str,
        has_running_session: bool,
    ) -> bool {
        if action != ScrobbleAction::Stop || progress_percent < threshold_percent {
            return false;
        }
        let guard = self.rewatch.lock().unwrap_or_else(|e| e.into_inner());
        if !is_rewatch_plan_eligible(guard.account_type.as_deref()) {
            return false;
        }
        match guard.mode {
            SimklRewatchMode::Off => false,
            SimklRewatchMode::Automatic => true,
            SimklRewatchMode::SemiAutomatic => {
                has_running_session || guard.consent.is_consented(series_key)
            }
        }
    }

    async fn execute_raw(&self, req_cfg: SimklReq<'_>) -> Result<(bool, Vec<u8>), TrackerError> {
        let SimklReq {
            method,
            path,
            extra_query,
            body,
            access_token,
            is_sync_write,
            max_attempts,
            conflict_is_soft_success,
        } = req_cfg;
        let is_write = matches!(method, Method::POST | Method::DELETE);
        let mut parsed_url = url::Url::parse(&format!("{}{path}", self.config.base_url))
            .map_err(|e| TrackerError::InvalidInput(format!("invalid Simkl URL: {e}")))?;
        {
            let mut pairs = parsed_url.query_pairs_mut();
            pairs.append_pair("client_id", &self.config.client_id);
            pairs.append_pair("app-name", &self.config.app_name);
            pairs.append_pair("app-version", &self.config.app_version);
            for (k, v) in extra_query {
                pairs.append_pair(k, v);
            }
        }
        let url = parsed_url;

        let mut sync_write_lock_retried = false;
        for attempt in 0..max_attempts {
            self.spacer.acquire(is_write).await;
            let mut req = self
                .http
                .request(method.clone(), url.clone())
                .header("Accept", "application/json")
                .header("User-Agent", format!("{}/{}", self.config.app_name, self.config.app_version));
            if let Some(tok) = access_token {
                req = req.bearer_auth(tok);
            }
            if let Some(payload) = body {
                req = req.json(payload);
            }
            let resp = req.send().await.map_err(|e| TrackerError::Network(e.to_string()))?;
            let status = resp.status();
            let retry_after_ms = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| parse_retry_after_ms(s, std::time::SystemTime::now()));
            let bytes = read_bounded_bytes(resp, TRACKER_RESPONSE_MAX_BYTES).await?;

            if status.is_success() {
                return Ok((false, bytes));
            }
            if status == StatusCode::CONFLICT && conflict_is_soft_success {
                return Ok((true, bytes));
            }
            if status == StatusCode::UNAUTHORIZED {
                return Err(TrackerError::Unauthorized);
            }

            let error_code = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned));

            if is_sync_write
                && status == StatusCode::BAD_REQUEST
                && !sync_write_lock_retried
                && error_code
                    .as_deref()
                    .is_some_and(|e| e.eq_ignore_ascii_case("rate_limit"))
                && attempt + 1 < max_attempts
            {
                sync_write_lock_retried = true;
                tokio::time::sleep(Duration::from_millis(SYNC_WRITE_LOCK_RETRY_MS)).await;
                continue;
            }

            let is_daily_quota = error_code.as_deref().is_some_and(|e| {
                e.eq_ignore_ascii_case("user_limit_exceeded")
                    || e.eq_ignore_ascii_case("app_limit_exceeded")
            });
            if status == StatusCode::TOO_MANY_REQUESTS && is_daily_quota {
                return Err(TrackerError::RateLimited {
                    retry_after_ms,
                    quota_code: error_code,
                });
            }

            let retryable = matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::INTERNAL_SERVER_ERROR
                    | StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
            );
            if !retryable || attempt + 1 >= max_attempts {
                return Err(if status == StatusCode::TOO_MANY_REQUESTS {
                    TrackerError::RateLimited {
                        retry_after_ms,
                        quota_code: error_code,
                    }
                } else {
                    TrackerError::Http {
                        status: status.as_u16(),
                        message: String::from_utf8_lossy(&bytes).into_owned(),
                    }
                });
            }
            let delay_ms = retry_after_ms
                .unwrap_or_else(|| (1_000u64 << attempt.min(5)).min(60_000))
                .min(60_000);
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        Err(TrackerError::Network("Simkl retry loop exhausted".to_owned()))
    }

    async fn require_access_token(&self, profile_id: i64) -> Result<String, TrackerError> {
        let tokens = self
            .load_tokens(profile_id)
            .await?
            .ok_or(TrackerError::NotAuthenticated)?;
        if tokens.access_token.trim().is_empty() {
            return Err(TrackerError::NotAuthenticated);
        }
        Ok(tokens.access_token)
    }

    async fn scrobble_inner(
        &self,
        profile_id: i64,
        action: ScrobbleAction,
        event: &ScrobbleEvent,
    ) -> Result<ScrobbleOutcome, TrackerError> {
        if action == ScrobbleAction::Start && !should_scrobble_start(event.duration_ms) {
            return Ok(ScrobbleOutcome::skipped("short_clip_duration"));
        }
        if event.duration_ms > 0 && event.duration_ms < crate::trackers::policies::MIN_CLIP_DURATION_MS {
            return Ok(ScrobbleOutcome::skipped("short_clip_duration"));
        }
        let token = self.require_access_token(profile_id).await?;
        let threshold = self.completion_threshold_percent(event.duration_ms, event.outro_start_ms);
        let min_progress = (threshold as i32)
            .clamp(SIMKL_MIN_PROGRESS_MIN_PERCENT, SIMKL_MIN_PROGRESS_MAX_PERCENT)
            .to_string();
        let session_key = (profile_id, event.item.item_key());
        let now_ms = (self.clock)();
        let has_running_session = {
            let mut guard = self.rewatch.lock().unwrap_or_else(|e| e.into_inner());
            prune_running_sessions(&mut guard.running_sessions, now_ms);
            guard.running_sessions.contains_key(&session_key)
        };
        let allow_rewatch = self.should_send_allow_rewatch(
            action,
            event.progress_percent,
            threshold,
            &event.item.content_id,
            has_running_session,
        );
        let mut query = vec![("min_progress", min_progress.as_str())];
        if allow_rewatch {
            query.push(("allow_rewatch", "yes"));
        }
        let path = format!("/scrobble/{}", action.wire_value());
        let body = build_simkl_scrobble_body(&event.item, event.progress_percent.clamp(0.0, 100.0));
        let (soft_success, bytes) = self
            .execute_raw(SimklReq {
                method: Method::POST,
                path: &path,
                extra_query: &query,
                body: Some(&body),
                access_token: Some(&token),
                is_sync_write: false,
                max_attempts: 1,
                conflict_is_soft_success: action == ScrobbleAction::Stop,
            })
            .await?;
        {
            let mut guard = self.rewatch.lock().unwrap_or_else(|e| e.into_inner());
            let stamp_ms = (self.clock)();
            prune_running_sessions(&mut guard.running_sessions, stamp_ms);
            match action {
                ScrobbleAction::Start => {
                    guard.running_sessions.insert(session_key, stamp_ms);
                }
                ScrobbleAction::Stop => {
                    guard.running_sessions.remove(&session_key);
                }
                ScrobbleAction::Pause => {}
            }
        }
        let parsed = serde_json::from_slice::<Value>(&bytes).ok();
        let server_action = parsed
            .as_ref()
            .and_then(|v| v.get("action").and_then(Value::as_str).map(str::to_owned));
        let pro_required = parsed
            .as_ref()
            .and_then(|v| v.get("rewatch_status").and_then(Value::as_str))
            .is_some_and(|s| s.eq_ignore_ascii_case("pro_required"));
        if pro_required {
            self.mark_plan_as_free();
        }
        Ok(ScrobbleOutcome {
            sent: true,
            soft_success,
            server_action,
            skipped_reason: None,
            pro_required,
        })
    }
}

impl TrackerScrobbler for SimklClient {
    fn provider_id(&self) -> TrackingProviderId {
        TrackingProviderId::Simkl
    }

    fn seek_policy(&self) -> SeekScrobblePolicy {
        SeekScrobblePolicy::None
    }

    fn completion_threshold_percent(&self, duration_ms: i64, outro_start_ms: Option<i64>) -> f64 {
        let user = self
            .rewatch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watched_threshold_percent as f64;
        tracker_completion_threshold_for(user, duration_ms, outro_start_ms)
    }

    fn scrobble<'a>(
        &'a self,
        profile_id: i64,
        action: ScrobbleAction,
        event: &'a ScrobbleEvent,
    ) -> Pin<Box<dyn Future<Output = Result<ScrobbleOutcome, TrackerError>> + Send + 'a>> {
        Box::pin(self.scrobble_inner(profile_id, action, event))
    }
}

fn build_simkl_remove_body(targets: &[RemoveTarget]) -> Value {
    let mut movies = Vec::new();
    let mut shows = Vec::new();
    for target in targets {
        match target {
            RemoveTarget::Movie(ids) => movies.push(json!({ "ids": ids })),
            RemoveTarget::Episodes { show, episodes } => {
                let mut by_season: std::collections::BTreeMap<i32, Vec<Value>> =
                    std::collections::BTreeMap::new();
                for ep in episodes.as_slice() {
                    by_season
                        .entry(ep.season)
                        .or_default()
                        .push(json!({ "number": ep.episode }));
                }
                let seasons: Vec<Value> = by_season
                    .into_iter()
                    .map(|(number, eps)| json!({ "number": number, "episodes": eps }))
                    .collect();
                shows.push(json!({ "ids": show, "seasons": seasons }));
            }
        }
    }
    let mut root = serde_json::Map::new();
    if !movies.is_empty() {
        root.insert("movies".to_owned(), Value::Array(movies));
    }
    if !shows.is_empty() {
        root.insert("shows".to_owned(), Value::Array(shows));
    }
    Value::Object(root)
}

fn build_simkl_scrobble_body(item: &TrackerMediaItem, progress: f64) -> Value {
    let ids = SimklIds::from(&item.ids);
    match item.kind {
        TrackerMediaKind::Movie => json!({
            "movie": {
                "title": item.title,
                "year": item.year,
                "ids": ids,
            },
            "progress": progress,
        }),
        TrackerMediaKind::Episode => json!({
            "show": {
                "title": item.title,
                "year": item.year,
                "ids": ids,
            },
            "episode": {
                "season": item.season,
                "number": item.episode,
            },
            "progress": progress,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_spacer_reserves_exact_independent_slots_and_resets_after_idle() {
        let spacer = RateSpacer::new(SIMKL_GET_SPACING, SIMKL_POST_SPACING);
        let t0 = Instant::now();

        let gets: Vec<Duration> = (0..4)
            .map(|_| spacer.reserve_slot(false, t0).duration_since(t0))
            .collect();
        assert_eq!(
            gets,
            vec![
                Duration::ZERO,
                SIMKL_GET_SPACING,
                SIMKL_GET_SPACING * 2,
                SIMKL_GET_SPACING * 3,
            ]
        );

        let writes: Vec<Duration> = (0..3)
            .map(|_| spacer.reserve_slot(true, t0).duration_since(t0))
            .collect();
        assert_eq!(
            writes,
            vec![Duration::ZERO, SIMKL_POST_SPACING, SIMKL_POST_SPACING * 2]
        );

        let after_idle = t0 + Duration::from_secs(10);
        assert_eq!(spacer.reserve_slot(false, after_idle), after_idle);
        assert_eq!(spacer.reserve_slot(true, after_idle), after_idle);
    }

    #[tokio::test]
    async fn running_sessions_are_scoped_per_episode_not_per_series() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let captured_queries: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_srv = Arc::clone(&captured_queries);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let captured_srv = Arc::clone(&captured_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if let Some(first_line) = req.lines().next() {
                        captured_srv.lock().unwrap().push(first_line.to_owned());
                    }
                    let body = r#"{"action":"scrobble"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        struct MemKey(Mutex<Option<[u8; 32]>>);
        impl nuvio_core::MasterKeyProvider for MemKey {
            fn get_key(&self) -> Result<Option<[u8; 32]>, nuvio_core::AppError> {
                Ok(*self.0.lock().unwrap())
            }
            fn set_key(&self, key: &[u8; 32]) -> Result<(), nuvio_core::AppError> {
                *self.0.lock().unwrap() = Some(*key);
                Ok(())
            }
            fn delete_key(&self) -> Result<(), nuvio_core::AppError> {
                *self.0.lock().unwrap() = None;
                Ok(())
            }
        }
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "nuvio_simkl_session_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = nuvio_core::AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(MemKey(Mutex::new(None)))).unwrap(),
        );
        let cfg = SimklConfig::new("simkl-test-client").with_base_url(format!("http://{addr}"));
        let client = SimklClient::new(cfg, storage).unwrap();
        client
            .save_tokens(
                1,
                &SimklAuthTokens {
                    access_token: "tok-simkl".to_owned(),
                    account_type: Some("pro".to_owned()),
                },
            )
            .await
            .unwrap();
        client.set_rewatch_mode(SimklRewatchMode::SemiAutomatic, Some("pro".to_owned()));

        let ep = |season: i32, episode: i32, progress: f64| ScrobbleEvent {
            playback_id: (season * 100 + episode) as u64,
            item: TrackerMediaItem {
                content_id: "tt0903747".to_owned(),
                content_type: "series".to_owned(),
                kind: TrackerMediaKind::Episode,
                title: Some("Breaking Bad".to_owned()),
                year: Some(2008),
                ids: ExternalIds {
                    imdb: Some("tt0903747".to_owned()),
                    ..Default::default()
                },
                season: Some(season),
                episode: Some(episode),
                episode_title: None,
                episode_tmdb_id: None,
                episode_tvdb_id: None,
            },
            progress_percent: progress,
            duration_ms: 2_700_000,
            outro_start_ms: None,
        };

        let s1e1 = ep(1, 1, 5.0);
        let s1e2 = ep(1, 2, 5.0);
        let s1e1_stop = ep(1, 1, 95.0);
        let s1e2_stop = ep(1, 2, 95.0);
        let s1e3_stop = ep(1, 3, 95.0);

        client.scrobble(1, ScrobbleAction::Start, &s1e1).await.unwrap();
        client.scrobble(1, ScrobbleAction::Start, &s1e2).await.unwrap();
        client.scrobble(1, ScrobbleAction::Stop, &s1e1_stop).await.unwrap();
        client.scrobble(1, ScrobbleAction::Stop, &s1e2_stop).await.unwrap();
        client.scrobble(1, ScrobbleAction::Stop, &s1e3_stop).await.unwrap();

        let reqs = captured_queries.lock().unwrap().clone();
        assert_eq!(reqs.len(), 5);
        assert!(reqs[2].contains("allow_rewatch=yes"), "S1E1 stop: {}", reqs[2]);
        assert!(
            reqs[3].contains("allow_rewatch=yes"),
            "S1E1 stop must not clear S1E2 running session: {}",
            reqs[3]
        );
        assert!(
            !reqs[4].contains("allow_rewatch=yes"),
            "unstarted S1E3 stop must not inherit rewatch session: {}",
            reqs[4]
        );

        server.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn running_sessions_prune_expired_and_future_skewed_entries() {
        let mut sessions = HashMap::new();
        let now = 10_000_000i64;
        sessions.insert((1, "expired".to_owned()), now - SIMKL_RUNNING_SESSION_TTL_MS);
        sessions.insert((1, "future".to_owned()), now + 5_000);
        sessions.insert((1, "active".to_owned()), now - 1_000);
        prune_running_sessions(&mut sessions, now);
        assert!(!sessions.contains_key(&(1, "expired".to_owned())));
        assert!(!sessions.contains_key(&(1, "future".to_owned())));
        assert!(sessions.contains_key(&(1, "active".to_owned())));
    }
}
