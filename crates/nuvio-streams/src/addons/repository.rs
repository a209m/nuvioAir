use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nuvio_core::{AppError, AppStorage, DEFAULT_PROFILE_INDEX};
use tokio::sync::broadcast;

use crate::addons::client::AddonClient;
use crate::addons::manifest::{AddonManifest, ManagedAddon, normalize_manifest_url};
use crate::addons::tracking::TrackingAddonConsent;
use crate::models::now_unix_ms;

pub enum AddAddonResult {
    Success(AddonManifest),
    TrackingConsentRequired(AddonManifest),
}

/// Single-flight deduplication registry ensuring at most one concurrent refresh per `manifest_url`.
#[derive(Default)]
pub struct AddonRefreshJobs {
    inflight: Mutex<HashMap<String, broadcast::Sender<Result<AddonManifest, String>>>>,
}

struct RefreshSlotGuard<'a> {
    jobs: &'a AddonRefreshJobs,
    manifest_url: Option<String>,
}

impl RefreshSlotGuard<'_> {
    fn remove_slot(&mut self) -> Option<broadcast::Sender<Result<AddonManifest, String>>> {
        let key = self.manifest_url.take()?;
        self.jobs
            .inflight
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&key))
    }
}

impl Drop for RefreshSlotGuard<'_> {
    fn drop(&mut self) {
        let _ = self.remove_slot();
    }
}

impl AddonRefreshJobs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self, manifest_url: &str) -> bool {
        self.inflight
            .lock()
            .map(|m| m.contains_key(manifest_url))
            .unwrap_or(false)
    }

    /// Runs `work` for `manifest_url` if no refresh is already running; otherwise awaits the in-flight result.
    /// Single `Mutex<HashMap>` eliminates lock-gap TOCTOU races; if the leading future is cancelled/dropped
    /// mid-await, `RefreshSlotGuard` atomically removes the slot and closes the broadcast channel.
    pub async fn run_single_flight<F, Fut>(
        &self,
        manifest_url: &str,
        work: F,
    ) -> Result<AddonManifest, AppError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<AddonManifest, AppError>>,
    {
        let existing_rx = {
            let mut inflight = self
                .inflight
                .lock()
                .map_err(|_| AppError::Platform("refresh mutex poisoned".to_owned()))?;
            if let Some(tx) = inflight.get(manifest_url) {
                Some(tx.subscribe())
            } else {
                let (tx, _) = broadcast::channel(1);
                inflight.insert(manifest_url.to_owned(), tx);
                None
            }
        };

        if let Some(mut rx) = existing_rx {
            return match rx.recv().await {
                Ok(Ok(manifest)) => Ok(manifest),
                Ok(Err(msg)) => Err(AppError::Network(msg)),
                Err(_) => Err(AppError::Network("in-flight addon refresh dropped".to_owned())),
            };
        }

        let mut guard = RefreshSlotGuard {
            jobs: self,
            manifest_url: Some(manifest_url.to_owned()),
        };
        let res = work().await;
        if let Some(tx) = guard.remove_slot() {
            let payload = res.as_ref().map(Clone::clone).map_err(ToString::to_string);
            let _ = tx.send(payload);
        }
        res
    }
}

/// Profile-scoped Stremio addon repository backed by SQLite `addons` table.
pub struct AddonRepository {
    storage: Arc<AppStorage>,
    client: AddonClient,
    consent: Arc<TrackingAddonConsent>,
    refresh_jobs: Arc<AddonRefreshJobs>,
}

impl AddonRepository {
    pub fn new(
        storage: Arc<AppStorage>,
        client: AddonClient,
        consent: Arc<TrackingAddonConsent>,
    ) -> Self {
        consent.attach_storage(Arc::clone(&storage));
        Self {
            storage,
            client,
            consent,
            refresh_jobs: Arc::new(AddonRefreshJobs::new()),
        }
    }

    pub fn client(&self) -> &AddonClient {
        &self.client
    }

    pub fn consent(&self) -> &Arc<TrackingAddonConsent> {
        &self.consent
    }

    pub fn refresh_jobs(&self) -> &Arc<AddonRefreshJobs> {
        &self.refresh_jobs
    }

