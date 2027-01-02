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
        if now_ms < entry.completed_at_ms
            || now_ms.saturating_sub(entry.completed_at_ms) >= SEARCH_SESSION_TTL_MS
        {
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
/// so cached stream links never persist plaintext indexer credentials. Strips both literal and
/// percent-encoded keys in query parameters while preserving literal `{indexer-key:<id>}`.
pub fn strip_indexer_api_keys(nzb_url: &str, indexer_keys: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = indexer_keys
        .iter()
        .filter(|(_, key)| key.len() >= MIN_INDEXER_KEY_LEN)
        .collect();
    sorted.sort_by_key(|(_, key)| std::cmp::Reverse(key.len()));
    if sorted.is_empty() {
        return nzb_url.to_owned();
    }

    let (without_frag, frag) = match nzb_url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (nzb_url, None),
    };
    let (base, query) = match without_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (without_frag, None),
    };

    let mut out = replace_literal_keys(base, &sorted);
    if let Some(q) = query {
        out.push('?');
        out.push_str(&strip_keys_from_query(q, &sorted));
    }
    if let Some(f) = frag {
        out.push('#');
        out.push_str(&replace_literal_keys(f, &sorted));
    }
    out
}

fn replace_literal_keys(input: &str, sorted: &[&(String, String)]) -> String {
    let mut out = input.to_owned();
    for (id, key) in sorted {
        let placeholder = format!("{INDEXER_KEY_PREFIX}{id}}}");
        out = out.replace(key.as_str(), &placeholder);
    }
    out
}

fn strip_keys_from_query(query: &str, sorted: &[&(String, String)]) -> String {
    let mut out = String::with_capacity(query.len());
    let mut start = 0usize;
    for (idx, ch) in query.char_indices() {
        if ch == '&' || ch == ';' {
            out.push_str(&strip_keys_from_query_param(&query[start..idx], sorted));
            out.push(ch);
            start = idx + ch.len_utf8();
        }
    }
    out.push_str(&strip_keys_from_query_param(&query[start..], sorted));
    out
}

fn strip_keys_from_query_param(param: &str, sorted: &[&(String, String)]) -> String {
    match param.split_once('=') {
        Some((k, v)) => format!(
            "{}={}",
            strip_keys_from_query_component(k, sorted),
            strip_keys_from_query_component(v, sorted)
        ),
        None => strip_keys_from_query_component(param, sorted),
    }
}

fn strip_keys_from_query_component(component: &str, sorted: &[&(String, String)]) -> String {
    let literal_stripped = replace_literal_keys(component, sorted);
    let mut out = String::with_capacity(literal_stripped.len());
    let mut cursor = 0usize;
    for mat in KEY_REF_RE.find_iter(&literal_stripped) {
        out.push_str(&strip_percent_encoded_keys(
            &literal_stripped[cursor..mat.start()],
            sorted,
        ));
        out.push_str(mat.as_str());
        cursor = mat.end();
    }
    out.push_str(&strip_percent_encoded_keys(
        &literal_stripped[cursor..],
        sorted,
    ));
    out
}

fn strip_percent_encoded_keys(segment: &str, sorted: &[&(String, String)]) -> String {
    if !segment.contains('%') && !segment.contains('+') {
        return segment.to_owned();
    }
    let strict_decoded = percent_encoding::percent_decode_str(segment)
        .decode_utf8_lossy()
        .into_owned();
    if let Some(replaced) = try_replace_and_encode(&strict_decoded, sorted) {
        return replaced;
    }
    if segment.contains('+') {
        let form_decoded = percent_encoding::percent_decode_str(&segment.replace('+', " "))
            .decode_utf8_lossy()
            .into_owned();
        if let Some(replaced) = try_replace_and_encode(&form_decoded, sorted) {
            return replaced;
        }
    }
    segment.to_owned()
}

fn try_replace_and_encode(decoded: &str, sorted: &[&(String, String)]) -> Option<String> {
    let replaced = replace_literal_keys(decoded, sorted);
    if replaced == decoded {
        return None;
    }
    let mut out = String::with_capacity(replaced.len());
    let mut cursor = 0usize;
    for mat in KEY_REF_RE.find_iter(&replaced) {
        out.push_str(&crate::addons::manifest::encode_addon_path_segment(
            &replaced[cursor..mat.start()],
        ));
        out.push_str(mat.as_str());
        cursor = mat.end();
    }
    out.push_str(&crate::addons::manifest::encode_addon_path_segment(
        &replaced[cursor..],
    ));
    Some(out)
}

