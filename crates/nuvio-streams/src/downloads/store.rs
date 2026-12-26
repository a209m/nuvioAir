use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nuvio_core::{AppError, AppStorage};

use crate::downloads::models::{
    DownloadItem, DownloadSourceMeta, DownloadStatus, current_unix_ms, is_safe_opaque_id,
    is_sensitive_header_name,
};

static MANIFEST_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Profile-scoped SQLite `downloads` repository + hardened opaque-UUID storage layout.
pub struct DownloadStore {
    storage: Arc<AppStorage>,
    downloads_root: PathBuf,
}

impl DownloadStore {
    pub fn new(storage: Arc<AppStorage>, downloads_root: PathBuf) -> Result<Self, AppError> {
        fs::create_dir_all(&downloads_root)?;
        Ok(Self {
            storage,
            downloads_root,
        })
    }

    pub fn downloads_root(&self) -> &Path {
        &self.downloads_root
    }

    pub fn storage(&self) -> &Arc<AppStorage> {
        &self.storage
    }

    /// Returns `<downloads_root>/<opaque_id>` after validating `id` cannot traverse directories.
    pub fn item_dir(&self, id: &str) -> Result<PathBuf, AppError> {
        if !is_safe_opaque_id(id) {
            return Err(AppError::InvalidPath(format!(
                "unsafe download identifier '{id}'"
            )));
        }
        Ok(self.downloads_root.join(id))
    }

    pub fn media_path(&self, id: &str, safe_ext: &str) -> Result<PathBuf, AppError> {
        Ok(self.item_dir(id)?.join(format!("media.{safe_ext}")))
    }

    pub fn part_path(&self, id: &str, safe_ext: &str) -> Result<PathBuf, AppError> {
        Ok(self.item_dir(id)?.join(format!("media.{safe_ext}.part")))
    }

    pub fn manifest_path(&self, id: &str) -> Result<PathBuf, AppError> {
        Ok(self.item_dir(id)?.join("manifest.json"))
    }

    pub fn sensitive_headers_vault_key(id: &str) -> String {
        format!("dl:headers:{id}")
    }

    pub fn sensitive_subtitle_headers_vault_key(id: &str) -> String {
        format!("dl:sub_headers:{id}")
    }