    /// Reads `uses_primary_addons` for `profile_index` from SQLite `profiles` table.
    pub fn is_secondary_using_primary(&self, profile_index: i64) -> Result<bool, AppError> {
        if profile_index == DEFAULT_PROFILE_INDEX {
            return Ok(false);
        }
        self.storage.with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT uses_primary_addons FROM profiles WHERE profile_index = ?1")?;
            let rows: Vec<i64> = stmt
                .query_map([profile_index], |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows.first().copied().unwrap_or(0) != 0)
        })
    }

    pub fn effective_profile_index(&self, profile_index: i64) -> Result<i64, AppError> {
        if self.is_secondary_using_primary(profile_index)? {
            Ok(DEFAULT_PROFILE_INDEX)
        } else {
            Ok(profile_index)
        }
    }

    fn ensure_writable(&self, profile_index: i64) -> Result<(), AppError> {
        if self.is_secondary_using_primary(profile_index)? {
            return Err(AppError::InvalidArgument(
                "profile_primary_addons_required: secondary profile uses primary addons".to_owned(),
            ));
        }
        self.storage.ensure_profile_exists(profile_index)
    }

    /// Lists managed addons for `profile_index`, resolving to Profile 1 when `uses_primary_addons` is set.
    pub fn list(&self, profile_index: i64) -> Result<Vec<ManagedAddon>, AppError> {
        let effective = self.effective_profile_index(profile_index)?;
        self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT manifest_url, name, enabled, sort_order, manifest_json, refreshed_at
                 FROM addons WHERE profile_index = ?1 ORDER BY sort_order ASC, manifest_url ASC",
            )?;
            let rows = stmt
                .query_map([effective], |row| {
                    let manifest_url: String = row.get(0)?;
                    let name: Option<String> = row.get(1)?;
                    let enabled: i64 = row.get(2)?;
                    let sort_order: i64 = row.get(3)?;
                    let manifest_json: Option<String> = row.get(4)?;
                    let refreshed_at: Option<i64> = row.get(5)?;
                    Ok((manifest_url, name, enabled, sort_order, manifest_json, refreshed_at))
                })?
                .collect::<Result<Vec<_>, _>>()?;

            Ok(rows
                .into_iter()
                .map(|(manifest_url, user_set_name, enabled, sort_order, manifest_json, refreshed_at)| {
                    let manifest = manifest_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<AddonManifest>(s).ok());
                    ManagedAddon {
                        manifest_url,
                        manifest,
                        user_set_name,
                        enabled: enabled != 0,
                        sort_order,
                        refreshed_at,
                        is_refreshing: false,
                        error_message: None,
                    }
                })
                .collect())
        })
    }

    /// Installs an addon by URL. Returns `TrackingConsentRequired` if it declares `player`/`library`.
    pub async fn add(
        &self,
        profile_index: i64,
        raw_manifest_url: &str,
    ) -> Result<AddAddonResult, AppError> {
        self.ensure_writable(profile_index)?;
        let manifest_url = normalize_manifest_url(raw_manifest_url)?;
        let existing = self.list(profile_index)?;
        if existing.iter().any(|a| a.manifest_url == manifest_url) {
            return Err(AppError::InvalidArgument(format!(
                "addon already installed: {manifest_url}"
            )));
        }

        let manifest = self.client.fetch_manifest(&manifest_url, false).await?;
        if self.consent.requires_consent(profile_index, &manifest) {
            return Ok(AddAddonResult::TrackingConsentRequired(manifest));
        }

        self.insert_manifest(profile_index, &manifest)?;
        Ok(AddAddonResult::Success(manifest))
    }

    /// Grants tracking consent and persists a tracking addon previously returned as `TrackingConsentRequired`.
    pub fn install_with_tracking_consent(
        &self,
        profile_index: i64,
        manifest: &AddonManifest,
    ) -> Result<(), AppError> {
        self.ensure_writable(profile_index)?;
        self.consent
            .grant_consent(profile_index, &manifest.transport_url);
        self.insert_manifest(profile_index, manifest)
    }

    fn insert_manifest(&self, profile_index: i64, manifest: &AddonManifest) -> Result<(), AppError> {
        let now = now_unix_ms();
        let manifest_json = serde_json::to_string(manifest)?;
        self.storage.with_conn(|conn| {
            let max_order: i64 = conn
                .prepare("SELECT COALESCE(MAX(sort_order), -1) FROM addons WHERE profile_index = ?1")?
                .query_map([profile_index], |r| r.get(0))?
                .collect::<Result<Vec<i64>, _>>()?
                .into_iter()
                .next()
                .unwrap_or(-1);
            let next_order = max_order + 1;
            conn.execute(
                "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)",
                (
                    profile_index,
                    &manifest.transport_url,
                    &manifest.name,
                    next_order,
                    &manifest_json,
                    now,
                ),
            )?;
            Ok(())
        })
    }

    pub fn remove(&self, profile_index: i64, manifest_url: &str) -> Result<bool, AppError> {
        self.ensure_writable(profile_index)?;
        let normalized = normalize_manifest_url(manifest_url)?;
        self.consent.revoke_consent(profile_index, &normalized);
        let removed = self.storage.with_conn(|conn| {
            let n = conn.execute(
                "DELETE FROM addons WHERE profile_index = ?1 AND manifest_url = ?2",
                (profile_index, &normalized),
            )?;
            Ok(n > 0)
        })?;
        if removed {
            self.compact_sort_order(profile_index)?;
        }
        Ok(removed)
    }

    pub fn move_addon(
        &self,
        profile_index: i64,
        from_index: usize,
        to_index: usize,
    ) -> Result<Vec<ManagedAddon>, AppError> {
        self.ensure_writable(profile_index)?;
        let mut addons = self.list(profile_index)?;
        if from_index >= addons.len() || to_index >= addons.len() {
            return Err(AppError::InvalidArgument(format!(
                "move_addon indices out of bounds: {from_index} -> {to_index} (len={})",
                addons.len()
            )));
        }
        let item = addons.remove(from_index);
        addons.insert(to_index, item);
        self.storage.with_conn(|conn| {
            for (idx, addon) in addons.iter().enumerate() {
                conn.execute(
                    "UPDATE addons SET sort_order = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                    (idx as i64, profile_index, &addon.manifest_url),
                )?;
            }
            Ok(())
        })?;
        self.list(profile_index)
    }

    pub fn set_enabled(
        &self,
        profile_index: i64,
        manifest_url: &str,
        enabled: bool,
    ) -> Result<(), AppError> {
        self.ensure_writable(profile_index)?;
        let normalized = normalize_manifest_url(manifest_url)?;
        self.storage.with_conn(|conn| {
            conn.execute(
                "UPDATE addons SET enabled = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                (if enabled { 1i64 } else { 0i64 }, profile_index, &normalized),
            )?;
            Ok(())
        })
    }

    /// Refreshes a single addon manifest with single-flight deduplication.
    pub async fn refresh(
        &self,
        profile_index: i64,
        manifest_url: &str,
        force_refresh: bool,
    ) -> Result<AddonManifest, AppError> {
        self.ensure_writable(profile_index)?;
        let normalized = normalize_manifest_url(manifest_url)?;
        let client = self.client.clone();
        let url_clone = normalized.clone();
        let manifest = self
            .refresh_jobs
            .run_single_flight(&normalized, || async move {
                client.fetch_manifest(&url_clone, force_refresh).await
            })
            .await?;

        let now = now_unix_ms();
        let manifest_json = serde_json::to_string(&manifest)?;
        self.storage.with_conn(|conn| {
            conn.execute(
                "UPDATE addons SET name = COALESCE(name, ?1), manifest_json = ?2, refreshed_at = ?3
                 WHERE profile_index = ?4 AND manifest_url = ?5",
                (&manifest.name, &manifest_json, now, profile_index, &normalized),
            )?;
            Ok(())
        })?;
        Ok(manifest)
    }

    /// Refreshes all installed addons with `force_refresh = true` (`Cache-Control: no-cache`).
    pub async fn refresh_all(
        &self,
        profile_index: i64,
    ) -> Result<Vec<(String, Result<AddonManifest, AppError>)>, AppError> {
        self.ensure_writable(profile_index)?;
        let addons = self.list(profile_index)?;
        let mut results = Vec::with_capacity(addons.len());
        for addon in addons {
            let res = self.refresh(profile_index, &addon.manifest_url, true).await;
            results.push((addon.manifest_url, res));
        }
        Ok(results)
    }

    fn compact_sort_order(&self, profile_index: i64) -> Result<(), AppError> {
        let addons = self.list(profile_index)?;
        self.storage.with_conn(|conn| {
            for (idx, addon) in addons.iter().enumerate() {
                conn.execute(
                    "UPDATE addons SET sort_order = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                    (idx as i64, profile_index, &addon.manifest_url),
                )?;
            }
            Ok(())
        })
    }
}
