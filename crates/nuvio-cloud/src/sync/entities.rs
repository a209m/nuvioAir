//! Entity sync services: Addons, Plugins (`P0-06`), MediaServers (`RefusedServerTypes` 24h backoff),
//! Library (500-batch + `srv1:*` exclusion), WatchProgress (`1_000ms` tolerance + raw `position_ms`),
//! Watched (type-alias fallback), Collections (`CollectionJsonPreserver`), HomeCatalogSettings
//! (`home_catalog_shared` push gate), and Calendar (100-chunk + 120s overlap).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nuvio_core::{AppError, AppFeaturePolicy, AppStorage};
use serde::{Deserialize, Serialize};

macro_rules! query_first_opt {
    ($conn:expr, $sql:expr, $params:expr, $mapper:expr) => {{
        let mut stmt = $conn.prepare($sql)?;
        let mut rows = stmt.query_map($params, $mapper)?;
        let first = match rows.next() {
            Some(row) => Some(row?),
            None => None,
        };
        drop(rows);
        drop(stmt);
        first
    }};
}

macro_rules! query_dirty_library_keys {
    ($tx:expr, $profile_index:expr) => {{
        let mut stmt = $tx.prepare(
            "SELECT content_id, content_type FROM library_items WHERE profile_index = ?1 AND dirty != 0",
        )?;
        let rows = stmt.query_map([$profile_index], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        out
    }};
}

macro_rules! upsert_library_item {
    ($tx:expr, $profile_index:expr, $item:expr, $dirty:expr) => {{
        let genres_json = serde_json::to_string(&$item.genres)?;
        let sql = if $dirty {
            "INSERT INTO library_items (
                profile_index, content_id, content_type, name, poster, poster_shape,
                background, logo, description, release_info, imdb_rating, genres_json,
                addon_base_url, added_at, status, status_updated_at, dirty
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, 1)
            ON CONFLICT(profile_index, content_id, content_type) DO UPDATE SET
                name = excluded.name,
                poster = excluded.poster,
                poster_shape = excluded.poster_shape,
                background = excluded.background,
                logo = excluded.logo,
                description = excluded.description,
                release_info = excluded.release_info,
                imdb_rating = excluded.imdb_rating,
                genres_json = excluded.genres_json,
                addon_base_url = excluded.addon_base_url,
                added_at = excluded.added_at,
                status = excluded.status,
                status_updated_at = excluded.status_updated_at,
                dirty = 1"
        } else {
            "INSERT INTO library_items (
                profile_index, content_id, content_type, name, poster, poster_shape,
                background, logo, description, release_info, imdb_rating, genres_json,
                addon_base_url, added_at, status, status_updated_at, dirty
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, 0)
            ON CONFLICT(profile_index, content_id, content_type) DO UPDATE SET
                name = excluded.name,
                poster = excluded.poster,
                poster_shape = excluded.poster_shape,
                background = excluded.background,
                logo = excluded.logo,
                description = excluded.description,
                release_info = excluded.release_info,
                imdb_rating = excluded.imdb_rating,
                genres_json = excluded.genres_json,
                addon_base_url = excluded.addon_base_url,
                added_at = excluded.added_at,
                status = excluded.status,
                status_updated_at = excluded.status_updated_at,
                dirty = 0"
        };
        $tx.execute(
            sql,
            (
                $profile_index,
                $item.content_id.as_str(),
                $item.content_type.as_str(),
                $item.name.as_str(),
                $item.poster.as_deref(),
                $item.poster_shape.as_str(),
                $item.background.as_deref(),
                $item.logo.as_deref(),
                $item.description.as_deref(),
                $item.release_info.as_deref(),
                $item.imdb_rating.map(f64::from),
                genres_json.as_str(),
                $item.addon_base_url.as_deref(),
                $item.added_at,
                $item.status.as_deref(),
                $item.status_updated_at,
            ),
        )?;
    }};
}

macro_rules! upsert_progress_row {
    ($tx:expr, $profile_index:expr, $row:expr) => {{
        $tx.execute(
            "INSERT INTO watch_progress (
                profile_index, progress_key, content_id, content_type, video_id,
                season, episode, position_ms, duration_ms, last_watched, dirty
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
            ON CONFLICT(profile_index, progress_key) DO UPDATE SET
                content_id = excluded.content_id,
                content_type = excluded.content_type,
                video_id = excluded.video_id,
                season = excluded.season,
                episode = excluded.episode,
                position_ms = excluded.position_ms,
                duration_ms = excluded.duration_ms,
                last_watched = excluded.last_watched,
                dirty = excluded.dirty",
            (
                $profile_index,
                $row.resolved_key(),
                $row.content_id.as_str(),
                $row.content_type.as_str(),
                $row.video_id.as_str(),
                $row.season,
                $row.episode,
                $row.position_ms,
                $row.duration_ms,
                $row.last_watched,
                i64::from($row.dirty),
            ),
        )?;
    }};
}

macro_rules! query_dirty_watched_keys {
    ($tx:expr, $profile_index:expr) => {{
        let mut stmt = $tx.prepare(
            "SELECT watch_key FROM watched_items WHERE profile_index = ?1 AND provider = 'local' AND dirty != 0",
        )?;
        let rows = stmt.query_map([$profile_index], |r| r.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        out
    }};
}

macro_rules! upsert_watched_row {
    ($tx:expr, $profile_index:expr, $watch_key:expr, $content_id:expr, $content_type:expr, $title:expr, $season:expr, $episode:expr, $watched_at:expr, $dirty:expr) => {{
        $tx.execute(
            "INSERT INTO watched_items (
                profile_index, watch_key, content_id, content_type, title, season, episode, watched_at, provider, dirty
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'local', ?9)
            ON CONFLICT(profile_index, watch_key, provider) DO UPDATE SET
                content_id = excluded.content_id,
                content_type = excluded.content_type,
                title = excluded.title,
                season = excluded.season,
                episode = excluded.episode,
                watched_at = excluded.watched_at,
                dirty = excluded.dirty",
            (
                $profile_index,
                $watch_key,
                $content_id,
                $content_type,
                $title,
                $season,
                $episode,
                $watched_at,
                i64::from($dirty),
            ),
        )?;
    }};
}

fn library_pending_key(content_id: &str, content_type: &str) -> String {
    format!(
        "{}:{}",
        content_type.trim().to_ascii_lowercase(),
        content_id.trim()
    )
}

fn watched_delete_dedup_key(key: &WatchedDeleteKey) -> (String, Option<i32>, Option<i32>) {
    (key.content_id.trim().to_owned(), key.season, key.episode)
}

macro_rules! query_pending_library_deletes {
    ($conn:expr, $profile_index:expr) => {{
        let raw: Option<String> = query_first_opt!(
            $conn,
            "SELECT payload_json FROM profile_settings WHERE profile_index = ?1 AND namespace = ?2",
            ($profile_index, LIBRARY_PENDING_DELETES_NAMESPACE),
            |r| r.get(0)
        );
        let keys: Vec<LibrarySyncKey> = raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        keys.into_iter()
            .filter(|k| !is_server_item_id(&k.content_id))
            .collect::<Vec<LibrarySyncKey>>()
    }};
}

macro_rules! query_pending_watched_deletes {
    ($conn:expr, $profile_index:expr) => {{
        let raw: Option<String> = query_first_opt!(
            $conn,
            "SELECT payload_json FROM profile_settings WHERE profile_index = ?1 AND namespace = ?2",
            ($profile_index, WATCHED_PENDING_DELETES_NAMESPACE),
            |r| r.get(0)
        );
        let keys: Vec<WatchedDeleteKey> = raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        keys.into_iter()
            .filter(|k| !is_server_item_id(&k.content_id))
            .collect::<Vec<WatchedDeleteKey>>()
    }};
}
use serde_json::{Map, Value};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::auth::AuthRepository;
use crate::client::{AddonRow, PluginRow, SupabaseClient, SupabaseError};
use crate::profiles::ProfileRepository;
use crate::rpc::{
    AddonPushItem, CalendarRemoteSeries, CalendarSeries, LibraryDeltaSyncItem, LibrarySyncItem,
    LibrarySyncKey, PluginPushItem, SyncedServer, WatchProgressDeltaSyncEntry,
    WatchProgressSyncEntry, WatchedDeleteKey, WatchedSyncItem,
};
use crate::sync::{
    DebouncedTaskSlot, SyncScopeGuard, is_server_item_id, now_unix_ms, run_blocking, sha256_hex,
};

pub const ADDONS_PUSH_DEBOUNCE_MS: u64 = 500;
pub const PLUGINS_PUSH_DEBOUNCE_MS: u64 = 500;
pub const MEDIA_SERVER_PUSH_DEBOUNCE_MS: u64 = 500;
pub const REFUSED_SERVER_TYPES_NAMESPACE: &str = "refused_server_types";
pub const MEDIA_SERVER_META_NAMESPACE: &str = "media_server_sync_meta";
pub const REFUSED_SERVER_RETRY_AFTER_MS: i64 = 24 * 60 * 60 * 1_000;

pub const LIBRARY_SNAPSHOT_PAGE_SIZE: i32 = 500;
pub const LIBRARY_DELTA_PAGE_SIZE: i32 = 500;
pub const LIBRARY_MUTATION_BATCH_SIZE: usize = 500;
pub const LIBRARY_PUSH_DEBOUNCE_MS: u64 = 500;
pub const LIBRARY_PENDING_DELETES_NAMESPACE: &str = "library_pending_deletes";
pub const WATCHED_PENDING_DELETES_NAMESPACE: &str = "watched_pending_deletes";

pub const WATCH_PROGRESS_DELTA_PAGE_SIZE: i32 = 900;
pub const WATCH_PROGRESS_DEDUP_WINDOW_MS: u64 = 5_000;
pub const WATCH_PROGRESS_SNAPSHOT_CONFLICT_TOLERANCE_MS: i64 = 1_000;

pub const WATCHED_SNAPSHOT_PAGE_SIZE: i32 = 900;
pub const WATCHED_DELTA_PAGE_SIZE: i32 = 900;

pub const COLLECTION_FLOW_DEBOUNCE_MS: u64 = 1_500;
pub const COLLECTION_MANUAL_DEBOUNCE_MS: u64 = 500;

pub const HOME_CATALOG_PUSH_DEBOUNCE_MS: u64 = 500;
pub const HOME_CATALOG_SETTINGS_NS: &str = "home_catalog_settings";

pub const CALENDAR_PUSH_BATCH_SIZE: usize = 100;
pub const CALENDAR_PULL_OVERLAP_MS: i64 = 120_000;

const CURSOR_ENTITY_LIBRARY: &str = "library";
const CURSOR_ENTITY_WATCH_PROGRESS: &str = "watch_progress";
const CURSOR_ENTITY_WATCHED: &str = "watched";
const CURSOR_ENTITY_CALENDAR: &str = "calendar";

const COMPACT_WATCHED_TS_MIN: i64 = 19000101000000;
const COMPACT_WATCHED_TS_MAX: i64 = 29991231235959;
const MILLIS_PER_DAY: i64 = 86_400_000;

// ============================================================================
// 1. AddonsSync
// ============================================================================

fn canonical_addon_url_key(raw: &str) -> String {
    let trimmed = raw.trim();
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else if let Some(rest) = trimmed.strip_prefix("stremio://") {
        format!("https://{rest}")
    } else {
        format!("https://{trimmed}")
    };
    let without_fragment = with_scheme.split('#').next().unwrap_or(&with_scheme);
    let (path_raw, query) = match without_fragment.split_once('?') {
        Some((p, q)) => (p, q),
        None => (without_fragment, ""),
    };
    let lower_origin_path = match path_raw.split_once("://") {
        Some((scheme, rest)) => match rest.find('/') {
            Some(slash) => {
                format!(
                    "{}://{}{}",
                    scheme.to_ascii_lowercase(),
                    rest[..slash].to_ascii_lowercase(),
                    &rest[slash..]
                )
            }
            None => format!(
                "{}://{}",
                scheme.to_ascii_lowercase(),
                rest.to_ascii_lowercase()
            ),
        },
        None => path_raw.to_owned(),
    };
    let path = lower_origin_path.trim_end_matches('/');
    let with_suffix = if path.ends_with("/manifest.json") {
        path.to_owned()
    } else {
        format!("{path}/manifest.json")
    };
    if query.is_empty() {
        with_suffix
    } else {
        format!("{with_suffix}?{query}")
    }
}

type CachedAddonMeta = (Option<String>, Option<String>, Option<i64>);

fn merge_cached_addon_entry(existing: Option<&CachedAddonMeta>, incoming: &CachedAddonMeta) -> CachedAddonMeta {
    let Some(prev) = existing else {
        return incoming.clone();
    };
    let (prev_name, prev_manifest, prev_ts) = prev;
    let (inc_name, inc_manifest, inc_ts) = incoming;
    let use_incoming_manifest = match (prev_manifest.is_some(), inc_manifest.is_some()) {
        (false, true) => true,
        (true, false) => false,
        _ => inc_ts.unwrap_or(0) > prev_ts.unwrap_or(0),
    };
    let manifest_json = if use_incoming_manifest {
        inc_manifest.clone()
    } else {
        prev_manifest.clone()
    };
    let refreshed_at = if use_incoming_manifest {
        inc_ts.or(*prev_ts)
    } else {
        prev_ts.or(*inc_ts)
    };
    let name = inc_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            prev_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
    (name, manifest_json, refreshed_at)
}

pub struct AddonsSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    sync_mutex: Mutex<()>,
    debounce_slot: DebouncedTaskSlot,
    debounce_duration: Duration,
}