    pub fn save_sensitive_headers(
        &self,
        id: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<(), AppError> {
        if !is_safe_opaque_id(id) {
            return Err(AppError::InvalidPath(format!(
                "unsafe download identifier '{id}'"
            )));
        }
        let key = Self::sensitive_headers_vault_key(id);
        if headers.is_empty() {
            return self.storage.vault().delete_secret(&key);
        }
        let json = serde_json::to_string(headers)?;
        self.storage.vault().set_secret(&key, &json)
    }

    pub fn load_sensitive_headers(&self, id: &str) -> Result<BTreeMap<String, String>, AppError> {
        if !is_safe_opaque_id(id) {
            return Err(AppError::InvalidPath(format!(
                "unsafe download identifier '{id}'"
            )));
        }
        let key = Self::sensitive_headers_vault_key(id);
        let Some(raw) = self.storage.vault().get_secret(&key)? else {
            return Ok(BTreeMap::new());
        };
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save_sensitive_subtitle_headers(
        &self,
        id: &str,
        sub_headers: &BTreeMap<usize, BTreeMap<String, String>>,
    ) -> Result<(), AppError> {
        if !is_safe_opaque_id(id) {
            return Err(AppError::InvalidPath(format!(
                "unsafe download identifier '{id}'"
            )));
        }
        let key = Self::sensitive_subtitle_headers_vault_key(id);
        if sub_headers.is_empty() {
            return self.storage.vault().delete_secret(&key);
        }
        let json = serde_json::to_string(sub_headers)?;
        self.storage.vault().set_secret(&key, &json)
    }

    pub fn load_sensitive_subtitle_headers(
        &self,
        id: &str,
    ) -> Result<BTreeMap<usize, BTreeMap<String, String>>, AppError> {
        if !is_safe_opaque_id(id) {
            return Err(AppError::InvalidPath(format!(
                "unsafe download identifier '{id}'"
            )));
        }
        let key = Self::sensitive_subtitle_headers_vault_key(id);
        let Some(raw) = self.storage.vault().get_secret(&key)? else {
            return Ok(BTreeMap::new());
        };
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn delete_sensitive_headers(&self, id: &str) -> Result<(), AppError> {
        if !is_safe_opaque_id(id) {
            return Err(AppError::InvalidPath(format!(
                "unsafe download identifier '{id}'"
            )));
        }
        let res1 = self.storage.vault().delete_secret(&Self::sensitive_headers_vault_key(id));
        let res2 = self
            .storage
            .vault()
            .delete_secret(&Self::sensitive_subtitle_headers_vault_key(id));
        res1.and(res2)
    }

    fn sanitized_meta_for_persistence(meta: &DownloadSourceMeta) -> DownloadSourceMeta {
        let mut clean = meta.clone();
        clean
            .source_headers
            .retain(|k, _| !is_sensitive_header_name(k));
        for sub in &mut clean.source_subtitles {
            if let Some(headers) = sub.headers.as_mut() {
                headers.retain(|k, _| !is_sensitive_header_name(k));
                if headers.is_empty() {
                    sub.headers = None;
                }
            }
        }
        clean
    }

    /// Writes display titles and non-sensitive source metadata atomically into `<item_dir>/manifest.json`.
    pub fn write_item_manifest(&self, item: &DownloadItem) -> Result<(), AppError> {
        let dir = self.item_dir(&item.id)?;
        fs::create_dir_all(&dir)?;
        let path = self.manifest_path(&item.id)?;
        let seq = MANIFEST_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dir.join(format!("manifest.{}.{seq}.tmp", std::process::id()));
        let clean = Self::sanitized_meta_for_persistence(&item.meta);
        let payload = serde_json::to_vec_pretty(&clean)?;
        let write_res = (|| -> Result<(), AppError> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(&payload)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp_path, &path)?;
            Ok(())
        })();
        if write_res.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_res
    }

    /// App restart normalization: transitions any previously `Downloading` rows to `Paused`.
    pub fn normalize_restarted(&self, profile_index: i64) -> Result<usize, AppError> {
        let now = current_unix_ms();
        self.storage.with_conn(|conn| {
            let changed = conn.execute(
                "UPDATE downloads SET status = 'Paused', updated_at = ?1
                 WHERE profile_index = ?2 AND status = 'Downloading'",
                (now, profile_index),
            )?;
            Ok(changed)
        })
    }

    pub fn normalize_all_restarted(&self) -> Result<usize, AppError> {
        let now = current_unix_ms();
        self.storage.with_conn(|conn| {
            let changed = conn.execute(
                "UPDATE downloads SET status = 'Paused', updated_at = ?1
                 WHERE status = 'Downloading'",
                [now],
            )?;
            Ok(changed)
        })
    }

    pub fn upsert(&self, item: &DownloadItem) -> Result<(), AppError> {
        self.storage.ensure_profile_exists(item.profile_index)?;
        let clean = Self::sanitized_meta_for_persistence(&item.meta);
        let source_json = serde_json::to_string(&clean)?;
        let downloaded_i64 = item.downloaded_bytes as i64;
        let total_i64 = item.total_bytes.map(|b| b as i64);
        self.storage.with_conn(|conn| {
            conn.execute(
                "INSERT INTO downloads (
                    id, profile_index, logical_key, local_path, status, source_json,
                    downloaded_bytes, total_bytes, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                    logical_key = excluded.logical_key,
                    local_path = excluded.local_path,
                    status = excluded.status,
                    source_json = excluded.source_json,
                    downloaded_bytes = excluded.downloaded_bytes,
                    total_bytes = excluded.total_bytes,
                    updated_at = excluded.updated_at",
                (
                    &item.id,
                    item.profile_index,
                    &item.logical_key,
                    &item.local_path,
                    item.status.as_str(),
                    &source_json,
                    downloaded_i64,
                    total_i64,
                    item.created_at,
                    item.updated_at,
                ),
            )?;
            Ok(())
        })
    }

    pub fn update_progress(
        &self,
        id: &str,
        status: DownloadStatus,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        error_message: Option<&str>,
    ) -> Result<(), AppError> {
        let now = current_unix_ms();
        let existing_meta: Option<String> = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT source_json FROM downloads WHERE id = ?1")?;
            let mut rows = stmt.query_map([id], |row| row.get::<_, String>(0))?;
            match rows.next() {
                Some(Ok(s)) => Ok(Some(s)),
                Some(Err(e)) => Err(AppError::Database(e)),
                None => Ok(None),
            }
        })?;
        let Some(raw_meta) = existing_meta else {
            return Ok(());
        };
        let mut meta: DownloadSourceMeta = serde_json::from_str(&raw_meta)?;
        meta.error_message = error_message.map(str::to_owned);
        let updated_json = serde_json::to_string(&meta)?;
        self.storage.with_conn(|conn| {
            conn.execute(
                "UPDATE downloads
                 SET status = ?1, source_json = ?2, downloaded_bytes = ?3, total_bytes = ?4, updated_at = ?5
                 WHERE id = ?6",
                (
                    status.as_str(),
                    &updated_json,
                    downloaded_bytes as i64,
                    total_bytes.map(|b| b as i64),
                    now,
                    id,
                ),
            )?;
            Ok(())
        })
    }

    pub fn list(&self, profile_index: i64) -> Result<Vec<DownloadItem>, AppError> {
        let rows = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, profile_index, logical_key, local_path, status, source_json,
                        downloaded_bytes, total_bytes, created_at, updated_at
                 FROM downloads
                 WHERE profile_index = ?1
                 ORDER BY created_at DESC, id ASC",
            )?;
            let mapped = stmt.query_map([profile_index], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, i64>(9)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row?);
            }
            Ok(out)
        })?;
        let mut items = Vec::with_capacity(rows.len());
        for (
            id,
            pidx,
            logical_key,
            local_path,
            status_raw,
            source_json,
            downloaded_bytes,
            total_bytes,
            created_at,
            updated_at,
        ) in rows
        {
            let meta: DownloadSourceMeta = serde_json::from_str(&source_json)?;
            items.push(DownloadItem {
                id,
                profile_index: pidx,
                logical_key,
                local_path,
                status: DownloadStatus::parse(&status_raw),
                meta,
                downloaded_bytes: downloaded_bytes.max(0) as u64,
                total_bytes: total_bytes.and_then(|v| (v >= 0).then_some(v as u64)),
                created_at,
                updated_at,
            });
        }
        Ok(items)
    }

    pub fn get(&self, id: &str) -> Result<Option<DownloadItem>, AppError> {
        let row = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, profile_index, logical_key, local_path, status, source_json,
                        downloaded_bytes, total_bytes, created_at, updated_at
                 FROM downloads WHERE id = ?1",
            )?;
            let mut rows = stmt.query_map([id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, i64>(9)?,
                ))
            })?;
            match rows.next() {
                Some(Ok(r)) => Ok(Some(r)),
                Some(Err(e)) => Err(AppError::Database(e)),
                None => Ok(None),
            }
        })?;
        let Some((
            id,
            pidx,
            logical_key,
            local_path,
            status_raw,
            source_json,
            downloaded_bytes,
            total_bytes,
            created_at,
            updated_at,
        )) = row
        else {
            return Ok(None);
        };
        let meta: DownloadSourceMeta = serde_json::from_str(&source_json)?;
        Ok(Some(DownloadItem {
            id,
            profile_index: pidx,
            logical_key,
            local_path,
            status: DownloadStatus::parse(&status_raw),
            meta,
            downloaded_bytes: downloaded_bytes.max(0) as u64,
            total_bytes: total_bytes.and_then(|v| (v >= 0).then_some(v as u64)),
            created_at,
            updated_at,
        }))
    }

    pub fn find_by_logical_key(
        &self,
        profile_index: i64,
        logical_key: &str,
    ) -> Result<Option<DownloadItem>, AppError> {
        Ok(self
            .list(profile_index)?
            .into_iter()
            .find(|item| item.logical_key == logical_key))
    }

    pub fn delete(&self, id: &str) -> Result<bool, AppError> {
        self.storage.with_conn(|conn| {
            let n = conn.execute("DELETE FROM downloads WHERE id = ?1", [id])?;
            Ok(n > 0)
        })
    }

    /// Offline lookup matching `DownloadsRepository.findPlayableDownload`.
    pub fn find_playable(
        &self,
        profile_index: i64,
        meta_id: &str,
        season: Option<i32>,
        episode: Option<i32>,
        video_id: Option<&str>,
    ) -> Result<Option<DownloadItem>, AppError> {
        let items = self.list(profile_index)?;
        if let Some(vid) = video_id.map(str::trim).filter(|s| !s.is_empty())
            && let Some(found) = items
                .iter()
                .find(|i| i.is_playable() && i.meta.video_id == vid && Path::new(&i.local_path).is_file())
        {
            return Ok(Some(found.clone()));
        }
        let target_meta = meta_id.trim();
        let found = items.into_iter().find(|i| {
            if !i.is_playable() || i.meta.parent_meta_id != target_meta {
                return false;
            }
            if !Path::new(&i.local_path).is_file() {
                return false;
            }
            match (season, episode) {
                (Some(s), Some(e)) => {
                    i.meta.season_number == Some(s) && i.meta.episode_number == Some(e)
                }
                _ => i.meta.season_number.is_none() && i.meta.episode_number.is_none(),
            }
        });
        Ok(found)
    }
}
