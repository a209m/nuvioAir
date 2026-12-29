//! `StreamSearchSessions` (12-entry LRU, 15m completed TTL) and `StreamLinkCache`
//! (with `{indexer-key:<id>}` placeholder substitution and credential redaction).

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::{LazyLock, Mutex};

use lru::LruCache;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::models::{AddonStreamGroup, now_unix_ms};

pub const MAX_SEARCH_SESSIONS: usize = 12;
pub const MAX_STREAM_LINK_ENTRIES: usize = 128;
pub const SEARCH_SESSION_TTL_MS: i64 = 15 * 60 * 1_000;
const MIN_INDEXER_KEY_LEN: usize = 8;
const INDEXER_KEY_PREFIX: &str = "{indexer-key:";

static KEY_REF_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{indexer-key:([^}]+)\}").unwrap());

const CREDENTIAL_QUERY_KEYS: &[&str] = &[
    "accesskey",
    "accesssignature",
    "accesssig",
    "access_token",
    "accesstoken",
    "auth",
    "authkey",
    "authsig",
    "authsignature",
    "auth_token",
    "authtoken",
    "e",
    "exp",
    "expiration",
    "expire",
    "expires",
    "expiresat",
    "expiresin",
    "expires_in",
    "expiry",
    "hmac",
    "jwt",
    "keypairid",
    "policy",
    "sig",
    "signature",
    "signed",
    "st",
    "t",
    "token",
];

const CREDENTIAL_KEY_FRAGMENTS: &[&str] = &["token", "signature", "expires", "expiry"];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StreamSearchKey {
    pub profile_index: i64,
    pub source_key: String,
}

#[derive(Debug, Clone)]
pub struct CachedSearchSession {
    pub groups: Vec<AddonStreamGroup>,
    pub completed_at_ms: i64,
}

/// 12-entry LRU in-memory search session cache with 15-minute TTL keyed by `(profile_index, source_key)`.
/// Empty results are NOT cached (matching `StreamSearchSessions.kt`).
pub struct StreamSearchSessions {
    cache: Mutex<LruCache<StreamSearchKey, CachedSearchSession>>,
}

impl Default for StreamSearchSessions {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamSearchSessions {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(LruCache::new(NonZeroUsize::new(MAX_SEARCH_SESSIONS).unwrap())),
        }
    }

    pub fn len(&self) -> usize {
        self.cache.lock().map(|c| c.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, key: &StreamSearchKey) -> Option<Vec<AddonStreamGroup>> {
        self.get_at(key, now_unix_ms())
    }

    pub fn get_at(&self, key: &StreamSearchKey, now_ms: i64) -> Option<Vec<AddonStreamGroup>> {
        let mut cache = self.cache.lock().ok()?;
        let entry = cache.get(key)?;
        if now_ms.saturating_sub(entry.completed_at_ms) >= SEARCH_SESSION_TTL_MS {
            cache.pop(key);
            return None;
        }
        Some(entry.groups.clone())
    }

    pub fn put(&self, key: StreamSearchKey, groups: Vec<AddonStreamGroup>) {
        self.put_at(key, groups, now_unix_ms());
    }

    pub fn put_at(&self, key: StreamSearchKey, groups: Vec<AddonStreamGroup>, now_ms: i64) {
        let has_streams = groups.iter().any(|g| !g.streams.is_empty());
        if !has_streams {
            return;
        }
        if let Ok(mut cache) = self.cache.lock() {
            cache.put(
                key,
                CachedSearchSession {
                    groups,
                    completed_at_ms: now_ms,
                },
            );
        }
    }

    /// Removes sessions belonging to other profiles or expired entries.
    pub fn evict_other_profiles(&self, active_profile_index: i64) {
        if let Ok(mut cache) = self.cache.lock() {
            let stale: Vec<StreamSearchKey> = cache
                .iter()
                .filter(|(k, _)| k.profile_index != active_profile_index)
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale {
                cache.pop(&k);
            }
        }
    }

    pub fn clear(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
    }
}

/// Replaces indexer API keys (`len >= 8`, longest first) with `{indexer-key:<id>}` placeholders
/// so cached stream links never persist plaintext indexer credentials.
pub fn strip_indexer_api_keys(nzb_url: &str, indexer_keys: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = indexer_keys
        .iter()
        .filter(|(_, key)| key.len() >= MIN_INDEXER_KEY_LEN)
        .collect();
    sorted.sort_by_key(|(_, key)| std::cmp::Reverse(key.len()));

    let mut out = nzb_url.to_owned();
    for (id, key) in sorted {
        let placeholder = format!("{INDEXER_KEY_PREFIX}{id}}}");
        out = out.replace(key.as_str(), &placeholder);
    }
    out
}

/// Restores `{indexer-key:<id>}` placeholders from current indexer configuration.
/// Returns `None` if any referenced indexer was removed or has an empty key.
pub fn restore_indexer_api_keys(
    stored: &str,
    indexer_keys: &[(String, String)],
) -> Option<String> {
    let mut missing = false;
    let replaced = KEY_REF_RE.replace_all(stored, |caps: &regex::Captures<'_>| {
        let id = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        match indexer_keys
            .iter()
            .find(|(k_id, key)| k_id == id && !key.is_empty())
        {
            Some((_, key)) => key.clone(),
            None => {
                missing = true;
                String::new()
            }
        }
    });
    (!missing).then(|| replaced.into_owned())
}

