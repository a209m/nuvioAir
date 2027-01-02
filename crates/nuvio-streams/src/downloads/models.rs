use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use nuvio_core::AppError;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::models::{StreamItem, StreamSubtitle, now_unix_ms};

pub const DEFAULT_DOWNLOAD_CONCURRENCY: usize = 3;
pub const MIN_DOWNLOAD_CONCURRENCY: usize = 1;
pub const MAX_DOWNLOAD_CONCURRENCY: usize = 6;
pub const MAX_TRANSIENT_RETRIES: u32 = 10;
pub const MAX_DOWNLOAD_ATTEMPTS: u32 = 3;
pub const MAX_RANGE_RESTARTS: u32 = 2;
pub const DEFAULT_RETRY_BASE_DELAY: Duration = Duration::from_secs(2);
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);
pub const PROGRESS_THROTTLE_INTERVAL: Duration = Duration::from_secs(1);
pub const DEFAULT_DOWNLOAD_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

const SAFE_MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "avi", "mov", "m4v", "ts", "m2ts", "wmv", "flv", "mpg", "mpeg", "ogv",
    "3gp",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl DownloadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Downloading => "Downloading",
            Self::Paused => "Paused",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" => Self::Queued,
            "downloading" => Self::Downloading,
            "paused" => Self::Paused,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" | "canceled" => Self::Cancelled,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadTorrentSource {
    pub info_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_idx: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default)]
    pub trackers: Vec<String>,
}

/// Metadata persisted in SQLite `downloads.source_json` and `<item_dir>/manifest.json`.
/// `Debug` redacts `source_headers`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadSourceMeta {
    pub content_type: String,
    pub parent_meta_id: String,
    pub parent_meta_type: String,
    pub video_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_number: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_title: Option<String>,
    pub stream_title: String,
    pub provider_name: String,
    pub source_url: String,
    #[serde(default)]
    pub source_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub is_media_server_download: bool,
    pub extension: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub torrent_source: Option<DownloadTorrentSource>,
    #[serde(default)]
    pub source_subtitles: Vec<StreamSubtitle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

