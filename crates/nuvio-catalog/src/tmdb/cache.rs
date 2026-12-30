//! Bounded thread-safe TTL + LRU caches fixing `P0-09`.

use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lru::LruCache;
use nuvio_core::{AppError, AppStorage};

use crate::models::{MetaPreview, MetaTrailer, PersonDetail};
use crate::tmdb::enrich::{
    TmdbEnrichment, TmdbEntityBrowseData, TmdbEntityHeader, TmdbEpisodeMap,
};

pub const TMDB_ID_MAP_NAMESPACE: &str = "tmdb_id_map";

pub const ENRICHMENT_CACHE_CAP: usize = 256;
pub const EPISODE_CACHE_CAP: usize = 256;
pub const MORE_LIKE_THIS_CACHE_CAP: usize = 256;
pub const COLLECTION_CACHE_CAP: usize = 128;
pub const TRAILER_CACHE_CAP: usize = 256;
pub const PERSON_CACHE_CAP: usize = 256;
pub const ENTITY_CACHE_CAP: usize = 128;
pub const BACKDROP_CACHE_CAP: usize = 256;
pub const ID_MAP_CACHE_CAP: usize = 2048;

pub const TTL_6H: Duration = Duration::from_secs(6 * 60 * 60);
pub const TTL_12H: Duration = Duration::from_secs(12 * 60 * 60);
pub const TTL_24H: Duration = Duration::from_secs(24 * 60 * 60);
pub const TTL_7D: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Clone, Copy)]
enum CacheDeadline {
    Mono(Instant),
    WallMs(i64),
}

struct CacheEntry<V> {
    value: V,
    expires_at: CacheDeadline,
}

/// Thread-safe bounded LRU cache with per-entry TTL expiration.
pub struct TtlLruCache<K, V> {
    inner: Mutex<LruCache<K, CacheEntry<V>>>,
    ttl: Duration,
    ttl_ms: i64,
    cap: usize,
}

impl<K: Eq + Hash, V: Clone> TtlLruCache<K, V> {
    pub fn new(capacity: usize, ttl: Duration) -> Self {
        let cap = capacity.max(1);
        let nz = NonZeroUsize::new(cap).expect("cap >= 1");
        let ttl_ms = ttl.as_millis().min(i64::MAX as u128) as i64;
        Self {
            inner: Mutex::new(LruCache::new(nz)),
            ttl,
            ttl_ms,
            cap,
        }
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, key: &K) -> Option<V> {
        let now_mono = Instant::now();
        let now_ms = now_unix_ms();
        let mut guard = self.inner.lock().ok()?;
        let expired = match guard.peek(key) {
            Some(entry) => match entry.expires_at {
                CacheDeadline::Mono(deadline) => deadline <= now_mono,
                CacheDeadline::WallMs(deadline_ms) => deadline_ms <= now_ms,
            },
            None => return None,
        };
        if expired {
            guard.pop(key);
            return None;
        }
        guard.get(key).map(|entry| entry.value.clone())
    }

    pub fn get_at(&self, key: &K, now_ms: i64) -> Option<V> {
        let now_mono = Instant::now();
        let mut guard = self.inner.lock().ok()?;
        let expired = match guard.peek(key) {
            Some(entry) => match entry.expires_at {
                CacheDeadline::Mono(deadline) => deadline <= now_mono,
                CacheDeadline::WallMs(deadline_ms) => deadline_ms <= now_ms,
            },
            None => return None,
        };
        if expired {
            guard.pop(key);
            return None;
        }
        guard.get(key).map(|entry| entry.value.clone())
    }

    pub fn insert(&self, key: K, value: V) {
        if let Ok(mut guard) = self.inner.lock() {
            let entry = CacheEntry {
                value,
                expires_at: match Instant::now().checked_add(self.ttl) {
                    Some(deadline) => CacheDeadline::Mono(deadline),
                    None => CacheDeadline::WallMs(now_unix_ms().saturating_add(self.ttl_ms)),
                },
            };
            guard.put(key, entry);
        }
    }

    pub fn insert_at(&self, key: K, value: V, now_ms: i64) {
        if let Ok(mut guard) = self.inner.lock() {
            let entry = CacheEntry {
                value,
                expires_at: CacheDeadline::WallMs(now_ms.saturating_add(self.ttl_ms)),
            };
            guard.put(key, entry);
        }
    }

    pub fn remove(&self, key: &K) -> Option<V> {
        self.inner.lock().ok()?.pop(key).map(|e| e.value)
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.clear();
        }
    }
}

pub struct TmdbCaches {
    pub enrichment_cache: TtlLruCache<String, TmdbEnrichment>,
    pub episode_cache: TtlLruCache<String, TmdbEpisodeMap>,
    pub more_like_this_cache: TtlLruCache<String, Vec<MetaPreview>>,
    pub collection_cache: TtlLruCache<String, (Option<String>, Vec<MetaPreview>)>,
    pub trailer_cache: TtlLruCache<String, Vec<MetaTrailer>>,
    pub person_cache: TtlLruCache<String, PersonDetail>,
    pub entity_browse_cache: TtlLruCache<String, TmdbEntityBrowseData>,
    pub entity_header_cache: TtlLruCache<String, TmdbEntityHeader>,
    pub entity_rail_cache: TtlLruCache<String, Vec<MetaPreview>>,
    pub entity_rail_has_more_cache: TtlLruCache<String, bool>,
    pub backdrop_cache: TtlLruCache<String, Option<String>>,
    pub imdb_to_tmdb_cache: TtlLruCache<String, String>,
    pub tmdb_to_imdb_cache: TtlLruCache<String, String>,
    id_map_storage: Option<Arc<AppStorage>>,
}

