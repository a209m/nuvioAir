use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nuvio_core::{AppStorage, detect_total_ram_bytes};
use serde::{Deserialize, Serialize};

use crate::error::P2pError;
use crate::models::P2pCacheClearResult;

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * 1024 * 1024;

pub const MIN_MEMORY_STORAGE_BYTES: u64 = 128 * MIB;
pub const MAX_DESKTOP_MEMORY_STORAGE_BYTES: u64 = 2 * GIB;
pub const DEFAULT_MEMORY_CACHE_CAPACITY_BYTES: u64 = 64 * MIB;
pub const DEFAULT_WARM_TORRENT_TIMEOUT_MS: u32 = 30_000;
pub const METADATA_TIMEOUT: Duration = Duration::from_secs(60);
pub const STATS_POLL_INTERVAL: Duration = Duration::from_millis(250);
pub const SAMPLE_LOG_INTERVAL: Duration = Duration::from_millis(1_000);
pub const PROFILE_SETTINGS_NAMESPACE: &str = "torrent_settings";
pub const CURRENT_CONSENT_POLICY_VERSION: u32 = 1;

/// Speed/connection profile mapped directly to `NuvioTorrentProfile`.
///
/// Exact per-profile connection/rate caps live inside `nuvio_engine` v0.1.9; the C ABI
/// accepts only this enum (`0 = Soft`, `1 = Balanced`, `2 = Fast`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[repr(i32)]
pub enum P2pTorrentProfile {
    Soft = 0,
    #[default]
    Balanced = 1,
    Fast = 2,
}

impl P2pTorrentProfile {
    pub const ALL: [Self; 3] = [Self::Soft, Self::Balanced, Self::Fast];

    pub const fn native_value(self) -> i32 {
        self as i32
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Soft => "SOFT",
            Self::Balanced => "BALANCED",
            Self::Fast => "FAST",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Soft => "Soft",
            Self::Balanced => "Balanced",
            Self::Fast => "Fast",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Soft => "Uses fewer peer connections to reduce battery and network load",
            Self::Balanced => "Recommended balance of startup speed and connection stability",
            Self::Fast => "Uses more peer connections for difficult or high-bitrate torrents",
        }
    }
}

/// Upload policy mapped to `NuvioUploadMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[repr(i32)]
pub enum P2pUploadMode {
    Disabled = 0,
    #[default]
    Unlimited = 1,
    Limited = 2,
}

impl P2pUploadMode {
    pub const fn native_value(self) -> i32 {
        self as i32
    }
}

/// Backing storage mode mapped to `NuvioStorageMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[repr(i32)]
pub enum P2pStorageMode {
    #[default]
    Disk = 0,
    Memory = 1,
}

impl P2pStorageMode {
    pub const fn native_value(self) -> i32 {
        self as i32
    }
}

/// Cache size selection matching `NuvioDesktop` `P2pCacheSize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum P2pCacheSize {
    MemoryOnly,
    None,
    #[default]
    Gb2,
    Gb5,
    Gb10,
}

impl P2pCacheSize {
    pub const ALL: [Self; 5] = [
        Self::MemoryOnly,
        Self::None,
        Self::Gb2,
        Self::Gb5,
        Self::Gb10,
    ];

    pub const fn disk_bytes(self) -> u64 {
        match self {
            Self::MemoryOnly | Self::None => 0,
            Self::Gb2 => 2 * GIB,
            Self::Gb5 => 5 * GIB,
            Self::Gb10 => 10 * GIB,
        }
    }

    pub const fn storage_mode(self) -> P2pStorageMode {
        match self {
            Self::MemoryOnly => P2pStorageMode::Memory,
            Self::None | Self::Gb2 | Self::Gb5 | Self::Gb10 => P2pStorageMode::Disk,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MemoryOnly => "MEMORY_ONLY",
            Self::None => "NONE",
            Self::Gb2 => "GB_2",
            Self::Gb5 => "GB_5",
            Self::Gb10 => "GB_10",
        }
    }
}

