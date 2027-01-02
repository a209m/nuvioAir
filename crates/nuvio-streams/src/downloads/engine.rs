use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nuvio_core::{AppError, shared_ssrf_http_client, validate_url_for_ssrf};
use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, HeaderMap, HeaderName, HeaderValue, LOCATION, RANGE};
use reqwest::{Client, Response};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::downloads::models::{
    DEFAULT_DOWNLOAD_CONCURRENCY, DEFAULT_DOWNLOAD_REQUEST_TIMEOUT, DEFAULT_RETRY_BASE_DELAY,
    DownloadEnqueueOutcome, DownloadEnqueueRequest, DownloadItem, DownloadProgressEvent,
    DownloadSourceMeta, DownloadSpeedTracker, DownloadStatus, DownloadTorrentSource,
    MAX_DOWNLOAD_ATTEMPTS, MAX_RANGE_RESTARTS, MAX_RETRY_DELAY, MAX_TRANSIENT_RETRIES,
    PROGRESS_THROTTLE_INTERVAL, build_logical_key, canonicalize_info_hash, clamp_concurrency,
    current_unix_ms, generate_opaque_id, is_media_server_download_url, is_sensitive_header_name,
    safe_media_extension, split_request_headers, validate_download_stream,
};
use crate::downloads::store::DownloadStore;
use crate::downloads::subtitles::{DownloadSubtitles, ensure_safe_within_root};
use crate::models::StreamSubtitle;

const MAX_REDIRECT_HOPS: usize = 10;

/// Opened P2P download stream returned by `P2pDownloadHook`.
#[derive(Debug, Clone)]
pub struct P2pDownloadStream {
    pub id: String,
    pub url: String,
}

/// Optional P2P backend hook so concurrent downloads sharing one `info_hash` serialize cleanly.
pub trait P2pDownloadHook: Send + Sync {
    fn open_download_stream<'a>(
        &'a self,
        source: &'a DownloadTorrentSource,
    ) -> Pin<Box<dyn Future<Output = Result<P2pDownloadStream, AppError>> + Send + 'a>>;

    fn close_download_stream<'a>(
        &'a self,
        stream_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

#[derive(Debug, Clone)]
pub struct DownloadEngineConfig {
    pub concurrency: usize,
    pub retry_base_delay: Duration,
    pub max_transient_retries: u32,
    pub max_attempts: u32,
    pub max_range_restarts: u32,
    pub progress_interval: Duration,
    pub request_timeout: Duration,
}

impl Default for DownloadEngineConfig {
    fn default() -> Self {
        Self {
            concurrency: DEFAULT_DOWNLOAD_CONCURRENCY,
            retry_base_delay: DEFAULT_RETRY_BASE_DELAY,
            max_transient_retries: MAX_TRANSIENT_RETRIES,
            max_attempts: MAX_DOWNLOAD_ATTEMPTS,
            max_range_restarts: MAX_RANGE_RESTARTS,
            progress_interval: PROGRESS_THROTTLE_INTERVAL,
            request_timeout: DEFAULT_DOWNLOAD_REQUEST_TIMEOUT,
        }
    }
}

struct DynamicConcurrencyLimiter {
    max_concurrency: AtomicUsize,
    active_count: AtomicUsize,
    notify: Notify,
}

impl DynamicConcurrencyLimiter {
    fn new(initial: usize) -> Self {
        Self {
            max_concurrency: AtomicUsize::new(clamp_concurrency(initial)),
            active_count: AtomicUsize::new(0),
            notify: Notify::new(),
        }
    }

    fn max(&self) -> usize {
        self.max_concurrency.load(Ordering::Acquire)
    }

    fn set_max(&self, requested: usize) -> usize {
        let clamped = clamp_concurrency(requested);
        self.max_concurrency.store(clamped, Ordering::Release);
        self.notify.notify_waiters();
        clamped
    }

    async fn acquire(self: &Arc<Self>) -> ConcurrencyPermit {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let max = self.max_concurrency.load(Ordering::Acquire);
            let current = self.active_count.load(Ordering::Acquire);
            if current < max {
                if self
                    .active_count
                    .compare_exchange_weak(
                        current,
                        current + 1,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    return ConcurrencyPermit {
                        limiter: Arc::clone(self),
                    };
                }
                continue;
            }
            notified.await;
        }
    }
}

struct ConcurrencyPermit {
    limiter: Arc<DynamicConcurrencyLimiter>,
}

impl Drop for ConcurrencyPermit {
    fn drop(&mut self) {
        self.limiter.active_count.fetch_sub(1, Ordering::AcqRel);
        self.limiter.notify.notify_waiters();
    }
}

struct ActiveTaskEntry {
    cancel: CancellationToken,
    done: Arc<Notify>,
    finished: Arc<AtomicBool>,
    join_handle: Option<tokio::task::JoinHandle<()>>,
    abort_handle: tokio::task::AbortHandle,
}

/// Resumable download engine with dynamic concurrency cap (`3` default, `1..=6`, `P1-20`),
/// Range/416 restart cap (`2`), SSRF redirect validation, vault-backed sensitive headers,
/// P2P `info_hash` lock dedup, EMA `1s` progress events, opaque UUID storage,
/// desktop subtitle bundling, and safe `.subtitles/` cleanup (`P1-08`).
pub struct DownloadEngine {
    store: Arc<DownloadStore>,
    config: DownloadEngineConfig,
    limiter: Arc<DynamicConcurrencyLimiter>,
    active_tasks: Mutex<HashMap<String, ActiveTaskEntry>>,
    enqueue_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    item_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    torrent_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    speed_tracker: Mutex<DownloadSpeedTracker>,
    progress_tx: broadcast::Sender<DownloadProgressEvent>,
    p2p_hook: Option<Arc<dyn P2pDownloadHook>>,
}

