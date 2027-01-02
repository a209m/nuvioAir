use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nuvio_core::{AppError, AppStorage, DEFAULT_PROFILE_INDEX};
use tokio::sync::{Semaphore, broadcast};
use tokio::task::JoinSet;

use crate::addons::client::AddonClient;
use crate::addons::manifest::{AddonManifest, ManagedAddon, normalize_manifest_url};
use crate::addons::tracking::TrackingAddonConsent;
use crate::models::now_unix_ms;

const HYDRATE_MANIFEST_TIMEOUT: Duration = Duration::from_secs(5);
const HYDRATE_OVERALL_BUDGET: Duration = Duration::from_secs(10);
const HYDRATE_FAILURE_COOLDOWN: Duration = Duration::from_secs(120);
const HYDRATE_MAX_CONCURRENCY: usize = 6;
const INFLIGHT_DROPPED_ERR: &str = "in-flight addon refresh dropped";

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
                Err(_) => Err(AppError::Network(INFLIGHT_DROPPED_ERR.to_owned())),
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
    failed_hydrations: Arc<Mutex<HashMap<String, Instant>>>,
    backoff_epoch: Arc<AtomicU64>,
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
            failed_hydrations: Arc::new(Mutex::new(HashMap::new())),
            backoff_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn clear_hydration_backoff(&self) {
        self.backoff_epoch.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut map) = self.failed_hydrations.lock() {
            map.clear();
        }
    }

    fn reset_backoff_for(&self, normalized_url: &str) {
        self.backoff_epoch.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut map) = self.failed_hydrations.lock() {
            map.remove(normalized_url);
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

    fn matching_stored_urls(
        &self,
        profile_index: i64,
        raw_url: &str,
        normalized_url: &str,
    ) -> Result<Vec<String>, AppError> {
        let raw_trimmed = raw_url.trim();
        let stored = self.storage.with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT manifest_url FROM addons WHERE profile_index = ?1")?;
            let rows = stmt
                .query_map([profile_index], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })?;
        Ok(stored
            .into_iter()
            .filter(|u| {
                u == raw_trimmed
                    || u == normalized_url
                    || normalize_manifest_url(u).ok().as_deref() == Some(normalized_url)
            })
            .collect())
    }

    /// Installs an addon by URL. Returns `TrackingConsentRequired` if it declares `player`/`library`.
    pub async fn add(
        &self,
        profile_index: i64,
        raw_manifest_url: &str,
    ) -> Result<AddAddonResult, AppError> {
        self.ensure_writable(profile_index)?;
        let manifest_url = normalize_manifest_url(raw_manifest_url)?;
        if !self
            .matching_stored_urls(profile_index, raw_manifest_url, &manifest_url)?
            .is_empty()
        {
            return Err(AppError::InvalidArgument(format!(
                "addon already installed: {manifest_url}"
            )));
        }

        let manifest = self.client.fetch_manifest(&manifest_url, false).await?;
        if self.consent.requires_consent(profile_index, &manifest) {
            return Ok(AddAddonResult::TrackingConsentRequired(manifest));
        }

        self.insert_manifest(profile_index, &manifest)?;
        self.reset_backoff_for(&manifest_url);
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
        self.insert_manifest(profile_index, manifest)?;
        if let Ok(norm) = normalize_manifest_url(&manifest.transport_url) {
            self.reset_backoff_for(&norm);
        }
        Ok(())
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
        let matched = self.matching_stored_urls(profile_index, manifest_url, &normalized)?;
        self.consent.revoke_consent(profile_index, &normalized);
        for url in &matched {
            self.consent.revoke_consent(profile_index, url);
        }
        let removed = if matched.is_empty() {
            false
        } else {
            self.storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let mut total = 0usize;
                for url in &matched {
                    total += tx.execute(
                        "DELETE FROM addons WHERE profile_index = ?1 AND manifest_url = ?2",
                        (profile_index, url),
                    )?;
                }
                tx.commit()?;
                Ok(total > 0)
            })?
        };
        if removed {
            self.compact_sort_order(profile_index)?;
        }
        self.reset_backoff_for(&normalized);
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
            let tx = conn.unchecked_transaction()?;
            for (idx, addon) in addons.iter().enumerate() {
                tx.execute(
                    "UPDATE addons SET sort_order = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                    (idx as i64, profile_index, &addon.manifest_url),
                )?;
            }
            tx.commit()?;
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
        let matched = self.matching_stored_urls(profile_index, manifest_url, &normalized)?;
        self.storage.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            for url in &matched {
                tx.execute(
                    "UPDATE addons SET enabled = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                    (if enabled { 1i64 } else { 0i64 }, profile_index, url),
                )?;
            }
            tx.commit()?;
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
        let matched = self.matching_stored_urls(profile_index, manifest_url, &normalized)?;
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
            let tx = conn.unchecked_transaction()?;
            for url in &matched {
                tx.execute(
                    "UPDATE addons SET name = COALESCE(NULLIF(name, ''), ?1), manifest_json = ?2, refreshed_at = ?3
                     WHERE profile_index = ?4 AND manifest_url = ?5",
                    (&manifest.name, &manifest_json, now, profile_index, url),
                )?;
            }
            tx.commit()?;
            Ok(())
        })?;
        self.reset_backoff_for(&normalized);
        Ok(manifest)
    }

    /// Concurrently hydrates enabled addons missing `manifest_json` for the effective profile.
    /// Uses single-flight deduplication, bounded concurrency, per-addon timeout, and failure backoff.
    pub async fn hydrate_missing_manifests(&self, profile_index: i64) -> usize {
        self.hydrate_missing_manifests_with_budget(profile_index, HYDRATE_OVERALL_BUDGET)
            .await
    }

    pub async fn hydrate_missing_manifests_with_budget(
        &self,
        profile_index: i64,
        budget: Duration,
    ) -> usize {
        let effective = match self.effective_profile_index(profile_index) {
            Ok(id) => id,
            Err(_) => return 0,
        };
        let addons = match self.list(effective) {
            Ok(list) => list,
            Err(_) => return 0,
        };
        let start_epoch = self.backoff_epoch.load(Ordering::Acquire);
        let pending: Vec<(String, String)> = {
            let mut failed = self.failed_hydrations.lock().ok();
            if let Some(map) = failed.as_mut() {
                map.retain(|_, ts| ts.elapsed() < HYDRATE_FAILURE_COOLDOWN);
            }
            addons
                .into_iter()
                .filter(|a| a.enabled && a.manifest.is_none())
                .filter_map(|a| {
                    let normalized = normalize_manifest_url(&a.manifest_url).ok()?;
                    if failed
                        .as_ref()
                        .is_some_and(|map| map.contains_key(&normalized))
                    {
                        return None;
                    }
                    Some((a.manifest_url, normalized))
                })
                .collect()
        };
        if pending.is_empty() {
            return 0;
        }

        let sem = Arc::new(Semaphore::new(HYDRATE_MAX_CONCURRENCY));
        let mut join_set = JoinSet::new();
        for (raw_url, normalized) in pending {
            let sem = Arc::clone(&sem);
            let client = self.client.clone();
            let jobs = Arc::clone(&self.refresh_jobs);
            let storage = Arc::clone(&self.storage);
            let failed_hydrations = Arc::clone(&self.failed_hydrations);
            let backoff_epoch = Arc::clone(&self.backoff_epoch);
            join_set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return false;
                };
                let fetch_url = normalized.clone();
                let res = jobs
                    .run_single_flight(&normalized, || async move {
                        tokio::time::timeout(
                            HYDRATE_MANIFEST_TIMEOUT,
                            client.fetch_manifest(&fetch_url, false),
                        )
                        .await
                        .map_err(|_| {
                            AppError::Network("addon manifest hydration timed out".to_owned())
                        })?
                    })
                    .await;
                match res {
                    Ok(manifest) => {
                        let Ok(manifest_json) = serde_json::to_string(&manifest) else {
                            return false;
                        };
                        let now = now_unix_ms();
                        let updated = storage.with_conn(|conn| {
                            let n = conn.execute(
                                "UPDATE addons SET name = COALESCE(NULLIF(name, ''), ?1), manifest_json = ?2, refreshed_at = ?3
                                 WHERE profile_index = ?4 AND (manifest_url = ?5 OR manifest_url = ?6)",
                                (&manifest.name, &manifest_json, now, effective, &raw_url, &normalized),
                            )?;
                            Ok(n)
                        });
                        if matches!(updated, Ok(n) if n > 0) {
                            if let Ok(mut map) = failed_hydrations.lock() {
                                map.remove(&normalized);
                            }
                            true
                        } else {
                            false
                        }
                    }
                    Err(AppError::Network(msg)) if msg == INFLIGHT_DROPPED_ERR => false,
                    Err(_) => {
                        if backoff_epoch.load(Ordering::Acquire) == start_epoch
                            && let Ok(mut map) = failed_hydrations.lock()
                        {
                            map.insert(normalized, Instant::now());
                        }
                        false
                    }
                }
            });
        }

        let mut hydrated = 0usize;
        let deadline = tokio::time::Instant::now() + budget;
        while !join_set.is_empty() {
            match tokio::time::timeout_at(deadline, join_set.join_next()).await {
                Ok(Some(Ok(true))) => hydrated += 1,
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    join_set.abort_all();
                    while let Some(res) = join_set.join_next().await {
                        if matches!(res, Ok(true)) {
                            hydrated += 1;
                        }
                    }
                    break;
                }
            }
        }
        hydrated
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
            let tx = conn.unchecked_transaction()?;
            for (idx, addon) in addons.iter().enumerate() {
                tx.execute(
                    "UPDATE addons SET sort_order = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                    (idx as i64, profile_index, &addon.manifest_url),
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuvio_core::{AppPaths, MasterKeyProvider};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct MemKeyProvider;

    impl MasterKeyProvider for MemKeyProvider {
        fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
            Ok(Some([0x11u8; 32]))
        }
        fn set_key(&self, _key: &[u8; 32]) -> Result<(), AppError> {
            Ok(())
        }
        fn delete_key(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!(
                "nuvio_streams_repo_{label}_{}_{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }

        fn open_storage(&self) -> Arc<AppStorage> {
            let paths = AppPaths::from_roots(self.0.join("data"), self.0.join("cache"), None);
            Arc::new(AppStorage::open_with_key_provider(paths, Arc::new(MemKeyProvider)).unwrap())
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn spawn_manifest_server(hits: Arc<AtomicUsize>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let hits = Arc::clone(&hits);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    hits.fetch_add(1, Ordering::SeqCst);
                    let (status, body) = match path {
                        "/a/manifest.json" => (
                            "200 OK",
                            r#"{"id":"addon.a","name":"Addon A","version":"1.0.0","resources":["catalog"],"types":["movie"],"catalogs":[]}"#,
                        ),
                        "/b/manifest.json" => (
                            "200 OK",
                            r#"{"id":"addon.b","name":"Addon B","version":"1.0.0","resources":["stream"],"types":["movie"],"catalogs":[]}"#,
                        ),
                        "/c/manifest.json" => (
                            "200 OK",
                            r#"{"id":"addon.c","name":"Addon C","version":"1.0.0","resources":["catalog"],"types":["movie"],"catalogs":[]}"#,
                        ),
                        _ => ("404 Not Found", "not found"),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn hydrate_missing_manifests_handles_names_secondary_profiles_and_backoff() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = spawn_manifest_server(Arc::clone(&hits)).await;
        let tmp = TempDir::new("hydrate");
        let storage = tmp.open_storage();
        let repo = AddonRepository::new(
            Arc::clone(&storage),
            AddonClient::new().unwrap(),
            Arc::new(TrackingAddonConsent::new()),
        );

        let url_a = format!("{base}/a/manifest.json");
        let url_b_unnorm = format!("{base}/b");
        let url_c_disabled = format!("{base}/c/manifest.json");
        let url_fail = format!("{base}/missing/manifest.json");
        let url_hydrated = format!("{base}/already/manifest.json");
        let parsed_cached = serde_json::to_string(
            &crate::addons::manifest::parse_manifest(
                &url_hydrated,
                r#"{"id":"addon.ok","name":"Already Ok","version":"1.0.0","resources":[],"types":[],"catalogs":[]}"#,
            )
            .unwrap(),
        )
        .unwrap();

        storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO profiles (profile_index, id, name, avatar_color_hex, uses_primary_addons, created_at, updated_at)
                     VALUES (2, 'p2', 'Kids', '#1E88E5', 1, '0', '0')",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, 'Custom Name', 1, 0, NULL, 1)",
                    [&url_a],
                )?;
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, '', 1, 1, NULL, 1)",
                    [&url_b_unnorm],
                )?;
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, '', 0, 2, NULL, 1)",
                    [&url_c_disabled],
                )?;
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, '', 1, 3, NULL, 1)",
                    [&url_fail],
                )?;
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, 'Already Ok', 1, 4, ?2, 1)",
                    (&url_hydrated, &parsed_cached),
                )?;
                Ok(())
            })
            .unwrap();

        // Hydrating via secondary profile (uses_primary_addons = 1) hydrates primary profile rows.
        let hydrated_count = repo.hydrate_missing_manifests(2).await;
        assert_eq!(hydrated_count, 2);
        assert_eq!(hits.load(Ordering::SeqCst), 3); // a, b, missing (not disabled c, not already-hydrated)

        let list = repo.list(1).unwrap();
        let a = list.iter().find(|x| x.manifest_url == url_a).unwrap();
        assert_eq!(a.user_set_name.as_deref(), Some("Custom Name"));
        assert!(a.manifest.is_some());
        let b = list.iter().find(|x| x.manifest_url == url_b_unnorm).unwrap();
        assert_eq!(b.user_set_name.as_deref(), Some("Addon B"));
        assert!(b.manifest.is_some());
        let c = list.iter().find(|x| x.manifest_url == url_c_disabled).unwrap();
        assert!(c.manifest.is_none());
        let fail = list.iter().find(|x| x.manifest_url == url_fail).unwrap();
        assert!(fail.manifest.is_none());

        // Failure backoff skips immediate retry for failing URL.
        assert_eq!(repo.hydrate_missing_manifests(1).await, 0);
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        // Clearing backoff retries failing URL.
        repo.clear_hydration_backoff();
        assert_eq!(repo.hydrate_missing_manifests(1).await, 0);
        assert_eq!(hits.load(Ordering::SeqCst), 4);

        // Removing an addon clears backoff epoch and allows re-attempt after re-insert.
        assert!(repo.remove(1, &url_fail).unwrap());
        storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, '', 1, 5, NULL, 1)",
                    [&url_fail],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(repo.hydrate_missing_manifests(1).await, 0);
        assert_eq!(hits.load(Ordering::SeqCst), 5);
    }

    #[tokio::test]
    async fn hydrate_missing_manifests_with_budget_returns_partial_on_slow_addon() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    if path == "/slow/manifest.json" {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        return;
                    }
                    let body = r#"{"id":"addon.fast","name":"Fast","version":"1.0.0","resources":["catalog"],"types":["movie"],"catalogs":[]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        let base = format!("http://{addr}");
        let tmp = TempDir::new("hydrate-budget");
        let storage = tmp.open_storage();
        let repo = AddonRepository::new(
            Arc::clone(&storage),
            AddonClient::new().unwrap(),
            Arc::new(TrackingAddonConsent::new()),
        );
        let url_slow = format!("{base}/slow/manifest.json");
        let url_fast = format!("{base}/fast/manifest.json");
        storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, '', 1, 0, NULL, 1)",
                    [&url_slow],
                )?;
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, '', 1, 1, NULL, 1)",
                    [&url_fast],
                )?;
                Ok(())
            })
            .unwrap();

        let started = Instant::now();
        let hydrated = repo
            .hydrate_missing_manifests_with_budget(1, Duration::from_millis(180))
            .await;
        assert_eq!(hydrated, 1);
        assert!(started.elapsed() < Duration::from_secs(2));

        let list = repo.list(1).unwrap();
        assert!(list.iter().find(|x| x.manifest_url == url_fast).unwrap().manifest.is_some());
        assert!(list.iter().find(|x| x.manifest_url == url_slow).unwrap().manifest.is_none());
        // Aborted slow manifest must NOT be negative-cached.
        assert!(repo.failed_hydrations.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn matching_stored_urls_handles_unnormalized_rows_across_crud() {
        let hits = Arc::new(AtomicUsize::new(0));
        let base = spawn_manifest_server(Arc::clone(&hits)).await;
        let tmp = TempDir::new("unnorm");
        let storage = tmp.open_storage();
        let consent = Arc::new(TrackingAddonConsent::new());
        let repo = AddonRepository::new(
            Arc::clone(&storage),
            AddonClient::new().unwrap(),
            Arc::clone(&consent),
        );

        let raw_stored = format!("{base}/a/");
        let norm_url = format!("{base}/a/manifest.json");
        consent.grant_consent(1, &raw_stored);
        consent.grant_consent(1, &norm_url);
        storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                     VALUES (1, ?1, '', 1, 0, NULL, 1)",
                    [&raw_stored],
                )?;
                Ok(())
            })
            .unwrap();

        // Duplicate add using normalized URL must fail.
        assert!(repo.add(1, &norm_url).await.is_err());

        // set_enabled with normalized URL updates unnormalized row.
        repo.set_enabled(1, &norm_url, false).unwrap();
        assert!(!repo.list(1).unwrap()[0].enabled);

        // refresh with normalized URL updates unnormalized row.
        repo.refresh(1, &norm_url, true).await.unwrap();
        assert!(repo.list(1).unwrap()[0].manifest.is_some());

        // remove deletes unnormalized row AND revokes consent for both forms.
        assert!(repo.remove(1, &norm_url).unwrap());
        assert!(repo.list(1).unwrap().is_empty());
        assert!(!consent.has_consent(1, &raw_stored));
        assert!(!consent.has_consent(1, &norm_url));
    }
}