impl fmt::Debug for DownloadSourceMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DownloadSourceMeta")
            .field("parent_meta_id", &self.parent_meta_id)
            .field("video_id", &self.video_id)
            .field("title", &self.title)
            .field("extension", &self.extension)
            .field("is_media_server_download", &self.is_media_server_download)
            .field("header_keys", &self.source_headers.keys().collect::<Vec<_>>())
            .field("source_subtitles", &self.source_subtitles.len())
            .field("has_torrent", &self.torrent_source.is_some())
            .field("error_message", &self.error_message)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadItem {
    /// Opaque 32-char lowercase hex identifier (safe on all filesystems; never derived from title).
    pub id: String,
    pub profile_index: i64,
    pub logical_key: String,
    /// Absolute path to `<downloads_root>/<id>/media.<safe_ext>`.
    pub local_path: String,
    pub status: DownloadStatus,
    pub meta: DownloadSourceMeta,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl DownloadItem {
    pub fn is_playable(&self) -> bool {
        self.status == DownloadStatus::Completed && !self.local_path.trim().is_empty()
    }

    pub fn progress_fraction(&self) -> f32 {
        match self.total_bytes {
            Some(total) if total > 0 => (self.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DownloadEnqueueRequest {
    pub profile_index: i64,
    pub content_type: String,
    pub parent_meta_id: String,
    pub parent_meta_type: String,
    pub video_id: String,
    pub title: String,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub episode_title: Option<String>,
    pub stream: StreamItem,
    pub is_media_server_download: bool,
    pub p2p_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadEnqueueOutcome {
    pub id: String,
    pub replaced: bool,
    pub local_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadProgressEvent {
    pub id: String,
    pub status: DownloadStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bytes_per_sec: Option<u64>,
    pub error_message: Option<String>,
}

/// EMA download speed tracker matching NuvioDesktop `DownloadSpeeds.kt` (`0.7 * old + 0.3 * new`).
#[derive(Debug, Default)]
pub struct DownloadSpeedTracker {
    samples: HashMap<String, (u64, i64)>,
    speeds: HashMap<String, u64>,
}

impl DownloadSpeedTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, id: &str, downloaded_bytes: u64, at_ms: i64) -> Option<u64> {
        let prev = self.samples.insert(id.to_owned(), (downloaded_bytes, at_ms));
        let Some((prev_bytes, prev_ms)) = prev else {
            return self.speeds.get(id).copied();
        };
        if at_ms <= prev_ms || downloaded_bytes < prev_bytes {
            return self.speeds.get(id).copied();
        }
        let elapsed_ms = at_ms.saturating_sub(prev_ms) as u64;
        if elapsed_ms == 0 {
            return self.speeds.get(id).copied();
        }
        let delta = downloaded_bytes.saturating_sub(prev_bytes);
        let instant_bps = delta.saturating_mul(1_000) / elapsed_ms;
        let ema = match self.speeds.get(id).copied() {
            Some(old) => (old.saturating_mul(7) + instant_bps.saturating_mul(3)) / 10,
            None => instant_bps,
        };
        self.speeds.insert(id.to_owned(), ema);
        Some(ema)
    }

    pub fn remove(&mut self, id: &str) {
        self.samples.remove(id);
        self.speeds.remove(id);
    }
}

/// Generates an opaque 32-char lowercase hex ID (128 bits of CSPRNG entropy) safe across all OSes.
pub fn generate_opaque_id() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

/// Verifies an ID is strictly lowercase/ASCII alphanumeric (or `-`), non-empty, and traversal-free.
pub fn is_safe_opaque_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn build_logical_key(
    parent_meta_id: &str,
    season_number: Option<i32>,
    episode_number: Option<i32>,
) -> String {
    match (season_number, episode_number) {
        (Some(s), Some(e)) => format!("{}|{s}|{e}", parent_meta_id.trim()),
        _ => format!("{}|movie", parent_meta_id.trim()),
    }
}

/// Returns an allowlisted media file extension (`mp4` fallback). Never emits untrusted extensions.
pub fn safe_media_extension(source_url: &str, hint_filename: Option<&str>) -> String {
    extract_allowlisted_ext(source_url)
        .or_else(|| hint_filename.and_then(extract_allowlisted_ext))
        .unwrap_or("mp4")
        .to_owned()
}

fn extract_allowlisted_ext(raw: &str) -> Option<&'static str> {
    let base = raw
        .split(['?', '#'])
        .next()
        .unwrap_or(raw)
        .trim();
    let suffix = base.rsplit('.').next()?.trim().to_ascii_lowercase();
    SAFE_MEDIA_EXTENSIONS
        .iter()
        .copied()
        .find(|&ext| ext == suffix)
}

/// Rejects `.m3u8`, `.mpd`, `.torrent`, `magnet:`, non-HTTP(S) schemes, and ClearKey-protected streams.
pub fn validate_download_stream(
    url: Option<&str>,
    clear_keys: Option<&str>,
    has_p2p_source: bool,
) -> Result<(), AppError> {
    if clear_keys.is_some_and(|k| !k.trim().is_empty()) {
        return Err(AppError::InvalidArgument(
            "ClearKey-protected streams cannot be downloaded for offline playback".to_owned(),
        ));
    }
    if has_p2p_source && url.is_none_or(|u| u.trim().is_empty()) {
        return Ok(());
    }
    let raw = url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::InvalidArgument("download URL is missing".to_owned()))?;
    if !is_supported_download_url(raw) {
        return Err(AppError::InvalidArgument(format!(
            "unsupported download URL format (HLS .m3u8, DASH .mpd, and .torrent are rejected)"
        )));
    }
    Ok(())
}

/// Returns `true` for direct HTTP(S) download URLs, explicitly rejecting `.m3u8`, `.mpd`, `.torrent`,
/// and `magnet:` URLs.
pub fn is_supported_download_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("magnet:") {
        return false;
    }
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    let path_lower = parsed.path().to_ascii_lowercase();
    if path_lower.ends_with(".m3u8")
        || path_lower.ends_with(".mpd")
        || path_lower.ends_with(".torrent")
        || lower.contains(".m3u8?")
        || lower.contains(".mpd?")
        || lower.contains(".torrent?")
    {
        return false;
    }
    true
}

/// Returns `true` only for explicit media server direct-download endpoints
/// (Jellyfin/Emby `/Items/<id>/Download`, Plex `/library/parts/<part_id>/...?download=1`,
/// Silo `/api/v2/direct-download?file_id=<id>`).
pub fn is_media_server_download_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if host.is_empty() || host.contains('%') {
        return false;
    }
    if has_dot_or_invalid_raw_segment(trimmed) {
        return false;
    }
    let segments: Vec<&str> = parsed.path().split('/').filter(|s| !s.is_empty()).collect();
    if segments.iter().any(|&seg| is_dot_segment(seg)) {
        return false;
    }
    if segments.len() >= 3 {
        let n = segments.len();
        if segments[n - 3].eq_ignore_ascii_case("items")
            && !segments[n - 2].trim().is_empty()
            && segments[n - 1].eq_ignore_ascii_case("download")
        {
            return true;
        }
        if segments[n - 3].eq_ignore_ascii_case("api")
            && segments[n - 2].eq_ignore_ascii_case("v2")
            && segments[n - 1].eq_ignore_ascii_case("direct-download")
            && parsed
                .query_pairs()
                .any(|(k, v)| k.eq_ignore_ascii_case("file_id") && !v.trim().is_empty())
        {
            return true;
        }
    }
    let is_plex_part = segments.windows(3).any(|w| {
        w[0].eq_ignore_ascii_case("library")
            && w[1].eq_ignore_ascii_case("parts")
            && !w[2].trim().is_empty()
    });
    is_plex_part
        && parsed
            .query_pairs()
            .any(|(k, v)| k.eq_ignore_ascii_case("download") && v == "1")
}

fn has_dot_or_invalid_raw_segment(trimmed: &str) -> bool {
    let Some((_, after_scheme)) = trimmed.split_once("://") else {
        return true;
    };
    let path_and_rest = after_scheme.split_once('/').map(|(_, p)| p).unwrap_or("");
    let raw_path = path_and_rest.split(['?', '#']).next().unwrap_or("");
    if raw_path.contains('\\') {
        return true;
    }
    raw_path
        .split('/')
        .filter(|s| !s.is_empty())
        .any(is_dot_segment)
}

fn is_dot_segment(seg: &str) -> bool {
    if seg == "." || seg == ".." {
        return true;
    }
    let decoded = percent_encoding::percent_decode_str(seg).decode_utf8_lossy();
    decoded == "." || decoded == ".."
}

/// Canonicalizes a 40-hex BTv1 or 32-char base32 BTv1 info hash into lowercase 40-hex (`P1-24`).
pub fn canonicalize_info_hash(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.len() == 40 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(trimmed.to_ascii_lowercase());
    }
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(trimmed.to_ascii_lowercase());
    }
    if trimmed.len() == 32 {
        let bytes = decode_base32_rfc4648(trimmed)?;
        if bytes.len() == 20 {
            return Ok(hex::encode(bytes));
        }
    }
    Err(AppError::InvalidArgument(format!(
        "invalid torrent info_hash length/encoding"
    )))
}