impl AddonsSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            sync_mutex: Mutex::new(()),
            debounce_slot: DebouncedTaskSlot::default(),
            debounce_duration: Duration::from_millis(ADDONS_PUSH_DEBOUNCE_MS),
        })
    }

    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce_duration = debounce;
        self
    }

    pub fn clear_account_state(&self) {
        self.debounce_slot.cancel();
    }

    pub async fn pull(&self, profile_id: i32) -> Result<Vec<AddonRow>, SupabaseError> {
        self.pull_guarded(profile_id, None).await
    }

    pub async fn pull_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<AddonRow>, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(Vec::new());
        };
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(Vec::new());
        }

        let effective_id = self
            .profile_repo
            .effective_addon_profile_id(profile_id)
            .await;
        let rows = self.client.select_addons(effective_id).await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(Vec::new());
        }

        let storage = self.storage.clone();
        let to_store = rows.clone();
        run_blocking("replace_addons", move || {
            storage.ensure_profile_exists(effective_id as i64)?;
            let now = now_unix_ms();
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let mut cached_rows: HashMap<String, CachedAddonMeta> = HashMap::new();
                {
                    let mut stmt = tx.prepare(
                        "SELECT manifest_url, name, manifest_json, refreshed_at
                         FROM addons WHERE profile_index = ?1",
                    )?;
                    let existing = stmt.query_map([effective_id as i64], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                        ))
                    })?;
                    for item in existing {
                        let (url, name, manifest_json, refreshed_at) = item?;
                        let canonical = canonical_addon_url_key(&url);
                        let entry = (name, manifest_json, refreshed_at);
                        let merged_exact = merge_cached_addon_entry(cached_rows.get(&url), &entry);
                        cached_rows.insert(url, merged_exact);
                        let merged_canon =
                            merge_cached_addon_entry(cached_rows.get(&canonical), &entry);
                        cached_rows.insert(canonical, merged_canon);
                    }
                }
                tx.execute("DELETE FROM addons WHERE profile_index = ?1", [effective_id as i64])?;
                for row in &to_store {
                    let cached = cached_rows
                        .get(row.url.as_str())
                        .or_else(|| cached_rows.get(&canonical_addon_url_key(&row.url)));
                    let resolved_name = row
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            cached
                                .and_then(|(n, _, _)| n.as_deref())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        })
                        .unwrap_or("");
                    let preserved_manifest_json = cached.and_then(|(_, m, _)| m.as_deref());
                    let resolved_refreshed_at = if preserved_manifest_json.is_some() {
                        cached.and_then(|(_, _, ts)| *ts).unwrap_or(now)
                    } else {
                        now
                    };
                    tx.execute(
                        "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        (
                            effective_id as i64,
                            row.url.as_str(),
                            resolved_name,
                            i64::from(row.enabled),
                            row.sort_order,
                            preserved_manifest_json,
                            resolved_refreshed_at,
                        ),
                    )?;
                }
                tx.commit()?;
                Ok(())
            })
        })
        .await?;
        Ok(rows)
    }

    pub async fn push_current(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        self.push_with_guard(&guard, None).await
    }

    pub async fn schedule_push(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> Option<tokio::task::JoinHandle<bool>> {
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await?;
        let token = self.debounce_slot.replace();
        let delay = self.debounce_duration;
        let this = self.clone();
        Some(tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => false,
                _ = tokio::time::sleep(delay) => {
                    this.push_with_guard(&guard, Some(&token)).await.unwrap_or(false)
                }
            }
        }))
    }

    async fn push_with_guard(
        &self,
        guard: &SyncScopeGuard,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        let effective_id = self
            .profile_repo
            .effective_addon_profile_id(guard.profile_id)
            .await;
        let storage = self.storage.clone();
        let items = run_blocking("load_addons", move || {
            storage.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT manifest_url, name, enabled, sort_order
                     FROM addons WHERE profile_index = ?1 ORDER BY sort_order ASC",
                )?;
                let rows = stmt.query_map([effective_id as i64], |r| {
                    Ok(AddonPushItem {
                        url: r.get(0)?,
                        name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        enabled: r.get::<_, i64>(2)? != 0,
                        sort_order: r.get(3)?,
                    })
                })?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row?);
                }
                Ok(out)
            })
        })
        .await?;

        let origin_id = self.client.origin_client_id().await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        self.client
            .rpc_sync_push_addons(effective_id, &items, &origin_id)
            .await?;
        Ok(true)
    }
}

// ============================================================================
// 2. PluginsSync (`P0-06`)
// ============================================================================

/// Canonical SHA-256 hash of a plugin list ordered by `(sort_order, url)` for echo suppression.
pub fn canonical_plugin_list_hash(items: &[PluginPushItem]) -> String {
    let mut sorted = items.to_vec();
    sorted.sort_by(|a, b| a.sort_order.cmp(&b.sort_order).then_with(|| a.url.cmp(&b.url)));
    let json = serde_json::to_string(&sorted).unwrap_or_default();
    sha256_hex(&json)
}

pub struct PluginsSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    plugins_enabled: bool,
    sync_mutex: Mutex<()>,
    skip_next_push_signature: std::sync::Mutex<Option<String>>,
    debounce_slot: DebouncedTaskSlot,
    debounce_duration: Duration,
}

impl PluginsSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            plugins_enabled: AppFeaturePolicy::desktop().plugins_enabled,
            sync_mutex: Mutex::new(()),
            skip_next_push_signature: std::sync::Mutex::new(None),
            debounce_slot: DebouncedTaskSlot::default(),
            debounce_duration: Duration::from_millis(PLUGINS_PUSH_DEBOUNCE_MS),
        })
    }

    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce_duration = debounce;
        self
    }

    pub fn with_plugins_enabled(mut self, enabled: bool) -> Self {
        self.plugins_enabled = enabled;
        self
    }

    pub fn is_enabled(&self) -> bool {
        self.plugins_enabled
    }

    pub fn clear_account_state(&self) {
        self.debounce_slot.cancel();
        if let Ok(mut g) = self.skip_next_push_signature.lock() {
            *g = None;
        }
    }

    pub fn skip_next_push_signature(&self) -> Option<String> {
        self.skip_next_push_signature
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    pub async fn pull(&self, profile_id: i32) -> Result<Vec<PluginRow>, SupabaseError> {
        self.pull_guarded(profile_id, None).await
    }

    pub async fn pull_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<PluginRow>, SupabaseError> {
        if !self.plugins_enabled {
            return Ok(Vec::new());
        }
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(Vec::new());
        };
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(Vec::new());
        }

        let effective_id = self
            .profile_repo
            .effective_plugin_profile_id(profile_id)
            .await;
        let rows = self.client.select_plugins(effective_id).await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(Vec::new());
        }

        let push_shape: Vec<PluginPushItem> = rows
            .iter()
            .map(|r| PluginPushItem {
                url: r.url.clone(),
                name: r.name.clone().unwrap_or_default(),
                enabled: r.enabled,
                sort_order: r.sort_order,
            })
            .collect();
        let canonical_hash = canonical_plugin_list_hash(&push_shape);

        let storage = self.storage.clone();
        let to_store = rows.clone();
        run_blocking("replace_plugins", move || {
            storage.ensure_profile_exists(effective_id as i64)?;
            let now = now_unix_ms();
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                tx.execute(
                    "DELETE FROM plugins WHERE profile_index = ?1",
                    [effective_id as i64],
                )?;
                for row in &to_store {
                    tx.execute(
                        "INSERT INTO plugins (profile_index, manifest_url, name, enabled, sort_order, refreshed_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        (
                            effective_id as i64,
                            row.url.as_str(),
                            row.name.as_deref().unwrap_or(""),
                            i64::from(row.enabled),
                            row.sort_order,
                            now,
                        ),
                    )?;
                }
                tx.commit()?;
                Ok(())
            })
        })
        .await?;

        if let Ok(mut skip) = self.skip_next_push_signature.lock() {
            *skip = Some(canonical_hash);
        }
        Ok(rows)
    }

    pub async fn push_current(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        if !self.plugins_enabled {
            return Ok(false);
        }
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        self.push_with_guard(&guard, None).await
    }

    /// Debounced (`500ms`) plugin push capturing `(server_hash, user_id, profile_id, profile_epoch)`.
    /// Drops stale push if profile, account, or server changed mid-debounce (`P0-06`).
    pub async fn schedule_push(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> Option<tokio::task::JoinHandle<bool>> {
        if !self.plugins_enabled {
            return None;
        }
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await?;
        let token = self.debounce_slot.replace();
        let delay = self.debounce_duration;
        let this = self.clone();
        Some(tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => false,
                _ = tokio::time::sleep(delay) => {
                    this.push_with_guard(&guard, Some(&token)).await.unwrap_or(false)
                }
            }
        }))
    }

    async fn push_with_guard(
        &self,
        guard: &SyncScopeGuard,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let effective_id = self
            .profile_repo
            .effective_plugin_profile_id(guard.profile_id)
            .await;
        let storage = self.storage.clone();
        let items = run_blocking("load_plugins", move || {
            storage.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT manifest_url, name, enabled, sort_order
                     FROM plugins WHERE profile_index = ?1 ORDER BY sort_order ASC",
                )?;
                let rows = stmt.query_map([effective_id as i64], |r| {
                    Ok(PluginPushItem {
                        url: r.get(0)?,
                        name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        enabled: r.get::<_, i64>(2)? != 0,
                        sort_order: r.get(3)?,
                    })
                })?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row?);
                }
                Ok(out)
            })
        })
        .await?;

        let hash = canonical_plugin_list_hash(&items);
        if let Ok(mut skip) = self.skip_next_push_signature.lock()
            && skip.as_deref() == Some(hash.as_str())
        {
            *skip = None;
            return Ok(false);
        }

        let origin_id = self.client.origin_client_id().await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        self.client
            .rpc_sync_push_plugins(effective_id, &items, &origin_id)
            .await?;
        Ok(true)
    }
}

// ============================================================================
// 3. MediaServerSync + RefusedServerTypes (24h backoff in SQLite local_caches)
// ============================================================================

pub fn server_key(provider_id: &str, remote_server_id: &str, remote_user_id: &str) -> String {
    format!("{provider_id}|{remote_server_id}|{remote_user_id}")
}

fn synced_server_key(server: &SyncedServer) -> String {
    server_key(&server.provider_id, &server.remote_server_id, &server.remote_user_id)
}

/// Exact `ServerSync.kt:mergeSyncedServers` logic.
pub fn merge_synced_servers(
    local: &[SyncedServer],
    remote: &[SyncedServer],
    synced_keys: Option<&HashSet<String>>,
) -> Vec<SyncedServer> {
    let local_by_key: HashMap<String, &SyncedServer> =
        local.iter().map(|s| (synced_server_key(s), s)).collect();
    let remote_keys: HashSet<String> = remote.iter().map(synced_server_key).collect();

    let mut merged: Vec<SyncedServer> = remote
        .iter()
        .map(|srv| {
            let key = synced_server_key(srv);
            if let Some(loc) = local_by_key.get(&key) {
                let mut copy = srv.clone();
                copy.id = loc.id.clone();
                copy.import_watch_state = copy.import_watch_state.or(loc.import_watch_state);
                copy
            } else {
                srv.clone()
            }
        })
        .collect();

    for loc in local {
        let key = synced_server_key(loc);
        let was_synced = synced_keys.is_some_and(|ks| ks.contains(&key));
        if !remote_keys.contains(&key) && !was_synced {
            merged.push(loc.clone());
        }
    }
    merged
}

#[derive(Debug, Clone)]
pub struct MediaServerSyncSnapshot {
    pub profile_id: i32,
    pub servers: Vec<SyncedServer>,
    pub pending_push: bool,
    pub synced_keys: Option<HashSet<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredServerSyncMeta {
    #[serde(default)]
    pending_push: bool,
    #[serde(default)]
    synced_keys: Option<Vec<String>>,
    #[serde(default)]
    identities: HashMap<String, (String, String)>, // connection_id -> (remote_server_id, remote_user_id)
}

/// Tracks backend-refused media server provider types for 24h in SQLite `local_caches`.
pub struct RefusedServerTypes {
    storage: Arc<AppStorage>,
}

impl RefusedServerTypes {
    pub fn new(storage: Arc<AppStorage>) -> Self {
        Self { storage }
    }

    pub async fn is_refused(&self, provider_id: &str, now_ms: i64) -> Result<bool, AppError> {
        let storage = self.storage.clone();
        let pid = provider_id.to_owned();
        run_blocking("check_refused_server", move || {
            is_server_type_refused_sync(&storage, &pid, now_ms)
        })
        .await
    }

    pub async fn record_refused(&self, provider_id: &str, now_ms: i64) -> Result<(), AppError> {
        let storage = self.storage.clone();
        let pid = provider_id.to_owned();
        run_blocking("record_refused_server", move || {
            storage.with_conn(|conn| {
                let expires_at = now_ms + REFUSED_SERVER_RETRY_AFTER_MS;
                conn.execute(
                    "INSERT INTO local_caches (namespace, cache_key, value_json, expires_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(namespace, cache_key) DO UPDATE SET value_json = excluded.value_json, expires_at = excluded.expires_at",
                    (
                        REFUSED_SERVER_TYPES_NAMESPACE,
                        pid.as_str(),
                        now_ms.to_string(),
                        expires_at,
                    ),
                )?;
                Ok(())
            })
        })
        .await
    }

    pub fn extract_refused_provider(err: &SupabaseError) -> Option<String> {
        const MARKER: &str = "Unsupported media server provider: ";
        let text = match err {
            SupabaseError::Http(resp) => resp
                .message
                .as_deref()
                .or(resp.error_description.as_deref())
                .unwrap_or(&resp.body),
            _ => return None,
        };
        let rest = text.split_once(MARKER)?.1;
        let id: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        (!id.is_empty()).then_some(id)
    }
}

fn is_server_type_refused_sync(
    storage: &AppStorage,
    provider_id: &str,
    now_ms: i64,
) -> Result<bool, AppError> {
    storage.with_conn(|conn| {
        let row: Option<(String, Option<i64>)> = query_first_opt!(
            conn,
            "SELECT value_json, expires_at FROM local_caches WHERE namespace = ?1 AND cache_key = ?2",
            (REFUSED_SERVER_TYPES_NAMESPACE, provider_id),
            |r| Ok((r.get(0)?, r.get(1)?))
        );
        let Some((val, expires_at)) = row else {
            return Ok(false);
        };
        let recorded_at = val.trim().parse::<i64>().unwrap_or(0);
        let expired = match expires_at {
            Some(exp) => now_ms >= exp,
            None => now_ms - recorded_at >= REFUSED_SERVER_RETRY_AFTER_MS,
        };
        if expired {
            conn.execute(
                "DELETE FROM local_caches WHERE namespace = ?1 AND cache_key = ?2",
                (REFUSED_SERVER_TYPES_NAMESPACE, provider_id),
            )?;
            Ok(false)
        } else {
            Ok(true)
        }
    })
}

pub struct MediaServerSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    refused: RefusedServerTypes,
    sync_mutex: Mutex<()>,
    debounce_slot: DebouncedTaskSlot,
    debounce_duration: Duration,
}

