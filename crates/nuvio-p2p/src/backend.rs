use std::collections::{HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::thread::JoinHandle as ThreadJoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, Notify, oneshot};
use tracing::{debug, info, warn};

use crate::abi::{
    NuvioEngineHandle, NuvioEngineLibrary, unexpected_stream_stop_error, unexpected_torrent_error,
};
use crate::config::{
    METADATA_TIMEOUT, PLAYBACK_METADATA_TIMEOUT, P2pEngineConfigKey, P2pSettings,
    SAMPLE_LOG_INTERVAL, auto_memory_storage_capacity_bytes, build_engine_config,
    migrate_nested_payload_directory,
};
use crate::error::P2pError;
use crate::magnet::{build_magnet_uri_with_defaults, canonical_info_hash};
use crate::models::{
    P2pCacheClearResult, P2pEvent, P2pEventType, P2pOpenProgress, P2pStatsSnapshot, P2pStatus,
    P2pStreamHandle, P2pStreamMode, P2pStreamRequest, P2pStreamingState,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Swappable P2P streaming backend contract (primary: `nuvio_engine` v0.1.9;
/// contingency: `librqbit`).
pub trait P2pBackend: Send + Sync {
    fn status(&self) -> BoxFuture<'_, Result<P2pStatus, P2pError>>;
    fn open_stream(
        &self,
        request: P2pStreamRequest,
    ) -> BoxFuture<'_, Result<P2pStreamHandle, P2pError>>;
    fn open_download_stream(
        &self,
        request: P2pStreamRequest,
    ) -> BoxFuture<'_, Result<P2pStreamHandle, P2pError>>;
    fn poll_stats(&self, stream_id: &str) -> BoxFuture<'_, Result<P2pStatsSnapshot, P2pError>>;
    fn close_session(&self, stream_id: &str) -> BoxFuture<'_, Result<(), P2pError>>;
    fn reclaim_disk_cache(
        &self,
        target_bytes: u64,
    ) -> BoxFuture<'_, Result<P2pCacheClearResult, P2pError>>;
    fn shutdown(&self) -> BoxFuture<'_, Result<(), P2pError>>;
    fn cancel_pending_playback_open(&self) {}
    fn poll_open_progress(&self) -> BoxFuture<'_, Option<P2pOpenProgress>> {
        Box::pin(async { None })
    }
}

const EVENT_POLL_IDLE_SLEEP: Duration = Duration::from_millis(15);
const UNKNOWN_TORRENT_ERROR: &str = "Unknown torrent error";

struct StreamEntry {
    torrent_id: String,
    payload_download_baseline: u64,
    state: P2pStreamingState,
}

struct PendingCommand {
    expected: P2pEventType,
    tx: oneshot::Sender<Result<P2pEvent, P2pError>>,
}

struct EventPumpHandle {
    stop: Arc<AtomicBool>,
    thread: ThreadJoinHandle<()>,
}

struct PendingOpenInfo {
    open_gen: u64,
    info_hash: String,
    phase: &'static str,
    started_at: Instant,
}

struct PendingOpenGuard {
    state: Arc<StdMutex<BackendState>>,
    open_gen: u64,
}

impl PendingOpenGuard {
    fn set_phase(&self, phase: &'static str) {
        if let Ok(mut st) = self.state.lock()
            && let Some(info) = st.pending_playback_open.as_mut()
            && info.open_gen == self.open_gen
        {
            info.phase = phase;
        }
    }
}

impl Drop for PendingOpenGuard {
    fn drop(&mut self) {
        if let Ok(mut st) = self.state.lock()
            && st
                .pending_playback_open
                .as_ref()
                .is_some_and(|info| info.open_gen == self.open_gen)
        {
            st.pending_playback_open = None;
        }
    }
}

struct BackendState {
    library: Option<Arc<NuvioEngineLibrary>>,
    engine: Option<Arc<NuvioEngineHandle>>,
    config_key: Option<P2pEngineConfigKey>,
    event_pump: Option<EventPumpHandle>,
    active_playback_stream_id: Option<String>,
    pending_playback_open: Option<PendingOpenInfo>,
    download_stream_ids: HashSet<String>,
    streams: HashMap<String, StreamEntry>,
    pending_commands: Arc<StdMutex<HashMap<u64, PendingCommand>>>,
}

/// Primary `P2pBackend` implementation backed directly by `nuvio_engine` v0.1.9 via `libloading`.
pub struct NuvioEngineBackend {
    data_dir: PathBuf,
    cache_dir: PathBuf,
    explicit_library_path: Option<PathBuf>,
    settings: StdMutex<P2pSettings>,
    lifecycle_lock: Mutex<()>,
    playback_open_gen: Arc<AtomicU64>,
    playback_open_notify: Arc<Notify>,
    state: Arc<StdMutex<BackendState>>,
}

impl NuvioEngineBackend {
    pub fn new(data_dir: PathBuf, cache_dir: PathBuf, settings: P2pSettings) -> Self {
        Self {
            data_dir,
            cache_dir,
            explicit_library_path: None,
            settings: StdMutex::new(settings),
            lifecycle_lock: Mutex::new(()),
            playback_open_gen: Arc::new(AtomicU64::new(0)),
            playback_open_notify: Arc::new(Notify::new()),
            state: Arc::new(StdMutex::new(BackendState {
                library: None,
                engine: None,
                config_key: None,
                event_pump: None,
                active_playback_stream_id: None,
                pending_playback_open: None,
                download_stream_ids: HashSet::new(),
                streams: HashMap::new(),
                pending_commands: Arc::new(StdMutex::new(HashMap::new())),
            })),
        }
    }

    fn cancel_playback_open_inner(&self) {
        self.playback_open_gen.fetch_add(1, Ordering::AcqRel);
        self.playback_open_notify.notify_waiters();
    }

    pub fn with_library_path(mut self, path: PathBuf) -> Self {
        self.explicit_library_path = Some(path);
        self
    }

    pub fn update_settings(&self, settings: P2pSettings) {
        if let Ok(mut guard) = self.settings.lock() {
            *guard = settings;
        }
    }

    fn current_settings(&self) -> P2pSettings {
        self.settings
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn resolve_library(&self) -> Result<Arc<NuvioEngineLibrary>, P2pError> {
        if let Some(existing) = self.state.lock().ok().and_then(|s| s.library.clone()) {
            return Ok(existing);
        }
        let loaded = match self.explicit_library_path.as_deref() {
            Some(path) => NuvioEngineLibrary::load_from_path(path)?,
            None => NuvioEngineLibrary::load_default(Some(&self.data_dir))?,
        };
        if let Ok(mut st) = self.state.lock() {
            st.library = Some(Arc::clone(&loaded));
        }
        Ok(loaded)
    }

    async fn ensure_engine(&self) -> Result<Arc<NuvioEngineHandle>, P2pError> {
        let settings = self.current_settings();
        let key = settings.config_key();

        let reuse = {
            let st = self.state.lock().map_err(poison_err)?;
            if st.config_key == Some(key) || !st.download_stream_ids.is_empty() {
                st.engine.clone()
            } else {
                None
            }
        };
        if let Some(engine) = reuse {
            return Ok(engine);
        }

        self.teardown_engine_locked().await;
        let library = self.resolve_library()?;

        let mem_bytes = auto_memory_storage_capacity_bytes();
        let engine_cfg = build_engine_config(&self.data_dir, &self.cache_dir, &settings, mem_bytes);
        fs::create_dir_all(&engine_cfg.data_directory)?;
        fs::create_dir_all(&engine_cfg.cache_directory)?;
        migrate_nested_payload_directory(&engine_cfg.cache_directory)?;

        let library_for_create = Arc::clone(&library);
        let engine_cfg_for_create = engine_cfg.clone();
        let handle = Arc::new(
            tokio::task::spawn_blocking(move || library_for_create.create_engine(&engine_cfg_for_create))
                .await
                .map_err(|e| P2pError::Native {
                    code: -1,
                    message: format!("nuvio_engine create task failed: {e}"),
                })??,
        );
        info!(
            version = %library.engine_version(),
            backend = %library.backend_version(),
            storage = ?engine_cfg.storage_mode,
            profile = %engine_cfg.torrent_profile.as_str(),
            "Initialized nuvio_engine instance"
        );

        let pending = self.state.lock().map_err(poison_err)?.pending_commands.clone();
        let state_ref = Arc::clone(&self.state);
        let pump_handle = Arc::clone(&handle);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let pump_thread = std::thread::Builder::new()
            .name("nuvio-p2p-events".to_owned())
            .spawn(move || {
                run_event_pump(pump_handle, state_ref, pending, stop_bg);
            })
            .map_err(|e| {
                handle.shutdown();
                P2pError::Native {
                    code: -1,
                    message: format!("failed to spawn nuvio_engine event thread: {e}"),
                }
            })?;

        {
            let mut st = self.state.lock().map_err(poison_err)?;
            st.engine = Some(Arc::clone(&handle));
            st.config_key = Some(key);
            st.event_pump = Some(EventPumpHandle {
                stop,
                thread: pump_thread,
            });
        }
        Ok(handle)
    }

    async fn send_and_await_command<F>(
        &self,
        expected: P2pEventType,
        timeout: Duration,
        invoke: F,
    ) -> Result<P2pEvent, P2pError>
    where
        F: FnOnce() -> Result<u64, P2pError> + Send + 'static,
    {
        self.send_and_await_command_cancellable(expected, timeout, None, invoke)
            .await
    }

    async fn send_and_await_command_cancellable<F>(
        &self,
        expected: P2pEventType,
        timeout: Duration,
        cancel_gen: Option<u64>,
        invoke: F,
    ) -> Result<P2pEvent, P2pError>
    where
        F: FnOnce() -> Result<u64, P2pError> + Send + 'static,
    {
        if let Some(expected_gen) = cancel_gen
            && self.playback_open_gen.load(Ordering::Acquire) != expected_gen
        {
            return Err(P2pError::Cancelled);
        }
        let (tx, rx) = oneshot::channel();
        let pending = self.state.lock().map_err(poison_err)?.pending_commands.clone();
        let pending_bg = Arc::clone(&pending);
        // Run blocking C FFI on Tokio's blocking pool while keeping `(request_id, tx)` registration
        // atomic with command submission so the dedicated event thread cannot drop an early event.
        let request_id = tokio::task::spawn_blocking(move || {
            let mut map = pending_bg.lock().map_err(poison_err)?;
            let req_id = invoke()?;
            map.insert(req_id, PendingCommand { expected, tx });
            Ok::<u64, P2pError>(req_id)
        })
        .await
        .map_err(|e| P2pError::Native {
            code: -1,
            message: format!("command dispatch task failed: {e}"),
        })??;

        let cancel_result = match cancel_gen {
            Some(expected_gen) => {
                tokio::select! {
                    res = rx => CommandWait::Resolved(res),
                    _ = tokio::time::sleep(timeout) => CommandWait::TimedOut,
                    _ = wait_playback_open_cancelled(
                        &self.playback_open_gen,
                        expected_gen,
                        &self.playback_open_notify,
                    ) => CommandWait::Cancelled,
                }
            }
            None => match tokio::time::timeout(timeout, rx).await {
                Ok(res) => CommandWait::Resolved(res),
                Err(_) => CommandWait::TimedOut,
            },
        };

        match cancel_result {
            CommandWait::Resolved(Ok(result)) => result,
            CommandWait::Resolved(Err(_)) => Err(P2pError::Native {
                code: -1,
                message: "command event channel closed".to_owned(),
            }),
            CommandWait::TimedOut => {
                if let Ok(mut map) = pending.lock() {
                    map.remove(&request_id);
                }
                Err(P2pError::MetadataTimeout)
            }
            CommandWait::Cancelled => {
                if let Ok(mut map) = pending.lock() {
                    map.remove(&request_id);
                }
                Err(P2pError::Cancelled)
            }
        }
    }

    /// Returns the loopback URL of the active playback stream, if any.
    pub async fn active_playback_stream_url(&self) -> Option<String> {
        let st = self.state.lock().ok()?;
        let active_id = st.active_playback_stream_id.as_deref()?;
        match &st.streams.get(active_id)?.state {
            P2pStreamingState::Streaming { local_url } => Some(local_url.clone()),
            _ => None,
        }
    }

    fn is_torrent_referenced(&self, torrent_id: &str) -> bool {
        let tid = torrent_id.trim();
        if tid.is_empty() {
            return false;
        }
        // Fail closed (skip destructive removal) if state lock is poisoned.
        self.state.lock().map_or(true, |st| {
            st.streams
                .values()
                .any(|e| e.torrent_id.eq_ignore_ascii_case(tid))
        })
    }

    async fn remove_torrent_if_unreferenced(
        &self,
        engine: &Arc<NuvioEngineHandle>,
        torrent_id: &str,
    ) {
        if self.is_torrent_referenced(torrent_id) {
            debug!(
                torrent_id,
                "Skipping torrent removal during error cleanup; another stream still references it"
            );
            return;
        }
        Self::remove_torrent_blocking(engine, torrent_id).await;
    }

    async fn remove_torrent_blocking(engine: &Arc<NuvioEngineHandle>, torrent_id: &str) {
        let engine_rm = Arc::clone(engine);
        let tid_rm = torrent_id.to_owned();
        if let Ok(Err(err)) = tokio::task::spawn_blocking(move || engine_rm.remove_torrent(&tid_rm)).await {
            debug!(torrent_id, error = %err, "Failed removing torrent during cleanup");
        }
    }

    async fn open_with_mode(
        &self,
        request: P2pStreamRequest,
        mode: P2pStreamMode,
    ) -> Result<P2pStreamHandle, P2pError> {
        let canonical_hash = canonical_info_hash(&request.info_hash)?;
        let magnet_uri = build_magnet_uri_with_defaults(&canonical_hash, &request.trackers)?;

        let cancel_gen = if mode == P2pStreamMode::Streaming {
            // Pre-empt any previous in-flight playback open before waiting on `lifecycle_lock`.
            let next_gen = self.playback_open_gen.fetch_add(1, Ordering::AcqRel) + 1;
            self.playback_open_notify.notify_waiters();
            Some(next_gen)
        } else {
            None
        };

        let _guard = match cancel_gen {
            Some(expected_gen) => {
                tokio::select! {
                    guard = self.lifecycle_lock.lock() => guard,
                    _ = wait_playback_open_cancelled(
                        &self.playback_open_gen,
                        expected_gen,
                        &self.playback_open_notify,
                    ) => return Err(P2pError::Cancelled),
                }
            }
            None => self.lifecycle_lock.lock().await,
        };

        let open_guard = if let Some(expected_gen) = cancel_gen {
            if self.playback_open_gen.load(Ordering::Acquire) != expected_gen {
                return Err(P2pError::Cancelled);
            }
            {
                let mut st = self.state.lock().map_err(poison_err)?;
                st.pending_playback_open = Some(PendingOpenInfo {
                    open_gen: expected_gen,
                    info_hash: canonical_hash.clone(),
                    phase: "starting_engine",
                    started_at: Instant::now(),
                });
            }
            Some(PendingOpenGuard {
                state: Arc::clone(&self.state),
                open_gen: expected_gen,
            })
        } else {
            None
        };

        let engine = self.ensure_engine().await?;

        if let Some(expected_gen) = cancel_gen
            && self.playback_open_gen.load(Ordering::Acquire) != expected_gen
        {
            return Err(P2pError::Cancelled);
        }

        if mode == P2pStreamMode::Streaming {
            let prev = self
                .state
                .lock()
                .map_err(poison_err)?
                .active_playback_stream_id
                .take();
            if let Some(prev_id) = prev {
                let _ = self.stop_stream_locked(&engine, &prev_id).await;
            }
        }

        if let Some(guard) = open_guard.as_ref() {
            guard.set_phase("fetching_metadata");
        }

        let engine_stats = Arc::clone(&engine);
        let baseline = tokio::task::spawn_blocking(move || engine_stats.stats())
            .await
            .ok()
            .and_then(Result::ok)
            .map(|s| s.total_payload_download_bytes)
            .unwrap_or(0);

        let command_timeout = match mode {
            P2pStreamMode::Streaming => PLAYBACK_METADATA_TIMEOUT,
            P2pStreamMode::Download => METADATA_TIMEOUT,
        };

        // Always wait for `TorrentMetadataReady` (`add_magnet` emits `TorrentAdded` first;
        // live/warm re-adds return `TorrentMetadataReady` immediately and merge fresh trackers).
        let engine_add = Arc::clone(&engine);
        let magnet_add = magnet_uri.clone();
        let ev = match self
            .send_and_await_command_cancellable(
                P2pEventType::TorrentMetadataReady,
                command_timeout,
                cancel_gen,
                move || engine_add.add_magnet(&magnet_add),
            )
            .await
        {
            Ok(ev) => ev,
            Err(err @ (P2pError::MetadataTimeout | P2pError::Cancelled)) => {
                self.remove_torrent_if_unreferenced(&engine, &canonical_hash)
                    .await;
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        let torrent_id = if ev.torrent_id.is_empty() {
            canonical_hash
        } else {
            ev.torrent_id
        };

        if let Some(guard) = open_guard.as_ref() {
            guard.set_phase("preparing_stream");
        }

        let engine_prep = Arc::clone(&engine);
        let tid_prep = torrent_id.clone();
        let file_idx = request.file_idx;
        let filename_prep = request.filename.clone();
        let prepared = match self
            .send_and_await_command_cancellable(
                P2pEventType::StreamPrepared,
                command_timeout,
                cancel_gen,
                move || {
                    engine_prep.prepare_stream(
                        &tid_prep,
                        file_idx,
                        filename_prep.as_deref(),
                        mode,
                    )
                },
            )
            .await
        {
            Ok(ev) => ev,
            Err(err) => {
                self.remove_torrent_if_unreferenced(&engine, &torrent_id)
                    .await;
                return Err(err);
            }
        };
        let stream_id = prepared.stream_id;
        let stream_url = prepared.stream_url;
        if stream_id.is_empty() || stream_url.is_empty() {
            if !stream_id.is_empty() {
                let engine_stop = Arc::clone(&engine);
                let sid_stop = stream_id.clone();
                let _ = tokio::task::spawn_blocking(move || engine_stop.stop_stream(&sid_stop)).await;
            }
            self.remove_torrent_if_unreferenced(&engine, &torrent_id)
                .await;
            return Err(P2pError::Native {
                code: -1,
                message: "StreamPrepared event returned empty stream id or URL".to_owned(),
            });
        }

        let insert_res = self.state.lock().map_err(poison_err).map(|mut st| {
            st.streams.insert(
                stream_id.clone(),
                StreamEntry {
                    torrent_id: torrent_id.clone(),
                    payload_download_baseline: baseline,
                    state: P2pStreamingState::Streaming {
                        local_url: stream_url.clone(),
                    },
                },
            );
            match mode {
                P2pStreamMode::Streaming => {
                    st.active_playback_stream_id = Some(stream_id.clone());
                }
                P2pStreamMode::Download => {
                    st.download_stream_ids.insert(stream_id.clone());
                }
            }
        });
        if let Err(err) = insert_res {
            let engine_stop = Arc::clone(&engine);
            let sid_stop = stream_id.clone();
            let _ = tokio::task::spawn_blocking(move || engine_stop.stop_stream(&sid_stop)).await;
            self.remove_torrent_if_unreferenced(&engine, &torrent_id)
                .await;
            return Err(err);
        }

        Ok(P2pStreamHandle {
            stream_id,
            torrent_id,
            url: stream_url,
            file_index: prepared.file_index,
            file_size: prepared.file_size,
            mode,
        })
    }

    async fn stop_stream_locked(
        &self,
        engine: &Arc<NuvioEngineHandle>,
        stream_id: &str,
    ) -> Result<(), P2pError> {
        {
            let mut st = self.state.lock().map_err(poison_err)?;
            st.streams.remove(stream_id);
            st.download_stream_ids.remove(stream_id);
            if st.active_playback_stream_id.as_deref() == Some(stream_id) {
                st.active_playback_stream_id = None;
            }
        }
        let engine_stop = Arc::clone(engine);
        let sid_stop = stream_id.to_owned();
        match self
            .send_and_await_command(P2pEventType::StreamStopped, Duration::from_secs(5), move || {
                engine_stop.stop_stream(&sid_stop)
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(P2pError::MetadataTimeout) => Ok(()),
            Err(err) => {
                warn!(stream_id, error = %err, "Failed stopping nuvio_engine stream");
                Err(err)
            }
        }
    }

    async fn teardown_engine_locked(&self) {
        self.cancel_playback_open_inner();
        let (pump, engine, pending) = {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            st.config_key = None;
            st.active_playback_stream_id = None;
            st.pending_playback_open = None;
            st.download_stream_ids.clear();
            st.streams.clear();
            (st.event_pump.take(), st.engine.take(), st.pending_commands.clone())
        };
        if let Some(pump) = pump {
            pump.stop.store(true, Ordering::Release);
            let _ = tokio::task::spawn_blocking(move || {
                let _ = pump.thread.join();
            })
            .await;
        }
        if let Ok(mut map) = pending.lock() {
            for (_, entry) in map.drain() {
                let _ = entry.tx.send(Err(P2pError::Native {
                    code: -1,
                    message: "engine shut down".to_owned(),
                }));
            }
        }
        if let Some(handle) = engine {
            let _ = tokio::task::spawn_blocking(move || handle.shutdown()).await;
        }
    }
}

impl Drop for NuvioEngineBackend {
    fn drop(&mut self) {
        self.cancel_playback_open_inner();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending_playback_open = None;
        let pump = guard.event_pump.take();
        let pending = guard.pending_commands.clone();
        let handle = guard.engine.take();
        drop(guard);

        if let Some(pump) = pump.as_ref() {
            pump.stop.store(true, Ordering::Release);
        }
        let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
        for (_, entry) in map.drain() {
            let _ = entry.tx.send(Err(P2pError::Native {
                code: -1,
                message: "engine dropped".to_owned(),
            }));
        }
        drop(map);

        if pump.is_some() || handle.is_some() {
            let teardown = move || {
                if let Some(pump) = pump {
                    let _ = pump.thread.join();
                }
                if let Some(handle) = handle {
                    handle.shutdown();
                }
            };
            if tokio::runtime::Handle::try_current().is_ok() {
                if let Err(err) = std::thread::Builder::new()
                    .name("nuvio-p2p-drop".to_owned())
                    .spawn(teardown)
                {
                    warn!("failed to spawn nuvio-p2p-drop thread: {err}");
                }
            } else {
                teardown();
            }
        }
    }
}

impl P2pBackend for NuvioEngineBackend {
    fn status(&self) -> BoxFuture<'_, Result<P2pStatus, P2pError>> {
        Box::pin(async move {
            let candidate_path = self
                .explicit_library_path
                .clone()
                .filter(|p| p.is_file())
                .or_else(|| NuvioEngineLibrary::resolve_path(Some(&self.data_dir)));

            let (library, engine) = {
                let st = self.state.lock().map_err(poison_err)?;
                (st.library.clone(), st.engine.clone())
            };

            let installed = candidate_path.is_some() || library.is_some();
            let stats = match engine {
                Some(e) => tokio::task::spawn_blocking(move || e.stats().ok())
                    .await
                    .ok()
                    .flatten(),
                None => None,
            };

            Ok(P2pStatus {
                installed,
                loaded: library.is_some(),
                engine_path: library
                    .as_ref()
                    .map(|l| l.path().to_path_buf())
                    .or(candidate_path),
                api_version: library.as_ref().map(|l| l.api_version()),
                engine_version: library.as_ref().map(|l| l.engine_version().to_owned()),
                backend_version: library.as_ref().map(|l| l.backend_version().to_owned()),
                active_torrents: stats.as_ref().map_or(0, |s| s.active_torrents),
                active_streams: stats.as_ref().map_or(0, |s| s.active_streams),
                disk_cache_used_bytes: stats.as_ref().map_or(0, |s| s.disk_cache_used_bytes),
                disk_cache_protected_bytes: stats
                    .as_ref()
                    .map_or(0, |s| s.disk_cache_protected_bytes),
            })
        })
    }

    fn open_stream(
        &self,
        request: P2pStreamRequest,
    ) -> BoxFuture<'_, Result<P2pStreamHandle, P2pError>> {
        Box::pin(self.open_with_mode(request, P2pStreamMode::Streaming))
    }

    fn open_download_stream(
        &self,
        request: P2pStreamRequest,
    ) -> BoxFuture<'_, Result<P2pStreamHandle, P2pError>> {
        Box::pin(self.open_with_mode(request, P2pStreamMode::Download))
    }

    fn poll_stats(&self, stream_id: &str) -> BoxFuture<'_, Result<P2pStatsSnapshot, P2pError>> {
        let stream_id = stream_id.to_owned();
        Box::pin(async move {
            let (engine, baseline, state) = {
                let st = self.state.lock().map_err(poison_err)?;
                let entry = st
                    .streams
                    .get(&stream_id)
                    .ok_or_else(|| P2pError::NotFound(format!("unknown stream '{stream_id}'")))?;
                let engine = st.engine.clone().ok_or_else(|| P2pError::Native {
                    code: -1,
                    message: "nuvio_engine not running".to_owned(),
                })?;
                (engine, entry.payload_download_baseline, entry.state.clone())
            };

            let engine_bg = Arc::clone(&engine);
            let sid_bg = stream_id.clone();
            let (agg, stream) = tokio::task::spawn_blocking(move || {
                let agg = engine_bg.stats()?;
                let stream = engine_bg.stream_stats(&sid_bg)?;
                Ok::<_, P2pError>((agg, stream))
            })
            .await
            .map_err(|e| P2pError::Native {
                code: -1,
                message: format!("stats poll task failed: {e}"),
            })??;
            Ok(P2pStatsSnapshot::from_engine_and_stream(
                &agg, &stream, baseline, state,
            ))
        })
    }

    fn close_session(&self, stream_id: &str) -> BoxFuture<'_, Result<(), P2pError>> {
        let stream_id = stream_id.to_owned();
        Box::pin(async move {
            let _guard = self.lifecycle_lock.lock().await;
            let engine = self.state.lock().map_err(poison_err)?.engine.clone();
            let Some(engine) = engine else {
                return Ok(());
            };
            let _ = self.stop_stream_locked(&engine, &stream_id).await;
            let should_close = {
                let st = self.state.lock().map_err(poison_err)?;
                st.active_playback_stream_id.is_none() && st.download_stream_ids.is_empty()
            };
            if should_close {
                self.teardown_engine_locked().await;
            }
            Ok(())
        })
    }

    fn reclaim_disk_cache(
        &self,
        target_bytes: u64,
    ) -> BoxFuture<'_, Result<P2pCacheClearResult, P2pError>> {
        Box::pin(async move {
            let _guard = self.lifecycle_lock.lock().await;
            {
                let st = self.state.lock().map_err(poison_err)?;
                if st.active_playback_stream_id.is_some() {
                    return Err(P2pError::ActiveSession(
                        "Torrent cache cannot be cleared during active playback".to_owned(),
                    ));
                }
                if !st.download_stream_ids.is_empty() {
                    return Err(P2pError::ActiveSession(
                        "Torrent cache cannot be cleared while torrents are downloading".to_owned(),
                    ));
                }
            }

            let engine = self.ensure_engine().await?;
            let engine_before = Arc::clone(&engine);
            let before = tokio::task::spawn_blocking(move || engine_before.stats())
                .await
                .map_err(|e| P2pError::Native {
                    code: -1,
                    message: format!("stats task failed: {e}"),
                })??;
            let engine_reclaim = Arc::clone(&engine);
            let _ = self
                .send_and_await_command(
                    P2pEventType::DiskCacheReclaimed,
                    Duration::from_secs(15),
                    move || engine_reclaim.reclaim_disk_cache(target_bytes),
                )
                .await?;
            tokio::time::sleep(SAMPLE_LOG_INTERVAL + Duration::from_millis(100)).await;
            let engine_after = Arc::clone(&engine);
            let after = tokio::task::spawn_blocking(move || engine_after.stats())
                .await
                .map_err(|e| P2pError::Native {
                    code: -1,
                    message: format!("stats task failed: {e}"),
                })??;

            Ok(P2pCacheClearResult {
                reclaimed_bytes: after
                    .disk_cache_reclaimed_bytes
                    .saturating_sub(before.disk_cache_reclaimed_bytes),
                remaining_bytes: after.disk_cache_used_bytes,
                protected_bytes: after.disk_cache_protected_bytes,
            })
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, Result<(), P2pError>> {
        Box::pin(async move {
            let _guard = self.lifecycle_lock.lock().await;
            let has_downloads = {
                let st = self.state.lock().map_err(poison_err)?;
                !st.download_stream_ids.is_empty()
            };
            if has_downloads {
                let playback_and_engine = {
                    let st = self.state.lock().map_err(poison_err)?;
                    (st.active_playback_stream_id.clone(), st.engine.clone())
                };
                if let (Some(pid), Some(engine)) = playback_and_engine {
                    let _ = self.stop_stream_locked(&engine, &pid).await;
                }
                return Ok(());
            }
            self.teardown_engine_locked().await;
            Ok(())
        })
    }

    fn cancel_pending_playback_open(&self) {
        self.cancel_playback_open_inner();
    }

    fn poll_open_progress(&self) -> BoxFuture<'_, Option<P2pOpenProgress>> {
        Box::pin(async move {
            let (info_hash, phase, elapsed_ms, engine) = {
                let st = self.state.lock().ok()?;
                let info = st.pending_playback_open.as_ref()?;
                (
                    info.info_hash.clone(),
                    info.phase.to_owned(),
                    info.started_at.elapsed().as_millis() as u64,
                    st.engine.clone(),
                )
            };
            let stats = match engine {
                Some(e) => tokio::task::spawn_blocking(move || e.stats().ok())
                    .await
                    .ok()
                    .flatten(),
                None => None,
            };
            let (
                known_peers,
                connecting_peers,
                connected_peers,
                connected_seeds,
                tracker_replies,
                dht_replies,
                download_rate_bps,
            ) = match stats {
                Some(s) => (
                    s.known_peers,
                    s.connecting_peers.saturating_add(s.handshaking_peers),
                    s.connected_peers,
                    s.connected_seeds,
                    s.tracker_reply_events,
                    s.dht_reply_events,
                    s.download_rate_bps,
                ),
                None => (0, 0, 0, 0, 0, 0, 0),
            };
            Some(P2pOpenProgress {
                info_hash,
                phase,
                elapsed_ms,
                timeout_ms: PLAYBACK_METADATA_TIMEOUT.as_millis() as u64,
                known_peers,
                connecting_peers,
                connected_peers,
                connected_seeds,
                tracker_replies,
                dht_replies,
                download_rate_bps,
            })
        })
    }
}

enum CommandWait {
    Resolved(Result<Result<P2pEvent, P2pError>, oneshot::error::RecvError>),
    TimedOut,
    Cancelled,
}

async fn wait_playback_open_cancelled(open_gen: &AtomicU64, expected: u64, notify: &Notify) {
    loop {
        let notified = notify.notified();
        if open_gen.load(Ordering::Acquire) != expected {
            return;
        }
        notified.await;
    }
}

fn dispatch_command_event(
    pending: &StdMutex<HashMap<u64, PendingCommand>>,
    event: P2pEvent,
) {
    let waiter = pending.lock().ok().and_then(|mut map| {
        let should_resolve = map.get(&event.request_id).is_some_and(|entry| {
            event.event_type == Some(entry.expected)
                || event.event_type == Some(P2pEventType::TorrentError)
        });
        if should_resolve {
            map.remove(&event.request_id)
        } else {
            None
        }
    });
    if let Some(entry) = waiter {
        if event.event_type == Some(P2pEventType::TorrentError) {
            let msg = if event.message.trim().is_empty() {
                UNKNOWN_TORRENT_ERROR.to_owned()
            } else {
                event.message
            };
            let _ = entry.tx.send(Err(P2pError::Native {
                code: -1,
                message: msg,
            }));
        } else {
            let _ = entry.tx.send(Ok(event));
        }
    }
}

fn run_event_pump(
    engine: Arc<NuvioEngineHandle>,
    state: Arc<StdMutex<BackendState>>,
    pending: Arc<StdMutex<HashMap<u64, PendingCommand>>>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Acquire) {
        match engine.poll_event() {
            Ok(Some(event)) => {
                debug!(
                    event_type = ?event.event_type,
                    request_id = event.request_id,
                    torrent_id = %event.torrent_id,
                    stream_id = %event.stream_id,
                    "nuvio_engine event"
                );
                if event.request_id != 0 {
                    dispatch_command_event(&pending, event);
                    continue;
                }

                // Unsolicited engine events (`request_id == 0`).
                if let Ok(mut st) = state.lock() {
                    match event.event_type {
                        Some(P2pEventType::TorrentError) => {
                            let matching_ids: Vec<String> = st
                                .streams
                                .iter()
                                .filter(|(_, entry)| {
                                    unexpected_torrent_error(
                                        event.request_id,
                                        Some(event.torrent_id.as_str()),
                                        Some(entry.torrent_id.as_str()),
                                        Some(event.message.as_str()),
                                        UNKNOWN_TORRENT_ERROR,
                                    )
                                    .is_some()
                                })
                                .map(|(id, _)| id.clone())
                                .collect();
                            for id in matching_ids {
                                if let Some(entry) = st.streams.get_mut(&id) {
                                    let msg = if event.message.trim().is_empty() {
                                        UNKNOWN_TORRENT_ERROR
                                    } else {
                                        event.message.trim()
                                    };
                                    entry.state = P2pStreamingState::Error {
                                        message: msg.to_owned(),
                                    };
                                }
                            }
                        }
                        Some(P2pEventType::StreamStopped) => {
                            let active = st.active_playback_stream_id.clone();
                            if let Some(err_state) = unexpected_stream_stop_error(
                                event.request_id,
                                Some(event.stream_id.as_str()),
                                active.as_deref(),
                                Some(event.message.as_str()),
                                UNKNOWN_TORRENT_ERROR,
                            ) {
                                if let Some(id) = active {
                                    if let Some(entry) = st.streams.get_mut(&id) {
                                        entry.state = err_state;
                                    }
                                    st.active_playback_stream_id = None;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(None) => std::thread::sleep(EVENT_POLL_IDLE_SLEEP),
            Err(err) => {
                warn!(error = %err, "nuvio_engine poll_event stopped");
                break;
            }
        }
    }
}

fn poison_err<T>(_: std::sync::PoisonError<T>) -> P2pError {
    P2pError::Native {
        code: -1,
        message: "P2P backend mutex poisoned".to_owned(),
    }
}

/// Checks whether a stream entry in `NuvioEngineBackend` is currently in `P2pStreamingState::Error`.
pub fn is_error_state(state: &P2pStreamingState) -> bool {
    matches!(state, P2pStreamingState::Error { .. })
}

/// Resolves the `nuvio_engine` library path using the standard search order (`env` -> `packs/` -> exe dir).
pub fn resolve_engine_path(data_dir: Option<&Path>) -> Option<PathBuf> {
    NuvioEngineLibrary::resolve_path(data_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn send_and_await_command_prevents_lost_wakeup_and_cleans_sync_errors() {
        let backend = NuvioEngineBackend::new(
            PathBuf::from("data"),
            PathBuf::from("cache"),
            P2pSettings::default(),
        );
        let pending = backend.state.lock().unwrap().pending_commands.clone();

        // Spawn a competing dispatcher that tries to pop request_id=42 immediately.
        let pending_bg = Arc::clone(&pending);
        let dispatch_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            dispatch_command_event(
                &pending_bg,
                P2pEvent {
                    event_type: Some(P2pEventType::TorrentMetadataReady),
                    raw_type: 2,
                    sequence: 1,
                    request_id: 42,
                    dropped_events: 0,
                    torrent_id: "abc".to_owned(),
                    message: String::new(),
                    file_index: 0,
                    file_size: 100,
                    stream_id: "s1".to_owned(),
                    stream_url: "http://127.0.0.1/s1".to_owned(),
                },
            );
        });

        let ev = backend
            .send_and_await_command(P2pEventType::TorrentMetadataReady, Duration::from_secs(2), || {
                // Hold the lock longer than the dispatcher sleep so dispatcher waits on pending lock.
                std::thread::sleep(Duration::from_millis(30));
                Ok(42)
            })
            .await
            .expect("must not lose wakeup");
        dispatch_task.await.unwrap();
        assert_eq!(ev.request_id, 42);
        assert!(pending.lock().unwrap().is_empty());

        // Synchronous invoke failure leaves no stale entry in pending_commands.
        let err = backend
            .send_and_await_command(P2pEventType::TorrentMetadataReady, Duration::from_secs(1), || {
                Err(P2pError::Native {
                    code: -2,
                    message: "sync fail".to_owned(),
                })
            })
            .await
            .unwrap_err();
        assert!(matches!(err, P2pError::Native { code: -2, .. }));
        assert!(pending.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn dispatch_command_event_waits_past_torrent_added_and_surfaces_error() {
        let pending = StdMutex::new(HashMap::new());
        let (tx, mut rx) = oneshot::channel();
        pending.lock().unwrap().insert(
            7,
            PendingCommand {
                expected: P2pEventType::TorrentMetadataReady,
                tx,
            },
        );

        let make_ev = |event_type, message: &str| P2pEvent {
            event_type: Some(event_type),
            raw_type: event_type as i32,
            sequence: 1,
            request_id: 7,
            dropped_events: 0,
            torrent_id: "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c".to_owned(),
            message: message.to_owned(),
            file_index: -1,
            file_size: 0,
            stream_id: String::new(),
            stream_url: String::new(),
        };

        // Intermediate TorrentAdded must leave the waiter armed.
        dispatch_command_event(&pending, make_ev(P2pEventType::TorrentAdded, ""));
        assert!(pending.lock().unwrap().contains_key(&7));
        assert!(rx.try_recv().is_err());

        // Matching TorrentMetadataReady resolves Ok and drains the entry.
        dispatch_command_event(
            &pending,
            make_ev(P2pEventType::TorrentMetadataReady, "metadata_source=cold"),
        );
        assert!(pending.lock().unwrap().is_empty());
        let ok = rx.await.unwrap().unwrap();
        assert_eq!(ok.event_type, Some(P2pEventType::TorrentMetadataReady));

        // TorrentError resolves Err even when waiting for StreamPrepared.
        let (tx_err, rx_err) = oneshot::channel();
        pending.lock().unwrap().insert(
            8,
            PendingCommand {
                expected: P2pEventType::StreamPrepared,
                tx: tx_err,
            },
        );
        let mut err_ev = make_ev(P2pEventType::TorrentError, "boom");
        err_ev.request_id = 8;
        dispatch_command_event(&pending, err_ev);
        assert!(pending.lock().unwrap().is_empty());
        let err = rx_err.await.unwrap().unwrap_err();
        assert!(matches!(err, P2pError::Native { message, .. } if message == "boom"));
    }

    #[tokio::test]
    async fn torrent_reference_guard_protects_active_sibling_stream_and_exposes_active_url() {
        let backend = NuvioEngineBackend::new(
            PathBuf::from("data"),
            PathBuf::from("cache"),
            P2pSettings::default(),
        );
        let shared_tid = "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c";
        {
            let mut st = backend.state.lock().unwrap();
            st.streams.insert(
                "dl-1".to_owned(),
                StreamEntry {
                    torrent_id: shared_tid.to_owned(),
                    payload_download_baseline: 0,
                    state: P2pStreamingState::Streaming {
                        local_url: "http://127.0.0.1:41000/dl-1".to_owned(),
                    },
                },
            );
            st.active_playback_stream_id = Some("dl-1".to_owned());
        }

        assert!(backend.is_torrent_referenced(shared_tid));
        assert!(backend.is_torrent_referenced(&shared_tid.to_ascii_uppercase()));
        assert!(!backend.is_torrent_referenced("0123456789abcdef0123456789abcdef01234567"));
        assert_eq!(
            backend.active_playback_stream_url().await.as_deref(),
            Some("http://127.0.0.1:41000/dl-1")
        );

        backend.state.lock().unwrap().streams.remove("dl-1");
        assert!(!backend.is_torrent_referenced(shared_tid));
        assert!(backend.active_playback_stream_url().await.is_none());
    }

    #[tokio::test]
    async fn cancel_pending_playback_open_aborts_in_flight_command_immediately() {
        let backend = Arc::new(NuvioEngineBackend::new(
            PathBuf::from("data"),
            PathBuf::from("cache"),
            P2pSettings::default(),
        ));
        let pending = backend.state.lock().unwrap().pending_commands.clone();
        let expected_gen = backend.playback_open_gen.load(Ordering::Acquire);
        let cancel_backend = Arc::clone(&backend);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            cancel_backend.cancel_pending_playback_open();
        });

        let start = Instant::now();
        let err = backend
            .send_and_await_command_cancellable(
                P2pEventType::TorrentMetadataReady,
                Duration::from_secs(30),
                Some(expected_gen),
                || Ok(99),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, P2pError::Cancelled), "expected Cancelled, got {err:?}");
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "cancel took too long: {:?}",
            start.elapsed()
        );
        assert!(pending.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn pending_open_progress_reports_active_phase_and_clears_on_guard_drop() {
        let backend = NuvioEngineBackend::new(
            PathBuf::from("data"),
            PathBuf::from("cache"),
            P2pSettings::default(),
        );
        assert!(backend.poll_open_progress().await.is_none());

        let hash = "f08ddf454aa2955cac535c44fdcd2c0b8a8a3269";
        let guard = {
            let mut st = backend.state.lock().unwrap();
            st.pending_playback_open = Some(PendingOpenInfo {
                open_gen: 7,
                info_hash: hash.to_owned(),
                phase: "starting_engine",
                started_at: Instant::now(),
            });
            PendingOpenGuard {
                state: Arc::clone(&backend.state),
                open_gen: 7,
            }
        };

        let p1 = backend.poll_open_progress().await.expect("progress present");
        assert_eq!(p1.info_hash, hash);
        assert_eq!(p1.phase, "starting_engine");
        assert_eq!(METADATA_TIMEOUT, Duration::from_secs(60));
        assert_eq!(PLAYBACK_METADATA_TIMEOUT, Duration::from_secs(180));
        assert_eq!(p1.timeout_ms, PLAYBACK_METADATA_TIMEOUT.as_millis() as u64);
        assert_eq!(p1.download_rate_bps, 0);

        guard.set_phase("fetching_metadata");
        let p2 = backend.poll_open_progress().await.expect("progress present");
        assert_eq!(p2.phase, "fetching_metadata");

        drop(guard);
        assert!(backend.poll_open_progress().await.is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn drop_with_slow_pump_does_not_block_tokio_worker_thread() {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let finished = Arc::new(AtomicBool::new(false));
        let finished_thread = Arc::clone(&finished);
        let thread = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(200));
            finished_thread.store(true, Ordering::Release);
        });

        let backend = NuvioEngineBackend::new(
            PathBuf::from("data"),
            PathBuf::from("cache"),
            P2pSettings::default(),
        );
        {
            let mut st = backend.state.lock().unwrap();
            st.event_pump = Some(EventPumpHandle {
                stop: Arc::clone(&stop),
                thread,
            });
        }

        let start = Instant::now();
        drop(backend);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(30),
            "Drop blocked Tokio current_thread worker for {elapsed:?}"
        );
        assert!(stop.load(Ordering::Acquire));
        assert!(!finished.load(Ordering::Acquire));
        // Wait for the detached teardown thread to finish cleanly before test exits.
        let wait_deadline = Instant::now() + Duration::from_secs(2);
        while !finished.load(Ordering::Acquire) && Instant::now() < wait_deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(finished.load(Ordering::Acquire));
    }
}