impl DownloadEngine {
    pub fn new(
        store: Arc<DownloadStore>,
        mut config: DownloadEngineConfig,
        p2p_hook: Option<Arc<dyn P2pDownloadHook>>,
    ) -> Self {
        config.concurrency = clamp_concurrency(config.concurrency);
        let (progress_tx, _) = broadcast::channel(256);
        Self {
            store,
            limiter: Arc::new(DynamicConcurrencyLimiter::new(config.concurrency)),
            config,
            active_tasks: Mutex::new(HashMap::new()),
            enqueue_locks: Mutex::new(HashMap::new()),
            item_locks: Mutex::new(HashMap::new()),
            torrent_locks: Mutex::new(HashMap::new()),
            speed_tracker: Mutex::new(DownloadSpeedTracker::new()),
            progress_tx,
            p2p_hook,
        }
    }

    pub fn store(&self) -> &Arc<DownloadStore> {
        &self.store
    }

    pub fn concurrency(&self) -> usize {
        self.limiter.max()
    }

    /// Dynamically updates the maximum concurrent download count (`1..=6`) and wakes queued tasks.
    pub fn set_concurrency(&self, concurrency: usize) -> usize {
        self.limiter.set_max(concurrency)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DownloadProgressEvent> {
        self.progress_tx.subscribe()
    }

    /// Normalizes previously `Downloading` rows to `Paused` on launch.
    pub fn normalize_on_restart(&self, profile_index: i64) -> Result<usize, AppError> {
        self.store.normalize_restarted(profile_index)
    }

    pub fn find_playable(
        &self,
        profile_index: i64,
        meta_id: &str,
        season: Option<i32>,
        episode: Option<i32>,
        video_id: Option<&str>,
    ) -> Result<Option<DownloadItem>, AppError> {
        self.store
            .find_playable(profile_index, meta_id, season, episode, video_id)
    }

    pub async fn enqueue(
        self: &Arc<Self>,
        req: DownloadEnqueueRequest,
    ) -> Result<DownloadEnqueueOutcome, AppError> {
        let direct_url = req
            .stream
            .playable_direct_url()
            .map(str::to_owned);
        let torrent_source = if direct_url.is_none() {
            let Some(raw_hash) = req.stream.info_hash.as_deref() else {
                return Err(AppError::InvalidArgument(
                    "download stream is missing URL and info_hash".to_owned(),
                ));
            };
            if !req.p2p_enabled {
                return Err(AppError::InvalidArgument(
                    "P2P downloads are disabled".to_owned(),
                ));
            }
            let canonical_hash = canonicalize_info_hash(raw_hash)?;
            Some(DownloadTorrentSource {
                info_hash: canonical_hash,
                file_idx: req.stream.file_idx,
                filename: req.stream.behavior_hints.filename.clone(),
                trackers: req.stream.sources.clone(),
            })
        } else {
            None
        };

        validate_download_stream(
            direct_url.as_deref(),
            req.stream.behavior_hints.clear_keys.as_deref(),
            torrent_source.is_some(),
        )?;

        let effective_media_server_download = req.is_media_server_download
            && direct_url
                .as_deref()
                .is_some_and(is_media_server_download_url);
        if let Some(url) = direct_url.as_deref() {
            validate_url_for_ssrf(url, effective_media_server_download)?;
        }

        let source_url = direct_url.unwrap_or_else(|| {
            let h = torrent_source
                .as_ref()
                .map(|t| t.info_hash.as_str())
                .unwrap_or_default();
            format!("magnet:?xt=urn:btih:{h}")
        });
        let ext = safe_media_extension(&source_url, req.stream.behavior_hints.filename.as_deref());
        let logical_key = build_logical_key(&req.parent_meta_id, req.season_number, req.episode_number);
        let key_lock = self.enqueue_lock(&logical_key);
        let _key_guard = key_lock.lock().await;

        let mut replaced = false;
        if let Some(existing) = self
            .store
            .find_by_logical_key(req.profile_index, &logical_key)?
        {
            replaced = true;
            self.cancel_and_cleanup(&existing.id).await?;
        }

        let id = generate_opaque_id();
        let media_path = self.store.media_path(&id, &ext)?;
        let now = current_unix_ms();
        let (public_headers, sensitive_headers) = split_request_headers(
            req.stream
                .behavior_hints
                .proxy_headers
                .as_ref()
                .and_then(|p| p.request.as_ref()),
        );
        let stream_title = req.stream.stream_label().to_owned();
        let mut sensitive_sub_headers: BTreeMap<usize, BTreeMap<String, String>> = BTreeMap::new();
        let mut public_subtitles = Vec::with_capacity(req.stream.external_subtitles.len());
        for (idx, mut sub) in req.stream.external_subtitles.into_iter().enumerate() {
            let (pub_sub, sens_sub) = split_request_headers(sub.headers.as_ref());
            if !sens_sub.is_empty() {
                sensitive_sub_headers.insert(idx, sens_sub);
            }
            sub.headers = if pub_sub.is_empty() {
                None
            } else {
                Some(pub_sub)
            };
            public_subtitles.push(sub);
        }
        let meta = DownloadSourceMeta {
            content_type: req.content_type,
            parent_meta_id: req.parent_meta_id,
            parent_meta_type: req.parent_meta_type,
            video_id: req.video_id,
            title: req.title,
            season_number: req.season_number,
            episode_number: req.episode_number,
            episode_title: req.episode_title,
            stream_title,
            provider_name: req.stream.addon_name,
            source_url,
            source_headers: public_headers,
            is_media_server_download: effective_media_server_download,
            extension: ext,
            torrent_source,
            source_subtitles: public_subtitles,
            error_message: None,
        };
        let item = DownloadItem {
            id: id.clone(),
            profile_index: req.profile_index,
            logical_key,
            local_path: media_path.to_string_lossy().into_owned(),
            status: DownloadStatus::Queued,
            meta,
            downloaded_bytes: 0,
            total_bytes: None,
            created_at: now,
            updated_at: now,
        };

        if !sensitive_headers.is_empty() || !sensitive_sub_headers.is_empty() {
            let store = Arc::clone(&self.store);
            let id_for_vault = id.clone();
            tokio::task::spawn_blocking(move || -> Result<(), AppError> {
                if !sensitive_headers.is_empty() {
                    store.save_sensitive_headers(&id_for_vault, &sensitive_headers)?;
                }
                if !sensitive_sub_headers.is_empty() {
                    store.save_sensitive_subtitle_headers(&id_for_vault, &sensitive_sub_headers)?;
                }
                Ok(())
            })
            .await
            .map_err(|e| AppError::InvalidArgument(format!("vault task failed: {e}")))??;
        }
        if let Err(err) = self
            .store
            .write_item_manifest(&item)
            .and_then(|()| self.store.upsert(&item))
        {
            self.delete_sensitive_headers_async(&id).await;
            return Err(err);
        }
        self.emit_event(&item, None);
        self.spawn_worker(item);

        Ok(DownloadEnqueueOutcome {
            id,
            replaced,
            local_path: media_path.to_string_lossy().into_owned(),
        })
    }

    pub async fn pause(self: &Arc<Self>, id: &str) -> Result<(), AppError> {
        let item_lock = self.item_lock(id);
        let _item_guard = item_lock.lock().await;
        let Some(item) = self.store.get(id)? else {
            return Ok(());
        };
        if item.status != DownloadStatus::Downloading && item.status != DownloadStatus::Queued {
            return Ok(());
        }
        if !self.stop_worker_and_wait(id).await {
            return Err(AppError::InvalidArgument(
                "download worker is still stopping; retry shortly".to_owned(),
            ));
        }
        let Some(latest) = self.store.get(id)? else {
            return Ok(());
        };
        if latest.status != DownloadStatus::Downloading && latest.status != DownloadStatus::Queued {
            return Ok(());
        }
        let part_len = self
            .store
            .part_path(id, &latest.meta.extension)
            .ok()
            .and_then(|p| fs::metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(latest.downloaded_bytes);
        self.store
            .update_progress(id, DownloadStatus::Paused, part_len, latest.total_bytes, None)?;
        self.speed_tracker.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        let _ = self.progress_tx.send(DownloadProgressEvent {
            id: id.to_owned(),
            status: DownloadStatus::Paused,
            downloaded_bytes: part_len,
            total_bytes: latest.total_bytes,
            speed_bytes_per_sec: None,
            error_message: None,
        });
        Ok(())
    }

    pub async fn resume(self: &Arc<Self>, id: &str) -> Result<(), AppError> {
        let item_lock = self.item_lock(id);
        let _item_guard = item_lock.lock().await;
        let Some(mut item) = self.store.get(id)? else {
            return Err(AppError::NotFound(format!("download '{id}' not found")));
        };
        if item.status == DownloadStatus::Completed || item.status == DownloadStatus::Downloading {
            return Ok(());
        }
        if !self.stop_worker_and_wait(id).await {
            return Err(AppError::InvalidArgument(
                "download worker is still stopping; retry shortly".to_owned(),
            ));
        }
        let part_len = self
            .store
            .part_path(id, &item.meta.extension)
            .ok()
            .and_then(|p| fs::metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);
        item.status = DownloadStatus::Queued;
        item.downloaded_bytes = part_len;
        item.meta.error_message = None;
        item.updated_at = current_unix_ms();
        self.store.upsert(&item)?;
        self.emit_event(&item, None);
        self.spawn_worker(item);
        Ok(())
    }

    pub async fn cancel(&self, id: &str) -> Result<(), AppError> {
        self.cancel_and_cleanup(id).await
    }

    pub async fn remove(&self, id: &str) -> Result<(), AppError> {
        self.cancel_and_cleanup(id).await
    }

    pub fn local_subtitles(&self, id: &str) -> Result<Vec<StreamSubtitle>, AppError> {
        let item_dir = self.store.item_dir(id)?;
        Ok(DownloadSubtitles::local_subtitles(&item_dir))
    }

    async fn cancel_and_cleanup(&self, id: &str) -> Result<(), AppError> {
        let item_lock = self.item_lock(id);
        let _item_guard = item_lock.lock().await;
        if !self.stop_worker_and_wait(id).await {
            return Err(AppError::InvalidArgument(
                "download worker is still stopping; retry shortly".to_owned(),
            ));
        }
        self.speed_tracker.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        DownloadSubtitles::safe_remove_download_dir(self.store.downloads_root(), id)?;
        self.store.delete(id)?;
        self.delete_sensitive_headers_async(id).await;
        let _ = self.progress_tx.send(DownloadProgressEvent {
            id: id.to_owned(),
            status: DownloadStatus::Cancelled,
            downloaded_bytes: 0,
            total_bytes: None,
            speed_bytes_per_sec: None,
            error_message: None,
        });
        Ok(())
    }

    async fn delete_sensitive_headers_async(&self, id: &str) {
        let store = Arc::clone(&self.store);
        let id_owned = id.to_owned();
        if let Err(err) = tokio::task::spawn_blocking(move || store.delete_sensitive_headers(&id_owned))
            .await
            .map_err(|e| AppError::InvalidArgument(format!("vault task failed: {e}")))
            .and_then(|r| r)
        {
            tracing::warn!(%err, id, "failed deleting download sensitive headers from vault");
        }
    }

    async fn load_request_headers(&self, item: &DownloadItem) -> Result<BTreeMap<String, String>, TransferError> {
        let mut merged = item.meta.source_headers.clone();
        let store = Arc::clone(&self.store);
        let id_owned = item.id.clone();
        let secrets = tokio::task::spawn_blocking(move || store.load_sensitive_headers(&id_owned))
            .await
            .map_err(|e| TransferError::Fatal(format!("vault task failed: {e}")))?
            .map_err(|e| TransferError::Fatal(e.to_string()))?;
        for (k, v) in secrets {
            merged.insert(k, v);
        }
        Ok(merged)
    }

    async fn stop_worker_and_wait(&self, id: &str) -> bool {
        let wait_info = {
            let guard = self.active_tasks.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(id).map(|entry| {
                entry.cancel.cancel();
                (
                    Arc::clone(&entry.done),
                    Arc::clone(&entry.finished),
                    entry.abort_handle.clone(),
                )
            })
        };
        if let Some((done, finished, abort_handle)) = wait_info {
            let waited = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let notified = done.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if finished.load(Ordering::Acquire) {
                        break;
                    }
                    notified.await;
                }
            })
            .await;
            if waited.is_err() {
                abort_handle.abort();
                let join_handle = {
                    let mut guard = self.active_tasks.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .get_mut(id)
                        .filter(|entry| Arc::ptr_eq(&entry.finished, &finished))
                        .and_then(|entry| entry.join_handle.take())
                };
                let joined_cleanly = if let Some(mut handle) = join_handle {
                    matches!(
                        tokio::time::timeout(Duration::from_secs(2), &mut handle).await,
                        Ok(_)
                    )
                } else {
                    tokio::time::timeout(Duration::from_secs(2), async {
                        loop {
                            let notified = done.notified();
                            tokio::pin!(notified);
                            notified.as_mut().enable();
                            if finished.load(Ordering::Acquire) {
                                break;
                            }
                            notified.await;
                        }
                    })
                    .await
                    .is_ok()
                };
                if joined_cleanly {
                    finished.store(true, Ordering::Release);
                    done.notify_waiters();
                    let mut guard = self.active_tasks.lock().unwrap_or_else(|e| e.into_inner());
                    if guard
                        .get(id)
                        .is_some_and(|entry| Arc::ptr_eq(&entry.finished, &finished))
                    {
                        guard.remove(id);
                    }
                    return true;
                }
                tracing::warn!(
                    id,
                    "download worker did not exit within abort grace window; deferring task removal"
                );
                return false;
            }
        }
        true
    }

    fn spawn_worker(self: &Arc<Self>, item: DownloadItem) {
        let cancel = CancellationToken::new();
        let done = Arc::new(Notify::new());
        let finished = Arc::new(AtomicBool::new(false));
        let mut guard = self.active_tasks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = guard.remove(&item.id) {
            prev.cancel.cancel();
            prev.abort_handle.abort();
        }

        let engine = Arc::clone(self);
        let worker_id = item.id.clone();
        let task_id = worker_id.clone();
        let task_cancel = cancel.clone();
        let task_done = Arc::clone(&done);
        let task_finished = Arc::clone(&finished);
        let join_handle = tokio::spawn(async move {
            let _guard = WorkerFinishGuard {
                engine: Arc::clone(&engine),
                id: task_id,
                done: task_done,
                finished: task_finished,
            };
            let permit = tokio::select! {
                _ = task_cancel.cancelled() => return,
                p = engine.limiter.acquire() => p,
            };
            if task_cancel.is_cancelled() {
                drop(permit);
                return;
            }
            let _permit = permit;
            engine.run_download(item, task_cancel).await;
        });
        let abort_handle = join_handle.abort_handle();
        guard.insert(
            worker_id,
            ActiveTaskEntry {
                cancel,
                done,
                finished,
                join_handle: Some(join_handle),
                abort_handle,
            },
        );
    }

    async fn run_download(self: &Arc<Self>, item: DownloadItem, cancel: CancellationToken) {
        if cancel.is_cancelled() {
            return;
        }
        let Ok(item_dir) = self.store.item_dir(&item.id) else {
            return;
        };
        if let Err(err) = fs::create_dir_all(&item_dir) {
            self.mark_failed(&item.id, 0, None, &err.to_string());
            return;
        }
        let Ok(part_path) = self.store.part_path(&item.id, &item.meta.extension) else {
            return;
        };
        let Ok(dest_path) = self.store.media_path(&item.id, &item.meta.extension) else {
            return;
        };

        let _ = self.store.update_progress(
            &item.id,
            DownloadStatus::Downloading,
            partial_len(&part_path),
            item.total_bytes,
            None,
        );
        let _ = self.progress_tx.send(DownloadProgressEvent {
            id: item.id.clone(),
            status: DownloadStatus::Downloading,
            downloaded_bytes: partial_len(&part_path),
            total_bytes: item.total_bytes,
            speed_bytes_per_sec: None,
            error_message: None,
        });

        let mut last_err = String::from("Download failed");
        let mut range_restarts_used = 0u32;

        for attempt in 0..self.config.max_attempts {
            if cancel.is_cancelled() {
                return;
            }
            match self
                .run_inner_retry_loop(
                    &item,
                    &part_path,
                    &cancel,
                    &mut range_restarts_used,
                )
                .await
            {
                Ok(total_bytes) => {
                    if cancel.is_cancelled() {
                        return;
                    }
                    if let Err(err) = finalize_part_file(&part_path, &dest_path) {
                        self.mark_failed(&item.id, partial_len(&part_path), total_bytes, &err.to_string());
                        return;
                    }
                    let final_size = fs::metadata(&dest_path)
                        .map(|m| m.len())
                        .ok()
                        .or(total_bytes)
                        .unwrap_or(0);
                    let final_total = total_bytes.or(Some(final_size));

                    // P1-08: bundle attached subtitles automatically on desktop completion.
                    // Hydrate vault-stored sensitive subtitle headers in memory only for this fetch.
                    let mut hydrated_subtitles = item.meta.source_subtitles.clone();
                    if !hydrated_subtitles.is_empty() {
                        let store_for_subs = Arc::clone(&self.store);
                        let id_for_subs = item.id.clone();
                        if let Ok(Ok(vault_sub_headers)) = tokio::task::spawn_blocking(move || {
                            store_for_subs.load_sensitive_subtitle_headers(&id_for_subs)
                        })
                        .await
                        {
                            for (idx, sens_map) in vault_sub_headers {
                                if let Some(sub) = hydrated_subtitles.get_mut(idx) {
                                    let entry = sub.headers.get_or_insert_with(BTreeMap::new);
                                    for (k, v) in sens_map {
                                        entry.insert(k, v);
                                    }
                                }
                            }
                        }
                    }
                    if let Err(err) = DownloadSubtitles::prepare_for_source(
                        self.store.downloads_root(),
                        &item_dir,
                        &hydrated_subtitles,
                        item.meta.is_media_server_download,
                        item.meta
                            .is_media_server_download
                            .then_some(item.meta.source_url.as_str()),
                    )
                    .await
                    {
                        tracing::warn!(%err, id = %item.id, "subtitle bundling failed on completion");
                    }
                    if cancel.is_cancelled() {
                        return;
                    }

                    let _ = self.store.update_progress(
                        &item.id,
                        DownloadStatus::Completed,
                        final_size,
                        final_total,
                        None,
                    );
                    if !cancel.is_cancelled() {
                        self.delete_sensitive_headers_async(&item.id).await;
                    }
                    self.speed_tracker.lock().unwrap_or_else(|e| e.into_inner()).remove(&item.id);
                    let _ = self.progress_tx.send(DownloadProgressEvent {
                        id: item.id.clone(),
                        status: DownloadStatus::Completed,
                        downloaded_bytes: final_size,
                        total_bytes: final_total,
                        speed_bytes_per_sec: None,
                        error_message: None,
                    });
                    return;
                }
                Err(TransferError::Cancelled) => return,
                Err(TransferError::Fatal(msg)) => {
                    self.mark_failed(&item.id, partial_len(&part_path), item.total_bytes, &msg);
                    return;
                }
                Err(TransferError::Retryable(msg)) => {
                    last_err = msg;
                    if attempt + 1 < self.config.max_attempts {
                        let delay = self.retry_delay(attempt + 1);
                        tokio::select! {
                            _ = cancel.cancelled() => return,
                            _ = tokio::time::sleep(delay) => {}
                        }
                    }
                }
            }
        }

        self.mark_failed(&item.id, partial_len(&part_path), item.total_bytes, &last_err);
    }

    async fn run_inner_retry_loop(
        &self,
        item: &DownloadItem,
        part_path: &Path,
        cancel: &CancellationToken,
        range_restarts_used: &mut u32,
    ) -> Result<Option<u64>, TransferError> {
        let mut failed_without_progress = 0u32;
        loop {
            if cancel.is_cancelled() {
                return Err(TransferError::Cancelled);
            }
            let bytes_before = partial_len(part_path);
            let res = if let Some(torrent) = &item.meta.torrent_source {
                self.transfer_from_p2p(item, torrent, part_path, cancel, range_restarts_used)
                    .await
            } else {
                let allow_private = item.meta.is_media_server_download
                    && is_media_server_download_url(&item.meta.source_url);
                let headers = self.load_request_headers(item).await?;
                self.transfer_http_to_part(
                    item,
                    &item.meta.source_url,
                    &headers,
                    allow_private,
                    part_path,
                    cancel,
                    range_restarts_used,
                )
                .await
            };
            match res {
                Ok(total) => return Ok(total),
                Err(TransferError::Cancelled) => return Err(TransferError::Cancelled),
                Err(TransferError::Fatal(msg)) => return Err(TransferError::Fatal(msg)),
                Err(TransferError::Retryable(msg)) => {
                    if partial_len(part_path) > bytes_before {
                        failed_without_progress = 0;
                    }
                    failed_without_progress += 1;
                    if failed_without_progress > self.config.max_transient_retries {
                        return Err(TransferError::Retryable(msg));
                    }
                    let delay = self.retry_delay(failed_without_progress);
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(TransferError::Cancelled),
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }
    }

    async fn transfer_from_p2p(
        &self,
        item: &DownloadItem,
        source: &DownloadTorrentSource,
        part_path: &Path,
        cancel: &CancellationToken,
        range_restarts_used: &mut u32,
    ) -> Result<Option<u64>, TransferError> {
        let Some(hook) = &self.p2p_hook else {
            return Err(TransferError::Fatal("P2P download backend unavailable".to_owned()));
        };
        let lock = self.torrent_lock(&source.info_hash);
        let _guard = tokio::select! {
            _ = cancel.cancelled() => return Err(TransferError::Cancelled),
            g = lock.lock() => g,
        };
        let stream = hook
            .open_download_stream(source)
            .await
            .map_err(|e| TransferError::Retryable(e.to_string()))?;
        let close_guard = P2pStreamCloseGuard {
            hook: Arc::clone(hook),
            stream_id: Some(stream.id.clone()),
        };
        let res = self
            .transfer_http_to_part(
                item,
                &stream.url,
                &BTreeMap::new(),
                true,
                part_path,
                cancel,
                range_restarts_used,
            )
            .await;
        close_guard.close().await;
        res
    }

    async fn transfer_http_to_part(
        &self,
        item: &DownloadItem,
        initial_url: &str,
        source_headers: &BTreeMap<String, String>,
        allow_private: bool,
        part_path: &Path,
        cancel: &CancellationToken,
        range_restarts_used: &mut u32,
    ) -> Result<Option<u64>, TransferError> {
        let mut resume_from = partial_len(part_path);
        let (mut resp, _) = self
            .send_with_safe_redirects(
                initial_url,
                source_headers,
                allow_private,
                (resume_from > 0).then_some(resume_from),
                cancel,
            )
            .await?;

        let mut status = resp.status().as_u16();
        let mismatched_206 = status == 206
            && resume_from > 0
            && parse_content_range(header_str(&resp, CONTENT_RANGE))
                .is_none_or(|cr| cr.start != resume_from);

        if resume_from > 0 && (status == 416 || mismatched_206) {
            if *range_restarts_used >= self.config.max_range_restarts {
                return Err(TransferError::Fatal(format!(
                    "exceeded maximum range restart attempts ({})",
                    self.config.max_range_restarts
                )));
            }
            *range_restarts_used += 1;
            if let Err(err) = fs::remove_file(part_path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(%err, path = %part_path.display(), "failed removing partial download before range restart");
            }
            resume_from = 0;
            let (retry_resp, _) = self
                .send_with_safe_redirects(initial_url, source_headers, allow_private, None, cancel)
                .await?;
            resp = retry_resp;
            status = resp.status().as_u16();
        }

        let fresh_range_end_exclusive = if status == 206 && resume_from == 0 {
            let Some(cr) = parse_content_range(header_str(&resp, CONTENT_RANGE)) else {
                return Err(TransferError::Fatal(
                    "server returned unusable Content-Range for full request".to_owned(),
                ));
            };
            if cr.start != 0 || cr.total.is_none() {
                return Err(TransferError::Fatal(
                    "server returned unusable byte range for full request".to_owned(),
                ));
            }
            Some(cr.end + 1)
        } else {
            None
        };

        if !(200..=299).contains(&status) {
            let msg = format!("Download failed with HTTP {status}");
            return if status == 408 || status == 429 || (500..=599).contains(&status) {
                Err(TransferError::Retryable(msg))
            } else {
                Err(TransferError::Fatal(msg))
            };
        }

        let append = status == 206 && resume_from > 0;
        let starting_bytes = if append { resume_from } else { 0 };
        let content_length = header_str(&resp, CONTENT_LENGTH)
            .and_then(|v| v.trim().parse::<u64>().ok());
        let total_bytes = resolve_total_bytes(
            starting_bytes,
            append,
            header_str(&resp, CONTENT_RANGE),
            content_length,
        );

        let mut file = if append {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(part_path)
                .await
                .map_err(|e| TransferError::Fatal(e.to_string()))?
        } else {
            tokio::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(part_path)
                .await
                .map_err(|e| TransferError::Fatal(e.to_string()))?
        };

        let mut downloaded = starting_bytes;
        let mut last_emit = Instant::now();
        self.emit_progress_sample(&item.id, DownloadStatus::Downloading, downloaded, total_bytes);

        loop {
            let chunk_opt = tokio::select! {
                _ = cancel.cancelled() => {
                    if let Err(err) = file.flush().await {
                        tracing::warn!(%err, id = %item.id, "failed flushing partial download on cancel");
                    }
                    return Err(TransferError::Cancelled);
                }
                c = resp.chunk() => c.map_err(|e| TransferError::Retryable(e.to_string()))?
            };
            let Some(chunk) = chunk_opt else {
                break;
            };
            if let Some(limit) = fresh_range_end_exclusive
                && downloaded.saturating_add(chunk.len() as u64) > limit
            {
                return Err(TransferError::Retryable(
                    "server returned more bytes than its Content-Range".to_owned(),
                ));
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| TransferError::Fatal(e.to_string()))?;
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if last_emit.elapsed() >= self.config.progress_interval {
                last_emit = Instant::now();
                self.emit_progress_sample(
                    &item.id,
                    DownloadStatus::Downloading,
                    downloaded,
                    total_bytes,
                );
            }
        }
        file.flush()
            .await
            .map_err(|e| TransferError::Fatal(e.to_string()))?;
        drop(file);

        self.emit_progress_sample(&item.id, DownloadStatus::Downloading, downloaded, total_bytes);

        if let Some(expected) = total_bytes
            && downloaded < expected
        {
            return Err(TransferError::Retryable(format!(
                "Connection closed after {downloaded} of {expected} bytes"
            )));
        }
        Ok(total_bytes)
    }

    async fn send_with_safe_redirects(
        &self,
        initial_url: &str,
        source_headers: &BTreeMap<String, String>,
        allow_private: bool,
        range_start: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<(Response, Url), TransferError> {
        let mut current = validate_url_for_ssrf(initial_url, allow_private)
            .map_err(|e| TransferError::Fatal(e.to_string()))?;
        let origin_serialization = current.origin().ascii_serialization();
        let mut current_client_allow_private = allow_private;
        let mut client: Client = shared_ssrf_http_client(allow_private)
            .map_err(|e| TransferError::Fatal(e.to_string()))?;
        let mut strip_sensitive = false;

        for _ in 0..=MAX_REDIRECT_HOPS {
            let mut headers = HeaderMap::new();
            for (k, v) in source_headers {
                if strip_sensitive && is_sensitive_header_name(k) {
                    continue;
                }
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(v),
                ) {
                    headers.insert(name, val);
                }
            }
            if let Some(start) = range_start.filter(|&n| n > 0)
                && let Ok(val) = HeaderValue::from_str(&format!("bytes={start}-"))
            {
                headers.insert(RANGE, val);
            }
            let resp = tokio::select! {
                _ = cancel.cancelled() => return Err(TransferError::Cancelled),
                r = client.get(current.clone()).headers(headers).timeout(self.config.request_timeout).send() => {
                    r.map_err(|e| TransferError::Retryable(e.to_string()))?
                }
            };
            let status = resp.status().as_u16();
            if (300..=399).contains(&status) {
                let loc = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| TransferError::Fatal("redirect missing Location header".to_owned()))?;
                let next_url = current
                    .join(loc)
                    .map_err(|e| TransferError::Fatal(format!("invalid redirect URL: {e}")))?;
                let hop_allow_private = allow_private
                    && next_url.origin().ascii_serialization() == origin_serialization;
                let validated = validate_url_for_ssrf(next_url.as_str(), hop_allow_private)
                    .map_err(|e| TransferError::Fatal(e.to_string()))?;
                if validated.origin().ascii_serialization() != origin_serialization {
                    strip_sensitive = true;
                }
                if hop_allow_private != current_client_allow_private {
                    client = shared_ssrf_http_client(hop_allow_private)
                        .map_err(|e| TransferError::Fatal(e.to_string()))?;
                    current_client_allow_private = hop_allow_private;
                }
                current = validated;
                continue;
            }
            return Ok((resp, current));
        }
        Err(TransferError::Fatal("too many redirects".to_owned()))
    }

    fn emit_event(&self, item: &DownloadItem, speed: Option<u64>) {
        let _ = self.progress_tx.send(DownloadProgressEvent {
            id: item.id.clone(),
            status: item.status,
            downloaded_bytes: item.downloaded_bytes,
            total_bytes: item.total_bytes,
            speed_bytes_per_sec: speed,
            error_message: item.meta.error_message.clone(),
        });
    }

    fn emit_progress_sample(
        &self,
        id: &str,
        status: DownloadStatus,
        downloaded: u64,
        total: Option<u64>,
    ) {
        let speed = self
            .speed_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update(id, downloaded, current_unix_ms());
        if let Err(err) = self.store.update_progress(id, status, downloaded, total, None) {
            tracing::warn!(%err, id, "failed updating download progress");
        }
        let _ = self.progress_tx.send(DownloadProgressEvent {
            id: id.to_owned(),
            status,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bytes_per_sec: speed,
            error_message: None,
        });
    }

    fn mark_failed(&self, id: &str, downloaded: u64, total: Option<u64>, msg: &str) {
        let _ = self
            .store
            .update_progress(id, DownloadStatus::Failed, downloaded, total, Some(msg));
        self.speed_tracker.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        let _ = self.progress_tx.send(DownloadProgressEvent {
            id: id.to_owned(),
            status: DownloadStatus::Failed,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bytes_per_sec: None,
            error_message: Some(msg.to_owned()),
        });
    }

    fn retry_delay(&self, failed_attempts: u32) -> Duration {
        let shift = failed_attempts.clamp(1, 5) - 1;
        let mult = 1u32 << shift;
        self.config
            .retry_base_delay
            .saturating_mul(mult)
            .min(MAX_RETRY_DELAY)
    }

    fn enqueue_lock(&self, logical_key: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.enqueue_locks.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, v| Arc::strong_count(v) > 1);
        Arc::clone(
            guard
                .entry(logical_key.to_owned())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn item_lock(&self, id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.item_locks.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, v| Arc::strong_count(v) > 1);
        Arc::clone(
            guard
                .entry(id.to_owned())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn torrent_lock(&self, info_hash: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.torrent_locks.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, v| Arc::strong_count(v) > 1);
        Arc::clone(
            guard
                .entry(info_hash.to_ascii_lowercase())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    /// Exposes safe root containment check for callers verifying external paths.
    pub fn ensure_item_path_safe(&self, item_dir: &Path) -> Result<(), AppError> {
        ensure_safe_within_root(self.store.downloads_root(), item_dir)
    }
}

struct P2pStreamCloseGuard {
    hook: Arc<dyn P2pDownloadHook>,
    stream_id: Option<String>,
}

impl P2pStreamCloseGuard {
    async fn close(mut self) {
        if let Some(id) = self.stream_id.take() {
            self.hook.close_download_stream(&id).await;
        }
    }
}

impl Drop for P2pStreamCloseGuard {
    fn drop(&mut self) {
        if let Some(id) = self.stream_id.take() {
            let hook = Arc::clone(&self.hook);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    hook.close_download_stream(&id).await;
                });
            } else {
                tracing::warn!(
                    stream_id = %id,
                    "dropped P2P download stream guard without active Tokio runtime"
                );
            }
        }
    }
}