/// Explicit user consent record persisted inside `profile_settings` (`torrent_settings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pConsent {
    pub accepted: bool,
    pub accepted_at_unix_ms: Option<i64>,
    pub policy_version: u32,
}

impl Default for P2pConsent {
    fn default() -> Self {
        Self {
            accepted: false,
            accepted_at_unix_ms: None,
            policy_version: CURRENT_CONSENT_POLICY_VERSION,
        }
    }
}

impl P2pConsent {
    pub fn accepted_now() -> Self {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Self {
            accepted: true,
            accepted_at_unix_ms: Some(now_ms),
            policy_version: CURRENT_CONSENT_POLICY_VERSION,
        }
    }
}

/// Profile-scoped P2P settings persisted in `nuvio-core`'s `profile_settings` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pSettings {
    #[serde(default)]
    pub p2p_enabled: bool,
    #[serde(default = "default_true")]
    pub enable_upload: bool,
    #[serde(default)]
    pub hide_torrent_stats: bool,
    #[serde(default)]
    pub torrent_profile: P2pTorrentProfile,
    #[serde(default)]
    pub cache_size: P2pCacheSize,
    #[serde(default)]
    pub consent: P2pConsent,
}

const fn default_true() -> bool {
    true
}

impl Default for P2pSettings {
    fn default() -> Self {
        Self {
            p2p_enabled: false,
            enable_upload: true,
            hide_torrent_stats: false,
            torrent_profile: P2pTorrentProfile::Balanced,
            cache_size: P2pCacheSize::Gb2,
            consent: P2pConsent::default(),
        }
    }
}

impl P2pSettings {
    pub fn load_from_storage(storage: &AppStorage, profile_index: i64) -> Result<Self, P2pError> {
        let Some(raw) = storage.get_profile_setting(profile_index, PROFILE_SETTINGS_NAMESPACE)?
        else {
            return Ok(Self::default());
        };
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save_to_storage(
        &self,
        storage: &AppStorage,
        profile_index: i64,
    ) -> Result<(), P2pError> {
        storage.ensure_profile_exists(profile_index)?;
        let json = serde_json::to_string(self)?;
        storage.set_profile_setting(profile_index, PROFILE_SETTINGS_NAMESPACE, &json)?;
        Ok(())
    }

    /// Enables P2P only when explicit user consent has been granted.
    pub fn enable_with_consent(&mut self) {
        self.consent = P2pConsent::accepted_now();
        self.p2p_enabled = true;
    }

    pub fn config_key(&self) -> P2pEngineConfigKey {
        P2pEngineConfigKey {
            upload_enabled: self.enable_upload,
            torrent_profile: self.torrent_profile,
            cache_size: self.cache_size,
        }
    }
}

/// Subset of settings that forces an engine rebuild when changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pEngineConfigKey {
    pub upload_enabled: bool,
    pub torrent_profile: P2pTorrentProfile,
    pub cache_size: P2pCacheSize,
}

/// Engine creation configuration mapped onto `nuvio_engine`'s `NativeConfig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct P2pEngineConfig {
    pub data_directory: PathBuf,
    pub cache_directory: PathBuf,
    pub memory_cache_capacity_bytes: u64,
    pub disk_cache_capacity_bytes: u64,
    pub storage_mode: P2pStorageMode,
    pub memory_storage_capacity_bytes: u64,
    pub listen_port: u16,
    pub torrent_profile: P2pTorrentProfile,
    pub upload_mode: P2pUploadMode,
    pub upload_limit_bytes_per_second: u64,
    pub stream_inactivity_timeout_ms: u32,
    pub warm_torrent_timeout_ms: u32,
    pub tls_ca_bundle_path: Option<PathBuf>,
}

/// Computes desktop `Memory` storage capacity: `(total_ram_bytes / 8).clamp(128 MiB, 2 GiB)`.
pub fn desktop_memory_storage_capacity_bytes(total_ram_bytes: u64) -> u64 {
    (total_ram_bytes / 8).clamp(MIN_MEMORY_STORAGE_BYTES, MAX_DESKTOP_MEMORY_STORAGE_BYTES)
}