/// Mirrors `PlaybackUrlCredentials.hasLikelyExpiringPlaybackCredentials`.
pub fn has_likely_expiring_playback_credentials(url: &str) -> bool {
    let Some((_, tail)) = url.split_once('?') else {
        return false;
    };
    let query = tail.split('#').next().unwrap_or(tail);
    if query.trim().is_empty() {
        return false;
    }
    query.split(['&', ';']).any(|param| {
        let key = param
            .split('=')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if key.is_empty() {
            return false;
        }
        let compact: String = key
            .chars()
            .filter(|c| !matches!(c, '-' | '_' | '.'))
            .collect();
        CREDENTIAL_QUERY_KEYS.contains(&key.as_str())
            || CREDENTIAL_QUERY_KEYS.contains(&compact.as_str())
            || CREDENTIAL_KEY_FRAGMENTS
                .iter()
                .any(|frag| key.contains(frag) || compact.contains(frag))
    })
}

/// Strips query/fragment and scrubs any remaining secrets via `nuvio_core::redact_sensitive`.
pub fn redact_playback_url_for_logs(url: &str) -> String {
    let base = url
        .split('?')
        .next()
        .unwrap_or(url)
        .split('#')
        .next()
        .unwrap_or(url);
    nuvio_core::redact_sensitive(base)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedStreamLink {
    pub url: String,
    pub stream_name: String,
    pub addon_name: String,
    pub addon_id: String,
    pub cached_at_ms: i64,
    #[serde(default)]
    pub request_headers: HashMap<String, String>,
    pub filename: Option<String>,
    pub video_hash: Option<String>,
    pub video_size: Option<u64>,
    pub info_hash: Option<String>,
    pub file_idx: Option<usize>,
    #[serde(default)]
    pub sources: Vec<String>,
    pub binge_group: Option<String>,
    pub nzb_url: Option<String>,
    pub clear_keys: Option<String>,
}

/// In-memory link cache implementing `StreamLinkCacheRepository` key/TTL/`{indexer-key:<id>}` semantics.
#[derive(Debug, Default)]
pub struct StreamLinkCache {
    entries: Mutex<HashMap<String, CachedStreamLink>>,
}

impl StreamLinkCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn content_key(
        media_type: &str,
        video_id: &str,
        parent_meta_id: Option<&str>,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> String {
        let t = media_type.to_ascii_lowercase();
        if let (Some(parent), Some(s), Some(e)) = (parent_meta_id.filter(|p| !p.trim().is_empty()), season, episode) {
            format!("{t}|{}|s{s}|e{e}|{video_id}", parent.trim())
        } else {
            format!("{t}|{video_id}")
        }
    }

    pub fn save(
        &self,
        content_key: &str,
        mut entry: CachedStreamLink,
        indexer_keys: &[(String, String)],
    ) {
        if let Some(nzb) = &entry.nzb_url {
            entry.nzb_url = Some(strip_indexer_api_keys(nzb, indexer_keys));
            entry.url.clear();
        }
        if let Ok(mut map) = self.entries.lock() {
            if !map.contains_key(content_key)
                && map.len() >= MAX_STREAM_LINK_ENTRIES
                && let Some(oldest_key) = map
                    .iter()
                    .min_by_key(|(_, v)| v.cached_at_ms)
                    .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
            map.insert(content_key.to_owned(), entry);
        }
    }

    pub fn get_valid(
        &self,
        content_key: &str,
        max_age_ms: i64,
        now_ms: i64,
    ) -> Option<CachedStreamLink> {
        if max_age_ms <= 0 {
            return None;
        }
        let mut map = self.entries.lock().ok()?;
        let entry = map.get(content_key)?.clone();
        if entry.cached_at_ms <= 0 || now_ms.saturating_sub(entry.cached_at_ms) > max_age_ms {
            map.remove(content_key);
            return None;
        }
        let has_target = !entry.url.trim().is_empty()
            || entry.info_hash.as_deref().is_some_and(|s| !s.trim().is_empty())
            || entry.nzb_url.as_deref().is_some_and(|s| !s.trim().is_empty());
        if !has_target {
            map.remove(content_key);
            return None;
        }
        Some(entry)
    }

    pub fn remove(&self, content_key: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(content_key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_link(idx: usize, cached_at_ms: i64) -> CachedStreamLink {
        CachedStreamLink {
            url: format!("https://cdn.example.com/{idx}.mkv"),
            stream_name: format!("Stream {idx}"),
            addon_name: "test".to_owned(),
            addon_id: "test".to_owned(),
            cached_at_ms,
            request_headers: HashMap::new(),
            filename: None,
            video_hash: None,
            video_size: None,
            info_hash: None,
            file_idx: None,
            sources: Vec::new(),
            binge_group: None,
            nzb_url: None,
            clear_keys: None,
        }
    }

    #[test]
    fn stream_link_cache_evicts_oldest_at_cap() {
        let cache = StreamLinkCache::new();
        for i in 0..150 {
            let key = format!("movie|tt{i:04}");
            cache.save(&key, make_link(i, 1_000 + i as i64), &[]);
        }
        assert_eq!(cache.entries.lock().unwrap().len(), MAX_STREAM_LINK_ENTRIES);
        for i in 0..22 {
            let key = format!("movie|tt{i:04}");
            assert!(cache.get_valid(&key, 60_000, 2_000).is_none());
        }
        for i in 22..150 {
            let key = format!("movie|tt{i:04}");
            assert!(cache.get_valid(&key, 60_000, 2_000).is_some());
        }
    }
}
