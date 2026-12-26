use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use nuvio_core::{AppError, redact_sensitive};
use serde::{Deserialize, Serialize};

/// Stream subtitle track returned alongside a stream or subtitle addon response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamSubtitle {
    pub url: String,
    pub language: String,
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
}

/// Request and response proxy headers attached to a stream via `behaviorHints.proxyHeaders`.
/// `Debug` redacts all header values because they routinely carry auth tokens or cookies.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamProxyHeaders {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<BTreeMap<String, String>>,
}

impl StreamProxyHeaders {
    pub fn is_empty(&self) -> bool {
        self.request.as_ref().is_none_or(BTreeMap::is_empty)
            && self.response.as_ref().is_none_or(BTreeMap::is_empty)
    }

    pub fn redacted_summary(&self) -> String {
        let req_keys: Vec<&str> = self
            .request
            .as_ref()
            .map(|m| m.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let res_keys: Vec<&str> = self
            .response
            .as_ref()
            .map(|m| m.keys().map(String::as_str).collect())
            .unwrap_or_default();
        format!("request_keys={req_keys:?}, response_keys={res_keys:?}")
    }
}

impl fmt::Debug for StreamProxyHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamProxyHeaders")
            .field("request_keys", &self.request.as_ref().map(|m| m.keys().collect::<Vec<_>>()))
            .field("response_keys", &self.response.as_ref().map(|m| m.keys().collect::<Vec<_>>()))
            .finish()
    }
}

/// Behavior hints parsed from Stremio stream responses.
/// `clear_keys` is secret DRM material and is NEVER printed in `Debug`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamBehaviorHints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binge_group: Option<String>,
    #[serde(default)]
    pub not_web_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_headers: Option<StreamProxyHeaders>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub country_whitelist: Vec<String>,
    /// Normalized ClearKey DRM pairs (`kid:key,kid:key` in lowercase hex). Secret: never log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_keys: Option<String>,
}

impl StreamBehaviorHints {
    /// Returns a log-safe description with ClearKeys and auth header values redacted.
    pub fn redacted_for_logs(&self) -> String {
        let mut parts = Vec::new();
        if let Some(bg) = &self.binge_group {
            parts.push(format!("bingeGroup={}", redact_sensitive(bg)));
        }
        parts.push(format!("notWebReady={}", self.not_web_ready));
        if let Some(f) = &self.filename {
            parts.push(format!("filename={}", redact_sensitive(f)));
        }
        if let Some(s) = self.video_size {
            parts.push(format!("videoSize={s}"));
        }
        if let Some(h) = &self.proxy_headers {
            parts.push(format!("proxyHeaders={{{}}}", h.redacted_summary()));
        }
        if !self.country_whitelist.is_empty() {
            parts.push(format!("countryWhitelist={:?}", self.country_whitelist));
        }
        if self.clear_keys.is_some() {
            parts.push("clearKeys=[REDACTED]".to_owned());
        }
        parts.join(", ")
    }
}

