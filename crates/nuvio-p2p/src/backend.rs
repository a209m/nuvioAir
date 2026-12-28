use std::collections::{HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::abi::{
    NuvioEngineHandle, NuvioEngineLibrary, unexpected_stream_stop_error, unexpected_torrent_error,
};
use crate::config::{
    METADATA_TIMEOUT, P2pEngineConfigKey, P2pSettings, SAMPLE_LOG_INTERVAL,
    auto_memory_storage_capacity_bytes, build_engine_config, migrate_nested_payload_directory,
};
use crate::error::P2pError;
use crate::magnet::{build_magnet_uri_with_defaults, canonical_info_hash};
use crate::models::{
    P2pCacheClearResult, P2pEvent, P2pEventType, P2pStatsSnapshot, P2pStatus, P2pStreamHandle,
    P2pStreamMode, P2pStreamRequest, P2pStreamingState,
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

struct BackendState {
    library: Option<Arc<NuvioEngineLibrary>>,
    engine: Option<Arc<NuvioEngineHandle>>,
    config_key: Option<P2pEngineConfigKey>,
    event_pump: Option<JoinHandle<()>>,
    active_playback_stream_id: Option<String>,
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
            state: Arc::new(StdMutex::new(BackendState {
                library: None,
                engine: None,
                config_key: None,
                event_pump: None,
                active_playback_stream_id: None,
                download_stream_ids: HashSet::new(),
                streams: HashMap::new(),
                pending_commands: Arc::new(StdMutex::new(HashMap::new())),
            })),
        }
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

        let handle = Arc::new(library.create_engine(&engine_cfg)?);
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
        let pump = tokio::spawn(async move {
            run_event_pump(pump_handle, state_ref, pending).await;
        });

        {
            let mut st = self.state.lock().map_err(poison_err)?;
            st.engine = Some(Arc::clone(&handle));
            st.config_key = Some(key);
            st.event_pump = Some(pump);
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
        F: FnOnce() -> Result<u64, P2pError>,
    {
        let (tx, rx) = oneshot::channel();
        let pending = self.state.lock().map_err(poison_err)?.pending_commands.clone();
        // Hold `pending` while submitting the native command so `run_event_pump` cannot
        // observe and drop the completion event before `(request_id, tx)` is registered.
        let request_id = {
            let mut map = pending.lock().map_err(poison_err)?;
            let req_id = invoke()?;
            map.insert(req_id, PendingCommand { expected, tx });
            req_id
        };

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(P2pError::Native {
                code: -1,
                message: "command event channel closed".to_owned(),
            }),
            Err(_) => {
                if let Ok(mut map) = pending.lock() {
                    map.remove(&request_id);
                }
                Err(P2pError::MetadataTimeout)
            }
        }
    }

    async fn open_with_mode(
        &self,
        request: P2pStreamRequest,
        mode: P2pStreamMode,
    ) -> Result<P2pStreamHandle, P2pError> {
        let canonical_hash = canonical_info_hash(&request.info_hash)?;
        let magnet_uri = build_magnet_uri_with_defaults(&canonical_hash, &request.trackers)?;

        let _guard = self.lifecycle_lock.lock().await;
        let engine = self.ensure_engine().await?;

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

        let baseline = engine
            .stats()
            .map(|s| s.total_payload_download_bytes)
            .unwrap_or(0);

        // Always wait for `TorrentMetadataReady` (`add_magnet` emits `TorrentAdded` first;
        // live/warm re-adds return `TorrentMetadataReady` immediately and merge fresh trackers).
        let ev = match self
            .send_and_await_command(P2pEventType::TorrentMetadataReady, METADATA_TIMEOUT, || {
                engine.add_magnet(&magnet_uri)
            })
            .await
        {
            Ok(ev) => ev,
            Err(P2pError::MetadataTimeout) => {
                let _ = engine.remove_torrent(&canonical_hash);
                return Err(P2pError::MetadataTimeout);
            }
            Err(err) => return Err(err),
        };
        let torrent_id = if ev.torrent_id.is_empty() {
            canonical_hash
        } else {
            ev.torrent_id
        };

        let prepared = self
            .send_and_await_command(P2pEventType::StreamPrepared, METADATA_TIMEOUT, || {
                engine.prepare_stream(
                    &torrent_id,
                    request.file_idx,
                    request.filename.as_deref(),
                    mode,
                )
            })
            .await?;
        let stream_id = prepared.stream_id;
        let stream_url = prepared.stream_url;
        if stream_id.is_empty() || stream_url.is_empty() {
            return Err(P2pError::Native {
                code: -1,
                message: "StreamPrepared event returned empty stream id or URL".to_owned(),
            });
        }

        {
            let mut st = self.state.lock().map_err(poison_err)?;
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
        match self
            .send_and_await_command(P2pEventType::StreamStopped, Duration::from_secs(5), || {
                engine.stop_stream(stream_id)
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
        let (pump, engine, pending) = {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            st.config_key = None;
            st.active_playback_stream_id = None;
            st.download_stream_ids.clear();
            st.streams.clear();
            (st.event_pump.take(), st.engine.take(), st.pending_commands.clone())
        };
        if let Some(task) = pump {
            task.abort();
            let _ = task.await;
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
            handle.shutdown();
        }
    }
}

impl Drop for NuvioEngineBackend {
    fn drop(&mut self) {
        if let Ok(mut st) = self.state.lock() {
            if let Some(task) = st.event_pump.take() {
                task.abort();
            }
            if let Ok(mut map) = st.pending_commands.lock() {
                for (_, entry) in map.drain() {
                    let _ = entry.tx.send(Err(P2pError::Native {
                        code: -1,
                        message: "engine dropped".to_owned(),
                    }));
                }
            }
            if let Some(handle) = st.engine.take() {
                handle.shutdown();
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
            let stats = engine.as_ref().and_then(|e| e.stats().ok());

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

            let agg = engine.stats()?;
            let stream = engine.stream_stats(&stream_id)?;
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
            let before = engine.stats()?;
            let _ = self
                .send_and_await_command(
                    P2pEventType::DiskCacheReclaimed,
                    Duration::from_secs(15),
                    || engine.reclaim_disk_cache(target_bytes),
                )
                .await?;
            tokio::time::sleep(SAMPLE_LOG_INTERVAL + Duration::from_millis(100)).await;
            let after = engine.stats()?;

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

async fn run_event_pump(
    engine: Arc<NuvioEngineHandle>,
    state: Arc<StdMutex<BackendState>>,
    pending: Arc<StdMutex<HashMap<u64, PendingCommand>>>,
) {
    loop {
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
            Ok(None) => tokio::time::sleep(EVENT_POLL_IDLE_SLEEP).await,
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
}
