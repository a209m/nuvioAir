//! MDBList `50ms` / `200`-ID batch coalescer.
//!
//! Locking rule: the coalescer `std::sync::Mutex` is NEVER held across `.await`.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use lru::LruCache;
use nuvio_core::AppError;
use serde_json::json;
use tokio::sync::oneshot;

use crate::mdblist::auth::MdbListAuthClient;
use crate::mdblist::decoder::{parse_mdblist_ratings, parse_mdblist_ratings_batch};
use crate::mdblist::http::{MdbListHttpClient, MdbListHttpRequest};
use crate::mdblist::settings::MdbListAuthScope;
use crate::models::MetaExternalRating;

pub const MAX_BATCH_SIZE: usize = 200;
pub const BATCH_WINDOW_MS: u64 = 50;
pub const RATINGS_CACHE_CAP: usize = 2048;

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum MdbListRatingsCredential {
    ApiKey(String),
    Account(MdbListAuthScope),
}

impl std::fmt::Debug for MdbListRatingsCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ApiKey(_) => f.write_str("ApiKey([REDACTED])"),
            Self::Account(scope) => f.debug_tuple("Account").field(scope).finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct GroupKey {
    media_type: String,
    credential: MdbListRatingsCredential,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    media_type: String,
    imdb_id: String,
    credential: MdbListRatingsCredential,
}

struct PendingBucket {
    id: u64,
    ids: HashSet<String>,
}

struct CoalescerState {
    cache: LruCache<CacheKey, Vec<MetaExternalRating>>,
    buckets: HashMap<GroupKey, PendingBucket>,
    in_flight: HashMap<CacheKey, Vec<oneshot::Sender<Vec<MetaExternalRating>>>>,
    next_bucket_id: u64,
    cache_generation: u64,
}

struct CoalescerInner {
    http: Arc<MdbListHttpClient>,
    auth: Option<Arc<MdbListAuthClient>>,
    state: Mutex<CoalescerState>,
    batch_window: Duration,
}

#[derive(Clone)]
pub struct MdbListRatingsService {
    inner: Arc<CoalescerInner>,
}

impl MdbListRatingsService {
    pub fn new(http: Arc<MdbListHttpClient>, auth: Option<Arc<MdbListAuthClient>>) -> Self {
        Self::with_options(http, auth, RATINGS_CACHE_CAP, Duration::from_millis(BATCH_WINDOW_MS))
    }

    pub fn with_options(
        http: Arc<MdbListHttpClient>,
        auth: Option<Arc<MdbListAuthClient>>,
        cache_cap: usize,
        batch_window: Duration,
    ) -> Self {
        let cap = NonZeroUsize::new(cache_cap.max(1)).expect("cap >= 1");
        Self {
            inner: Arc::new(CoalescerInner {
                http,
                auth,
                state: Mutex::new(CoalescerState {
                    cache: LruCache::new(cap),
                    buckets: HashMap::new(),
                    in_flight: HashMap::new(),
                    next_bucket_id: 1,
                    cache_generation: 0,
                }),
                batch_window,
            }),
        }
    }

