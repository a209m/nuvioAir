//! Persistent unplayable/played release cache (`2000` cap, `30d` fail TTL, `14d` played TTL, sibling hash).

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};

use crate::models::{UsenetFailureCode, UsenetStreamItem, now_epoch_ms, server_address, sha256_hex};
use crate::newznab::{episode_template, pack_seasons};

pub const MAX_UNPLAYABLE_ENTRIES: usize = 2_000;
pub const FAILURE_RETENTION_MS: i64 = 30 * 24 * 3_600 * 1_000;
pub const PLAYED_RETENTION_MS: i64 = 14 * 24 * 3_600 * 1_000;
pub const REPLAYED_THROTTLE_MS: i64 = 24 * 3_600 * 1_000;
pub const EPISODE_INTERVAL_MS: i64 = 8 * 24 * 3_600 * 1_000;
pub const POSTING_SLACK_MS: i64 = 2 * 24 * 3_600 * 1_000;
const MB_BYTES: i64 = 1_000_000;
const PLAYED_KIND: &str = "played";
const BLANK_KIND: &str = "blank-content";
const CACHE_NAMESPACE: &str = "usenet_unplayable_releases";
const CACHE_KEY: &str = "entries_v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnplayableEntry {
    pub kind: String,
    pub at: i64,
    pub providers: String,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub posted: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SiblingOutcome {
    pub episode: i32,
    pub failed: bool,
    pub blank: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReleaseOutcome {
    pub failed: bool,
    pub played: bool,
}

pub trait UnplayableStore: Send + Sync {
    fn load(&self) -> Result<Option<String>, AppError>;
    fn save(&self, json: &str) -> Result<(), AppError>;
}

#[derive(Debug, Default)]
pub struct MemoryUnplayableStore {
    data: Mutex<Option<String>>,
}

impl MemoryUnplayableStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl UnplayableStore for MemoryUnplayableStore {
    fn load(&self) -> Result<Option<String>, AppError> {
        Ok(self.data.lock().ok().and_then(|g| g.clone()))
    }

    fn save(&self, json: &str) -> Result<(), AppError> {
        if let Ok(mut guard) = self.data.lock() {
            *guard = Some(json.to_owned());
        }
        Ok(())
    }
}

/// SQLite-backed store via `nuvio_core::AppStorage` global KV.
pub struct SqliteUnplayableStore {
    storage: Arc<AppStorage>,
}

impl SqliteUnplayableStore {
    pub fn new(storage: Arc<AppStorage>) -> Self {
        Self { storage }
    }
}

impl UnplayableStore for SqliteUnplayableStore {
    fn load(&self) -> Result<Option<String>, AppError> {
        self.storage
            .get_kv(&format!("{CACHE_NAMESPACE}:{CACHE_KEY}"))
    }

    fn save(&self, json: &str) -> Result<(), AppError> {
        self.storage
            .set_kv(&format!("{CACHE_NAMESPACE}:{CACHE_KEY}"), json)
    }
}

struct State {
    entries: BTreeMap<String, UnplayableEntry>,
    loaded: bool,
    corrupt: bool,
    revision: u64,
    last_servers: Option<Vec<String>>,
    last_providers_key: String,
}

/// Remembers releases that failed permanently (`30d`) or played (`14d`), capped at `2000` entries.
pub struct UnplayableReleases {
    store: Arc<dyn UnplayableStore>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    state: Mutex<State>,
}

impl UnplayableReleases {
    pub fn new(store: Arc<dyn UnplayableStore>) -> Self {
        Self::with_clock(store, Arc::new(now_epoch_ms))
    }

    pub fn in_memory() -> Self {
        Self::new(Arc::new(MemoryUnplayableStore::new()))
    }

    pub fn sqlite(storage: Arc<AppStorage>) -> Self {
        Self::new(Arc::new(SqliteUnplayableStore::new(storage)))
    }

    pub fn with_clock(
        store: Arc<dyn UnplayableStore>,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            store,
            clock,
            state: Mutex::new(State {
                entries: BTreeMap::new(),
                loaded: false,
                corrupt: false,
                revision: 0,
                last_servers: None,
                last_providers_key: String::new(),
            }),
        }
    }

    pub fn revision(&self) -> u64 {
        self.state.lock().map(|g| g.revision).unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.with_loaded(|s| Ok(s.entries.len())).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn reload(&self) -> Result<(), AppError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| AppError::Platform("unplayable mutex poisoned".to_owned()))?;
        guard.loaded = false;
        self.ensure_loaded(&mut guard)
    }

    pub fn record(
        &self,
        nzb_url: Option<&str>,
        title: Option<&str>,
        size: Option<i64>,
        servers: &[String],
        kind: UsenetFailureCode,
        posted: Option<i64>,
    ) -> Result<bool, AppError> {
        if !kind.is_unplayable_kind() {
            return Ok(false);
        }
        self.put(nzb_url, title, size, servers, kind.as_str(), posted)
    }

    pub fn record_stream(&self, stream: &UsenetStreamItem, kind: UsenetFailureCode) -> Result<bool, AppError> {
        self.record(
            stream.nzb_url.as_deref(),
            stream.title.as_deref(),
            stream.video_size,
            &stream.nzb_servers,
            kind,
            stream.published_at,
        )
    }

    pub fn record_played(
        &self,
        nzb_url: Option<&str>,
        title: Option<&str>,
        size: Option<i64>,
        servers: &[String],
        posted: Option<i64>,
    ) -> Result<bool, AppError> {
        let now = (self.clock)();
        let should_skip = self.with_loaded(|state| {
            let providers = providers_key_cached(state, servers);
            let known = find_entry(&state.entries, nzb_url, title, size, &providers, posted);
            let siblings_know = match sibling_key(title) {
                Some((key, ep)) => state
                    .entries
                    .get(&key)
                    .is_some_and(|e| e.kind == PLAYED_KIND && e.episode == Some(ep) && e.posted == posted),
                None => true,
            };
            Ok(known.is_some_and(|e| e.kind == PLAYED_KIND && now.saturating_sub(e.at) < REPLAYED_THROTTLE_MS)
                && siblings_know)
        })?;
        if should_skip {
            return Ok(false);
        }
        self.put(nzb_url, title, size, servers, PLAYED_KIND, posted)
    }

    pub fn record_stream_played(&self, stream: &UsenetStreamItem) -> Result<bool, AppError> {
        self.record_played(
            stream.nzb_url.as_deref(),
            stream.title.as_deref(),
            stream.video_size,
            &stream.nzb_servers,
            stream.published_at,
        )
    }

    pub fn outcome(
        &self,
        nzb_url: Option<&str>,
        title: Option<&str>,
        size: Option<i64>,
        servers: &[String],
        posted: Option<i64>,
    ) -> ReleaseOutcome {
        let now = (self.clock)();
        self.with_loaded(|state| {
            let providers = providers_key_cached(state, servers);
            let Some(entry) = find_entry(&state.entries, nzb_url, title, size, &providers, posted) else {
                return Ok(ReleaseOutcome::default());
            };
            let age = now.saturating_sub(entry.at);
            let is_failure = UsenetFailureCode::from_header(&entry.kind)
                .is_some_and(UsenetFailureCode::is_unplayable_kind);
            Ok(ReleaseOutcome {
                failed: is_failure && age <= FAILURE_RETENTION_MS,
                played: entry.kind == PLAYED_KIND && age <= PLAYED_RETENTION_MS,
            })
        })
        .unwrap_or_default()
    }

    pub fn contains(
        &self,
        nzb_url: Option<&str>,
        title: Option<&str>,
        size: Option<i64>,
        servers: &[String],
        posted: Option<i64>,
    ) -> bool {
        self.outcome(nzb_url, title, size, servers, posted).failed
    }

    pub fn played(
        &self,
        nzb_url: Option<&str>,
        title: Option<&str>,
        size: Option<i64>,
        servers: &[String],
        posted: Option<i64>,
    ) -> bool {
        self.outcome(nzb_url, title, size, servers, posted).played
    }

    pub fn contains_stream(&self, stream: &UsenetStreamItem) -> bool {
        self.contains(
            stream.nzb_url.as_deref(),
            stream.title.as_deref(),
            stream.video_size,
            &stream.nzb_servers,
            stream.published_at,
        )
    }

    pub fn played_stream(&self, stream: &UsenetStreamItem) -> bool {
        self.played(
            stream.nzb_url.as_deref(),
            stream.title.as_deref(),
            stream.video_size,
            &stream.nzb_servers,
            stream.published_at,
        )
    }

    pub fn sibling(
        &self,
        title: Option<&str>,
        servers: &[String],
        posted: Option<i64>,
    ) -> Option<SiblingOutcome> {
        let (key, episode) = sibling_key(title)?;
        let now = (self.clock)();
        self.with_loaded(|state| {
            let providers = providers_key_cached(state, servers);
            let Some(entry) = state.entries.get(&key) else {
                return Ok(None);
            };
            let Some(stored_ep) = entry.episode else {
                return Ok(None);
            };
            if stored_ep == episode {
                return Ok(None);
            }
            if entry.providers != providers && entry.kind != BLANK_KIND {
                return Ok(None);
            }
            let (Some(req_posted), Some(entry_posted)) = (posted, entry.posted) else {
                return Ok(None);
            };
            let ep_diff = (i128::from(episode) - i128::from(stored_ep)).unsigned_abs();
            let window = ep_diff
                .saturating_mul(EPISODE_INTERVAL_MS as u128)
                .saturating_add(POSTING_SLACK_MS as u128);
            let posted_diff = (i128::from(req_posted) - i128::from(entry_posted)).unsigned_abs();
            if posted_diff > window {
                return Ok(None);
            }
            let age = now.saturating_sub(entry.at);
            let is_failure = UsenetFailureCode::from_header(&entry.kind)
                .is_some_and(UsenetFailureCode::is_unplayable_kind);
            if is_failure && age <= FAILURE_RETENTION_MS {
                Ok(Some(SiblingOutcome {
                    episode: stored_ep,
                    failed: true,
                    blank: entry.kind == BLANK_KIND,
                }))
            } else if entry.kind == PLAYED_KIND && age <= PLAYED_RETENTION_MS {
                Ok(Some(SiblingOutcome {
                    episode: stored_ep,
                    failed: false,
                    blank: false,
                }))
            } else {
                Ok(None)
            }
        })
        .ok()
        .flatten()
    }

    pub fn sibling_for_stream(&self, stream: &UsenetStreamItem) -> Option<SiblingOutcome> {
        self.sibling(
            stream.title.as_deref(),
            &stream.nzb_servers,
            stream.published_at,
        )
    }

    fn put(
        &self,
        nzb_url: Option<&str>,
        title: Option<&str>,
        size: Option<i64>,
        servers: &[String],
        kind: &str,
        posted: Option<i64>,
    ) -> Result<bool, AppError> {
        let keys = build_keys(nzb_url, title, &[size.map(|s| s / MB_BYTES)]);
        if keys.is_empty() {
            return Ok(false);
        }
        let now = (self.clock)();
        let serialized = self.with_loaded(|state| {
            let providers = providers_key_cached(state, servers);
            let entry = UnplayableEntry {
                kind: kind.to_owned(),
                at: now,
                providers,
                episode: None,
                posted,
            };
            for key in keys {
                state.entries.insert(key, entry.clone());
            }
            if let Some((sib_key, ep)) = sibling_key(title) {
                let mut sib_entry = entry;
                sib_entry.episode = Some(ep);
                state.entries.insert(sib_key, sib_entry);
            }
            state
                .entries
                .retain(|_, v| now.saturating_sub(v.at) <= FAILURE_RETENTION_MS);
            while state.entries.len() > MAX_UNPLAYABLE_ENTRIES {
                let Some(oldest_key) = state
                    .entries
                    .iter()
                    .min_by_key(|(_, v)| v.at)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                state.entries.remove(&oldest_key);
            }
            state.revision = state.revision.saturating_add(1);
            if state.corrupt {
                tracing::warn!("skipping save to corrupt unplayable store to preserve original data");
                return Ok(None);
            }
            serde_json::to_string(&state.entries)
                .map(Some)
                .map_err(AppError::from)
        })?;
        if let Some(json) = serialized {
            self.store.save(&json)?;
        }
        Ok(true)
    }

    fn with_loaded<T>(&self, f: impl FnOnce(&mut State) -> Result<T, AppError>) -> Result<T, AppError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| AppError::Platform("unplayable mutex poisoned".to_owned()))?;
        self.ensure_loaded(&mut guard)?;
        f(&mut guard)
    }

    fn ensure_loaded(&self, state: &mut State) -> Result<(), AppError> {
        if state.loaded {
            return Ok(());
        }
        if let Some(raw) = self.store.load()?
            && !raw.trim().is_empty()
        {
            match serde_json::from_str::<BTreeMap<String, UnplayableEntry>>(&raw) {
                Ok(parsed) => {
                    state.entries = parsed;
                }
                Err(err) => {
                    tracing::warn!(
                        "unplayable release store contains corrupt JSON; preserving stored payload: {err}"
                    );
                    state.corrupt = true;
                }
            }
        }
        state.loaded = true;
        Ok(())
    }
}