/// Restores `{indexer-key:<id>}` placeholders from current indexer configuration.
/// Percent-encodes reserved characters when restoring into the query component.
/// Returns `None` if any referenced indexer was removed or has an empty key.
pub fn restore_indexer_api_keys(
    stored: &str,
    indexer_keys: &[(String, String)],
) -> Option<String> {
    let (without_frag, frag) = match stored.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (stored, None),
    };
    let (base, query) = match without_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (without_frag, None),
    };
    let mut missing = false;
    let restored_base = KEY_REF_RE.replace_all(base, |caps: &regex::Captures<'_>| {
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
    let restored_query = query.map(|q| {
        KEY_REF_RE.replace_all(q, |caps: &regex::Captures<'_>| {
            let id = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            match indexer_keys
                .iter()
                .find(|(k_id, key)| k_id == id && !key.is_empty())
            {
                Some((_, key)) => crate::addons::manifest::encode_addon_path_segment(key),
                None => {
                    missing = true;
                    String::new()
                }
            }
        })
    });
    if missing {
        return None;
    }
    let mut out = restored_base.into_owned();
    if let Some(q) = restored_query {
        out.push('?');
        out.push_str(&q);
    }
    if let Some(f) = frag {
        out.push('#');
        out.push_str(f);
    }
    Some(out)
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
        let raw_key = param.split('=').next().unwrap_or("").trim();
        let key = percent_encoding::percent_decode_str(raw_key)
            .decode_utf8_lossy()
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
        if entry.cached_at_ms <= 0
            || now_ms < entry.cached_at_ms
            || now_ms.saturating_sub(entry.cached_at_ms) > max_age_ms
        {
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

    #[test]
    fn strip_and_restore_indexer_keys_handle_percent_encoding_and_reserved_chars() {
        let keys = vec![("idx1".to_owned(), "abc+def/ghi=123".to_owned())];
        let encoded_url = "https://idx.example/get?apikey=abc%2bdef%2fghi%3d123&id=42";
        let stripped = strip_indexer_api_keys(encoded_url, &keys);
        assert_eq!(stripped, "https://idx.example/get?apikey={indexer-key:idx1}&id=42");
        assert_eq!(
            restore_indexer_api_keys(&stripped, &keys).as_deref(),
            Some("https://idx.example/get?apikey=abc%2Bdef%2Fghi%3D123&id=42")
        );

        let keys_space = vec![("idx2".to_owned(), "secret key value".to_owned())];
        let form_url = "https://idx.example/get?apikey=secret+key+value&id=7";
        let stripped_space = strip_indexer_api_keys(form_url, &keys_space);
        assert_eq!(stripped_space, "https://idx.example/get?apikey={indexer-key:idx2}&id=7");
        assert_eq!(
            restore_indexer_api_keys(&stripped_space, &keys_space).as_deref(),
            Some("https://idx.example/get?apikey=secret%20key%20value&id=7")
        );
    }

    #[test]
    fn expiring_credentials_decodes_percent_encoded_keys_and_caches_handle_clock_skew() {
        assert!(has_likely_expiring_playback_credentials(
            "https://cdn.example/v.mp4?%74oken=abc"
        ));
        assert!(has_likely_expiring_playback_credentials(
            "https://cdn.example/v.mp4?access%5ftoken=abc"
        ));

        let sessions = StreamSearchSessions::new();
        let key = StreamSearchKey {
            profile_index: 1,
            source_key: "skew".to_owned(),
        };
        let groups = vec![AddonStreamGroup {
            addon_name: "A".to_owned(),
            addon_id: "addon:a".to_owned(),
            streams: vec![crate::models::StreamItem::minimal("A", "addon:a")],
            is_loading: false,
            error: None,
        }];
        sessions.put_at(key.clone(), groups, 10_000);
        assert!(sessions.get_at(&key, 5_000).is_none());

        let link_cache = StreamLinkCache::new();
        link_cache.save("movie|tt1", make_link(1, 10_000), &[]);
        assert!(link_cache.get_valid("movie|tt1", 60_000, 5_000).is_none());
    }
}
