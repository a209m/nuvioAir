use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use libloading::Library;

use crate::config::P2pEngineConfig;
use crate::error::P2pError;
use crate::models::{
    P2pEngineStats, P2pEvent, P2pEventType, P2pStreamMode, P2pStreamStats, P2pStreamingState,
    P2pTorrentFile,
};
use crate::pack::{NUVIO_ENGINE_PACK_NAME, NUVIO_ENGINE_VERSION, library_filename_for_os};

/// Exact C ABI version exported by `nuvio_engine` v0.1.9 (`NUVIO_ENGINE_API_VERSION 3U`).
pub const NUVIO_ENGINE_API_VERSION: u32 = 3;

/// Environment variable override for locating `nuvio_engine` directly.
pub const ENGINE_PATH_ENV: &str = "NUVIO_P2P_ENGINE_PATH";

pub const STATUS_OK: i32 = 0;
pub const STATUS_NO_EVENT: i32 = 7;

pub const TORRENT_SOURCE_MAGNET: i32 = 0;
pub const TORRENT_SOURCE_DATA: i32 = 1;

pub const MAX_NATIVE_FILE_COUNT: usize = 1_000_000;
pub const MAX_NATIVE_PATH_BYTES: usize = 16_384;

/// All 23 exact C ABI exports verified against `docs/phase0/legal-and-preflight.md` §2.1
/// and `nuvio_engine.dll` v0.1.9.
pub const NUVIO_ENGINE_EXPORTS: [&str; 23] = [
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

// ABI safety note (MinGW/MSVC):
// `nuvio_engine` v0.1.9 exposes NO `free_string` export because `version_string`,
// `protocol_backend_version`, and `status_message` return static `const char*` pointers owned by
// the library, and event/file strings are copied into caller-allocated `[u8; N]` buffers.
// Never pass any pointer returned by `nuvio_engine` to Rust's allocator; engine handles are
// released strictly via `nuvio_engine_destroy`.

#[repr(C)]
pub struct NativeConfig {
    pub struct_size: u32,
    pub data_directory: *const c_char,
    pub cache_directory: *const c_char,
    pub memory_cache_capacity_bytes: u64,
    pub disk_cache_capacity_bytes: u64,
    pub listen_port: u16,
    pub reserved0: u16,
    pub upload_mode: i32,
    pub upload_limit_bytes_per_second: u64,
    pub stream_inactivity_timeout_ms: u32,
    pub reserved1: u32,
    pub warm_torrent_timeout_ms: u32,
    pub reserved2: u32,
    pub tls_ca_bundle_path: *const c_char,
    pub torrent_profile: i32,
    pub storage_mode: i32,
    pub memory_storage_capacity_bytes: u64,
}

#[repr(C)]
pub struct NativeTorrentRequest {
    pub struct_size: u32,
    pub magnet_uri: *const c_char,
    pub source_type: i32,
    pub reserved0: u32,
    pub torrent_data: *const u8,
    pub torrent_data_size: usize,
}

#[repr(C)]
pub struct NativeStreamRequest {
    pub struct_size: u32,
    pub torrent_id: *const c_char,
    pub file_index: i32,
    pub flags: u32,
    pub filename_hint: *const c_char,
}

#[repr(C)]
pub struct NativeEvent {
    pub struct_size: u32,
    pub event_type: i32,
    pub sequence: u64,
    pub request_id: u64,
    pub dropped_events: u64,
    pub torrent_id: [u8; 65],
    pub message: [u8; 256],
    pub file_index: i32,
    pub reserved0: u32,
    pub file_size: u64,
    pub stream_id: [u8; 65],
    pub stream_url: [u8; 512],
}

#[repr(C)]
pub struct NativeFile {
    pub struct_size: u32,
    pub index: i32,
    pub offset: u64,
    pub size: u64,
    pub path_truncated: u8,
    pub reserved0: [u8; 7],
    pub path: [u8; 1024],
}

#[repr(C)]
pub struct NativeStats {
    pub struct_size: u32,
    pub active_torrents: u32,
    pub active_streams: u32,
    pub active_http_requests: u32,
    pub connected_peers: u32,
    pub connected_seeds: u32,
    pub pending_piece_reads: u32,
    pub reserved0: u32,
    pub download_rate_bytes_per_second: u64,
    pub upload_rate_bytes_per_second: u64,
    pub total_payload_download_bytes: u64,
    pub total_payload_upload_bytes: u64,
    pub memory_cache_capacity_bytes: u64,
    pub memory_cache_used_bytes: u64,
    pub memory_cache_hits: u64,
    pub memory_cache_misses: u64,
    pub memory_cache_evictions: u64,
    pub memory_cache_entries: u64,
    pub warm_torrents: u32,
    pub quiesced_torrents: u32,
    pub disk_cache_capacity_bytes: u64,
    pub disk_cache_used_bytes: u64,
    pub disk_cache_protected_bytes: u64,
    pub disk_cache_evictions: u64,
    pub disk_cache_reclaimed_bytes: u64,
    pub disk_cache_over_budget: u8,
    pub reserved1: [u8; 7],
    pub known_peers: u32,
    pub connect_candidates: u32,
    pub interested_peers: u32,
    pub unchoked_peers: u32,
    pub downloading_peers: u32,
    pub snubbed_peers: u32,
    pub pending_block_requests: u32,
    pub target_block_requests: u32,
    pub timed_out_block_requests: u32,
    pub connecting_peers: u32,
    pub handshaking_peers: u32,
    pub target_piece_peers: u32,
    pub target_piece_unchoked_peers: u32,
    pub target_piece_downloading_peers: u32,
    pub off_target_downloading_peers: u32,
    pub tracker_reply_events: u32,
    pub tracker_error_events: u32,
    pub dht_reply_events: u32,
    pub reserved2: u32,
    pub tracker_peers_returned: u64,
    pub dht_peers_returned: u64,
    pub peer_connect_events: u64,
    pub peer_disconnect_events: u64,
    pub peer_disconnect_timeouts: u64,
    pub peer_disconnect_connect_failures: u64,
    pub peer_disconnect_redundant: u64,
    pub peer_disconnect_turnover: u64,
    pub peer_disconnect_other: u64,
    pub torrent_finished_events: u64,
}

#[repr(C)]
pub struct NativeStreamStats {
    pub struct_size: u32,
    pub file_index: i32,
    pub file_size: u64,
    pub contiguous_ready_bytes: u64,
    pub verified_file_bytes: u64,
    pub delivered_bytes: u64,
    pub active_demands: u32,
    pub scheduled_pieces: u32,
    pub blocking_pieces: u32,
    pub primary_blocking_piece: i32,
    pub secondary_blocking_piece: i32,
    pub last_ready_piece: i32,
    pub primary_demand_start: u64,
    pub primary_demand_end: u64,
    pub secondary_demand_start: u64,
    pub secondary_demand_end: u64,
    pub schedule_revision: u64,
    pub connected_peers: u32,
    pub connected_seeds: u32,
    pub download_rate_bytes_per_second: u64,
}

const PTR_SIZE: usize = std::mem::size_of::<*const c_char>();
const _: () = {
    assert!(std::mem::offset_of!(NativeConfig, struct_size) == 0);
    assert!(std::mem::size_of::<NativeConfig>() >= 64 + 3 * PTR_SIZE);
    assert!(std::mem::size_of::<NativeConfig>() <= 96);
    assert!(std::mem::offset_of!(NativeTorrentRequest, struct_size) == 0);
    assert!(std::mem::size_of::<NativeTorrentRequest>() >= 8 + 3 * PTR_SIZE);
    assert!(std::mem::size_of::<NativeTorrentRequest>() <= 40);
    assert!(std::mem::offset_of!(NativeStreamRequest, struct_size) == 0);
    assert!(std::mem::size_of::<NativeStreamRequest>() >= 8 + 2 * PTR_SIZE);
    assert!(std::mem::size_of::<NativeStreamRequest>() <= 32);
};

const _: () = {
    assert!(std::mem::size_of::<NativeEvent>() == 960);
    assert!(std::mem::size_of::<NativeFile>() == 1056);
    assert!(std::mem::size_of::<NativeStats>() == 328);
    assert!(std::mem::size_of::<NativeStreamStats>() == 120);
};

type ApiVersionFn = unsafe extern "C" fn() -> u32;
type VersionStringFn = unsafe extern "C" fn() -> *const c_char;
type StatusMessageFn = unsafe extern "C" fn(i32) -> *const c_char;
type ConfigInitSizedFn = unsafe extern "C" fn(*mut NativeConfig, usize);
type TorrentRequestInitSizedFn = unsafe extern "C" fn(*mut NativeTorrentRequest, usize);
type EventInitSizedFn = unsafe extern "C" fn(*mut NativeEvent, usize);
type FileInitSizedFn = unsafe extern "C" fn(*mut NativeFile, usize);
type StreamRequestInitSizedFn = unsafe extern "C" fn(*mut NativeStreamRequest, usize);
type StatsInitSizedFn = unsafe extern "C" fn(*mut NativeStats, usize);
type StreamStatsInitSizedFn = unsafe extern "C" fn(*mut NativeStreamStats, usize);
type CreateFn = unsafe extern "C" fn(*const NativeConfig, *mut *mut c_void) -> i32;
type DestroyFn = unsafe extern "C" fn(*mut c_void);
type AddTorrentFn = unsafe extern "C" fn(*mut c_void, *const NativeTorrentRequest, *mut u64) -> i32;
type PollEventFn = unsafe extern "C" fn(*mut c_void, *mut NativeEvent) -> i32;
type GetFileCountFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut usize) -> i32;
type GetFileFn = unsafe extern "C" fn(*mut c_void, *const c_char, usize, *mut NativeFile) -> i32;
type PrepareStreamFn = unsafe extern "C" fn(*mut c_void, *const NativeStreamRequest, *mut u64) -> i32;
type RemoveTorrentFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut u64) -> i32;
type StopStreamFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut u64) -> i32;
type GetStatsFn = unsafe extern "C" fn(*mut c_void, *mut NativeStats) -> i32;
type GetStreamStatsFn =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut NativeStreamStats) -> i32;
type ReclaimDiskCacheFn = unsafe extern "C" fn(*mut c_void, u64, *mut u64) -> i32;