fn find_entry<'a>(
    entries: &'a BTreeMap<String, UnplayableEntry>,
    nzb_url: Option<&str>,
    title: Option<&str>,
    size: Option<i64>,
    providers: &str,
    posted: Option<i64>,
) -> Option<&'a UnplayableEntry> {
    let megabytes: Vec<Option<i64>> = match size.filter(|&s| s > 0) {
        Some(s) => {
            let mb = s / MB_BYTES;
            vec![
                Some(mb.saturating_sub(1)),
                Some(mb),
                Some(mb.saturating_add(1)),
            ]
        }
        None => vec![None],
    };
    build_keys(nzb_url, title, &megabytes)
        .into_iter()
        .filter_map(|k| entries.get(&k))
        .filter(|e| e.providers == providers || e.kind == BLANK_KIND)
        .filter(|e| match (posted, e.posted) {
            (Some(a), Some(b)) => {
                (i128::from(a) - i128::from(b)).unsigned_abs() <= POSTING_SLACK_MS as u128
            }
            _ => true,
        })
        .max_by_key(|e| e.at)
}

fn sibling_key(title: Option<&str>) -> Option<(String, i32)> {
    let normalized = title?.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    let (template, ep) = episode_template(&normalized)?;
    Some((format!("s:{}", sha256_hex(&template)), ep))
}

