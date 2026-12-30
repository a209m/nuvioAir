use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nuvio_core::{
    AppError, AppPaths, AppStorage, MasterKeyProvider, PackDownloadSpec, sha256_file,
};
use nuvio_p2p::{
    BoxFuture, CURRENT_CONSENT_POLICY_VERSION, DEFAULT_MEMORY_CACHE_CAPACITY_BYTES,
    DEFAULT_TRACKERS, ENGINE_PATH_ENV, GIB, MAX_DESKTOP_MEMORY_STORAGE_BYTES, MIB,
    MIN_MEMORY_STORAGE_BYTES, NUVIO_ENGINE_API_VERSION, NUVIO_ENGINE_BACKEND_VERSION,
    NUVIO_ENGINE_EXPORTS, NUVIO_ENGINE_PACK_NAME, NUVIO_ENGINE_VERSION, NativeConfig, NativeEvent,
    NativeFile, NativeStats, NativeStreamRequest, NativeStreamStats, NativeTorrentRequest,
    NuvioEngineBackend, NuvioEngineLibrary, NuvioEnginePackManager, P2pBackend,
    P2pCacheClearResult, P2pCacheSize, P2pError, P2pSettings, P2pStatsSnapshot, P2pStatus,
    P2pStorageMode, P2pStreamHandle, P2pStreamMode, P2pStreamRequest, P2pStreamingState,
    P2pTorrentProfile, P2pUploadMode, REQUIRED_LICENSE_NOTICES, STATS_POLL_INTERVAL,
    build_engine_config, build_magnet_uri, build_magnet_uri_with_defaults, canonical_info_hash,
    current_platform_artifact, desktop_memory_storage_capacity_bytes, evict_disk_cache_dir,
    library_filename_for_os, migrate_nested_payload_directory, unexpected_stream_stop_error,
    unexpected_torrent_error, verify_notice_files,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("nuvio-p2p-{label}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct MemoryKeyProvider(Mutex<Option<[u8; 32]>>);

impl MasterKeyProvider for MemoryKeyProvider {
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
fn base32_info_hash_converts_to_40_hex_and_builds_btv1_btv2_magnets() {
    // Well-known SHA-1("") vector: base32 <-> 40-char lowercase hex (P1-24).
    let sha1_empty_b32 = "3I42H3S6NNFQ2MSVX7XZKYAYSCX5QBYJ";
    let sha1_empty_hex = "da39a3ee5e6b4b0d3255bfef95601890afd80709";
    assert_eq!(canonical_info_hash(sha1_empty_b32).unwrap(), sha1_empty_hex);
    assert_eq!(
        canonical_info_hash(&sha1_empty_b32.to_ascii_lowercase()).unwrap(),
        sha1_empty_hex
    );

    let magnet_from_b32 = build_magnet_uri(sha1_empty_b32, Vec::<&str>::new()).unwrap();
    assert_eq!(magnet_from_b32, format!("magnet:?xt=urn:btih:{sha1_empty_hex}"));

    // Explicit tracker encoding + dedup matching P2pMagnetTest.kt.
    let v1_upper = "ABCDEF0123456789ABCDEF0123456789ABCDEF01";
    let tracker = "udp://tracker.example:80/announce?key=hello world";
    let magnet = build_magnet_uri(v1_upper, ["", tracker, "  ", tracker]).unwrap();
    assert!(magnet.starts_with(&format!("magnet:?xt=urn:btih:{}", v1_upper.to_ascii_lowercase())));
    assert_eq!(magnet.matches("&tr=").count(), 1);
    assert!(magnet.ends_with("udp%3A%2F%2Ftracker.example%3A80%2Fannounce%3Fkey%3Dhello%20world"));

    // All 20 default trackers merged and deduplicated.
    assert_eq!(DEFAULT_TRACKERS.len(), 20);
    let unique_defaults: HashSet<&str> = DEFAULT_TRACKERS.iter().copied().collect();
    assert_eq!(unique_defaults.len(), 20);
    let with_defaults =
        build_magnet_uri_with_defaults(sha1_empty_b32, [DEFAULT_TRACKERS[0], tracker]).unwrap();
    assert!(with_defaults.starts_with(&format!("magnet:?xt=urn:btih:{sha1_empty_hex}")));
    assert_eq!(with_defaults.matches("&tr=").count(), 21);

    // BTv2 64-hex multihash topic.
    let v2 = "a".repeat(64);
    assert_eq!(
        build_magnet_uri(&v2.to_ascii_uppercase(), Vec::<&str>::new()).unwrap(),
        format!("magnet:?xt=urn:btmh:1220{v2}")
    );

    // Malformed, empty, wrong-length, and padded hashes rejected cleanly.
    for bad in [
        "",
        "   ",
        "not-a-hash",
        "3I42H3S6NNFQ2MSVX7XZKYAYSCX5QBY=", // padding rejected
        "3I42H3S6NNFQ2MSVX7XZKYAYSCX5QBY1", // '1' invalid in RFC-4648 base32
        &"a".repeat(39),
        &"a".repeat(41),
        &"a".repeat(63),
        &"a".repeat(65),
        &"g".repeat(40),
    ] {
        assert!(
            matches!(canonical_info_hash(bad), Err(P2pError::InvalidInfoHash(_))),
            "expected InvalidInfoHash for '{bad}'"
        );
    }
}

#[test]
fn memory_budget_clamping_disk_modes_profiles_and_cache_eviction() {
    // (RAM / 8).clamp(128 MiB, 2 GiB)
    assert_eq!(desktop_memory_storage_capacity_bytes(0), MIN_MEMORY_STORAGE_BYTES);
    assert_eq!(
        desktop_memory_storage_capacity_bytes(512 * MIB),
        MIN_MEMORY_STORAGE_BYTES
    );
    assert_eq!(desktop_memory_storage_capacity_bytes(4 * GIB), 512 * MIB);
    assert_eq!(desktop_memory_storage_capacity_bytes(8 * GIB), GIB);
    assert_eq!(desktop_memory_storage_capacity_bytes(16 * GIB), 2 * GIB);
    assert_eq!(
        desktop_memory_storage_capacity_bytes(64 * GIB),
        MAX_DESKTOP_MEMORY_STORAGE_BYTES
    );

    // Profile enum native values match nuvio_engine v0.1.9.
    assert_eq!(P2pTorrentProfile::Soft.native_value(), 0);
    assert_eq!(P2pTorrentProfile::Balanced.native_value(), 1);
    assert_eq!(P2pTorrentProfile::Fast.native_value(), 2);

    // Cache modes map cleanly to storage mode & disk budget.
    assert_eq!(P2pCacheSize::MemoryOnly.storage_mode(), P2pStorageMode::Memory);
    assert_eq!(P2pCacheSize::MemoryOnly.disk_bytes(), 0);
    assert_eq!(P2pCacheSize::None.storage_mode(), P2pStorageMode::Disk);
    assert_eq!(P2pCacheSize::None.disk_bytes(), 0);
    assert_eq!(P2pCacheSize::Gb2.disk_bytes(), 2 * GIB);
    assert_eq!(P2pCacheSize::Gb5.disk_bytes(), 5 * GIB);
    assert_eq!(P2pCacheSize::Gb10.disk_bytes(), 10 * GIB);

    let mem_settings = P2pSettings {
        p2p_enabled: true,
        enable_upload: false,
        torrent_profile: P2pTorrentProfile::Fast,
        cache_size: P2pCacheSize::MemoryOnly,
        ..P2pSettings::default()
    };
    let mem_cfg = build_engine_config(
        Path::new("data"),
        Path::new("cache"),
        &mem_settings,
        256 * MIB,
    );
    assert_eq!(mem_cfg.storage_mode, P2pStorageMode::Memory);
    assert_eq!(mem_cfg.memory_storage_capacity_bytes, 256 * MIB);
    assert_eq!(mem_cfg.disk_cache_capacity_bytes, 0);
    assert_eq!(mem_cfg.memory_cache_capacity_bytes, DEFAULT_MEMORY_CACHE_CAPACITY_BYTES);
    assert_eq!(mem_cfg.upload_mode, P2pUploadMode::Disabled);
    assert_eq!(mem_cfg.torrent_profile, P2pTorrentProfile::Fast);
    assert_eq!(mem_cfg.stream_inactivity_timeout_ms, 0);

    // Disk cache nested payload migration preserves current files.
    let tmp = TempDirGuard::new("cache");
    let current = tmp.path().join("payload").join("0123456789abcdef0123456789abcdef01234567");
    let nested = tmp
        .path()
        .join("payload")
        .join("payload")
        .join("0123456789abcdef0123456789abcdef01234567");
    let nested_new = tmp.path().join("payload").join("payload").join("new-entry");
    fs::create_dir_all(&current).unwrap();
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&nested_new).unwrap();
    fs::write(current.join("video.mkv"), b"current").unwrap();
    fs::write(nested.join("video.mkv"), b"stale").unwrap();
    fs::write(nested_new.join("moved.mkv"), b"moved").unwrap();

    migrate_nested_payload_directory(tmp.path()).unwrap();
    assert_eq!(fs::read(current.join("video.mkv")).unwrap(), b"current");
    assert_eq!(fs::read(nested.join("video.mkv")).unwrap(), b"stale");
    assert_eq!(
        fs::read(tmp.path().join("payload").join("new-entry").join("moved.mkv")).unwrap(),
        b"moved"
    );
    assert!(tmp.path().join("payload").join("payload").exists());

    // reclaim_disk_cache(target_bytes) eviction (partial then 0).
    let evict_tmp = TempDirGuard::new("evict");
    let f1 = evict_tmp.path().join("a.bin");
    let f2 = evict_tmp.path().join("sub").join("b.bin");
    fs::create_dir_all(f2.parent().unwrap()).unwrap();
    fs::write(&f1, vec![1u8; 600]).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    fs::write(&f2, vec![2u8; 400]).unwrap();

    let partial = evict_disk_cache_dir(evict_tmp.path(), 500).unwrap();
    assert_eq!(partial.reclaimed_bytes, 600);
    assert_eq!(partial.remaining_bytes, 400);
    assert!(!f1.exists());
    assert!(f2.exists());

    let cleared = evict_disk_cache_dir(evict_tmp.path(), 0).unwrap();
    assert_eq!(cleared.reclaimed_bytes, 400);
    assert_eq!(cleared.remaining_bytes, 0);
    assert_eq!(cleared.protected_bytes, 0);
    assert!(!f2.exists());
}

#[test]
fn consent_and_settings_persist_in_profile_settings() {
    let tmp = TempDirGuard::new("db");
    let paths = AppPaths::from_roots(tmp.path().join("data"), tmp.path().join("cache"), None);
    let storage =
        AppStorage::open_with_key_provider(paths, Arc::new(MemoryKeyProvider(Mutex::new(None))))
            .unwrap();

    let default_loaded = P2pSettings::load_from_storage(&storage, 1).unwrap();
    assert!(!default_loaded.p2p_enabled);
    assert!(!default_loaded.consent.accepted);
    assert!(default_loaded.enable_upload);
    assert!(!default_loaded.hide_torrent_stats);
    assert_eq!(default_loaded.torrent_profile, P2pTorrentProfile::Balanced);
    assert_eq!(default_loaded.cache_size, P2pCacheSize::Gb2);

    let mut updated = default_loaded;
    updated.enable_with_consent();
    updated.torrent_profile = P2pTorrentProfile::Soft;
    updated.cache_size = P2pCacheSize::Gb5;
    updated.hide_torrent_stats = true;
    updated.save_to_storage(&storage, 1).unwrap();

    let reloaded = P2pSettings::load_from_storage(&storage, 1).unwrap();
    assert!(reloaded.p2p_enabled);
    assert!(reloaded.consent.accepted);
    assert!(reloaded.consent.accepted_at_unix_ms.is_some());
    assert_eq!(reloaded.consent.policy_version, CURRENT_CONSENT_POLICY_VERSION);
    assert_eq!(reloaded.torrent_profile, P2pTorrentProfile::Soft);
    assert_eq!(reloaded.cache_size, P2pCacheSize::Gb5);
    assert!(reloaded.hide_torrent_stats);

    // Profile 2 remains isolated.
    let profile2 = P2pSettings::load_from_storage(&storage, 2).unwrap();
    assert!(!profile2.p2p_enabled);
    assert!(!profile2.consent.accepted);
}

#[test]
fn abi_exports_match_legal_preflight_doc_and_missing_dll_is_graceful() {
    assert_eq!(NUVIO_ENGINE_API_VERSION, 3);
    assert_eq!(NUVIO_ENGINE_EXPORTS.len(), 23);

    // Exact 23 exports from docs/phase0/legal-and-preflight.md §2.1 & nuvio_engine.dll.
    let expected = [
        "nuvio_engine_add_torrent",
        "nuvio_engine_api_version",
        "nuvio_engine_config_init_sized",
        "nuvio_engine_create",
        "nuvio_engine_destroy",
        "nuvio_engine_event_init_sized",
        "nuvio_engine_file_init_sized",
        "nuvio_engine_get_file",
        "nuvio_engine_get_file_count",
        "nuvio_engine_get_stats",
        "nuvio_engine_get_stream_stats",
        "nuvio_engine_poll_event",
        "nuvio_engine_prepare_stream",
        "nuvio_engine_protocol_backend_version",
        "nuvio_engine_reclaim_disk_cache",
        "nuvio_engine_remove_torrent",
        "nuvio_engine_stats_init_sized",
        "nuvio_engine_status_message",
        "nuvio_engine_stop_stream",
        "nuvio_engine_stream_request_init_sized",
        "nuvio_engine_stream_stats_init_sized",
        "nuvio_engine_torrent_request_init_sized",
        "nuvio_engine_version_string",
    ];
    assert_eq!(NUVIO_ENGINE_EXPORTS, expected);
    let unique: HashSet<&str> = NUVIO_ENGINE_EXPORTS.iter().copied().collect();
    assert_eq!(unique.len(), 23);

    // Exact #[repr(C)] ABI struct sizes.
    #[cfg(target_pointer_width = "64")]
    {
        assert_eq!(std::mem::size_of::<NativeConfig>(), 96);
        assert_eq!(std::mem::size_of::<NativeTorrentRequest>(), 40);
        assert_eq!(std::mem::size_of::<NativeStreamRequest>(), 32);
    }
    assert_eq!(std::mem::size_of::<NativeEvent>(), 960);
    assert_eq!(std::mem::size_of::<NativeFile>(), 1056);
    assert_eq!(std::mem::size_of::<NativeStats>(), 328);
    assert_eq!(std::mem::size_of::<NativeStreamStats>(), 120);

    // Unsolicited event helpers.
    assert_eq!(
        unexpected_stream_stop_error(0, Some("s1"), Some("s1"), Some("  "), "fallback"),
        Some(P2pStreamingState::Error {
            message: "fallback".to_owned(),
        })
    );
    assert!(unexpected_stream_stop_error(4, Some("s1"), Some("s1"), Some("ok"), "fallback").is_none());
    assert!(unexpected_torrent_error(0, None, Some("t1"), Some("err"), "fallback").is_none());
    assert_eq!(
        unexpected_torrent_error(0, Some("t1"), Some("t1"), Some("disk full"), "fallback"),
        Some(P2pStreamingState::Error {
            message: "disk full".to_owned(),
        })
    );

    // Missing DLL returns NotInstalled cleanly (zero panics).
    let missing = PathBuf::from("nonexistent-dir-nuvio-p2p/nuvio_engine.dll");
    let err = NuvioEngineLibrary::load_from_path(&missing).err().unwrap();
    assert!(matches!(err, P2pError::NotInstalled { .. }));

    // Search order checks env var -> packs/ -> exe dir.
    let candidates = NuvioEngineLibrary::candidate_paths(Some(Path::new("C:/data")));
    assert!(!candidates.is_empty());
    let expected_pack = Path::new("C:/data")
        .join("packs")
        .join(NUVIO_ENGINE_PACK_NAME)
        .join(NUVIO_ENGINE_VERSION)
        .join(library_filename_for_os(std::env::consts::OS).unwrap());
    assert!(candidates.contains(&expected_pack));
    assert!(!ENGINE_PATH_ENV.is_empty());
}

#[tokio::test]
async fn backend_reports_not_installed_gracefully_without_dll() {
    let tmp = TempDirGuard::new("missing-backend");
    let backend = NuvioEngineBackend::new(
        tmp.path().join("data"),
        tmp.path().join("cache"),
        P2pSettings::default(),
    )
    .with_library_path(tmp.path().join("missing_nuvio_engine.dll"));

    let status = backend.status().await.unwrap();
    assert!(!status.installed);
    assert!(!status.loaded);

    let req = P2pStreamRequest {
        info_hash: "3I42H3S6NNFQ2MSVX7XZKYAYSCX5QBYJ".to_owned(),
        file_idx: Some(0),
        filename: Some("video.mkv".to_owned()),
        trackers: Vec::new(),
    };
    assert!(matches!(
        backend.open_stream(req.clone()).await,
        Err(P2pError::NotInstalled { .. })
    ));
    assert!(matches!(
        backend.open_download_stream(req).await,
        Err(P2pError::NotInstalled { .. })
    ));
    assert!(matches!(
        backend.reclaim_disk_cache(0).await,
        Err(P2pError::NotInstalled { .. })
    ));
    backend.shutdown().await.unwrap();
}

#[test]
fn live_dll_smoke_check_if_present() {
    let rel = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp/ref-0.1.45/NuvioDesktop-0.1.45-beta/composeApp/src/desktopMain/native/windows/engine/nuvio_engine.dll");
    if !rel.is_file() || !cfg!(target_os = "windows") {
        return;
    }
    let lib = NuvioEngineLibrary::load_from_path(&rel).unwrap();
    assert_eq!(lib.api_version(), NUVIO_ENGINE_API_VERSION);
    assert_eq!(lib.engine_version(), NUVIO_ENGINE_VERSION);
    assert_eq!(lib.backend_version(), NUVIO_ENGINE_BACKEND_VERSION);
    assert_eq!(lib.status_message(0), "ok");
    assert_eq!(lib.status_message(7), "no event available");
}

struct MockBackend {
    sessions: Mutex<HashMap<String, P2pStreamMode>>,
    reclaimed: Mutex<u64>,
    shut_down: Mutex<bool>,
}

impl MockBackend {
    fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            reclaimed: Mutex::new(0),
            shut_down: Mutex::new(false),
        }
    }
}

