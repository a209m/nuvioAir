//! MDBList tracker sync, scrobble v2 (`app_name = "NuvioMobile"`), watchlist/history/ratings,
//! and 30-day persisted scrobble journal in SQLite `local_caches` (auto-pruned on write & load).

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use nuvio_core::{
    AppStorage, DEFAULT_REQUEST_TIMEOUT, MDBLIST_SCROBBLE_APP_NAME, build_http_client,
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
    ScrobbleAction, ScrobbleEvent, ScrobbleOutcome, SeekScrobblePolicy, TrackerClock,
    TrackerError, TrackerMediaItem, TrackerMediaKind, TrackerScrobbler, TrackingProviderId,
    cache_get_text, cache_set_text, redact_token, system_clock, vault_delete, vault_get_json,
    vault_set_json,
};

pub const MDBLIST_DEFAULT_BASE_URL: &str = "https://api.mdblist.com";
pub const MDBLIST_JOURNAL_RETENTION_DAYS: i64 = 30;
pub const MDBLIST_JOURNAL_RETENTION_MS: i64 = MDBLIST_JOURNAL_RETENTION_DAYS * 24 * 3600 * 1_000;
pub const MDBLIST_JOURNAL_CACHE_NS: &str = "mdblist_scrobble_journal";

pub fn mdblist_auth_vault_key(profile_id: i64) -> String {
    format!("p{profile_id}:tracker:mdblist:auth")
}

#[derive(Clone)]
pub struct MdbListConfig {
    pub base_url: String,
    pub app_version: String,
    pub watched_threshold_percent: i32,
}

impl MdbListConfig {
    pub fn new() -> Self {
        Self {
            base_url: MDBLIST_DEFAULT_BASE_URL.to_owned(),
            app_version: nuvio_core::AppVersionPolicy::VERSION_NAME.to_owned(),
            watched_threshold_percent: TRACKER_COMPLETION_PERCENT as i32,
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }
}

impl Default for MdbListConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MdbListConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MdbListConfig")
            .field("base_url", &self.base_url)
            .field("app_version", &self.app_version)
            .field("watched_threshold_percent", &self.watched_threshold_percent)
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MdbListAuthTokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
}

impl fmt::Debug for MdbListAuthTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MdbListAuthTokens")
            .field("access_token", &redact_token(&self.access_token))
            .field(
                "refresh_token",
                &self.refresh_token.as_deref().map(redact_token),
            )
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MdbListJournalEntry {
    pub item_key: String,
    pub content_id: String,
    pub action: ScrobbleAction,
    pub progress_percent: f64,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub server_action: Option<String>,
    pub timestamp_ms: i64,
}

pub struct MdbListClient {
    config: MdbListConfig,
    http: Client,
    storage: Arc<AppStorage>,
    journal_mutex: tokio::sync::Mutex<()>,
    clock: TrackerClock,
}

impl MdbListClient {
    pub fn new(config: MdbListConfig, storage: Arc<AppStorage>) -> Result<Self, TrackerError> {
        let http = build_http_client(false, DEFAULT_REQUEST_TIMEOUT)?;
        Ok(Self::with_http_client(http, config, storage))
    }

    pub fn with_http_client(http: Client, config: MdbListConfig, storage: Arc<AppStorage>) -> Self {
        Self {
            config,
            http,
            storage,
            journal_mutex: tokio::sync::Mutex::new(()),
            clock: system_clock(),
        }
    }

    pub fn with_clock(mut self, clock: TrackerClock) -> Self {
        self.clock = clock;
        self
    }

    pub async fn load_tokens(
        &self,
        profile_id: i64,
    ) -> Result<Option<MdbListAuthTokens>, TrackerError> {
        vault_get_json(&self.storage, mdblist_auth_vault_key(profile_id)).await
    }

    pub async fn save_tokens(
        &self,
        profile_id: i64,
        tokens: &MdbListAuthTokens,
    ) -> Result<(), TrackerError> {
        vault_set_json(&self.storage, mdblist_auth_vault_key(profile_id), tokens).await
    }

    pub async fn clear_tokens(&self, profile_id: i64) -> Result<(), TrackerError> {
        vault_delete(&self.storage, mdblist_auth_vault_key(profile_id)).await
    }

    pub async fn fetch_last_activities(&self, profile_id: i64) -> Result<Value, TrackerError> {
        self.request_json(profile_id, Method::GET, "/sync/last_activities", None, false)
            .await
            .map(|(_, v)| v)
    }

    pub async fn fetch_watched(&self, profile_id: i64) -> Result<Value, TrackerError> {
        self.request_json(
            profile_id,
            Method::GET,
            "/sync/watched?append_to_response=poster",
            None,
            false,
        )
        .await
        .map(|(_, v)| v)
    }