impl MediaServerSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        let refused = RefusedServerTypes::new(storage.clone());
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            refused,
            sync_mutex: Mutex::new(()),
            debounce_slot: DebouncedTaskSlot::default(),
            debounce_duration: Duration::from_millis(MEDIA_SERVER_PUSH_DEBOUNCE_MS),
        })
    }

    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce_duration = debounce;
        self
    }

    pub fn refused_types(&self) -> &RefusedServerTypes {
        &self.refused
    }

    pub fn clear_account_state(&self) {
        self.debounce_slot.cancel();
    }

    pub async fn save_local_servers(
        &self,
        profile_id: i32,
        servers: &[SyncedServer],
        pending_push: bool,
    ) -> Result<(), AppError> {
        let storage = self.storage.clone();
        let list = servers.to_vec();
        run_blocking("save_media_servers", move || {
            save_media_servers_sync(&storage, profile_id, &list, pending_push, None)
        })
        .await
    }

    pub async fn load_local_snapshot(
        &self,
        profile_id: i32,
    ) -> Result<MediaServerSyncSnapshot, AppError> {
        let storage = self.storage.clone();
        run_blocking("load_media_servers", move || load_media_servers_sync(&storage, profile_id)).await
    }

    pub async fn sync_from_remote(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        self.sync_from_remote_guarded(profile_id, None, now_unix_ms()).await
    }

    pub async fn sync_from_remote_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
        now_ms: i64,
    ) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };

        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let local = self.load_local_snapshot(profile_id).await?;
        let remote_rows = self.client.rpc_sync_pull_media_servers(profile_id).await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let Some(remote) = remote_rows.into_iter().next().map(|r| r.servers_json) else {
            if !local.servers.is_empty() || local.pending_push {
                let uploaded = self.upload_with_refused_filter(profile_id, &local.servers, now_ms).await?;
                self.mark_pushed(profile_id, &uploaded).await?;
            }
            return Ok(false);
        };

        let merged = merge_synced_servers(&local.servers, &remote, local.synced_keys.as_ref());
        let remote_keys: HashSet<String> = remote.iter().map(synced_server_key).collect();
        let changed = merged != local.servers;

        let storage = self.storage.clone();
        let merged_clone = merged.clone();
        let rkeys_clone = remote_keys.clone();
        run_blocking("apply_media_servers", move || {
            save_media_servers_sync(&storage, profile_id, &merged_clone, false, Some(&rkeys_clone))
        })
        .await?;

        let mut needs_push = false;
        for srv in &merged {
            if !remote_keys.contains(&synced_server_key(srv))
                && !self.refused.is_refused(&srv.provider_id, now_ms).await?
            {
                needs_push = true;
                break;
            }
        }
        if needs_push {
            let uploaded = self.upload_with_refused_filter(profile_id, &merged, now_ms).await?;
            self.mark_pushed(profile_id, &uploaded).await?;
        }
        Ok(changed)
    }

    pub async fn push_current(
        &self,
        profile_id: i32,
        now_ms: i64,
    ) -> Result<Vec<SyncedServer>, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(Vec::new());
        };
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, None)
            .await
        {
            return Ok(Vec::new());
        }
        let local = self.load_local_snapshot(profile_id).await?;
        let uploaded = self.upload_with_refused_filter(profile_id, &local.servers, now_ms).await?;
        self.mark_pushed(profile_id, &uploaded).await?;
        Ok(uploaded)
    }

    pub async fn schedule_push(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> Option<tokio::task::JoinHandle<bool>> {
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await?;
        let token = self.debounce_slot.replace();
        let delay = self.debounce_duration;
        let this = self.clone();
        Some(tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => false,
                _ = tokio::time::sleep(delay) => {
                    let _lock = this.sync_mutex.lock().await;
                    if !guard.is_current(&this.client, &this.auth_repo, &this.profile_repo, Some(&token)).await {
                        return false;
                    }
                    let Ok(local) = this.load_local_snapshot(guard.profile_id).await else { return false };
                    match this.upload_with_refused_filter(guard.profile_id, &local.servers, now_unix_ms()).await {
                        Ok(uploaded) => {
                            let _ = this.mark_pushed(guard.profile_id, &uploaded).await;
                            true
                        }
                        Err(_) => false,
                    }
                }
            }
        }))
    }

    async fn upload_with_refused_filter(
        &self,
        profile_id: i32,
        servers: &[SyncedServer],
        now_ms: i64,
    ) -> Result<Vec<SyncedServer>, SupabaseError> {
        let origin_id = self.client.origin_client_id().await?;
        let mut allowed = Vec::new();
        for s in servers {
            if !self.refused.is_refused(&s.provider_id, now_ms).await? {
                allowed.push(s.clone());
            }
        }
        loop {
            match self
                .client
                .rpc_sync_push_media_servers(profile_id, &allowed, &origin_id)
                .await
            {
                Ok(()) => return Ok(allowed),
                Err(err) => {
                    let Some(refused_provider) = RefusedServerTypes::extract_refused_provider(&err)
                        .filter(|id| allowed.iter().any(|s| s.provider_id == *id))
                    else {
                        return Err(err);
                    };
                    self.refused.record_refused(&refused_provider, now_ms).await?;
                    allowed.retain(|s| s.provider_id != refused_provider);
                }
            }
        }
    }

    async fn mark_pushed(
        &self,
        profile_id: i32,
        uploaded: &[SyncedServer],
    ) -> Result<(), AppError> {
        let uploaded_keys: HashSet<String> = uploaded.iter().map(synced_server_key).collect();
        let storage = self.storage.clone();
        run_blocking("mark_media_servers_pushed", move || {
            let mut meta = load_server_meta_sync(&storage, profile_id)?;
            meta.pending_push = false;
            meta.synced_keys = Some(uploaded_keys.into_iter().collect());
            save_server_meta_sync(&storage, profile_id, &meta)
        })
        .await
    }
}

fn server_token_vault_key(profile_id: i32, conn_id: &str) -> String {
    format!("p{profile_id}:server:{conn_id}:token")
}

fn server_refresh_token_vault_key(profile_id: i32, conn_id: &str) -> String {
    format!("p{profile_id}:server:{conn_id}:refresh_token")
}

fn load_server_meta_sync(
    storage: &AppStorage,
    profile_id: i32,
) -> Result<StoredServerSyncMeta, AppError> {
    let ck = profile_id.to_string();
    storage.with_conn(|conn| {
        let raw: Option<String> = query_first_opt!(
            conn,
            "SELECT value_json FROM local_caches WHERE namespace = ?1 AND cache_key = ?2",
            (MEDIA_SERVER_META_NAMESPACE, ck.as_str()),
            |r| r.get(0)
        );
        Ok(raw
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default())
    })
}

fn save_server_meta_sync(
    storage: &AppStorage,
    profile_id: i32,
    meta: &StoredServerSyncMeta,
) -> Result<(), AppError> {
    let ck = profile_id.to_string();
    let serialized = serde_json::to_string(meta)?;
    storage.with_conn(|conn| {
        conn.execute(
            "INSERT INTO local_caches (namespace, cache_key, value_json, expires_at)
             VALUES (?1, ?2, ?3, NULL)
             ON CONFLICT(namespace, cache_key) DO UPDATE SET value_json = excluded.value_json, expires_at = NULL",
            (MEDIA_SERVER_META_NAMESPACE, ck.as_str(), serialized.as_str()),
        )?;
        Ok(())
    })
}

fn load_media_servers_sync(
    storage: &AppStorage,
    profile_id: i32,
) -> Result<MediaServerSyncSnapshot, AppError> {
    let meta = load_server_meta_sync(storage, profile_id)?;
    let rows = storage.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT connection_id, provider_id, name, address, user_name, enabled,
                    use_catalog_metadata, import_watch_state, libraries_json, credential_ref
             FROM media_servers WHERE profile_index = ?1",
        )?;
        let mapped = stmt.query_map([profile_id as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                r.get::<_, i64>(5)? != 0,
                r.get::<_, i64>(6)? != 0,
                r.get::<_, i64>(7)? != 0,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in mapped {
            out.push(row?);
        }
        Ok(out)
    })?;

    let mut servers = Vec::with_capacity(rows.len());
    for (id, provider_id, name, address, user_name, enabled, use_cat, import_ws, libs_json, cred_ref) in rows {
        let token = storage.vault().get_secret(&cred_ref)?.unwrap_or_default();
        let libraries = serde_json::from_str(&libs_json).unwrap_or_default();
        let (remote_server_id, remote_user_id) = meta
            .identities
            .get(&id)
            .cloned()
            .unwrap_or_default();
        servers.push(SyncedServer {
            id,
            provider_id,
            name,
            address,
            remote_server_id,
            remote_user_id,
            user_name,
            token,
            libraries,
            enabled,
            use_catalog_metadata: use_cat,
            import_watch_state: Some(import_ws),
        });
    }
    Ok(MediaServerSyncSnapshot {
        profile_id,
        servers,
        pending_push: meta.pending_push,
        synced_keys: meta.synced_keys.map(|v| v.into_iter().collect()),
    })
}

fn save_media_servers_sync(
    storage: &AppStorage,
    profile_id: i32,
    servers: &[SyncedServer],
    pending_push: bool,
    synced_keys_override: Option<&HashSet<String>>,
) -> Result<(), AppError> {
    storage.ensure_profile_exists(profile_id as i64)?;
    let mut meta = load_server_meta_sync(storage, profile_id)?;
    let prior_rows: Vec<(String, String)> = storage.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT connection_id, credential_ref FROM media_servers WHERE profile_index = ?1",
        )?;
        let mapped = stmt.query_map([profile_id as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in mapped {
            out.push(row?);
        }
        Ok(out)
    })?;
    let prior_meta_ids: HashSet<String> = meta.identities.keys().cloned().collect();
    let new_ids: HashSet<&str> = servers.iter().map(|s| s.id.as_str()).collect();
    let mut new_identities = HashMap::with_capacity(servers.len());
    for s in servers {
        new_identities.insert(s.id.clone(), (s.remote_server_id.clone(), s.remote_user_id.clone()));
    }

    // Commit the SQLite replacement BEFORE mutating or deleting vault secrets so a DB failure
    // never leaves live media server rows pointing at deleted credentials.
    storage.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        tx.execute("DELETE FROM media_servers WHERE profile_index = ?1", [profile_id as i64])?;
        for s in servers {
            let cred_ref = server_token_vault_key(profile_id, &s.id);
            let libs_json = serde_json::to_string(&s.libraries)?;
            tx.execute(
                "INSERT INTO media_servers (
                    profile_index, connection_id, provider_id, name, address, user_name,
                    enabled, use_catalog_metadata, import_watch_state, libraries_json, credential_ref
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                (
                    profile_id as i64,
                    s.id.as_str(),
                    s.provider_id.as_str(),
                    s.name.as_str(),
                    s.address.as_str(),
                    s.user_name.as_str(),
                    i64::from(s.enabled),
                    i64::from(s.use_catalog_metadata),
                    i64::from(s.import_watch_state.unwrap_or(false)),
                    libs_json.as_str(),
                    cred_ref.as_str(),
                ),
            )?;
        }
        tx.commit()?;
        Ok(())
    })?;

    let mut keys_to_delete: HashSet<String> = HashSet::new();
    for (old_id, old_cred_ref) in prior_rows {
        if !new_ids.contains(old_id.as_str()) {
            if !old_cred_ref.trim().is_empty() {
                keys_to_delete.insert(old_cred_ref);
            }
            keys_to_delete.insert(server_token_vault_key(profile_id, &old_id));
            keys_to_delete.insert(server_refresh_token_vault_key(profile_id, &old_id));
        }
    }
    for old_id in prior_meta_ids {
        if !new_ids.contains(old_id.as_str()) {
            keys_to_delete.insert(server_token_vault_key(profile_id, &old_id));
            keys_to_delete.insert(server_refresh_token_vault_key(profile_id, &old_id));
        }
    }

    for s in servers {
        let cred_ref = server_token_vault_key(profile_id, &s.id);
        if s.token.is_empty() {
            keys_to_delete.insert(cred_ref);
            keys_to_delete.insert(server_refresh_token_vault_key(profile_id, &s.id));
        } else {
            storage.vault().set_secret(&cred_ref, &s.token)?;
        }
    }
    for key in keys_to_delete {
        storage.vault().delete_secret(&key)?;
    }

    meta.pending_push = pending_push;
    meta.identities = new_identities;
    if let Some(keys) = synced_keys_override {
        meta.synced_keys = Some(keys.iter().cloned().collect());
    }
    save_server_meta_sync(storage, profile_id, &meta)
}

// ============================================================================
// 4. LibrarySync (500-batch + srv1:* exclusion + dirty preservation)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct LibraryItemRecord {
    pub item: LibrarySyncItem,
    pub dirty: bool,
}

pub struct LibrarySync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    sync_mutex: Mutex<()>,
    debounce_slot: DebouncedTaskSlot,
    debounce_duration: Duration,
}

