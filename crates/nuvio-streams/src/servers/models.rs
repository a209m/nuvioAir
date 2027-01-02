use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use nuvio_core::{AppError, build_http_client, redact_sensitive};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::models::StreamSubtitle;

pub const SERVER_ID_PREFIX: &str = "srv1:";
pub const SERVER_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
pub const TICKS_PER_MS: i64 = 10_000;

/// RFC 3986 path-segment encoding set (encodes everything except unreserved characters).
const PATH_SEGMENT_ENCODE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'!')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'*')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

/// Real desktop OS name for media server headers (`P1-07`: NEVER `"Android"`).
pub fn desktop_client_platform() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Windows"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS"
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        "Linux"
    }
}

/// Lowercase desktop OS identifier for Silo API v2 (`"windows"` / `"macos"` / `"linux"`).
pub fn desktop_silo_platform() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        "linux"
    }
}

/// Desktop playback capabilities (`P1-07`: `libmpv` always enables `direct_play_all = true`).
pub const fn desktop_default_capabilities() -> ServerPlayerCapabilities {
    ServerPlayerCapabilities {
        direct_play_all: true,
        allow_direct_play: true,
    }
}

/// Builds a reqwest HTTP client for media servers (allows LAN/loopback; manual redirects disabled
/// where needed via per-request helpers).
pub fn build_server_http_client() -> Result<Client, AppError> {
    build_http_client(false, SERVER_HTTP_TIMEOUT)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMediaKind {
    Movie,
    Series,
    Collection,
    Mixed,
}

impl ServerMediaKind {
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series => "series",
            Self::Collection => "collection",
            Self::Mixed => "mixed",
        }
    }

    pub fn from_content_type(raw: Option<&str>) -> Option<Self> {
        match raw?.trim().to_ascii_lowercase().as_str() {
            "movie" | "film" => Some(Self::Movie),
            "series" | "show" | "tv" => Some(Self::Series),
            "collection" => Some(Self::Collection),
            "mixed" => Some(Self::Mixed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerLibrary {
    pub id: String,
    pub name: String,
    pub kind: ServerMediaKind,
    #[serde(default = "default_true")]
    pub selected: bool,
}

const fn default_true() -> bool {
    true
}

impl ServerLibrary {
    pub fn holds(&self, kind: ServerMediaKind) -> bool {
        self.kind == kind
            || (self.kind == ServerMediaKind::Mixed && kind != ServerMediaKind::Collection)
    }
}

/// Non-secret connection metadata persisted in SQLite `media_servers` (+ `profile_settings` meta).
/// Tokens NEVER live on this struct.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConnection {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    pub address: String,
    pub remote_server_id: String,
    pub remote_user_id: String,
    pub user_name: String,
    pub credential_ref: String,
    #[serde(default)]
    pub libraries: Vec<ServerLibrary>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub use_catalog_metadata: bool,
    #[serde(default)]
    pub import_watch_state: bool,
}

impl ServerConnection {
    pub fn selected_libraries(&self) -> Vec<&ServerLibrary> {
        self.libraries.iter().filter(|l| l.selected).collect()
    }

    pub fn selected_libraries_for(&self, kind: ServerMediaKind) -> Vec<&ServerLibrary> {
        self.libraries
            .iter()
            .filter(|l| l.selected && l.holds(kind))
            .collect()
    }
}

/// Active authenticated server session. `Debug` redacts tokens unconditionally.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerSession {
    pub connection: ServerConnection,
    pub token: String,
    pub refresh_token: Option<String>,
}

impl fmt::Debug for ServerSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerSession")
            .field("connection_id", &self.connection.id)
            .field("provider_id", &self.connection.provider_id)
            .field("token", &"[REDACTED]")
            .field("has_refresh_token", &self.refresh_token.is_some())
            .finish()
    }
}

/// Result of authenticating with a server. `Debug` redacts tokens unconditionally.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerSignIn {
    pub address: String,
    pub server_name: String,
    pub server_id: String,
    pub user_id: String,
    pub user_name: String,
    pub token: String,
    pub refresh_token: Option<String>,
}

