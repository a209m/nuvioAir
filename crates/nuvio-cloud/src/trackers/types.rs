//! Shared tracker types, ID parsing, redacted token wrappers, and `spawn_blocking` vault helpers.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};

pub type TrackerClock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> TrackerClock {
    Arc::new(crate::sync::now_unix_ms)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackingProviderId {
    Trakt,
    Simkl,
    MdbList,
}

impl TrackingProviderId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trakt => "trakt",
            Self::Simkl => "simkl",
            Self::MdbList => "mdblist",
        }
    }
}

impl fmt::Display for TrackingProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrobbleAction {
    Start,
    Pause,
    Stop,
}

impl ScrobbleAction {
    pub fn wire_value(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Pause => "pause",
            Self::Stop => "stop",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekScrobblePolicy {
    StopAndRestart,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackerMediaKind {
    Movie,
    Episode,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalIds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imdb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tvdb: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trakt: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub simkl: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mal: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anilist: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anidb: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kitsu: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mdblist: Option<String>,
}

impl ExternalIds {
    pub fn has_any_id(&self) -> bool {
        self.imdb.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self.tmdb.is_some()
            || self.tvdb.is_some()
            || self.trakt.is_some()
            || self.simkl.is_some()
            || self.mal.is_some()
            || self.anilist.is_some()
            || self.anidb.is_some()
            || self.kitsu.is_some()
            || self.mdblist.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    /// Parses canonical tracker prefixes (`tt...`, `imdb:`, `tmdb:`, `tvdb:`, `trakt:`, `simkl:`,
    /// `mal:`, `anidb:`, `anilist:`, `kitsu:`, `mdblist:`). Unprefixed integers default to `trakt`.
    pub fn parse_content_id(raw: &str) -> Self {
        let mut ids = Self::default();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return ids;
        }
        let head = trimmed.split(':').next().unwrap_or(trimmed);
        if let Some((prefix, rest)) = trimmed.split_once(':') {
            let value = rest.split(':').next().unwrap_or(rest).trim();
            match prefix.to_ascii_lowercase().as_str() {
                "imdb" if !value.is_empty() => ids.imdb = Some(value.to_owned()),
                "tmdb" => ids.tmdb = value.parse().ok(),
                "tvdb" => ids.tvdb = value.parse().ok(),
                "trakt" => ids.trakt = value.parse().ok(),
                "simkl" => ids.simkl = value.parse().ok(),
                "mal" => ids.mal = value.parse().ok(),
                "anidb" => ids.anidb = value.parse().ok(),
                "anilist" => ids.anilist = value.parse().ok(),
                "kitsu" => ids.kitsu = value.parse().ok(),
                "mdblist" if !value.is_empty() => ids.mdblist = Some(value.to_owned()),
                _ if head.starts_with("tt") => ids.imdb = Some(head.to_owned()),
                _ => {}
            }
            return ids;
        }
        if head.starts_with("tt") {
            ids.imdb = Some(head.to_owned());
        } else if let Ok(n) = head.parse::<i64>() {
            ids.trakt = Some(n);
        }
        ids
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerMediaItem {
    pub content_id: String,
    pub content_type: String,
    pub kind: TrackerMediaKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default)]
    pub ids: ExternalIds,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_tmdb_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_tvdb_id: Option<i64>,
}

impl TrackerMediaItem {
    pub fn item_key(&self) -> String {
        match self.kind {
            TrackerMediaKind::Movie => format!("movie:{}:{}", self.content_id, self.year.unwrap_or(0)),
            TrackerMediaKind::Episode => format!(
                "episode:{}:{}:{}",
                self.content_id,
                self.season.unwrap_or(-1),
                self.episode.unwrap_or(-1)
            ),
        }
    }

    pub fn progress_key(&self) -> String {
        match (self.season, self.episode) {
            (Some(s), Some(e)) => format!("{}_s{}e{}", self.content_id, s, e),
            _ => self.content_id.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScrobbleEvent {
    pub playback_id: u64,
    pub item: TrackerMediaItem,
    pub progress_percent: f64,
    pub duration_ms: i64,
    pub outro_start_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrobbleOutcome {
    pub sent: bool,
    pub soft_success: bool,
    pub server_action: Option<String>,
    pub skipped_reason: Option<String>,
    pub pro_required: bool,
}

impl ScrobbleOutcome {
    pub fn skipped(reason: impl Into<String>) -> Self {
        Self {
            sent: false,
            soft_success: false,
            server_action: None,
            skipped_reason: Some(reason.into()),
            pro_required: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackerError {
    NotAuthenticated,
    Unauthorized,
    RateLimited {
        retry_after_ms: Option<u64>,
        quota_code: Option<String>,
    },
    Conflict,
    BodyTooLarge(usize),
    Http {
        status: u16,
        message: String,
    },
    InvalidInput(String),
    Storage(String),
    Network(String),
    Decode(String),
}

impl fmt::Display for TrackerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAuthenticated => write!(f, "tracker is not authenticated"),
            Self::Unauthorized => write!(f, "tracker authorization rejected (401)"),
            Self::RateLimited {
                retry_after_ms,
                quota_code,
            } => write!(
                f,
                "tracker rate limited (quota={:?}, retry_after_ms={:?})",
                quota_code, retry_after_ms
            ),
            Self::Conflict => write!(f, "tracker conflict (409)"),
            Self::BodyTooLarge(max) => write!(f, "response body exceeded {max}-byte limit"),
            Self::Http { status, message } => write!(f, "tracker HTTP {status}: {message}"),
            Self::InvalidInput(msg) => write!(f, "invalid tracker input: {msg}"),
            Self::Storage(msg) => write!(f, "tracker storage error: {msg}"),
            Self::Network(msg) => write!(f, "tracker network error: {msg}"),
            Self::Decode(msg) => write!(f, "tracker decode error: {msg}"),
        }
    }
}

impl std::error::Error for TrackerError {}

impl From<AppError> for TrackerError {
    fn from(err: AppError) -> Self {
        let msg = err.to_string();
        if msg.contains("-byte limit") {
            Self::BodyTooLarge(crate::trackers::policies::TRACKER_RESPONSE_MAX_BYTES)
        } else {
            match err {
                AppError::Network(m) => Self::Network(m),
                AppError::InvalidArgument(m) => Self::InvalidInput(m),
                other => Self::Storage(other.to_string()),
            }
        }
    }
}

/// Async scrobbler port implemented by Trakt, Simkl, and MDBList clients.
pub trait TrackerScrobbler: Send + Sync {
    fn provider_id(&self) -> TrackingProviderId;
    fn seek_policy(&self) -> SeekScrobblePolicy;
    fn completion_threshold_percent(&self, duration_ms: i64, outro_start_ms: Option<i64>) -> f64;
    fn scrobble<'a>(
        &'a self,
        profile_id: i64,
        action: ScrobbleAction,
        event: &'a ScrobbleEvent,
    ) -> Pin<Box<dyn Future<Output = Result<ScrobbleOutcome, TrackerError>> + Send + 'a>>;
}

pub(crate) fn redact_token(token: &str) -> &'static str {
    if token.is_empty() {
        "<empty>"
    } else {
        "[REDACTED]"
    }
}

pub(crate) async fn vault_get_json<T>(
    storage: &Arc<AppStorage>,
    key: String,
) -> Result<Option<T>, TrackerError>
where
    T: for<'de> Deserialize<'de> + Send + 'static,
{
    let storage = Arc::clone(storage);
    let raw = tokio::task::spawn_blocking(move || storage.vault().get_secret(&key))
        .await
        .map_err(|e| TrackerError::Storage(format!("vault task join error: {e}")))??;
    match raw {
        Some(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| TrackerError::Decode(format!("corrupt vault token JSON: {e}"))),
        None => Ok(None),
    }
}

pub(crate) async fn vault_set_json<T>(
    storage: &Arc<AppStorage>,
    key: String,
    value: &T,
) -> Result<(), TrackerError>
where
    T: Serialize,
{
    let serialized =
        serde_json::to_string(value).map_err(|e| TrackerError::Decode(e.to_string()))?;
    let storage = Arc::clone(storage);
    tokio::task::spawn_blocking(move || storage.vault().set_secret(&key, &serialized))
        .await
        .map_err(|e| TrackerError::Storage(format!("vault task join error: {e}")))??;
    Ok(())
}

pub(crate) async fn vault_delete(storage: &Arc<AppStorage>, key: String) -> Result<(), TrackerError> {
    let storage = Arc::clone(storage);
    tokio::task::spawn_blocking(move || storage.vault().delete_secret(&key))
        .await
        .map_err(|e| TrackerError::Storage(format!("vault task join error: {e}")))??;
    Ok(())
}

pub(crate) async fn cache_get_text(
    storage: &Arc<AppStorage>,
    namespace: &'static str,
    cache_key: String,
) -> Result<Option<String>, TrackerError> {
    let storage = Arc::clone(storage);
    tokio::task::spawn_blocking(move || {
        storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT value_json FROM local_caches WHERE namespace = ?1 AND cache_key = ?2",
            )?;
            let mut rows = stmt.query_map((namespace, cache_key.as_str()), |row| row.get(0))?;
            Ok(match rows.next() {
                Some(r) => Some(r?),
                None => None,
            })
        })
    })
    .await
    .map_err(|e| TrackerError::Storage(format!("cache task join error: {e}")))?
    .map_err(TrackerError::from)
}

pub(crate) async fn cache_set_text(
    storage: &Arc<AppStorage>,
    namespace: &'static str,
    cache_key: String,
    value_json: String,
    expires_at: Option<i64>,
) -> Result<(), TrackerError> {
    let storage = Arc::clone(storage);
    tokio::task::spawn_blocking(move || {
        storage.with_conn(|conn| {
            conn.execute(
                "INSERT INTO local_caches (namespace, cache_key, value_json, expires_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(namespace, cache_key)
                 DO UPDATE SET value_json = excluded.value_json, expires_at = excluded.expires_at",
                (namespace, cache_key.as_str(), value_json.as_str(), expires_at),
            )?;
            Ok(())
        })
    })
    .await
    .map_err(|e| TrackerError::Storage(format!("cache task join error: {e}")))?
    .map_err(TrackerError::from)
}
