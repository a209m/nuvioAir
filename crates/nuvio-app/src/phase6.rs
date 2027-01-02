//! Phase 6 `AppFacade` methods & DTOs: P2P (`nuvio-p2p`), Usenet (`nuvio-usenet`),
//! 4 Media Servers (`jellyfin`/`emby`/`plex`/`silo`), and Resumable Downloads.
//! Zero `tauri::*` imports — shared identically by Stack A and future Stack C.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use nuvio_core::{AppError, PackDownloadSpec, PackProgress};
use nuvio_p2p::{
    CURRENT_CONSENT_POLICY_VERSION, NUVIO_ENGINE_PACK_NAME, NUVIO_ENGINE_VERSION,
    NuvioEngineBackend, NuvioEngineLibrary, P2pBackend, P2pCacheClearResult, P2pConsent,
    P2pSettings, P2pStatsSnapshot, P2pStorageMode, P2pStreamHandle, P2pStreamRequest,
    current_platform_artifact, evict_disk_cache_dir,
};
use nuvio_streams::{StreamBehaviorHints, StreamItem, StreamProxyHeaders, StreamSubtitle};
use nuvio_streams::downloads::{
    DownloadEnqueueRequest, DownloadEngine, DownloadItem, DownloadProgressEvent, DownloadStatus,
    DownloadTorrentSource, P2pDownloadHook, P2pDownloadStream, clamp_concurrency,
};
use nuvio_streams::servers::{
    EMBY_ID, JELLYFIN_ID, PLEX_ID, PlexAccount, PlexPinStatus, PlexServer, SILO_ID,
    ServerConnection, ServerLibrary, ServerSession, SiloProvider,
};
use nuvio_usenet::{
    NZB_CACHE_DIR_NAME, NntpTestReport, NntpTestResult, SIDECAR_PROTOCOL_VERSION, TunePlan,
    USENET_PACK_NAME, UsenetConfiguration, UsenetIndexer, UsenetProvider, UsenetSort,
    UsenetSourceConfiguration, hydrate_indexer_api_key, hydrate_provider_credentials,
    indexer_api_key_vault_key, provider_password_vault_key, provider_username_vault_key,
    store_indexer_api_key, store_provider_credentials,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::facade::AppFacade;
use crate::host::AppEvent;
use crate::ipc::mask_hint;

pub const NS_USENET_SOURCES: &str = "usenet_sources";
pub const NS_USENET_CONFIG: &str = "usenet_config";
pub const KV_DOWNLOADS_CONCURRENCY: &str = "downloads_concurrency";
const DEFAULT_USENET_VERSION: &str = "0.1.0";

// ---- P2P DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pStatusDto {
    pub consent_accepted: bool,
    pub enabled: bool,
    pub installed: bool,
    pub running: bool,
    pub engine_version: Option<String>,
    pub cache_mode: String,
    pub cache_limit_mb: u64,
    pub upload_policy: String,
    pub disk_cache_used_bytes: u64,
}

/// `P2pDownloadHook` bridging `DownloadEngine` directly to `NuvioEngineBackend`.
pub(crate) struct BackendP2pDownloadHook {
    backend: Arc<NuvioEngineBackend>,
}

impl BackendP2pDownloadHook {
    pub fn new(backend: Arc<NuvioEngineBackend>) -> Self {
        Self { backend }
    }
}

impl P2pDownloadHook for BackendP2pDownloadHook {
    fn open_download_stream<'a>(
        &'a self,
        source: &'a DownloadTorrentSource,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<P2pDownloadStream, AppError>> + Send + 'a>> {
        Box::pin(async move {
            let req = P2pStreamRequest {
                info_hash: source.info_hash.clone(),
                file_idx: source.file_idx.map(|i| i as i32),
                filename: source.filename.clone(),
                trackers: source.trackers.clone(),
            };
            let handle = self
                .backend
                .open_download_stream(req)
                .await
                .map_err(|e| AppError::Platform(e.to_string()))?;
            Ok(P2pDownloadStream {
                id: handle.stream_id,
                url: handle.url,
            })
        })
    }

    fn close_download_stream<'a>(
        &'a self,
        stream_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        let id = stream_id.to_owned();
        Box::pin(async move {
            let _ = self.backend.close_session(&id).await;
        })
    }
}

