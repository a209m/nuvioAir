pub mod preparer;
pub mod premiumize;
pub mod realdebrid;
pub mod selectors;
pub mod torbox;

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use nuvio_core::{AppError, SecretVault};
use serde::{Deserialize, Serialize};

use crate::models::{StreamClientResolve, StreamItem, now_unix_ms};

pub use preparer::{
    BACKGROUND_PREPARES_PER_HOUR_WINDOW_MS, BACKGROUND_PREPARES_PER_MINUTE_WINDOW_MS,
    DirectDebridStreamPreparer, MAX_BACKGROUND_PREPARES_PER_HOUR,
    MAX_BACKGROUND_PREPARES_PER_MINUTE, PrepareBudget,
};
pub use premiumize::PremiumizeClient;
pub use realdebrid::RealDebridClient;
pub use selectors::{
    PremiumizeDirectDownloadFileDto, PremiumizeDirectDownloadFileSelector,
    RealDebridFileSelector, RealDebridTorrentFileDto, TorboxFileSelector, TorboxTorrentFileDto,
};
pub use torbox::{CLOUD_LIST_RESPONSE_MAX_BYTES, TorboxClient, resolve_torbox_alias_matches};

pub const TORBOX_ID: &str = "torbox";
pub const PREMIUMIZE_ID: &str = "premiumize";
pub const REAL_DEBRID_ID: &str = "realdebrid";
pub const DEBRID_RESOLVE_CACHE_TTL_MS: i64 = 15 * 60 * 1_000;
pub const MAX_DEBRID_RESOLVE_ENTRIES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DebridProviderCapability {
    ClientResolve,
    LocalTorrentCacheCheck,
    LocalTorrentResolve,
    CloudLibrary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DebridProviderAuthMethod {
    ApiKey,
    DeviceCode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebridProvider {
    pub id: &'static str,
    pub display_name: &'static str,
    pub short_name: &'static str,
    pub visible_in_ui: bool,
    pub auth_method: DebridProviderAuthMethod,
    pub capabilities: &'static [DebridProviderCapability],
}

impl DebridProvider {
    pub fn supports(&self, cap: DebridProviderCapability) -> bool {
        self.capabilities.contains(&cap)
    }
}

pub struct DebridProviders;

impl DebridProviders {
    pub const TORBOX: DebridProvider = DebridProvider {
        id: TORBOX_ID,
        display_name: "Torbox",
        short_name: "TB",
        visible_in_ui: true,
        auth_method: DebridProviderAuthMethod::DeviceCode,
        capabilities: &[
            DebridProviderCapability::ClientResolve,
            DebridProviderCapability::LocalTorrentCacheCheck,
            DebridProviderCapability::LocalTorrentResolve,
            DebridProviderCapability::CloudLibrary,
        ],
    };

    pub const PREMIUMIZE: DebridProvider = DebridProvider {
        id: PREMIUMIZE_ID,
        display_name: "Premiumize",
        short_name: "PM",
        visible_in_ui: true,
        auth_method: DebridProviderAuthMethod::DeviceCode,
        capabilities: &[
            DebridProviderCapability::ClientResolve,
            DebridProviderCapability::LocalTorrentCacheCheck,
            DebridProviderCapability::LocalTorrentResolve,
            DebridProviderCapability::CloudLibrary,
        ],
    };

    /// Hidden compatibility provider (`visible_in_ui = false`, `ClientResolve` only).
    pub const REAL_DEBRID: DebridProvider = DebridProvider {
        id: REAL_DEBRID_ID,
        display_name: "Real-Debrid",
        short_name: "RD",
        visible_in_ui: false,
        auth_method: DebridProviderAuthMethod::ApiKey,
        capabilities: &[DebridProviderCapability::ClientResolve],
    };

    pub fn all() -> &'static [DebridProvider] {
        const ALL: [DebridProvider; 3] = [
            DebridProviders::TORBOX,
            DebridProviders::PREMIUMIZE,
            DebridProviders::REAL_DEBRID,
        ];
        &ALL
    }

    pub fn visible() -> Vec<&'static DebridProvider> {
        Self::all().iter().filter(|p| p.visible_in_ui).collect()
    }

    pub fn by_id(id: &str) -> Option<&'static DebridProvider> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return None;
        }
        Self::all()
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(trimmed))
    }

    pub fn display_name(id: &str) -> String {
        if let Some(p) = Self::by_id(id) {
            return p.display_name.to_owned();
        }
        let cleaned = id.trim();
        if cleaned.is_empty() {
            return "Debrid".to_owned();
        }
        cleaned
            .replace(['-', '_'], " ")
            .split_whitespace()
            .map(|part| {
                let mut ch = part.chars();
                match ch.next() {
                    None => String::new(),
                    Some(first) => {
                        let mut s = first.to_uppercase().to_string();
                        s.push_str(&ch.as_str().to_lowercase());
                        s
                    }
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn short_name(id: &str) -> String {
        if let Some(p) = Self::by_id(id) {
            return p.short_name.to_owned();
        }
        id.trim().to_uppercase()
    }
}

/// Vault key format strictly enforcing `p{idx}:debrid:{provider}_api_key` (never SQLite).
pub fn debrid_vault_key(profile_index: i64, provider_id: &str) -> Result<String, AppError> {
    let provider = DebridProviders::by_id(provider_id).ok_or_else(|| {
        AppError::InvalidArgument(format!("unknown debrid provider: {provider_id}"))
    })?;
    Ok(format!("p{profile_index}:debrid:{}_api_key", provider.id))
}

pub fn get_debrid_api_key(
    vault: &SecretVault,
    profile_index: i64,
    provider_id: &str,
) -> Result<Option<String>, AppError> {
    let key = debrid_vault_key(profile_index, provider_id)?;
    vault.get_secret(&key)
}

pub fn set_debrid_api_key(
    vault: &SecretVault,
    profile_index: i64,
    provider_id: &str,
    api_key: &str,
) -> Result<(), AppError> {
    let key = debrid_vault_key(profile_index, provider_id)?;
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        vault.delete_secret(&key)
    } else {
        vault.set_secret(&key, trimmed)
    }
}

pub fn delete_debrid_api_key(
    vault: &SecretVault,
    profile_index: i64,
    provider_id: &str,
) -> Result<(), AppError> {
    let key = debrid_vault_key(profile_index, provider_id)?;
    vault.delete_secret(&key)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebridDeviceAuthorization {
    pub provider_id: String,
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub friendly_verification_url: String,
    pub interval_seconds: u64,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebridDeviceTokenResult {
    Authorized { access_token: String },
    Pending,
    Expired,
    Unsupported,
    Failed(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDebridCachedItem {
    pub name: Option<String>,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebridResolveResult {
    Success {
        url: String,
        filename: Option<String>,
        video_size: Option<u64>,
    },
    MissingApiKey,
    NotCached,
    Stale,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CloudLibraryItemType {
    Torrent,
    Usenet,
    WebDownload,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudLibraryFile {
    pub id: Option<String>,
    pub name: String,
    pub size_bytes: Option<u64>,
    pub mime_type: Option<String>,
    pub playable: bool,
    pub playback_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloudLibraryItem {
    pub provider_id: String,
    pub provider_name: String,
    pub id: String,
    pub item_type: CloudLibraryItemType,
    pub name: String,
    pub status: Option<String>,
    pub size_bytes: Option<u64>,
    pub progress_fraction: Option<f32>,
    pub files: Vec<CloudLibraryFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudLibraryPlaybackResult {
    Success {
        url: String,
        filename: Option<String>,
        video_size_bytes: Option<u64>,
    },
    NotPlayable,
    Failed(Option<String>),
}

/// 15-minute in-memory debrid resolve cache keyed by provider, key fingerprint, identity, and episode.
#[derive(Debug, Default)]
pub struct DebridResolveCache {
    entries: Mutex<HashMap<String, (DebridResolveResult, i64)>>,
}

impl DebridResolveCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn build_key(
        provider_id: &str,
        api_key: &str,
        stream: &StreamItem,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> Option<String> {
        let trimmed_key = api_key.trim();
        if trimmed_key.is_empty() {
            return None;
        }
        let fp = stable_fingerprint(trimmed_key);
        if let Some(resolve) = &stream.client_resolve {
            let identity = resolve
                .info_hash
                .as_deref()
                .or(resolve.magnet_uri.as_deref())
                .or(resolve.torrent_name.as_deref())
                .or(resolve.filename.as_deref())?;
            let fname = resolve
                .filename
                .as_deref()
                .or(stream.behavior_hints.filename.as_deref())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let s = season.or(resolve.season).map(|v| v.to_string()).unwrap_or_default();
            let e = episode.or(resolve.episode).map(|v| v.to_string()).unwrap_or_default();
            let idx = resolve.file_idx.map(|v| v.to_string()).unwrap_or_default();
            return Some(format!(
                "{}|{}|{}|{}|{}|{}|{}",
                provider_id.to_ascii_lowercase(),
                fp,
                identity.trim().to_ascii_lowercase(),
                idx,
                fname,
                s,
                e
            ));
        }
        let identity = stream
            .info_hash
            .as_deref()
            .or_else(|| stream.torrent_magnet_uri())
            .or(stream.behavior_hints.filename.as_deref())?;
        let fname = stream
            .behavior_hints
            .filename
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let s = season.map(|v| v.to_string()).unwrap_or_default();
        let e = episode.map(|v| v.to_string()).unwrap_or_default();
        let idx = stream.file_idx.map(|v| v.to_string()).unwrap_or_default();
        Some(format!(
            "{}|{}|{}|{}|{}|{}|{}",
            provider_id.to_ascii_lowercase(),
            fp,
            identity.trim().to_ascii_lowercase(),
            idx,
            fname,
            s,
            e
        ))
    }

    pub fn get(&self, key: &str) -> Option<DebridResolveResult> {
        self.get_at(key, now_unix_ms())
    }

    pub fn get_at(&self, key: &str, now_ms: i64) -> Option<DebridResolveResult> {
        let mut map = self.entries.lock().ok()?;
        let (res, cached_at) = map.get(key)?.clone();
        if now_ms >= cached_at && now_ms.saturating_sub(cached_at) <= DEBRID_RESOLVE_CACHE_TTL_MS {
            Some(res)
        } else {
            map.remove(key);
            None
        }
    }

    pub fn put(&self, key: String, result: DebridResolveResult) {
        self.put_at(key, result, now_unix_ms());
    }

    pub fn put_at(&self, key: String, result: DebridResolveResult, now_ms: i64) {
        if matches!(result, DebridResolveResult::Success { .. })
            && let Ok(mut map) = self.entries.lock()
        {
            map.retain(|_, (_, cached_at)| {
                now_ms >= *cached_at
                    && now_ms.saturating_sub(*cached_at) <= DEBRID_RESOLVE_CACHE_TTL_MS
            });
            if !map.contains_key(&key)
                && map.len() >= MAX_DEBRID_RESOLVE_ENTRIES
                && let Some(oldest_key) = map
                    .iter()
                    .min_by_key(|(_, (_, cached_at))| *cached_at)
                    .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
            map.insert(key, (result, now_ms));
        }
    }

    pub fn remove(&self, key: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(key);
        }
    }
}

pub(crate) fn stable_fingerprint(input: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

pub(crate) fn encode_form_value(value: &str) -> String {
    const UNRESERVED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(value, UNRESERVED)
        .to_string()
        .replace("%20", "+")
}

pub(crate) fn encode_query_component(value: &str) -> String {
    crate::addons::manifest::encode_addon_path_segment(value)
}

pub(crate) fn build_magnet_uri(resolve: &StreamClientResolve) -> Option<String> {
    if let Some(m) = resolve.magnet_uri.as_deref().filter(|s| !s.trim().is_empty()) {
        return Some(m.to_owned());
    }
    let hash = resolve.info_hash.as_deref().filter(|s| !s.trim().is_empty())?;
    let mut out = format!("magnet:?xt=urn:btih:{hash}");
    let mut seen = HashSet::new();
    for src in &resolve.sources {
        let trimmed = src.trim();
        if trimmed.is_empty()
            || trimmed
                .as_bytes()
                .get(..4)
                .is_some_and(|b| b.eq_ignore_ascii_case(b"dht:"))
        {
            continue;
        }
        let tracker = trimmed.strip_prefix("tracker:").unwrap_or(trimmed).trim();
        if !tracker.is_empty() && seen.insert(tracker.to_owned()) {
            out.push_str("&tr=");
            out.push_str(&encode_query_component(tracker));
        }
    }
    Some(out)
}

pub(crate) fn is_playable_cloud_file(name: &str, mime_type: Option<&str>) -> bool {
    if mime_type
        .map(str::to_ascii_lowercase)
        .is_some_and(|m| m.starts_with("video/"))
    {
        return true;
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "3g2"
            | "3gp"
            | "avi"
            | "divx"
            | "flv"
            | "m2ts"
            | "m4v"
            | "mkv"
            | "mov"
            | "mp4"
            | "mpeg"
            | "mpg"
            | "mts"
            | "ogm"
            | "ogv"
            | "ts"
            | "webm"
            | "wmv"
    )
}

pub(crate) async fn read_response_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<(String, bool), AppError> {
    if let Some(len) = response.content_length()
        && len > max_bytes as u64
    {
        return Ok(("\n...[truncated]".to_owned(), true));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| AppError::Network(format!("debrid response read error: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Ok(("\n...[truncated]".to_owned(), true));
        }
        buf.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let truncated = text.ends_with("\n...[truncated]");
    Ok((text, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn success(i: usize) -> DebridResolveResult {
        DebridResolveResult::Success {
            url: format!("https://debrid.example.com/{i}.mkv"),
            filename: None,
            video_size: None,
        }
    }

    #[test]
    fn debrid_resolve_cache_prunes_expired_and_caps_entries() {
        let cache = DebridResolveCache::new();
        for i in 0..10 {
            cache.put_at(format!("expired-{i}"), success(i), 1_000);
        }
        let fresh_base = 1_000 + DEBRID_RESOLVE_CACHE_TTL_MS + 1;
        for i in 0..260 {
            cache.put_at(format!("fresh-{i}"), success(i), fresh_base + i as i64);
        }
        assert_eq!(cache.entries.lock().unwrap().len(), MAX_DEBRID_RESOLVE_ENTRIES);
        for i in 0..10 {
            assert!(cache.get_at(&format!("expired-{i}"), fresh_base + 260).is_none());
        }
        for i in 0..4 {
            assert!(cache.get_at(&format!("fresh-{i}"), fresh_base + 260).is_none());
        }
        for i in 4..260 {
            assert!(cache.get_at(&format!("fresh-{i}"), fresh_base + 260).is_some());
        }
        // Replacing an existing key at capacity preserves all other entries.
        cache.put_at("fresh-259".to_owned(), success(999), fresh_base + 300);
        assert_eq!(cache.entries.lock().unwrap().len(), MAX_DEBRID_RESOLVE_ENTRIES);
        assert!(cache.get_at("fresh-4", fresh_base + 300).is_some());
    }

    #[test]
    fn debrid_resolve_cache_expires_on_backward_clock_skew_without_overflow() {
        let cache = DebridResolveCache::new();
        cache.put_at("k".to_owned(), success(1), i64::MAX);
        assert!(cache.get_at("k", i64::MIN).is_none());
        cache.put_at("k2".to_owned(), success(2), 10_000);
        assert!(cache.get_at("k2", 5_000).is_none());
    }
}