impl fmt::Debug for ServerSignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerSignIn")
            .field("address", &self.address)
            .field("server_name", &self.server_name)
            .field("server_id", &self.server_id)
            .field("user_id", &self.user_id)
            .field("user_name", &self.user_name)
            .field("token", &"[REDACTED]")
            .field("has_refresh_token", &self.refresh_token.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ServerItemRef {
    pub connection_id: String,
    pub item_id: String,
}

impl ServerItemRef {
    pub fn encode(&self) -> String {
        encode_server_id(&self.connection_id, &self.item_id)
    }

    pub fn parse(id: &str) -> Option<Self> {
        decode_server_id(id)
    }
}

pub fn is_server_id(id: &str) -> bool {
    id.starts_with(SERVER_ID_PREFIX)
}

pub fn encode_server_id(connection_id: &str, item_id: &str) -> String {
    let escaped = item_id.replace('%', "%25").replace(':', "%3A");
    format!("{SERVER_ID_PREFIX}{connection_id}:{escaped}")
}

pub fn decode_server_id(id: &str) -> Option<ServerItemRef> {
    let body = id.strip_prefix(SERVER_ID_PREFIX)?;
    let (connection_id, raw_item) = body.split_once(':')?;
    if connection_id.is_empty() || raw_item.is_empty() || raw_item.contains(':') {
        return None;
    }
    let item_id = unescape_server_segment(raw_item)?;
    Some(ServerItemRef {
        connection_id: connection_id.to_owned(),
        item_id,
    })
}

fn unescape_server_segment(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = *bytes.get(i + 1)?;
            let lo = *bytes.get(i + 2)?;
            match (hi.to_ascii_uppercase(), lo.to_ascii_uppercase()) {
                (b'3', b'A') => {
                    out.push(':');
                    i += 3;
                }
                (b'2', b'5') => {
                    out.push('%');
                    i += 3;
                }
                (h, l) if h.is_ascii() && l.is_ascii() => {
                    out.push('%');
                    out.push(hi as char);
                    out.push(lo as char);
                    i += 3;
                }
                _ => {
                    out.push('%');
                    i += 1;
                }
            }
        } else {
            let ch = raw.get(i..)?.chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPlaybackTarget {
    pub item: ServerItemRef,
    pub media_source_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPage<T> {
    pub items: Vec<T>,
    pub total_count: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExternalIds {
    pub imdb: Option<String>,
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub kitsu: Option<i64>,
    pub mal: Option<i64>,
    pub anilist: Option<i64>,
    pub anidb: Option<i64>,
    pub trakt: Option<i64>,
    pub simkl: Option<i64>,
}

impl ExternalIds {
    pub fn catalog_ids(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(imdb) = &self.imdb {
            let trimmed = imdb.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
        if let Some(v) = self.tmdb {
            out.push(format!("tmdb:{v}"));
        }
        if let Some(v) = self.tvdb {
            out.push(format!("tvdb:{v}"));
        }
        if let Some(v) = self.kitsu {
            out.push(format!("kitsu:{v}"));
        }
        if let Some(v) = self.mal {
            out.push(format!("mal:{v}"));
        }
        if let Some(v) = self.anilist {
            out.push(format!("anilist:{v}"));
        }
        if let Some(v) = self.anidb {
            out.push(format!("anidb:{v}"));
        }
        if let Some(v) = self.trakt {
            out.push(format!("trakt:{v}"));
        }
        if let Some(v) = self.simkl {
            out.push(format!("simkl:{v}"));
        }
        out
    }

    pub fn keys(&self) -> Vec<String> {
        self.catalog_ids()
            .into_iter()
            .map(|k| k.to_ascii_lowercase())
            .collect()
    }

    pub fn conflicts_with(&self, other: &Self) -> bool {
        let mine: BTreeMap<String, String> = self
            .catalog_ids()
            .into_iter()
            .map(|id| {
                let lower = id.to_ascii_lowercase();
                let ns = lower
                    .split_once(':')
                    .map(|(p, _)| p.to_owned())
                    .unwrap_or_else(|| "imdb".to_owned());
                (ns, lower)
            })
            .collect();
        other.catalog_ids().into_iter().any(|id| {
            let lower = id.to_ascii_lowercase();
            let ns = lower
                .split_once(':')
                .map(|(p, _)| p)
                .unwrap_or("imdb");
            mine.get(ns).is_some_and(|existing| existing != &lower)
        })
    }

    pub fn parse(raw: &str) -> Self {
        let mut ids = Self::default();
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower
            .strip_prefix("tt")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        {
            ids.imdb = Some(lower);
            return ids;
        }
        if let Some((prefix, rest)) = lower.split_once(':') {
            let num_part = rest.split(':').next().unwrap_or("");
            if let Ok(num) = num_part.parse::<i64>() {
                match prefix {
                    "tmdb" => ids.tmdb = Some(num),
                    "tvdb" => ids.tvdb = Some(num),
                    "kitsu" => ids.kitsu = Some(num),
                    "mal" => ids.mal = Some(num),
                    "anilist" => ids.anilist = Some(num),
                    "anidb" => ids.anidb = Some(num),
                    "trakt" => ids.trakt = Some(num),
                    "simkl" => ids.simkl = Some(num),
                    _ => {}
                }
            }
        }
        ids
    }

    pub fn from_provider_map(map: &BTreeMap<String, Option<String>>) -> Self {
        let mut ids = Self::default();
        for (k, v) in map {
            let Some(val) = v.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            match k.to_ascii_lowercase().as_str() {
                "imdb" => {
                    if val.starts_with("tt") || val.starts_with("TT") {
                        ids.imdb = Some(val.to_ascii_lowercase());
                    } else if val.bytes().all(|b| b.is_ascii_digit()) {
                        ids.imdb = Some(format!("tt{val}"));
                    }
                }
                "tmdb" => ids.tmdb = val.parse().ok(),
                "tvdb" => ids.tvdb = val.parse().ok(),
                "kitsu" => ids.kitsu = val.parse().ok(),
                "mal" => ids.mal = val.parse().ok(),
                "anilist" => ids.anilist = val.parse().ok(),
                "anidb" => ids.anidb = val.parse().ok(),
                "trakt" => ids.trakt = val.parse().ok(),
                "simkl" => ids.simkl = val.parse().ok(),
                _ => {}
            }
        }
        ids
    }

    pub fn from_plex_guids(guids: &[String]) -> Self {
        let mut ids = Self::default();
        for raw in guids {
            let trimmed = raw.trim();
            if let Some(rest) = trimmed.strip_prefix("imdb://") {
                if !rest.is_empty() {
                    ids.imdb = Some(rest.to_ascii_lowercase());
                }
            } else if let Some(rest) = trimmed.strip_prefix("tmdb://") {
                ids.tmdb = rest.parse().ok();
            } else if let Some(rest) = trimmed.strip_prefix("tvdb://") {
                ids.tvdb = rest.parse().ok();
            }
        }
        ids
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerTitle {
    pub id: String,
    pub content_type: String,
    pub name: String,
    pub year: Option<i32>,
    pub poster_url: Option<String>,
    pub backdrop_url: Option<String>,
    pub overview: Option<String>,
    pub external_ids: ExternalIds,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEpisodeItem {
    pub id: String,
    pub name: String,
    pub season: i32,
    pub episode: i32,
    pub overview: Option<String>,
    pub premiere_date: Option<String>,
    pub user_state: Option<ServerUserState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerItemDetails {
    pub title: ServerTitle,
    pub episodes: Vec<ServerEpisodeItem>,
    pub external_ids: ExternalIds,
    pub user_states: Vec<ServerUserState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerUserState {
    pub video_id: String,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub played: bool,
    pub last_played_epoch_ms: Option<i64>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMediaFacts {
    pub resolution: Option<i32>,
    pub video_codec: Option<String>,
    pub labels: Vec<String>,
    pub bitrate_kbps: Option<i64>,
}

impl ServerMediaFacts {
    pub fn lines_from_dims(width: Option<i32>, height: Option<i32>) -> Option<i32> {
        let lines = height.unwrap_or(0).max(width.unwrap_or(0) * 9 / 16);
        if lines <= 0 {
            return None;
        }
        const STANDARD: [i32; 7] = [4320, 2160, 1440, 1080, 720, 576, 480];
        Some(
            STANDARD
                .into_iter()
                .find(|&s| lines >= s * 9 / 10)
                .unwrap_or(lines),
        )
    }

    pub fn codec_label(codec: Option<&str>) -> Option<String> {
        match codec?.trim().to_ascii_lowercase().as_str() {
            "" => None,
            "hevc" | "h265" | "x265" => Some("HEVC".to_owned()),
            "h264" | "avc" | "x264" => Some("AVC".to_owned()),
            "av1" => Some("AV1".to_owned()),
            other => Some(other.to_ascii_uppercase()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCandidate {
    pub target: ServerPlaybackTarget,
    pub title: String,
    pub description: Option<String>,
    pub filename: Option<String>,
    pub size_bytes: Option<u64>,
    pub media: ServerMediaFacts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPlayerCapabilities {
    pub direct_play_all: bool,
    pub allow_direct_play: bool,
}

impl Default for ServerPlayerCapabilities {
    fn default() -> Self {
        desktop_default_capabilities()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPlaybackRequest {
    pub target: ServerPlaybackTarget,
    pub capabilities: ServerPlayerCapabilities,
    pub audio_stream_index: Option<i32>,
    pub subtitle_stream_index: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerPlayMethod {
    DirectPlay,
    DirectStream,
    Transcode,
}

impl ServerPlayMethod {
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::DirectPlay => "DirectPlay",
            Self::DirectStream => "DirectStream",
            Self::Transcode => "Transcode",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerTrack {
    pub index: i32,
    pub label: String,
    pub language: Option<String>,
    pub selected: bool,
}

/// Download URL and headers from a media server. `Debug` redacts header values.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerDownload {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub subtitles: Vec<StreamSubtitle>,
}

impl fmt::Debug for ServerDownload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerDownload")
            .field("url_present", &!self.url.is_empty())
            .field("header_keys", &self.headers.keys().collect::<Vec<_>>())
            .field("subtitles", &self.subtitles.len())
            .finish()
    }
}

/// Prepared server playback session. `Debug` redacts header values and playback URL query tokens.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerPlaybackSession {
    pub target: ServerPlaybackTarget,
    pub media_source_id: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub subtitles: Vec<StreamSubtitle>,
    pub play_session_id: Option<String>,
    pub play_method: ServerPlayMethod,
    pub audio_tracks: Vec<ServerTrack>,
    pub burn_in_subtitles: Vec<ServerTrack>,
    pub transcode_reasons: Vec<String>,
}

impl fmt::Debug for ServerPlaybackSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerPlaybackSession")
            .field("item_id", &self.target.item.item_id)
            .field("media_source_id", &self.media_source_id)
            .field("play_method", &self.play_method)
            .field("play_session_id", &self.play_session_id)
            .field("header_keys", &self.headers.keys().collect::<Vec<_>>())
            .field("audio_tracks", &self.audio_tracks.len())
            .field("burn_in_subtitles", &self.burn_in_subtitles.len())
            .field("transcode_reasons", &self.transcode_reasons)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerPlaybackEventType {
    Start,
    Progress,
    Pause,
    Resume,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPlaybackEvent {
    pub event_type: ServerPlaybackEventType,
    pub position_ms: i64,
    pub is_paused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerFailure {
    AuthRequired,
    Forbidden,
    Unreachable,
    Unsupported,
    NotFound,
    Incomplete,
    RemotePlaybackBlocked,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerError {
    pub failure: ServerFailure,
    pub message: String,
}

impl ServerError {
    pub fn new(failure: ServerFailure, message: impl Into<String>) -> Self {
        Self {
            failure,
            message: message.into(),
        }
    }

    pub fn from_failure(failure: ServerFailure) -> Self {
        Self {
            failure,
            message: format!("{failure:?}"),
        }
    }

    pub fn to_app_error(&self) -> AppError {
        match self.failure {
            ServerFailure::AuthRequired | ServerFailure::Forbidden => {
                AppError::Auth(self.message.clone())
            }
            ServerFailure::NotFound => AppError::NotFound(self.message.clone()),
            ServerFailure::Unsupported => AppError::InvalidArgument(self.message.clone()),
            ServerFailure::Unreachable
            | ServerFailure::Incomplete
            | ServerFailure::RemotePlaybackBlocked
            | ServerFailure::Failed => AppError::Network(self.message.clone()),
        }
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.failure, self.message)
    }
}

impl std::error::Error for ServerError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServerCapability {
    Search,
    ExternalIdLookup,
    UserStateRead,
    UserStateWrite,
    Transcoding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerIndexEntry {
    pub item_id: String,
    pub ids: ExternalIds,
    pub year: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServerTitleQuery {
    pub ids: ExternalIds,
    pub name: Option<String>,
    pub year: Option<i32>,
    pub original_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEpisode {
    pub item_id: String,
    pub premiere_date: Option<String>,
}

pub fn encode_path_segment(value: &str) -> String {
    utf8_percent_encode(value, PATH_SEGMENT_ENCODE).to_string()
}

pub fn sanitize_header_value(value: &str) -> String {
    value
        .chars()
        .filter(|&c| c >= ' ' && c <= '~' && c != '"')
        .collect()
}

pub fn sanitize_ascii_header_value(value: &str) -> String {
    value.chars().filter(|&c| (' '..='~').contains(&c)).collect()
}

pub fn normalize_server_address(input: &str, api_path: &str) -> Option<String> {
    let mut raw = input.trim().trim_end_matches('/').to_owned();
    if raw.is_empty() {
        return None;
    }
    if !raw.contains("://") {
        raw = format!("http://{raw}");
    }
    let mut url = Url::parse(&raw).ok()?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }
    if url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let mut path = url.path().trim_end_matches('/').to_owned();
    for suffix in ["/web/index.html", "/web"] {
        if let Some(stripped) = path.strip_suffix(suffix) {
            path = stripped.trim_end_matches('/').to_owned();
        }
    }
    if !api_path.is_empty()
        && let Some(new_len) = path.len().checked_sub(api_path.len())
        && path
            .as_bytes()
            .get(new_len..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(api_path.as_bytes()))
        && path.is_char_boundary(new_len)
    {
        path.truncate(new_len);
    }
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string().trim_end_matches('/').to_owned())
}

pub fn build_server_url(
    base_url: &str,
    path: &str,
    query: &[(&str, &str)],
) -> Result<String, ServerError> {
    let trimmed_base = base_url.trim();
    if trimmed_base.is_empty() {
        return Err(ServerError::new(
            ServerFailure::NotFound,
            "server base URL must not be empty",
        ));
    }
    let mut url = Url::parse(trimmed_base)
        .map_err(|e| ServerError::new(ServerFailure::NotFound, format!("invalid base URL: {e}")))?;
    if (url.scheme() != "http" && url.scheme() != "https")
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(ServerError::new(
            ServerFailure::NotFound,
            "invalid server base URL",
        ));
    }
    if !path.starts_with('/') || path.starts_with("//") {
        return Err(ServerError::new(
            ServerFailure::NotFound,
            "server request path must start with a single '/'",
        ));
    }
    if path
        .chars()
        .any(|c| matches!(c, '?' | '#' | '\\') || c.is_control())
    {
        return Err(ServerError::new(
            ServerFailure::NotFound,
            "server request path contains forbidden characters",
        ));
    }
    for seg in path.split('/') {
        let lower = seg.to_ascii_lowercase();
        let decoded = percent_encoding::percent_decode_str(seg).decode_utf8_lossy();
        if seg == ".."
            || decoded == ".."
            || lower == "%2e%2e"
            || lower == ".%2e"
            || lower == "%2e."
            || seg == "."
            || decoded == "."
        {
            return Err(ServerError::new(
                ServerFailure::NotFound,
                "server request path must not contain traversal segments",
            ));
        }
    }
    let base_prefix = url.path().trim_end_matches('/').to_owned();
    let combined = format!("{base_prefix}{path}");
    url.set_path(&combined);
    let final_path = url.path();
    let stays_under_prefix = if base_prefix.is_empty() {
        final_path.starts_with('/')
    } else {
        final_path == base_prefix
            || final_path
                .strip_prefix(&base_prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    if !stays_under_prefix {
        return Err(ServerError::new(
            ServerFailure::NotFound,
            "server request path escapes base URL prefix",
        ));
    }
    url.set_fragment(None);
    url.set_query(None);
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in query {
            pairs.append_pair(k, v);
        }
    }
    Ok(url.to_string())
}

pub fn query_param_ci(url: &str, name: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k.eq_ignore_ascii_case(name) {
            return Some(v.into_owned());
        }
    }
    None
}

/// Returns `true` only when both URLs parse to identical non-opaque origins (scheme, host, default port).
pub fn is_same_origin(base_url: &str, target_url: &str) -> bool {
    let (Ok(base), Ok(target)) = (Url::parse(base_url), Url::parse(target_url)) else {
        return false;
    };
    let base_origin = base.origin();
    base_origin.is_tuple() && base_origin == target.origin()
}

const SENSITIVE_URL_QUERY_KEYS: &[&str] = &[
    "token",
    "api_key",
    "apikey",
    "access_token",
    "refresh_token",
    "x-emby-token",
    "x-mediabrowser-token",
    "x-plex-token",
];

/// Strips sensitive authentication query parameters (`token`, `api_key`, etc.) from URLs
/// before logging, caching, error reporting, or UI display.
pub fn scrub_url_tokens(input: &str) -> String {
    let Ok(mut parsed) = Url::parse(input) else {
        return redact_sensitive(input);
    };
    let has_sensitive = parsed
        .query_pairs()
        .any(|(k, _)| SENSITIVE_URL_QUERY_KEYS.contains(&k.to_ascii_lowercase().as_str()));
    if has_sensitive {
        let kept: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| !SENSITIVE_URL_QUERY_KEYS.contains(&k.to_ascii_lowercase().as_str()))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if kept.is_empty() {
            parsed.set_query(None);
        } else {
            let mut pairs = parsed.query_pairs_mut();
            pairs.clear();
            for (k, v) in kept {
                pairs.append_pair(&k, &v);
            }
        }
    }
    redact_sensitive(parsed.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_server_url_validates_base_and_rejects_traversal_and_injection() {
        assert_eq!(
            build_server_url("  https://srv.example/plex/  ", "/library/sections", &[("type", "1")]).unwrap(),
            "https://srv.example/plex/library/sections?type=1"
        );
        assert!(build_server_url("", "/items", &[]).is_err());
        assert!(build_server_url("ftp://srv.example", "/items", &[]).is_err());
        assert!(build_server_url("http://user:pass@srv.example", "/items", &[]).is_err());
        assert!(build_server_url("http://srv.example", "items", &[]).is_err());
        assert!(build_server_url("http://srv.example", "//evil.example/x", &[]).is_err());
        assert!(build_server_url("http://srv.example", "/items?admin=1", &[]).is_err());
        assert!(build_server_url("http://srv.example", "/items#frag", &[]).is_err());
        assert!(build_server_url("http://srv.example", "/items\\evil", &[]).is_err());
        assert!(build_server_url("http://srv.example", "/items\r\n", &[]).is_err());
        assert!(build_server_url("http://srv.example/sub", "/../admin", &[]).is_err());
        assert!(build_server_url("http://srv.example/sub", "/%2e%2e/admin", &[]).is_err());
        assert!(build_server_url("http://srv.example/sub", "/./items", &[]).is_err());
    }
}