struct WorkerFinishGuard {
    engine: Arc<DownloadEngine>,
    id: String,
    done: Arc<Notify>,
    finished: Arc<AtomicBool>,
}

impl Drop for WorkerFinishGuard {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Release);
        self.done.notify_waiters();
        if let Ok(mut guard) = self.engine.active_tasks.lock()
            && guard
                .get(&self.id)
                .is_some_and(|entry| Arc::ptr_eq(&entry.finished, &self.finished))
        {
            guard.remove(&self.id);
        }
    }
}

enum TransferError {
    Cancelled,
    Retryable(String),
    Fatal(String),
}

fn partial_len(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn finalize_part_file(part_path: &PathBuf, dest_path: &PathBuf) -> Result<(), AppError> {
    if dest_path.exists()
        && let Err(err) = fs::remove_file(dest_path)
    {
        tracing::warn!(%err, path = %dest_path.display(), "failed removing existing destination file");
    }
    if fs::rename(part_path, dest_path).is_err() {
        fs::copy(part_path, dest_path)?;
        if let Err(err) = fs::remove_file(part_path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%err, path = %part_path.display(), "failed removing partial file after copy");
        }
    }
    Ok(())
}

fn header_str<'a>(resp: &'a Response, name: reqwest::header::HeaderName) -> Option<&'a str> {
    resp.headers().get(name).and_then(|v| v.to_str().ok())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
    pub total: Option<u64>,
}