    pub async fn fetch_sync_journal(
        &self,
        profile_id: i64,
        since: &str,
    ) -> Result<(bool, Value), TrackerError> {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("since", since);
        let path = format!("/sync/journal?{}", query.finish());
        self.request_json(profile_id, Method::GET, &path, None, true)
            .await
    }

    pub async fn fetch_playback(&self, profile_id: i64) -> Result<Value, TrackerError> {
        self.request_json(profile_id, Method::GET, "/sync/playback", None, false)
            .await
            .map(|(_, v)| v)
    }

    pub async fn fetch_user_lists(&self, profile_id: i64) -> Result<Value, TrackerError> {
        self.request_json(
            profile_id,
            Method::GET,
            "/lists/user?unified=false",
            None,
            false,
        )
        .await
        .map(|(_, v)| v)
    }

    pub async fn add_user_list(&self, profile_id: i64, payload: &Value) -> Result<Value, TrackerError> {
        self.request_json(profile_id, Method::POST, "/lists/user/add", Some(payload), false)
            .await
            .map(|(_, v)| v)
    }

    pub async fn fetch_ratings(&self, profile_id: i64) -> Result<Value, TrackerError> {
        self.request_json(profile_id, Method::GET, "/sync/ratings", None, false)
            .await
            .map(|(_, v)| v)
    }

    pub async fn set_ratings(&self, profile_id: i64, payload: &Value) -> Result<Value, TrackerError> {
        self.request_json(profile_id, Method::POST, "/sync/ratings", Some(payload), false)
            .await
            .map(|(_, v)| v)
    }

    pub async fn add_watched(&self, profile_id: i64, payload: &Value) -> Result<Value, TrackerError> {
        self.request_json(profile_id, Method::POST, "/sync/watched", Some(payload), false)
            .await
            .map(|(_, v)| v)
    }

    pub async fn remove_watched(&self, profile_id: i64, payload: &Value) -> Result<Value, TrackerError> {
        self.request_json(
            profile_id,
            Method::POST,
            "/sync/watched/remove",
            Some(payload),
            false,
        )
        .await
        .map(|(_, v)| v)
    }

    pub async fn clear_scrobble(
        &self,
        profile_id: i64,
        item: &TrackerMediaItem,
    ) -> Result<(), TrackerError> {
        let body = build_mdblist_scrobble_body(item, None, &self.config.app_version);
        match self
            .request_json(profile_id, Method::POST, "/scrobble/clear", Some(&body), false)
            .await
        {
            Ok(_) => Ok(()),
            Err(TrackerError::Http { status: 404, .. }) => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// Loads the profile-scoped 30-day scrobble journal, automatically pruning entries older than 30 days.
    pub async fn load_journal(
        &self,
        profile_id: i64,
    ) -> Result<Vec<MdbListJournalEntry>, TrackerError> {
        let _guard = self.journal_mutex.lock().await;
        self.load_journal_locked(profile_id).await
    }

    async fn load_journal_locked(
        &self,
        profile_id: i64,
    ) -> Result<Vec<MdbListJournalEntry>, TrackerError> {
        let now_ms = (self.clock)();
        let key = format!("p{profile_id}");
        let raw = cache_get_text(&self.storage, MDBLIST_JOURNAL_CACHE_NS, key.clone()).await?;
        let mut entries: Vec<MdbListJournalEntry> = match raw {
            Some(text) => serde_json::from_str(&text).map_err(|e| TrackerError::Decode(e.to_string()))?,
            None => return Ok(Vec::new()),
        };
        let before = entries.len();
        prune_expired_journal(&mut entries, now_ms);
        if entries.len() != before {
            self.persist_journal(profile_id, &entries, now_ms).await?;
        }
        Ok(entries)
    }

    /// Appends a journal entry and prunes anything older than 30 days before persisting.
    pub async fn append_journal_entry(
        &self,
        profile_id: i64,
        entry: MdbListJournalEntry,
    ) -> Result<Vec<MdbListJournalEntry>, TrackerError> {
        let _guard = self.journal_mutex.lock().await;
        let now_ms = (self.clock)();
        let mut entries = self.load_journal_locked(profile_id).await?;
        entries.push(entry);
        prune_expired_journal(&mut entries, now_ms);
        self.persist_journal(profile_id, &entries, now_ms).await?;
        Ok(entries)
    }

    async fn persist_journal(
        &self,
        profile_id: i64,
        entries: &[MdbListJournalEntry],
        now_ms: i64,
    ) -> Result<(), TrackerError> {
        let json_str =
            serde_json::to_string(entries).map_err(|e| TrackerError::Decode(e.to_string()))?;
        let expires_at = Some(now_ms.saturating_add(MDBLIST_JOURNAL_RETENTION_MS));
        cache_set_text(
            &self.storage,
            MDBLIST_JOURNAL_CACHE_NS,
            format!("p{profile_id}"),
            json_str,
            expires_at,
        )
        .await
    }

    async fn request_json(
        &self,
        profile_id: i64,
        method: Method,
        path_and_query: &str,
        body: Option<&Value>,
        conflict_is_soft_success: bool,
    ) -> Result<(bool, Value), TrackerError> {
        let token = self.require_access_token(profile_id).await?;
        let url = format!("{}{path_and_query}", self.config.base_url);
        let mut req = self
            .http
            .request(method, url)
            .header("Accept", "application/json")
            .bearer_auth(&token);
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| TrackerError::Network(e.to_string()))?;
        let status = resp.status();
        let bytes = read_bounded_bytes(resp, TRACKER_RESPONSE_MAX_BYTES).await?;
        if status == StatusCode::UNAUTHORIZED {
            return Err(TrackerError::Unauthorized);
        }
        if status.is_success() || (status == StatusCode::CONFLICT && conflict_is_soft_success) {
            let value = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes).map_err(|e| TrackerError::Decode(e.to_string()))?
            };
            return Ok((status == StatusCode::CONFLICT, value));
        }
        Err(TrackerError::Http {
            status: status.as_u16(),
            message: String::from_utf8_lossy(&bytes).into_owned(),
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
        if !event.item.ids.has_any_id() {
            return Ok(ScrobbleOutcome::skipped("missing_external_ids"));
        }
        let progress = event.progress_percent.clamp(0.0, 100.0);
        let threshold = self.completion_threshold_percent(event.duration_ms, event.outro_start_ms) as i32;
        let path = format!("/v2/scrobble/{}?min_progress={threshold}", action.wire_value());
        let body = build_mdblist_scrobble_body(&event.item, Some(progress), &self.config.app_version);
        let (soft_success, resp_val) = self
            .request_json(
                profile_id,
                Method::POST,
                &path,
                Some(&body),
                action == ScrobbleAction::Stop,
            )
            .await?;
        let server_action = if soft_success {
            Some("scrobble".to_owned())
        } else {
            resp_val.get("action").and_then(Value::as_str).map(str::to_owned)
        };
        let entry = MdbListJournalEntry {
            item_key: event.item.item_key(),
            content_id: event.item.content_id.clone(),
            action,
            progress_percent: progress,
            season: event.item.season,
            episode: event.item.episode,
            server_action: server_action.clone(),
            timestamp_ms: (self.clock)(),
        };
        self.append_journal_entry(profile_id, entry).await?;
        Ok(ScrobbleOutcome {
            sent: true,
            soft_success,
            server_action,
            skipped_reason: None,
            pro_required: false,
        })
    }
}

impl TrackerScrobbler for MdbListClient {
    fn provider_id(&self) -> TrackingProviderId {
        TrackingProviderId::MdbList
    }