struct RawFunctions {
    api_version: ApiVersionFn,
    version_string: VersionStringFn,
    protocol_backend_version: VersionStringFn,
    status_message: StatusMessageFn,
    config_init_sized: ConfigInitSizedFn,
    torrent_request_init_sized: TorrentRequestInitSizedFn,
    event_init_sized: EventInitSizedFn,
    file_init_sized: FileInitSizedFn,
    stream_request_init_sized: StreamRequestInitSizedFn,
    stats_init_sized: StatsInitSizedFn,
    stream_stats_init_sized: StreamStatsInitSizedFn,
    create: CreateFn,
    destroy: DestroyFn,
    add_torrent: AddTorrentFn,
    poll_event: PollEventFn,
    get_file_count: GetFileCountFn,
    get_file: GetFileFn,
    prepare_stream: PrepareStreamFn,
    remove_torrent: RemoveTorrentFn,
    stop_stream: StopStreamFn,
    get_stats: GetStatsFn,
    get_stream_stats: GetStreamStatsFn,
    reclaim_disk_cache: ReclaimDiskCacheFn,
}

/// Loaded `nuvio_engine` dynamic library holding all 23 resolved C ABI symbols.
pub struct NuvioEngineLibrary {
    // `_library` is dropped after all `NuvioEngineHandle`s finish dropping because handles hold
    // an `Arc<NuvioEngineLibrary>`.
    _library: Library,
    path: PathBuf,
    fns: RawFunctions,
    api_version: u32,
    engine_version: String,
    backend_version: String,
}