    pub fn clear_cache(&self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.cache_generation = state.cache_generation.wrapping_add(1);
            state.cache.clear();
        }
    }

    pub fn cache_len(&self) -> usize {
        self.inner.state.lock().map(|g| g.cache.len()).unwrap_or(0)
    }

    /// Fetches ratings for one IMDb ID, coalescing concurrent calls within a `50ms` / `200`-ID window.
    /// Duplicate IMDb IDs within the same window or already in flight share 1 slot and fan out the result.
    pub async fn get_ratings(
        &self,
        media_type: &str,
        imdb_id: &str,
        credential: MdbListRatingsCredential,
        providers: &[String],
    ) -> Result<Vec<MetaExternalRating>, AppError> {
        if providers.is_empty() {
            return Ok(Vec::new());
        }
        let norm_type = normalize_mdblist_media_type(media_type);
        let clean_imdb = imdb_id.trim();
        if clean_imdb.is_empty() {
            return Ok(Vec::new());
        }

        let cache_key = CacheKey {
            media_type: norm_type.to_owned(),
            imdb_id: clean_imdb.to_owned(),
            credential: credential.clone(),
        };
        let group_key = GroupKey {
            media_type: norm_type.to_owned(),
            credential,
        };
        let limit_key = credential_limit_key(&group_key.credential);
        let is_blocked = self.inner.http.blocked_remaining_ms(&limit_key).is_some();
        let (tx, rx) = oneshot::channel();
        let mut timer_to_spawn: Option<(GroupKey, u64)> = None;
        let mut immediate_flush: Option<(GroupKey, Vec<String>)> = None;
        let mut blocked_drain: Vec<(Vec<oneshot::Sender<Vec<MetaExternalRating>>>, Vec<MetaExternalRating>)> =
            Vec::new();

        {
            let mut state = self
                .inner
                .state
                .lock()
                .map_err(|_| AppError::Platform("MDBList coalescer mutex poisoned".to_owned()))?;
            if let Some(hit) = state.cache.get(&cache_key).cloned() {
                return Ok(select_ratings(&hit, providers));
            }
            if is_blocked {
                if let Some(pending) = state.buckets.remove(&group_key) {
                    for id in pending.ids {
                        let key = CacheKey {
                            media_type: group_key.media_type.clone(),
                            imdb_id: id,
                            credential: group_key.credential.clone(),
                        };
                        if let Some(senders) = state.in_flight.remove(&key) {
                            blocked_drain.push((senders, Vec::new()));
                        }
                    }
                }
            } else if let Some(waiters) = state.in_flight.get_mut(&cache_key) {
                waiters.push(tx);
            } else {
                state.in_flight.insert(cache_key, vec![tx]);
                let state = &mut *state;
                let next_id = &mut state.next_bucket_id;
                let bucket = state.buckets.entry(group_key.clone()).or_insert_with(|| {
                    let id = *next_id;
                    *next_id = next_id.wrapping_add(1);
                    timer_to_spawn = Some((group_key.clone(), id));
                    PendingBucket {
                        id,
                        ids: HashSet::new(),
                    }
                });
                bucket.ids.insert(clean_imdb.to_owned());

                if bucket.ids.len() >= MAX_BATCH_SIZE {
                    if let Some(full) = state.buckets.remove(&group_key) {
                        timer_to_spawn = None;
                        immediate_flush = Some((group_key, full.ids.into_iter().collect()));
                    }
                }
            }
        }

        if is_blocked {
            fan_out(blocked_drain);
            return Ok(Vec::new());
        }

        if let Some((gk, bucket_id)) = timer_to_spawn {
            let inner = self.inner.clone();
            let window = inner.batch_window;
            tokio::spawn(async move {
                tokio::time::sleep(window).await;
                let popped = {
                    let Ok(mut state) = inner.state.lock() else {
                        return;
                    };
                    if state.buckets.get(&gk).is_some_and(|b| b.id == bucket_id) {
                        state.buckets.remove(&gk).map(|b| b.ids.into_iter().collect())
                    } else {
                        None
                    }
                };
                if let Some(ids) = popped {
                    dispatch_bucket(inner, gk, ids).await;
                }
            });
        }

        if let Some((gk, ids)) = immediate_flush {
            let inner = self.inner.clone();
            tokio::spawn(async move {
                dispatch_bucket(inner, gk, ids).await;
            });
        }

        let ratings = rx.await.unwrap_or_default();
        Ok(select_ratings(&ratings, providers))
    }
}

