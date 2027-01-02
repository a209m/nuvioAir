//! Trakt OAuth device-code flow, delta sync, split playback/watched storage, paged reads (`8 MiB`
//! cap + `Semaphore(4)` dropping permit before retry sleep), comments/related/public lists,
//! anime episode mapping, and scrobbling (`8s`/`1.5%` dedup, never suppresses `stop`, `409` soft
//! success, `STOP_AND_RESTART` seek, `95%` optimistic next-up seed).

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nuvio_core::{
    AppStorage, DEFAULT_REQUEST_TIMEOUT, build_http_client, parse_retry_after_ms,
    read_bounded_bytes,
};
use reqwest::{Client, Method, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::trackers::policies::{
    TRACKER_COMPLETION_PERCENT, TRACKER_RESPONSE_MAX_BYTES, is_trakt_next_up_seed,
    should_scrobble_start, tracker_completion_threshold_for,
};
use crate::trackers::types::{
    ExternalIds, ScrobbleAction, ScrobbleEvent, ScrobbleOutcome, SeekScrobblePolicy, TrackerClock,
    TrackerError, TrackerMediaItem, TrackerMediaKind, TrackerScrobbler, TrackingProviderId,
    cache_get_text, cache_set_text, redact_token, system_clock, vault_delete, vault_get_json,
    vault_set_json,
};

pub const TRAKT_DEFAULT_BASE_URL: &str = "https://api.trakt.tv";
pub const TRAKT_API_VERSION: &str = "2";
pub const TRAKT_WATCHED_PAGE_LIMIT: usize = 250;
pub const TRAKT_LIST_PAGE_LIMIT: usize = 1_000;
pub const TRAKT_MAX_PAGES: usize = 1_000;
pub const TRAKT_MAX_CONCURRENT_REQUESTS: usize = 4;
pub const TRAKT_SCROBBLE_DEDUP_INTERVAL_MS: i64 = 8_000;
pub const TRAKT_SCROBBLE_PROGRESS_WINDOW: f64 = 1.5;
pub const TRAKT_OPTIMISTIC_NEXT_UP_WINDOW_MS: i64 = 3 * 60 * 1_000;
pub const TRAKT_MAX_RETRY_DELAY_MS: u64 = 60_000;

const TRAKT_WATCHED_CACHE_NS: &str = "trakt_sync_snapshot";
const TRAKT_PLAYBACK_CACHE_NS: &str = "trakt_sync_playback";
const MAX_WATCHED_ATTEMPTS: usize = 2;
const MAX_STOP_RETRIES: usize = 2;

pub fn trakt_auth_vault_key(profile_id: i64) -> String {
    format!("p{profile_id}:tracker:trakt:auth")
}

#[derive(Clone)]
pub struct TraktConfig {
    pub base_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub app_version: String,
}

impl TraktConfig {
    pub fn new(client_id: impl Into<String>, client_secret: impl Into<String>) -> Self {
        Self {
            base_url: TRAKT_DEFAULT_BASE_URL.to_owned(),
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            app_version: nuvio_core::AppVersionPolicy::VERSION_NAME.to_owned(),
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }
}

impl fmt::Debug for TraktConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TraktConfig")
            .field("base_url", &self.base_url)
            .field("client_id", &self.client_id)
            .field("client_secret", &redact_token(&self.client_secret))
            .field("app_version", &self.app_version)
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraktAuthTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
    pub created_at: u64,
    #[serde(default = "default_token_type")]
    pub token_type: String,
}

fn default_token_type() -> String {
    "bearer".to_owned()
}

impl TraktAuthTokens {
    pub fn needs_refresh(&self, now_epoch_secs: u64) -> bool {
        now_epoch_secs >= self.created_at.saturating_add(self.expires_in).saturating_sub(60)
    }
}

impl fmt::Debug for TraktAuthTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TraktAuthTokens")
            .field("access_token", &redact_token(&self.access_token))
            .field("refresh_token", &redact_token(&self.refresh_token))
            .field("expires_in", &self.expires_in)
            .field("created_at", &self.created_at)
            .field("token_type", &self.token_type)
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct TraktDeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    #[serde(default = "default_device_expires")]
    pub expires_in: u64,
    #[serde(default = "default_device_interval")]
    pub interval: u64,
}

fn default_device_expires() -> u64 {
    600
}