    fn seek_policy(&self) -> SeekScrobblePolicy {
        SeekScrobblePolicy::None
    }

    fn completion_threshold_percent(&self, duration_ms: i64, outro_start_ms: Option<i64>) -> f64 {
        tracker_completion_threshold_for(
            self.config.watched_threshold_percent as f64,
            duration_ms,
            outro_start_ms,
        )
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

fn prune_expired_journal(entries: &mut Vec<MdbListJournalEntry>, now_ms: i64) {
    let cutoff = now_ms.saturating_sub(MDBLIST_JOURNAL_RETENTION_MS);
    entries.retain(|e| e.timestamp_ms >= cutoff);
}

fn build_mdblist_scrobble_body(
    item: &TrackerMediaItem,
    progress: Option<f64>,
    app_version: &str,
) -> Value {
    let mut ids = serde_json::Map::new();
    if let Some(imdb) = &item.ids.imdb
        && !imdb.is_empty()
    {
        ids.insert("imdb".to_owned(), json!(imdb));
    }
    if let Some(tmdb) = item.ids.tmdb {
        ids.insert("tmdb".to_owned(), json!(tmdb));
    }
    if let Some(tvdb) = item.ids.tvdb {
        ids.insert("tvdb".to_owned(), json!(tvdb));
    }
    if let Some(trakt) = item.ids.trakt {
        ids.insert("trakt".to_owned(), json!(trakt));
    }
    let mut root = serde_json::Map::new();
    match item.kind {
        TrackerMediaKind::Movie => {
            root.insert("movie".to_owned(), json!({ "ids": ids }));
        }
        TrackerMediaKind::Episode => {
            root.insert("show".to_owned(), json!({ "ids": ids }));
            root.insert(
                "episode".to_owned(),
                json!({
                    "season": item.season,
                    "number": item.episode,
                }),
            );
        }
    }
    if let Some(pct) = progress {
        root.insert("progress".to_owned(), json!(pct));
    }
    // Locked upstream wire-compatibility constant (`P1-19`: `"NuvioMobile"`).
    root.insert("app_name".to_owned(), json!(MDBLIST_SCROBBLE_APP_NAME));
    root.insert("app_version".to_owned(), json!(app_version));
    Value::Object(root)
}