async fn dispatch_bucket(inner: Arc<CoalescerInner>, group_key: GroupKey, candidate_ids: Vec<String>) {
    // Filter out IDs whose receivers were all closed before dispatch; skip HTTP entirely if none remain.
    let (live_ids, generation) = {
        let Ok(mut state) = inner.state.lock() else {
            return;
        };
        let mut live = Vec::with_capacity(candidate_ids.len());
        for id in candidate_ids {
            let key = CacheKey {
                media_type: group_key.media_type.clone(),
                imdb_id: id.clone(),
                credential: group_key.credential.clone(),
            };
            let keep = if let Some(waiters) = state.in_flight.get_mut(&key) {
                waiters.retain(|s| !s.is_closed());
                !waiters.is_empty()
            } else {
                false
            };
            if keep {
                live.push(id);
            } else {
                state.in_flight.remove(&key);
            }
        }
        (live, state.cache_generation)
    };
    if live_ids.is_empty() {
        return;
    }

    let limit_key = credential_limit_key(&group_key.credential);
    // Re-check rate-limit block right before HTTP dispatch so we fail fast without sending traffic.
    if inner.http.blocked_remaining_ms(&limit_key).is_some() {
        let drained = drain_in_flight(&inner, &group_key, &live_ids, None, generation);
        fan_out(drained);
        return;
    }

    let fetched = match fetch_ids(&inner, &group_key, &live_ids, &limit_key).await {
        Ok(map) => Some(map),
        Err(err) => {
            tracing::debug!(%err, count = live_ids.len(), "MDBList ratings batch failed; not caching");
            None
        }
    };

    let drained = drain_in_flight(&inner, &group_key, &live_ids, fetched.as_ref(), generation);
    fan_out(drained);
}

fn drain_in_flight(
    inner: &CoalescerInner,
    group_key: &GroupKey,
    ids: &[String],
    fetched: Option<&HashMap<String, Vec<MetaExternalRating>>>,
    generation: u64,
) -> Vec<(Vec<oneshot::Sender<Vec<MetaExternalRating>>>, Vec<MetaExternalRating>)> {
    let Ok(mut state) = inner.state.lock() else {
        return Vec::new();
    };
    let should_cache = fetched.is_some() && state.cache_generation == generation;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let key = CacheKey {
            media_type: group_key.media_type.clone(),
            imdb_id: id.clone(),
            credential: group_key.credential.clone(),
        };
        let value = fetched
            .and_then(|map| map.get(id).cloned())
            .unwrap_or_default();
        if should_cache {
            state.cache.put(key.clone(), value.clone());
        }
        if let Some(senders) = state.in_flight.remove(&key) {
            out.push((senders, value));
        }
    }
    out
}

fn fan_out(items: Vec<(Vec<oneshot::Sender<Vec<MetaExternalRating>>>, Vec<MetaExternalRating>)>) {
    for (senders, value) in items {
        for tx in senders {
            let _ = tx.send(value.clone());
        }
    }
}