pub fn parse_content_range(header_value: Option<&str>) -> Option<ContentRange> {
    let raw = header_value?.trim();
    let rest = raw
        .get(..6)
        .filter(|p| p.eq_ignore_ascii_case("bytes "))
        .and_then(|_| raw.get(6..))?;
    let (range_part, total_part) = rest.split_once('/')?;
    let (start_s, end_s) = range_part.split_once('-')?;
    let start: u64 = start_s.trim().parse().ok()?;
    let end: u64 = end_s.trim().parse().ok()?;
    let total = if total_part.trim() == "*" {
        None
    } else {
        Some(total_part.trim().parse::<u64>().ok()?)
    };
    if end < start || total.is_some_and(|t| end >= t) {
        return None;
    }
    Some(ContentRange { start, end, total })
}

fn resolve_total_bytes(
    starting_bytes: u64,
    is_partial_resume: bool,
    content_range: Option<&str>,
    content_length: Option<u64>,
) -> Option<u64> {
    if let Some(cr) = parse_content_range(content_range)
        && let Some(total) = cr.total
        && total > 0
    {
        return Some(total);
    }
    let len = content_length.filter(|&n| n > 0)?;
    if is_partial_resume && starting_bytes > 0 {
        Some(starting_bytes.saturating_add(len))
    } else {
        Some(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RecordingP2pHook {
        closed: Arc<Mutex<Vec<String>>>,
        notify: Arc<Notify>,
    }

    impl P2pDownloadHook for RecordingP2pHook {
        fn open_download_stream<'a>(
            &'a self,
            _source: &'a DownloadTorrentSource,
        ) -> Pin<Box<dyn Future<Output = Result<P2pDownloadStream, AppError>> + Send + 'a>> {
            Box::pin(async {
                Ok(P2pDownloadStream {
                    id: "s-1".to_owned(),
                    url: "http://127.0.0.1/s-1".to_owned(),
                })
            })
        }

        fn close_download_stream<'a>(
            &'a self,
            stream_id: &'a str,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            let id = stream_id.to_owned();
            let closed = Arc::clone(&self.closed);
            let notify = Arc::clone(&self.notify);
            Box::pin(async move {
                closed.lock().unwrap().push(id);
                notify.notify_waiters();
            })
        }
    }

    #[tokio::test]
    async fn p2p_stream_close_guard_closes_on_drop_and_only_once_on_explicit_close() {
        let closed = Arc::new(Mutex::new(Vec::new()));
        let notify = Arc::new(Notify::new());
        let hook: Arc<dyn P2pDownloadHook> = Arc::new(RecordingP2pHook {
            closed: Arc::clone(&closed),
            notify: Arc::clone(&notify),
        });

        let g_drop = P2pStreamCloseGuard {
            hook: Arc::clone(&hook),
            stream_id: Some("aborted-stream".to_owned()),
        };
        drop(g_drop);
        tokio::time::timeout(Duration::from_secs(2), notify.notified())
            .await
            .expect("drop guard should spawn close");
        assert_eq!(*closed.lock().unwrap(), vec!["aborted-stream"]);

        let g_explicit = P2pStreamCloseGuard {
            hook,
            stream_id: Some("normal-stream".to_owned()),
        };
        g_explicit.close().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            *closed.lock().unwrap(),
            vec!["aborted-stream", "normal-stream"]
        );
    }
}
