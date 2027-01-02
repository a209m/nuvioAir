//! SQLite-backed profile-scoped Library store, custom list metadata CRUD,
//! and strict `srv1:*` media-server cloud-sync isolation.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};

use crate::library::auto_status::{
    LibraryStatusChange, TrackingListStatus, WatchProgressInput, WatchedItemInput,
};
use crate::library::facets::LibraryDisplaySettings;
use crate::models::{MetaDetails, MetaPreview, PosterShape};

pub const SERVER_ID_PREFIX: &str = "srv1:";
pub const LIBRARY_DISPLAY_SETTINGS_NAMESPACE: &str = "library_display_settings";
pub const LIBRARY_CUSTOM_LISTS_NAMESPACE: &str = "library_custom_lists";
pub const LIBRARY_PENDING_DELETES_NAMESPACE: &str = "library_pending_deletes";
pub const WATCHED_PENDING_DELETES_NAMESPACE: &str = "watched_pending_deletes";

pub fn is_server_id(id: &str) -> bool {
    id.starts_with(SERVER_ID_PREFIX)
}

pub fn library_item_key(content_id: &str, content_type: &str) -> String {
    format!(
        "{}:{}",
        content_type.trim().to_ascii_lowercase(),
        content_id.trim()
    )
}

pub fn library_section_item_key(section_type: &str, item: &LibraryItem) -> String {
    format!("{section_type}|{}|{}", item.content_type, item.id)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySyncKey {
    pub content_id: String,
    pub content_type: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LibraryListPrivacy {
    Private,
    Public,
    Link,
    Friends,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomListMetadata {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub privacy: LibraryListPrivacy,
    pub item_count: usize,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryItem {
    pub id: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub name: String,
    pub poster: Option<String>,
    pub banner: Option<String>,
    pub logo: Option<String>,
    pub description: Option<String>,
    pub release_info: Option<String>,
    pub imdb_rating: Option<String>,
    pub genres: Vec<String>,
    pub poster_shape: PosterShape,
    pub addon_base_url: Option<String>,
    pub list_keys: HashSet<String>,
    pub trakt_rank: Option<i32>,
    pub list_ranks: HashMap<String, i32>,
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<i64>,
    pub trakt_id: Option<i64>,
    pub media_category: Option<String>,
    pub raw_poster_url: Option<String>,
    pub landscape_poster: Option<String>,
    pub tracking_provider_id: Option<String>,
    pub tracking_provider_item_id: Option<String>,
    pub tracking_source_url: Option<String>,
    pub saved_at_epoch_ms: i64,
    pub status: Option<TrackingListStatus>,
    pub status_updated_at: i64,
}

impl Default for LibraryItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            content_type: String::new(),
            name: String::new(),
            poster: None,
            banner: None,
            logo: None,
            description: None,
            release_info: None,
            imdb_rating: None,
            genres: Vec::new(),
            poster_shape: PosterShape::Poster,
            addon_base_url: None,
            list_keys: HashSet::new(),
            trakt_rank: None,
            list_ranks: HashMap::new(),
            imdb_id: None,
            tmdb_id: None,
            trakt_id: None,
            media_category: None,
            raw_poster_url: None,
            landscape_poster: None,
            tracking_provider_id: None,
            tracking_provider_item_id: None,
            tracking_source_url: None,
            saved_at_epoch_ms: 0,
            status: None,
            status_updated_at: 0,
        }
    }
}

impl LibraryItem {
    pub fn effective_status(&self) -> TrackingListStatus {
        self.status.unwrap_or(TrackingListStatus::PlanToWatch)
    }

    pub fn is_server_item(&self) -> bool {
        is_server_id(&self.id)
    }

    pub fn to_sync_key(&self) -> LibrarySyncKey {
        LibrarySyncKey {
            content_id: self.id.clone(),
            content_type: self.content_type.clone(),
        }
    }

    pub fn from_meta_details(meta: &MetaDetails, saved_at_epoch_ms: i64) -> Self {
        Self {
            id: meta.id.clone(),
            content_type: meta.content_type.clone(),
            name: meta.name.clone(),
            poster: meta.poster.clone(),
            banner: meta.background.clone(),
            logo: meta.logo.clone(),
            description: meta.description.clone(),
            release_info: meta.release_info.clone(),
            imdb_rating: meta.imdb_rating.clone(),
            genres: meta.genres.clone(),
            poster_shape: PosterShape::Poster,
            imdb_id: meta.id.starts_with("tt").then(|| meta.id.clone()),
            saved_at_epoch_ms,
            ..Self::default()
        }
    }

    pub fn from_meta_preview(meta: &MetaPreview, saved_at_epoch_ms: i64) -> Self {
        Self {
            id: meta.id.clone(),
            content_type: meta.content_type.clone(),
            name: meta.name.clone(),
            poster: meta.poster.clone(),
            banner: meta.banner.clone(),
            logo: meta.logo.clone(),
            description: meta.description.clone(),
            release_info: meta.release_info.clone(),
            imdb_rating: meta.imdb_rating.clone(),
            poster_shape: meta.poster_shape,
            imdb_id: meta.id.starts_with("tt").then(|| meta.id.clone()),
            saved_at_epoch_ms,
            ..Self::default()
        }
    }

    pub fn to_meta_preview(&self) -> MetaPreview {
        MetaPreview {
            id: self.id.clone(),
            content_type: self.content_type.clone(),
            name: self.name.clone(),
            poster: self.poster.clone(),
            banner: self.banner.clone(),
            logo: self.logo.clone(),
            poster_shape: self.poster_shape,
            description: self.description.clone(),
            release_info: self.release_info.clone(),
            raw_release_date: None,
            popularity: None,
            vote_count: None,
            imdb_rating: self.imdb_rating.clone(),
        }
    }
}

/// Profile-scoped SQLite store for `library_items`, custom lists, display settings,
/// and read access to `watch_progress` / `watched_items`.
#[derive(Clone)]
pub struct LibraryStore {
    storage: Arc<AppStorage>,
}

impl LibraryStore {
    pub fn new(storage: Arc<AppStorage>) -> Self {
        Self { storage }
    }

    pub fn load_items(&self, profile_index: i64) -> Result<Vec<LibraryItem>, AppError> {
        self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type, name, poster, poster_shape, background, logo,
                        description, release_info, imdb_rating, genres_json, addon_base_url,
                        added_at, status, status_updated_at
                 FROM library_items
                 WHERE profile_index = ?1
                 ORDER BY added_at DESC, LOWER(name) ASC, content_id ASC",
            )?;
            let rows = stmt.query_map([profile_index], |row| map_library_item_row!(row))?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(items)
        })
    }

    pub fn find_item(
        &self,
        profile_index: i64,
        content_id: &str,
        content_type: &str,
    ) -> Result<Option<LibraryItem>, AppError> {
        let id = content_id.trim();
        let norm_type = normalize_content_type(content_type);
        self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type, name, poster, poster_shape, background, logo,
                        description, release_info, imdb_rating, genres_json, addon_base_url,
                        added_at, status, status_updated_at
                 FROM library_items
                 WHERE profile_index = ?1 AND content_id = ?2 AND LOWER(TRIM(content_type)) = ?3
                 LIMIT 1",
            )?;
            let mut rows = stmt.query_map((profile_index, id, &norm_type), |row| {
                map_library_item_row!(row)
            })?;
            match rows.next() {
                Some(row) => Ok(Some(row?)),
                None => Ok(None),
            }
        })
    }

    /// Inserts or updates a library item. `srv1:*` media-server items are always saved with `dirty = 0`.
    pub fn upsert_item(&self, profile_index: i64, item: &LibraryItem) -> Result<LibraryItem, AppError> {
        validate_item_identity(item)?;
        self.storage.ensure_profile_exists(profile_index)?;
        let content_id = item.id.trim().to_owned();
        let content_type = normalize_content_type(&item.content_type);

        let mut stored = item.clone();
        stored.id = content_id.clone();
        stored.content_type = content_type.clone();
        let genres_json = serde_json::to_string(&stored.genres)?;
        let imdb_rating_num = stored
            .imdb_rating
            .as_deref()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite());
        let poster_shape_str = poster_shape_to_db(stored.poster_shape);
        // Strict `srv1:*` isolation: server items are NEVER marked dirty for cloud/tracker sync.
        // Inlined integer literal keeps the bind tuple at arity 16 (`rusqlite::Params` max tuple size).
        let upsert_sql = if is_server_id(&stored.id) {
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
        } else {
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
        };

        let is_srv = is_server_id(&stored.id);
        self.storage.with_conn(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res: Result<(), AppError> = (|| {
                let existing: Option<(Option<String>, Option<i64>)> = {
                    let mut stmt = conn.prepare(
                        "SELECT status, status_updated_at FROM library_items
                         WHERE profile_index = ?1 AND content_id = ?2 AND content_type = ?3",
                    )?;
                    let mut rows = stmt.query_map(
                        (profile_index, &stored.id, &stored.content_type),
                        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?)),
                    )?;
                    let first = match rows.next() {
                        Some(row) => Some(row?),
                        None => None,
                    };
                    drop(rows);
                    drop(stmt);
                    first
                };
                match (stored.status, existing) {
                    (None, Some((prev_status_raw, prev_updated_at))) => {
                        let parsed = prev_status_raw
                            .as_deref()
                            .and_then(TrackingListStatus::from_wire_value);
                        stored.status = Some(parsed.unwrap_or(TrackingListStatus::PlanToWatch));
                        stored.status_updated_at = prev_updated_at.unwrap_or(stored.saved_at_epoch_ms);
                    }
                    (None, None) => {
                        stored.status = Some(TrackingListStatus::PlanToWatch);
                        if stored.status_updated_at == 0 {
                            stored.status_updated_at = stored.saved_at_epoch_ms;
                        }
                    }
                    (Some(_), _) if stored.status_updated_at == 0 => {
                        stored.status_updated_at = stored.saved_at_epoch_ms;
                    }
                    _ => {}
                }
                let status_wire = stored.status.map(|s| s.wire_value().to_owned());
                conn.execute(
                    upsert_sql,
                    (
                        profile_index,
                        &stored.id,
                        &stored.content_type,
                        &stored.name,
                        &stored.poster,
                        poster_shape_str,
                        &stored.banner,
                        &stored.logo,
                        &stored.description,
                        &stored.release_info,
                        imdb_rating_num,
                        &genres_json,
                        &stored.addon_base_url,
                        stored.saved_at_epoch_ms,
                        &status_wire,
                        stored.status_updated_at,
                    ),
                )?;
                if !is_srv {
                    mutate_pending_deletes_sql!(conn, profile_index, |keys: &mut Vec<LibrarySyncKey>| {
                        let target = library_item_key(&stored.id, &stored.content_type);
                        let before = keys.len();
                        keys.retain(|k| library_item_key(&k.content_id, &k.content_type) != target);
                        keys.len() != before
                    });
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
        })?;
        Ok(stored)
    }

    /// Toggles membership. Returns `true` if now saved, `false` if removed.
    pub fn toggle_item(&self, profile_index: i64, item: &LibraryItem) -> Result<bool, AppError> {
        if self.remove_item(profile_index, &item.id, &item.content_type)? {
            Ok(false)
        } else {
            self.upsert_item(profile_index, item)?;
            Ok(true)
        }
    }

    pub fn remove_item(
        &self,
        profile_index: i64,
        content_id: &str,
        content_type: &str,
    ) -> Result<bool, AppError> {
        let id = content_id.trim();
        let norm_type = normalize_content_type(content_type);
        let is_srv = is_server_id(id);
        let affected = self.storage.with_conn(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res: Result<usize, AppError> = (|| {
                let count = conn.execute(
                    "DELETE FROM library_items WHERE profile_index = ?1 AND content_id = ?2 AND content_type = ?3",
                    (profile_index, id, &norm_type),
                )?;
                if count > 0 && !is_srv {
                    let target = library_item_key(id, &norm_type);
                    mutate_pending_deletes_sql!(conn, profile_index, |keys: &mut Vec<LibrarySyncKey>| {
                        if keys
                            .iter()
                            .any(|k| library_item_key(&k.content_id, &k.content_type) == target)
                        {
                            false
                        } else {
                            keys.push(LibrarySyncKey {
                                content_id: id.to_owned(),
                                content_type: norm_type.clone(),
                            });
                            true
                        }
                    });
                }
                Ok(count)
            })();
            match res {
                Ok(v) => {
                    conn.execute_batch("COMMIT")?;
                    Ok(v)
                }
                Err(err) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    Err(err)
                }
            }
        })?;
        Ok(affected > 0)
    }

    pub fn remove_by_id(&self, profile_index: i64, content_id: &str) -> Result<usize, AppError> {
        let id = content_id.trim();
        let is_srv = is_server_id(id);
        let removed_types: Vec<String> = self.storage.with_conn(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res: Result<Vec<String>, AppError> = (|| {
                let mut stmt = conn.prepare(
                    "SELECT content_type FROM library_items WHERE profile_index = ?1 AND content_id = ?2",
                )?;
                let rows = stmt.query_map((profile_index, id), |r| r.get::<_, String>(0))?;
                let mut types = Vec::new();
                for row in rows {
                    types.push(row?);
                }
                drop(stmt);
                conn.execute(
                    "DELETE FROM library_items WHERE profile_index = ?1 AND content_id = ?2",
                    (profile_index, id),
                )?;
                if !is_srv && !types.is_empty() {
                    mutate_pending_deletes_sql!(conn, profile_index, |keys: &mut Vec<LibrarySyncKey>| {
                        let mut changed = false;
                        for t in &types {
                            let norm_t = normalize_content_type(t);
                            let target = library_item_key(id, &norm_t);
                            if !keys
                                .iter()
                                .any(|k| library_item_key(&k.content_id, &k.content_type) == target)
                            {
                                keys.push(LibrarySyncKey {
                                    content_id: id.to_owned(),
                                    content_type: norm_t,
                                });
                                changed = true;
                            }
                        }
                        changed
                    });
                }
                Ok(types)
            })();
            match res {
                Ok(v) => {
                    conn.execute_batch("COMMIT")?;
                    Ok(v)
                }
                Err(err) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    Err(err)
                }
            }
        })?;
        Ok(removed_types.len())
    }

    /// Applies auto-status transitions in SQLite. Only advances when `status != existing.status`
    /// and `status_updated_at > existing.status_updated_at`. Never marks `srv1:*` rows dirty.
    pub fn apply_status_changes(
        &self,
        profile_index: i64,
        changes: &[LibraryStatusChange],
    ) -> Result<usize, AppError> {
        if changes.is_empty() {
            return Ok(0);
        }
        let applied = self.storage.with_conn(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res: Result<usize, AppError> = (|| {
                let mut total = 0usize;
                for change in changes {
                    let id = change.content_id.trim();
                    let norm_type = normalize_content_type(&change.content_type);
                    let dirty: i64 = if is_server_id(id) { 0 } else { 1 };
                    let changed = conn.execute(
                        "UPDATE library_items
                         SET status = ?1, status_updated_at = ?2, dirty = ?3
                         WHERE profile_index = ?4 AND content_id = ?5 AND content_type = ?6
                           AND COALESCE(status, '') != ?1
                           AND COALESCE(status_updated_at, 0) < ?2",
                        (
                            change.status.wire_value(),
                            change.status_updated_at,
                            dirty,
                            profile_index,
                            id,
                            &norm_type,
                        ),
                    )?;
                    total += changed;
                }
                Ok(total)
            })();
            match res {
                Ok(total) => {
                    conn.execute_batch("COMMIT")?;
                    Ok(total)
                }
                Err(err) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    Err(err)
                }
            }
        })?;
        Ok(applied)
    }

    /// Returns dirty library rows eligible for Supabase/tracker cloud sync.
    /// Strictly excludes `srv1:*` media-server items even if a DB row were manually flagged dirty.
    pub fn list_dirty_items(&self, profile_index: i64) -> Result<Vec<LibraryItem>, AppError> {
        let dirty_keys: HashSet<(String, String)> = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type FROM library_items
                 WHERE profile_index = ?1 AND dirty = 1 AND content_id NOT LIKE 'srv1:%'",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            let mut set = HashSet::new();
            for row in rows {
                set.insert(row?);
            }
            Ok(set)
        })?;
        if dirty_keys.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .load_items(profile_index)?
            .into_iter()
            .filter(|item| {
                !is_server_id(&item.id)
                    && dirty_keys.contains(&(item.id.clone(), item.content_type.clone()))
            })
            .collect())
    }

    pub fn list_pending_deletes(&self, profile_index: i64) -> Result<Vec<LibrarySyncKey>, AppError> {
        let raw = self
            .storage
            .get_profile_setting(profile_index, LIBRARY_PENDING_DELETES_NAMESPACE)?;
        let keys: Vec<LibrarySyncKey> = raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        Ok(keys
            .into_iter()
            .filter(|k| !is_server_id(&k.content_id))
            .collect())
    }

    pub fn mark_clean(
        &self,
        profile_index: i64,
        synced_upserts: &[LibrarySyncKey],
        synced_deletes: &[LibrarySyncKey],
    ) -> Result<(), AppError> {
        if !synced_deletes.is_empty() {
            self.storage.ensure_profile_exists(profile_index)?;
        }
        self.storage.with_conn(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res: Result<(), AppError> = (|| {
                for key in synced_upserts {
                    conn.execute(
                        "UPDATE library_items SET dirty = 0
                         WHERE profile_index = ?1 AND content_id = ?2 AND content_type = ?3",
                        (
                            profile_index,
                            key.content_id.trim(),
                            normalize_content_type(&key.content_type),
                        ),
                    )?;
                }
                if !synced_deletes.is_empty() {
                    let remove_set: HashSet<String> = synced_deletes
                        .iter()
                        .map(|k| library_item_key(&k.content_id, &k.content_type))
                        .collect();
                    mutate_pending_deletes_sql!(conn, profile_index, |keys: &mut Vec<LibrarySyncKey>| {
                        let before = keys.len();
                        keys.retain(|k| {
                            !remove_set.contains(&library_item_key(&k.content_id, &k.content_type))
                        });
                        keys.len() != before
                    });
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

    pub fn load_display_settings(&self, profile_index: i64) -> Result<LibraryDisplaySettings, AppError> {
        let raw = self
            .storage
            .get_profile_setting(profile_index, LIBRARY_DISPLAY_SETTINGS_NAMESPACE)?;
        Ok(raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default())
    }

    pub fn save_display_settings(
        &self,
        profile_index: i64,
        settings: &LibraryDisplaySettings,
    ) -> Result<(), AppError> {
        self.storage.ensure_profile_exists(profile_index)?;
        let json = serde_json::to_string(settings)?;
        self.storage
            .set_profile_setting(profile_index, LIBRARY_DISPLAY_SETTINGS_NAMESPACE, &json)
    }

    pub fn load_progress_inputs(&self, profile_index: i64) -> Result<Vec<WatchProgressInput>, AppError> {
        self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type, season, episode, position_ms, duration_ms, last_watched
                 FROM watch_progress
                 WHERE profile_index = ?1",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok(WatchProgressInput {
                    content_id: r.get(0)?,
                    content_type: r.get(1)?,
                    season: r.get(2)?,
                    episode: r.get(3)?,
                    position_ms: r.get(4)?,
                    duration_ms: r.get(5)?,
                    last_updated_epoch_ms: r.get(6)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn load_watched_inputs(&self, profile_index: i64) -> Result<Vec<WatchedItemInput>, AppError> {
        self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT content_id, content_type, season, episode, watched_at
                 FROM watched_items
                 WHERE profile_index = ?1",
            )?;
            let rows = stmt.query_map([profile_index], |r| {
                Ok(WatchedItemInput {
                    content_id: r.get(0)?,
                    content_type: r.get(1)?,
                    season: r.get(2)?,
                    episode: r.get(3)?,
                    marked_at_epoch_ms: r.get(4)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn list_custom_lists(&self, profile_index: i64) -> Result<Vec<CustomListMetadata>, AppError> {
        let raw = self
            .storage
            .get_profile_setting(profile_index, LIBRARY_CUSTOM_LISTS_NAMESPACE)?;
        Ok(raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default())
    }

    pub fn create_custom_list(
        &self,
        profile_index: i64,
        id: String,
        name: String,
        description: Option<String>,
        privacy: LibraryListPrivacy,
        now_ms: i64,
    ) -> Result<CustomListMetadata, AppError> {
        let trimmed_id = id.trim();
        let trimmed_name = name.trim();
        if trimmed_id.is_empty() {
            return Err(AppError::InvalidArgument("custom list id cannot be blank".to_owned()));
        }
        if trimmed_name.is_empty() {
            return Err(AppError::InvalidArgument("custom list name cannot be blank".to_owned()));
        }
        let mut lists = self.list_custom_lists(profile_index)?;
        if lists.iter().any(|l| l.id == trimmed_id) {
            return Err(AppError::InvalidArgument(format!(
                "custom list id already exists: {trimmed_id}"
            )));
        }
        let entry = CustomListMetadata {
            id: trimmed_id.to_owned(),
            name: trimmed_name.to_owned(),
            description: description.and_then(|d| {
                let t = d.trim();
                (!t.is_empty()).then(|| t.to_owned())
            }),
            privacy,
            item_count: 0,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        lists.push(entry.clone());
        self.save_custom_lists(profile_index, &lists)?;
        Ok(entry)
    }

    pub fn update_custom_list(
        &self,
        profile_index: i64,
        id: &str,
        name: String,
        description: Option<String>,
        privacy: LibraryListPrivacy,
        now_ms: i64,
    ) -> Result<CustomListMetadata, AppError> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(AppError::InvalidArgument("custom list name cannot be blank".to_owned()));
        }
        let mut lists = self.list_custom_lists(profile_index)?;
        let Some(entry) = lists.iter_mut().find(|l| l.id == id.trim()) else {
            return Err(AppError::InvalidArgument(format!("custom list not found: {id}")));
        };
        entry.name = trimmed_name.to_owned();
        entry.description = description.and_then(|d| {
            let t = d.trim();
            (!t.is_empty()).then(|| t.to_owned())
        });
        entry.privacy = privacy;
        entry.updated_at_ms = now_ms;
        let updated = entry.clone();
        self.save_custom_lists(profile_index, &lists)?;
        Ok(updated)
    }

    pub fn delete_custom_list(&self, profile_index: i64, id: &str) -> Result<bool, AppError> {
        let mut lists = self.list_custom_lists(profile_index)?;
        let before = lists.len();
        lists.retain(|l| l.id != id.trim());
        if lists.len() == before {
            return Ok(false);
        }
        self.save_custom_lists(profile_index, &lists)?;
        Ok(true)
    }

    fn save_custom_lists(
        &self,
        profile_index: i64,
        lists: &[CustomListMetadata],
    ) -> Result<(), AppError> {
        self.storage.ensure_profile_exists(profile_index)?;
        let json = serde_json::to_string(lists)?;
        self.storage
            .set_profile_setting(profile_index, LIBRARY_CUSTOM_LISTS_NAMESPACE, &json)
    }
}

macro_rules! mutate_pending_deletes_sql {
    ($conn:expr, $profile_index:expr, $mutate:expr) => {{
        let raw: Option<String> = {
            let mut stmt = $conn.prepare(
                "SELECT payload_json FROM profile_settings WHERE profile_index = ?1 AND namespace = ?2",
            )?;
            let mut rows =
                stmt.query_map(($profile_index, LIBRARY_PENDING_DELETES_NAMESPACE), |r| {
                    r.get::<_, String>(0)
                })?;
            match rows.next() {
                Some(row) => Some(row?),
                None => None,
            }
        };
        let mut keys: Vec<LibrarySyncKey> = raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        keys.retain(|k| !is_server_id(&k.content_id));
        let changed: bool = ($mutate)(&mut keys);
        if changed {
            let clean: Vec<&LibrarySyncKey> = keys
                .iter()
                .filter(|k| !is_server_id(&k.content_id))
                .collect();
            let json = serde_json::to_string(&clean)?;
            let now = crate::tmdb::cache::now_unix_ms();
            $conn.execute(
                "INSERT INTO profile_settings (profile_index, namespace, payload_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(profile_index, namespace)
                 DO UPDATE SET payload_json = excluded.payload_json, updated_at = excluded.updated_at",
                ($profile_index, LIBRARY_PENDING_DELETES_NAMESPACE, &json, now),
            )?;
        }
    }};
}
use mutate_pending_deletes_sql;

fn validate_item_identity(item: &LibraryItem) -> Result<(), AppError> {
    if item.id.trim().is_empty() {
        return Err(AppError::InvalidArgument("library item id cannot be blank".to_owned()));
    }
    if item.content_type.trim().is_empty() {
        return Err(AppError::InvalidArgument(
            "library item content_type cannot be blank".to_owned(),
        ));
    }
    Ok(())
}

fn normalize_content_type(content_type: &str) -> String {
    content_type.trim().to_ascii_lowercase()
}

fn poster_shape_to_db(shape: PosterShape) -> &'static str {
    match shape {
        PosterShape::Poster => "POSTER",
        PosterShape::Landscape => "LANDSCAPE",
        PosterShape::Square => "SQUARE",
    }
}

fn parse_poster_shape(raw: &str) -> PosterShape {
    match raw.trim().to_ascii_uppercase().as_str() {
        "LANDSCAPE" | "WIDE" => PosterShape::Landscape,
        "SQUARE" => PosterShape::Square,
        _ => PosterShape::Poster,
    }
}

macro_rules! map_library_item_row {
    ($row:expr) => {{
        let row = $row;
        let id: String = row.get(0)?;
        let content_type: String = row.get(1)?;
        let name: String = row.get(2)?;
        let poster: Option<String> = row.get(3)?;
        let poster_shape_raw: String = row.get(4)?;
        let banner: Option<String> = row.get(5)?;
        let logo: Option<String> = row.get(6)?;
        let description: Option<String> = row.get(7)?;
        let release_info: Option<String> = row.get(8)?;
        let imdb_rating_num: Option<f64> = row.get(9)?;
        let genres_json: String = row.get(10)?;
        let addon_base_url: Option<String> = row.get(11)?;
        let saved_at_epoch_ms: i64 = row.get(12)?;
        let status_raw: Option<String> = row.get(13)?;
        let status_updated_at: Option<i64> = row.get(14)?;

        let genres: Vec<String> = serde_json::from_str(&genres_json).unwrap_or_default();
        let status = status_raw.as_deref().and_then(TrackingListStatus::from_wire_value);
        let imdb_id = id.starts_with("tt").then(|| id.clone());
        let imdb_rating = imdb_rating_num.map(format_rating);

        Ok(LibraryItem {
            id,
            content_type,
            name,
            poster,
            banner,
            logo,
            description,
            release_info,
            imdb_rating,
            genres,
            poster_shape: parse_poster_shape(&poster_shape_raw),
            addon_base_url,
            imdb_id,
            saved_at_epoch_ms,
            status,
            status_updated_at: status_updated_at.unwrap_or(0),
            ..LibraryItem::default()
        })
    }};
}
use map_library_item_row;

fn format_rating(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if (rounded.fract()).abs() < f64::EPSILON {
        format!("{rounded:.1}")
    } else {
        rounded.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MemKey(Mutex<Option<[u8; 32]>>);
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
    fn upsert_normalizes_legacy_null_status_and_apply_status_changes_is_atomic() {
        let tmp = std::env::temp_dir().join(format!("nuvio_lib_store_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = nuvio_core::AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(MemKey(Mutex::new(Some([7u8; 32])))))
                .unwrap(),
        );
        let store = LibraryStore::new(storage.clone());
        storage.ensure_profile_exists(1).unwrap();
        storage
            .with_conn(|c| {
                c.execute(
                    "INSERT INTO library_items (profile_index, content_id, content_type, name, poster_shape, genres_json, added_at, status, status_updated_at, dirty)
                     VALUES (1, 'tt1', 'movie', 'Legacy', 'POSTER', '[]', 100, NULL, NULL, 0)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        let item = LibraryItem {
            id: "tt1".to_owned(),
            content_type: "MOVIE".to_owned(),
            name: "Legacy Updated".to_owned(),
            saved_at_epoch_ms: 200,
            status: None,
            ..LibraryItem::default()
        };
        let saved = store.upsert_item(1, &item).unwrap();
        assert_eq!(saved.status, Some(TrackingListStatus::PlanToWatch));
        assert_eq!(saved.status_updated_at, 200);
        assert!(store.find_item(1, "tt1", "Movie").unwrap().is_some());

        // Atomic rollback check on apply_status_changes via SQLite trigger.
        let item2 = LibraryItem {
            id: "tt2".to_owned(),
            content_type: "movie".to_owned(),
            name: "Second".to_owned(),
            saved_at_epoch_ms: 200,
            status: Some(TrackingListStatus::PlanToWatch),
            status_updated_at: 200,
            ..LibraryItem::default()
        };
        store.upsert_item(1, &item2).unwrap();
        storage
            .with_conn(|c| {
                c.execute_batch(
                    "CREATE TRIGGER fail_tt2 BEFORE UPDATE ON library_items
                     WHEN NEW.content_id = 'tt2'
                     BEGIN SELECT RAISE(ABORT, 'boom'); END;",
                )?;
                Ok(())
            })
            .unwrap();
        let changes = vec![
            LibraryStatusChange {
                content_id: "tt1".to_owned(),
                content_type: "movie".to_owned(),
                status: TrackingListStatus::Completed,
                status_updated_at: 500,
            },
            LibraryStatusChange {
                content_id: "tt2".to_owned(),
                content_type: "movie".to_owned(),
                status: TrackingListStatus::Completed,
                status_updated_at: 500,
            },
        ];
        assert!(store.apply_status_changes(1, &changes).is_err());
        // First row update must have rolled back.
        assert_eq!(
            store.find_item(1, "tt1", "movie").unwrap().unwrap().status,
            Some(TrackingListStatus::PlanToWatch)
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