fn decode_base32_rfc4648(input: &str) -> Result<Vec<u8>, AppError> {
    let mut buffer: u32 = 0;
    let mut bits_left: u32 = 0;
    let mut out = Vec::with_capacity((input.len() * 5) / 8);
    for ch in input.bytes() {
        let val: u32 = match ch.to_ascii_uppercase() {
            b'A'..=b'Z' => (ch.to_ascii_uppercase() - b'A') as u32,
            b'2'..=b'7' => (ch - b'2' + 26) as u32,
            _ => {
                return Err(AppError::InvalidArgument(
                    "invalid base32 character in info_hash".to_owned(),
                ));
            }
        };
        buffer = (buffer << 5) | val;
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xff) as u8);
        }
    }
    Ok(out)
}

pub fn clamp_concurrency(requested: usize) -> usize {
    requested.clamp(MIN_DOWNLOAD_CONCURRENCY, MAX_DOWNLOAD_CONCURRENCY)
}

/// Returns `true` for credential/auth/token headers that must never be written to SQLite,
/// `manifest.json`, or IPC responses, and must be stripped on cross-origin redirects.
pub fn is_sensitive_header_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-emby-token"
            | "x-emby-authorization"
            | "x-mediabrowser-token"
            | "x-plex-token"
            | "x-api-key"
    ) || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("auth")
}