// Safety: all resolved function pointers refer to immutable process-mapped code kept alive by
// `_library`, and `nuvio_engine` exposes a thread-safe C ABI.
unsafe impl Send for NuvioEngineLibrary {}
unsafe impl Sync for NuvioEngineLibrary {}

impl NuvioEngineLibrary {
    /// Returns candidate paths in priority order:
    /// 1. `NUVIO_P2P_ENGINE_PATH` env var (debug/test builds only)
    /// 2. `<data_dir>/packs/nuvio_engine/<version>/<lib>`
    /// 3. executable directory (`current_exe().parent()`)
    pub fn candidate_paths(data_dir: Option<&Path>) -> Vec<PathBuf> {
        Self::candidate_paths_inner(data_dir, cfg!(any(test, debug_assertions)))
    }

    pub(crate) fn candidate_paths_inner(
        data_dir: Option<&Path>,
        allow_env_override: bool,
    ) -> Vec<PathBuf> {
        let Ok(filename) = library_filename_for_os(std::env::consts::OS) else {
            return Vec::new();
        };
        let mut out = Vec::new();

        if allow_env_override
            && let Ok(env_path) = std::env::var(ENGINE_PATH_ENV)
        {
            let trimmed = env_path.trim();
            if !trimmed.is_empty() {
                out.push(PathBuf::from(trimmed));
            }
        }

        if let Some(dir) = data_dir {
            out.push(
                dir.join("packs")
                    .join(NUVIO_ENGINE_PACK_NAME)
                    .join(NUVIO_ENGINE_VERSION)
                    .join(filename),
            );
        }

        if let Ok(exe) = std::env::current_exe()
            && let Some(parent) = exe.parent()
        {
            out.push(parent.join(filename));
        }

        out
    }

    /// Resolves the first existing `nuvio_engine` library path from [`Self::candidate_paths`].
    pub fn resolve_path(data_dir: Option<&Path>) -> Option<PathBuf> {
        Self::candidate_paths(data_dir)
            .into_iter()
            .find(|p| p.is_file())
    }

    /// Loads `nuvio_engine` from the default search order (`env` -> `packs/` -> exe dir).
    pub fn load_default(data_dir: Option<&Path>) -> Result<Arc<Self>, P2pError> {
        let searched = Self::candidate_paths(data_dir);
        let found = searched
            .iter()
            .find(|p| p.is_file())
            .cloned()
            .ok_or(P2pError::NotInstalled { searched })?;
        Self::load_from_path(&found)
    }