impl fmt::Debug for StreamBehaviorHints {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamBehaviorHints")
            .field("binge_group", &self.binge_group)
            .field("not_web_ready", &self.not_web_ready)
            .field("video_hash", &self.video_hash)
            .field("video_size", &self.video_size)
            .field("filename", &self.filename)
            .field("proxy_headers", &self.proxy_headers)
            .field("country_whitelist", &self.country_whitelist)
            .field("clear_keys", &self.clear_keys.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamDebridCacheState {
    Checking,
    Cached,
    NotCached,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamDebridCacheStatus {
    pub provider_id: String,
    pub provider_name: String,
    pub state: StreamDebridCacheState,
    pub cached_name: Option<String>,
    pub cached_size: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamClientResolveParsed {
    pub raw_title: Option<String>,
    pub parsed_title: Option<String>,
    pub year: Option<i32>,
    pub resolution: Option<String>,
    #[serde(default)]
    pub seasons: Vec<i32>,
    #[serde(default)]
    pub episodes: Vec<i32>,
    pub quality: Option<String>,
    #[serde(default)]
    pub hdr: Vec<String>,
    pub codec: Option<String>,
    #[serde(default)]
    pub audio: Vec<String>,
    #[serde(default)]
    pub channels: Vec<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    pub group: Option<String>,
    pub network: Option<String>,
    pub edition: Option<String>,
    pub duration: Option<u64>,
    pub bit_depth: Option<String>,
    pub extended: Option<bool>,
    pub theatrical: Option<bool>,
    pub remastered: Option<bool>,
    pub unrated: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamClientResolveRaw {
    pub torrent_name: Option<String>,
    pub filename: Option<String>,
    pub size: Option<u64>,
    pub folder_size: Option<u64>,
    pub tracker: Option<String>,
    pub indexer: Option<String>,
    pub network: Option<String>,
    pub parsed: Option<StreamClientResolveParsed>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamClientResolveStream {
    pub raw: Option<StreamClientResolveRaw>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamClientResolve {
    pub resolve_type: Option<String>,
    pub info_hash: Option<String>,
    pub file_idx: Option<usize>,
    pub magnet_uri: Option<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    pub torrent_name: Option<String>,
    pub filename: Option<String>,
    pub media_type: Option<String>,
    pub media_id: Option<String>,
    pub media_only_id: Option<String>,
    pub title: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub service: Option<String>,
    pub service_index: Option<i32>,
    pub service_extension: Option<String>,
    pub is_cached: Option<bool>,
    pub stream: Option<StreamClientResolveStream>,
}

impl StreamClientResolve {
    pub fn is_direct_debrid_candidate(&self) -> bool {
        self.resolve_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("debrid"))
            && self.service.as_deref().is_some_and(|s| !s.trim().is_empty())
            && self.is_cached == Some(true)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamBadge {
    pub name: String,
    #[serde(default)]
    pub image_url: String,
    #[serde(default)]
    pub tag_color: String,
    #[serde(default)]
    pub tag_style: String,
    #[serde(default)]
    pub text_color: String,
    #[serde(default)]
    pub border_color: String,
}

impl StreamBadge {
    pub(crate) fn dedupe_key(&self) -> String {
        let primary = if self.image_url.trim().is_empty() {
            &self.name
        } else {
            &self.image_url
        };
        primary.to_ascii_lowercase()
    }
}

/// Tag classifying how a `StreamItem` should be played or dispatched by the player layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamActionKind {
    DirectUrl,
    YouTubeTrailer { yt_id: String },
    ExternalUrl,
    DebridResolve,
    TorrentP2p,
    UsenetNzb,
    MediaServer,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamItem {
    pub name: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub info_hash: Option<String>,
    pub file_idx: Option<usize>,
    pub external_url: Option<String>,
    pub yt_id: Option<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    pub source_name: Option<String>,
    pub addon_name: String,
    pub addon_id: String,
    pub addon_logo: Option<String>,
    pub stream_type: Option<String>,
    #[serde(default)]
    pub behavior_hints: StreamBehaviorHints,
    pub client_resolve: Option<StreamClientResolve>,
    pub debrid_cache_status: Option<StreamDebridCacheStatus>,
    #[serde(default)]
    pub external_subtitles: Vec<StreamSubtitle>,
    #[serde(default)]
    pub badges: Vec<StreamBadge>,
    /// Opaque media server target id (e.g. `srv1:<conn>:<item>`).
    pub server_target: Option<String>,
    #[serde(default)]
    pub debrid_resolved: bool,
    pub nzb_url: Option<String>,
    #[serde(default)]
    pub nzb_servers: Vec<String>,
    pub file_must_include: Option<String>,
    pub published_at: Option<i64>,
    pub usenet_season: Option<i32>,
    pub usenet_episode: Option<i32>,
}

impl StreamItem {
    pub fn minimal(addon_name: impl Into<String>, addon_id: impl Into<String>) -> Self {
        Self {
            name: None,
            title: None,
            description: None,
            url: None,
            info_hash: None,
            file_idx: None,
            external_url: None,
            yt_id: None,
            sources: Vec::new(),
            source_name: None,
            addon_name: addon_name.into(),
            addon_id: addon_id.into(),
            addon_logo: None,
            stream_type: None,
            behavior_hints: StreamBehaviorHints::default(),
            client_resolve: None,
            debrid_cache_status: None,
            external_subtitles: Vec::new(),
            badges: Vec::new(),
            server_target: None,
            debrid_resolved: false,
            nzb_url: None,
            nzb_servers: Vec::new(),
            file_must_include: None,
            published_at: None,
            usenet_season: None,
            usenet_episode: None,
        }
    }

    pub fn stream_label(&self) -> &str {
        self.name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Stream")
    }

    pub fn direct_playback_url(&self) -> Option<&str> {
        self.url.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn playable_direct_url(&self) -> Option<&str> {
        self.direct_playback_url()
            .filter(|u| !is_magnet_link(u) && !is_torrent_scheme_url(u))
    }

    pub fn external_open_url(&self) -> Option<&str> {
        self.external_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty() && !is_magnet_link(u) && !is_torrent_scheme_url(u))
    }

    pub fn is_usenet(&self) -> bool {
        self.nzb_url.as_deref().is_some_and(|s| !s.trim().is_empty())
            && self.direct_playback_url().is_none()
    }

    pub fn should_open_externally(&self) -> bool {
        !self.is_usenet()
            && self.direct_playback_url().is_none()
            && self.info_hash.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.client_resolve.is_none()
            && self.external_open_url().is_some()
    }

    /// YouTube video ID to resolve on-device, set ONLY when `yt_id` is the stream's sole playback path.
    pub fn youtube_id_to_resolve(&self) -> Option<&str> {
        self.yt_id
            .as_deref()
            .map(str::trim)
            .filter(|id| {
                !id.is_empty()
                    && self.direct_playback_url().is_none()
                    && self.external_open_url().is_none()
                    && self.info_hash.as_deref().is_none_or(|s| s.trim().is_empty())
                    && self.client_resolve.is_none()
            })
    }

    pub fn action_kind(&self) -> StreamActionKind {
        if let Some(yt_id) = self.youtube_id_to_resolve() {
            return StreamActionKind::YouTubeTrailer {
                yt_id: yt_id.to_owned(),
            };
        }
        if self.server_target.is_some() && self.playable_direct_url().is_none() {
            return StreamActionKind::MediaServer;
        }
        if self.is_usenet() {
            return StreamActionKind::UsenetNzb;
        }
        if self.playable_direct_url().is_some() {
            return StreamActionKind::DirectUrl;
        }
        if self.is_direct_debrid_stream() || self.is_cached_debrid_torrent_stream() {
            return StreamActionKind::DebridResolve;
        }
        if self.should_open_externally() {
            return StreamActionKind::ExternalUrl;
        }
        StreamActionKind::TorrentP2p
    }

    pub fn torrent_magnet_uri(&self) -> Option<&str> {
        [self.url.as_deref(), self.external_url.as_deref()]
            .into_iter()
            .flatten()
            .find(|u| is_magnet_link(u))
    }

    pub fn torrent_scheme_uri(&self) -> Option<&str> {
        [self.url.as_deref(), self.external_url.as_deref()]
            .into_iter()
            .flatten()
            .find(|u| is_torrent_scheme_url(u))
    }

    pub fn is_direct_debrid_stream(&self) -> bool {
        self.client_resolve
            .as_ref()
            .is_some_and(StreamClientResolve::is_direct_debrid_candidate)
    }

    pub fn is_installed_addon_stream(&self) -> bool {
        self.addon_id.starts_with("addon:")
    }

    pub fn is_torrent_stream(&self) -> bool {
        !self.is_usenet()
            && !self.is_direct_debrid_stream()
            && (self.info_hash.as_deref().is_some_and(|s| !s.trim().is_empty())
                || self.url.as_deref().is_some_and(is_magnet_link)
                || self.external_url.as_deref().is_some_and(is_magnet_link)
                || self.url.as_deref().is_some_and(is_torrent_scheme_url)
                || self.external_url.as_deref().is_some_and(is_torrent_scheme_url))
    }

    pub fn is_cached_debrid_torrent_stream(&self) -> bool {
        self.is_torrent_stream()
            && self
                .debrid_cache_status
                .as_ref()
                .is_some_and(|s| s.state == StreamDebridCacheState::Cached)
    }

    pub fn needs_local_debrid_resolve(&self) -> bool {
        self.is_torrent_stream() && self.playable_direct_url().is_none()
    }

    pub fn is_addon_debrid_candidate(&self) -> bool {
        self.is_installed_addon_stream()
            && (self.needs_local_debrid_resolve() || self.is_direct_debrid_stream())
    }

    pub fn p2p_info_hash(&self) -> Option<String> {
        self.info_hash
            .as_deref()
            .and_then(non_empty_trimmed)
            .or_else(|| {
                self.client_resolve
                    .as_ref()
                    .and_then(|r| r.info_hash.as_deref())
                    .and_then(non_empty_trimmed)
            })
            .or_else(|| self.torrent_magnet_uri().and_then(extract_btih_info_hash))
            .or_else(|| self.torrent_scheme_uri().and_then(extract_torrent_scheme_hash))
    }

    pub fn p2p_file_idx(&self) -> Option<usize> {
        self.file_idx
            .or_else(|| self.torrent_scheme_uri().and_then(extract_torrent_scheme_file_idx))
    }

    pub fn p2p_trackers(&self) -> Vec<String> {
        let mut out = Vec::new();
        for src in &self.sources {
            if let Some(rest) = src.strip_prefix("tracker:") {
                let t = rest.trim();
                if !t.is_empty() && !out.iter().any(|existing: &String| existing == t) {
                    out.push(t.to_owned());
                }
            }
        }
        out
    }

    pub fn has_playable_source(&self) -> bool {
        self.url.is_some()
            || self.info_hash.is_some()
            || self.external_url.is_some()
            || self.client_resolve.is_some()
            || self.yt_id.is_some()
            || self.server_target.is_some()
            || self.is_usenet()
    }

    pub fn redacted_for_logs(&self) -> String {
        let url_part = self
            .url
            .as_deref()
            .map(redact_sensitive)
            .unwrap_or_else(|| "<none>".to_owned());
        format!(
            "StreamItem(addon={}, name={:?}, action={:?}, url={}, hints={{{}}})",
            self.addon_id,
            self.name,
            self.action_kind(),
            url_part,
            self.behavior_hints.redacted_for_logs(),
        )
    }
}

impl fmt::Debug for StreamItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamItem")
            .field("name", &self.name)
            .field("title", &self.title)
            .field("description", &self.description)
            .field("url", &self.url.as_deref().map(redact_sensitive))
            .field("info_hash", &self.info_hash)
            .field("file_idx", &self.file_idx)
            .field("external_url", &self.external_url.as_deref().map(redact_sensitive))
            .field("yt_id", &self.yt_id)
            .field("addon_name", &self.addon_name)
            .field("addon_id", &self.addon_id)
            .field("stream_type", &self.stream_type)
            .field("behavior_hints", &self.behavior_hints)
            .field("debrid_cache_status", &self.debrid_cache_status)
            .field("nzb_url", &self.nzb_url.as_deref().map(redact_sensitive))
            .field("debrid_resolved", &self.debrid_resolved)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonStreamGroup {
    pub addon_name: String,
    pub addon_id: String,
    #[serde(default)]
    pub streams: Vec<StreamItem>,
    #[serde(default)]
    pub is_loading: bool,
    pub error: Option<String>,
}

/// Bridge trait implemented by `nuvio-app` to plug `nuvio-plugins` into `nuvio-streams`
/// without creating a crate dependency cycle.
pub trait PluginStreamProvider: Send + Sync {
    fn provider_id(&self) -> &str;
    fn provider_name(&self) -> &str;
    fn fetch_streams<'a>(
        &'a self,
        tmdb_id: &'a str,
        media_type: &'a str,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<StreamItem>, AppError>> + Send + 'a>>;
}

pub fn normalize_stream_type(raw: Option<&str>) -> Option<String> {
    raw.map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

fn non_empty_trimmed(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

pub(crate) fn is_magnet_link(s: &str) -> bool {
    let t = s.trim_start();
    t.as_bytes()
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"magnet:"))
}

pub(crate) fn is_torrent_scheme_url(s: &str) -> bool {
    let t = s.trim_start();
    t.as_bytes()
        .get(..10)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"torrent://"))
}

fn extract_torrent_scheme_hash(s: &str) -> Option<String> {
    let t = s.trim_start();
    if !is_torrent_scheme_url(t) {
        return None;
    }
    let rest = t.get(10..)?;
    let hash = rest
        .split(['/', '?'])
        .next()
        .map(str::trim)
        .unwrap_or("");
    is_valid_info_hash(hash).then(|| hash.to_owned())
}

fn extract_torrent_scheme_file_idx(s: &str) -> Option<usize> {
    let t = s.trim_start();
    if !is_torrent_scheme_url(t) {
        return None;
    }
    let path = t.get(10..)?.split('?').next().unwrap_or("");
    let (_, idx) = path.split_once('/')?;
    let trimmed = idx.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        trimmed.parse().ok()
    } else {
        None
    }
}

fn is_valid_info_hash(h: &str) -> bool {
    (h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        || (h.len() == 32
            && h.bytes()
                .all(|b| (b'2'..=b'7').contains(&b) || b.is_ascii_alphabetic()))
}

fn extract_btih_info_hash(s: &str) -> Option<String> {
    let t = s.trim();
    if !is_magnet_link(t) {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let idx = lower.find("btih:")?;
    let start = idx + 5;
    let rest = t.get(start..)?;
    let end = rest.find('&').unwrap_or(rest.len());
    let hash = rest.get(..end)?.trim();
    (!hash.is_empty()).then(|| hash.to_owned())
}

pub(crate) fn now_unix_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