/// Splits sanitized headers into `(non_sensitive_headers, sensitive_headers)`.
pub fn split_request_headers(
    headers: Option<&BTreeMap<String, String>>,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let mut public = BTreeMap::new();
    let mut sensitive = BTreeMap::new();
    for (k, v) in sanitize_request_headers(headers) {
        if is_sensitive_header_name(&k) {
            sensitive.insert(k, v);
        } else {
            public.insert(k, v);
        }
    }
    (public, sensitive)
}

pub fn sanitize_request_headers(
    headers: Option<&BTreeMap<String, String>>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(map) = headers else {
        return out;
    };
    for (k, v) in map {
        let key = k.trim();
        let val = v.trim();
        if key.is_empty()
            || val.is_empty()
            || key.eq_ignore_ascii_case("range")
            || key.eq_ignore_ascii_case("accept-encoding")
        {
            continue;
        }
        out.insert(key.to_owned(), val.to_owned());
    }
    out
}

pub(crate) fn current_unix_ms() -> i64 {
    now_unix_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_media_server_download_url_requires_exact_provider_shapes_and_blocks_tricks() {
        assert!(is_media_server_download_url("http://192.168.1.10:8096/Items/abc-1/Download"));
        assert!(is_media_server_download_url("https://jf.example/jellyfin/items/42/download?api_key=x"));
        assert!(is_media_server_download_url("http://192.168.1.10:32400/library/parts/1001/file.mkv?download=1"));
        assert!(is_media_server_download_url("http://192.168.1.10:32400/library/parts/1001?DOWNLOAD=1"));
        assert!(is_media_server_download_url("https://silo.local/api/v2/direct-download?file_id=f123"));

        // Rejected near-misses, traversal, userinfo, and percent-encoded hosts.
        assert!(!is_media_server_download_url("http://192.168.1.10/download"));
        assert!(!is_media_server_download_url("http://192.168.1.10/other/1/download"));
        assert!(!is_media_server_download_url("http://192.168.1.10/items//download"));
        assert!(!is_media_server_download_url("http://192.168.1.10/items/1/../download"));
        assert!(!is_media_server_download_url("http://192.168.1.10/items/1/x/../download"));
        assert!(!is_media_server_download_url("http://192.168.1.10/items/%2e%2e/download"));
        assert!(!is_media_server_download_url("http://192.168.1.10/items/./download"));
        assert!(!is_media_server_download_url("http://192.168.1.10/random?download=1"));
        assert!(!is_media_server_download_url("http://192.168.1.10/library/parts/1001/file.mkv"));
        assert!(!is_media_server_download_url("https://silo.local/api/v2/direct-download"));
        assert!(!is_media_server_download_url("https://silo.local/api/v2/direct-download?file_id="));
        assert!(!is_media_server_download_url("http://user@192.168.1.10/Items/1/Download"));
        assert!(!is_media_server_download_url("ftp://192.168.1.10/Items/1/Download"));
        assert!(!is_media_server_download_url("http://[fe80::1%25eth0]/Items/1/Download"));
    }

    #[test]
    fn speed_tracker_handles_backward_clock_skew_and_extreme_timestamps() {
        let mut tracker = DownloadSpeedTracker::new();
        assert_eq!(tracker.update("d1", 100, 1_000), None);
        assert_eq!(tracker.update("d1", 1_100, 2_000), Some(1_000));
        // Backward skew returns previous speed without panicking or producing bogus values.
        assert_eq!(tracker.update("d1", 2_000, 500), Some(1_000));
        // Extreme jump from i64::MIN to i64::MAX must not overflow.
        assert_eq!(tracker.update("d2", 0, i64::MIN), None);
        let _ = tracker.update("d2", 100, i64::MAX);
    }
}