fn build_keys(nzb_url: Option<&str>, title: Option<&str>, megabytes: &[Option<i64>]) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(url) = nzb_url.map(str::trim).filter(|u| !u.is_empty()) {
        keys.push(format!("u:{}", sha256_hex(url)));
    }
    if let Some(name) = title.map(|t| t.trim().to_ascii_lowercase()).filter(|t| !t.is_empty()) {
        if !pack_seasons(&name).is_empty() {
            keys.push(format!("t:{}", sha256_hex(&format!("{name}\npack"))));
        } else {
            let mut seen_mb = HashSet::new();
            for mb in megabytes.iter().copied().flatten() {
                if mb > 0 && seen_mb.insert(mb) {
                    keys.push(format!("t:{}", sha256_hex(&format!("{name}\n{mb}MB"))));
                }
            }
        }
    }
    keys
}

fn providers_key_cached(state: &mut State, servers: &[String]) -> String {
    if state.last_servers.as_deref() == Some(servers) {
        return state.last_providers_key.clone();
    }
    let mut addrs: Vec<String> = servers.iter().map(|s| server_address(s)).collect();
    addrs.sort();
    addrs.dedup();
    let key = sha256_hex(&addrs.join("\n"));
    state.last_servers = Some(servers.to_vec());
    state.last_providers_key = key.clone();
    key
}