impl P2pBackend for MockBackend {
    fn status(&self) -> BoxFuture<'_, Result<P2pStatus, P2pError>> {
        Box::pin(async move {
            let active = self.sessions.lock().unwrap().len() as u32;
            Ok(P2pStatus {
                installed: true,
                loaded: true,
                engine_path: Some(PathBuf::from("mock/nuvio_engine.dll")),
                api_version: Some(NUVIO_ENGINE_API_VERSION),
                engine_version: Some(NUVIO_ENGINE_VERSION.to_owned()),
                backend_version: Some(NUVIO_ENGINE_BACKEND_VERSION.to_owned()),
                active_torrents: active,
                active_streams: active,
                disk_cache_used_bytes: 1024,
                disk_cache_protected_bytes: 0,
            })
        })
    }

    fn open_stream(
        &self,
        request: P2pStreamRequest,
    ) -> BoxFuture<'_, Result<P2pStreamHandle, P2pError>> {
        Box::pin(async move {
            let hash = canonical_info_hash(&request.info_hash)?;
            let id = format!("play-{hash}");
            self.sessions
                .lock()
                .unwrap()
                .insert(id.clone(), P2pStreamMode::Streaming);
            Ok(P2pStreamHandle {
                stream_id: id.clone(),
                torrent_id: hash,
                url: format!("http://127.0.0.1:42000/stream/{id}"),
                file_index: request.file_idx.unwrap_or(0),
                file_size: 100_000,
                mode: P2pStreamMode::Streaming,
            })
        })
    }

    fn open_download_stream(
        &self,
        request: P2pStreamRequest,
    ) -> BoxFuture<'_, Result<P2pStreamHandle, P2pError>> {
        Box::pin(async move {
            let hash = canonical_info_hash(&request.info_hash)?;
            let id = format!("dl-{hash}");
            self.sessions
                .lock()
                .unwrap()
                .insert(id.clone(), P2pStreamMode::Download);
            Ok(P2pStreamHandle {
                stream_id: id.clone(),
                torrent_id: hash,
                url: format!("http://127.0.0.1:42000/download/{id}"),
                file_index: request.file_idx.unwrap_or(0),
                file_size: 100_000,
                mode: P2pStreamMode::Download,
            })
        })
    }

    fn poll_stats(&self, stream_id: &str) -> BoxFuture<'_, Result<P2pStatsSnapshot, P2pError>> {
        let id = stream_id.to_owned();
        Box::pin(async move {
            if !self.sessions.lock().unwrap().contains_key(&id) {
                return Err(P2pError::NotFound(id));
            }
            Ok(P2pStatsSnapshot {
                download_bps: 4_000_000,
                upload_bps: 250_000,
                peers: 14,
                seeds: 8,
                buffer_pct: 25.0,
                total_pct: 40.0,
                downloaded: 40_000,
                verified: 40_000,
                delivered: 10_000,
                state: P2pStreamingState::Streaming {
                    local_url: format!("http://127.0.0.1:42000/stream/{id}"),
                },
            })
        })
    }

    fn close_session(&self, stream_id: &str) -> BoxFuture<'_, Result<(), P2pError>> {
        let id = stream_id.to_owned();
        Box::pin(async move {
            self.sessions.lock().unwrap().remove(&id);
            Ok(())
        })
    }

    fn reclaim_disk_cache(
        &self,
        _target_bytes: u64,
    ) -> BoxFuture<'_, Result<P2pCacheClearResult, P2pError>> {
        Box::pin(async move {
            if !self.sessions.lock().unwrap().is_empty() {
                return Err(P2pError::ActiveSession("active stream".to_owned()));
            }
            *self.reclaimed.lock().unwrap() += 1024;
            Ok(P2pCacheClearResult {
                reclaimed_bytes: 1024,
                remaining_bytes: 0,
                protected_bytes: 0,
            })
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, Result<(), P2pError>> {
        Box::pin(async move {
            self.sessions.lock().unwrap().clear();
            *self.shut_down.lock().unwrap() = true;
            Ok(())
        })
    }
}

#[tokio::test]
async fn mock_p2p_backend_lifecycle_matches_contract() {
    assert_eq!(STATS_POLL_INTERVAL, Duration::from_millis(250));
    let backend: Arc<dyn P2pBackend> = Arc::new(MockBackend::new());

    let req = P2pStreamRequest {
        info_hash: "3I42H3S6NNFQ2MSVX7XZKYAYSCX5QBYJ".to_owned(),
        file_idx: Some(1),
        filename: Some("movie.mkv".to_owned()),
        trackers: Vec::new(),
    };

    let play = backend.open_stream(req.clone()).await.unwrap();
    let dl = backend.open_download_stream(req).await.unwrap();
    assert_eq!(play.mode, P2pStreamMode::Streaming);
    assert_eq!(dl.mode, P2pStreamMode::Download);
    assert_eq!(backend.status().await.unwrap().active_streams, 2);

    let snap = backend.poll_stats(&play.stream_id).await.unwrap();
    assert_eq!(snap.download_bps, 4_000_000);
    assert_eq!(snap.upload_bps, 250_000);
    assert_eq!(snap.peers, 14);
    assert_eq!(snap.seeds, 8);
    assert_eq!(snap.buffer_pct, 25.0);
    assert_eq!(snap.total_pct, 40.0);
    assert_eq!(snap.downloaded, 40_000);
    assert_eq!(snap.verified, 40_000);
    assert_eq!(snap.delivered, 10_000);

    // Reclaim blocked while sessions active.
    assert!(matches!(
        backend.reclaim_disk_cache(0).await,
        Err(P2pError::ActiveSession(_))
    ));

    backend.close_session(&play.stream_id).await.unwrap();
    assert!(matches!(
        backend.poll_stats(&play.stream_id).await,
        Err(P2pError::NotFound(_))
    ));
    backend.close_session(&dl.stream_id).await.unwrap();
    assert_eq!(backend.reclaim_disk_cache(0).await.unwrap().reclaimed_bytes, 1024);
    backend.shutdown().await.unwrap();
    assert_eq!(backend.status().await.unwrap().active_streams, 0);
}

async fn serve_pack_bytes(body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut req = [0u8; 1024];
            let _ = stream.read(&mut req).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    format!("http://{addr}/nuvio_engine.bin")
}

#[tokio::test]
async fn lazy_binary_pack_install_verify_tamper_reject_and_uninstall() {
    let tmp = TempDirGuard::new("pack");
    let mgr = NuvioEnginePackManager::new(tmp.path());
    let artifact = current_platform_artifact().unwrap();

    let payload = b"mock-nuvio-engine-0.1.9-binary".to_vec();
    let payload_file = tmp.path().join("payload.bin");
    fs::write(&payload_file, &payload).unwrap();
    let expected_sha = sha256_file(&payload_file).unwrap();

    let url = serve_pack_bytes(payload).await;
    let spec = PackDownloadSpec {
        pack_name: NUVIO_ENGINE_PACK_NAME.to_owned(),
        version: NUVIO_ENGINE_VERSION.to_owned(),
        filename: artifact.filename.to_owned(),
        download_url: url,
        expected_sha256_hex: expected_sha.clone(),
        expected_ed25519_sig_hex: None,
        verifying_key_hex: None,
        max_bytes: 1024 * 1024,
        allow_private_network: true,
    };

    let mut phases = Vec::new();
    let installed = mgr
        .ensure_installed(&spec, |p| phases.push(p.phase))
        .await
        .unwrap();
    assert!(installed.binary_path.is_file());
    assert_eq!(installed.sha256_hex, expected_sha);
    assert!(phases.iter().any(|p| p == "done"));
    assert!(mgr.installed(Some(&expected_sha)).unwrap().is_some());

    // Uninstall removes pack cleanly.
    mgr.uninstall().unwrap();
    assert!(mgr.installed(None).unwrap().is_none());

    // Tampered download rejected with zero binary left behind.
    let bad_url = serve_pack_bytes(b"corrupted-engine-bytes".to_vec()).await;
    let bad_spec = PackDownloadSpec {
        download_url: bad_url,
        ..spec
    };
    assert!(mgr.ensure_installed(&bad_spec, |_| {}).await.is_err());
    assert!(mgr.installed(None).unwrap().is_none());
}

#[test]
fn gplv3_and_dependency_notice_inventory_is_complete() {
    assert_eq!(REQUIRED_LICENSE_NOTICES.len(), 8);
    let names: HashSet<&str> = REQUIRED_LICENSE_NOTICES.iter().map(|n| n.filename).collect();
    for required in [
        "NUVIO-ENGINE-LICENSE.txt",
        "THIRD_PARTY_NOTICES.md",
        "LIBTORRENT-COPYING.txt",
        "LIBTORRENT-LICENSE.txt",
        "TRY_SIGNAL-LICENSE.txt",
        "BOOST-LICENSE_1_0.txt",
        "OPENSSL-LICENSE.txt",
        "LLVM-MINGW-LICENSE.txt",
    ] {
        assert!(names.contains(required), "missing notice {required}");
    }

    let tmp = TempDirGuard::new("notices");
    let licenses = tmp.path().join("licenses");
    fs::create_dir_all(&licenses).unwrap();

    // Missing notices fail verification.
    assert!(verify_notice_files(&licenses, "windows").is_err());

    // Non-Windows requires 7 notices (LLVM-MINGW is Windows-only).
    for notice in REQUIRED_LICENSE_NOTICES {
        if !notice.windows_only {
            fs::write(licenses.join(notice.filename), format!("notice: {}", notice.license_spdx))
                .unwrap();
        }
    }
    verify_notice_files(&licenses, "linux").unwrap();
    verify_notice_files(&licenses, "macos").unwrap();
    assert!(verify_notice_files(&licenses, "windows").is_err());

    // Adding LLVM-MINGW completes Windows compliance.
    fs::write(licenses.join("LLVM-MINGW-LICENSE.txt"), "LLVM Apache-2.0 WITH LLVM-exception")
        .unwrap();
    verify_notice_files(&licenses, "windows").unwrap();
}