impl LibrarySync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            sync_mutex: Mutex::new(()),
            debounce_slot: DebouncedTaskSlot::default(),
            debounce_duration: Duration::from_millis(LIBRARY_PUSH_DEBOUNCE_MS),
        })
    }

    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce_duration = debounce;
        self
    }

    pub fn clear_account_state(&self) {
        self.debounce_slot.cancel();
    }

    pub async fn pull(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        self.pull_guarded(profile_id, None).await
    }

    pub async fn pull_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let storage = self.storage.clone();
        let pending_deletes = run_blocking("load_pending_lib_deletes", move || {
            load_library_pending_deletes_sync(&storage, profile_id)
        })
        .await?;
        if !pending_deletes.is_empty() {
            self.delete_items_locked(&guard, cancel, &pending_deletes)
                .await?;
            if !guard
                .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
                .await
            {
                return Ok(false);
            }
        }

        let storage = self.storage.clone();
        let cursor = run_blocking("load_lib_cursor", move || {
            load_sync_cursor_sync(&storage, profile_id, CURSOR_ENTITY_LIBRARY)
        })
        .await?;

        if !cursor.initialized {
            let new_cursor = self
                .client
                .rpc_sync_get_library_delta_cursor(profile_id)
                .await?;
            let mut snapshot = Vec::new();
            let mut offset = 0;
            loop {
                let page = self
                    .client
                    .rpc_sync_pull_library(profile_id, LIBRARY_SNAPSHOT_PAGE_SIZE, offset)
                    .await?;
                let count = page.len();
                snapshot.extend(page);
                if (count as i32) < LIBRARY_SNAPSHOT_PAGE_SIZE {
                    break;
                }
                offset += LIBRARY_SNAPSHOT_PAGE_SIZE;
            }
            if !guard
                .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
                .await
            {
                return Ok(false);
            }
            let storage = self.storage.clone();
            run_blocking("apply_lib_snapshot", move || {
                storage.ensure_profile_exists(profile_id as i64)?;
                storage.with_conn(|conn| {
                    let tx = conn.unchecked_transaction()?;
                    // Preserve all local dirty != 0 items and skip pending deletes during bootstrap.
                    tx.execute(
                        "DELETE FROM library_items WHERE profile_index = ?1 AND dirty = 0",
                        [profile_id as i64],
                    )?;
                    let dirty_keys: HashSet<String> = query_dirty_library_keys!(tx, profile_id as i64)
                        .into_iter()
                        .map(|(cid, ctype)| library_pending_key(&cid, &ctype))
                        .collect();
                    let pending_delete_keys: HashSet<String> =
                        query_pending_library_deletes!(tx, profile_id as i64)
                            .into_iter()
                            .map(|k| library_pending_key(&k.content_id, &k.content_type))
                            .collect();
                    for item in &snapshot {
                        let norm_key = library_pending_key(&item.content_id, &item.content_type);
                        if dirty_keys.contains(&norm_key) || pending_delete_keys.contains(&norm_key) {
                            continue;
                        }
                        upsert_library_item!(tx, profile_id as i64, item, false);
                    }
                    tx.commit()?;
                    Ok(())
                })?;
                save_sync_cursor_sync(&storage, profile_id, CURSOR_ENTITY_LIBRARY, new_cursor, true, None, Some(now_unix_ms()))
            })
            .await?;
            return Ok(true);
        }

        // Incremental delta pull
        let mut since_event = cursor.cursor_event_id;
        let mut latest_events: BTreeMap<(String, String), LibraryDeltaSyncItem> = BTreeMap::new();
        loop {
            let prev_since = since_event;
            let mut page = self
                .client
                .rpc_sync_pull_library_delta(profile_id, since_event, LIBRARY_DELTA_PAGE_SIZE)
                .await?;
            let count = page.len();
            page.sort_by_key(|e| e.event_id);
            for ev in page {
                if ev.event_id > since_event {
                    since_event = ev.event_id;
                }
                latest_events.insert((ev.content_id.clone(), ev.content_type.clone()), ev);
            }
            if (count as i32) < LIBRARY_DELTA_PAGE_SIZE {
                break;
            }
            if since_event <= prev_since {
                return Err(SupabaseError::Network {
                    message: "library delta pull cursor did not advance".to_owned(),
                    is_timeout: false,
                });
            }
        }
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        let changed = !latest_events.is_empty();
        let storage = self.storage.clone();
        run_blocking("apply_lib_delta", move || {
            storage.ensure_profile_exists(profile_id as i64)?;
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let dirty_keys: HashSet<String> = query_dirty_library_keys!(tx, profile_id as i64)
                    .into_iter()
                    .map(|(cid, ctype)| library_pending_key(&cid, &ctype))
                    .collect();
                let pending_delete_keys: HashSet<String> =
                    query_pending_library_deletes!(tx, profile_id as i64)
                        .into_iter()
                        .map(|k| library_pending_key(&k.content_id, &k.content_type))
                        .collect();
                for (_key, ev) in latest_events {
                    let norm_key = library_pending_key(&ev.content_id, &ev.content_type);
                    if dirty_keys.contains(&norm_key) {
                        continue;
                    }
                    if ev.operation.eq_ignore_ascii_case("delete") {
                        tx.execute(
                            "DELETE FROM library_items WHERE profile_index = ?1 AND content_id = ?2 AND content_type = ?3",
                            (profile_id as i64, ev.content_id.as_str(), ev.content_type.as_str()),
                        )?;
                    } else if !pending_delete_keys.contains(&norm_key) {
                        let item = LibrarySyncItem {
                            content_id: ev.content_id,
                            content_type: ev.content_type,
                            name: ev.name,
                            poster: ev.poster,
                            poster_shape: ev.poster_shape,
                            background: ev.background,
                            logo: ev.logo,
                            description: ev.description,
                            release_info: ev.release_info,
                            imdb_rating: ev.imdb_rating,
                            genres: ev.genres,
                            addon_base_url: ev.addon_base_url,
                            added_at: ev.added_at,
                            status: ev.status,
                            status_updated_at: ev.status_updated_at,
                        };
                        upsert_library_item!(tx, profile_id as i64, &item, false);
                    }
                }
                tx.commit()?;
                Ok(())
            })?;
            save_sync_cursor_sync(&storage, profile_id, CURSOR_ENTITY_LIBRARY, since_event, true, None, Some(now_unix_ms()))
        })
        .await?;
        Ok(changed)
    }

    /// Pushes items strictly excluding `srv1:*` media-server items, chunked by `500`.
    pub async fn push_items(
        &self,
        profile_id: i32,
        items: &[LibrarySyncItem],
    ) -> Result<usize, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(0);
        };
        let _lock = self.sync_mutex.lock().await;
        let filtered: Vec<LibrarySyncItem> = items
            .iter()
            .filter(|i| !is_server_item_id(&i.content_id))
            .cloned()
            .collect();
        if filtered.is_empty() {
            return Ok(0);
        }
        let origin_id = self.client.origin_client_id().await?;
        for chunk in filtered.chunks(LIBRARY_MUTATION_BATCH_SIZE) {
            if !guard
                .is_current(&self.client, &self.auth_repo, &self.profile_repo, None)
                .await
            {
                return Ok(0);
            }
            self.client
                .rpc_sync_push_library_items(profile_id, chunk, &origin_id)
                .await?;
        }
        let storage = self.storage.clone();
        let keys: Vec<(String, String, i64, Option<i64>)> = filtered
            .iter()
            .map(|i| (i.content_id.clone(), i.content_type.clone(), i.added_at, i.status_updated_at))
            .collect();
        run_blocking("clear_lib_dirty", move || {
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                for (cid, ctype, added_at, status_updated_at) in keys {
                    tx.execute(
                        "UPDATE library_items SET dirty = 0 WHERE profile_index = ?1 AND content_id = ?2 AND content_type = ?3 AND added_at = ?4 AND status_updated_at IS ?5",
                        (profile_id as i64, cid.as_str(), ctype.as_str(), added_at, status_updated_at),
                    )?;
                }
                tx.commit()?;
                Ok(())
            })?;
            let prev = load_sync_cursor_sync(&storage, profile_id, CURSOR_ENTITY_LIBRARY)?;
            save_sync_cursor_sync(&storage, profile_id, CURSOR_ENTITY_LIBRARY, prev.cursor_event_id, prev.initialized, Some(now_unix_ms()), None)
        })
        .await?;
        Ok(filtered.len())
    }

    /// Deletes items strictly excluding `srv1:*` media-server items, chunked by `500`,
    /// and clears confirmed keys from `library_pending_deletes`.
    pub async fn delete_items(
        &self,
        profile_id: i32,
        keys: &[LibrarySyncKey],
    ) -> Result<usize, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(0);
        };
        let _lock = self.sync_mutex.lock().await;
        self.delete_items_locked(&guard, None, keys).await
    }

    pub async fn flush_pending_deletes(&self, profile_id: i32) -> Result<usize, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(0);
        };
        let _lock = self.sync_mutex.lock().await;
        let storage = self.storage.clone();
        let pid = guard.profile_id;
        let pending = run_blocking("load_pending_lib_deletes", move || {
            load_library_pending_deletes_sync(&storage, pid)
        })
        .await?;
        if pending.is_empty() {
            return Ok(0);
        }
        self.delete_items_locked(&guard, None, &pending).await
    }

    async fn delete_items_locked(
        &self,
        guard: &SyncScopeGuard,
        cancel: Option<&CancellationToken>,
        keys: &[LibrarySyncKey],
    ) -> Result<usize, SupabaseError> {
        let filtered: Vec<LibrarySyncKey> = keys
            .iter()
            .filter(|k| !is_server_item_id(&k.content_id))
            .map(|k| LibrarySyncKey {
                content_id: k.content_id.trim().to_owned(),
                content_type: k.content_type.trim().to_ascii_lowercase(),
            })
            .collect();
        if filtered.is_empty() {
            return Ok(0);
        }
        let origin_id = self.client.origin_client_id().await?;
        let mut deleted = 0usize;
        for chunk in filtered.chunks(LIBRARY_MUTATION_BATCH_SIZE) {
            if !guard
                .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
                .await
            {
                return Ok(deleted);
            }
            self.client
                .rpc_sync_delete_library_items(guard.profile_id, chunk, &origin_id)
                .await?;
            let storage = self.storage.clone();
            let confirmed = chunk.to_vec();
            let pid = guard.profile_id;
            run_blocking("clear_pending_lib_deletes", move || {
                remove_library_pending_deletes_sync(&storage, pid, &confirmed)
            })
            .await?;
            deleted += chunk.len();
        }
        Ok(deleted)
    }

    pub async fn schedule_dirty_push(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> Option<tokio::task::JoinHandle<usize>> {
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await?;
        let token = self.debounce_slot.replace();
        let delay = self.debounce_duration;
        let this = self.clone();
        Some(tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => 0,
                _ = tokio::time::sleep(delay) => {
                    if !guard.is_current(&this.client, &this.auth_repo, &this.profile_repo, Some(&token)).await {
                        return 0;
                    }
                    let storage = this.storage.clone();
                    let storage_del = this.storage.clone();
                    let pid = guard.profile_id;
                    let dirty = run_blocking("load_dirty_lib", move || load_dirty_library_items_sync(&storage, pid))
                        .await
                        .unwrap_or_default();
                    let mut pushed = 0usize;
                    if !dirty.is_empty() {
                        pushed += this.push_items(pid, &dirty).await.unwrap_or(0);
                    }
                    let pending_deletes = run_blocking("load_pending_lib_deletes", move || {
                        load_library_pending_deletes_sync(&storage_del, pid)
                    })
                    .await
                    .unwrap_or_default();
                    if !pending_deletes.is_empty() {
                        pushed += this.delete_items(pid, &pending_deletes).await.unwrap_or(0);
                    }
                    pushed
                }
            }
        }))
    }
}

pub fn load_library_pending_deletes_sync(
    storage: &AppStorage,
    profile_id: i32,
) -> Result<Vec<LibrarySyncKey>, AppError> {
    storage.with_conn(|conn| Ok(query_pending_library_deletes!(conn, profile_id as i64)))
}