/// Detects host physical RAM via `nuvio_core::detect_total_ram_bytes()` and clamps the P2P budget.
pub fn auto_memory_storage_capacity_bytes() -> u64 {
    desktop_memory_storage_capacity_bytes(detect_total_ram_bytes().unwrap_or(0))
}

/// Builds an engine configuration matching `DesktopEngineConfig.kt` defaults.
pub fn build_engine_config(
    data_dir: &Path,
    cache_dir: &Path,
    settings: &P2pSettings,
    memory_storage_capacity_bytes: u64,
) -> P2pEngineConfig {
    P2pEngineConfig {
        data_directory: data_dir.join("nuvio-engine").join("state"),
        cache_directory: cache_dir.join("nuvio-engine"),
        memory_cache_capacity_bytes: DEFAULT_MEMORY_CACHE_CAPACITY_BYTES,
        disk_cache_capacity_bytes: settings.cache_size.disk_bytes(),
        storage_mode: settings.cache_size.storage_mode(),
        memory_storage_capacity_bytes: memory_storage_capacity_bytes
            .clamp(MIN_MEMORY_STORAGE_BYTES, MAX_DESKTOP_MEMORY_STORAGE_BYTES),
        listen_port: 0,
        torrent_profile: settings.torrent_profile,
        upload_mode: if settings.enable_upload {
            P2pUploadMode::Unlimited
        } else {
            P2pUploadMode::Disabled
        },
        upload_limit_bytes_per_second: 0,
        // App-owned stream routes disable automatic inactivity expiry (`DesktopEngineConfig.kt`).
        stream_inactivity_timeout_ms: 0,
        warm_torrent_timeout_ms: DEFAULT_WARM_TORRENT_TIMEOUT_MS,
        tls_ca_bundle_path: None,
    }
}

/// Flattens accidental `payload/payload/*` nesting created by older engine versions without
/// overwriting current files in `payload/`.
pub fn migrate_nested_payload_directory(cache_dir: &Path) -> Result<(), P2pError> {
    let payload_dir = cache_dir.join("payload");
    let nested_dir = payload_dir.join("payload");
    let Ok(entries) = fs::read_dir(&nested_dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let src = entry.path();
        let target = payload_dir.join(entry.file_name());
        if target.exists() || fs::rename(&src, &target).is_err() {
            if src.is_dir() {
                let _ = fs::remove_dir_all(&src);
            } else {
                let _ = fs::remove_file(&src);
            }
        }
    }
    let _ = fs::remove_dir_all(&nested_dir);
    Ok(())
}

/// Evicts oldest cached payload files under `cache_dir` until total remaining bytes are
/// `<= target_bytes`. Used by offline maintenance and unit verification.
pub fn evict_disk_cache_dir(
    cache_dir: &Path,
    target_bytes: u64,
) -> Result<P2pCacheClearResult, P2pError> {
    if !cache_dir.exists() {
        return Ok(P2pCacheClearResult::default());
    }

    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    collect_files_recursive(cache_dir, &mut files)?;
    files.sort_by_key(|(_, _, modified)| *modified);

    let mut total_bytes: u64 = files.iter().map(|(_, size, _)| *size).sum();
    let mut reclaimed_bytes: u64 = 0;

    for (path, size, _) in files {
        if total_bytes <= target_bytes {
            break;
        }
        fs::remove_file(&path)?;
        total_bytes = total_bytes.saturating_sub(size);
        reclaimed_bytes = reclaimed_bytes.saturating_add(size);
    }

    prune_empty_dirs(cache_dir);

    Ok(P2pCacheClearResult {
        reclaimed_bytes,
        remaining_bytes: total_bytes,
        protected_bytes: 0,
    })
}

fn collect_files_recursive(
    dir: &Path,
    out: &mut Vec<(PathBuf, u64, SystemTime)>,
) -> Result<(), P2pError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files_recursive(&path, out)?;
        } else if meta.is_file() {
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            out.push((path, meta.len(), modified));
        }
    }
    Ok(())
}

fn prune_empty_dirs(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            prune_empty_dirs(&path);
            let _ = fs::remove_dir(&path);
        }
    }
}