    /// Loads `nuvio_engine` from an explicit file path, resolving all 23 exports and verifying
    /// `nuvio_engine_api_version() == 3`.
    pub fn load_from_path(path: &Path) -> Result<Arc<Self>, P2pError> {
        if !path.is_file() {
            return Err(P2pError::NotInstalled {
                searched: vec![path.to_path_buf()],
            });
        }

        let library = unsafe { Library::new(path) }.map_err(|e| P2pError::LoadFailed {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;

        let fns = RawFunctions {
            api_version: load_sym(&library, path, b"nuvio_engine_api_version\0")?,
            version_string: load_sym(&library, path, b"nuvio_engine_version_string\0")?,
            protocol_backend_version: load_sym(
                &library,
                path,
                b"nuvio_engine_protocol_backend_version\0",
            )?,
            status_message: load_sym(&library, path, b"nuvio_engine_status_message\0")?,
            config_init_sized: load_sym(&library, path, b"nuvio_engine_config_init_sized\0")?,
            torrent_request_init_sized: load_sym(
                &library,
                path,
                b"nuvio_engine_torrent_request_init_sized\0",
            )?,
            event_init_sized: load_sym(&library, path, b"nuvio_engine_event_init_sized\0")?,
            file_init_sized: load_sym(&library, path, b"nuvio_engine_file_init_sized\0")?,
            stream_request_init_sized: load_sym(
                &library,
                path,
                b"nuvio_engine_stream_request_init_sized\0",
            )?,
            stats_init_sized: load_sym(&library, path, b"nuvio_engine_stats_init_sized\0")?,
            stream_stats_init_sized: load_sym(
                &library,
                path,
                b"nuvio_engine_stream_stats_init_sized\0",
            )?,
            create: load_sym(&library, path, b"nuvio_engine_create\0")?,
            destroy: load_sym(&library, path, b"nuvio_engine_destroy\0")?,
            add_torrent: load_sym(&library, path, b"nuvio_engine_add_torrent\0")?,
            poll_event: load_sym(&library, path, b"nuvio_engine_poll_event\0")?,
            get_file_count: load_sym(&library, path, b"nuvio_engine_get_file_count\0")?,
            get_file: load_sym(&library, path, b"nuvio_engine_get_file\0")?,
            prepare_stream: load_sym(&library, path, b"nuvio_engine_prepare_stream\0")?,
            remove_torrent: load_sym(&library, path, b"nuvio_engine_remove_torrent\0")?,
            stop_stream: load_sym(&library, path, b"nuvio_engine_stop_stream\0")?,
            get_stats: load_sym(&library, path, b"nuvio_engine_get_stats\0")?,
            get_stream_stats: load_sym(&library, path, b"nuvio_engine_get_stream_stats\0")?,
            reclaim_disk_cache: load_sym(&library, path, b"nuvio_engine_reclaim_disk_cache\0")?,
        };

        let api_version = unsafe { (fns.api_version)() };
        if api_version != NUVIO_ENGINE_API_VERSION {
            return Err(P2pError::AbiMismatch {
                expected: NUVIO_ENGINE_API_VERSION,
                actual: api_version,
            });
        }

        let engine_version = read_borrowed_c_str(unsafe { (fns.version_string)() });
        let backend_version = read_borrowed_c_str(unsafe { (fns.protocol_backend_version)() });

        Ok(Arc::new(Self {
            _library: library,
            path: path.to_path_buf(),
            fns,
            api_version,
            engine_version,
            backend_version,
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn api_version(&self) -> u32 {
        self.api_version
    }

    pub fn engine_version(&self) -> &str {
        &self.engine_version
    }

    pub fn backend_version(&self) -> &str {
        &self.backend_version
    }

    pub fn status_message(&self, code: i32) -> String {
        read_borrowed_c_str(unsafe { (self.fns.status_message)(code) })
    }

    fn check_status(&self, code: i32) -> Result<(), P2pError> {
        if code == STATUS_OK {
            Ok(())
        } else {
            Err(P2pError::Native {
                code,
                message: self.status_message(code),
            })
        }
    }

    /// Creates a new RAII-managed engine instance handle.
    pub fn create_engine(
        self: &Arc<Self>,
        config: &P2pEngineConfig,
    ) -> Result<NuvioEngineHandle, P2pError> {
        let data_c = path_to_cstring(&config.data_directory, "data_directory")?;
        let cache_c = path_to_cstring(&config.cache_directory, "cache_directory")?;
        let tls_c = match config.tls_ca_bundle_path.as_deref() {
            Some(path) => Some(path_to_cstring(path, "tls_ca_bundle_path")?),
            None => None,
        };

        let mut raw_cfg: NativeConfig = unsafe { std::mem::zeroed() };
        unsafe {
            (self.fns.config_init_sized)(&mut raw_cfg, std::mem::size_of::<NativeConfig>());
        }
        raw_cfg.data_directory = data_c.as_ptr();
        raw_cfg.cache_directory = cache_c.as_ptr();
        raw_cfg.memory_cache_capacity_bytes = config.memory_cache_capacity_bytes;
        raw_cfg.disk_cache_capacity_bytes = config.disk_cache_capacity_bytes;
        raw_cfg.listen_port = config.listen_port;
        raw_cfg.upload_mode = config.upload_mode.native_value();
        raw_cfg.upload_limit_bytes_per_second = config.upload_limit_bytes_per_second;
        raw_cfg.stream_inactivity_timeout_ms = config.stream_inactivity_timeout_ms;
        raw_cfg.warm_torrent_timeout_ms = config.warm_torrent_timeout_ms;
        raw_cfg.tls_ca_bundle_path = tls_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        raw_cfg.torrent_profile = config.torrent_profile.native_value();
        raw_cfg.storage_mode = config.storage_mode.native_value();
        raw_cfg.memory_storage_capacity_bytes = config.memory_storage_capacity_bytes;

        let mut out_handle: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { (self.fns.create)(&raw_cfg, &mut out_handle) };
        self.check_status(rc)?;

        let nn = NonNull::new(out_handle).ok_or_else(|| P2pError::Native {
            code: rc,
            message: "nuvio_engine_create returned null handle".to_owned(),
        })?;

        Ok(NuvioEngineHandle {
            library: Arc::clone(self),
            ptr: Mutex::new(Some(EnginePtr(nn))),
        })
    }
}

struct EnginePtr(NonNull<c_void>);

// Safety: `nuvio_engine` handle ownership may move across threads; `Mutex` serializes every
// C ABI invocation and guarantees exclusive destruction on `shutdown` / `Drop`.
unsafe impl Send for EnginePtr {}

/// RAII wrapper around an opaque `nuvio_engine` instance handle.
///
/// Calls `nuvio_engine_destroy` exactly once on [`Self::shutdown`] or [`Drop`], and holds an
/// `Arc<NuvioEngineLibrary>` so the dynamic library cannot unload before the handle is destroyed.
pub struct NuvioEngineHandle {
    library: Arc<NuvioEngineLibrary>,
    ptr: Mutex<Option<EnginePtr>>,
}

impl NuvioEngineHandle {
    pub fn library(&self) -> &Arc<NuvioEngineLibrary> {
        &self.library
    }

    pub fn add_magnet(&self, magnet_uri: &str) -> Result<u64, P2pError> {
        let magnet_c = str_to_cstring(magnet_uri, "magnet_uri")?;
        self.with_handle(|ptr| {
            let mut req: NativeTorrentRequest = unsafe { std::mem::zeroed() };
            unsafe {
                (self.library.fns.torrent_request_init_sized)(
                    &mut req,
                    std::mem::size_of::<NativeTorrentRequest>(),
                );
            }
            req.magnet_uri = magnet_c.as_ptr();
            req.source_type = TORRENT_SOURCE_MAGNET;
            let mut request_id: u64 = 0;
            let rc = unsafe { (self.library.fns.add_torrent)(ptr, &req, &mut request_id) };
            self.library.check_status(rc)?;
            Ok(request_id)
        })
    }

    pub fn add_torrent_bytes(&self, torrent_data: &[u8]) -> Result<u64, P2pError> {
        if torrent_data.is_empty() {
            return Err(P2pError::InvalidArgument(
                "torrent_data must not be empty".to_owned(),
            ));
        }
        self.with_handle(|ptr| {
            let mut req: NativeTorrentRequest = unsafe { std::mem::zeroed() };
            unsafe {
                (self.library.fns.torrent_request_init_sized)(
                    &mut req,
                    std::mem::size_of::<NativeTorrentRequest>(),
                );
            }
            req.source_type = TORRENT_SOURCE_DATA;
            req.torrent_data = torrent_data.as_ptr();
            req.torrent_data_size = torrent_data.len();
            let mut request_id: u64 = 0;
            let rc = unsafe { (self.library.fns.add_torrent)(ptr, &req, &mut request_id) };
            self.library.check_status(rc)?;
            Ok(request_id)
        })
    }

    pub fn poll_event(&self) -> Result<Option<P2pEvent>, P2pError> {
        self.with_handle(|ptr| {
            let mut raw: NativeEvent = unsafe { std::mem::zeroed() };
            unsafe {
                (self.library.fns.event_init_sized)(&mut raw, std::mem::size_of::<NativeEvent>());
            }
            let rc = unsafe { (self.library.fns.poll_event)(ptr, &mut raw) };
            if rc == STATUS_NO_EVENT {
                return Ok(None);
            }
            self.library.check_status(rc)?;
            Ok(Some(P2pEvent {
                event_type: P2pEventType::from_native(raw.event_type),
                raw_type: raw.event_type,
                sequence: raw.sequence,
                request_id: raw.request_id,
                dropped_events: raw.dropped_events,
                torrent_id: decode_c_buf(&raw.torrent_id),
                message: decode_c_buf(&raw.message),
                file_index: raw.file_index,
                file_size: raw.file_size,
                stream_id: decode_c_buf(&raw.stream_id),
                stream_url: decode_c_buf(&raw.stream_url),
            }))
        })
    }

    pub fn files(&self, torrent_id: &str) -> Result<Vec<P2pTorrentFile>, P2pError> {
        let tid_c = str_to_cstring(torrent_id, "torrent_id")?;
        self.with_handle(|ptr| {
            let mut count: usize = 0;
            let rc =
                unsafe { (self.library.fns.get_file_count)(ptr, tid_c.as_ptr(), &mut count) };
            self.library.check_status(rc)?;
            if count > MAX_NATIVE_FILE_COUNT {
                return Err(P2pError::Native {
                    code: -1,
                    message: format!("file count {count} exceeds limit {MAX_NATIVE_FILE_COUNT}"),
                });
            }
            let mut out = Vec::with_capacity(count);
            for idx in 0..count {
                let mut raw: NativeFile = unsafe { std::mem::zeroed() };
                unsafe {
                    (self.library.fns.file_init_sized)(&mut raw, std::mem::size_of::<NativeFile>());
                }
                let frc =
                    unsafe { (self.library.fns.get_file)(ptr, tid_c.as_ptr(), idx, &mut raw) };
                self.library.check_status(frc)?;
                out.push(P2pTorrentFile {
                    index: raw.index,
                    offset: raw.offset,
                    size: raw.size,
                    path: decode_c_buf(&raw.path),
                    path_truncated: raw.path_truncated != 0,
                });
            }
            Ok(out)
        })
    }

    pub fn prepare_stream(
        &self,
        torrent_id: &str,
        file_index: Option<i32>,
        filename_hint: Option<&str>,
        mode: P2pStreamMode,
    ) -> Result<u64, P2pError> {
        let tid_c = str_to_cstring(torrent_id, "torrent_id")?;
        let hint_c = match filename_hint.map(str::trim).filter(|s| !s.is_empty()) {
            Some(hint) => Some(str_to_cstring(hint, "filename_hint")?),
            None => None,
        };
        self.with_handle(|ptr| {
            let mut req: NativeStreamRequest = unsafe { std::mem::zeroed() };
            unsafe {
                (self.library.fns.stream_request_init_sized)(
                    &mut req,
                    std::mem::size_of::<NativeStreamRequest>(),
                );
            }
            req.torrent_id = tid_c.as_ptr();
            req.file_index = file_index.unwrap_or(-1);
            req.flags = mode.native_flags();
            req.filename_hint = hint_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
            let mut request_id: u64 = 0;
            let rc = unsafe { (self.library.fns.prepare_stream)(ptr, &req, &mut request_id) };
            self.library.check_status(rc)?;
            Ok(request_id)
        })
    }

    pub fn stop_stream(&self, stream_id: &str) -> Result<u64, P2pError> {
        let sid_c = str_to_cstring(stream_id, "stream_id")?;
        self.with_handle(|ptr| {
            let mut request_id: u64 = 0;
            let rc =
                unsafe { (self.library.fns.stop_stream)(ptr, sid_c.as_ptr(), &mut request_id) };
            self.library.check_status(rc)?;
            Ok(request_id)
        })
    }

    pub fn remove_torrent(&self, torrent_id: &str) -> Result<u64, P2pError> {
        let tid_c = str_to_cstring(torrent_id, "torrent_id")?;
        self.with_handle(|ptr| {
            let mut request_id: u64 = 0;
            let rc =
                unsafe { (self.library.fns.remove_torrent)(ptr, tid_c.as_ptr(), &mut request_id) };
            self.library.check_status(rc)?;
            Ok(request_id)
        })
    }

    pub fn stats(&self) -> Result<P2pEngineStats, P2pError> {
        self.with_handle(|ptr| {
            let mut raw: NativeStats = unsafe { std::mem::zeroed() };
            unsafe {
                (self.library.fns.stats_init_sized)(&mut raw, std::mem::size_of::<NativeStats>());
            }
            let rc = unsafe { (self.library.fns.get_stats)(ptr, &mut raw) };
            self.library.check_status(rc)?;
            Ok(P2pEngineStats {
                active_torrents: raw.active_torrents,
                active_streams: raw.active_streams,
                active_http_requests: raw.active_http_requests,
                connected_peers: raw.connected_peers,
                connected_seeds: raw.connected_seeds,
                pending_piece_reads: raw.pending_piece_reads,
                download_rate_bps: raw.download_rate_bytes_per_second,
                upload_rate_bps: raw.upload_rate_bytes_per_second,
                total_payload_download_bytes: raw.total_payload_download_bytes,
                total_payload_upload_bytes: raw.total_payload_upload_bytes,
                memory_cache_capacity_bytes: raw.memory_cache_capacity_bytes,
                memory_cache_used_bytes: raw.memory_cache_used_bytes,
                memory_cache_hits: raw.memory_cache_hits,
                memory_cache_misses: raw.memory_cache_misses,
                memory_cache_evictions: raw.memory_cache_evictions,
                memory_cache_entries: raw.memory_cache_entries,
                warm_torrents: raw.warm_torrents,
                quiesced_torrents: raw.quiesced_torrents,
                disk_cache_capacity_bytes: raw.disk_cache_capacity_bytes,
                disk_cache_used_bytes: raw.disk_cache_used_bytes,
                disk_cache_protected_bytes: raw.disk_cache_protected_bytes,
                disk_cache_evictions: raw.disk_cache_evictions,
                disk_cache_reclaimed_bytes: raw.disk_cache_reclaimed_bytes,
                disk_cache_over_budget: raw.disk_cache_over_budget != 0,
                known_peers: raw.known_peers,
                connect_candidates: raw.connect_candidates,
                interested_peers: raw.interested_peers,
                unchoked_peers: raw.unchoked_peers,
                downloading_peers: raw.downloading_peers,
                snubbed_peers: raw.snubbed_peers,
                pending_block_requests: raw.pending_block_requests,
                target_block_requests: raw.target_block_requests,
                timed_out_block_requests: raw.timed_out_block_requests,
                connecting_peers: raw.connecting_peers,
                handshaking_peers: raw.handshaking_peers,
                target_piece_peers: raw.target_piece_peers,
                target_piece_unchoked_peers: raw.target_piece_unchoked_peers,
                target_piece_downloading_peers: raw.target_piece_downloading_peers,
                off_target_downloading_peers: raw.off_target_downloading_peers,
                tracker_reply_events: raw.tracker_reply_events,
                tracker_error_events: raw.tracker_error_events,
                dht_reply_events: raw.dht_reply_events,
                tracker_peers_returned: raw.tracker_peers_returned,
                dht_peers_returned: raw.dht_peers_returned,
                peer_connect_events: raw.peer_connect_events,
                peer_disconnect_events: raw.peer_disconnect_events,
                peer_disconnect_timeouts: raw.peer_disconnect_timeouts,
                peer_disconnect_connect_failures: raw.peer_disconnect_connect_failures,
                peer_disconnect_redundant: raw.peer_disconnect_redundant,
                peer_disconnect_turnover: raw.peer_disconnect_turnover,
                peer_disconnect_other: raw.peer_disconnect_other,
                torrent_finished_events: raw.torrent_finished_events,
            })
        })
    }

    pub fn stream_stats(&self, stream_id: &str) -> Result<P2pStreamStats, P2pError> {
        let sid_c = str_to_cstring(stream_id, "stream_id")?;
        self.with_handle(|ptr| {
            let mut raw: NativeStreamStats = unsafe { std::mem::zeroed() };
            unsafe {
                (self.library.fns.stream_stats_init_sized)(
                    &mut raw,
                    std::mem::size_of::<NativeStreamStats>(),
                );
            }
            let rc = unsafe { (self.library.fns.get_stream_stats)(ptr, sid_c.as_ptr(), &mut raw) };
            self.library.check_status(rc)?;
            Ok(P2pStreamStats {
                file_index: raw.file_index,
                file_size: raw.file_size,
                contiguous_ready_bytes: raw.contiguous_ready_bytes,
                verified_file_bytes: raw.verified_file_bytes,
                delivered_bytes: raw.delivered_bytes,
                active_demands: raw.active_demands,
                scheduled_pieces: raw.scheduled_pieces,
                blocking_pieces: raw.blocking_pieces,
                primary_blocking_piece: raw.primary_blocking_piece,
                secondary_blocking_piece: raw.secondary_blocking_piece,
                last_ready_piece: raw.last_ready_piece,
                primary_demand_start: raw.primary_demand_start,
                primary_demand_end: raw.primary_demand_end,
                secondary_demand_start: raw.secondary_demand_start,
                secondary_demand_end: raw.secondary_demand_end,
                schedule_revision: raw.schedule_revision,
                connected_peers: raw.connected_peers,
                connected_seeds: raw.connected_seeds,
                download_rate_bps: raw.download_rate_bytes_per_second,
            })
        })
    }

    pub fn reclaim_disk_cache(&self, target_bytes: u64) -> Result<u64, P2pError> {
        self.with_handle(|ptr| {
            let mut request_id: u64 = 0;
            let rc = unsafe {
                (self.library.fns.reclaim_disk_cache)(ptr, target_bytes, &mut request_id)
            };
            self.library.check_status(rc)?;
            Ok(request_id)
        })
    }

    /// Idempotently destroys the native engine handle after in-flight FFI calls finish.
    pub fn shutdown(&self) {
        let taken = self
            .ptr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(EnginePtr(nn)) = taken {
            unsafe { (self.library.fns.destroy)(nn.as_ptr()) };
        }
    }

    fn with_handle<T>(&self, f: impl FnOnce(*mut c_void) -> Result<T, P2pError>) -> Result<T, P2pError> {
        let guard = self
            .ptr
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ptr = guard
            .as_ref()
            .map(|h| h.0.as_ptr())
            .ok_or_else(|| P2pError::Native {
                code: -1,
                message: "nuvio_engine handle has been shut down".to_owned(),
            })?;
        f(ptr)
    }
}

impl Drop for NuvioEngineHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Converts an unsolicited `StreamStopped` event (`request_id == 0`) into a terminal error state.
pub fn unexpected_stream_stop_error(
    request_id: u64,
    event_stream_id: Option<&str>,
    current_stream_id: Option<&str>,
    message: Option<&str>,
    fallback_message: &str,
) -> Option<P2pStreamingState> {
    if request_id != 0 {
        return None;
    }
    let current = current_stream_id?;
    if event_stream_id != Some(current) {
        return None;
    }
    let msg = message
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_message);
    Some(P2pStreamingState::Error {
        message: msg.to_owned(),
    })
}

/// Converts an unsolicited `TorrentError` event (`request_id == 0`) into a terminal error state.
pub fn unexpected_torrent_error(
    request_id: u64,
    event_torrent_id: Option<&str>,
    current_torrent_id: Option<&str>,
    message: Option<&str>,
    fallback_message: &str,
) -> Option<P2pStreamingState> {
    if request_id != 0 {
        return None;
    }
    let current = current_torrent_id?;
    if event_torrent_id != Some(current) {
        return None;
    }
    let msg = message
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_message);
    Some(P2pStreamingState::Error {
        message: msg.to_owned(),
    })
}

fn load_sym<T: Copy>(lib: &Library, path: &Path, name: &[u8]) -> Result<T, P2pError> {
    unsafe { lib.get::<T>(name) }
        .map(|sym| *sym)
        .map_err(|e| P2pError::LoadFailed {
            path: path.to_path_buf(),
            reason: format!(
                "missing export '{}': {e}",
                String::from_utf8_lossy(name).trim_end_matches('\0')
            ),
        })
}

fn read_borrowed_c_str(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // Copies immediately into Rust-owned String; never frees the foreign pointer.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn decode_c_buf(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn str_to_cstring(value: &str, field: &str) -> Result<CString, P2pError> {
    CString::new(value)
        .map_err(|_| P2pError::InvalidArgument(format!("{field} contains interior NUL byte")))
}

fn path_to_cstring(path: &Path, field: &str) -> Result<CString, P2pError> {
    let raw = path.to_string_lossy();
    if raw.len() > MAX_NATIVE_PATH_BYTES {
        return Err(P2pError::InvalidArgument(format!(
            "{field} exceeds maximum length ({MAX_NATIVE_PATH_BYTES} bytes)"
        )));
    }
    str_to_cstring(&raw, field)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use super::{ENGINE_PATH_ENV, NuvioEngineHandle, NuvioEngineLibrary};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn engine_handle_is_send_and_sync_via_mutex() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<NuvioEngineHandle>();
    }

    #[test]
    fn candidate_paths_inner_ignores_env_override_in_release_mode() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os(ENGINE_PATH_ENV);
        let injected = PathBuf::from("/custom/override/libnuvio_engine.so");
        unsafe {
            std::env::set_var(ENGINE_PATH_ENV, &injected);
        }

        let release = NuvioEngineLibrary::candidate_paths_inner(Some(Path::new("/data")), false);
        let dev = NuvioEngineLibrary::candidate_paths_inner(Some(Path::new("/data")), true);

        match prev {
            Some(v) => unsafe { std::env::set_var(ENGINE_PATH_ENV, v) },
            None => unsafe { std::env::remove_var(ENGINE_PATH_ENV) },
        }

        assert!(
            !release.contains(&injected),
            "release candidate paths must ignore {ENGINE_PATH_ENV}"
        );
        assert_eq!(dev.first(), Some(&injected));
    }
}