fn remove_library_pending_deletes_sync(
    storage: &AppStorage,
    profile_id: i32,
    confirmed: &[LibrarySyncKey],
) -> Result<(), AppError> {
    if confirmed.is_empty() {
        return Ok(());
    }
    let remove_set: HashSet<String> = confirmed
        .iter()
        .map(|k| library_pending_key(&k.content_id, &k.content_type))
        .collect();
    storage.with_conn(|conn| {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res: Result<(), AppError> = (|| {
            let raw: Option<String> = query_first_opt!(
                conn,
                "SELECT payload_json FROM profile_settings WHERE profile_index = ?1 AND namespace = ?2",
                (profile_id as i64, LIBRARY_PENDING_DELETES_NAMESPACE),
                |r| r.get(0)
            );
            let Some(raw_json) = raw else {
                return Ok(());
            };
            let mut keys: Vec<LibrarySyncKey> =
                serde_json::from_str(&raw_json).unwrap_or_default();
            let before = keys.len();
            keys.retain(|k| {
                !is_server_item_id(&k.content_id)
                    && !remove_set.contains(&library_pending_key(&k.content_id, &k.content_type))
            });
            if keys.len() != before {
                let json = serde_json::to_string(&keys)?;
                conn.execute(
                    "UPDATE profile_settings SET payload_json = ?1, updated_at = ?2
                     WHERE profile_index = ?3 AND namespace = ?4",
                    (
                        &json,
                        now_unix_ms(),
                        profile_id as i64,
                        LIBRARY_PENDING_DELETES_NAMESPACE,
                    ),
                )?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                conn.execute_batch("COMMIT")?;
                Ok(())
            }
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    })
}

fn load_dirty_library_items_sync(
    storage: &AppStorage,
    profile_id: i32,
) -> Result<Vec<LibrarySyncItem>, AppError> {
    storage.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT content_id, content_type, name, poster, poster_shape, background, logo,
                    description, release_info, imdb_rating, genres_json, addon_base_url,
                    added_at, status, status_updated_at
             FROM library_items WHERE profile_index = ?1 AND dirty != 0",
        )?;
        let rows = stmt.query_map([profile_id as i64], |r| {
            let genres_raw: String = r.get(10)?;
            Ok(LibrarySyncItem {
                content_id: r.get(0)?,
                content_type: r.get(1)?,
                name: r.get(2)?,
                poster: r.get(3)?,
                poster_shape: r.get(4)?,
                background: r.get(5)?,
                logo: r.get(6)?,
                description: r.get(7)?,
                release_info: r.get(8)?,
                imdb_rating: r.get::<_, Option<f64>>(9)?.map(|v| v as f32),
                genres: serde_json::from_str(&genres_raw).unwrap_or_default(),
                addon_base_url: r.get(11)?,
                added_at: r.get(12)?,
                status: r.get(13)?,
                status_updated_at: r.get(14)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
}

// ============================================================================
// 5. WatchProgressSync (1_000ms tolerance, raw position_ms, opaque key reconciliation)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchProgressRecord {
    pub progress_key: String,
    pub content_id: String,
    pub content_type: String,
    pub video_id: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub last_watched: i64,
    pub dirty: bool,
}

impl WatchProgressRecord {
    pub fn synthetic_key(content_id: &str, season: Option<i32>, episode: Option<i32>) -> String {
        match (season, episode) {
            (Some(s), Some(e)) => format!("{content_id}_s{s}e{e}"),
            _ => content_id.to_owned(),
        }
    }

    pub fn resolved_key(&self) -> String {
        if !self.progress_key.trim().is_empty() {
            self.progress_key.clone()
        } else {
            Self::synthetic_key(&self.content_id, self.season, self.episode)
        }
    }

    pub fn is_completed(&self) -> bool {
        self.duration_ms > 0
            && i128::from(self.position_ms) * 100 >= i128::from(self.duration_ms) * 90
    }

    pub fn is_in_progress(&self) -> bool {
        !self.is_completed() && self.position_ms > 0
    }

    pub fn to_sync_entry(&self) -> WatchProgressSyncEntry {
        WatchProgressSyncEntry {
            content_id: self.content_id.clone(),
            content_type: self.content_type.clone(),
            video_id: self.video_id.clone(),
            season: self.season,
            episode: self.episode,
            position: self.position_ms, // Preserves raw position_ms verbatim!
            duration: self.duration_ms,
            last_watched: self.last_watched,
            progress_key: self.resolved_key(),
        }
    }

    pub fn is_fresher_than(&self, other: &Self) -> bool {
        (
            self.last_watched,
            self.position_ms,
            self.duration_ms,
            &self.video_id,
            &self.content_id,
            &self.progress_key,
        ) > (
            other.last_watched,
            other.position_ms,
            other.duration_ms,
            &other.video_id,
            &other.content_id,
            &other.progress_key,
        )
    }
}

/// Exact `WatchProgressRules.kt` `1_000ms` snapshot conflict tolerance:
/// in-progress beats completed when `in_progress.last_watched >= completed.last_watched - 1_000`.
pub fn should_replace_progress_snapshot_entry(
    existing: &WatchProgressRecord,
    candidate: &WatchProgressRecord,
) -> bool {
    let existing_in_progress = existing.is_in_progress();
    let candidate_in_progress = candidate.is_in_progress();
    if existing_in_progress != candidate_in_progress {
        let (in_progress, completed) = if candidate_in_progress {
            (candidate, existing)
        } else {
            (existing, candidate)
        };
        let in_progress_current = in_progress.last_watched
            >= completed.last_watched - WATCH_PROGRESS_SNAPSHOT_CONFLICT_TOLERANCE_MS;
        return if candidate_in_progress {
            in_progress_current
        } else {
            !in_progress_current
        };
    }
    candidate.last_watched > existing.last_watched
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchProgressIdentityReconciliation {
    pub entries: Vec<WatchProgressRecord>,
    pub migrated_keys: BTreeMap<String, String>,
}

/// Exact `WatchProgressIdentity.kt:reconcileLocalProgressKeysWithSnapshot` logic.
pub fn reconcile_local_progress_keys(
    server_records: &[WatchProgressSyncEntry],
    local_entries: &[WatchProgressRecord],
) -> WatchProgressIdentityReconciliation {
    let server_keys: HashSet<String> = server_records
        .iter()
        .map(resolved_sync_entry_key)
        .collect();

    let mut by_identity: HashMap<(&str, Option<i32>, Option<i32>), HashSet<String>> = HashMap::new();
    for rec in server_records {
        by_identity
            .entry((rec.content_id.as_str(), rec.season, rec.episode))
            .or_default()
            .insert(resolved_sync_entry_key(rec));
    }
    let unique_key_by_identity: HashMap<(&str, Option<i32>, Option<i32>), String> = by_identity
        .into_iter()
        .filter_map(|(id, keys)| {
            if keys.len() == 1 {
                keys.into_iter().next().map(|k| (id, k))
            } else {
                None
            }
        })
        .collect();

    let mut migrated_keys = BTreeMap::new();
    let entries = local_entries
        .iter()
        .map(|entry| {
            let local_key = entry.resolved_key();
            if server_keys.contains(&local_key) {
                return entry.clone();
            }
            let synthetic =
                WatchProgressRecord::synthetic_key(&entry.content_id, entry.season, entry.episode);
            if local_key == synthetic
                && let Some(server_key) =
                    unique_key_by_identity.get(&(entry.content_id.as_str(), entry.season, entry.episode))
                && server_key != &local_key
            {
                migrated_keys.insert(local_key, server_key.clone());
                let mut migrated = entry.clone();
                migrated.progress_key = server_key.clone();
                return migrated;
            }
            entry.clone()
        })
        .collect();

    WatchProgressIdentityReconciliation {
        entries,
        migrated_keys,
    }
}

fn resolved_sync_entry_key(entry: &WatchProgressSyncEntry) -> String {
    if !entry.progress_key.trim().is_empty() {
        entry.progress_key.clone()
    } else {
        WatchProgressRecord::synthetic_key(&entry.content_id, entry.season, entry.episode)
    }
}

fn resolved_delta_entry_key(entry: &WatchProgressDeltaSyncEntry) -> String {
    if !entry.progress_key.trim().is_empty() {
        entry.progress_key.clone()
    } else {
        WatchProgressRecord::synthetic_key(&entry.content_id, entry.season, entry.episode)
    }
}

pub struct WatchProgressSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    sync_mutex: Mutex<()>,
    recent_writes: std::sync::Mutex<HashMap<(i32, String), (Instant, i64, i64, i64)>>,
}

impl WatchProgressSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            sync_mutex: Mutex::new(()),
            recent_writes: std::sync::Mutex::new(HashMap::new()),
        })
    }

    pub fn clear_account_state(&self) {
        if let Ok(mut g) = self.recent_writes.lock() {
            g.clear();
        }
    }

    pub async fn pull(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        self.pull_guarded(profile_id, None).await
    }

    pub async fn pull_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let storage = self.storage.clone();
        let cursor = run_blocking("load_wp_cursor", move || {
            load_sync_cursor_sync(&storage, profile_id, CURSOR_ENTITY_WATCH_PROGRESS)
        })
        .await?;

        if !cursor.initialized {
            let new_cursor = self
                .client
                .rpc_sync_get_watch_progress_delta_cursor(profile_id)
                .await?;
            let remote = self
                .client
                .rpc_sync_pull_watch_progress(profile_id, None, None)
                .await?;
            if !guard
                .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
                .await
            {
                return Ok(false);
            }
            let storage = self.storage.clone();
            run_blocking("apply_wp_snapshot", move || {
                storage.ensure_profile_exists(profile_id as i64)?;
                let local = load_progress_rows_sync(&storage, profile_id)?;
                let reconciled = reconcile_local_progress_keys(&remote, &local);
                let mut merged: BTreeMap<String, WatchProgressRecord> = reconciled
                    .entries
                    .into_iter()
                    .map(|e| (e.resolved_key(), e))
                    .collect();

                for rec in remote {
                    let key = resolved_sync_entry_key(&rec);
                    let candidate = WatchProgressRecord {
                        progress_key: key.clone(),
                        content_id: rec.content_id,
                        content_type: rec.content_type,
                        video_id: rec.video_id,
                        season: rec.season,
                        episode: rec.episode,
                        position_ms: rec.position, // Raw position_ms preserved verbatim!
                        duration_ms: rec.duration,
                        last_watched: rec.last_watched,
                        dirty: false,
                    };
                    match merged.get(&key) {
                        Some(existing) if existing.dirty => {
                            if !existing.is_fresher_than(&candidate)
                                && should_replace_progress_snapshot_entry(existing, &candidate)
                            {
                                merged.insert(key, candidate);
                            }
                        }
                        Some(existing) => {
                            if should_replace_progress_snapshot_entry(existing, &candidate) {
                                merged.insert(key, candidate);
                            }
                        }
                        None => {
                            merged.insert(key, candidate);
                        }
                    }
                }

                storage.with_conn(|conn| {
                    let tx = conn.unchecked_transaction()?;
                    tx.execute(
                        "DELETE FROM watch_progress WHERE profile_index = ?1",
                        [profile_id as i64],
                    )?;
                    for row in merged.values() {
                        upsert_progress_row!(tx, profile_id as i64, row);
                    }
                    tx.commit()?;
                    Ok(())
                })?;
                save_sync_cursor_sync(
                    &storage,
                    profile_id,
                    CURSOR_ENTITY_WATCH_PROGRESS,
                    new_cursor,
                    true,
                    None,
                    Some(now_unix_ms()),
                )
            })
            .await?;
            return Ok(true);
        }

        // Incremental delta pull
        let mut since_event = cursor.cursor_event_id;
        let mut latest_events: BTreeMap<String, WatchProgressDeltaSyncEntry> = BTreeMap::new();
        loop {
            let prev_since = since_event;
            let mut page = self
                .client
                .rpc_sync_pull_watch_progress_delta(
                    profile_id,
                    since_event,
                    WATCH_PROGRESS_DELTA_PAGE_SIZE,
                )
                .await?;
            let count = page.len();
            page.sort_by_key(|e| e.event_id);
            for ev in page {
                if ev.event_id > since_event {
                    since_event = ev.event_id;
                }
                latest_events.insert(resolved_delta_entry_key(&ev), ev);
            }
            if (count as i32) < WATCH_PROGRESS_DELTA_PAGE_SIZE {
                break;
            }
            if since_event <= prev_since {
                return Err(SupabaseError::Network {
                    message: "watch progress delta pull cursor did not advance".to_owned(),
                    is_timeout: false,
                });
            }
        }
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        let changed = !latest_events.is_empty();
        let storage = self.storage.clone();
        run_blocking("apply_wp_delta", move || {
            storage.ensure_profile_exists(profile_id as i64)?;
            let local_map: HashMap<String, WatchProgressRecord> =
                load_progress_rows_sync(&storage, profile_id)?
                    .into_iter()
                    .map(|e| (e.resolved_key(), e))
                    .collect();
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                for (key, ev) in latest_events {
                    let existing = local_map.get(&key);
                    let is_dirty = existing.is_some_and(|e| e.dirty);
                    if ev.operation.eq_ignore_ascii_case("delete") {
                        if !is_dirty {
                            tx.execute(
                                "DELETE FROM watch_progress WHERE profile_index = ?1 AND progress_key = ?2",
                                (profile_id as i64, key.as_str()),
                            )?;
                        }
                    } else {
                        let candidate = WatchProgressRecord {
                            progress_key: key.clone(),
                            content_id: ev.content_id,
                            content_type: ev.content_type,
                            video_id: ev.video_id,
                            season: ev.season,
                            episode: ev.episode,
                            position_ms: ev.position, // Raw position_ms preserved!
                            duration_ms: ev.duration,
                            last_watched: ev.last_watched,
                            dirty: false,
                        };
                        if let Some(cur) = existing
                            && cur.dirty
                            && cur.is_fresher_than(&candidate)
                        {
                            continue;
                        }
                        upsert_progress_row!(tx, profile_id as i64, &candidate);
                    }
                }
                tx.commit()?;
                Ok(())
            })?;
            save_sync_cursor_sync(
                &storage,
                profile_id,
                CURSOR_ENTITY_WATCH_PROGRESS,
                since_event,
                true,
                None,
                Some(now_unix_ms()),
            )
        })
        .await?;
        Ok(changed)
    }

    /// Pushes progress entries skipping `srv1:*` IDs and deduplicating identical writes within `5_000ms`.
    pub async fn push_entries(
        &self,
        profile_id: i32,
        entries: &[WatchProgressRecord],
    ) -> Result<usize, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(0);
        };
        let _lock = self.sync_mutex.lock().await;
        let now = Instant::now();
        let dedup_window = Duration::from_millis(WATCH_PROGRESS_DEDUP_WINDOW_MS);
        let to_push: Vec<WatchProgressSyncEntry> = {
            let mut writes = self
                .recent_writes
                .lock()
                .map_err(|_| AppError::Platform("watch progress dedup mutex poisoned".to_owned()))?;
            writes.retain(|_, (at, _, _, _)| now.duration_since(*at) < dedup_window);
            entries
                .iter()
                .filter(|e| !is_server_item_id(&e.content_id) && !is_server_item_id(&e.video_id))
                .filter(|e| {
                    let key = (profile_id, e.resolved_key());
                    match writes.get(&key) {
                        Some((at, pos, dur, ts))
                            if now.duration_since(*at) < dedup_window
                                && *pos == e.position_ms
                                && *dur == e.duration_ms
                                && *ts == e.last_watched =>
                        {
                            false
                        }
                        _ => true,
                    }
                })
                .map(WatchProgressRecord::to_sync_entry)
                .collect()
        };
        if to_push.is_empty() {
            return Ok(0);
        }
        let origin_id = self.client.origin_client_id().await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, None)
            .await
        {
            return Ok(0);
        }
        self.client
            .rpc_sync_push_watch_progress(profile_id, &to_push, &origin_id)
            .await?;

        if let Ok(mut writes) = self.recent_writes.lock() {
            let stamp = Instant::now();
            writes.retain(|_, (at, _, _, _)| stamp.duration_since(*at) < dedup_window);
            for item in &to_push {
                writes.insert(
                    (profile_id, resolved_sync_entry_key(item)),
                    (stamp, item.position, item.duration, item.last_watched),
                );
            }
        }
        Ok(to_push.len())
    }

    pub async fn delete_keys(
        &self,
        profile_id: i32,
        keys: &[String],
    ) -> Result<usize, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(0);
        };
        let _lock = self.sync_mutex.lock().await;
        let filtered: Vec<String> = keys
            .iter()
            .filter(|k| !is_server_item_id(k))
            .cloned()
            .collect();
        if filtered.is_empty() {
            return Ok(0);
        }
        let origin_id = self.client.origin_client_id().await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, None)
            .await
        {
            return Ok(0);
        }
        self.client
            .rpc_sync_delete_watch_progress(profile_id, &filtered, &origin_id)
            .await?;
        Ok(filtered.len())
    }
}

fn load_progress_rows_sync(
    storage: &AppStorage,
    profile_id: i32,
) -> Result<Vec<WatchProgressRecord>, AppError> {
    storage.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT progress_key, content_id, content_type, video_id, season, episode,
                    position_ms, duration_ms, last_watched, dirty
             FROM watch_progress WHERE profile_index = ?1",
        )?;
        let rows = stmt.query_map([profile_id as i64], |r| {
            Ok(WatchProgressRecord {
                progress_key: r.get(0)?,
                content_id: r.get(1)?,
                content_type: r.get(2)?,
                video_id: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                season: r.get(4)?,
                episode: r.get(5)?,
                position_ms: r.get(6)?,
                duration_ms: r.get(7)?,
                last_watched: r.get(8)?,
                dirty: r.get::<_, i64>(9)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
}

// ============================================================================
// 6. WatchedSync (1-indexed 900 pages, type-alias fallback, compact ts norm)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedItemRecord {
    pub content_id: String,
    pub content_type: String,
    pub title: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub watched_at: i64,
    pub dirty: bool,
}

pub fn watched_item_type_aliases(content_type: &str) -> Vec<String> {
    match content_type.trim().to_ascii_lowercase().as_str() {
        "movie" | "film" => vec!["movie".to_owned(), "film".to_owned()],
        "series" | "show" | "tv" | "tvshow" | "anime" => vec![
            "series".to_owned(),
            "show".to_owned(),
            "tv".to_owned(),
            "tvshow".to_owned(),
            "anime".to_owned(),
        ],
        other => vec![other.to_owned()],
    }
}

pub fn watched_item_key(
    content_type: &str,
    content_id: &str,
    season: Option<i32>,
    episode: Option<i32>,
) -> String {
    let norm_type = content_type.trim().to_ascii_lowercase();
    match (season, episode) {
        (Some(s), Some(e)) => format!("{norm_type}:{content_id}:s{s}e{e}"),
        _ => format!("{norm_type}:{content_id}"),
    }
}

/// Normalizes legacy compact `YYYYMMDDHHMMSS` timestamps (`19000101000000..=29991231235959`) to epoch ms.
pub fn normalize_watched_marked_at_epoch_ms(value: i64) -> i64 {
    if !(COMPACT_WATCHED_TS_MIN..=COMPACT_WATCHED_TS_MAX).contains(&value) {
        return value;
    }
    let raw = format!("{value:014}");
    let parse = |range: std::ops::Range<usize>| raw[range].parse::<i64>().ok();
    let (Some(y), Some(m), Some(d), Some(h), Some(min), Some(sec)) = (
        parse(0..4),
        parse(4..6),
        parse(6..8),
        parse(8..10),
        parse(10..12),
        parse(12..14),
    ) else {
        return value;
    };
    if !(1..=12).contains(&m)
        || !(1..=31).contains(&d)
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&min)
        || !(0..=59).contains(&sec)
    {
        return value;
    }
    let days = days_from_civil(y, m as u32, d as u32);
    days * MILLIS_PER_DAY + (h * 3600 + min * 60 + sec) * 1_000
}

pub struct WatchedSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    sync_mutex: Mutex<()>,
    debounce_slot: DebouncedTaskSlot,
    debounce_duration: Duration,
}