impl Default for TmdbCaches {
    fn default() -> Self {
        Self::new(None)
    }
}

impl TmdbCaches {
    pub fn new(id_map_storage: Option<Arc<AppStorage>>) -> Self {
        Self {
            enrichment_cache: TtlLruCache::new(ENRICHMENT_CACHE_CAP, TTL_6H),
            episode_cache: TtlLruCache::new(EPISODE_CACHE_CAP, TTL_6H),
            more_like_this_cache: TtlLruCache::new(MORE_LIKE_THIS_CACHE_CAP, TTL_6H),
            collection_cache: TtlLruCache::new(COLLECTION_CACHE_CAP, TTL_12H),
            trailer_cache: TtlLruCache::new(TRAILER_CACHE_CAP, TTL_6H),
            person_cache: TtlLruCache::new(PERSON_CACHE_CAP, TTL_12H),
            entity_browse_cache: TtlLruCache::new(ENTITY_CACHE_CAP, TTL_12H),
            entity_header_cache: TtlLruCache::new(ENTITY_CACHE_CAP, TTL_12H),
            entity_rail_cache: TtlLruCache::new(ENTITY_CACHE_CAP, TTL_12H),
            entity_rail_has_more_cache: TtlLruCache::new(ENTITY_CACHE_CAP, TTL_12H),
            backdrop_cache: TtlLruCache::new(BACKDROP_CACHE_CAP, TTL_24H),
            imdb_to_tmdb_cache: TtlLruCache::new(ID_MAP_CACHE_CAP, TTL_7D),
            tmdb_to_imdb_cache: TtlLruCache::new(ID_MAP_CACHE_CAP, TTL_7D),
            id_map_storage,
        }
    }

    pub fn clear_all(&self) {
        self.enrichment_cache.clear();
        self.episode_cache.clear();
        self.more_like_this_cache.clear();
        self.collection_cache.clear();
        self.trailer_cache.clear();
        self.person_cache.clear();
        self.entity_browse_cache.clear();
        self.entity_header_cache.clear();
        self.entity_rail_cache.clear();
        self.entity_rail_has_more_cache.clear();
        self.backdrop_cache.clear();
        self.imdb_to_tmdb_cache.clear();
        self.tmdb_to_imdb_cache.clear();
    }

    pub async fn get_id_map_persisted(&self, cache_key: &str) -> Option<String> {
        let storage = self.id_map_storage.clone()?;
        let key = cache_key.to_owned();
        let now_ms = now_unix_ms();
        tokio::task::spawn_blocking(move || read_local_cache(&storage, TMDB_ID_MAP_NAMESPACE, &key, now_ms))
            .await
            .ok()
            .flatten()
    }

    pub async fn put_id_map_persisted(&self, cache_key: &str, value: &str) {
        let Some(storage) = self.id_map_storage.clone() else {
            return;
        };
        let key = cache_key.to_owned();
        let val = value.to_owned();
        let expires_at = now_unix_ms().saturating_add(TTL_7D.as_millis() as i64);
        let _ = tokio::task::spawn_blocking(move || {
            let _ = write_local_cache(&storage, TMDB_ID_MAP_NAMESPACE, &key, &val, expires_at);
        })
        .await;
    }
}

fn read_local_cache(
    storage: &AppStorage,
    namespace: &str,
    cache_key: &str,
    now_ms: i64,
) -> Option<String> {
    storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT value_json, expires_at FROM local_caches WHERE namespace = ?1 AND cache_key = ?2",
            )?;
            let mut rows = stmt.query_map([namespace, cache_key], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
            })?;
            let Some(first) = rows.next() else {
                return Ok(None);
            };
            let (value_json, expires_at) = first?;
            if expires_at.is_some_and(|exp| exp <= now_ms) {
                drop(rows);
                drop(stmt);
                let _ = conn.execute(
                    "DELETE FROM local_caches WHERE namespace = ?1 AND cache_key = ?2",
                    [namespace, cache_key],
                );
                return Ok(None);
            }
            let parsed: Option<String> = serde_json::from_str(&value_json).ok();
            Ok(parsed.or(Some(value_json)))
        })
        .ok()
        .flatten()
}

fn write_local_cache(
    storage: &AppStorage,
    namespace: &str,
    cache_key: &str,
    value: &str,
    expires_at_ms: i64,
) -> Result<(), AppError> {
    let json_val = serde_json::to_string(value)?;
    storage.with_conn(|conn| {
        conn.execute(
            "INSERT INTO local_caches (namespace, cache_key, value_json, expires_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(namespace, cache_key)
             DO UPDATE SET value_json = excluded.value_json, expires_at = excluded.expires_at",
            (namespace, cache_key, &json_val, expires_at_ms),
        )?;
        Ok(())
    })
}

pub(crate) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