// ---- Usenet DTOs (STRICTLY REDACTED — ZERO PLAINTEXT PASSWORDS OR API KEYS) ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsenetStatusDto {
    pub installed: bool,
    pub running: bool,
    pub version: Option<String>,
    pub port: Option<u16>,
    pub active_sessions: u32,
    pub max_concurrency: u32,
    pub cache_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsenetProviderDto {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: String,
    pub has_password: bool,
    pub password_hint: Option<String>,
    pub connections: u32,
    pub enabled: bool,
    pub priority: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsenetIndexerDto {
    pub id: String,
    pub name: String,
    pub api_url: String,
    pub api_path: String,
    pub has_api_key: bool,
    pub api_key_hint: Option<String>,
    pub enabled: bool,
    pub priority: u8,
    pub fetch_results_limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsenetSourcesDto {
    pub enabled: bool,
    pub first_use_accepted: bool,
    pub providers: Vec<UsenetProviderDto>,
    pub indexers: Vec<UsenetIndexerDto>,
    pub configuration: UsenetConfiguration,
    pub sort: UsenetSort,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsenetProviderSaveInput {
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_nntp_port")]
    pub port: u16,
    #[serde(default = "default_true")]
    pub tls: bool,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub clear_password: bool,
    #[serde(default = "default_conns")]
    pub connections: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsenetIndexerSaveInput {
    pub id: String,
    pub name: String,
    pub api_url: String,
    #[serde(default)]
    pub api_path: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default)]
    pub fetch_results_limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsenetSourcesSaveInput {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub first_use_accepted: bool,
    #[serde(default)]
    pub providers: Vec<UsenetProviderSaveInput>,
    #[serde(default)]
    pub indexers: Vec<UsenetIndexerSaveInput>,
    #[serde(default)]
    pub configuration: Option<UsenetConfiguration>,
    #[serde(default)]
    pub sort: Option<UsenetSort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsenetTestResultDto {
    pub result: String,
    pub connect_ms: u64,
    pub auth_ms: u64,
    pub total_ms: u64,
    pub used_starttls: bool,
}

impl From<NntpTestReport> for UsenetTestResultDto {
    fn from(r: NntpTestReport) -> Self {
        let result = match r.result {
            NntpTestResult::Success => "success",
            NntpTestResult::Auth => "auth_failed",
            NntpTestResult::Tls => "tls_failed",
            NntpTestResult::Refused => "connection_refused",
            NntpTestResult::Unreachable => "timeout",
            NntpTestResult::PrivateNetwork | NntpTestResult::Invalid => "error",
        };
        Self {
            result: result.to_owned(),
            connect_ms: r.connect_ms,
            auth_ms: r.auth_ms,
            total_ms: r.total_ms,
            used_starttls: r.used_starttls,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuneRecommendationDto {
    pub connections: u32,
    pub buffer_profile: String,
}

const fn default_nntp_port() -> u16 {
    563
}
const fn default_conns() -> u32 {
    20
}
const fn default_priority() -> u8 {
    1
}
const fn default_true() -> bool {
    true
}

// ---- Media Servers DTOs (STRICTLY REDACTED — ZERO TOKENS) ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConnectionDto {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    pub address: String,
    pub remote_server_id: String,
    pub remote_user_id: String,
    pub user_name: String,
    pub libraries: Vec<ServerLibrary>,
    pub enabled: bool,
    pub use_catalog_metadata: bool,
    pub import_watch_state: bool,
}

impl From<ServerConnection> for ServerConnectionDto {
    fn from(c: ServerConnection) -> Self {
        Self {
            id: c.id,
            provider_id: c.provider_id,
            name: c.name,
            address: c.address,
            remote_server_id: c.remote_server_id,
            remote_user_id: c.remote_user_id,
            user_name: c.user_name,
            libraries: c.libraries,
            enabled: c.enabled,
            use_catalog_metadata: c.use_catalog_metadata,
            import_watch_state: c.import_watch_state,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JellyfinEmbySignInInput {
    pub provider_id: String,
    #[serde(default, alias = "display_name")]
    pub name: Option<String>,
    #[serde(alias = "address")]
    pub url: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlexPinStartDto {
    pub pin_id: u64,
    pub code: String,
    pub auth_url: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlexServerCandidateDto {
    pub machine_id: String,
    pub name: String,
    pub address: String,
    pub addresses: Vec<String>,
    pub owned: bool,
    pub local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlexPinPollDto {
    pub status: String,
    pub servers: Vec<PlexServerCandidateDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiloLoginInput {
    #[serde(default, alias = "display_name")]
    pub name: Option<String>,
    #[serde(alias = "address")]
    pub url: String,
    pub username: String,
    pub password: String,
}

pub(crate) struct PendingPlexAuth {
    pub server: PlexServer,
    pub account: PlexAccount,
    pub created_at: Instant,
}

// ---- Downloads DTOs ----

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DownloadSubtitleInput {
    pub url: String,
    pub language: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DownloadEnqueueInput {
    pub content_id: String,
    pub content_type: String,
    pub title: String,
    #[serde(default)]
    pub episode_title: Option<String>,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub poster: Option<String>,
    #[serde(default)]
    pub backdrop: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub stream_title: Option<String>,
    #[serde(default)]
    pub addon_name: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub info_hash: Option<String>,
    #[serde(default)]
    pub file_idx: Option<usize>,
    /// Kept for serde wire compatibility; IPC values are ignored and derived server-side
    /// in `AppFacade::downloads_enqueue`.
    #[serde(default)]
    pub is_media_server_download: bool,
    #[serde(default)]
    pub subtitles: Vec<DownloadSubtitleInput>,
}

fn redact_download_item(mut item: DownloadItem) -> DownloadItem {
    item.meta.source_headers.clear();
    for sub in &mut item.meta.source_subtitles {
        sub.headers = None;
    }
    item
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadEnqueueOutcomeDto {
    pub id: String,
    pub replaced: bool,
    pub local_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadProgressEventDto {
    pub id: String,
    pub status: DownloadStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bytes_per_sec: Option<u64>,
    pub error_message: Option<String>,
}

impl From<DownloadProgressEvent> for DownloadProgressEventDto {
    fn from(e: DownloadProgressEvent) -> Self {
        Self {
            id: e.id,
            status: e.status,
            downloaded_bytes: e.downloaded_bytes,
            total_bytes: e.total_bytes,
            speed_bytes_per_sec: e.speed_bytes_per_sec,
            error_message: e.error_message,
        }
    }
}

pub(crate) fn spawn_download_progress_relay(
    engine: &Arc<DownloadEngine>,
    out_tx: broadcast::Sender<DownloadProgressEventDto>,
) -> Option<tokio::task::JoinHandle<()>> {
    let handle = tokio::runtime::Handle::try_current().ok()?;
    let mut rx = engine.subscribe();
    Some(handle.spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let _ = out_tx.send(DownloadProgressEventDto::from(ev));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }))
}

fn dir_size_bytes_safe(root: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            total = total.saturating_add(dir_size_bytes_safe(&path));
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

struct PackEnvValues<'a> {
    url: Option<&'a str>,
    sha256: Option<&'a str>,
    sig: Option<&'a str>,
    pubkey: Option<&'a str>,
}

pub(crate) fn build_pack_spec_from_env(
    pack_name: &str,
    version: &str,
    filename: &str,
    prefix: &str,
) -> Result<PackDownloadSpec, AppError> {
    let url = std::env::var(format!("{prefix}_URL")).ok();
    let sha256 = std::env::var(format!("{prefix}_SHA256")).ok();
    let sig = std::env::var(format!("{prefix}_SIG")).ok();
    let pubkey = std::env::var(format!("{prefix}_PUBKEY")).ok();
    build_pack_spec_from_values(
        pack_name,
        version,
        filename,
        prefix,
        PackEnvValues {
            url: url.as_deref(),
            sha256: sha256.as_deref(),
            sig: sig.as_deref(),
            pubkey: pubkey.as_deref(),
        },
    )
}

fn build_pack_spec_from_values(
    pack_name: &str,
    version: &str,
    filename: &str,
    prefix: &str,
    values: PackEnvValues<'_>,
) -> Result<PackDownloadSpec, AppError> {
    let url = values
        .url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            AppError::InvalidArgument(format!(
                "{pack_name} pack download URL is not configured (set {prefix}_URL and {prefix}_SHA256)."
            ))
        })?;
    let sha256 = values
        .sha256
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            AppError::InvalidArgument(format!(
                "{pack_name} pack SHA-256 is not configured (set {prefix}_SHA256)."
            ))
        })?;
    let sig = values
        .sig
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let pubkey = values
        .pubkey
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(PackDownloadSpec {
        pack_name: pack_name.to_owned(),
        version: version.to_owned(),
        filename: filename.to_owned(),
        download_url: url,
        expected_sha256_hex: sha256,
        expected_ed25519_sig_hex: sig,
        verifying_key_hex: pubkey,
        max_bytes: 256 * 1024 * 1024,
        allow_private_network: false,
    })
}

fn make_connection_id(provider_id: &str, remote_server_id: &str, remote_user_id: &str) -> String {
    let raw = format!("{provider_id}_{remote_server_id}_{remote_user_id}");
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if sanitized.is_empty() {
        format!("{provider_id}_conn")
    } else {
        sanitized
    }
}

pub(crate) fn usenet_sidecar_filename() -> &'static str {
    if cfg!(target_os = "windows") {
        "nuvio-usenet.exe"
    } else {
        "nuvio-usenet"
    }
}

pub(crate) fn usenet_pack_version() -> String {
    std::env::var("NUVIO_USENET_PACK_VERSION")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_USENET_VERSION.to_owned())
}

pub fn load_usenet_config_from_storage(
    storage: &nuvio_core::AppStorage,
    profile_index: i64,
) -> UsenetConfiguration {
    storage
        .get_profile_setting(profile_index, NS_USENET_CONFIG)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<UsenetConfiguration>(&raw).ok())
        .unwrap_or_default()
        .sanitized()
}

const MAX_LEGACY_ENGINE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LEGACY_ENGINE_SUBDIRS: usize = 16;
const MAX_P2P_TRACKERS: usize = 64;
const MAX_P2P_TRACKER_LEN: usize = 512;

fn sanitize_p2p_trackers(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in raw {
        if out.len() >= MAX_P2P_TRACKERS {
            break;
        }
        let mut s = entry.trim();
        if s.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("tracker:")) {
            s = s[8..].trim();
        }
        if s.is_empty() || s.len() > MAX_P2P_TRACKER_LEN || s.chars().any(|c| c.is_control()) {
            continue;
        }
        let lower = s.to_ascii_lowercase();
        let valid_scheme = ["udp://", "http://", "https://", "ws://", "wss://"]
            .iter()
            .any(|p| lower.starts_with(p) && s.len() > p.len());
        if !valid_scheme {
            continue;
        }
        if seen.insert(s.to_owned()) {
            out.push(s.to_owned());
        }
    }
    out
}

fn collect_legacy_engine_candidates(
    legacy_engine_root: &Path,
    filename: &str,
) -> Vec<(std::time::SystemTime, PathBuf)> {
    let Ok(root_meta) = fs::symlink_metadata(legacy_engine_root) else {
        return Vec::new();
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Vec::new();
    }
    let Ok(canon_root) = fs::canonicalize(legacy_engine_root) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&canon_root) else {
        return Vec::new();
    };

    let mut candidates = Vec::new();
    let mut subdirs_scanned = 0usize;
    let push_if_valid = |candidate: PathBuf, out: &mut Vec<(std::time::SystemTime, PathBuf)>| {
        let Ok(meta) = fs::symlink_metadata(&candidate) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return;
        }
        let len = meta.len();
        if len == 0 || len > MAX_LEGACY_ENGINE_BYTES {
            return;
        }
        let Ok(canon_file) = fs::canonicalize(&candidate) else {
            return;
        };
        if !canon_file.starts_with(&canon_root) {
            return;
        }
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        out.push((mtime, canon_file));
    };

    push_if_valid(canon_root.join(filename), &mut candidates);
    for entry in entries.flatten() {
        if subdirs_scanned >= MAX_LEGACY_ENGINE_SUBDIRS {
            break;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        subdirs_scanned += 1;
        push_if_valid(path.join(filename), &mut candidates);
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates
}

fn import_legacy_nuvio_engine_from_root(
    legacy_engine_root: &Path,
    data_dir: &Path,
    filename: &str,
    verify_load: bool,
) -> bool {
    let candidates = collect_legacy_engine_candidates(legacy_engine_root, filename);
    if candidates.is_empty() {
        return false;
    }

    let dest_dir = data_dir
        .join("packs")
        .join(NUVIO_ENGINE_PACK_NAME)
        .join(NUVIO_ENGINE_VERSION);
    if fs::create_dir_all(&dest_dir).is_err() {
        return false;
    }
    let dest = dest_dir.join(filename);
    let tmp = dest_dir.join(format!(".tmp.{}.{filename}", std::process::id()));

    for (_, src) in candidates {
        let _ = fs::remove_file(&tmp);
        let Ok(src_file) = fs::File::open(&src) else {
            continue;
        };
        let Ok(src_meta) = src_file.metadata() else {
            continue;
        };
        let src_len = src_meta.len();
        if !src_meta.is_file() || src_len == 0 || src_len > MAX_LEGACY_ENGINE_BYTES {
            continue;
        }
        let Ok(mut tmp_file) = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
        else {
            continue;
        };
        let copied = std::io::copy(&mut src_file.take(MAX_LEGACY_ENGINE_BYTES + 1), &mut tmp_file);
        let flushed = tmp_file.flush();
        drop(tmp_file);
        let Ok(copied_len) = copied else {
            let _ = fs::remove_file(&tmp);
            continue;
        };
        if flushed.is_err() || copied_len == 0 || copied_len > MAX_LEGACY_ENGINE_BYTES {
            let _ = fs::remove_file(&tmp);
            continue;
        }
        if verify_load {
            let ok = NuvioEngineLibrary::load_from_path(&tmp).is_ok();
            // Library handle is dropped before renaming on Windows.
            if !ok {
                let _ = fs::remove_file(&tmp);
                continue;
            }
        }
        if fs::rename(&tmp, &dest).is_ok() {
            return true;
        }
        let _ = fs::remove_file(&tmp);
    }
    false
}

fn legacy_engine_roots_for(paths: &nuvio_core::AppPaths) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let os_dir = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        _ => "linux",
    };
    if cfg!(target_os = "windows")
        && paths.cache_dir.ends_with(PathBuf::from("NuvioAir").join("Cache"))
        && let Some(grandparent) = paths.cache_dir.parent().and_then(|p| p.parent())
    {
        roots.push(
            grandparent
                .join("Nuvio")
                .join("Cache")
                .join("nuvio-engine")
                .join(os_dir),
        );
    }
    if !cfg!(target_os = "windows")
        && let Some(parent) = paths.cache_dir.parent()
    {
        let dir_name = if cfg!(target_os = "macos") {
            "Nuvio"
        } else {
            "nuvio"
        };
        roots.push(parent.join(dir_name).join("nuvio-engine").join(os_dir));
    }
    if let Some(legacy_data) = paths.legacy_data_dir.as_deref() {
        roots.push(legacy_data.join("Cache").join("nuvio-engine").join(os_dir));
    }
    roots
}

// ---- `AppFacade` Phase 6 methods ----

impl AppFacade {
    pub fn downloads_dir(&self) -> PathBuf {
        self.download_store.downloads_root().to_path_buf()
    }

    pub fn p2p_cache_dir(&self) -> PathBuf {
        self.storage.paths().cache_dir.join("nuvio-engine")
    }

    pub fn set_p2p_active_stream_id(&self, stream_id: Option<String>) {
        if let Ok(mut guard) = self.p2p_active_stream.lock() {
            guard.1 = stream_id;
        }
    }

    pub fn active_p2p_stream_id(&self) -> Option<String> {
        self.p2p_active_stream
            .lock()
            .ok()
            .and_then(|g| g.1.clone())
    }

    pub fn cancel_and_take_p2p_stream(&self) -> Option<String> {
        let taken = self.p2p_active_stream.lock().ok().and_then(|mut g| {
            g.0 = g.0.wrapping_add(1);
            g.1.take()
        });
        self.p2p_backend.cancel_pending_playback_open();
        taken
    }

    async fn try_import_legacy_nuvio_engine(&self) -> bool {
        let paths = self.storage.paths();
        if paths.legacy_data_dir.is_none() {
            return false;
        }
        let Ok(artifact) = current_platform_artifact() else {
            return false;
        };
        let data_dir = paths.data_dir.clone();
        let roots = legacy_engine_roots_for(paths);
        let lock = Arc::clone(&self.p2p_import_lock);
        tokio::task::spawn_blocking(move || {
            let Ok(_guard) = lock.lock() else {
                return false;
            };
            if NuvioEngineLibrary::resolve_path(Some(&data_dir)).is_some() {
                return true;
            }
            for root in roots {
                if import_legacy_nuvio_engine_from_root(&root, &data_dir, artifact.filename, true) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }

    pub fn subscribe_download_progress(&self) -> broadcast::Receiver<DownloadProgressEventDto> {
        self.download_progress_tx.subscribe()
    }

    // ---- P2P (8) ----

    pub async fn p2p_status(&self) -> Result<P2pStatusDto, AppError> {
        let _ = self.try_import_legacy_nuvio_engine().await;
        let profile_index = self.active_profile_index();
        let settings = P2pSettings::load_from_storage(&self.storage, profile_index)
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let status = self
            .p2p_backend
            .status()
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let disk_bytes = if status.disk_cache_used_bytes > 0 {
            status.disk_cache_used_bytes
        } else {
            dir_size_bytes_safe(&self.p2p_cache_dir())
        };
        let cache_mode = match settings.cache_size.storage_mode() {
            P2pStorageMode::Memory => "memory",
            P2pStorageMode::Disk => "disk",
        };
        let cache_limit_mb = settings.cache_size.disk_bytes() / (1024 * 1024);
        let upload_policy = if settings.enable_upload {
            "unlimited"
        } else {
            "disabled"
        };
        Ok(P2pStatusDto {
            consent_accepted: settings.consent.accepted,
            enabled: settings.p2p_enabled,
            installed: status.installed,
            running: status.loaded && (status.active_torrents > 0 || status.active_streams > 0),
            engine_version: status
                .engine_version
                .or_else(|| status.installed.then(|| NUVIO_ENGINE_VERSION.to_owned())),
            cache_mode: cache_mode.to_owned(),
            cache_limit_mb,
            upload_policy: upload_policy.to_owned(),
            disk_cache_used_bytes: disk_bytes,
        })
    }

    pub async fn p2p_install_engine(&self) -> Result<P2pStatusDto, AppError> {
        let _install_guard = self.p2p_install_lock.lock().await;
        let artifact = current_platform_artifact().map_err(|e| AppError::Platform(e.to_string()))?;

        let env_url = if cfg!(any(test, debug_assertions)) {
            std::env::var("NUVIO_P2P_PACK_URL").ok()
        } else {
            None
        };
        let has_env_override = env_url.as_deref().is_some_and(|s| !s.trim().is_empty());

        if has_env_override {
            // Fail closed when an explicit pack URL override is set without a valid SHA-256.
            let spec = match build_pack_spec_from_env(
                NUVIO_ENGINE_PACK_NAME,
                NUVIO_ENGINE_VERSION,
                artifact.filename,
                "NUVIO_P2P_PACK",
            ) {
                Ok(s) => s,
                Err(err) => {
                    self.host.emit_event(AppEvent::PackProgress {
                        pack: NUVIO_ENGINE_PACK_NAME.to_owned(),
                        phase: "error".to_owned(),
                        bytes: 0,
                        total_bytes: None,
                        error: Some(err.to_string()),
                    });
                    return Err(err);
                }
            };
            let host = Arc::clone(&self.host);
            let res = self
                .p2p_pack_manager
                .ensure_installed(&spec, move |p: PackProgress| {
                    host.emit_event(AppEvent::PackProgress {
                        pack: NUVIO_ENGINE_PACK_NAME.to_owned(),
                        phase: p.phase,
                        bytes: p.bytes,
                        total_bytes: p.total_bytes,
                        error: None,
                    });
                })
                .await;
            if let Err(err) = res {
                self.host.emit_event(AppEvent::PackProgress {
                    pack: NUVIO_ENGINE_PACK_NAME.to_owned(),
                    phase: "error".to_owned(),
                    bytes: 0,
                    total_bytes: None,
                    error: Some(err.to_string()),
                });
                return Err(AppError::Platform(err.to_string()));
            }
            return self.p2p_status().await;
        }

        let already_installed = self
            .p2p_backend
            .status()
            .await
            .map(|s| s.installed)
            .unwrap_or(false);
        if already_installed || self.try_import_legacy_nuvio_engine().await {
            self.host.emit_event(AppEvent::PackProgress {
                pack: NUVIO_ENGINE_PACK_NAME.to_owned(),
                phase: "done".to_owned(),
                bytes: 0,
                total_bytes: None,
                error: None,
            });
            return self.p2p_status().await;
        }

        let spec = artifact.default_archive_spec();
        let host = Arc::clone(&self.host);
        let res = self
            .p2p_pack_manager
            .ensure_archive_installed(&spec, move |p: PackProgress| {
                // Defer terminal "done" event until license notices pass verification below.
                if p.phase != "done" {
                    host.emit_event(AppEvent::PackProgress {
                        pack: NUVIO_ENGINE_PACK_NAME.to_owned(),
                        phase: p.phase,
                        bytes: p.bytes,
                        total_bytes: p.total_bytes,
                        error: None,
                    });
                }
            })
            .await;
        let installed = match res {
            Ok(info) => info,
            Err(err) => {
                self.host.emit_event(AppEvent::PackProgress {
                    pack: NUVIO_ENGINE_PACK_NAME.to_owned(),
                    phase: "error".to_owned(),
                    bytes: 0,
                    total_bytes: None,
                    error: Some(err.to_string()),
                });
                return Err(AppError::Platform(err.to_string()));
            }
        };
        if let Err(notice_err) = self.p2p_pack_manager.verify_installed_notices() {
            let _ = self.p2p_pack_manager.uninstall();
            self.host.emit_event(AppEvent::PackProgress {
                pack: NUVIO_ENGINE_PACK_NAME.to_owned(),
                phase: "error".to_owned(),
                bytes: 0,
                total_bytes: None,
                error: Some(notice_err.to_string()),
            });
            return Err(AppError::Platform(notice_err.to_string()));
        }
        self.host.emit_event(AppEvent::PackProgress {
            pack: NUVIO_ENGINE_PACK_NAME.to_owned(),
            phase: "done".to_owned(),
            bytes: installed.size_bytes,
            total_bytes: Some(installed.size_bytes),
            error: None,
        });
        self.p2p_status().await
    }

    pub async fn p2p_set_consent(&self, accepted: bool) -> Result<P2pStatusDto, AppError> {
        let profile_index = self.active_profile_index();
        let mut settings = P2pSettings::load_from_storage(&self.storage, profile_index)
            .map_err(|e| AppError::Platform(e.to_string()))?;
        if accepted {
            settings.consent = P2pConsent::accepted_now();
            settings.p2p_enabled = true;
        } else {
            settings.consent = P2pConsent {
                accepted: false,
                accepted_at_unix_ms: None,
                policy_version: CURRENT_CONSENT_POLICY_VERSION,
            };
            settings.p2p_enabled = false;
        }
        settings
            .save_to_storage(&self.storage, profile_index)
            .map_err(|e| AppError::Platform(e.to_string()))?;
        self.p2p_backend.update_settings(settings);
        if !accepted {
            let _ = self.cancel_and_take_p2p_stream();
            let _ = self.p2p_backend.shutdown().await;
        }
        self.p2p_status().await
    }

    pub async fn p2p_set_settings(&self, mut settings: P2pSettings) -> Result<P2pStatusDto, AppError> {
        let profile_index = self.active_profile_index();
        // Enforce consent gate: P2P can never be enabled without explicit consent.
        if !settings.consent.accepted {
            settings.p2p_enabled = false;
        }
        settings
            .save_to_storage(&self.storage, profile_index)
            .map_err(|e| AppError::Platform(e.to_string()))?;
        self.p2p_backend.update_settings(settings.clone());
        if !settings.p2p_enabled {
            let _ = self.cancel_and_take_p2p_stream();
            let _ = self.p2p_backend.shutdown().await;
        }
        self.p2p_status().await
    }

    pub async fn p2p_open_stream(
        &self,
        mut req: P2pStreamRequest,
    ) -> Result<P2pStreamHandle, AppError> {
        let profile_index = self.active_profile_index();
        let settings = P2pSettings::load_from_storage(&self.storage, profile_index)
            .map_err(|e| AppError::Platform(e.to_string()))?;
        if !settings.consent.accepted {
            return Err(AppError::InvalidArgument(
                "p2p_consent_required: Accept P2P Terms & Conditions before streaming torrents."
                    .to_owned(),
            ));
        }
        if !settings.p2p_enabled {
            return Err(AppError::InvalidArgument(
                "p2p_disabled: Enable P2P playback before streaming torrents.".to_owned(),
            ));
        }
        req.info_hash = nuvio_p2p::canonical_info_hash(&req.info_hash)
            .map_err(|e| AppError::InvalidArgument(format!("p2p_invalid_info_hash: {e}")))?;
        req.trackers = sanitize_p2p_trackers(&req.trackers);
        let _ = self.try_import_legacy_nuvio_engine().await;

        let (my_gen, prev) = self
            .p2p_active_stream
            .lock()
            .map_err(|_| AppError::Platform("p2p_active_stream lock poisoned".to_owned()))
            .map(|mut g| {
                g.0 = g.0.wrapping_add(1);
                (g.0, g.1.take())
            })?;
        if let Some(prev_id) = prev {
            let _ = self.p2p_backend.close_session(&prev_id).await;
        }
        // Re-check consent & enabled after async import/close so revocation during await cannot start a stream.
        let latest_settings = P2pSettings::load_from_storage(&self.storage, self.active_profile_index())
            .map_err(|e| AppError::Platform(e.to_string()))?;
        if !latest_settings.consent.accepted {
            return Err(AppError::InvalidArgument(
                "p2p_consent_required: Accept P2P Terms & Conditions before streaming torrents."
                    .to_owned(),
            ));
        }
        if !latest_settings.p2p_enabled {
            return Err(AppError::InvalidArgument(
                "p2p_disabled: Enable P2P playback before streaming torrents.".to_owned(),
            ));
        }
        let still_current = self
            .p2p_active_stream
            .lock()
            .map(|g| g.0 == my_gen)
            .unwrap_or(false);
        if !still_current {
            return Err(AppError::Platform(
                "p2p_open_cancelled: P2P stream open was cancelled.".to_owned(),
            ));
        }

        let expected_hash = req.info_hash.clone();
        self.host.emit_event(AppEvent::P2pOpenProgress {
            progress: nuvio_p2p::P2pOpenProgress {
                info_hash: expected_hash.clone(),
                phase: "starting_engine".to_owned(),
                elapsed_ms: 0,
                timeout_ms: nuvio_p2p::PLAYBACK_METADATA_TIMEOUT.as_millis() as u64,
                ..Default::default()
            },
        });
        struct AbortOnDrop(tokio::task::JoinHandle<()>);
        impl Drop for AbortOnDrop {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let progress_backend = Arc::clone(&self.p2p_backend);
        let progress_host = Arc::clone(&self.host);
        let _progress_guard = AbortOnDrop(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(500));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                if let Some(progress) = progress_backend.poll_open_progress().await
                    && progress.info_hash == expected_hash
                {
                    progress_host.emit_event(AppEvent::P2pOpenProgress { progress });
                }
            }
        }));

        let open_res = self.p2p_backend.open_stream(req).await;
        drop(_progress_guard);
        let handle = open_res.map_err(|err| match err {
            nuvio_p2p::P2pError::NotInstalled { .. } => AppError::Platform(
                "p2p_engine_not_installed: P2P engine is not installed. Install it from Settings > Media Engines or set NUVIO_P2P_ENGINE_PATH.".to_owned(),
            ),
            nuvio_p2p::P2pError::Cancelled => AppError::Platform(
                "p2p_open_cancelled: P2P stream open was cancelled.".to_owned(),
            ),
            nuvio_p2p::P2pError::MetadataTimeout => AppError::Platform(
                "p2p_metadata_timeout: Torrent metadata did not arrive in time".to_owned(),
            ),
            other => AppError::Platform(other.to_string()),
        })?;

        let accepted = self
            .p2p_active_stream
            .lock()
            .map(|mut g| {
                if g.0 == my_gen {
                    g.1 = Some(handle.stream_id.clone());
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if !accepted {
            let _ = self.p2p_backend.close_session(&handle.stream_id).await;
            return Err(AppError::Platform(
                "p2p_open_cancelled: P2P stream open was cancelled.".to_owned(),
            ));
        }
        Ok(handle)
    }

    pub async fn p2p_close_stream(&self, stream_id: Option<&str>) -> Result<(), AppError> {
        let target = match stream_id {
            None => self.cancel_and_take_p2p_stream(),
            Some(id) => {
                let mut cancelled_active = false;
                if let Ok(mut g) = self.p2p_active_stream.lock()
                    && g.1.as_deref() == Some(id)
                {
                    g.1 = None;
                    g.0 = g.0.wrapping_add(1);
                    cancelled_active = true;
                }
                if cancelled_active {
                    self.p2p_backend.cancel_pending_playback_open();
                }
                Some(id.to_owned())
            }
        };
        if let Some(sid) = target {
            let _ = self.p2p_backend.close_session(&sid).await;
        }
        Ok(())
    }

    pub async fn p2p_clear_cache(&self) -> Result<P2pCacheClearResult, AppError> {
        let status = self
            .p2p_backend
            .status()
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        if status.loaded {
            return self
                .p2p_backend
                .reclaim_disk_cache(0)
                .await
                .map_err(|e| AppError::Platform(e.to_string()));
        }
        evict_disk_cache_dir(&self.p2p_cache_dir(), 0).map_err(|e| AppError::Platform(e.to_string()))
    }

    pub async fn p2p_poll_active_stats(&self) -> Option<P2pStatsSnapshot> {
        let stream_id = self
            .p2p_active_stream
            .lock()
            .ok()
            .and_then(|g| g.1.clone())?;
        self.p2p_backend.poll_stats(&stream_id).await.ok()
    }

    pub async fn p2p_wait_stats_tick() {
        tokio::time::sleep(nuvio_p2p::STATS_POLL_INTERVAL).await;
    }

    // ---- Usenet (9) ----

    fn load_raw_usenet_sources(&self, profile_index: i64) -> UsenetSourceConfiguration {
        self.storage
            .get_profile_setting(profile_index, NS_USENET_SOURCES)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<UsenetSourceConfiguration>(&raw).ok())
            .unwrap_or_default()
    }

    pub async fn usenet_status(&self) -> Result<UsenetStatusDto, AppError> {
        let profile_index = self.active_profile_index();
        let ucfg = load_usenet_config_from_storage(&self.storage, profile_index);
        let version = usenet_pack_version();
        let installed = self
            .usenet_pack_manager
            .installed(&version, usenet_sidecar_filename(), None)
            .ok()
            .flatten();
        let running = self.usenet_sidecar.is_running().await;
        let port = self.usenet_sidecar.current_port().await;
        let active_sessions = u32::from(self.usenet_sidecar.diagnostics().await.is_some());
        let cache_bytes = dir_size_bytes_safe(&self.storage.paths().cache_dir.join(NZB_CACHE_DIR_NAME));
        Ok(UsenetStatusDto {
            installed: installed.is_some(),
            running,
            version: installed.map(|_| version),
            port,
            active_sessions,
            max_concurrency: ucfg.max_connections,
            cache_bytes,
        })
    }

    pub async fn usenet_install_sidecar(&self) -> Result<UsenetStatusDto, AppError> {
        let version = usenet_pack_version();
        let spec = match build_pack_spec_from_env(
            USENET_PACK_NAME,
            &version,
            usenet_sidecar_filename(),
            "NUVIO_USENET_PACK",
        ) {
            Ok(s) => s,
            Err(err) => {
                self.host.emit_event(AppEvent::PackProgress {
                    pack: USENET_PACK_NAME.to_owned(),
                    phase: "error".to_owned(),
                    bytes: 0,
                    total_bytes: None,
                    error: Some(err.to_string()),
                });
                return Err(err);
            }
        };
        let host = Arc::clone(&self.host);
        let res = self
            .usenet_pack_manager
            .ensure_installed(&spec, move |p: PackProgress| {
                host.emit_event(AppEvent::PackProgress {
                    pack: USENET_PACK_NAME.to_owned(),
                    phase: p.phase,
                    bytes: p.bytes,
                    total_bytes: p.total_bytes,
                    error: None,
                });
            })
            .await;
        match res {
            Ok(installed) => {
                self.usenet_sidecar
                    .set_binary_path(installed.binary_path)
                    .await;
            }
            Err(err) => {
                self.host.emit_event(AppEvent::PackProgress {
                    pack: USENET_PACK_NAME.to_owned(),
                    phase: "error".to_owned(),
                    bytes: 0,
                    total_bytes: None,
                    error: Some(err.to_string()),
                });
                return Err(err);
            }
        }
        self.usenet_status().await
    }

    /// Returns strictly redacted Usenet sources (NO plaintext NNTP passwords or Newznab API keys).
    pub fn usenet_get_sources(&self) -> Result<UsenetSourcesDto, AppError> {
        let profile_index = self.active_profile_index();
        let cfg = self.load_raw_usenet_sources(profile_index);
        let vault = self.storage.vault();

        let mut providers = Vec::with_capacity(cfg.providers.len());
        for mut p in cfg.providers {
            let _ = hydrate_provider_credentials(vault, profile_index, &mut p);
            let pass_key = provider_password_vault_key(profile_index, &p.id);
            let has_password = vault.has_secret(&pass_key).unwrap_or(false);
            let password_hint = if has_password {
                vault
                    .get_secret(&pass_key)
                    .ok()
                    .flatten()
                    .and_then(|s| mask_hint(&s))
            } else {
                None
            };
            providers.push(UsenetProviderDto {
                id: p.id,
                name: p.name,
                host: p.host,
                port: p.port,
                tls: p.tls,
                username: p.username,
                has_password,
                password_hint,
                connections: p.connections,
                enabled: p.enabled,
                priority: p.priority,
            });
        }

        let mut indexers = Vec::with_capacity(cfg.indexers.len());
        for i in cfg.indexers {
            let key_ref = indexer_api_key_vault_key(profile_index, &i.id);
            let has_api_key = vault.has_secret(&key_ref).unwrap_or(false);
            let api_key_hint = if has_api_key {
                vault
                    .get_secret(&key_ref)
                    .ok()
                    .flatten()
                    .and_then(|s| mask_hint(&s))
            } else {
                None
            };
            indexers.push(UsenetIndexerDto {
                id: i.id,
                name: i.name,
                api_url: i.api_url,
                api_path: i.api_path,
                has_api_key,
                api_key_hint,
                enabled: i.enabled,
                priority: i.priority,
                fetch_results_limit: i.fetch_results_limit,
            });
        }

        let configuration = load_usenet_config_from_storage(&self.storage, profile_index);
        Ok(UsenetSourcesDto {
            enabled: cfg.enabled,
            first_use_accepted: cfg.first_use_accepted,
            providers,
            indexers,
            configuration,
            sort: cfg.sort,
        })
    }

    /// Persists non-secret metadata to SQLite and routes ALL passwords & API keys strictly into `SecretVault`.
    pub fn usenet_save_sources(&self, input: UsenetSourcesSaveInput) -> Result<UsenetSourcesDto, AppError> {
        let profile_index = self.active_profile_index();
        self.storage.ensure_profile_exists(profile_index)?;
        let vault = self.storage.vault();
        let existing = self.load_raw_usenet_sources(profile_index);
        let prev_provider_ids: HashSet<String> =
            existing.providers.iter().map(|p| p.id.clone()).collect();
        let prev_indexer_ids: HashSet<String> =
            existing.indexers.iter().map(|i| i.id.clone()).collect();

        let mut sanitized_providers = Vec::with_capacity(input.providers.len());
        let mut secret_updates_providers: Vec<UsenetProvider> = Vec::new();
        let mut next_provider_ids: HashSet<String> = HashSet::new();
        for p_in in input.providers {
            let mut full = UsenetProvider {
                id: p_in.id.trim().to_owned(),
                name: p_in.name.trim().to_owned(),
                host: p_in.host.trim().to_owned(),
                port: p_in.port,
                tls: p_in.tls,
                username: String::new(),
                password: String::new(),
                connections: p_in.connections,
                enabled: p_in.enabled,
                priority: p_in.priority,
            };
            let _ = hydrate_provider_credentials(vault, profile_index, &mut full);
            if let Some(u) = p_in.username {
                full.username = u.trim().to_owned();
            }
            if p_in.clear_password {
                full.password.clear();
            } else if let Some(pw) = p_in.password.filter(|s| !s.is_empty()) {
                full.password = pw;
            }
            full.validate()?;
            next_provider_ids.insert(full.id.clone());
            secret_updates_providers.push(full.clone());
            sanitized_providers.push(full.without_secrets());
        }

        let mut sanitized_indexers = Vec::with_capacity(input.indexers.len());
        let mut secret_updates_indexers: Vec<UsenetIndexer> = Vec::new();
        let mut next_indexer_ids: HashSet<String> = HashSet::new();
        for i_in in input.indexers {
            let mut full = UsenetIndexer {
                id: i_in.id.trim().to_owned(),
                name: i_in.name.trim().to_owned(),
                api_url: i_in.api_url.trim().to_owned(),
                api_path: i_in.api_path.unwrap_or_default().trim().to_owned(),
                api_key: String::new(),
                enabled: i_in.enabled,
                priority: i_in.priority,
                fetch_results_limit: i_in.fetch_results_limit,
            };
            let _ = hydrate_indexer_api_key(vault, profile_index, &mut full);
            if i_in.clear_api_key {
                full.api_key.clear();
            } else if let Some(key) = i_in.api_key.filter(|s| !s.is_empty()) {
                full.api_key = key;
            }
            full.validate()?;
            next_indexer_ids.insert(full.id.clone());
            secret_updates_indexers.push(full.clone());
            sanitized_indexers.push(full.without_secret());
        }

        let sort = input.sort.unwrap_or(existing.sort);
        let cfg = UsenetSourceConfiguration {
            enabled: input.enabled,
            first_use_accepted: input.first_use_accepted,
            providers: sanitized_providers,
            indexers: sanitized_indexers,
            sort,
            ..existing
        };
        cfg.validate()?;

        // Store credentials exclusively in SecretVault BEFORE committing sanitized JSON to SQLite.
        for p in &secret_updates_providers {
            store_provider_credentials(vault, profile_index, p)?;
        }
        for i in &secret_updates_indexers {
            store_indexer_api_key(vault, profile_index, i)?;
        }
        let json = serde_json::to_string(&cfg)?;
        self.storage
            .set_profile_setting(profile_index, NS_USENET_SOURCES, &json)?;
        if let Some(ucfg) = input.configuration {
            let sanitized_ucfg = ucfg.sanitized();
            let ucfg_json = serde_json::to_string(&sanitized_ucfg)?;
            self.storage
                .set_profile_setting(profile_index, NS_USENET_CONFIG, &ucfg_json)?;
        }

        // Remove orphaned Vault secrets for deleted providers and indexers after SQLite commit succeeds.
        for removed_id in prev_provider_ids.difference(&next_provider_ids) {
            let _ = vault.delete_secret(&provider_username_vault_key(profile_index, removed_id));
            let _ = vault.delete_secret(&provider_password_vault_key(profile_index, removed_id));
        }
        for removed_id in prev_indexer_ids.difference(&next_indexer_ids) {
            let _ = vault.delete_secret(&indexer_api_key_vault_key(profile_index, removed_id));
        }
        self.usenet_get_sources()
    }

    pub async fn usenet_test_nntp(&self, provider_id: &str) -> Result<UsenetTestResultDto, AppError> {
        let profile_index = self.active_profile_index();
        let sources = self.load_raw_usenet_sources(profile_index);
        let mut provider = sources
            .providers
            .into_iter()
            .find(|p| p.id == provider_id.trim())
            .ok_or_else(|| AppError::NotFound(format!("NNTP provider '{provider_id}' not found")))?;
        hydrate_provider_credentials(self.storage.vault(), profile_index, &mut provider)?;
        let ucfg = load_usenet_config_from_storage(&self.storage, profile_index);
        let report = self
            .nntp_tester
            .test(&provider, ucfg.allow_private_network, false)
            .await;
        Ok(UsenetTestResultDto::from(report))
    }

    pub async fn usenet_tune_nntp(&self, provider_id: &str) -> Result<TuneRecommendationDto, AppError> {
        let profile_index = self.active_profile_index();
        let sources = self.load_raw_usenet_sources(profile_index);
        let mut provider = sources
            .providers
            .into_iter()
            .find(|p| p.id == provider_id.trim())
            .ok_or_else(|| AppError::NotFound(format!("NNTP provider '{provider_id}' not found")))?;
        hydrate_provider_credentials(self.storage.vault(), profile_index, &mut provider)?;
        let ucfg = load_usenet_config_from_storage(&self.storage, profile_index);
        let report = self
            .nntp_tester
            .test(&provider, ucfg.allow_private_network, false)
            .await;
        if report.result != NntpTestResult::Success {
            return Err(AppError::Platform(format!(
                "NNTP connectivity check failed: {:?}",
                report.result
            )));
        }
        // ponytail: single-RTT heuristic recommendation; swap in live NZB body benchmark when sidecar exposes sample segment IDs.
        let est_mbps = if report.connect_ms > 0 && report.connect_ms < 80 {
            160.0
        } else if report.connect_ms < 250 {
            75.0
        } else {
            20.0
        };
        let profile = TunePlan::recommend_buffer_profile(est_mbps);
        let connections = TunePlan::usable(Some(provider.connections), provider.connections);
        Ok(TuneRecommendationDto {
            connections,
            buffer_profile: profile.as_str().to_owned(),
        })
    }

    pub async fn usenet_get_diagnostics(&self) -> Value {
        if let Some(diag) = self.usenet_sidecar.diagnostics().await {
            return diag;
        }
        json!({
            "running": self.usenet_sidecar.is_running().await,
            "active": false,
            "protocol_version": SIDECAR_PROTOCOL_VERSION,
        })
    }

    pub async fn usenet_get_stats(&self) -> Value {
        json!({
            "running": self.usenet_sidecar.is_running().await,
            "port": self.usenet_sidecar.current_port().await,
            "unplayable_count": self.usenet_unplayable.len(),
            "unplayable_revision": self.usenet_unplayable.revision(),
        })
    }

    pub fn usenet_clear_unplayable(&self) -> Result<u64, AppError> {
        let count = self.usenet_unplayable.len() as u64;
        self.storage
            .set_kv("usenet_unplayable_releases:entries_v1", "{}")?;
        self.usenet_unplayable.reload()?;
        Ok(count)
    }

    // ---- 4 Media Servers (9) ----

    pub fn servers_list(&self) -> Result<Vec<ServerConnectionDto>, AppError> {
        let profile_index = self.active_profile_index();
        Ok(self
            .media_server_store
            .list(profile_index)?
            .into_iter()
            .map(ServerConnectionDto::from)
            .collect())
    }

    pub async fn servers_sign_in_jellyfin_emby(
        &self,
        input: JellyfinEmbySignInInput,
    ) -> Result<ServerConnectionDto, AppError> {
        let profile_index = self.active_profile_index();
        let pid = input.provider_id.trim().to_ascii_lowercase();
        let provider = match pid.as_str() {
            JELLYFIN_ID => Arc::clone(&self.jellyfin_provider),
            EMBY_ID => Arc::clone(&self.emby_provider),
            other => {
                return Err(AppError::InvalidArgument(format!(
                    "unsupported provider_id '{other}': expected 'jellyfin' or 'emby'"
                )));
            }
        };
        let sign_in = provider
            .sign_in(&input.url, &input.username, &input.password)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let conn_id = make_connection_id(&pid, &sign_in.server_id, &sign_in.user_id);
        let trimmed_name = input.name.as_deref().unwrap_or("").trim();
        let name = if trimmed_name.is_empty() {
            sign_in.server_name.clone()
        } else {
            trimmed_name.to_owned()
        };
        let mut connection = ServerConnection {
            id: conn_id.clone(),
            provider_id: pid.clone(),
            name,
            address: sign_in.address,
            remote_server_id: sign_in.server_id,
            remote_user_id: sign_in.user_id,
            user_name: sign_in.user_name,
            credential_ref: String::new(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: false,
        };
        let session = ServerSession {
            connection: connection.clone(),
            token: sign_in.token.clone(),
            refresh_token: sign_in.refresh_token.clone(),
        };
        if let Ok(libs) = provider.libraries(&session).await {
            connection.libraries = libs;
        }
        self.media_server_store.save(
            profile_index,
            &connection,
            &sign_in.token,
            sign_in.refresh_token.as_deref(),
        )?;
        let saved = self
            .media_server_store
            .get(profile_index, &conn_id)?
            .unwrap_or(connection);
        Ok(ServerConnectionDto::from(saved))
    }

    pub async fn servers_plex_pin_start(&self) -> Result<PlexPinStartDto, AppError> {
        let pin = self
            .plex_provider
            .start_pin(true)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let auth_url = self.plex_provider.auth_page(&pin);
        let dto = PlexPinStartDto {
            pin_id: pin.id.max(0) as u64,
            code: pin.code.clone(),
            auth_url,
            expires_at_ms: pin.expires_at_ms,
        };
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.insert_plex_pending_pin(pin.id, pin, now_ms);
        Ok(dto)
    }

    pub async fn servers_plex_pin_poll(&self, pin_id: u64) -> Result<PlexPinPollDto, AppError> {
        let key = i64::try_from(pin_id)
            .map_err(|_| AppError::InvalidArgument(format!("invalid Plex PIN {pin_id}")))?;
        let pin = self
            .plex_pending_pins
            .lock()
            .ok()
            .and_then(|g| g.get(&key).cloned())
            .ok_or_else(|| AppError::NotFound(format!("Plex PIN {pin_id} not found")))?;
        match self
            .plex_provider
            .check_pin(&pin)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?
        {
            PlexPinStatus::Waiting => Ok(PlexPinPollDto {
                status: "pending".to_owned(),
                servers: Vec::new(),
            }),
            PlexPinStatus::Expired => {
                if let Ok(mut g) = self.plex_pending_pins.lock() {
                    g.remove(&key);
                }
                Ok(PlexPinPollDto {
                    status: "expired".to_owned(),
                    servers: Vec::new(),
                })
            }
            PlexPinStatus::Linked { auth_token } => {
                let account = self
                    .plex_provider
                    .account(&auth_token)
                    .await
                    .map_err(|e| AppError::Platform(e.to_string()))?;
                let resources = self
                    .plex_provider
                    .resources(&auth_token)
                    .await
                    .map_err(|e| AppError::Platform(e.to_string()))?;
                if let Ok(mut g) = self.plex_pending_pins.lock() {
                    g.remove(&key);
                }
                let now = Instant::now();
                let options = self.store_plex_pin_candidates(resources, &account, now);
                Ok(PlexPinPollDto {
                    status: "authorized".to_owned(),
                    servers: options,
                })
            }
        }
    }

    pub(crate) fn store_plex_pin_candidates(
        &self,
        resources: Vec<PlexServer>,
        account: &PlexAccount,
        now: Instant,
    ) -> Vec<PlexServerCandidateDto> {
        let mut options = Vec::with_capacity(resources.len());
        for srv in resources {
            let addresses: Vec<String> = srv.addresses.iter().map(|a| a.uri.clone()).collect();
            let address = addresses.first().cloned().unwrap_or_default();
            let local = srv.addresses.iter().any(|a| a.local);
            options.push(PlexServerCandidateDto {
                machine_id: srv.machine_id.clone(),
                name: srv.name.clone(),
                address,
                addresses,
                owned: srv.owned,
                local,
            });
            self.insert_plex_pending_auth(
                srv.machine_id.clone(),
                PendingPlexAuth {
                    server: srv,
                    account: account.clone(),
                    created_at: now,
                },
                now,
            );
        }
        if let Ok(pending) = self.plex_pending_auth.lock() {
            options.retain(|opt| pending.contains_key(&opt.machine_id));
        } else {
            options.clear();
        }
        options
    }

    pub async fn servers_plex_connect(
        &self,
        server_id: &str,
        name: &str,
        address: &str,
    ) -> Result<ServerConnectionDto, AppError> {
        let profile_index = self.active_profile_index();
        let pending = self
            .plex_pending_auth
            .lock()
            .ok()
            .and_then(|mut g| g.remove(server_id.trim()))
            .ok_or_else(|| {
                AppError::Auth("Plex authorization session expired; please re-authorize.".to_owned())
            })?;
        let mut srv = pending.server;
        let trimmed_addr = address.trim();
        let allowed_addr = srv
            .addresses
            .iter()
            .any(|a| a.uri == trimmed_addr);
        if !allowed_addr {
            return Err(AppError::InvalidArgument(
                "selected Plex server address is not in authorized resource list".to_owned(),
            ));
        }
        srv.address = Some(trimmed_addr.to_owned());
        let sign_in = nuvio_streams::servers::PlexProvider::build_sign_in(&srv, &pending.account)
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let conn_id = make_connection_id(PLEX_ID, &sign_in.server_id, &sign_in.user_id);
        let display_name = if name.trim().is_empty() {
            sign_in.server_name.clone()
        } else {
            name.trim().to_owned()
        };
        let mut connection = ServerConnection {
            id: conn_id.clone(),
            provider_id: PLEX_ID.to_owned(),
            name: display_name,
            address: sign_in.address,
            remote_server_id: sign_in.server_id,
            remote_user_id: sign_in.user_id,
            user_name: sign_in.user_name,
            credential_ref: String::new(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: false,
        };
        let session = ServerSession {
            connection: connection.clone(),
            token: sign_in.token.clone(),
            refresh_token: None,
        };
        if let Ok(libs) = self.plex_provider.libraries(&session).await {
            connection.libraries = libs;
        }
        self.media_server_store
            .save(profile_index, &connection, &sign_in.token, None)?;
        let saved = self
            .media_server_store
            .get(profile_index, &conn_id)?
            .unwrap_or(connection);
        Ok(ServerConnectionDto::from(saved))
    }

    pub async fn servers_silo_login(
        &self,
        input: SiloLoginInput,
    ) -> Result<ServerConnectionDto, AppError> {
        let profile_index = self.active_profile_index();
        let (addr, server_id) = self
            .silo_provider
            .probe_server(&input.url)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let tokens = self
            .silo_provider
            .password_sign_in(&addr, &input.username, &input.password)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let profiles = self
            .silo_provider
            .profiles(&addr, &tokens.access)
            .await
            .map_err(|e| AppError::Platform(e.to_string()))?;
        let profile = profiles
            .iter()
            .find(|p| p.is_primary)
            .or_else(|| profiles.first())
            .ok_or_else(|| AppError::NotFound("Silo account has no profiles".to_owned()))?;
        let trimmed_name = input.name.as_deref().unwrap_or("").trim();
        let display_name = if !trimmed_name.is_empty() {
            trimmed_name.to_owned()
        } else {
            url::Url::parse(&addr)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_else(|| "Silo".to_owned())
        };
        let sign_in = SiloProvider::build_sign_in(
            &addr,
            &display_name,
            &server_id,
            &tokens,
            profile,
            None,
        )
        .map_err(|e| AppError::Platform(e.to_string()))?;
        let conn_id = make_connection_id(SILO_ID, &sign_in.server_id, &sign_in.user_id);
        let mut connection = ServerConnection {
            id: conn_id.clone(),
            provider_id: SILO_ID.to_owned(),
            name: sign_in.server_name,
            address: sign_in.address,
            remote_server_id: sign_in.server_id,
            remote_user_id: sign_in.user_id,
            user_name: sign_in.user_name,
            credential_ref: String::new(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: false,
        };
        let session = ServerSession {
            connection: connection.clone(),
            token: sign_in.token.clone(),
            refresh_token: sign_in.refresh_token.clone(),
        };
        if let Ok(libs) = self.silo_provider.libraries(&session).await {
            connection.libraries = libs;
        }
        self.media_server_store.save(
            profile_index,
            &connection,
            &sign_in.token,
            sign_in.refresh_token.as_deref(),
        )?;
        let saved = self
            .media_server_store
            .get(profile_index, &conn_id)?
            .unwrap_or(connection);
        Ok(ServerConnectionDto::from(saved))
    }

    pub fn servers_toggle(
        &self,
        connection_id: &str,
        enabled: bool,
    ) -> Result<Vec<ServerConnectionDto>, AppError> {
        let profile_index = self.active_profile_index();
        self.media_server_store
            .set_enabled(profile_index, connection_id.trim(), enabled)?;
        self.servers_list()
    }

    pub fn servers_remove(&self, connection_id: &str) -> Result<Vec<ServerConnectionDto>, AppError> {
        let profile_index = self.active_profile_index();
        self.media_server_store
            .remove(profile_index, connection_id.trim())?;
        self.servers_list()
    }

    pub fn servers_select_libraries(
        &self,
        connection_id: &str,
        library_ids: Vec<String>,
    ) -> Result<ServerConnectionDto, AppError> {
        let profile_index = self.active_profile_index();
        let mut conn = self
            .media_server_store
            .get(profile_index, connection_id.trim())?
            .ok_or_else(|| {
                AppError::NotFound(format!("media server '{connection_id}' not found"))
            })?;
        for lib in &mut conn.libraries {
            lib.selected = library_ids.iter().any(|id| id == &lib.id);
        }
        self.media_server_store
            .set_libraries(profile_index, &conn.id, &conn.libraries)?;
        Ok(ServerConnectionDto::from(conn))
    }

    // ---- Resumable Downloads (11) ----

    pub fn downloads_list(&self) -> Result<Vec<DownloadItem>, AppError> {
        Ok(self
            .download_store
            .list(self.active_profile_index())?
            .into_iter()
            .map(redact_download_item)
            .collect())
    }

    /// Returns `true` if any profile has a `Queued` or `Downloading` item.
    pub fn has_active_downloads_any_profile(&self) -> Result<bool, AppError> {
        self.storage.with_conn(|conn| {
            let active: i64 = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM downloads WHERE status IN ('Queued', 'Downloading'))",
                [],
                |row| row.get(0),
            )?;
            Ok(active != 0)
        })
    }

    pub async fn downloads_enqueue(
        &self,
        req: DownloadEnqueueInput,
    ) -> Result<DownloadEnqueueOutcomeDto, AppError> {
        let profile_index = self.active_profile_index();
        let p2p_enabled = P2pSettings::load_from_storage(&self.storage, profile_index)
            .map(|s| s.p2p_enabled && s.consent.accepted)
            .unwrap_or(false);
        let content_id = req.content_id.trim().to_owned();
        let content_type = req.content_type.trim().to_owned();
        let video_id = match (req.season, req.episode) {
            (Some(s), Some(e)) => format!("{content_id}:{s}:{e}"),
            _ => content_id.clone(),
        };
        let addon_name = req
            .addon_name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "direct".to_owned());
        let mut stream = StreamItem::minimal(addon_name.clone(), addon_name.to_ascii_lowercase());
        stream.title = req
            .stream_title
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| Some(req.title.clone()));
        stream.url = req
            .source_url
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        stream.info_hash = req
            .info_hash
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        stream.file_idx = req.file_idx;
        if !req.headers.is_empty() {
            stream.behavior_hints = StreamBehaviorHints {
                proxy_headers: Some(StreamProxyHeaders {
                    request: Some(req.headers),
                    response: None,
                }),
                ..Default::default()
            };
        }
        stream.external_subtitles = req
            .subtitles
            .into_iter()
            .filter(|s| !s.url.trim().is_empty())
            .map(|s| StreamSubtitle {
                url: s.url.trim().to_owned(),
                language: s.language.trim().to_owned(),
                name: s.name,
                headers: (!s.headers.is_empty()).then_some(s.headers),
            })
            .collect();

        let is_media_server_download =
            self.is_authorized_media_server_download(profile_index, stream.url.as_deref());
        let core_req = DownloadEnqueueRequest {
            profile_index,
            content_type: content_type.clone(),
            parent_meta_id: content_id,
            parent_meta_type: content_type,
            video_id,
            title: req.title,
            season_number: req.season,
            episode_number: req.episode,
            episode_title: req.episode_title,
            stream,
            is_media_server_download,
            p2p_enabled,
        };
        let outcome = self.download_engine.enqueue(core_req).await?;
        Ok(DownloadEnqueueOutcomeDto {
            id: outcome.id,
            replaced: outcome.replaced,
            local_path: outcome.local_path,
        })
    }

    fn is_authorized_media_server_download(
        &self,
        profile_index: i64,
        source_url: Option<&str>,
    ) -> bool {
        let Some(u) = source_url else {
            return false;
        };
        if !nuvio_streams::downloads::is_media_server_download_url(u) {
            return false;
        }
        let Ok(parsed) = url::Url::parse(u.trim()) else {
            return false;
        };
        let target_origin = parsed.origin().ascii_serialization();
        self.media_server_store
            .list(profile_index)
            .ok()
            .is_some_and(|servers| {
                servers.into_iter().any(|c| {
                    c.enabled
                        && url::Url::parse(c.address.trim())
                            .ok()
                            .is_some_and(|s| s.origin().ascii_serialization() == target_origin)
                })
            })
    }

    fn ensure_download_owned_by_active_profile(&self, id: &str) -> Result<(), AppError> {
        let active = self.active_profile_index();
        let found = self
            .download_store
            .list(active)?
            .into_iter()
            .any(|item| item.id == id);
        if !found {
            return Err(AppError::NotFound(format!(
                "download '{id}' not found for active profile"
            )));
        }
        Ok(())
    }

    pub async fn downloads_pause(&self, id: &str) -> Result<Vec<DownloadItem>, AppError> {
        let id = id.trim();
        self.ensure_download_owned_by_active_profile(id)?;
        self.download_engine.pause(id).await?;
        self.downloads_list()
    }

    pub async fn downloads_resume(&self, id: &str) -> Result<Vec<DownloadItem>, AppError> {
        let id = id.trim();
        self.ensure_download_owned_by_active_profile(id)?;
        self.download_engine.resume(id).await?;
        self.downloads_list()
    }

    pub async fn downloads_retry(&self, id: &str) -> Result<Vec<DownloadItem>, AppError> {
        let id = id.trim();
        self.ensure_download_owned_by_active_profile(id)?;
        self.download_engine.resume(id).await?;
        self.downloads_list()
    }

    pub async fn downloads_cancel(&self, id: &str) -> Result<Vec<DownloadItem>, AppError> {
        let id = id.trim();
        self.ensure_download_owned_by_active_profile(id)?;
        self.download_engine.cancel(id).await?;
        self.downloads_list()
    }

    pub async fn downloads_remove(&self, id: &str) -> Result<Vec<DownloadItem>, AppError> {
        let id = id.trim();
        self.ensure_download_owned_by_active_profile(id)?;
        self.download_engine.remove(id).await?;
        self.downloads_list()
    }

    pub fn downloads_open_folder(&self) -> Result<(), AppError> {
        let dir = self.downloads_dir();
        fs::create_dir_all(&dir)?;
        open_folder_native(&dir)
    }

    pub fn downloads_find_playable(
        &self,
        meta_id: &str,
        season: Option<i32>,
        episode: Option<i32>,
        video_id: Option<String>,
    ) -> Result<Option<DownloadItem>, AppError> {
        let profile_index = self.active_profile_index();
        Ok(self
            .download_engine
            .find_playable(profile_index, meta_id, season, episode, video_id.as_deref())?
            .map(redact_download_item))
    }

    pub fn downloads_set_concurrency(&self, limit: usize) -> Result<usize, AppError> {
        let clamped = self.download_engine.set_concurrency(clamp_concurrency(limit));
        self.storage
            .set_kv(KV_DOWNLOADS_CONCURRENCY, &clamped.to_string())?;
        self.download_concurrency.store(clamped, Ordering::Release);
        Ok(clamped)
    }

    // ---- Lifecycle Hygiene (Profile Switch, Wipe, Shutdown) ----

    pub(crate) fn clear_phase56_caches_on_profile_switch(&self) {
        if let Ok(mut g) = self.trailer_resolve_cancel.lock() {
            if let Some(tok) = g.take() {
                tok.cancel();
            }
        }
        if let Ok(mut g) = self.plex_pending_pins.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.plex_pending_auth.lock() {
            g.clear();
        }
        let active = self.active_profile_index();
        let p2p_settings = P2pSettings::load_from_storage(&self.storage, active).unwrap_or_default();
        self.p2p_backend.update_settings(p2p_settings);
        self.clear_phase78_caches_on_profile_switch();
    }

    pub async fn pause_and_stop_engines(&self) {
        if let Ok(mut g) = self.trailer_resolve_cancel.lock() {
            if let Some(tok) = g.take() {
                tok.cancel();
            }
        }
        if let Ok(mut eng) = self.trailer_engine.lock() {
            eng.force_shutdown();
        }
        let engine = Arc::clone(&self.download_engine);
        for profile_index in 1..=6 {
            if let Ok(items) = self.download_store.list(profile_index) {
                for item in items {
                    if item.status == DownloadStatus::Downloading || item.status == DownloadStatus::Queued {
                        let _ = engine.pause(&item.id).await;
                    }
                }
            }
        }
        self.usenet_sidecar.stop().await;
        let _ = self.cancel_and_take_p2p_stream();
        let _ = self.p2p_backend.shutdown().await;
    }

    pub async fn shutdown(&self) {
        self.pause_and_stop_engines().await;
        self.shutdown_phase78().await;
        if let Ok(mut relay_slot) = self.download_relay_task.lock() {
            if let Some(handle) = relay_slot.take() {
                handle.abort();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuvio_core::{AppPaths, AppStorage};
    use nuvio_streams::servers::{ServerMediaKind, ServerLibrary};

    use crate::host::{AppEvent, BoxFuture, FileDialogSpec, PlayerTelemetry, TrailerFrame, UiHost, WindowAction};

    struct NoopHost;
    impl UiHost for NoopHost {
        fn emit_event(&self, _event: AppEvent) {}
        fn push_telemetry(&self, _frame: PlayerTelemetry) {}
        fn push_trailer_frame(&self, _frame: TrailerFrame) {}
        fn request_window_action(&self, _action: WindowAction) {}
        fn open_file_dialog(&self, _spec: FileDialogSpec) -> BoxFuture<'static, Option<PathBuf>> {
            Box::pin(async { None })
        }
        fn open_external_url(&self, _url: String) -> Result<(), AppError> { Ok(()) }
        fn clipboard_write(&self, _text: String) -> Result<(), AppError> { Ok(()) }
        fn locale_changed(&self, _tag: String, _is_rtl: bool) {}
    }

    fn setup(tag: &str) -> (PathBuf, AppFacade) {
        let root = std::env::temp_dir().join(format!("nuvio-app-p6-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = AppPaths::from_roots(root.join("data"), root.join("cache"), None);
        let storage = AppStorage::open(paths).unwrap();
        let facade = AppFacade::from_storage(storage, Arc::new(NoopHost), None).unwrap();
        (root, facade)
    }

    #[tokio::test]
    async fn p2p_consent_gate_blocks_enabling_without_consent() {
        let (root, facade) = setup("p2p-consent");
        let mut s = P2pSettings::default();
        s.p2p_enabled = true;
        s.consent.accepted = false;

        let st = facade.p2p_set_settings(s).await.unwrap();
        assert!(!st.consent_accepted);
        assert!(!st.enabled);

        let accepted = facade.p2p_set_consent(true).await.unwrap();
        assert!(accepted.consent_accepted);
        assert!(accepted.enabled);

        let revoked = facade.p2p_set_consent(false).await.unwrap();
        assert!(!revoked.consent_accepted);
        assert!(!revoked.enabled);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn usenet_sources_store_secrets_in_vault_only_and_redact_dto_and_sqlite() {
        let (root, facade) = setup("usenet-secrets");
        let secret_pass = "UltraSecretNntpPass999";
        let secret_key = "NewznabSuperSecretApiKey888";

        let dto = facade
            .usenet_save_sources(UsenetSourcesSaveInput {
                enabled: true,
                first_use_accepted: true,
                providers: vec![UsenetProviderSaveInput {
                    id: "prov1".to_owned(),
                    name: "Eweka".to_owned(),
                    host: "news.eweka.nl".to_owned(),
                    port: 563,
                    tls: true,
                    username: Some("alice".to_owned()),
                    password: Some(secret_pass.to_owned()),
                    clear_password: false,
                    connections: 20,
                    enabled: true,
                    priority: 1,
                }],
                indexers: vec![UsenetIndexerSaveInput {
                    id: "idx1".to_owned(),
                    name: "Geek".to_owned(),
                    api_url: "https://api.nzbgeek.info".to_owned(),
                    api_path: Some("/api".to_owned()),
                    api_key: Some(secret_key.to_owned()),
                    clear_api_key: false,
                    enabled: true,
                    priority: 1,
                    fetch_results_limit: None,
                }],
                configuration: None,
                sort: Some(UsenetSort::Largest),
            })
            .unwrap();

        let serialized_dto = serde_json::to_string(&dto).unwrap();
        assert!(!serialized_dto.contains(secret_pass));
        assert!(!serialized_dto.contains(secret_key));
        assert!(dto.providers[0].has_password);
        assert_eq!(dto.providers[0].password_hint.as_deref(), Some("••••s999"));
        assert!(dto.indexers[0].has_api_key);
        assert_eq!(dto.indexers[0].api_key_hint.as_deref(), Some("••••y888"));
        assert_eq!(dto.sort, UsenetSort::Largest);

        // Confirm raw SQLite profile_settings JSON contains ZERO plaintext secrets!
        let raw_db = facade
            .storage
            .get_profile_setting(facade.active_profile_index(), NS_USENET_SOURCES)
            .unwrap()
            .unwrap();
        assert!(!raw_db.contains(secret_pass));
        assert!(!raw_db.contains(secret_key));

        // Confirm secrets actually live in SecretVault.
        let p_key = provider_password_vault_key(facade.active_profile_index(), "prov1");
        let i_key = indexer_api_key_vault_key(facade.active_profile_index(), "idx1");
        assert_eq!(facade.storage.vault().get_secret(&p_key).unwrap().as_deref(), Some(secret_pass));
        assert_eq!(facade.storage.vault().get_secret(&i_key).unwrap().as_deref(), Some(secret_key));

        // Updating non-secret field with password=None preserves vault secret; removing idx1 deletes its orphan Vault secret!
        let updated = facade
            .usenet_save_sources(UsenetSourcesSaveInput {
                enabled: true,
                first_use_accepted: true,
                providers: vec![UsenetProviderSaveInput {
                    id: "prov1".to_owned(),
                    name: "Eweka Renamed".to_owned(),
                    host: "news.eweka.nl".to_owned(),
                    port: 563,
                    tls: true,
                    username: Some("alice".to_owned()),
                    password: None,
                    clear_password: false,
                    connections: 30,
                    enabled: true,
                    priority: 1,
                }],
                indexers: vec![],
                configuration: None,
                sort: None,
            })
            .unwrap();
        assert!(updated.providers[0].has_password);
        assert_eq!(updated.sort, UsenetSort::Largest);
        assert_eq!(facade.storage.vault().get_secret(&p_key).unwrap().as_deref(), Some(secret_pass));
        assert_eq!(facade.storage.vault().get_secret(&i_key).unwrap(), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn usenet_clear_unplayable_resets_persisted_entries() {
        let (root, facade) = setup("usenet-unplayable");
        facade
            .usenet_unplayable
            .record(
                Some("https://example.com/a.nzb"),
                Some("Show.S01E01.1080p"),
                Some(1_000_000_000),
                &["nntps://news.example.com:563".to_owned()],
                nuvio_usenet::UsenetFailureCode::MissingArticle,
                Some(1_700_000_000_000),
            )
            .unwrap();
        assert!(facade.usenet_unplayable.len() >= 1);
        let cleared = facade.usenet_clear_unplayable().unwrap();
        assert!(cleared >= 1);
        assert_eq!(facade.usenet_unplayable.len(), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn servers_list_toggle_select_libraries_remove_redacts_tokens() {
        let (root, facade) = setup("servers-crud");
        let conn = ServerConnection {
            id: "jellyfin_srv1_user1".to_owned(),
            provider_id: JELLYFIN_ID.to_owned(),
            name: "Home Jellyfin".to_owned(),
            address: "http://192.168.1.2:8096".to_owned(),
            remote_server_id: "srv1".to_owned(),
            remote_user_id: "user1".to_owned(),
            user_name: "alice".to_owned(),
            credential_ref: String::new(),
            libraries: vec![
                ServerLibrary { id: "lib-movies".to_owned(), name: "Movies".to_owned(), kind: ServerMediaKind::Movie, selected: true },
                ServerLibrary { id: "lib-shows".to_owned(), name: "Shows".to_owned(), kind: ServerMediaKind::Series, selected: true },
            ],
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: false,
        };
        let secret_token = "jf_secret_access_token_xyz";
        facade
            .media_server_store
            .save(facade.active_profile_index(), &conn, secret_token, None)
            .unwrap();

        let listed = facade.servers_list().unwrap();
        assert_eq!(listed.len(), 1);
        let json = serde_json::to_string(&listed).unwrap();
        assert!(!json.contains(secret_token));
        assert!(!json.contains("credential_ref"));

        let toggled = facade.servers_toggle(&conn.id, false).unwrap();
        assert!(!toggled[0].enabled);

        let selected = facade
            .servers_select_libraries(&conn.id, vec!["lib-shows".to_owned()])
            .unwrap();
        assert!(!selected.libraries[0].selected);
        assert!(selected.libraries[1].selected);

        let removed = facade.servers_remove(&conn.id).unwrap();
        assert!(removed.is_empty());
        let (tok, _) = facade
            .media_server_store
            .load_tokens(facade.active_profile_index(), &conn.id)
            .unwrap();
        assert!(tok.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn downloads_enqueue_pause_remove_and_concurrency_clamping() {
        let (root, facade) = setup("downloads-crud");
        assert_eq!(facade.downloads_set_concurrency(99).unwrap(), 6);
        assert_eq!(facade.downloads_set_concurrency(0).unwrap(), 1);
        assert_eq!(facade.downloads_set_concurrency(3).unwrap(), 3);

        // Reject HLS .m3u8 URLs.
        assert!(
            facade
                .downloads_enqueue(DownloadEnqueueInput {
                    content_id: "tt1234567".to_owned(),
                    content_type: "movie".to_owned(),
                    title: "HLS Movie".to_owned(),
                    source_url: Some("https://cdn.example.com/playlist.m3u8".to_owned()),
                    addon_name: Some("Addon".to_owned()),
                    ..Default::default()
                })
                .await
                .is_err()
        );

        assert!(
            facade
                .downloads_enqueue(DownloadEnqueueInput {
                    content_id: "tt7654321".to_owned(),
                    content_type: "movie".to_owned(),
                    title: "Blocked IP".to_owned(),
                    source_url: Some("https://192.0.2.1/video.mp4".to_owned()),
                    addon_name: Some("Addon".to_owned()),
                    ..Default::default()
                })
                .await
                .is_err()
        );

        let mut headers = BTreeMap::new();
        headers.insert("Authorization".to_owned(), "Bearer top-secret-token".to_owned());
        headers.insert("Cookie".to_owned(), "sid=super-secret".to_owned());
        let outcome = facade
            .downloads_enqueue(DownloadEnqueueInput {
                content_id: "tt7654321".to_owned(),
                content_type: "movie".to_owned(),
                title: "Test Movie".to_owned(),
                source_url: Some("https://media.example.invalid/video.mp4".to_owned()),
                addon_name: Some("Addon".to_owned()),
                headers,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(!outcome.replaced);
        let items = facade.downloads_list().unwrap();
        assert_eq!(items.len(), 1);
        let listed_json = serde_json::to_string(&items).unwrap();
        assert!(!listed_json.contains("top-secret-token"));
        assert!(!listed_json.contains("super-secret"));
        assert!(items[0].meta.source_headers.is_empty());

        let paused = facade.downloads_pause(&outcome.id).await.unwrap();
        assert_eq!(paused.len(), 1);

        let removed = facade.downloads_remove(&outcome.id).await.unwrap();
        assert!(removed.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn phase6_dto_wire_contracts_round_trip() {
        // DownloadEnqueueInput (flat canonical snake_case)
        let enq: DownloadEnqueueInput = serde_json::from_str(
            r#"{
                "content_id": "tt0133093",
                "content_type": "movie",
                "title": "The Matrix",
                "source_url": "https://cdn.example.com/matrix.mp4"
            }"#,
        )
        .unwrap();
        assert!(enq.headers.is_empty());
        assert!(enq.subtitles.is_empty());
        assert!(!enq.is_media_server_download);
        let enq_v = serde_json::to_value(&enq).unwrap();
        for key in ["content_id", "content_type", "title", "source_url", "headers", "subtitles", "is_media_server_download"] {
            assert!(enq_v.get(key).is_some(), "missing {key}");
        }

        // MediaServerAdd aliases (canonical name/url, aliases display_name/address, and explicit null name)
        let jf: JellyfinEmbySignInInput = serde_json::from_str(
            r#"{ "provider_id": "jellyfin", "display_name": "Home", "address": "http://127.0.0.1:8096", "username": "u", "password": "p" }"#,
        )
        .unwrap();
        assert_eq!(jf.name.as_deref(), Some("Home"));
        assert_eq!(jf.url, "http://127.0.0.1:8096");
        let jf_v = serde_json::to_value(&jf).unwrap();
        assert_eq!(jf_v["name"], "Home");
        assert_eq!(jf_v["url"], "http://127.0.0.1:8096");
        let jf_null: JellyfinEmbySignInInput = serde_json::from_str(
            r#"{ "provider_id": "emby", "name": null, "url": "http://127.0.0.1:8096", "username": "u", "password": "p" }"#,
        )
        .unwrap();
        assert_eq!(jf_null.name, None);

        let silo: SiloLoginInput = serde_json::from_str(
            r#"{ "name": "My Silo", "url": "https://silo.example.com", "username": "u", "password": "p" }"#,
        )
        .unwrap();
        assert_eq!(silo.name.as_deref(), Some("My Silo"));
        assert_eq!(silo.url, "https://silo.example.com");
        let silo_null: SiloLoginInput = serde_json::from_str(
            r#"{ "name": null, "url": "https://silo.example.com", "username": "u", "password": "p" }"#,
        )
        .unwrap();
        assert_eq!(silo_null.name, None);

        // PlexPinStartDto & PlexPinPollDto
        let pin = PlexPinStartDto {
            pin_id: 99,
            code: "ABCD".to_owned(),
            auth_url: "https://app.plex.tv/auth".to_owned(),
            expires_at_ms: 1_800_000_000_000,
        };
        let pin_v = serde_json::to_value(&pin).unwrap();
        for key in ["pin_id", "code", "auth_url", "expires_at_ms"] {
            assert!(pin_v.get(key).is_some(), "missing {key}");
        }
        assert_eq!(serde_json::from_value::<PlexPinStartDto>(pin_v).unwrap(), pin);

        let poll = PlexPinPollDto {
            status: "authorized".to_owned(),
            servers: vec![PlexServerCandidateDto {
                machine_id: "m1".to_owned(),
                name: "Plex Box".to_owned(),
                address: "http://10.0.0.2:32400".to_owned(),
                addresses: vec!["http://10.0.0.2:32400".to_owned()],
                owned: true,
                local: true,
            }],
        };
        let poll_v = serde_json::to_value(&poll).unwrap();
        assert_eq!(poll_v["status"], "authorized");
        for key in ["machine_id", "name", "address", "addresses", "owned", "local"] {
            assert!(poll_v["servers"][0].get(key).is_some(), "missing {key}");
        }
        assert_eq!(serde_json::from_value::<PlexPinPollDto>(poll_v).unwrap(), poll);

        // P2pStatusDto
        let p2p = P2pStatusDto {
            consent_accepted: true,
            enabled: true,
            installed: false,
            running: false,
            engine_version: None,
            cache_mode: "disk".to_owned(),
            cache_limit_mb: 2048,
            upload_policy: "unlimited".to_owned(),
            disk_cache_used_bytes: 0,
        };
        let p2p_v = serde_json::to_value(&p2p).unwrap();
        for key in [
            "consent_accepted", "enabled", "installed", "running", "engine_version",
            "cache_mode", "cache_limit_mb", "upload_policy", "disk_cache_used_bytes",
        ] {
            assert!(p2p_v.get(key).is_some(), "missing {key}");
        }
        assert_eq!(serde_json::from_value::<P2pStatusDto>(p2p_v).unwrap(), p2p);

        // UsenetStatusDto & UsenetSourcesDto
        let ust = UsenetStatusDto {
            installed: true,
            running: false,
            version: Some("0.1.0".to_owned()),
            port: None,
            active_sessions: 0,
            max_concurrency: 20,
            cache_bytes: 1024,
        };
        let ust_v = serde_json::to_value(&ust).unwrap();
        for key in ["installed", "running", "version", "port", "active_sessions", "max_concurrency", "cache_bytes"] {
            assert!(ust_v.get(key).is_some(), "missing {key}");
        }
        assert_eq!(serde_json::from_value::<UsenetStatusDto>(ust_v).unwrap(), ust);

        let usrc = UsenetSourcesDto {
            enabled: true,
            first_use_accepted: true,
            providers: vec![],
            indexers: vec![],
            configuration: UsenetConfiguration::default(),
            sort: UsenetSort::Quality,
        };
        let usrc_v = serde_json::to_value(&usrc).unwrap();
        for key in ["providers", "indexers", "configuration", "sort"] {
            assert!(usrc_v.get(key).is_some(), "missing {key}");
        }
        let _round: UsenetSourcesDto = serde_json::from_value(usrc_v).unwrap();

        // UsenetTestResultDto lowercase result variants
        for (raw, expected) in [
            (NntpTestResult::Success, "success"),
            (NntpTestResult::Auth, "auth_failed"),
            (NntpTestResult::Tls, "tls_failed"),
            (NntpTestResult::Refused, "connection_refused"),
            (NntpTestResult::Unreachable, "timeout"),
            (NntpTestResult::PrivateNetwork, "error"),
            (NntpTestResult::Invalid, "error"),
        ] {
            let dto = UsenetTestResultDto::from(NntpTestReport {
                result: raw,
                connect_ms: 10,
                auth_ms: 5,
                total_ms: 15,
                used_starttls: false,
            });
            assert_eq!(dto.result, expected);
            let v = serde_json::to_value(&dto).unwrap();
            assert_eq!(v["result"], expected);
            assert_eq!(serde_json::from_value::<UsenetTestResultDto>(v).unwrap(), dto);
        }
    }

    #[test]
    fn usenet_sources_persist_and_reload_configuration_and_sort() {
        let (root, facade) = setup("usenet-cfg-sort");
        let mut custom_cfg = UsenetConfiguration::default();
        custom_cfg.max_connections = 42;
        custom_cfg.read_ahead = 64;
        custom_cfg.cache_nzb = false;

        let saved = facade
            .usenet_save_sources(UsenetSourcesSaveInput {
                enabled: false,
                first_use_accepted: true,
                providers: vec![],
                indexers: vec![],
                configuration: Some(custom_cfg),
                sort: Some(UsenetSort::Smallest),
            })
            .unwrap();
        assert_eq!(saved.configuration.max_connections, 42);
        assert_eq!(saved.configuration.read_ahead, 64);
        assert!(!saved.configuration.cache_nzb);
        assert_eq!(saved.sort, UsenetSort::Smallest);

        let reloaded = facade.usenet_get_sources().unwrap();
        assert_eq!(reloaded.configuration.max_connections, 42);
        assert_eq!(reloaded.configuration.read_ahead, 64);
        assert!(!reloaded.configuration.cache_nzb);
        assert_eq!(reloaded.sort, UsenetSort::Smallest);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sanitize_p2p_trackers_strips_prefix_filters_dedupes_and_caps() {
        let mut raw = vec![
            "tracker:udp://tracker.opentrackr.org:1337/announce".to_owned(),
            "TRACKER:https://tracker.example/announce".to_owned(),
            "udp://tracker.opentrackr.org:1337/announce".to_owned(),
            "dht:f8fbe0647f697440692205118faf01c179686427".to_owned(),
            "ééééé".to_owned(),
            "aéééé".to_owned(),
            "éééétracker:udp://example.com/announce".to_owned(),
            "ftp://invalid.example/announce".to_owned(),
            "udp://bad\nnewline/announce".to_owned(),
            "udp://".to_owned(),
            format!("https://example.com/{}", "a".repeat(520)),
            "wss://tracker.openwebtorrent.com".to_owned(),
        ];
        for i in 0..80 {
            raw.push(format!("http://t{i}.example.com/announce"));
        }
        let got = sanitize_p2p_trackers(&raw);
        assert_eq!(got.len(), MAX_P2P_TRACKERS);
        assert_eq!(got[0], "udp://tracker.opentrackr.org:1337/announce");
        assert_eq!(got[1], "https://tracker.example/announce");
        assert_eq!(got[2], "wss://tracker.openwebtorrent.com");
        assert!(got.iter().all(|t| !t.starts_with("dht:") && !t.contains('\n')));
    }

    #[tokio::test]
    async fn p2p_open_stream_enforces_consent_disabled_hash_and_installed_gates() {
        let (root, facade) = setup("p2p-open-gates");
        let req = P2pStreamRequest {
            info_hash: "f8fbe0647f697440692205118faf01c179686427".to_owned(),
            file_idx: None,
            filename: Some("movie.mkv".to_owned()),
            trackers: vec![],
        };

        let err = facade.p2p_open_stream(req.clone()).await.unwrap_err().to_string();
        assert!(err.contains("p2p_consent_required"), "unexpected error: {err}");

        let mut disabled = P2pSettings::default();
        disabled.consent = P2pConsent::accepted_now();
        disabled.p2p_enabled = false;
        facade.p2p_set_settings(disabled).await.unwrap();
        let err = facade.p2p_open_stream(req.clone()).await.unwrap_err().to_string();
        assert!(err.contains("p2p_disabled"), "unexpected error: {err}");

        facade.p2p_set_consent(true).await.unwrap();
        let bad_hash = P2pStreamRequest {
            info_hash: "not-a-hash".to_owned(),
            ..req.clone()
        };
        let err = facade.p2p_open_stream(bad_hash).await.unwrap_err().to_string();
        assert!(err.contains("p2p_invalid_info_hash"), "unexpected error: {err}");

        // Tests run with legacy_data_dir = None and empty data_dir; expect NotInstalled unless env overrides.
        if std::env::var_os(nuvio_p2p::ENGINE_PATH_ENV).is_none()
            && nuvio_p2p::NuvioEngineLibrary::resolve_path(Some(&root.join("data"))).is_none()
        {
            let err = facade.p2p_open_stream(req).await.unwrap_err().to_string();
            assert!(err.contains("p2p_engine_not_installed"), "unexpected error: {err}");
        }

        facade.set_p2p_active_stream_id(Some("s-1".to_owned()));
        facade.p2p_close_stream(Some("other")).await.unwrap();
        assert_eq!(facade.active_p2p_stream_id().as_deref(), Some("s-1"));
        facade.p2p_close_stream(Some("s-1")).await.unwrap();
        assert_eq!(facade.active_p2p_stream_id(), None);

        facade.set_p2p_active_stream_id(Some("s-2".to_owned()));
        facade.p2p_close_stream(None).await.unwrap();
        assert_eq!(facade.active_p2p_stream_id(), None);

        let gen_before = facade.p2p_active_stream.lock().unwrap().0;
        facade.set_p2p_active_stream_id(Some("s-3".to_owned()));
        assert_eq!(facade.cancel_and_take_p2p_stream().as_deref(), Some("s-3"));
        let gen_after_take = facade.p2p_active_stream.lock().unwrap().0;
        assert_eq!(gen_after_take, gen_before.wrapping_add(1));
        assert_eq!(facade.active_p2p_stream_id(), None);

        facade.set_p2p_active_stream_id(Some("s-4".to_owned()));
        facade.p2p_set_consent(false).await.unwrap();
        assert_eq!(facade.active_p2p_stream_id(), None);
        let gen_after_revoke = facade.p2p_active_stream.lock().unwrap().0;
        assert!(gen_after_revoke > gen_after_take);

        facade.set_p2p_active_stream_id(Some("s-5".to_owned()));
        let mut disabled_again = P2pSettings::default();
        disabled_again.consent = P2pConsent::accepted_now();
        disabled_again.p2p_enabled = false;
        facade.p2p_set_settings(disabled_again).await.unwrap();
        assert_eq!(facade.active_p2p_stream_id(), None);
        let gen_after_disable = facade.p2p_active_stream.lock().unwrap().0;
        assert!(gen_after_disable > gen_after_revoke);

        facade.set_p2p_active_stream_id(Some("s-6".to_owned()));
        facade.pause_and_stop_engines().await;
        assert_eq!(facade.active_p2p_stream_id(), None);
        assert!(facade.p2p_active_stream.lock().unwrap().0 > gen_after_disable);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_pack_spec_from_env_fails_closed_without_sha256() {
        // Test helper logic without mutating process env in parallel Rust 2024 tests.
        let err = build_pack_spec_from_values(
            NUVIO_ENGINE_PACK_NAME,
            NUVIO_ENGINE_VERSION,
            "nuvio_engine.dll",
            "NUVIO_P2P_PACK",
            PackEnvValues {
                url: Some("https://example.com/nuvio_engine.dll"),
                sha256: None,
                sig: None,
                pubkey: None,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("SHA-256"), "unexpected error: {err}");
    }

    #[test]
    fn import_legacy_nuvio_engine_copies_valid_and_rejects_oversized() {
        let root = std::env::temp_dir().join(format!("nuvio-app-p6-import-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let legacy_root = root.join("legacy-engine");
        let sub = legacy_root.join("44e0db5f");
        fs::create_dir_all(&sub).unwrap();
        let data_dir = root.join("data");
        let lib_name = "nuvio_engine.dll";

        let src = sub.join(lib_name);
        fs::write(&src, b"dummy-engine-bytes").unwrap();
        assert!(import_legacy_nuvio_engine_from_root(&legacy_root, &data_dir, lib_name, false));
        let dest_dir = data_dir
            .join("packs")
            .join(NUVIO_ENGINE_PACK_NAME)
            .join(NUVIO_ENGINE_VERSION);
        let dest = dest_dir.join(lib_name);
        assert_eq!(fs::read(&dest).unwrap(), b"dummy-engine-bytes");

        // Zero-byte candidate must be rejected.
        let _ = fs::remove_file(&dest);
        fs::write(&src, b"").unwrap();
        assert!(!import_legacy_nuvio_engine_from_root(&legacy_root, &data_dir, lib_name, false));
        assert!(!dest.exists());

        // verify_load rejects invalid binary bytes and cleans up temp file.
        fs::write(&src, b"not-a-valid-native-library").unwrap();
        assert!(!import_legacy_nuvio_engine_from_root(&legacy_root, &data_dir, lib_name, true));
        assert!(!dest.exists());
        let tmp = dest_dir.join(format!(".tmp.{}.{lib_name}", std::process::id()));
        assert!(!tmp.exists());

        // Oversized candidate must be rejected.
        let _ = fs::remove_file(&dest);
        let f = fs::File::create(&src).unwrap();
        f.set_len(MAX_LEGACY_ENGINE_BYTES + 1).unwrap();
        drop(f);
        assert!(!import_legacy_nuvio_engine_from_root(&legacy_root, &data_dir, lib_name, false));
        assert!(!dest.exists());

        // Enforce 16-subdir scan cap.
        let cap_root = root.join("cap-engine");
        for i in 0..=MAX_LEGACY_ENGINE_SUBDIRS {
            let dir = cap_root.join(format!("sub-{i:02}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(lib_name), b"valid").unwrap();
        }
        assert_eq!(
            collect_legacy_engine_candidates(&cap_root, lib_name).len(),
            MAX_LEGACY_ENGINE_SUBDIRS
        );

        #[cfg(target_os = "windows")]
        {
            let win_paths = nuvio_core::AppPaths::from_roots(
                PathBuf::from(r"C:\Users\u\AppData\Roaming\NuvioAir"),
                PathBuf::from(r"C:\Users\u\AppData\Local\NuvioAir\Cache"),
                Some(PathBuf::from(r"C:\Users\u\AppData\Roaming\Nuvio")),
            );
            let roots = legacy_engine_roots_for(&win_paths);
            assert!(roots.iter().any(|p| p.ends_with(r"Nuvio\Cache\nuvio-engine\windows")));
            assert!(roots.iter().all(|p| !p.to_string_lossy().contains(r"NuvioAir\nuvio")));
        }

        #[cfg(unix)]
        {
            let target = root.join("outside.so");
            fs::write(&target, b"outside").unwrap();
            let _ = fs::remove_file(&src);
            std::os::unix::fs::symlink(&target, &src).unwrap();
            assert!(!import_legacy_nuvio_engine_from_root(&legacy_root, &data_dir, lib_name, false));
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plex_pin_candidates_filter_to_retained_pending_auth() {
        let (root, facade) = setup("plex_cap");
        let now = Instant::now();
        let total = crate::facade::PLEX_PENDING_AUTH_CAP + 12;
        let resources: Vec<PlexServer> = (0..total)
            .map(|i| PlexServer {
                machine_id: format!("srv-{i:03}"),
                name: format!("Plex {i}"),
                owned: true,
                access_token: "srv-tok".to_owned(),
                addresses: Vec::new(),
                address: None,
            })
            .collect();
        let account = PlexAccount {
            token: "tok".to_owned(),
            id: "1".to_owned(),
            uuid: "uuid-1".to_owned(),
            name: "user".to_owned(),
        };
        let returned = facade.store_plex_pin_candidates(resources, &account, now);
        assert_eq!(returned.len(), crate::facade::PLEX_PENDING_AUTH_CAP);
        let pending = facade.plex_pending_auth.lock().unwrap();
        assert_eq!(pending.len(), crate::facade::PLEX_PENDING_AUTH_CAP);
        for opt in &returned {
            assert!(
                pending.contains_key(&opt.machine_id),
                "returned server {} was evicted from pending_plex_auth",
                opt.machine_id
            );
        }
        drop(pending);
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn downloads_enqueue_derives_media_server_download_server_side() {
        let (root, facade) = setup("downloads-ms-ssrf");

        // Spoofed IPC flag must NOT unlock private/loopback media-server downloads.
        for url in [
            "http://127.0.0.1:8096/Items/abc/Download",
            "http://127.0.0.1:8080/secret?download=1",
        ] {
            let err = facade
                .downloads_enqueue(DownloadEnqueueInput {
                    content_id: "tt9000001".to_owned(),
                    content_type: "movie".to_owned(),
                    title: "Spoofed MS".to_owned(),
                    source_url: Some(url.to_owned()),
                    is_media_server_download: true,
                    ..Default::default()
                })
                .await
                .unwrap_err();
            assert!(
                matches!(err, AppError::InvalidArgument(_)),
                "expected rejection without configured server for {url}, got {err:?}"
            );
        }

        // Configure an enabled media server at http://127.0.0.1:8096.
        let conn = ServerConnection {
            id: "jellyfin_local_1".to_owned(),
            provider_id: JELLYFIN_ID.to_owned(),
            name: "Local Jellyfin".to_owned(),
            address: "http://127.0.0.1:8096".to_owned(),
            remote_server_id: "local".to_owned(),
            remote_user_id: "u1".to_owned(),
            user_name: "alice".to_owned(),
            credential_ref: String::new(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: false,
        };
        facade
            .media_server_store
            .save(facade.active_profile_index(), &conn, "tok", None)
            .unwrap();

        // Matching enabled server + valid media-server download endpoint succeeds even when IPC sends false.
        let outcome = facade
            .downloads_enqueue(DownloadEnqueueInput {
                content_id: "tt9000002".to_owned(),
                content_type: "movie".to_owned(),
                title: "Allowed MS".to_owned(),
                source_url: Some("http://127.0.0.1:8096/Items/abc/Download".to_owned()),
                is_media_server_download: false,
                ..Default::default()
            })
            .await
            .unwrap();
        let items = facade.downloads_list().unwrap();
        let saved = items.iter().find(|i| i.id == outcome.id).unwrap();
        assert!(
            saved.meta.is_media_server_download,
            "server-side derivation must set is_media_server_download = true"
        );
        let _ = facade.downloads_remove(&outcome.id).await;

        // Same origin with arbitrary ?download=1 URL MUST still be rejected even if IPC sends true.
        let err = facade
            .downloads_enqueue(DownloadEnqueueInput {
                content_id: "tt9000003".to_owned(),
                content_type: "movie".to_owned(),
                title: "Arbitrary Query".to_owned(),
                source_url: Some("http://127.0.0.1:8096/secret?download=1".to_owned()),
                is_media_server_download: true,
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, AppError::InvalidArgument(_)),
            "expected arbitrary ?download=1 on media server origin to be rejected, got {err:?}"
        );

        // Disabled media server must NOT authorize private download.
        facade.servers_toggle(&conn.id, false).unwrap();
        let err = facade
            .downloads_enqueue(DownloadEnqueueInput {
                content_id: "tt9000004".to_owned(),
                content_type: "movie".to_owned(),
                title: "Disabled MS".to_owned(),
                source_url: Some("http://127.0.0.1:8096/Items/def/Download".to_owned()),
                is_media_server_download: true,
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, AppError::InvalidArgument(_)),
            "expected disabled media server to reject private download, got {err:?}"
        );

        let _ = fs::remove_dir_all(&root);
    }
}

fn open_folder_native(dir: &Path) -> Result<(), AppError> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(dir)
            .spawn()
            .map_err(AppError::Io)?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(dir)
            .spawn()
            .map_err(AppError::Io)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map_err(AppError::Io)?;
        Ok(())
    }
}