impl WatchedSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            sync_mutex: Mutex::new(()),
            debounce_slot: DebouncedTaskSlot::default(),
            debounce_duration: Duration::from_millis(LIBRARY_PUSH_DEBOUNCE_MS),
        })
    }

    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce_duration = debounce;
        self
    }

    pub fn clear_account_state(&self) {
        self.debounce_slot.cancel();
    }

    pub async fn pull(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        self.pull_guarded(profile_id, None).await
    }

    pub async fn pull_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let storage = self.storage.clone();
        let pending_deletes = run_blocking("load_pending_watched_deletes", move || {
            load_watched_pending_deletes_sync(&storage, profile_id)
        })
        .await?;
        if !pending_deletes.is_empty() {
            self.delete_items_locked(&guard, cancel, &pending_deletes)
                .await?;
            if !guard
                .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
                .await
            {
                return Ok(false);
            }
        }

        let storage = self.storage.clone();
        let cursor = run_blocking("load_watched_cursor", move || {
            load_sync_cursor_sync(&storage, profile_id, CURSOR_ENTITY_WATCHED)
        })
        .await?;

        if !cursor.initialized {
            let new_cursor = self
                .client
                .rpc_sync_get_watched_items_delta_cursor(profile_id)
                .await?;
            let mut snapshot = Vec::new();
            let mut page_num = 1;
            loop {
                let page = self
                    .client
                    .rpc_sync_pull_watched_items(profile_id, page_num, WATCHED_SNAPSHOT_PAGE_SIZE)
                    .await?;
                let count = page.len();
                snapshot.extend(page);
                if (count as i32) < WATCHED_SNAPSHOT_PAGE_SIZE {
                    break;
                }
                page_num += 1;
            }
            if !guard
                .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
                .await
            {
                return Ok(false);
            }
            let storage = self.storage.clone();
            run_blocking("apply_watched_snapshot", move || {
                storage.ensure_profile_exists(profile_id as i64)?;
                storage.with_conn(|conn| {
                    let tx = conn.unchecked_transaction()?;
                    tx.execute(
                        "DELETE FROM watched_items WHERE profile_index = ?1 AND provider = 'local' AND dirty = 0",
                        [profile_id as i64],
                    )?;
                    let dirty_keys = query_dirty_watched_keys!(tx, profile_id as i64);
                    let pending_delete_keys: HashSet<(String, Option<i32>, Option<i32>)> =
                        query_pending_watched_deletes!(tx, profile_id as i64)
                            .into_iter()
                            .map(|k| watched_delete_dedup_key(&k))
                            .collect();
                    for item in &snapshot {
                        let wk = watched_item_key(&item.content_type, &item.content_id, item.season, item.episode);
                        let dedup_key = (item.content_id.trim().to_owned(), item.season, item.episode);
                        if dirty_keys.contains(&wk) || pending_delete_keys.contains(&dedup_key) {
                            continue;
                        }
                        let ts = normalize_watched_marked_at_epoch_ms(item.watched_at);
                        upsert_watched_row!(tx, profile_id as i64, wk.as_str(), item.content_id.as_str(), item.content_type.as_str(), item.title.as_str(), item.season, item.episode, ts, false);
                    }
                    tx.commit()?;
                    Ok(())
                })?;
                save_sync_cursor_sync(
                    &storage,
                    profile_id,
                    CURSOR_ENTITY_WATCHED,
                    new_cursor,
                    true,
                    None,
                    Some(now_unix_ms()),
                )
            })
            .await?;
            return Ok(true);
        }

        // Incremental delta pull
        let mut since_event = cursor.cursor_event_id;
        let mut events = Vec::new();
        loop {
            let prev_since = since_event;
            let mut page = self
                .client
                .rpc_sync_pull_watched_items_delta(profile_id, since_event, WATCHED_DELTA_PAGE_SIZE)
                .await?;
            let count = page.len();
            page.sort_by_key(|e| e.event_id);
            for ev in page {
                if ev.event_id > since_event {
                    since_event = ev.event_id;
                }
                events.push(ev);
            }
            if (count as i32) < WATCHED_DELTA_PAGE_SIZE {
                break;
            }
            if since_event <= prev_since {
                return Err(SupabaseError::Network {
                    message: "watched items delta pull cursor did not advance".to_owned(),
                    is_timeout: false,
                });
            }
        }
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        let changed = !events.is_empty();
        let storage = self.storage.clone();
        run_blocking("apply_watched_delta", move || {
            storage.ensure_profile_exists(profile_id as i64)?;
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let pending_delete_keys: HashSet<(String, Option<i32>, Option<i32>)> =
                    query_pending_watched_deletes!(tx, profile_id as i64)
                        .into_iter()
                        .map(|k| watched_delete_dedup_key(&k))
                        .collect();
                for ev in events {
                    let exact_key = watched_item_key(&ev.content_type, &ev.content_id, ev.season, ev.episode);
                    let ts = normalize_watched_marked_at_epoch_ms(ev.watched_at);
                    if ev.operation.eq_ignore_ascii_case("delete") {
                        let exact_deleted = tx.execute(
                            "DELETE FROM watched_items WHERE profile_index = ?1 AND provider = 'local' AND watch_key = ?2 AND dirty = 0",
                            (profile_id as i64, exact_key.as_str()),
                        )?;
                        if exact_deleted == 0 {
                            let aliases = watched_item_type_aliases(&ev.content_type);
                            let mut stmt = tx.prepare(
                                "SELECT watch_key, content_type, dirty FROM watched_items
                                 WHERE profile_index = ?1 AND provider = 'local'
                                   AND content_id = ?2 AND season IS ?3 AND episode IS ?4",
                            )?;
                            let mapped = stmt.query_map(
                                (profile_id as i64, ev.content_id.as_str(), ev.season, ev.episode),
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                            )?;
                            let mut candidates: Vec<(String, String, i64)> = Vec::new();
                            for row in mapped {
                                candidates.push(row?);
                            }
                            drop(stmt);
                            for (wk, ctype, dirty) in candidates {
                                if dirty == 0 && aliases.contains(&ctype.trim().to_ascii_lowercase()) {
                                    tx.execute(
                                        "DELETE FROM watched_items WHERE profile_index = ?1 AND provider = 'local' AND watch_key = ?2",
                                        (profile_id as i64, wk.as_str()),
                                    )?;
                                }
                            }
                        }
                    } else {
                        let dedup_key = (ev.content_id.trim().to_owned(), ev.season, ev.episode);
                        if pending_delete_keys.contains(&dedup_key) {
                            continue;
                        }
                        let existing: Option<(i64, i64)> = query_first_opt!(
                            tx,
                            "SELECT watched_at, dirty FROM watched_items WHERE profile_index = ?1 AND provider = 'local' AND watch_key = ?2",
                            (profile_id as i64, exact_key.as_str()),
                            |r| Ok((r.get(0)?, r.get(1)?))
                        );
                        if let Some((cur_ts, dirty)) = existing
                            && (dirty != 0 || cur_ts > ts)
                        {
                            continue;
                        }
                        upsert_watched_row!(
                            tx,
                            profile_id as i64,
                            exact_key.as_str(),
                            ev.content_id.as_str(),
                            ev.content_type.as_str(),
                            ev.title.as_str(),
                            ev.season,
                            ev.episode,
                            ts,
                            false
                        );
                    }
                }
                tx.commit()?;
                Ok(())
            })?;
            save_sync_cursor_sync(
                &storage,
                profile_id,
                CURSOR_ENTITY_WATCHED,
                since_event,
                true,
                None,
                Some(now_unix_ms()),
            )
        })
        .await?;
        Ok(changed)
    }

    pub async fn push_items(
        &self,
        profile_id: i32,
        items: &[WatchedItemRecord],
    ) -> Result<usize, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(0);
        };
        let _lock = self.sync_mutex.lock().await;
        let filtered: Vec<&WatchedItemRecord> = items
            .iter()
            .filter(|i| !is_server_item_id(&i.content_id))
            .collect();
        let payload: Vec<WatchedSyncItem> = filtered
            .iter()
            .map(|i| WatchedSyncItem {
                content_id: i.content_id.clone(),
                content_type: i.content_type.clone(),
                title: i.title.clone(),
                season: i.season,
                episode: i.episode,
                watched_at: normalize_watched_marked_at_epoch_ms(i.watched_at),
            })
            .collect();
        if payload.is_empty() {
            return Ok(0);
        }
        let origin_id = self.client.origin_client_id().await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, None)
            .await
        {
            return Ok(0);
        }
        self.client
            .rpc_sync_push_watched_items(profile_id, &payload, &origin_id)
            .await?;
        let storage = self.storage.clone();
        let clean_keys: Vec<(String, Option<i32>, Option<i32>, i64)> = filtered
            .iter()
            .map(|i| (i.content_id.clone(), i.season, i.episode, i.watched_at))
            .collect();
        run_blocking("clear_watched_dirty", move || {
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                for (cid, season, episode, watched_at) in clean_keys {
                    tx.execute(
                        "UPDATE watched_items SET dirty = 0
                         WHERE profile_index = ?1 AND provider = 'local'
                           AND content_id = ?2 AND season IS ?3 AND episode IS ?4 AND watched_at = ?5",
                        (profile_id as i64, cid.as_str(), season, episode, watched_at),
                    )?;
                }
                tx.commit()?;
                Ok(())
            })
        })
        .await?;
        Ok(payload.len())
    }

    /// Deletes watched items strictly excluding `srv1:*` IDs and clears confirmed keys
    /// from `watched_pending_deletes`.
    pub async fn delete_items(
        &self,
        profile_id: i32,
        keys: &[WatchedDeleteKey],
    ) -> Result<usize, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(0);
        };
        let _lock = self.sync_mutex.lock().await;
        self.delete_items_locked(&guard, None, keys).await
    }

    pub async fn flush_pending_deletes(&self, profile_id: i32) -> Result<usize, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(0);
        };
        let _lock = self.sync_mutex.lock().await;
        let storage = self.storage.clone();
        let pid = guard.profile_id;
        let pending = run_blocking("load_pending_watched_deletes", move || {
            load_watched_pending_deletes_sync(&storage, pid)
        })
        .await?;
        if pending.is_empty() {
            return Ok(0);
        }
        self.delete_items_locked(&guard, None, &pending).await
    }

    async fn delete_items_locked(
        &self,
        guard: &SyncScopeGuard,
        cancel: Option<&CancellationToken>,
        keys: &[WatchedDeleteKey],
    ) -> Result<usize, SupabaseError> {
        let payload: Vec<WatchedDeleteKey> = keys
            .iter()
            .filter(|k| !is_server_item_id(&k.content_id))
            .map(|k| WatchedDeleteKey {
                content_id: k.content_id.trim().to_owned(),
                season: k.season,
                episode: k.episode,
            })
            .collect();
        if payload.is_empty() {
            return Ok(0);
        }
        let origin_id = self.client.origin_client_id().await?;
        let mut deleted = 0usize;
        for chunk in payload.chunks(LIBRARY_MUTATION_BATCH_SIZE) {
            if !guard
                .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
                .await
            {
                return Ok(deleted);
            }
            self.client
                .rpc_sync_delete_watched_items(guard.profile_id, chunk, &origin_id)
                .await?;
            let storage = self.storage.clone();
            let confirmed = chunk.to_vec();
            let pid = guard.profile_id;
            run_blocking("clear_pending_watched_deletes", move || {
                remove_watched_pending_deletes_sync(&storage, pid, &confirmed)
            })
            .await?;
            deleted += chunk.len();
        }
        Ok(deleted)
    }

    pub async fn schedule_dirty_push(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> Option<tokio::task::JoinHandle<usize>> {
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await?;
        let token = self.debounce_slot.replace();
        let delay = self.debounce_duration;
        let this = self.clone();
        Some(tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => 0,
                _ = tokio::time::sleep(delay) => {
                    if !guard.is_current(&this.client, &this.auth_repo, &this.profile_repo, Some(&token)).await {
                        return 0;
                    }
                    let storage = this.storage.clone();
                    let storage_del = this.storage.clone();
                    let pid = guard.profile_id;
                    let dirty = run_blocking("load_dirty_watched", move || {
                        load_dirty_watched_items_sync(&storage, pid)
                    })
                    .await
                    .unwrap_or_default();
                    let mut pushed = 0usize;
                    if !dirty.is_empty() {
                        pushed += this.push_items(pid, &dirty).await.unwrap_or(0);
                    }
                    let pending_deletes = run_blocking("load_pending_watched_deletes", move || {
                        load_watched_pending_deletes_sync(&storage_del, pid)
                    })
                    .await
                    .unwrap_or_default();
                    if !pending_deletes.is_empty() {
                        pushed += this.delete_items(pid, &pending_deletes).await.unwrap_or(0);
                    }
                    pushed
                }
            }
        }))
    }
}