async fn fetch_ids(
    inner: &CoalescerInner,
    group_key: &GroupKey,
    ids: &[String],
    limit_key: &str,
) -> Result<HashMap<String, Vec<MetaExternalRating>>, AppError> {
    for id in ids {
        if !id
            .strip_prefix("tt")
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(AppError::InvalidArgument(format!(
                "invalid IMDb ID for MDBList lookup: {id}"
            )));
        }
    }
    let is_single = ids.len() == 1;
    let mut path_url = url::Url::parse("https://mdblist.invalid")
        .map_err(|e| AppError::InvalidArgument(format!("invalid MDBList base URL: {e}")))?;
    {
        let mut segs = path_url
            .path_segments_mut()
            .map_err(|_| AppError::InvalidArgument("invalid MDBList path".to_owned()))?;
        segs.push("imdb");
        segs.push(&group_key.media_type);
        if is_single {
            segs.push(&ids[0]);
        }
        segs.push("");
    }
    let path = path_url.path().to_owned();
    let batch_body = if is_single {
        None
    } else {
        Some(
            json!({
                "ids": ids,
                "append_to_response": ["keyword"],
            })
            .to_string(),
        )
    };

    let response = match &group_key.credential {
        MdbListRatingsCredential::ApiKey(api_key) => {
            let mut req = if is_single {
                MdbListHttpRequest::get(&path, limit_key).with_query(vec![
                    ("apikey".to_owned(), api_key.clone()),
                    ("append_to_response".to_owned(), "keyword".to_owned()),
                ])
            } else {
                MdbListHttpRequest::post_json(&path, batch_body.unwrap_or_default(), limit_key)
                    .with_query(vec![("apikey".to_owned(), api_key.clone())])
            };
            req.retry_safe = is_single;
            inner.http.execute(&req).await?
        }
        MdbListRatingsCredential::Account(scope) => {
            let auth = inner
                .auth
                .as_ref()
                .ok_or_else(|| AppError::Auth("MDBList auth client not configured".to_owned()))?;
            let mut tokens = auth.authorization(*scope, None).await?;
            let mut resp = {
                let req = build_account_request(
                    &path,
                    is_single,
                    batch_body.as_deref(),
                    limit_key,
                    &tokens.access_token,
                );
                inner.http.execute(&req).await?
            };
            if resp.status == 401 {
                tokens = auth.authorization(*scope, Some(&tokens.access_token)).await?;
                let req = build_account_request(
                    &path,
                    is_single,
                    batch_body.as_deref(),
                    limit_key,
                    &tokens.access_token,
                );
                resp = inner.http.execute(&req).await?;
            }
            resp
        }
    };

    if !(200..=299).contains(&response.status) {
        return Err(AppError::Http {
            status: response.status,
            message: format!("MDBList ratings request failed for {} items", ids.len()),
        });
    }

    if is_single {
        let parsed = parse_mdblist_ratings(&response.body)?;
        let mut map = HashMap::with_capacity(1);
        map.insert(ids[0].clone(), parsed);
        Ok(map)
    } else {
        parse_mdblist_ratings_batch(&response.body)
    }
}

fn build_account_request(
    path: &str,
    is_single: bool,
    batch_body: Option<&str>,
    limit_key: &str,
    access_token: &str,
) -> MdbListHttpRequest {
    if is_single {
        MdbListHttpRequest::get(path, limit_key)
            .with_query(vec![("append_to_response".to_owned(), "keyword".to_owned())])
            .with_bearer(access_token)
    } else {
        MdbListHttpRequest::post_json(path, batch_body.unwrap_or_default(), limit_key)
            .with_bearer(access_token)
    }
}

fn select_ratings(ratings: &[MetaExternalRating], providers: &[String]) -> Vec<MetaExternalRating> {
    providers
        .iter()
        .filter_map(|p| ratings.iter().find(|r| r.source == *p).cloned())
        .collect()
}

fn normalize_mdblist_media_type(meta_type: &str) -> &'static str {
    if meta_type.trim().eq_ignore_ascii_case("movie") {
        "movie"
    } else {
        "show"
    }
}

/// Deterministic FNV-1a 64-bit hash so raw API keys never appear in `limit_key` maps or logs.
fn credential_limit_key(credential: &MdbListRatingsCredential) -> String {
    match credential {
        MdbListRatingsCredential::ApiKey(key) => {
            let mut hash: u64 = 0xcbf29ce484222325;
            for b in key.bytes() {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(0x100000001b3);
            }
            format!("apikey:{hash:016x}")
        }
        MdbListRatingsCredential::Account(scope) => {
            format!("profile:{}:{}", scope.profile_id, scope.generation)
        }
    }
}

/// Extracts the first `tt\d+` IMDb ID substring from an identifier string.
pub fn extract_imdb_id(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        if bytes[i] == b't' && bytes[i + 1] == b't' && bytes[i + 2].is_ascii_digit() {
            let mut end = i + 3;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            return Some(raw[i..end].to_owned());
        }
        i += 1;
    }
    None
}