fn default_device_interval() -> u64 {
    5
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraktDevicePollResult {
    Authorized(TraktAuthTokens),
    Pending,
    Expired,
    Denied,
    SlowDown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraktLastActivities {
    pub all: Option<String>,
    pub movies_watched_at: Option<String>,
    pub movies_paused_at: Option<String>,
    pub movies_rated_at: Option<String>,
    pub episodes_watched_at: Option<String>,
    pub episodes_paused_at: Option<String>,
    pub episodes_rated_at: Option<String>,
    pub shows_dropped_at: Option<String>,
    pub shows_hidden_at: Option<String>,
    pub shows_rated_at: Option<String>,
}

impl TraktLastActivities {
    pub fn movies_watched_changed(&self, prev: Option<&Self>) -> bool {
        prev.is_none_or(|p| self.movies_watched_at != p.movies_watched_at)
    }

    pub fn episodes_watched_changed(&self, prev: Option<&Self>) -> bool {
        prev.is_none_or(|p| self.episodes_watched_at != p.episodes_watched_at)
    }

    pub fn playback_changed(&self, prev: Option<&Self>) -> bool {
        prev.is_none_or(|p| {
            self.movies_paused_at != p.movies_paused_at
                || self.episodes_paused_at != p.episodes_paused_at
        })
    }

    pub fn dropped_changed(&self, prev: Option<&Self>) -> bool {
        prev.is_none_or(|p| self.shows_dropped_at != p.shows_dropped_at)
    }

    pub fn ratings_changed(&self, prev: Option<&Self>) -> bool {
        prev.is_none_or(|p| {
            self.movies_rated_at != p.movies_rated_at
                || self.shows_rated_at != p.shows_rated_at
                || self.episodes_rated_at != p.episodes_rated_at
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TraktWatchedSnapshot {
    pub activities: Option<TraktLastActivities>,
    pub movies: Vec<Value>,
    pub shows: Vec<Value>,
    pub dropped_shows: Vec<Value>,
    pub ratings: Vec<Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TraktPlaybackSnapshot {
    pub movies_paused_at: Option<String>,
    pub episodes_paused_at: Option<String>,
    pub items: Vec<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct TraktSyncResult {
    pub watched: TraktWatchedSnapshot,
    pub playback: TraktPlaybackSnapshot,
    pub fetched_watched_movies: bool,
    pub fetched_watched_shows: bool,
    pub fetched_playback: bool,
    pub fetched_dropped: bool,
    pub fetched_ratings: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TraktSeason {
    pub number: i32,
    #[serde(default)]
    pub episodes: Vec<TraktSeasonEpisode>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TraktSeasonEpisode {
    pub season: i32,
    pub number: i32,
    #[serde(default)]
    pub number_abs: Option<i32>,
}

/// Resolves flat absolute anime numbering `(season == 1, abs_ep)` into `(season, episode)`
/// using Trakt's season metadata (`number_abs` first, then sequential main-season offset).
pub fn resolve_anime_episode_mapping(
    seasons: &[TraktSeason],
    requested_season: i32,
    requested_episode: i32,
) -> Option<(i32, i32)> {
    if requested_season != 1 || requested_episode <= 0 {
        return None;
    }
    for s in seasons.iter().filter(|s| s.number > 0) {
        if let Some(ep) = s.episodes.iter().find(|e| e.number_abs == Some(requested_episode)) {
            return Some((ep.season, ep.number));
        }
    }
    let mut main_seasons: Vec<&TraktSeason> = seasons.iter().filter(|s| s.number > 0).collect();
    main_seasons.sort_by_key(|s| s.number);
    let mut remaining = requested_episode;
    for s in main_seasons {
        let count = s.episodes.len() as i32;
        if count <= 0 {
            continue;
        }
        if remaining <= count {
            return Some((s.number, remaining));
        }
        remaining -= count;
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
struct ScrobbleStamp {
    profile_id: i64,
    action: ScrobbleAction,
    item_key: String,
    progress_percent: f64,
    timestamp_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptimisticNextUpSeed {
    pub item_key: String,
    pub created_at_ms: i64,
}

#[derive(Default)]
struct ScrobbleState {
    last_stamp: Option<ScrobbleStamp>,
    last_completed_playback_id: Option<u64>,
    optimistic_next_up: Vec<OptimisticNextUpSeed>,
}

pub struct TraktClient {
    config: TraktConfig,
    http: Client,
    storage: Arc<AppStorage>,
    permits: Arc<Semaphore>,
    refresh_locks: Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>,
    scrobble_state: Mutex<ScrobbleState>,
    clock: TrackerClock,
    stop_retry_base_ms: u64,
}

impl TraktClient {
    pub fn new(config: TraktConfig, storage: Arc<AppStorage>) -> Result<Self, TrackerError> {
        let http = build_http_client(false, DEFAULT_REQUEST_TIMEOUT)?;
        Ok(Self::with_http_client(http, config, storage))
    }

    pub fn with_http_client(http: Client, config: TraktConfig, storage: Arc<AppStorage>) -> Self {
        Self {
            config,
            http,
            storage,
            permits: Arc::new(Semaphore::new(TRAKT_MAX_CONCURRENT_REQUESTS)),
            refresh_locks: Mutex::new(HashMap::new()),
            scrobble_state: Mutex::new(ScrobbleState::default()),
            clock: system_clock(),
            stop_retry_base_ms: 1_500,
        }
    }

    pub fn with_clock(mut self, clock: TrackerClock) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_stop_retry_base_ms(mut self, base_ms: u64) -> Self {
        self.stop_retry_base_ms = base_ms;
        self
    }

    pub async fn load_tokens(&self, profile_id: i64) -> Result<Option<TraktAuthTokens>, TrackerError> {
        vault_get_json(&self.storage, trakt_auth_vault_key(profile_id)).await
    }

    pub async fn save_tokens(
        &self,
        profile_id: i64,
        tokens: &TraktAuthTokens,
    ) -> Result<(), TrackerError> {
        vault_set_json(&self.storage, trakt_auth_vault_key(profile_id), tokens).await
    }

    pub async fn clear_tokens(&self, profile_id: i64) -> Result<(), TrackerError> {
        vault_delete(&self.storage, trakt_auth_vault_key(profile_id)).await
    }

    pub async fn request_device_code(&self) -> Result<TraktDeviceCode, TrackerError> {
        let url = format!("{}/oauth/device/code", self.config.base_url);
        let resp = self
            .http
            .post(url)
            .header("trakt-api-version", TRAKT_API_VERSION)
            .header("trakt-api-key", &self.config.client_id)
            .json(&json!({ "client_id": self.config.client_id }))
            .send()
            .await
            .map_err(|e| TrackerError::Network(e.to_string()))?;
        let status = resp.status();
        let bytes = read_bounded_bytes(resp, TRACKER_RESPONSE_MAX_BYTES).await?;
        if !status.is_success() {
            return Err(TrackerError::Http {
                status: status.as_u16(),
                message: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }
        serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    pub async fn poll_device_token(
        &self,
        profile_id: i64,
        device_code: &str,
    ) -> Result<TraktDevicePollResult, TrackerError> {
        let url = format!("{}/oauth/device/token", self.config.base_url);
        let resp = self
            .http
            .post(url)
            .header("trakt-api-version", TRAKT_API_VERSION)
            .header("trakt-api-key", &self.config.client_id)
            .json(&json!({
                "code": device_code,
                "client_id": self.config.client_id,
                "client_secret": self.config.client_secret,
            }))
            .send()
            .await
            .map_err(|e| TrackerError::Network(e.to_string()))?;
        let status = resp.status();
        let bytes = read_bounded_bytes(resp, TRACKER_RESPONSE_MAX_BYTES).await?;
        match status.as_u16() {
            200..=299 => {
                let tokens: TraktAuthTokens =
                    serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))?;
                self.save_tokens(profile_id, &tokens).await?;
                Ok(TraktDevicePollResult::Authorized(tokens))
            }
            400 => Ok(TraktDevicePollResult::Pending),
            410 => Ok(TraktDevicePollResult::Expired),
            418 => Ok(TraktDevicePollResult::Denied),
            429 => Ok(TraktDevicePollResult::SlowDown),
            code => Err(TrackerError::Http {
                status: code,
                message: String::from_utf8_lossy(&bytes).into_owned(),
            }),
        }
    }

    pub async fn refresh_token(&self, profile_id: i64) -> Result<TraktAuthTokens, TrackerError> {
        let initial = self.load_tokens(profile_id).await?;
        let profile_lock = {
            let mut locks = self.refresh_locks.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(locks.entry(profile_id).or_default())
        };
        let _refresh_guard = profile_lock.lock().await;
        let current = self
            .load_tokens(profile_id)
            .await?
            .ok_or(TrackerError::NotAuthenticated)?;
        if let Some(prev) = initial.as_ref()
            && current.refresh_token != prev.refresh_token
        {
            return Ok(current);
        }
        let url = format!("{}/oauth/token", self.config.base_url);
        let resp = self
            .http
            .post(url)
            .header("trakt-api-version", TRAKT_API_VERSION)
            .header("trakt-api-key", &self.config.client_id)
            .json(&json!({
                "refresh_token": current.refresh_token,
                "client_id": self.config.client_id,
                "client_secret": self.config.client_secret,
                "grant_type": "refresh_token",
            }))
            .send()
            .await
            .map_err(|e| TrackerError::Network(e.to_string()))?;
        let status = resp.status();
        let bytes = read_bounded_bytes(resp, TRACKER_RESPONSE_MAX_BYTES).await?;
        if status == StatusCode::BAD_REQUEST {
            let _ = self.clear_tokens(profile_id).await;
            return Err(TrackerError::Unauthorized);
        }
        if !status.is_success() {
            return Err(TrackerError::Http {
                status: status.as_u16(),
                message: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }
        let tokens: TraktAuthTokens =
            serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))?;
        self.save_tokens(profile_id, &tokens).await?;
        Ok(tokens)
    }

    pub async fn revoke_token(&self, profile_id: i64) -> Result<(), TrackerError> {
        if let Some(tokens) = self.load_tokens(profile_id).await? {
            let url = format!("{}/oauth/revoke", self.config.base_url);
            let _ = self
                .http
                .post(url)
                .header("trakt-api-version", TRAKT_API_VERSION)
                .header("trakt-api-key", &self.config.client_id)
                .json(&json!({
                    "token": tokens.access_token,
                    "client_id": self.config.client_id,
                    "client_secret": self.config.client_secret,
                }))
                .send()
                .await;
        }
        self.clear_tokens(profile_id).await
    }

    pub async fn fetch_last_activities(
        &self,
        profile_id: i64,
    ) -> Result<TraktLastActivities, TrackerError> {
        let url = format!("{}/sync/last_activities", self.config.base_url);
        let (_, bytes) = self.get_with_permit_authed(profile_id, &url).await?;
        let raw: Value =
            serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))?;
        Ok(parse_last_activities(&raw))
    }

    pub async fn load_watched_snapshot(
        &self,
        profile_id: i64,
    ) -> Result<Option<TraktWatchedSnapshot>, TrackerError> {
        let key = format!("p{profile_id}");
        match cache_get_text(&self.storage, TRAKT_WATCHED_CACHE_NS, key).await? {
            Some(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| TrackerError::Decode(e.to_string())),
            None => Ok(None),
        }
    }

    pub async fn load_playback_snapshot(
        &self,
        profile_id: i64,
    ) -> Result<Option<TraktPlaybackSnapshot>, TrackerError> {
        let key = format!("p{profile_id}");
        match cache_get_text(&self.storage, TRAKT_PLAYBACK_CACHE_NS, key).await? {
            Some(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| TrackerError::Decode(e.to_string())),
            None => Ok(None),
        }
    }

    /// Runs `last_activities`-driven delta sync with split watched/playback persistence.
    pub async fn delta_sync(&self, profile_id: i64) -> Result<TraktSyncResult, TrackerError> {
        let _ = self.require_access_token(profile_id).await?;
        let activities = self.fetch_last_activities(profile_id).await?;
        let mut watched = self.load_watched_snapshot(profile_id).await?.unwrap_or_default();
        let mut playback = self.load_playback_snapshot(profile_id).await?.unwrap_or_default();
        let prev = watched.activities.clone();
        let prev_ref = prev.as_ref();

        let mut res = TraktSyncResult {
            watched: watched.clone(),
            playback: playback.clone(),
            fetched_watched_movies: false,
            fetched_watched_shows: false,
            fetched_playback: false,
            fetched_dropped: false,
            fetched_ratings: false,
        };

        let mut watched_dirty = prev_ref.is_none();
        if activities.movies_watched_changed(prev_ref) {
            watched.movies = self
                .fetch_paged_values_authed(profile_id, "/sync/watched/movies", TRAKT_WATCHED_PAGE_LIMIT, Some("extended=full"))
                .await?;
            res.fetched_watched_movies = true;
            watched_dirty = true;
        }
        if activities.episodes_watched_changed(prev_ref) {
            watched.shows = self
                .fetch_paged_values_authed(
                    profile_id,
                    "/sync/watched/shows",
                    TRAKT_WATCHED_PAGE_LIMIT,
                    Some("extended=full,progress"),
                )
                .await?;
            res.fetched_watched_shows = true;
            watched_dirty = true;
        }
        if activities.dropped_changed(prev_ref) {
            watched.dropped_shows = self
                .fetch_paged_values_authed(profile_id, "/users/hidden/dropped", TRAKT_WATCHED_PAGE_LIMIT, Some("type=show"))
                .await?;
            res.fetched_dropped = true;
            watched_dirty = true;
        }
        if activities.ratings_changed(prev_ref) {
            let mut ratings = Vec::new();
            for kind in ["movies", "shows", "episodes"] {
                let path = format!("/sync/ratings/{kind}");
                ratings.extend(
                    self.fetch_paged_values_authed(profile_id, &path, TRAKT_WATCHED_PAGE_LIMIT, None)
                        .await?,
                );
            }
            watched.ratings = ratings;
            res.fetched_ratings = true;
            watched_dirty = true;
        }
        if watched_dirty {
            watched.activities = Some(activities.clone());
            let json_str = serde_json::to_string(&watched).map_err(|e| TrackerError::Decode(e.to_string()))?;
            cache_set_text(&self.storage, TRAKT_WATCHED_CACHE_NS, format!("p{profile_id}"), json_str, None).await?;
        }

        if activities.playback_changed(prev_ref)
            || playback.movies_paused_at != activities.movies_paused_at
            || playback.episodes_paused_at != activities.episodes_paused_at
        {
            let mut items = Vec::new();
            for kind in ["movies", "episodes"] {
                let path = format!("/sync/playback/{kind}");
                items.extend(
                    self.fetch_paged_values_authed(profile_id, &path, TRAKT_WATCHED_PAGE_LIMIT, None)
                        .await?,
                );
            }
            playback = TraktPlaybackSnapshot {
                movies_paused_at: activities.movies_paused_at.clone(),
                episodes_paused_at: activities.episodes_paused_at.clone(),
                items,
            };
            let json_str = serde_json::to_string(&playback).map_err(|e| TrackerError::Decode(e.to_string()))?;
            cache_set_text(&self.storage, TRAKT_PLAYBACK_CACHE_NS, format!("p{profile_id}"), json_str, None).await?;
            res.fetched_playback = true;
        }

        res.watched = watched;
        res.playback = playback;
        Ok(res)
    }

    pub async fn fetch_watchlist(
        &self,
        profile_id: i64,
        media_type: &str,
    ) -> Result<Vec<Value>, TrackerError> {
        let path = format!("/users/me/watchlist/{media_type}/rank");
        self.fetch_paged_values_authed(profile_id, &path, TRAKT_LIST_PAGE_LIMIT, Some("extended=full,images"))
            .await
    }

    pub async fn fetch_comments(
        &self,
        profile_id: i64,
        media_type: &str,
        id: &str,
        page: usize,
        limit: usize,
    ) -> Result<Vec<Value>, TrackerError> {
        if matches!(media_type, "" | "." | "..")
            || media_type.contains(['/', '\\'])
            || matches!(id, "" | "." | "..")
            || id.contains(['/', '\\'])
        {
            return Err(TrackerError::InvalidInput(
                "invalid Trakt media type or identifier".to_owned(),
            ));
        }
        let _token = self.require_access_token(profile_id).await?;
        let mut parsed = url::Url::parse(&self.config.base_url)
            .map_err(|e| TrackerError::InvalidInput(format!("invalid Trakt base URL: {e}")))?;
        {
            let mut segs = parsed
                .path_segments_mut()
                .map_err(|_| TrackerError::InvalidInput("invalid Trakt base URL".to_owned()))?;
            segs.pop_if_empty();
            segs.push(media_type);
            segs.push(id);
            segs.push("comments");
            segs.push("likes");
        }
        {
            let mut pairs = parsed.query_pairs_mut();
            pairs.append_pair("page", &page.to_string());
            pairs.append_pair("limit", &limit.to_string());
        }
        let (_, bytes) = self.get_with_permit_authed(profile_id, parsed.as_str()).await?;
        serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    pub async fn fetch_related(
        &self,
        profile_id: i64,
        media_type: &str,
        id: &str,
    ) -> Result<Vec<Value>, TrackerError> {
        if matches!(media_type, "" | "." | "..")
            || media_type.contains(['/', '\\'])
            || matches!(id, "" | "." | "..")
            || id.contains(['/', '\\'])
        {
            return Err(TrackerError::InvalidInput(
                "invalid Trakt media type or identifier".to_owned(),
            ));
        }
        let mut parsed = url::Url::parse(&self.config.base_url)
            .map_err(|e| TrackerError::InvalidInput(format!("invalid Trakt base URL: {e}")))?;
        {
            let mut segs = parsed
                .path_segments_mut()
                .map_err(|_| TrackerError::InvalidInput("invalid Trakt base URL".to_owned()))?;
            segs.pop_if_empty();
            segs.push(media_type);
            segs.push(id);
            segs.push("related");
        }
        parsed
            .query_pairs_mut()
            .append_pair("extended", "full,images");
        let (_, bytes) = self.get_with_permit_authed(profile_id, parsed.as_str()).await?;
        serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    pub async fn fetch_public_list_items(
        &self,
        profile_id: i64,
        list_id: &str,
        item_type: &str,
        page: usize,
        limit: usize,
        sort_by: Option<&str>,
        sort_how: Option<&str>,
    ) -> Result<Vec<Value>, TrackerError> {
        let mut parsed = url::Url::parse(&self.config.base_url)
            .map_err(|e| TrackerError::InvalidInput(format!("invalid Trakt base URL: {e}")))?;
        {
            let mut segs = parsed
                .path_segments_mut()
                .map_err(|_| TrackerError::InvalidInput("invalid Trakt base URL".to_owned()))?;
            segs.push("lists");
            segs.push(list_id);
            segs.push("items");
            segs.push(item_type);
        }
        {
            let mut pairs = parsed.query_pairs_mut();
            pairs.append_pair("extended", "full,images");
            pairs.append_pair("page", &page.to_string());
            pairs.append_pair("limit", &limit.to_string());
            if let Some(sb) = sort_by {
                pairs.append_pair("sort_by", sb);
            }
            if let Some(sh) = sort_how {
                pairs.append_pair("sort_how", sh);
            }
        }
        let (_, bytes) = self.get_with_permit_authed(profile_id, parsed.as_str()).await?;
        serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    pub async fn fetch_show_seasons(
        &self,
        profile_id: i64,
        id: &str,
    ) -> Result<Vec<TraktSeason>, TrackerError> {
        let mut parsed = url::Url::parse(&self.config.base_url)
            .map_err(|e| TrackerError::InvalidInput(format!("invalid Trakt base URL: {e}")))?;
        {
            let mut segs = parsed
                .path_segments_mut()
                .map_err(|_| TrackerError::InvalidInput("invalid Trakt base URL".to_owned()))?;
            segs.push("shows");
            segs.push(id);
            segs.push("seasons");
        }
        parsed
            .query_pairs_mut()
            .append_pair("extended", "full,episodes");
        let (_, bytes) = self.get_with_permit_authed(profile_id, parsed.as_str()).await?;
        serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))
    }

    pub async fn fetch_paged_values(
        &self,
        path: &str,
        limit: usize,
        extra_query: Option<&str>,
        access_token: &str,
    ) -> Result<Vec<Value>, TrackerError> {
        let first_url = self.page_url(path, limit, extra_query, 1);
        let (page_count, first_bytes) = self.get_with_permit(&first_url, access_token).await?;
        let first_items: Vec<Value> =
            serde_json::from_slice(&first_bytes).map_err(|e| TrackerError::Decode(e.to_string()))?;
        if first_items.is_empty() {
            return Ok(first_items);
        }
        let Some(total_pages) = page_count else {
            let mut items = first_items;
            let mut page = 1usize;
            let mut last_len = items.len();
            while last_len >= limit {
                page += 1;
                if page > TRAKT_MAX_PAGES {
                    return Err(TrackerError::InvalidInput(format!(
                        "Trakt pagination exceeded {TRAKT_MAX_PAGES} pages"
                    )));
                }
                let url = self.page_url(path, limit, extra_query, page);
                let (_, bytes) = self.get_with_permit(&url, access_token).await?;
                let batch: Vec<Value> =
                    serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))?;
                last_len = batch.len();
                items.extend(batch);
            }
            return Ok(items);
        };
        if total_pages > TRAKT_MAX_PAGES {
            return Err(TrackerError::InvalidInput(format!(
                "Trakt pagination exceeded {TRAKT_MAX_PAGES} pages"
            )));
        }
        if total_pages <= 1 {
            return Ok(first_items);
        }
        let mut items = first_items;
        let mut handles = Vec::with_capacity(total_pages - 1);
        for page in 2..=total_pages {
            let url = self.page_url(path, limit, extra_query, page);
            let client = self.http.clone();
            let permits = Arc::clone(&self.permits);
            let api_key = self.config.client_id.clone();
            let bearer = access_token.to_owned();
            handles.push(tokio::spawn(async move {
                get_with_permit_raw(&client, &permits, &url, &api_key, &bearer).await
            }));
        }
        for handle in handles {
            let (_, bytes) = handle
                .await
                .map_err(|e| TrackerError::Network(format!("paged task join error: {e}")))??;
            let batch: Vec<Value> =
                serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))?;
            items.extend(batch);
        }
        Ok(items)
    }

    /// `STOP_AND_RESTART` seek strategy: sends `stop` at `old_progress_percent`, then `start` at
    /// `new_progress_percent` (skipping `start` when duration `< 121_000 ms` or new pos `>= 80%`).
    pub async fn scrobble_seek(
        &self,
        profile_id: i64,
        event: &ScrobbleEvent,
        old_progress_percent: f64,
        new_progress_percent: f64,
    ) -> Result<(ScrobbleOutcome, ScrobbleOutcome), TrackerError> {
        let stop_event = ScrobbleEvent {
            progress_percent: old_progress_percent,
            ..event.clone()
        };
        let start_event = ScrobbleEvent {
            progress_percent: new_progress_percent,
            ..event.clone()
        };
        let stop_res = self
            .scrobble_inner(profile_id, ScrobbleAction::Stop, &stop_event)
            .await?;
        let start_res = self
            .scrobble_inner(profile_id, ScrobbleAction::Start, &start_event)
            .await?;
        Ok((stop_res, start_res))
    }

    /// Returns active optimistic next-up seeds created within the 3-minute window (`>= 95%`).
    pub fn active_optimistic_next_up_seeds(&self) -> Vec<OptimisticNextUpSeed> {
        let now = (self.clock)();
        let mut guard = self.scrobble_state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .optimistic_next_up
            .retain(|s| now.saturating_sub(s.created_at_ms) <= TRAKT_OPTIMISTIC_NEXT_UP_WINDOW_MS);
        guard.optimistic_next_up.clone()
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
        if !event.item.ids.has_any_id() {
            return Ok(ScrobbleOutcome::skipped("missing_external_ids"));
        }
        let progress = event.progress_percent.clamp(0.0, 100.0);
        if action == ScrobbleAction::Start && progress >= TRACKER_COMPLETION_PERCENT {
            return Ok(ScrobbleOutcome::skipped("above_completion_bar_on_start"));
        }

        let mut token = self.require_access_token(profile_id).await?;
        let item_key = event.item.item_key();
        let now = (self.clock)();
        let completes_playback =
            action == ScrobbleAction::Stop && progress >= TRACKER_COMPLETION_PERCENT;

        // Dedup check: NEVER suppress terminal `Stop` due to interval/window dedup!
        {
            let guard = self.scrobble_state.lock().unwrap_or_else(|e| e.into_inner());
            if completes_playback
                && event.playback_id != 0
                && guard.last_completed_playback_id == Some(event.playback_id)
            {
                return Ok(ScrobbleOutcome::skipped("duplicate_completion_playback_id"));
            }
            if action != ScrobbleAction::Stop
                && let Some(last) = &guard.last_stamp
                && last.profile_id == profile_id
                && last.action == action
                && last.item_key == item_key
                && now.saturating_sub(last.timestamp_ms) < TRAKT_SCROBBLE_DEDUP_INTERVAL_MS
                && (last.progress_percent - progress).abs() <= TRAKT_SCROBBLE_PROGRESS_WINDOW
            {
                return Ok(ScrobbleOutcome::skipped("dedup_window"));
            }
        }

        let url = format!("{}/scrobble/{}", self.config.base_url, action.wire_value());
        let body = build_trakt_scrobble_body(&event.item, progress, &self.config.app_version);
        let max_attempts = if action == ScrobbleAction::Stop {
            MAX_STOP_RETRIES + 1
        } else {
            1
        };

        let soft_success;
        let server_action;
        let mut attempt = 1usize;
        let mut refreshed_on_401 = false;
        loop {
            let resp = self
                .http
                .post(&url)
                .header("Accept", "application/json")
                .header("trakt-api-version", TRAKT_API_VERSION)
                .header("trakt-api-key", &self.config.client_id)
                .bearer_auth(&token)
                .json(&body)
                .send()
                .await;
            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    if attempt < max_attempts {
                        tokio::time::sleep(Duration::from_millis(
                            self.stop_retry_base_ms.saturating_mul(attempt as u64),
                        ))
                        .await;
                        attempt += 1;
                        continue;
                    }
                    return Err(TrackerError::Network(e.to_string()));
                }
            };
            let status = resp.status();
            let bytes = read_bounded_bytes(resp, TRACKER_RESPONSE_MAX_BYTES).await?;
            if status == StatusCode::UNAUTHORIZED {
                if !refreshed_on_401 {
                    token = self.refresh_after_unauthorized(profile_id, &token).await?;
                    refreshed_on_401 = true;
                    continue;
                }
                return Err(TrackerError::Unauthorized);
            }
            if status.is_success() || (status == StatusCode::CONFLICT && action == ScrobbleAction::Stop) {
                soft_success = status == StatusCode::CONFLICT;
                server_action = serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .and_then(|v| v.get("action").and_then(Value::as_str).map(str::to_owned));
                break;
            }
            if status.is_server_error() && attempt < max_attempts {
                let delay_ms = if matches!(status.as_u16(), 502..=504) {
                    self.stop_retry_base_ms.max(1).saturating_mul(3)
                } else {
                    self.stop_retry_base_ms.saturating_mul(attempt as u64)
                };
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                attempt += 1;
                continue;
            }
            return Err(TrackerError::Http {
                status: status.as_u16(),
                message: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }

        let mut guard = self.scrobble_state.lock().unwrap_or_else(|e| e.into_inner());
        guard.last_stamp = Some(ScrobbleStamp {
            profile_id,
            action,
            item_key: item_key.clone(),
            progress_percent: progress,
            timestamp_ms: now,
        });
        if completes_playback && event.playback_id != 0 {
            guard.last_completed_playback_id = Some(event.playback_id);
        }
        if is_trakt_next_up_seed(progress) {
            guard
                .optimistic_next_up
                .retain(|s| now.saturating_sub(s.created_at_ms) < TRAKT_OPTIMISTIC_NEXT_UP_WINDOW_MS);
            guard.optimistic_next_up.push(OptimisticNextUpSeed {
                item_key,
                created_at_ms: now,
            });
        }

        Ok(ScrobbleOutcome {
            sent: true,
            soft_success,
            server_action,
            skipped_reason: None,
            pro_required: false,
        })
    }

    async fn require_access_token(&self, profile_id: i64) -> Result<String, TrackerError> {
        let tokens = self
            .load_tokens(profile_id)
            .await?
            .ok_or(TrackerError::NotAuthenticated)?;
        if tokens.access_token.trim().is_empty() {
            return Err(TrackerError::NotAuthenticated);
        }
        let now_secs = ((self.clock)() / 1_000).max(0) as u64;
        if tokens.expires_in > 0
            && !tokens.refresh_token.trim().is_empty()
            && tokens.needs_refresh(now_secs)
        {
            return Ok(self.refresh_token(profile_id).await?.access_token);
        }
        Ok(tokens.access_token)
    }

    async fn refresh_after_unauthorized(
        &self,
        profile_id: i64,
        failed_token: &str,
    ) -> Result<String, TrackerError> {
        let current = self
            .load_tokens(profile_id)
            .await?
            .ok_or(TrackerError::Unauthorized)?;
        if !current.access_token.trim().is_empty() && current.access_token != failed_token {
            return Ok(current.access_token);
        }
        if current.refresh_token.trim().is_empty() {
            return Err(TrackerError::Unauthorized);
        }
        Ok(self.refresh_token(profile_id).await?.access_token)
    }

    async fn get_with_permit_authed(
        &self,
        profile_id: i64,
        url: &str,
    ) -> Result<(Option<usize>, Vec<u8>), TrackerError> {
        let token = self.require_access_token(profile_id).await?;
        match self.get_with_permit(url, &token).await {
            Err(TrackerError::Unauthorized) => {
                let refreshed = self.refresh_after_unauthorized(profile_id, &token).await?;
                self.get_with_permit(url, &refreshed).await
            }
            other => other,
        }
    }

    async fn fetch_paged_values_authed(
        &self,
        profile_id: i64,
        path: &str,
        limit: usize,
        extra_query: Option<&str>,
    ) -> Result<Vec<Value>, TrackerError> {
        let token = self.require_access_token(profile_id).await?;
        match self
            .fetch_paged_values(path, limit, extra_query, &token)
            .await
        {
            Err(TrackerError::Unauthorized) => {
                let refreshed = self.refresh_after_unauthorized(profile_id, &token).await?;
                self.fetch_paged_values(path, limit, extra_query, &refreshed)
                    .await
            }
            other => other,
        }
    }

    fn page_url(&self, path: &str, limit: usize, extra_query: Option<&str>, page: usize) -> String {
        let mut url = format!("{}{path}?page={page}&limit={limit}", self.config.base_url);
        if let Some(q) = extra_query
            && !q.is_empty()
        {
            url.push('&');
            url.push_str(q);
        }
        url
    }

    async fn get_with_permit(
        &self,
        url: &str,
        access_token: &str,
    ) -> Result<(Option<usize>, Vec<u8>), TrackerError> {
        get_with_permit_raw(&self.http, &self.permits, url, &self.config.client_id, access_token)
            .await
    }
}

impl TrackerScrobbler for TraktClient {
    fn provider_id(&self) -> TrackingProviderId {
        TrackingProviderId::Trakt
    }

    fn seek_policy(&self) -> SeekScrobblePolicy {
        SeekScrobblePolicy::StopAndRestart
    }

    fn completion_threshold_percent(&self, duration_ms: i64, outro_start_ms: Option<i64>) -> f64 {
        tracker_completion_threshold_for(TRACKER_COMPLETION_PERCENT, duration_ms, outro_start_ms)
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

/// Acquires `Semaphore` strictly around the HTTP send + bounded body read,
/// explicitly **dropping the permit BEFORE any retry sleep**.
async fn get_with_permit_raw(
    client: &Client,
    permits: &Semaphore,
    url: &str,
    api_key: &str,
    access_token: &str,
) -> Result<(Option<usize>, Vec<u8>), TrackerError> {
    for attempt in 0..MAX_WATCHED_ATTEMPTS {
        let permit = permits
            .acquire()
            .await
            .map_err(|_| TrackerError::Network("semaphore closed".to_owned()))?;
        let outcome = send_trakt_get_once(client, url, api_key, access_token).await;
        // Drop semaphore permit BEFORE any retry sleep so sleeping tasks never starve live calls.
        drop(permit);

        match outcome {
            Ok((status, page_count, retry_after_ms, bytes)) => {
                if status.is_success() {
                    return Ok((page_count, bytes));
                }
                if status == StatusCode::UNAUTHORIZED {
                    return Err(TrackerError::Unauthorized);
                }
                let retryable = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
                if !retryable || attempt == MAX_WATCHED_ATTEMPTS - 1 {
                    return Err(if status == StatusCode::TOO_MANY_REQUESTS {
                        TrackerError::RateLimited {
                            retry_after_ms,
                            quota_code: None,
                        }
                    } else {
                        TrackerError::Http {
                            status: status.as_u16(),
                            message: String::from_utf8_lossy(&bytes).into_owned(),
                        }
                    });
                }
                let delay_ms = retry_after_ms
                    .unwrap_or_else(|| 1_000u64 << attempt.min(5))
                    .min(TRAKT_MAX_RETRY_DELAY_MS);
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            Err(err) => return Err(err),
        }
    }
    Err(TrackerError::Network("Trakt GET retry loop exhausted".to_owned()))
}

async fn send_trakt_get_once(
    client: &Client,
    url: &str,
    api_key: &str,
    access_token: &str,
) -> Result<(StatusCode, Option<usize>, Option<u64>, Vec<u8>), TrackerError> {
    let resp: Response = client
        .request(Method::GET, url)
        .header("Accept", "application/json")
        .header("trakt-api-version", TRAKT_API_VERSION)
        .header("trakt-api-key", api_key)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| TrackerError::Network(e.to_string()))?;
    let status = resp.status();
    let page_count = resp
        .headers()
        .get("x-pagination-page-count")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .and_then(|s| s.trim().parse::<usize>().ok());
    let retry_after_ms = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| parse_retry_after_ms(s, std::time::SystemTime::now()));
    let bytes = read_bounded_bytes(resp, TRACKER_RESPONSE_MAX_BYTES).await?;
    Ok((status, page_count, retry_after_ms, bytes))
}

fn parse_last_activities(v: &Value) -> TraktLastActivities {
    let s = |group: &str, key: &str| {
        v.get(group)
            .and_then(|g| g.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    TraktLastActivities {
        all: v.get("all").and_then(Value::as_str).map(str::to_owned),
        movies_watched_at: s("movies", "watched_at"),
        movies_paused_at: s("movies", "paused_at"),
        movies_rated_at: s("movies", "rated_at"),
        episodes_watched_at: s("episodes", "watched_at"),
        episodes_paused_at: s("episodes", "paused_at"),
        episodes_rated_at: s("episodes", "rated_at"),
        shows_dropped_at: s("shows", "dropped_at"),
        shows_hidden_at: s("shows", "hidden_at"),
        shows_rated_at: s("shows", "rated_at"),
    }
}

fn trakt_ids_json(ids: &ExternalIds) -> Value {
    let mut obj = serde_json::Map::new();
    if let Some(t) = ids.trakt {
        obj.insert("trakt".to_owned(), json!(t));
    }
    if let Some(imdb) = &ids.imdb
        && !imdb.is_empty()
    {
        obj.insert("imdb".to_owned(), json!(imdb));
    }
    if let Some(tmdb) = ids.tmdb {
        obj.insert("tmdb".to_owned(), json!(tmdb));
    }
    Value::Object(obj)
}

fn build_trakt_scrobble_body(item: &TrackerMediaItem, progress: f64, app_version: &str) -> Value {
    match item.kind {
        TrackerMediaKind::Movie => json!({
            "movie": {
                "title": item.title,
                "year": item.year,
                "ids": trakt_ids_json(&item.ids),
            },
            "progress": progress,
            "app_version": app_version,
        }),
        TrackerMediaKind::Episode => json!({
            "show": {
                "title": item.title,
                "year": item.year,
                "ids": trakt_ids_json(&item.ids),
            },
            "episode": {
                "title": item.episode_title,
                "season": item.season,
                "number": item.episode,
            },
            "progress": progress,
            "app_version": app_version,
        }),
    }
}