fn load_dirty_watched_items_sync(
    storage: &AppStorage,
    profile_id: i32,
) -> Result<Vec<WatchedItemRecord>, AppError> {
    storage.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT content_id, content_type, title, season, episode, watched_at
             FROM watched_items
             WHERE profile_index = ?1 AND provider = 'local' AND dirty != 0",
        )?;
        let rows = stmt.query_map([profile_id as i64], |r| {
            Ok(WatchedItemRecord {
                content_id: r.get(0)?,
                content_type: r.get(1)?,
                title: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                season: r.get(3)?,
                episode: r.get(4)?,
                watched_at: r.get(5)?,
                dirty: true,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
}

pub fn load_watched_pending_deletes_sync(
    storage: &AppStorage,
    profile_id: i32,
) -> Result<Vec<WatchedDeleteKey>, AppError> {
    storage.with_conn(|conn| Ok(query_pending_watched_deletes!(conn, profile_id as i64)))
}

fn remove_watched_pending_deletes_sync(
    storage: &AppStorage,
    profile_id: i32,
    confirmed: &[WatchedDeleteKey],
) -> Result<(), AppError> {
    if confirmed.is_empty() {
        return Ok(());
    }
    let remove_set: HashSet<(String, Option<i32>, Option<i32>)> =
        confirmed.iter().map(watched_delete_dedup_key).collect();
    storage.with_conn(|conn| {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res: Result<(), AppError> = (|| {
            let raw: Option<String> = query_first_opt!(
                conn,
                "SELECT payload_json FROM profile_settings WHERE profile_index = ?1 AND namespace = ?2",
                (profile_id as i64, WATCHED_PENDING_DELETES_NAMESPACE),
                |r| r.get(0)
            );
            let Some(raw_json) = raw else {
                return Ok(());
            };
            let mut keys: Vec<WatchedDeleteKey> =
                serde_json::from_str(&raw_json).unwrap_or_default();
            let before = keys.len();
            keys.retain(|k| {
                !is_server_item_id(&k.content_id)
                    && !remove_set.contains(&watched_delete_dedup_key(k))
            });
            if keys.len() != before {
                let json = serde_json::to_string(&keys)?;
                conn.execute(
                    "UPDATE profile_settings SET payload_json = ?1, updated_at = ?2
                     WHERE profile_index = ?3 AND namespace = ?4",
                    (
                        &json,
                        now_unix_ms(),
                        profile_id as i64,
                        WATCHED_PENDING_DELETES_NAMESPACE,
                    ),
                )?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                conn.execute_batch("COMMIT")?;
                Ok(())
            }
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    })
}

// ============================================================================
// 7. CollectionSync (1_500ms flow / 500ms manual + CollectionJsonPreserver)
// ============================================================================

/// Exact `CollectionJsonPreserver.kt` merge preserving unknown fields verbatim across
/// collection, folder, `sources`, and `catalogSources` levels.
pub fn merge_collection_json_preserving_unknown(
    raw_collections_json: &Value,
    updated_collections_json: &Value,
) -> Value {
    let raw_by_id = array_by_key(raw_collections_json, |obj| {
        obj.get("id").and_then(Value::as_str).map(str::to_owned)
    });
    let Some(updated_arr) = updated_collections_json.as_array() else {
        return updated_collections_json.clone();
    };
    let merged: Vec<Value> = updated_arr
        .iter()
        .map(|entry| {
            let Some(encoded_obj) = entry.as_object() else {
                return entry.clone();
            };
            let id = encoded_obj.get("id").and_then(Value::as_str);
            let raw_obj = id.and_then(|i| raw_by_id.get(i));
            merge_collection_obj(raw_obj, encoded_obj)
        })
        .collect();
    Value::Array(merged)
}

fn merge_collection_obj(raw: Option<&Map<String, Value>>, encoded: &Map<String, Value>) -> Value {
    let mut out = raw.cloned().unwrap_or_default();
    let raw_folders = raw
        .and_then(|r| r.get("folders"))
        .map(|v| array_by_key(v, |o| o.get("id").and_then(Value::as_str).map(str::to_owned)))
        .unwrap_or_default();

    for (k, v) in encoded {
        if k == "folders"
            && let Some(folders_arr) = v.as_array()
        {
            let merged_folders: Vec<Value> = folders_arr
                .iter()
                .map(|f| match f.as_object() {
                    Some(fo) => {
                        let rf = fo
                            .get("id")
                            .and_then(Value::as_str)
                            .and_then(|i| raw_folders.get(i));
                        merge_folder_obj(rf, fo)
                    }
                    None => f.clone(),
                })
                .collect();
            out.insert(k.clone(), Value::Array(merged_folders));
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn merge_folder_obj(raw: Option<&Map<String, Value>>, encoded: &Map<String, Value>) -> Value {
    let mut out = raw.cloned().unwrap_or_default();
    let raw_unified = raw
        .and_then(|r| r.get("sources"))
        .map(|v| array_by_key(v, unified_source_key))
        .unwrap_or_default();
    let raw_catalogs = raw
        .and_then(|r| r.get("catalogSources"))
        .map(|v| array_by_key(v, catalog_source_key))
        .unwrap_or_default();

    for (k, v) in encoded {
        if k == "sources"
            && let Some(arr) = v.as_array()
        {
            let merged: Vec<Value> = arr
                .iter()
                .map(|s| match s.as_object() {
                    Some(so) => {
                        let rs = unified_source_key(so).and_then(|key| raw_unified.get(&key));
                        merge_plain_obj(rs, so)
                    }
                    None => s.clone(),
                })
                .collect();
            out.insert(k.clone(), Value::Array(merged));
        } else if k == "catalogSources"
            && let Some(arr) = v.as_array()
        {
            let merged: Vec<Value> = arr
                .iter()
                .map(|s| match s.as_object() {
                    Some(so) => {
                        let rs = catalog_source_key(so).and_then(|key| raw_catalogs.get(&key));
                        merge_plain_obj(rs, so)
                    }
                    None => s.clone(),
                })
                .collect();
            out.insert(k.clone(), Value::Array(merged));
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn merge_plain_obj(raw: Option<&Map<String, Value>>, encoded: &Map<String, Value>) -> Value {
    let mut out = raw.cloned().unwrap_or_default();
    for (k, v) in encoded {
        out.insert(k.clone(), v.clone());
    }
    Value::Object(out)
}

fn array_by_key(
    value: &Value,
    key_fn: impl Fn(&Map<String, Value>) -> Option<String>,
) -> HashMap<String, Map<String, Value>> {
    let mut out = HashMap::new();
    if let Some(arr) = value.as_array() {
        for item in arr {
            if let Some(obj) = item.as_object()
                && let Some(k) = key_fn(obj)
            {
                out.insert(k, obj.clone());
            }
        }
    }
    out
}

fn catalog_source_key(obj: &Map<String, Value>) -> Option<String> {
    let addon_id = obj.get("addonId")?.as_str()?;
    let ctype = obj.get("type")?.as_str()?;
    let catalog_id = obj.get("catalogId")?.as_str()?;
    Some(format!("{addon_id}|{ctype}|{catalog_id}"))
}

fn unified_source_key(obj: &Map<String, Value>) -> Option<String> {
    let provider = obj
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("addon");
    let field_str = |k: &str| {
        obj.get(k)
            .and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .unwrap_or_default()
    };
    if provider.eq_ignore_ascii_case("tmdb") {
        let source_type = obj.get("tmdbSourceType")?.as_str()?;
        Some(format!(
            "{provider}|{source_type}|{}|{}|{}",
            field_str("tmdbId"),
            field_str("mediaType"),
            field_str("sortBy")
        ))
    } else if provider.eq_ignore_ascii_case("trakt") {
        let list_id = obj.get("traktListId")?.as_str()?;
        Some(format!(
            "{provider}|{list_id}|{}|{}|{}",
            field_str("mediaType"),
            field_str("sortBy"),
            field_str("sortHow")
        ))
    } else {
        let addon_id = obj.get("addonId")?.as_str()?;
        let ctype = obj.get("type")?.as_str()?;
        let catalog_id = obj.get("catalogId")?.as_str()?;
        Some(format!("{provider}|{addon_id}|{ctype}|{catalog_id}"))
    }
}

pub struct CollectionSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    sync_mutex: Mutex<()>,
    is_syncing_from_remote: std::sync::atomic::AtomicBool,
    debounce_slot: DebouncedTaskSlot,
    flow_debounce: Duration,
    manual_debounce: Duration,
}

impl CollectionSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            sync_mutex: Mutex::new(()),
            is_syncing_from_remote: std::sync::atomic::AtomicBool::new(false),
            debounce_slot: DebouncedTaskSlot::default(),
            flow_debounce: Duration::from_millis(COLLECTION_FLOW_DEBOUNCE_MS),
            manual_debounce: Duration::from_millis(COLLECTION_MANUAL_DEBOUNCE_MS),
        })
    }

    pub fn with_debounces(mut self, flow_debounce: Duration, manual_debounce: Duration) -> Self {
        self.flow_debounce = flow_debounce;
        self.manual_debounce = manual_debounce;
        self
    }

    pub fn clear_account_state(&self) {
        self.debounce_slot.cancel();
    }

    pub async fn load_raw_json(&self, profile_id: i32) -> Result<String, AppError> {
        let storage = self.storage.clone();
        run_blocking("load_collections", move || {
            storage.with_conn(|conn| {
                let raw: Option<String> = query_first_opt!(
                    conn,
                    "SELECT raw_json FROM collections WHERE profile_index = ?1",
                    [profile_id as i64],
                    |r| r.get(0)
                );
                Ok(raw.unwrap_or_else(|| "[]".to_owned()))
            })
        })
        .await
    }

    pub async fn save_raw_json(&self, profile_id: i32, raw_json: &str) -> Result<(), AppError> {
        let storage = self.storage.clone();
        let owned = raw_json.to_owned();
        run_blocking("save_collections", move || {
            storage.ensure_profile_exists(profile_id as i64)?;
            let now = now_unix_ms();
            storage.with_conn(|conn| {
                conn.execute(
                    "INSERT INTO collections (profile_index, raw_json, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(profile_index) DO UPDATE SET raw_json = excluded.raw_json, updated_at = excluded.updated_at",
                    (profile_id as i64, owned.as_str(), now),
                )?;
                Ok(())
            })
        })
        .await
    }

    pub async fn pull(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        self.pull_guarded(profile_id, None).await
    }

    pub async fn pull_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let rows = self.client.rpc_sync_pull_collections(profile_id).await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        let Some(blob) = rows.into_iter().next() else {
            return Ok(false);
        };
        let remote_val = if blob.collections_json.is_null() {
            Value::Array(Vec::new())
        } else {
            blob.collections_json
        };
        let remote_raw = serde_json::to_string(&remote_val)?;
        let local_raw = self.load_raw_json(profile_id).await?;
        if remote_raw == local_raw {
            return Ok(false);
        }
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        self.is_syncing_from_remote
            .store(true, std::sync::atomic::Ordering::Release);
        let save_res = self.save_raw_json(profile_id, &remote_raw).await;
        self.is_syncing_from_remote
            .store(false, std::sync::atomic::Ordering::Release);
        save_res?;
        Ok(true)
    }

    pub async fn push_current(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        self.push_with_guard(&guard, None).await
    }

    pub async fn on_local_change(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> Option<tokio::task::JoinHandle<bool>> {
        self.schedule_push_with_delay(profile_id, self.flow_debounce)
            .await
    }

    pub async fn trigger_push(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> Option<tokio::task::JoinHandle<bool>> {
        self.schedule_push_with_delay(profile_id, self.manual_debounce)
            .await
    }

    async fn schedule_push_with_delay(
        self: &Arc<Self>,
        profile_id: i32,
        delay: Duration,
    ) -> Option<tokio::task::JoinHandle<bool>> {
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await?;
        let token = self.debounce_slot.replace();
        let this = self.clone();
        Some(tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => false,
                _ = tokio::time::sleep(delay) => {
                    this.push_with_guard(&guard, Some(&token)).await.unwrap_or(false)
                }
            }
        }))
    }

    async fn push_with_guard(
        &self,
        guard: &SyncScopeGuard,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        if self
            .is_syncing_from_remote
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(false);
        }
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        let raw = self.load_raw_json(guard.profile_id).await?;
        let val: Value = serde_json::from_str(&raw).unwrap_or_else(|_| Value::Array(Vec::new()));
        let origin_id = self.client.origin_client_id().await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        self.client
            .rpc_sync_push_collections(guard.profile_id, &val, &origin_id)
            .await?;
        Ok(true)
    }
}

// ============================================================================
// 8. HomeCatalogSettingsSync (`home_catalog_shared`, push gate before initial pull)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCatalogItem {
    #[serde(default)]
    pub addon_id: String,
    #[serde(default, rename = "type")]
    pub item_type: String,
    #[serde(default)]
    pub catalog_id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub custom_title: String,
    #[serde(default)]
    pub is_collection: bool,
    #[serde(default)]
    pub collection_id: String,
    #[serde(default)]
    pub key: String,
    /// Local-only field preserved across remote apply (`heroSourceEnabled`), never pushed.
    #[serde(skip)]
    pub hero_source_enabled: bool,
}

impl SyncCatalogItem {
    pub fn preference_key(&self) -> String {
        if !self.key.trim().is_empty() {
            return self.key.clone();
        }
        if self.is_collection {
            format!("collection_{}", self.collection_id)
        } else {
            format!("{}:{}:{}", self.addon_id, self.item_type, self.catalog_id)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncHomeCatalogPayload {
    #[serde(default = "default_true")]
    pub show_catalog_type: bool,
    #[serde(default)]
    pub hide_unreleased_content: bool,
    #[serde(default)]
    pub items: Vec<SyncCatalogItem>,
}

impl Default for SyncHomeCatalogPayload {
    fn default() -> Self {
        Self {
            show_catalog_type: true,
            hide_unreleased_content: false,
            items: Vec::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

/// Exact `HomeCatalogSettingsSyncService.kt:mergeHomeCatalogSettingsJson`:
/// retains unknown keys from `remote_json` and overlays `local_json` keys.
pub fn merge_home_catalog_settings_json(
    remote_json: Option<&Map<String, Value>>,
    local_json: &Map<String, Value>,
) -> Map<String, Value> {
    let mut out = remote_json.cloned().unwrap_or_default();
    for (k, v) in local_json {
        out.insert(k.clone(), v.clone());
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HomePullToken {
    user_id: String,
    profile_id: i32,
}

struct HomeCachedShared {
    token: HomePullToken,
    settings_json: Map<String, Value>,
}

pub struct HomeCatalogSettingsSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    sync_mutex: tokio::sync::Mutex<()>,
    completed_initial_pull: std::sync::Mutex<Option<HomePullToken>>,
    cached_shared: std::sync::Mutex<Option<HomeCachedShared>>,
    debounce_slot: DebouncedTaskSlot,
    debounce_duration: Duration,
}

impl HomeCatalogSettingsSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            sync_mutex: tokio::sync::Mutex::new(()),
            completed_initial_pull: std::sync::Mutex::new(None),
            cached_shared: std::sync::Mutex::new(None),
            debounce_slot: DebouncedTaskSlot::default(),
            debounce_duration: Duration::from_millis(HOME_CATALOG_PUSH_DEBOUNCE_MS),
        })
    }

    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce_duration = debounce;
        self
    }

    pub fn clear_account_state(&self) {
        self.debounce_slot.cancel();
        if let Ok(mut g) = self.completed_initial_pull.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.cached_shared.lock() {
            *g = None;
        }
    }

    pub fn has_completed_initial_pull(&self, user_id: &str, profile_id: i32) -> bool {
        self.completed_initial_pull
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .is_some_and(|t| t.user_id == user_id && t.profile_id == profile_id)
    }

    pub async fn load_local(&self, profile_id: i32) -> Result<SyncHomeCatalogPayload, AppError> {
        let storage = self.storage.clone();
        run_blocking("load_home_catalog", move || {
            let raw = storage.get_profile_setting(profile_id as i64, HOME_CATALOG_SETTINGS_NS)?;
            Ok(raw
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default())
        })
        .await
    }

    pub async fn save_local(
        &self,
        profile_id: i32,
        payload: &SyncHomeCatalogPayload,
    ) -> Result<(), AppError> {
        let serialized = serde_json::to_string(payload)?;
        let storage = self.storage.clone();
        run_blocking("save_home_catalog", move || {
            storage.ensure_profile_exists(profile_id as i64)?;
            storage.set_profile_setting(profile_id as i64, HOME_CATALOG_SETTINGS_NS, &serialized)
        })
        .await
    }

    /// Exports local home catalog settings strictly excluding `srv1:*` server catalog entries.
    pub fn export_for_sync(local: &SyncHomeCatalogPayload) -> SyncHomeCatalogPayload {
        SyncHomeCatalogPayload {
            show_catalog_type: local.show_catalog_type,
            hide_unreleased_content: local.hide_unreleased_content,
            items: local
                .items
                .iter()
                .filter(|item| {
                    !is_server_item_id(&item.preference_key()) && !is_server_item_id(&item.addon_id)
                })
                .cloned()
                .collect(),
        }
    }

    pub async fn pull(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        self.pull_guarded(profile_id, None).await
    }

    pub async fn pull_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let _sync_guard = self.sync_mutex.lock().await;
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        let token = HomePullToken {
            user_id: guard.user_id.clone(),
            profile_id,
        };

        let local = self.load_local(profile_id).await?;
        let rows = self
            .client
            .rpc_sync_pull_home_catalog_settings(profile_id)
            .await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let remote_obj = rows
            .into_iter()
            .next()
            .and_then(|r| r.settings_json)
            .and_then(|v| v.as_object().cloned());

        let Some(obj) = remote_obj else {
            if let Ok(mut cache) = self.cached_shared.lock() {
                *cache = Some(HomeCachedShared {
                    token: token.clone(),
                    settings_json: Map::new(),
                });
            }
            self.mark_initial_pull_complete(token);
            return Ok(false);
        };

        let mut decoded =
            serde_json::from_value::<SyncHomeCatalogPayload>(Value::Object(obj.clone()))
                .map_err(SupabaseError::Serialization)?;
        if let Ok(mut cache) = self.cached_shared.lock() {
            *cache = Some(HomeCachedShared {
                token: token.clone(),
                settings_json: obj.clone(),
            });
        }
        if !obj.contains_key("show_catalog_type") {
            decoded.show_catalog_type = local.show_catalog_type;
        }
        if !obj.contains_key("hide_unreleased_content") {
            decoded.hide_unreleased_content = local.hide_unreleased_content;
        }

        let existing_hero: HashMap<String, bool> = local
            .items
            .iter()
            .map(|i| (i.preference_key(), i.hero_source_enabled))
            .collect();

        let next_items = if decoded.items.is_empty() {
            // Empty remote `items` preserves local catalog order!
            local.items.clone()
        } else {
            let mut merged = decoded.items;
            for item in &mut merged {
                item.hero_source_enabled = existing_hero
                    .get(&item.preference_key())
                    .copied()
                    .unwrap_or(true);
            }
            // Keep local-only server catalogs intact alongside remote items.
            let remote_keys: HashSet<String> = merged.iter().map(SyncCatalogItem::preference_key).collect();
            for loc_item in &local.items {
                if is_server_item_id(&loc_item.preference_key())
                    && !remote_keys.contains(&loc_item.preference_key())
                {
                    merged.push(loc_item.clone());
                }
            }
            merged
        };

        let updated = SyncHomeCatalogPayload {
            show_catalog_type: decoded.show_catalog_type,
            hide_unreleased_content: decoded.hide_unreleased_content,
            items: next_items,
        };
        self.save_local(profile_id, &updated).await?;
        self.mark_initial_pull_complete(token);
        Ok(true)
    }

    /// Blocks push until initial pull completes for `(user_id, profile_id)`.
    pub async fn push_current(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        if !self.has_completed_initial_pull(&guard.user_id, profile_id) {
            return Ok(false);
        }
        self.push_with_guard(&guard, None).await
    }

    pub async fn trigger_push(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> Option<tokio::task::JoinHandle<bool>> {
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await?;
        if !self.has_completed_initial_pull(&guard.user_id, profile_id) {
            return None;
        }
        let token = self.debounce_slot.replace();
        let delay = self.debounce_duration;
        let this = self.clone();
        Some(tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => false,
                _ = tokio::time::sleep(delay) => {
                    this.push_with_guard(&guard, Some(&token)).await.unwrap_or(false)
                }
            }
        }))
    }

    async fn push_with_guard(
        &self,
        guard: &SyncScopeGuard,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let _sync_guard = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        if !self.has_completed_initial_pull(&guard.user_id, guard.profile_id) {
            return Ok(false);
        }
        let local = Self::export_for_sync(&self.load_local(guard.profile_id).await?);
        let local_val = serde_json::to_value(&local)?;
        let local_map = local_val.as_object().cloned().unwrap_or_default();

        let token = HomePullToken {
            user_id: guard.user_id.clone(),
            profile_id: guard.profile_id,
        };
        let remote_cached = self
            .cached_shared
            .lock()
            .ok()
            .and_then(|g| g.as_ref().filter(|c| c.token == token).map(|c| c.settings_json.clone()));
        let merged = merge_home_catalog_settings_json(remote_cached.as_ref(), &local_map);
        let merged_val = Value::Object(merged.clone());

        let origin_id = self.client.origin_client_id().await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }
        self.client
            .rpc_sync_push_home_catalog_settings(guard.profile_id, &merged_val, &origin_id)
            .await?;
        if let Ok(mut cache) = self.cached_shared.lock() {
            *cache = Some(HomeCachedShared {
                token,
                settings_json: merged,
            });
        }
        Ok(true)
    }

    fn mark_initial_pull_complete(&self, token: HomePullToken) {
        if let Ok(mut g) = self.completed_initial_pull.lock() {
            *g = Some(token);
        }
    }
}

