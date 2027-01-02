//! Lazy-downloaded P2P engine (`P2pBackend` trait + direct 23-export `nuvio_engine` v0.1.9 FFI, P0-12, P1-24).

pub mod abi;
pub mod backend;
pub mod config;
pub mod error;
pub mod magnet;
pub mod models;
pub mod pack;

pub use abi::{
    ENGINE_PATH_ENV, NUVIO_ENGINE_API_VERSION, NUVIO_ENGINE_EXPORTS, NativeConfig, NativeEvent,
    NativeFile, NativeStats, NativeStreamRequest, NativeStreamStats, NativeTorrentRequest,
    NuvioEngineHandle, NuvioEngineLibrary, STATUS_NO_EVENT, STATUS_OK, TORRENT_SOURCE_DATA,
    TORRENT_SOURCE_MAGNET, unexpected_stream_stop_error, unexpected_torrent_error,
};
pub use backend::{BoxFuture, NuvioEngineBackend, P2pBackend, resolve_engine_path};
pub use config::{
    CURRENT_CONSENT_POLICY_VERSION, DEFAULT_MEMORY_CACHE_CAPACITY_BYTES,
    DEFAULT_WARM_TORRENT_TIMEOUT_MS, GIB, MAX_DESKTOP_MEMORY_STORAGE_BYTES, METADATA_TIMEOUT, MIB,
    MIN_MEMORY_STORAGE_BYTES, PLAYBACK_METADATA_TIMEOUT, P2pCacheSize, P2pConsent,
    P2pEngineConfig, P2pEngineConfigKey,
    P2pSettings, P2pStorageMode, P2pTorrentProfile, P2pUploadMode, PROFILE_SETTINGS_NAMESPACE,
    SAMPLE_LOG_INTERVAL, STATS_POLL_INTERVAL, auto_memory_storage_capacity_bytes,
    build_engine_config, desktop_memory_storage_capacity_bytes, evict_disk_cache_dir,
    migrate_nested_payload_directory,
};
pub use error::P2pError;
pub use magnet::{
    DEFAULT_TRACKERS, build_magnet_uri, build_magnet_uri_with_defaults, canonical_info_hash,
    dedupe_trackers, merge_with_default_trackers,
};
pub use models::{
    P2pCacheClearResult, P2pCacheState, P2pEngineStats, P2pEvent, P2pEventType, P2pOpenProgress,
    P2pStatsSnapshot, P2pStatus, P2pStreamHandle, P2pStreamMode, P2pStreamRequest,
    P2pStreamStats, P2pStreamingState, P2pTorrentFile,
};
pub use pack::{
    ENGINE_ARTIFACTS, NUVIO_ENGINE_BACKEND_VERSION, NUVIO_ENGINE_PACK_NAME,
    NUVIO_ENGINE_SOURCE_COMMIT, NUVIO_ENGINE_SOURCE_URL, NUVIO_ENGINE_VERSION,
    NuvioEngineArtifact, NuvioEnginePackInfo, NuvioEnginePackManager, P2pLegalNotice,
    REQUIRED_LICENSE_NOTICES, current_platform_artifact, library_filename_for_os,
    platform_artifact, verify_notice_files,
};