// ============================================================================
// 9. CalendarSync (100-chunk + 120s overlap + LWW by fetched_at)
// ============================================================================

/// Howard Hinnant's civil-to-days algorithm (UTC days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's days-to-civil algorithm (inverse of `days_from_civil`).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + if m <= 2 { 1 } else { 0 }, m as u32, d as u32)
}

pub fn iso_utc_timestamp(epoch_ms: i64) -> String {
    let day = epoch_ms.div_euclid(MILLIS_PER_DAY);
    let ms_of_day = epoch_ms - day * MILLIS_PER_DAY;
    let hours = ms_of_day / 3_600_000;
    let minutes = (ms_of_day / 60_000) % 60;
    let seconds = (ms_of_day / 1_000) % 60;
    let millis = ms_of_day % 1_000;
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}T{hours:02}:{minutes:02}:{seconds:02}.{millis:03}Z")
}

/// Parses ISO-8601 UTC or offset timestamp (`2026-01-02T03:04:05[.123](Z|+02:00|-05:00)`).
pub fn parse_zoned_iso_to_epoch_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 20 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let mut rest = &s[19..];
    let mut ms: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(|c| c.is_ascii_digit()).count();
        let frac = &after_dot[..digits_len];
        let mut padded = frac.chars().take(3).collect::<String>();
        while padded.len() < 3 {
            padded.push('0');
        }
        ms = padded.parse::<i64>().unwrap_or(0);
        rest = &after_dot[digits_len..];
    }
    let offset_ms: i64 = if rest.eq_ignore_ascii_case("z") {
        0
    } else if let Some(off) = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-')) {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let clean = off.replace(':', "");
        let oh: i64 = clean.get(0..2)?.parse().ok()?;
        let om: i64 = clean.get(2..4).and_then(|v| v.parse().ok()).unwrap_or(0);
        sign * (oh * 3600 + om * 60) * 1_000
    } else {
        return None;
    };
    let utc_ms = days_from_civil(year, month, day) * MILLIS_PER_DAY
        + (hour * 3600 + min * 60 + sec) * 1_000
        + ms;
    Some(utc_ms - offset_ms)
}

pub fn calendar_pull_since(cursor_epoch_ms: Option<i64>) -> Option<String> {
    cursor_epoch_ms.map(|c| iso_utc_timestamp(c - CALENDAR_PULL_OVERLAP_MS))
}

pub struct CalendarSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    sync_mutex: Mutex<()>,
}

impl CalendarSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            sync_mutex: Mutex::new(()),
        })
    }

    pub async fn pull(&self, profile_id: i32) -> Result<Vec<CalendarRemoteSeries>, SupabaseError> {
        self.pull_guarded(profile_id, None).await
    }

    pub async fn pull_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<CalendarRemoteSeries>, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(Vec::new());
        };
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(Vec::new());
        }

        let storage = self.storage.clone();
        let cursor = run_blocking("load_cal_cursor", move || {
            load_sync_cursor_sync(&storage, profile_id, CURSOR_ENTITY_CALENDAR)
        })
        .await?;
        let since = cursor
            .initialized
            .then_some(cursor.cursor_event_id)
            .and_then(|c| calendar_pull_since(Some(c)));
        let rows = self
            .client
            .rpc_sync_pull_calendar_series(profile_id, since.as_deref())
            .await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(Vec::new());
        }

        let storage = self.storage.clone();
        let rows_clone = rows.clone();
        run_blocking("apply_cal_rows", move || {
            storage.ensure_profile_exists(profile_id as i64)?;
            let mut newest_cursor = if cursor.initialized {
                Some(cursor.cursor_event_id)
            } else {
                None
            };
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                for row in &rows_clone {
                    if let Some(ts) = parse_zoned_iso_to_epoch_ms(&row.updated_at) {
                        newest_cursor = Some(newest_cursor.map_or(ts, |prev| prev.max(ts)));
                    }
                    let existing_fetched: Option<i64> = query_first_opt!(
                        tx,
                        "SELECT fetched_at FROM calendar_series WHERE profile_index = ?1 AND content_id = ?2",
                        (profile_id as i64, row.content_id.as_str()),
                        |r| r.get(0)
                    );
                    // LWW by `fetched_at`.
                    if existing_fetched.is_none_or(|local_ts| row.fetched_at > local_ts) {
                        let series = CalendarSeries {
                            content_id: row.content_id.clone(),
                            content_type: row.content_type.clone(),
                            name: row.name.clone(),
                            poster: row.poster.clone(),
                            background: row.background.clone(),
                            logo: row.logo.clone(),
                            episodes: row.episodes.clone(),
                            fetched_at: row.fetched_at,
                            next_refresh_at: row.next_refresh_at,
                        };
                        let payload_json = serde_json::to_string(&series)?;
                        tx.execute(
                            "INSERT INTO calendar_series (profile_index, content_id, payload_json, fetched_at, retry_after)
                             VALUES (?1, ?2, ?3, ?4, ?5)
                             ON CONFLICT(profile_index, content_id) DO UPDATE SET
                                payload_json = excluded.payload_json,
                                fetched_at = excluded.fetched_at,
                                retry_after = excluded.retry_after",
                            (
                                profile_id as i64,
                                row.content_id.as_str(),
                                payload_json.as_str(),
                                row.fetched_at,
                                row.next_refresh_at,
                            ),
                        )?;
                    }
                }
                tx.commit()?;
                Ok(())
            })?;
            if let Some(nc) = newest_cursor {
                save_sync_cursor_sync(
                    &storage,
                    profile_id,
                    CURSOR_ENTITY_CALENDAR,
                    nc,
                    true,
                    None,
                    Some(now_unix_ms()),
                )?;
            }
            Ok(())
        })
        .await?;
        Ok(rows)
    }

    /// Pushes calendar series chunked by `CALENDAR_PUSH_BATCH_SIZE` (`100`).
    pub async fn push_series(
        &self,
        profile_id: i32,
        series: &[CalendarSeries],
    ) -> Result<usize, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(0);
        };
        if series.is_empty() {
            return Ok(0);
        }
        for chunk in series.chunks(CALENDAR_PUSH_BATCH_SIZE) {
            if !guard
                .is_current(&self.client, &self.auth_repo, &self.profile_repo, None)
                .await
            {
                return Ok(0);
            }
            self.client
                .rpc_sync_push_calendar_series(profile_id, chunk)
                .await?;
        }
        Ok(series.len())
    }
}

// ============================================================================
// Shared SQLite `sync_cursors` helpers
// ============================================================================

#[derive(Debug, Clone, Copy, Default)]
struct SyncCursorState {
    cursor_event_id: i64,
    initialized: bool,
}

fn load_sync_cursor_sync(
    storage: &AppStorage,
    profile_id: i32,
    entity: &str,
) -> Result<SyncCursorState, AppError> {
    storage.with_conn(|conn| {
        let row: Option<(i64, i64)> = query_first_opt!(
            conn,
            "SELECT cursor_event_id, initialized FROM sync_cursors WHERE profile_index = ?1 AND entity = ?2",
            (profile_id as i64, entity),
            |r| Ok((r.get(0)?, r.get(1)?))
        );
        Ok(match row {
            Some((cursor_event_id, initialized)) => SyncCursorState {
                cursor_event_id,
                initialized: initialized != 0,
            },
            None => SyncCursorState::default(),
        })
    })
}

fn save_sync_cursor_sync(
    storage: &AppStorage,
    profile_id: i32,
    entity: &str,
    cursor_event_id: i64,
    initialized: bool,
    last_push_ms: Option<i64>,
    last_pull_ms: Option<i64>,
) -> Result<(), AppError> {
    storage.with_conn(|conn| {
        let existing: Option<(i64, i64)> = query_first_opt!(
            conn,
            "SELECT last_push_ms, last_pull_ms FROM sync_cursors WHERE profile_index = ?1 AND entity = ?2",
            (profile_id as i64, entity),
            |r| Ok((r.get(0)?, r.get(1)?))
        );
        let (prev_push, prev_pull) = existing.unwrap_or((0, 0));
        conn.execute(
            "INSERT INTO sync_cursors (profile_index, entity, cursor_event_id, initialized, last_push_ms, last_pull_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(profile_index, entity) DO UPDATE SET
                cursor_event_id = excluded.cursor_event_id,
                initialized = excluded.initialized,
                last_push_ms = excluded.last_push_ms,
                last_pull_ms = excluded.last_pull_ms",
            (
                profile_id as i64,
                entity,
                cursor_event_id,
                i64::from(initialized),
                last_push_ms.unwrap_or(prev_push),
                last_pull_ms.unwrap_or(prev_pull),
            ),
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    struct MemKey(StdMutex<Option<[u8; 32]>>);
    impl nuvio_core::MasterKeyProvider for MemKey {
        fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
            Ok(*self.0.lock().unwrap())
        }
        fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
            *self.0.lock().unwrap() = Some(*key);
            Ok(())
        }
        fn delete_key(&self) -> Result<(), AppError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn save_media_servers_commits_before_clearing_removed_and_empty_vault_keys() {
        let tmp = std::env::temp_dir().join(format!("nuvio_srv_vault_cleanup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = nuvio_core::AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(MemKey(StdMutex::new(Some([3u8; 32])))))
                .unwrap(),
        );
        let vault = storage.vault();
        storage.ensure_profile_exists(1).unwrap();

        // Seed two servers: s1 (to be removed, with custom cred_ref + refresh token) and s2 (kept with empty token).
        vault.set_secret("custom:old:s1", "tok1").unwrap();
        vault.set_secret(&server_token_vault_key(1, "s1"), "tok1b").unwrap();
        vault.set_secret(&server_refresh_token_vault_key(1, "s1"), "ref1").unwrap();
        vault.set_secret(&server_token_vault_key(1, "s2"), "tok2").unwrap();
        vault.set_secret(&server_refresh_token_vault_key(1, "s2"), "ref2").unwrap();
        storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO media_servers (
                        profile_index, connection_id, provider_id, name, address, user_name,
                        enabled, use_catalog_metadata, import_watch_state, libraries_json, credential_ref
                    ) VALUES (1, 's1', 'jellyfin', 'S1', 'http://example.com', 'u', 1, 1, 0, '[]', 'custom:old:s1')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        let kept = SyncedServer {
            id: "s2".to_owned(),
            provider_id: "jellyfin".to_owned(),
            name: "S2".to_owned(),
            address: "https://media.example.com".to_owned(),
            remote_server_id: "rs2".to_owned(),
            remote_user_id: "ru2".to_owned(),
            user_name: "u2".to_owned(),
            token: String::new(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: true,
            import_watch_state: Some(false),
        };
        let added = SyncedServer {
            id: "s3".to_owned(),
            provider_id: "plex".to_owned(),
            name: "S3".to_owned(),
            address: "https://plex.example.com".to_owned(),
            remote_server_id: "rs3".to_owned(),
            remote_user_id: "ru3".to_owned(),
            user_name: "u3".to_owned(),
            token: "tok3".to_owned(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: true,
            import_watch_state: Some(false),
        };

        save_media_servers_sync(&storage, 1, &[kept, added], false, None).unwrap();
        assert!(vault.get_secret("custom:old:s1").unwrap().is_none());
        assert!(vault.get_secret(&server_token_vault_key(1, "s1")).unwrap().is_none());
        assert!(vault.get_secret(&server_refresh_token_vault_key(1, "s1")).unwrap().is_none());
        assert!(vault.get_secret(&server_token_vault_key(1, "s2")).unwrap().is_none());
        assert!(vault.get_secret(&server_refresh_token_vault_key(1, "s2")).unwrap().is_none());
        assert_eq!(
            vault.get_secret(&server_token_vault_key(1, "s3")).unwrap().as_deref(),
            Some("tok3")
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
