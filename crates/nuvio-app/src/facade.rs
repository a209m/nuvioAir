use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lru::LruCache;
use nuvio_catalog::discovery::CatalogScrollCache;
use nuvio_catalog::library::{
    CalendarStore, CollectionStore, EpisodeShuffle, LibraryStore, PersistedShuffleHistory,
    SHUFFLE_MAX_SESSIONS, ShuffleSurface,
};
use nuvio_catalog::{
    DEFAULT_MDBLIST_BASE_URL, DEFAULT_TMDB_BASE_URL, ImdbEpisodeRatingsRepository,
    MdbListAuthClient, MdbListDeviceSession, MdbListHttpClient, MdbListRatingsService,
    SeriesGraphClient, TmdbCaches, TmdbClient, TmdbSettings,
};
use nuvio_mpv::{TRAILER_IDLE_REAP_TIMEOUT, TrailerEngine, TrailerExtractor};
use nuvio_p2p::{NuvioEngineBackend, NuvioEnginePackManager, P2pSettings};
use nuvio_plugins::{PluginRepository, PluginRuntime};
use nuvio_streams::downloads::{
    DEFAULT_DOWNLOAD_CONCURRENCY, DownloadEngine, DownloadEngineConfig, DownloadStore,
    P2pDownloadHook, clamp_concurrency,
};
use nuvio_streams::servers::{
    EmbyProvider, JellyfinProvider, MediaBrowserFlavor, PlexPin, PlexProvider, ServerStore,
    SiloProvider,
};
use nuvio_streams::skip::{ParentalGuideClient, SkipProviderClient};
use nuvio_streams::{
    AddonClient, AddonManifest, AddonRefreshJobs, AddonRepository, BingeGroupCache,
    DebridResolveCache, DirectDebridStreamPreparer, StreamBadgePresentation, StreamLinkCache,
    StreamSearchSessions, TrackingAddonConsent,
};
use nuvio_usenet::{
    NZB_CACHE_DIR_NAME, NntpTester, SidecarPackInstaller, SidecarProcessConfig, USENET_PACK_NAME,
    UnplayableReleases, UsenetSidecar,
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use nuvio_autosync::{AutoSyncResultCache, ContainerIndexCache, SubtitleDelayState};
use nuvio_cloud::party::WatchPartyService;
use nuvio_cloud::trackers::{
    MdbListClient, MdbListConfig, SimklClient, SimklConfig, SimklPinCode, TraktClient,
    TraktConfig, TraktDeviceCode,
};
use nuvio_cloud::{
    AUTH_FLAGS_KV_KEY, AddonsSync, AuthFlags, AuthRepository, AvatarRepository,
    BackendRateLimitCoordinator, CollectionSync, DeviceSessionRegistration,
    HomeCatalogSettingsSync, LibrarySync, MEMBER_ACCESS_KV_KEY, MediaServerSync, MemberAccess,
    MemberAccessRepository, NetworkCondition, NetworkProbeConfig, NetworkStatusService,
    PROFILE_META_KV_KEY, PhoenixRealtimeClient, PluginsSync, ProfileBackgroundRepository,
    ProfilePreload, ProfileRepository, ProfileSettingsSync, ProviderCredentialSync,
    SERVER_CONFIGURATION_KV_KEY, ServerConfiguration, ServerConfigurationStore, StoredProfileMeta,
    SupabaseClient, SyncManager, SyncServices, WatchProgressSync, WatchedSync,
};
use nuvio_core::{
    AppDeepLink, AppError, AppFeaturePolicy, AppPaths, AppStorage, DEFAULT_PROFILE_INDEX,
    I18nCatalog, LazyBinaryManager, LegacyImportReport, RuntimeConfig,
    ensure_rustls_ring_provider, import_legacy_if_needed, is_rtl, normalize_locale_tag,
    parse_app_deep_link, read_bounded_bytes, shared_ssrf_http_client, validate_url_for_ssrf,
};
use nuvio_os::{
    AppIconMetadata, AppIconOption, IconApplyResult, KeepAwakeGuard, KeepAwakeManager,
    LogRingBuffer, OsMediaControls, PaletteCache, SentryConfig, SfxKind, SfxPlayer, WindowBounds,
    downscale_image_for_width, sniff_safe_image_mime, sync_crash_hook,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::host::{AppEvent, UiHost};
use crate::ipc::{
    AuthStateDto, BootstrapState, LocaleBundle, LocaleOption, LocaleState, MemberAccessDto,
    ProfileSummary, RememberedStartupDto, SecretStatus, ShellPrefs,
    ShellPrefsPatch, SyncStatusDto, ThemeSettings, VersionInfo, is_valid_theme_id,
    list_locale_options, splash_data_json, validate_custom_gradient, validate_external_url,
    validate_layout_mode, validate_nav_bar_style,
};
#[cfg(test)]
use crate::ipc::ProfileSwitchResult;
use crate::phase2::{member_access_to_dto, network_condition_to_str, server_status_dto};
use crate::phase3::{CatalogLaunchSlot, HomeCacheSlot};
use crate::phase4::DebridBaseUrls;
use crate::phase6::{
    BackendP2pDownloadHook, DownloadProgressEventDto, KV_DOWNLOADS_CONCURRENCY, PendingPlexAuth,
    load_usenet_config_from_storage, spawn_download_progress_relay, usenet_pack_version,
    usenet_sidecar_filename,
};
use crate::phase7::{PartyLocalPlayerState, WatchPartyStateDto};
use crate::state::RuntimeInfo;

const KV_ACTIVE_PROFILE_INDEX: &str = "active_profile_index";
const KV_APP_ICON: &str = "app_icon";
const KV_CONTROLLER_INPUT: &str = "controller_input";
const KV_CONTROLLER_SOUND: &str = "controller_sound";
const KV_DESKTOP_TRAY: &str = "desktop_tray";
const KV_LAUNCH_INTRO: &str = "launch_intro_enabled";
const KV_SELECTED_APP_LANGUAGE: &str = "selected_app_language";
const KV_WINDOW_STATE: &str = "window_state";

const NS_SHELL_PREFS: &str = "shell_prefs";
const NS_THEME: &str = "theme";

const MAX_PENDING_DEEP_LINKS: usize = 64;
const REMOTE_IMAGE_ALLOWED_HOSTS: &[&str] = &["", "localhost", "nuvio-img.localhost"];
const MAX_REMOTE_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_REMOTE_IMAGE_REDIRECTS: usize = 5;
const MAX_IMAGE_CACHE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_IMAGE_CACHE_FILES: usize = 2000;
const REMOTE_IMG_RESIZE_CONCURRENCY: usize = 2;
const REMOTE_IMG_BLUR_SIGMA: f32 = 6.0;
static REMOTE_IMG_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) const CW_ENRICH_FAILURE_TTL: Duration = Duration::from_secs(600);
pub(crate) const CW_ENRICH_FAILURE_CAP: usize = 512;
pub(crate) const DEVICE_LINK_SESSION_TTL: Duration = Duration::from_secs(15 * 60);
pub(crate) const DEVICE_LINK_SESSION_CAP: usize = 16;
pub(crate) const MDBLIST_OAUTH_SESSION_CAP: usize = 16;
pub(crate) const PLEX_PENDING_PIN_CAP: usize = 16;
pub(crate) const PLEX_PENDING_AUTH_TTL: Duration = Duration::from_secs(15 * 60);
pub(crate) const PLEX_PENDING_AUTH_CAP: usize = 128;

/// Inserts `(key, value)` into `map`, pruning expired entries before evicting
/// the oldest/soonest-to-expire entry so stale entries never evict active flows.
pub(crate) fn insert_with_ttl_cap<K, V, O>(
    map: &mut HashMap<K, V>,
    key: K,
    value: V,
    max_entries: usize,
    mut is_expired: impl FnMut(&V) -> bool,
    mut eviction_order: impl FnMut(&V) -> O,
) where
    K: Eq + std::hash::Hash + Clone,
    O: Ord,
{
    if max_entries == 0 {
        map.clear();
        return;
    }
    map.retain(|_, v| !is_expired(v));
    let target_len = if map.contains_key(&key) {
        max_entries
    } else {
        max_entries - 1
    };
    while map.len() > target_len {
        let Some(evict) = map
            .iter()
            .filter(|(k, _)| **k != key)
            .min_by_key(|(_, v)| eviction_order(v))
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        map.remove(&evict);
    }
    map.insert(key, value);
}

pub(crate) struct CancelMapGuard<K: Eq + std::hash::Hash> {
    map: Arc<Mutex<HashMap<K, (u64, CancellationToken)>>>,
    key: K,
    generation: u64,
}

impl<K: Eq + std::hash::Hash> CancelMapGuard<K> {
    pub(crate) fn new(
        map: Arc<Mutex<HashMap<K, (u64, CancellationToken)>>>,
        key: K,
        generation: u64,
    ) -> Self {
        Self {
            map,
            key,
            generation,
        }
    }
}

impl<K: Eq + std::hash::Hash> Drop for CancelMapGuard<K> {
    fn drop(&mut self) {
        if let Ok(mut map) = self.map.lock()
            && map
                .get(&self.key)
                .is_some_and(|(cur_gen, _)| *cur_gen == self.generation)
        {
            map.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod cancel_map_guard_tests {
    use super::*;

    #[test]
    fn guard_only_removes_matching_generation() {
        let map: Arc<Mutex<HashMap<u64, (u64, CancellationToken)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let tok1 = CancellationToken::new();
        let tok2 = CancellationToken::new();
        map.lock().unwrap().insert(42, (1, tok1));
        let old_guard = CancelMapGuard::new(Arc::clone(&map), 42, 1);
        // Simulate replacement under the same key with a new generation.
        map.lock().unwrap().insert(42, (2, tok2.clone()));
        drop(old_guard);
        assert!(map.lock().unwrap().contains_key(&42));
        let new_guard = CancelMapGuard::new(Arc::clone(&map), 42, 2);
        drop(new_guard);
        assert!(map.lock().unwrap().is_empty());
        assert!(!tok2.is_cancelled());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteImageFetchRequest {
    pub url: String,
    pub width: u32,
    pub blur: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteImageError {
    BadRequest(String),
    UnsupportedMedia,
    Upstream(String),
    Io(String),
}

pub fn normalize_remote_image_width(raw: Option<u32>, blur: bool) -> u32 {
    if blur {
        return 160;
    }
    match raw {
        None => 780,
        Some(w) if w <= 200 => 160,
        Some(w) if w <= 360 => 342,
        Some(w) if w <= 560 => 500,
        Some(w) if w <= 900 => 780,
        Some(w) if w <= 1400 => 1280,
        Some(_) => 1920,
    }
}

pub fn parse_remote_image_fetch_uri(raw_uri: &str) -> Result<RemoteImageFetchRequest, AppError> {
    if raw_uri.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(AppError::InvalidArgument("control character in image URI".to_owned()));
    }
    let parsed = url::Url::parse(raw_uri)
        .map_err(|e| AppError::InvalidArgument(format!("invalid image URI: {e}")))?;
    let scheme = parsed.scheme();
    if scheme != "nuvio-img" && scheme != "http" {
        return Err(AppError::InvalidArgument(format!("unsupported image protocol scheme '{scheme}'")));
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    if !REMOTE_IMAGE_ALLOWED_HOSTS.contains(&host.as_str()) {
        return Err(AppError::InvalidArgument(format!("disallowed image protocol host '{host}'")));
    }
    if scheme == "http" && host != "nuvio-img.localhost" {
        return Err(AppError::InvalidArgument("http image fetch requires nuvio-img.localhost host".to_owned()));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::InvalidArgument("image URI must not contain credentials".to_owned()));
    }
    if parsed.path() != "/fetch" {
        return Err(AppError::InvalidArgument("image fetch URI path must be /fetch".to_owned()));
    }
    let mut target_url: Option<String> = None;
    let mut width_raw: Option<String> = None;
    let mut blur_raw: Option<String> = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "url" if target_url.is_none() => target_url = Some(v.into_owned()),
            "w" if width_raw.is_none() => width_raw = Some(v.into_owned()),
            "blur" if blur_raw.is_none() => blur_raw = Some(v.into_owned()),
            _ => {}
        }
    }
    let target = target_url
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::InvalidArgument("missing url query parameter".to_owned()))?;
    validate_url_for_ssrf(&target, false)?;
    let blur = blur_raw
        .as_deref()
        .is_some_and(|s| s.trim() == "1" || s.trim().eq_ignore_ascii_case("true"));
    let width = normalize_remote_image_width(width_raw.and_then(|s| s.trim().parse::<u32>().ok()), blur);
    Ok(RemoteImageFetchRequest {
        url: target,
        width,
        blur,
    })
}

pub fn remote_image_cache_key(width: u32, blur: bool, target_url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("v3:{width}:{}:{target_url}", u8::from(blur)).as_bytes());
    hex::encode(hasher.finalize())
}

fn tmdb_downsized_candidate_url(initial: &url::Url, width: u32) -> Option<url::Url> {
    if initial.scheme() != "https"
        || initial.query().is_some()
        || initial.port().is_some()
        || initial.fragment().is_some()
    {
        return None;
    }
    if !initial
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("image.tmdb.org"))
    {
        return None;
    }
    let path = initial.path();
    let (rest, allow_w1280) = if let Some(r) = path.strip_prefix("/t/p/original/") {
        (r, true)
    } else if let Some(r) = path.strip_prefix("/t/p/w1280/") {
        (r, false)
    } else {
        return None;
    };
    if rest.is_empty() {
        return None;
    }
    let tier = if width <= 360 {
        "w342"
    } else if width <= 560 {
        "w500"
    } else if width <= 900 {
        "w780"
    } else if allow_w1280 && width <= 1400 {
        "w1280"
    } else {
        return None;
    };
    url::Url::parse(&format!("https://image.tmdb.org/t/p/{tier}/{rest}")).ok()
}

struct RemoteImgInflightGuard {
    inflight: Arc<Mutex<HashMap<String, Arc<tokio::sync::Notify>>>>,
    key: String,
    notify: Arc<tokio::sync::Notify>,
}

impl Drop for RemoteImgInflightGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.inflight.lock()
            && map.get(&self.key).is_some_and(|e| Arc::ptr_eq(e, &self.notify))
        {
            map.remove(&self.key);
        }
        self.notify.notify_waiters();
    }
}

async fn read_cached_remote_image(cache_path: &Path) -> Result<Option<(Vec<u8>, &'static str)>, RemoteImageError> {
    if let Ok(Some(bytes)) = tokio::task::spawn_blocking({
        let p = cache_path.to_path_buf();
        move || match std::fs::read(&p) {
            Ok(b) => Ok(Some(b)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    })
    .await
    .map_err(|e| RemoteImageError::Io(e.to_string()))?
    {
        if let Ok(mime) = sniff_safe_image_mime(&bytes) {
            return Ok(Some((bytes, mime)));
        }
        let _ = tokio::task::spawn_blocking({
            let p = cache_path.to_path_buf();
            move || std::fs::remove_file(p)
        })
        .await;
    }
    Ok(None)
}

async fn fetch_remote_image_response(
    client: &reqwest::Client,
    start_url: url::Url,
    allow_private_network: bool,
) -> Result<reqwest::Response, RemoteImageError> {
    let initial_scheme = start_url.scheme().to_owned();
    let mut current = start_url;
    for hop in 0..=MAX_REMOTE_IMAGE_REDIRECTS {
        let r = client
            .get(current.clone())
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| RemoteImageError::Upstream(e.to_string()))?;
        if nuvio_core::is_followable_redirect(r.status()) {
            if hop == MAX_REMOTE_IMAGE_REDIRECTS {
                return Err(RemoteImageError::Upstream("too many redirects".to_owned()));
            }
            let loc = r
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    RemoteImageError::Upstream("redirect missing Location header".to_owned())
                })?;
            let next = current
                .join(loc.trim())
                .map_err(|e| RemoteImageError::BadRequest(format!("invalid redirect URL: {e}")))?;
            if next.scheme() != initial_scheme {
                return Err(RemoteImageError::BadRequest(
                    "cross-scheme image redirect blocked".to_owned(),
                ));
            }
            current = validate_url_for_ssrf(next.as_str(), allow_private_network)
                .map_err(|e| RemoteImageError::BadRequest(e.to_string()))?;
            continue;
        }
        return Ok(r);
    }
    Err(RemoteImageError::Upstream("too many redirects".to_owned()))
}

async fn fetch_response_with_candidate_fallback(
    client: &reqwest::Client,
    candidate: Option<url::Url>,
    initial: &url::Url,
    allow_private_network: bool,
) -> Result<reqwest::Response, RemoteImageError> {
    if let Some(cand) = candidate
        .and_then(|u| validate_url_for_ssrf(u.as_str(), allow_private_network).ok())
    {
        let r = fetch_remote_image_response(client, cand, allow_private_network).await?;
        let code = r.status().as_u16();
        if code == 400 || code == 404 {
            return fetch_remote_image_response(client, initial.clone(), allow_private_network).await;
        }
        return Ok(r);
    }
    fetch_remote_image_response(client, initial.clone(), allow_private_network).await
}

pub(crate) async fn fetch_remote_image_with_client(
    client: &reqwest::Client,
    images_dir: &Path,
    resize_sem: &Arc<tokio::sync::Semaphore>,
    inflight: &Arc<Mutex<HashMap<String, Arc<tokio::sync::Notify>>>>,
    req: &RemoteImageFetchRequest,
    allow_private_network: bool,
) -> Result<(Vec<u8>, &'static str), RemoteImageError> {
    let initial = validate_url_for_ssrf(&req.url, allow_private_network)
        .map_err(|e| RemoteImageError::BadRequest(e.to_string()))?;
    let clamped_w = normalize_remote_image_width(Some(req.width), req.blur);
    let blur = req.blur;
    let key = remote_image_cache_key(clamped_w, blur, initial.as_str());
    let cache_path = images_dir.join(format!("{key}.bin"));

    let mut _inflight_guard = None;
    for attempt in 0..=2 {
        if let Some(hit) = read_cached_remote_image(&cache_path).await? {
            return Ok(hit);
        }
        let waiter = {
            let mut map = inflight
                .lock()
                .map_err(|_| RemoteImageError::Io("image inflight mutex poisoned".to_owned()))?;
            if let Some(existing) = map.get(&key).cloned() {
                if attempt < 2 {
                    Some(existing.notified_owned())
                } else {
                    None
                }
            } else {
                let notify = Arc::new(tokio::sync::Notify::new());
                map.insert(key.clone(), Arc::clone(&notify));
                _inflight_guard = Some(RemoteImgInflightGuard {
                    inflight: Arc::clone(inflight),
                    key: key.clone(),
                    notify,
                });
                None
            }
        };
        if let Some(notified) = waiter {
            notified.await;
            continue;
        }
        break;
    }

    let resp = fetch_response_with_candidate_fallback(
        client,
        tmdb_downsized_candidate_url(&initial, clamped_w),
        &initial,
        allow_private_network,
    )
    .await?;

    if !resp.status().is_success() {
        return Err(RemoteImageError::Upstream(format!(
            "remote image returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    let raw_bytes = read_bounded_bytes(resp, MAX_REMOTE_IMAGE_BYTES)
        .await
        .map_err(|e| RemoteImageError::Upstream(e.to_string()))?;
    sniff_safe_image_mime(&raw_bytes).map_err(|_| RemoteImageError::UnsupportedMedia)?;

    let permit = Arc::clone(resize_sem)
        .acquire_owned()
        .await
        .map_err(|e| RemoteImageError::Io(e.to_string()))?;
    let blur_sigma = if blur { Some(REMOTE_IMG_BLUR_SIGMA) } else { None };
    let (bytes, mime) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        downscale_image_for_width(&raw_bytes, clamped_w, blur_sigma)
    })
    .await
    .map_err(|e| RemoteImageError::Io(e.to_string()))?
    .map_err(|_| RemoteImageError::UnsupportedMedia)?;

    let dir = images_dir.to_path_buf();
    let to_write = bytes.clone();
    let seq = REMOTE_IMG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!("{key}.{}.{seq}.tmp", std::process::id());
    let _ = tokio::task::spawn_blocking(move || -> Result<(), AppError> {
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join(tmp_name);
        std::fs::write(&tmp, &to_write)?;
        if let Err(err) = std::fs::rename(&tmp, &cache_path) {
            let _ = std::fs::remove_file(&tmp);
            // Ignore benign Windows race when another reader/writer already populated the key.
            if err.kind() != std::io::ErrorKind::AlreadyExists {
                tracing::debug!(%err, "image cache rename skipped");
            }
        }
        prune_image_cache_best_effort(&dir);
        Ok(())
    })
    .await;

    Ok((bytes, mime))
}

fn prune_image_cache_best_effort(dir: &Path) {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
    let mut total_bytes = 0u64;
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        total_bytes = total_bytes.saturating_add(len);
        entries.push((path, len, modified));
    }
    if total_bytes <= MAX_IMAGE_CACHE_BYTES && entries.len() <= MAX_IMAGE_CACHE_FILES {
        return;
    }
    entries.sort_by_key(|(_, _, modified)| *modified);
    let mut remaining = entries.len();
    for (path, len, _) in entries {
        if total_bytes <= MAX_IMAGE_CACHE_BYTES && remaining <= MAX_IMAGE_CACHE_FILES {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total_bytes = total_bytes.saturating_sub(len);
            remaining = remaining.saturating_sub(1);
        }
    }
}

pub(crate) type ShuffleSessionKey = (i64, String, ShuffleSurface, bool);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProfileShellPrefs {
    nav_bar_style: String,
    layout_mode: String,
}

impl Default for ProfileShellPrefs {
    fn default() -> Self {
        let d = ShellPrefs::default();
        Self {
            nav_bar_style: d.nav_bar_style,
            layout_mode: d.layout_mode,
        }
    }
}

pub(crate) struct DeviceLinkPending {
    pub nonce: String,
    pub consecutive_failures: u32,
    pub attempts: u32,
    pub created_at: Instant,
}

pub(crate) struct MdbListOAuthPending {
    pub profile_index: i64,
    pub session: MdbListDeviceSession,
}

pub(crate) struct ProfileWarmData {
    pub theme: ThemeSettings,
    pub shell_prefs: ShellPrefs,
    pub tmdb_settings: TmdbSettings,
}

pub(crate) struct FacadeState {
    pub active_profile_index: i64,
    pub ui_ready: bool,
    pub pending_deep_links: VecDeque<AppDeepLink>,
    pub legacy_import: Option<LegacyImportReport>,
    pub last_focus_refresh: Option<Instant>,
    pub watchers_started: bool,
    pub runtime_handle: Option<tokio::runtime::Handle>,
}

/// UI-agnostic orchestration facade shared by Stack A (`apps/desktop-tauri`)
/// and future Stack C (`apps/desktop-qt6`). Zero `tauri::*` imports.
///
/// Strict lock order:
/// `profile_switch_mutex` -> `SyncManager` cancel/epoch -> `auth_refresh_mutex` -> leaf `AppStorage`/`SecretVault`.
pub struct AppFacade {
    pub(crate) storage: Arc<AppStorage>,
    pub(crate) host: Arc<dyn UiHost>,
    pub(crate) i18n: &'static I18nCatalog,
    pub(crate) sfx: Option<SfxPlayer>,
    pub(crate) palette_cache: PaletteCache,
    pub(crate) runtime_config: RuntimeConfig,
    pub(crate) server_store: Arc<ServerConfigurationStore>,
    pub(crate) supabase: Arc<SupabaseClient>,
    pub(crate) auth_repo: Arc<AuthRepository>,
    pub(crate) device_registration: Arc<DeviceSessionRegistration>,
    pub(crate) profile_repo: Arc<ProfileRepository>,
    pub(crate) avatar_repo: Arc<AvatarRepository>,
    pub(crate) member_access_repo: Arc<MemberAccessRepository>,
    pub(crate) profile_bg_repo: Arc<ProfileBackgroundRepository>,
    pub(crate) network_status: Arc<NetworkStatusService>,
    pub(crate) sync_manager: Arc<SyncManager>,
    pub(crate) profile_preload: ProfilePreload<ProfileWarmData>,
    pub(crate) asset_http: reqwest::Client,
    pub(crate) remote_img_http: reqwest::Client,
    pub(crate) remote_img_resize_sem: Arc<tokio::sync::Semaphore>,
    pub(crate) remote_img_inflight: Arc<Mutex<HashMap<String, Arc<tokio::sync::Notify>>>>,
    pub(crate) tmdb_caches: Arc<TmdbCaches>,
    pub(crate) tmdb_client: Arc<TmdbClient>,
    pub(crate) mdblist_http: Arc<MdbListHttpClient>,
    pub(crate) mdblist_auth: Arc<MdbListAuthClient>,
    pub(crate) mdblist_ratings: Arc<MdbListRatingsService>,
    pub(crate) seriesgraph_repo: Arc<ImdbEpisodeRatingsRepository>,
    pub(crate) addon_client: AddonClient,
    pub(crate) addon_refresh_jobs: Arc<AddonRefreshJobs>,
    pub(crate) addon_repo: Arc<AddonRepository>,
    pub(crate) plugin_repo: Arc<PluginRepository>,
    pub(crate) plugin_runtime: Arc<PluginRuntime>,
    pub(crate) stream_sessions: Arc<StreamSearchSessions>,
    pub(crate) stream_link_cache: Mutex<StreamLinkCache>,
    pub(crate) binge_group_cache: Mutex<BingeGroupCache>,
    pub(crate) debrid_resolve_cache: Mutex<DebridResolveCache>,
    pub(crate) debrid_preparer: Arc<DirectDebridStreamPreparer>,
    pub(crate) badge_presentation: Arc<StreamBadgePresentation>,
    pub(crate) catalog_scroll_cache: Mutex<CatalogScrollCache>,
    pub(crate) catalog_launches: Mutex<HashMap<i64, CatalogLaunchSlot>>,
    pub(crate) home_cache: Mutex<HashMap<i64, HomeCacheSlot>>,
    pub(crate) home_cache_epoch: AtomicU64,
    pub(crate) cw_enrich_failures: Mutex<HashMap<(i64, String), Instant>>,
    pub(crate) cw_cache_epoch: AtomicU64,
    pub(crate) next_launch_id: AtomicI64,
    pub(crate) next_search_req_id: AtomicU64,
    pub(crate) next_cancel_gen: AtomicU64,
    pub(crate) active_search_cancels: Arc<Mutex<HashMap<u64, (u64, CancellationToken)>>>,
    pub(crate) active_stream_cancels: Arc<Mutex<HashMap<i64, (u64, CancellationToken)>>>,
    pub(crate) pending_tracking_addons: Mutex<HashMap<(i64, String), AddonManifest>>,
    pub(crate) shuffle: Arc<EpisodeShuffle>,
    pub(crate) shuffle_sessions: Mutex<LruCache<ShuffleSessionKey, PersistedShuffleHistory>>,
    pub(crate) library_store: Arc<LibraryStore>,
    pub(crate) collection_store: Arc<CollectionStore>,
    pub(crate) calendar_store: Arc<CalendarStore>,
    pub(crate) debrid_http: reqwest::Client,
    pub(crate) debrid_base_urls: DebridBaseUrls,
    pub(crate) skip_client: Arc<SkipProviderClient>,
    pub(crate) parental_client: Arc<ParentalGuideClient>,
    pub(crate) trailer_extractor: Arc<TrailerExtractor>,
    pub(crate) trailer_engine: Mutex<TrailerEngine>,
    pub(crate) trailer_muted: AtomicBool,
    pub(crate) trailer_resolve_cancel: Mutex<Option<CancellationToken>>,
    pub(crate) current_stream_has_clear_key: AtomicBool,
    pub(crate) p2p_pack_manager: Arc<NuvioEnginePackManager>,
    pub(crate) p2p_backend: Arc<NuvioEngineBackend>,
    pub(crate) p2p_active_stream: Mutex<(u64, Option<String>)>,
    pub(crate) p2p_import_lock: Arc<Mutex<()>>,
    pub(crate) p2p_install_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) usenet_pack_manager: Arc<SidecarPackInstaller>,
    pub(crate) usenet_sidecar: Arc<UsenetSidecar>,
    pub(crate) usenet_unplayable: Arc<UnplayableReleases>,
    pub(crate) nntp_tester: Arc<NntpTester>,
    pub(crate) media_server_store: Arc<ServerStore>,
    pub(crate) jellyfin_provider: Arc<JellyfinProvider>,
    pub(crate) emby_provider: Arc<EmbyProvider>,
    pub(crate) plex_provider: Arc<PlexProvider>,
    pub(crate) plex_pending_pins: Mutex<HashMap<i64, PlexPin>>,
    pub(crate) plex_pending_auth: Mutex<HashMap<String, PendingPlexAuth>>,
    pub(crate) silo_provider: Arc<SiloProvider>,
    pub(crate) download_store: Arc<DownloadStore>,
    pub(crate) download_concurrency: AtomicUsize,
    pub(crate) download_engine: Arc<DownloadEngine>,
    pub(crate) download_progress_tx: broadcast::Sender<DownloadProgressEventDto>,
    pub(crate) download_relay_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    // Phase 7: AutoSync V2 / AudioSync & Watch Party
    pub(crate) autosync_index_cache: Arc<ContainerIndexCache>,
    pub(crate) autosync_result_cache: Arc<AutoSyncResultCache>,
    pub(crate) autosync_delay_state: Mutex<SubtitleDelayState>,
    pub(crate) autosync_active_cancel: Mutex<Option<Arc<CancellationToken>>>,
    pub(crate) party_service: Arc<WatchPartyService>,
    pub(crate) party_active: Arc<AtomicBool>,
    pub(crate) party_device_id: Mutex<String>,
    pub(crate) party_cache_state: Arc<Mutex<WatchPartyStateDto>>,
    pub(crate) party_runtime_cancel: Mutex<Option<CancellationToken>>,
    pub(crate) party_supervisor_gen: Arc<AtomicU64>,
    pub(crate) party_drift_ms: Arc<AtomicI64>,
    pub(crate) party_player_state: Arc<Mutex<PartyLocalPlayerState>>,
    // Phase 8: Trackers, WatchProgressEngine & OS Integrations
    pub(crate) trakt_client: Arc<TraktClient>,
    pub(crate) simkl_client: Arc<SimklClient>,
    pub(crate) mdblist_tracker_client: Arc<MdbListClient>,
    pub(crate) pending_trakt_auth: Mutex<Option<(i64, TraktDeviceCode)>>,
    pub(crate) pending_simkl_auth: Mutex<Option<(i64, SimklPinCode)>>,
    pub(crate) tracker_last_synced: Mutex<HashMap<(i64, String), i64>>,
    pub(crate) media_controls: Arc<OsMediaControls>,
    pub(crate) keep_awake: KeepAwakeManager,
    pub(crate) keep_awake_guard: Mutex<Option<KeepAwakeGuard>>,
    pub(crate) discord_worker: Arc<crate::phase8::DiscordRpcWorker>,
    pub(crate) active_playback_title: Mutex<Option<String>>,
    pub(crate) log_ring: LogRingBuffer,
    pub(crate) sentry_config: Mutex<SentryConfig>,
    pub(crate) profile_switch_mutex: tokio::sync::Mutex<()>,
    pub(crate) startup_hydrated: tokio::sync::Mutex<bool>,
    pub(crate) updater_install_lock: tokio::sync::Mutex<()>,
    pub(crate) updater_exit_scheduled: AtomicBool,
    pub(crate) auth_revision: std::sync::atomic::AtomicU64,
    pub(crate) unlocked_profiles: Mutex<HashSet<i64>>,
    pub(crate) device_link_sessions: Mutex<HashMap<String, DeviceLinkPending>>,
    pub(crate) mdblist_oauth_sessions: Mutex<HashMap<String, MdbListOAuthPending>>,
    pub(crate) last_sync_status: Mutex<SyncStatusDto>,
    pub(crate) state: Mutex<FacadeState>,
}

struct FacadeBuildConfig<'a> {
    enable_sfx_worker: bool,
    runtime_config: RuntimeConfig,
    network_probe_config: NetworkProbeConfig,
    tmdb_base_url: &'a str,
    mdblist_base_url: &'a str,
}

impl AppFacade {
    /// Opens production storage, runs the read-only one-shot legacy importer,
    /// and starts the `rodio` SFX worker honoring persisted `controller_sound`.
    pub fn open(paths: AppPaths, host: Arc<dyn UiHost>) -> Result<Self, AppError> {
        ensure_rustls_ring_provider();
        let storage = AppStorage::open(paths)?;
        let legacy_import = match import_legacy_if_needed(&storage) {
            Ok(report) => report,
            Err(err) => {
                tracing::warn!(%err, "legacy NuvioDesktop import failed; continuing clean startup");
                None
            }
        };
        let facade = Self::build(
            Arc::new(storage),
            host,
            legacy_import,
            FacadeBuildConfig {
                enable_sfx_worker: true,
                runtime_config: RuntimeConfig::from_env(),
                network_probe_config: NetworkProbeConfig::default(),
                tmdb_base_url: DEFAULT_TMDB_BASE_URL,
                mdblist_base_url: DEFAULT_MDBLIST_BASE_URL,
            },
        )?;
        facade.sync_sentry_crash_hook();
        Ok(facade)
    }

    /// Headless constructor used by unit tests (skips spawning an OS audio stream).
    pub fn from_storage(
        storage: AppStorage,
        host: Arc<dyn UiHost>,
        legacy_import: Option<LegacyImportReport>,
    ) -> Result<Self, AppError> {
        Self::build(
            Arc::new(storage),
            host,
            legacy_import,
            FacadeBuildConfig {
                enable_sfx_worker: false,
                runtime_config: RuntimeConfig::from_env(),
                network_probe_config: NetworkProbeConfig::default(),
                tmdb_base_url: DEFAULT_TMDB_BASE_URL,
                mdblist_base_url: DEFAULT_MDBLIST_BASE_URL,
            },
        )
    }

    /// Headless constructor allowing explicit runtime config / mock upstream endpoints for tests.
    pub fn from_storage_with_config(
        storage: AppStorage,
        host: Arc<dyn UiHost>,
        runtime_config: RuntimeConfig,
        network_probe_config: NetworkProbeConfig,
        tmdb_base_url: &str,
        mdblist_base_url: &str,
    ) -> Result<Self, AppError> {
        Self::build(
            Arc::new(storage),
            host,
            None,
            FacadeBuildConfig {
                enable_sfx_worker: false,
                runtime_config,
                network_probe_config,
                tmdb_base_url,
                mdblist_base_url,
            },
        )
    }

    fn build(
        storage: Arc<AppStorage>,
        host: Arc<dyn UiHost>,
        legacy_import: Option<LegacyImportReport>,
        cfg: FacadeBuildConfig<'_>,
    ) -> Result<Self, AppError> {
        let FacadeBuildConfig {
            enable_sfx_worker,
            runtime_config,
            network_probe_config,
            tmdb_base_url,
            mdblist_base_url,
        } = cfg;
        ensure_rustls_ring_provider();

        let active_profile_index = load_valid_active_profile_index(&storage);
        let controller_sound = read_bool_kv(&storage, KV_CONTROLLER_SOUND, "enabled", true);
        let sfx = enable_sfx_worker.then(|| SfxPlayer::new(controller_sound));

        let server_store = Arc::new(ServerConfigurationStore::new(
            Arc::clone(&storage),
            &runtime_config,
        ));
        let initial_server = load_initial_server_config(&storage, server_store.official());
        let initial_backend_url = initial_server.backend_url.clone();
        let initial_publishable_key = initial_server.publishable_key.clone();
        let shared_http_redirect =
            nuvio_core::build_http_client(true, nuvio_core::DEFAULT_REQUEST_TIMEOUT)?;
        let shared_http_no_redirect =
            nuvio_core::build_http_client(false, nuvio_core::DEFAULT_REQUEST_TIMEOUT)?;
        let remote_img_http = shared_ssrf_http_client(false)?;

        let rate_limiter = Arc::new(BackendRateLimitCoordinator::new());
        let supabase = SupabaseClient::with_http_client(
            shared_http_no_redirect.clone(),
            initial_server,
            Arc::clone(&storage),
            rate_limiter,
        );
        let auth_repo = AuthRepository::new(
            Arc::clone(&supabase),
            Arc::clone(&storage),
            Arc::clone(&server_store),
        );
        let device_registration = Arc::new(DeviceSessionRegistration::new(
            Arc::clone(&supabase),
            Arc::clone(&auth_repo),
        ));
        let profile_repo = ProfileRepository::new(
            Arc::clone(&supabase),
            Arc::clone(&auth_repo),
            Arc::clone(&storage),
        );
        let avatar_repo = AvatarRepository::new(Arc::clone(&supabase), Arc::clone(&storage));
        let member_access_repo =
            MemberAccessRepository::new(Arc::clone(&supabase), Arc::clone(&storage));
        let profile_bg_repo =
            ProfileBackgroundRepository::new(Arc::clone(&supabase), Arc::clone(&storage));
        let network_status = NetworkStatusService::with_http_client(
            shared_http_no_redirect.clone(),
            network_probe_config,
        );

        let provider_credentials = ProviderCredentialSync::new(
            Arc::clone(&supabase),
            Arc::clone(&auth_repo),
            Arc::clone(&profile_repo),
            Arc::clone(&storage),
        );
        let profile_settings = ProfileSettingsSync::with_credentials_sync(
            Arc::clone(&supabase),
            Arc::clone(&auth_repo),
            Arc::clone(&profile_repo),
            Arc::clone(&storage),
            Arc::clone(&provider_credentials),
        );
        let sync_services = SyncServices {
            profile_settings,
            provider_credentials,
            addons: AddonsSync::new(
                Arc::clone(&supabase),
                Arc::clone(&auth_repo),
                Arc::clone(&profile_repo),
                Arc::clone(&storage),
            ),
            plugins: PluginsSync::new(
                Arc::clone(&supabase),
                Arc::clone(&auth_repo),
                Arc::clone(&profile_repo),
                Arc::clone(&storage),
            ),
            library: LibrarySync::new(
                Arc::clone(&supabase),
                Arc::clone(&auth_repo),
                Arc::clone(&profile_repo),
                Arc::clone(&storage),
            ),
            watch_progress: WatchProgressSync::new(
                Arc::clone(&supabase),
                Arc::clone(&auth_repo),
                Arc::clone(&profile_repo),
                Arc::clone(&storage),
            ),
            watched: WatchedSync::new(
                Arc::clone(&supabase),
                Arc::clone(&auth_repo),
                Arc::clone(&profile_repo),
                Arc::clone(&storage),
            ),
            collections: CollectionSync::new(
                Arc::clone(&supabase),
                Arc::clone(&auth_repo),
                Arc::clone(&profile_repo),
                Arc::clone(&storage),
            ),
            home_catalog_settings: HomeCatalogSettingsSync::new(
                Arc::clone(&supabase),
                Arc::clone(&auth_repo),
                Arc::clone(&profile_repo),
                Arc::clone(&storage),
            ),
            media_servers: MediaServerSync::new(
                Arc::clone(&supabase),
                Arc::clone(&auth_repo),
                Arc::clone(&profile_repo),
                Arc::clone(&storage),
            ),
        };
        let sync_manager = SyncManager::new(
            Arc::clone(&auth_repo),
            Arc::clone(&profile_repo),
            sync_services,
        );

        let asset_http = shared_http_no_redirect.clone();
        let tmdb_caches = Arc::new(TmdbCaches::new(Some(Arc::clone(&storage))));
        let initial_tmdb = TmdbSettings::load(&storage, active_profile_index).unwrap_or_default();
        let tmdb_client = Arc::new(TmdbClient::with_http_client(
            shared_http_redirect.clone(),
            tmdb_base_url,
            runtime_config.clone(),
            initial_tmdb,
            Arc::clone(&tmdb_caches),
        ));
        let mdblist_http = Arc::new(MdbListHttpClient::with_http_client(
            shared_http_redirect.clone(),
            mdblist_base_url,
        ));
        let mdblist_auth = Arc::new(MdbListAuthClient::new(
            Arc::clone(&mdblist_http),
            runtime_config.mdblist_client_id.clone(),
            Some(storage.vault_arc()),
        ));
        let mdblist_ratings = Arc::new(MdbListRatingsService::new(
            Arc::clone(&mdblist_http),
            Some(Arc::clone(&mdblist_auth)),
        ));
        let seriesgraph_client =
            SeriesGraphClient::with_http_client(shared_http_redirect.clone(), "https://seriesgraph.com");
        let seriesgraph_repo = Arc::new(ImdbEpisodeRatingsRepository::new(seriesgraph_client));
        let addon_client = AddonClient::with_http_client(shared_http_redirect.clone());
        let tracking_consent = Arc::new(TrackingAddonConsent::new());
        let addon_repo = Arc::new(AddonRepository::new(
            Arc::clone(&storage),
            addon_client.clone(),
            tracking_consent,
        ));
        let addon_refresh_jobs = Arc::clone(addon_repo.refresh_jobs());
        let plugin_repo = Arc::new(PluginRepository::new(Arc::clone(&storage)));
        let plugin_runtime = Arc::new(PluginRuntime::new());
        let stream_sessions = Arc::new(StreamSearchSessions::new());
        let debrid_preparer = Arc::new(DirectDebridStreamPreparer::new());
        let badge_presentation = Arc::new(StreamBadgePresentation::new());
        let shuffle = Arc::new(EpisodeShuffle::new());
        let shuffle_sessions = Mutex::new(LruCache::new(
            NonZeroUsize::new(SHUFFLE_MAX_SESSIONS).expect("96 > 0"),
        ));
        let library_store = Arc::new(LibraryStore::new(Arc::clone(&storage)));
        let collection_store = Arc::new(CollectionStore::new(Arc::clone(&storage)));
        let calendar_store = Arc::new(CalendarStore::new(Arc::clone(&storage)));
        let debrid_http = shared_http_redirect.clone();

        // Phase 5+6 engines & stores (all lazy-loaded; zero network or spawned binaries at startup).
        let introdb_base = std::env::var("NUVIO_INTRODB_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let simkl_cid = (!runtime_config.simkl_client_id.trim().is_empty())
            .then(|| runtime_config.simkl_client_id.clone());
        let skip_client = Arc::new(SkipProviderClient::with_http_client(
            shared_http_redirect.clone(),
            introdb_base,
            simkl_cid,
        ));
        let parental_client = Arc::new(ParentalGuideClient::with_http_client(
            shared_http_redirect.clone(),
            nuvio_streams::skip::parental::DEFAULT_PARENTAL_GUIDE_BASE_URL,
        ));
        let trailer_extractor = Arc::new(TrailerExtractor::with_http_client(
            shared_http_redirect.clone(),
        ));
        let trailer_engine = Mutex::new(TrailerEngine::new(TRAILER_IDLE_REAP_TIMEOUT));

        let data_dir = storage.paths().data_dir.clone();
        let cache_dir = storage.paths().cache_dir.clone();
        let p2p_pack_manager = Arc::new(NuvioEnginePackManager::new(&data_dir));
        let initial_p2p = P2pSettings::load_from_storage(&storage, active_profile_index)
            .unwrap_or_default();
        let p2p_backend = Arc::new(NuvioEngineBackend::new(
            data_dir.clone(),
            cache_dir.clone(),
            initial_p2p,
        ));

        let usenet_pack_manager = Arc::new(SidecarPackInstaller::new(&data_dir));
        let usenet_bin_name = usenet_sidecar_filename();
        let usenet_version = usenet_pack_version();
        let usenet_bin_path = usenet_pack_manager
            .installed(&usenet_version, usenet_bin_name, None)
            .ok()
            .flatten()
            .map(|p| p.binary_path)
            .unwrap_or_else(|| {
                LazyBinaryManager::new(&data_dir)
                    .pack_dir(USENET_PACK_NAME, &usenet_version)
                    .map(|dir| dir.join(usenet_bin_name))
                    .unwrap_or_else(|_| {
                        data_dir
                            .join("packs")
                            .join(USENET_PACK_NAME)
                            .join(&usenet_version)
                            .join(usenet_bin_name)
                    })
            });
        let usenet_proc_cfg =
            SidecarProcessConfig::new(usenet_bin_path, cache_dir.join(NZB_CACHE_DIR_NAME));
        let usenet_storage = Arc::clone(&storage);
        let usenet_sidecar = Arc::new(UsenetSidecar::new(
            usenet_proc_cfg,
            Arc::new(move || {
                let pidx = load_valid_active_profile_index(&usenet_storage);
                load_usenet_config_from_storage(&usenet_storage, pidx)
            }),
        ));
        let usenet_unplayable = Arc::new(UnplayableReleases::sqlite(Arc::clone(&storage)));
        let nntp_tester = Arc::new(NntpTester::new());

        let device_id = format!("nuvio-desktop-{}", std::env::consts::OS);
        let media_server_store = Arc::new(ServerStore::new(Arc::clone(&storage)));
        let jellyfin_provider = Arc::new(JellyfinProvider::with_client(
            MediaBrowserFlavor::Jellyfin,
            device_id.clone(),
            shared_http_no_redirect.clone(),
        ));
        let emby_provider = Arc::new(EmbyProvider::with_client(
            MediaBrowserFlavor::Emby,
            device_id.clone(),
            shared_http_no_redirect.clone(),
        ));
        let plex_provider = Arc::new(PlexProvider::with_http_client(
            device_id.clone(),
            shared_http_no_redirect.clone(),
        ));
        let silo_provider = Arc::new(SiloProvider::with_http_client(
            device_id,
            shared_http_no_redirect.clone(),
        ));

        let downloads_root = data_dir.join("downloads");
        let download_store = Arc::new(DownloadStore::new(Arc::clone(&storage), downloads_root)?);
        let _ = download_store.normalize_all_restarted();
        let initial_concurrency = storage
            .get_kv(KV_DOWNLOADS_CONCURRENCY)
            .ok()
            .flatten()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .map(clamp_concurrency)
            .unwrap_or(DEFAULT_DOWNLOAD_CONCURRENCY);
        let p2p_hook: Arc<dyn P2pDownloadHook> =
            Arc::new(BackendP2pDownloadHook::new(Arc::clone(&p2p_backend)));
        let inner_download_engine = Arc::new(DownloadEngine::new(
            Arc::clone(&download_store),
            DownloadEngineConfig {
                concurrency: initial_concurrency,
                ..Default::default()
            },
            Some(p2p_hook),
        ));
        let (download_progress_tx, _) = broadcast::channel(256);
        let download_relay_task =
            spawn_download_progress_relay(&inner_download_engine, download_progress_tx.clone());

        // Phase 7: AutoSync V2 caches & Watch Party service (zero network I/O at startup).
        let autosync_index_cache = Arc::new(ContainerIndexCache::default());
        let autosync_result_cache = Arc::new(AutoSyncResultCache::default());
        let party_realtime = Arc::new(PhoenixRealtimeClient::new(
            &initial_backend_url,
            &initial_publishable_key,
        ));
        let party_service = Arc::new(WatchPartyService::new(
            Arc::clone(&supabase),
            party_realtime,
        ));
        let party_device_id = crate::phase7::load_or_create_party_device_id(&storage);

        // Phase 8: Trackers, WatchProgressEngine & OS integrations (lazy; zero connections at startup).
        let trakt_client = Arc::new(TraktClient::with_http_client(
            shared_http_no_redirect.clone(),
            TraktConfig::new(
                runtime_config.trakt_client_id.clone(),
                runtime_config.trakt_client_secret.clone(),
            ),
            Arc::clone(&storage),
        ));
        let simkl_client = Arc::new(SimklClient::with_http_client(
            shared_http_no_redirect.clone(),
            SimklConfig::new(runtime_config.simkl_client_id.clone()),
            Arc::clone(&storage),
        ));
        let mdblist_tracker_client = Arc::new(MdbListClient::with_http_client(
            shared_http_no_redirect,
            MdbListConfig::new(),
            Arc::clone(&storage),
        ));
        let media_controls = Arc::new(OsMediaControls::new());
        let keep_awake = KeepAwakeManager::new();
        let discord_worker = Arc::new(crate::phase8::DiscordRpcWorker::new());
        let log_ring = LogRingBuffer::default();
        log_ring.info("nuvio_app::startup", "AppFacade initialized");
        let sentry_config = SentryConfig {
            dsn: std::env::var("NUVIO_SENTRY_DSN")
                .ok()
                .map(|s| s.trim().to_owned())
                .unwrap_or_default(),
            enabled: crate::phase8::load_system_settings_sync(&storage, active_profile_index)
                .sentry_enabled,
            traces_sample_rate: 0.0,
            send_default_pii: false,
            ..Default::default()
        };

        let initial_sync_status = SyncStatusDto {
            scope: "full".to_owned(),
            profile_index: active_profile_index,
            refreshing: false,
            last_ok: true,
            last_synced_ms: None,
            error: None,
            network_condition: network_condition_to_str(NetworkCondition::Unknown).to_owned(),
        };

        Ok(Self {
            storage,
            host,
            i18n: I18nCatalog::global(),
            sfx,
            palette_cache: PaletteCache::default(),
            runtime_config,
            server_store,
            supabase,
            auth_repo,
            device_registration,
            profile_repo,
            avatar_repo,
            member_access_repo,
            profile_bg_repo,
            network_status,
            sync_manager,
            profile_preload: ProfilePreload::new(),
            asset_http,
            remote_img_http,
            remote_img_resize_sem: Arc::new(tokio::sync::Semaphore::new(REMOTE_IMG_RESIZE_CONCURRENCY)),
            remote_img_inflight: Arc::new(Mutex::new(HashMap::new())),
            tmdb_caches,
            tmdb_client,
            mdblist_http,
            mdblist_auth,
            mdblist_ratings,
            seriesgraph_repo,
            addon_client,
            addon_refresh_jobs,
            addon_repo,
            plugin_repo,
            plugin_runtime,
            stream_sessions,
            stream_link_cache: Mutex::new(StreamLinkCache::new()),
            binge_group_cache: Mutex::new(BingeGroupCache::new()),
            debrid_resolve_cache: Mutex::new(DebridResolveCache::new()),
            debrid_preparer,
            badge_presentation,
            catalog_scroll_cache: Mutex::new(CatalogScrollCache::default()),
            catalog_launches: Mutex::new(HashMap::new()),
            home_cache: Mutex::new(HashMap::new()),
            home_cache_epoch: AtomicU64::new(0),
            cw_enrich_failures: Mutex::new(HashMap::new()),
            cw_cache_epoch: AtomicU64::new(0),
            next_launch_id: AtomicI64::new(1),
            next_search_req_id: AtomicU64::new(1),
            next_cancel_gen: AtomicU64::new(1),
            active_search_cancels: Arc::new(Mutex::new(HashMap::new())),
            active_stream_cancels: Arc::new(Mutex::new(HashMap::new())),
            pending_tracking_addons: Mutex::new(HashMap::new()),
            shuffle,
            shuffle_sessions,
            library_store,
            collection_store,
            calendar_store,
            debrid_http,
            debrid_base_urls: DebridBaseUrls::default(),
            skip_client,
            parental_client,
            trailer_extractor,
            trailer_engine,
            trailer_muted: AtomicBool::new(true),
            trailer_resolve_cancel: Mutex::new(None),
            current_stream_has_clear_key: AtomicBool::new(false),
            p2p_pack_manager,
            p2p_backend,
            p2p_active_stream: Mutex::new((0, None)),
            p2p_import_lock: Arc::new(Mutex::new(())),
            p2p_install_lock: Arc::new(tokio::sync::Mutex::new(())),
            usenet_pack_manager,
            usenet_sidecar,
            usenet_unplayable,
            nntp_tester,
            media_server_store,
            jellyfin_provider,
            emby_provider,
            plex_provider,
            plex_pending_pins: Mutex::new(HashMap::new()),
            plex_pending_auth: Mutex::new(HashMap::new()),
            silo_provider,
            download_store,
            download_concurrency: AtomicUsize::new(initial_concurrency),
            download_engine: inner_download_engine,
            download_progress_tx,
            download_relay_task: Mutex::new(download_relay_task),
            autosync_index_cache,
            autosync_result_cache,
            autosync_delay_state: Mutex::new(SubtitleDelayState::new()),
            autosync_active_cancel: Mutex::new(None),
            party_service,
            party_active: Arc::new(AtomicBool::new(false)),
            party_device_id: Mutex::new(party_device_id),
            party_cache_state: Arc::new(Mutex::new(WatchPartyStateDto::inactive())),
            party_runtime_cancel: Mutex::new(None),
            party_supervisor_gen: Arc::new(AtomicU64::new(0)),
            party_drift_ms: Arc::new(AtomicI64::new(0)),
            party_player_state: Arc::new(Mutex::new(PartyLocalPlayerState::default())),
            trakt_client,
            simkl_client,
            mdblist_tracker_client,
            pending_trakt_auth: Mutex::new(None),
            pending_simkl_auth: Mutex::new(None),
            tracker_last_synced: Mutex::new(HashMap::new()),
            media_controls,
            keep_awake,
            keep_awake_guard: Mutex::new(None),
            discord_worker,
            active_playback_title: Mutex::new(None),
            log_ring,
            sentry_config: Mutex::new(sentry_config),
            profile_switch_mutex: tokio::sync::Mutex::new(()),
            startup_hydrated: tokio::sync::Mutex::new(false),
            updater_install_lock: tokio::sync::Mutex::new(()),
            updater_exit_scheduled: AtomicBool::new(false),
            auth_revision: std::sync::atomic::AtomicU64::new(0),
            unlocked_profiles: Mutex::new(HashSet::new()),
            device_link_sessions: Mutex::new(HashMap::new()),
            mdblist_oauth_sessions: Mutex::new(HashMap::new()),
            last_sync_status: Mutex::new(initial_sync_status),
            state: Mutex::new(FacadeState {
                active_profile_index,
                ui_ready: false,
                pending_deep_links: VecDeque::new(),
                legacy_import,
                last_focus_refresh: None,
                watchers_started: false,
                runtime_handle: tokio::runtime::Handle::try_current().ok(),
            }),
        })
    }

    pub fn storage(&self) -> &AppStorage {
        &self.storage
    }

    /// Synchronizes the global runtime Sentry crash hook with `self.sentry_config`.
    /// Holds `self.sentry_config` across `sync_crash_hook` so lock order stays strictly
    /// `self.sentry_config -> SENTRY_RUNTIME_STATE` with no concurrent enable/disable inversion.
    /// Returns `true` when reporting is active (`enabled` and valid DSN), `false` otherwise.
    pub fn sync_sentry_crash_hook(&self) -> bool {
        let Ok(cfg) = self.sentry_config.lock() else {
            return false;
        };
        sync_crash_hook(cfg.clone(), Some(self.log_ring.clone()))
    }

    /// Synchronizes the crash-only sanitized Sentry panic hook with `self.sentry_config`.
    /// Returns `false` with zero hook activation when disabled (the default).
    pub fn install_sentry_crash_hook_if_enabled(&self) -> bool {
        self.sync_sentry_crash_hook()
    }

    pub fn trailer_engine(&self) -> &Mutex<TrailerEngine> {
        &self.trailer_engine
    }

    pub fn addon_refresh_jobs(&self) -> &Arc<AddonRefreshJobs> {
        &self.addon_refresh_jobs
    }

    pub fn debrid_preparer(&self) -> &Arc<DirectDebridStreamPreparer> {
        &self.debrid_preparer
    }

    pub fn stream_link_cache(&self) -> &Mutex<StreamLinkCache> {
        &self.stream_link_cache
    }

    #[cfg(test)]
    pub(crate) fn set_debrid_base_urls(&mut self, urls: DebridBaseUrls) {
        self.debrid_base_urls = urls;
    }

    pub fn palette_cache(&self) -> &PaletteCache {
        &self.palette_cache
    }

    pub fn images_cache_dir(&self) -> PathBuf {
        self.storage.paths().cache_dir.join("images")
    }

    pub async fn fetch_remote_image(
        &self,
        target_url: &str,
        width: u32,
        blur: bool,
    ) -> Result<(Vec<u8>, &'static str), RemoteImageError> {
        let dir = self.images_cache_dir();
        let req = RemoteImageFetchRequest {
            url: target_url.to_owned(),
            width,
            blur,
        };
        fetch_remote_image_with_client(
            &self.remote_img_http,
            &dir,
            &self.remote_img_resize_sem,
            &self.remote_img_inflight,
            &req,
            false,
        )
        .await
    }

    pub fn member_assets_cache_dir(&self) -> PathBuf {
        self.storage.paths().cache_dir.join("member_assets")
    }

    pub(crate) fn invalidate_home_cache(&self) {
        if let Ok(mut cache) = self.home_cache.lock() {
            self.home_cache_epoch.fetch_add(1, Ordering::AcqRel);
            cache.clear();
        }
    }

    pub(crate) fn invalidate_cw_enrichment_cache(&self) {
        if let Ok(mut failures) = self.cw_enrich_failures.lock() {
            self.cw_cache_epoch.fetch_add(1, Ordering::AcqRel);
            failures.clear();
        }
    }

    pub(crate) fn record_cw_enrich_failure(
        &self,
        profile_index: i64,
        key: String,
        now: Instant,
        expected_epoch: Option<u64>,
    ) {
        if let Ok(mut map) = self.cw_enrich_failures.lock() {
            if let Some(expected) = expected_epoch
                && self.cw_cache_epoch.load(Ordering::Acquire) != expected
            {
                return;
            }
            insert_with_ttl_cap(
                &mut map,
                (profile_index, key),
                now,
                CW_ENRICH_FAILURE_CAP,
                |ts| now.saturating_duration_since(*ts) >= CW_ENRICH_FAILURE_TTL,
                |ts| *ts,
            );
        }
    }

    pub(crate) fn insert_device_link_session(
        &self,
        device_code: String,
        pending: DeviceLinkPending,
        now: Instant,
    ) -> Result<(), AppError> {
        let mut map = self
            .device_link_sessions
            .lock()
            .map_err(|_| AppError::Platform("device-link mutex poisoned".to_owned()))?;
        insert_with_ttl_cap(
            &mut map,
            device_code,
            pending,
            DEVICE_LINK_SESSION_CAP,
            |p| now.saturating_duration_since(p.created_at) >= DEVICE_LINK_SESSION_TTL,
            |p| p.created_at,
        );
        Ok(())
    }

    pub(crate) fn insert_mdblist_oauth_session(
        &self,
        code: String,
        pending: MdbListOAuthPending,
        now_ms: i64,
    ) -> Result<(), AppError> {
        let mut map = self
            .mdblist_oauth_sessions
            .lock()
            .map_err(|_| AppError::Platform("mdblist oauth mutex poisoned".to_owned()))?;
        insert_with_ttl_cap(
            &mut map,
            code,
            pending,
            MDBLIST_OAUTH_SESSION_CAP,
            |p| now_ms >= p.session.expires_at_epoch_ms,
            |p| p.session.expires_at_epoch_ms,
        );
        Ok(())
    }

    pub(crate) fn insert_plex_pending_pin(&self, pin_id: i64, pin: PlexPin, now_ms: i64) {
        if let Ok(mut map) = self.plex_pending_pins.lock() {
            insert_with_ttl_cap(
                &mut map,
                pin_id,
                pin,
                PLEX_PENDING_PIN_CAP,
                |p| now_ms >= p.expires_at_ms,
                |p| p.expires_at_ms,
            );
        }
    }

    pub(crate) fn insert_plex_pending_auth(
        &self,
        machine_id: String,
        pending: PendingPlexAuth,
        now: Instant,
    ) {
        if let Ok(mut map) = self.plex_pending_auth.lock() {
            insert_with_ttl_cap(
                &mut map,
                machine_id,
                pending,
                PLEX_PENDING_AUTH_CAP,
                |p| now.saturating_duration_since(p.created_at) >= PLEX_PENDING_AUTH_TTL,
                |p| p.created_at,
            );
        }
    }

    /// Releases non-essential browsing caches when entering playback while preserving
    /// `catalog_launches`, `stream_sessions`, and `stream_link_cache` (plus `home_cache`
    /// on non-Low RAM tiers) for instant back-stack navigation and in-player source switching.
    pub fn trim_caches_for_playback(&self) {
        let tier = nuvio_core::RamTier::from_total_bytes(nuvio_core::detect_total_ram_bytes());
        self.trim_caches_for_playback_with_tier(tier);
    }

    /// Tier-aware playback cache trim; also clears `home_cache` on `RamTier::Low`.
    pub fn trim_caches_for_playback_with_tier(&self, tier: nuvio_core::RamTier) {
        if let Ok(mut scroll) = self.catalog_scroll_cache.lock() {
            *scroll = CatalogScrollCache::default();
        }
        if let Ok(mut failures) = self.cw_enrich_failures.lock() {
            failures.clear();
        }
        self.tmdb_caches.clear_all();
        self.mdblist_ratings.clear_cache();
        self.badge_presentation.clear_cache();
        self.palette_cache.clear();
        if tier == nuvio_core::RamTier::Low {
            self.invalidate_home_cache();
        }
        self.storage.shrink_memory();
    }

    pub fn active_profile_index(&self) -> i64 {
        self.state
            .lock()
            .map(|g| g.active_profile_index)
            .unwrap_or(DEFAULT_PROFILE_INDEX)
    }

    pub fn bootstrap(&self, startup_ms: f64, runtime: RuntimeInfo) -> Result<BootstrapState, AppError> {
        let (active_profile_index, pending_deep_links, legacy_import) = {
            let mut guard = self.lock_state()?;
            guard.ui_ready = true;
            let drained: Vec<AppDeepLink> = guard.pending_deep_links.drain(..).collect();
            (
                guard.active_profile_index,
                drained,
                guard.legacy_import.clone(),
            )
        };

        let theme = self.load_theme_for_profile(active_profile_index)?;
        let requested_locale = self.load_requested_locale();
        let locale = self.get_locale_bundle(&requested_locale);
        let prefs = self.load_shell_prefs_for_profile(active_profile_index)?;
        let active_icon = self.get_active_icon();
        let profiles = self.list_profiles()?;
        let flags = load_auth_flags_sync(&self.storage);
        let auth = self.current_auth_dto_with_flags(&flags);
        let server_cfg = load_initial_server_config(&self.storage, self.server_store.official());
        let server = server_status_dto(&server_cfg, self.server_store.official());
        let network_condition = network_condition_to_str(self.network_status.condition()).to_owned();
        let meta = load_profile_meta_sync(&self.storage);
        let remember_last_profile = meta.effective_remember_last_profile();
        let startup_routing = compute_startup_routing(
            &auth,
            &profiles,
            remember_last_profile,
            meta.has_ever_selected_profile,
            active_profile_index,
        );
        let member_access = load_member_access_dto_sync(&self.storage, &auth);
        let auth_revision = self.auth_revision.load(std::sync::atomic::Ordering::SeqCst);

        Ok(BootstrapState {
            startup_ms,
            runtime,
            policy: AppFeaturePolicy::desktop(),
            version: VersionInfo::current(),
            theme,
            locale,
            nav_bar_style: prefs.nav_bar_style,
            layout_mode: prefs.layout_mode,
            close_to_tray: prefs.close_to_tray,
            controller_enabled: prefs.controller_enabled,
            controller_sound: prefs.controller_sound,
            launch_intro_enabled: prefs.launch_intro_enabled,
            active_icon: active_icon.key().to_owned(),
            icons: self.list_app_icons(),
            active_profile_index,
            profiles,
            auth,
            server,
            network_condition,
            remember_last_profile,
            has_ever_selected_profile: meta.has_ever_selected_profile,
            startup_routing,
            member_access,
            signed_out_notice: flags.signed_out_notice,
            pending_deep_links,
            legacy_import,
            using_fallback_vault: self.storage.vault().using_fallback_vault(),
            auth_revision,
        })
    }

    pub fn handle_deep_link_raw(&self, raw: &str) -> Option<AppDeepLink> {
        let link = parse_app_deep_link(raw)?;
        self.push_deep_link(link.clone());
        Some(link)
    }

    pub fn push_deep_link(&self, link: AppDeepLink) {
        let emit_now = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            if guard.ui_ready {
                true
            } else {
                if guard.pending_deep_links.len() >= MAX_PENDING_DEEP_LINKS {
                    guard.pending_deep_links.pop_front();
                }
                guard.pending_deep_links.push_back(link.clone());
                false
            }
        };
        if emit_now {
            self.host.emit_event(AppEvent::DeepLink { link });
        }
    }

    pub fn get_locale_bundle(&self, code: &str) -> LocaleState {
        let requested = normalize_requested_locale(code);
        let resolved = if requested == "device" {
            normalize_locale_tag("DEVICE")
        } else {
            normalize_locale_tag(&requested)
        };
        let rtl = is_rtl(&resolved);
        let raw = self.i18n.locale_bundle_json(&resolved);
        let bundle: LocaleBundle = serde_json::from_str(&raw).expect("valid locale bundle json");
        LocaleState {
            requested,
            resolved,
            is_rtl: rtl,
            bundle,
        }
    }

    pub fn set_locale(&self, code: &str) -> Result<LocaleState, AppError> {
        let state = self.get_locale_bundle(code);
        let json = serde_json::to_string(&state.requested)?;
        self.storage.set_kv(KV_SELECTED_APP_LANGUAGE, &json)?;
        self.host
            .locale_changed(state.resolved.clone(), state.is_rtl);
        self.host.emit_event(AppEvent::LocaleChanged {
            tag: state.resolved.clone(),
            is_rtl: state.is_rtl,
        });
        Ok(state)
    }

    pub fn list_locales(&self) -> Vec<LocaleOption> {
        list_locale_options()
    }

    pub fn get_theme(&self) -> Result<ThemeSettings, AppError> {
        self.load_theme_for_profile(self.active_profile_index())
    }

    pub fn set_theme(&self, theme: &str) -> Result<ThemeSettings, AppError> {
        let trimmed = theme.trim();
        if !is_valid_theme_id(trimmed) {
            return Err(AppError::InvalidArgument(format!(
                "unsupported theme: '{trimmed}'"
            )));
        }
        let profile_index = self.active_profile_index();
        let mut settings = self.load_theme_for_profile(profile_index)?;
        settings.theme_id = trimmed.to_owned();
        self.save_theme_for_profile(profile_index, &settings)?;
        self.schedule_profile_settings_push(profile_index);
        self.host.emit_event(AppEvent::ThemeChanged {
            theme: settings.theme_id.clone(),
            amoled: settings.amoled,
        });
        Ok(settings)
    }

    pub fn set_amoled(&self, enabled: bool) -> Result<ThemeSettings, AppError> {
        let profile_index = self.active_profile_index();
        let mut settings = self.load_theme_for_profile(profile_index)?;
        settings.amoled = enabled;
        self.save_theme_for_profile(profile_index, &settings)?;
        self.schedule_profile_settings_push(profile_index);
        self.host.emit_event(AppEvent::ThemeChanged {
            theme: settings.theme_id.clone(),
            amoled: settings.amoled,
        });
        Ok(settings)
    }

    pub fn set_custom_theme_gradient(
        &self,
        colors: [String; 3],
    ) -> Result<ThemeSettings, AppError> {
        let validated = validate_custom_gradient(colors)?;
        let profile_index = self.active_profile_index();
        let mut settings = self.load_theme_for_profile(profile_index)?;
        settings.theme_id = "custom".to_owned();
        settings.custom_gradient = validated;
        self.save_theme_for_profile(profile_index, &settings)?;
        self.schedule_profile_settings_push(profile_index);
        self.host.emit_event(AppEvent::ThemeChanged {
            theme: settings.theme_id.clone(),
            amoled: settings.amoled,
        });
        Ok(settings)
    }

    pub fn get_shell_prefs(&self) -> Result<ShellPrefs, AppError> {
        self.load_shell_prefs_for_profile(self.active_profile_index())
    }

    pub fn set_shell_prefs(&self, patch: ShellPrefsPatch) -> Result<ShellPrefs, AppError> {
        let profile_index = self.active_profile_index();
        let mut prefs = self.load_shell_prefs_for_profile(profile_index)?;

        let mut profile_dirty = false;
        if let Some(style) = patch.nav_bar_style {
            validate_nav_bar_style(&style)?;
            prefs.nav_bar_style = style;
            profile_dirty = true;
        }
        if let Some(mode) = patch.layout_mode {
            validate_layout_mode(&mode)?;
            prefs.layout_mode = mode;
            profile_dirty = true;
        }
        if profile_dirty {
            let payload = serde_json::to_string(&ProfileShellPrefs {
                nav_bar_style: prefs.nav_bar_style.clone(),
                layout_mode: prefs.layout_mode.clone(),
            })?;
            self.storage
                .set_profile_setting(profile_index, NS_SHELL_PREFS, &payload)?;
        }

        if let Some(close_to_tray) = patch.close_to_tray {
            prefs.close_to_tray = close_to_tray;
            self.storage
                .set_kv(KV_DESKTOP_TRAY, &serde_json::to_string(&close_to_tray)?)?;
        }
        if let Some(controller_enabled) = patch.controller_enabled {
            prefs.controller_enabled = controller_enabled;
            self.storage.set_kv(
                KV_CONTROLLER_INPUT,
                &serde_json::to_string(&controller_enabled)?,
            )?;
        }
        if let Some(controller_sound) = patch.controller_sound {
            prefs.controller_sound = controller_sound;
            self.storage.set_kv(
                KV_CONTROLLER_SOUND,
                &serde_json::to_string(&controller_sound)?,
            )?;
            if let Some(ref sfx) = self.sfx {
                sfx.set_enabled(controller_sound);
            }
        }
        if let Some(launch_intro_enabled) = patch.launch_intro_enabled {
            prefs.launch_intro_enabled = launch_intro_enabled;
            self.storage.set_kv(
                KV_LAUNCH_INTRO,
                &serde_json::to_string(&launch_intro_enabled)?,
            )?;
        }
        Ok(prefs)
    }

    pub fn get_active_icon(&self) -> AppIconOption {
        let Ok(Some(raw)) = self.storage.get_kv(KV_APP_ICON) else {
            return AppIconOption::default();
        };
        if let Ok(Value::String(key)) = serde_json::from_str::<Value>(&raw) {
            return AppIconOption::from_key(&key).unwrap_or_default();
        }
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) {
            for field in ["icon", "key", "app_icon"] {
                if let Some(Value::String(key)) = map.get(field) {
                    if let Some(opt) = AppIconOption::from_key(key) {
                        return opt;
                    }
                }
            }
        }
        AppIconOption::from_key(raw.trim()).unwrap_or_default()
    }

    /// Validates, applies OS integration, and persists the selected icon colorway.
    /// `gold` never modifies or disables `close_to_tray` (`P1-02`).
    pub fn set_app_icon(&self, key: &str) -> Result<IconApplyResult, AppError> {
        let option = AppIconOption::from_key(key.trim())
            .ok_or_else(|| AppError::InvalidArgument(format!("unsupported app icon: '{key}'")))?;
        let os_result = apply_os_icon(option)?;
        self.storage
            .set_kv(KV_APP_ICON, &serde_json::to_string(option.key())?)?;
        Ok(os_result)
    }

    pub fn list_app_icons(&self) -> Vec<AppIconMetadata> {
        AppIconOption::all_metadata().to_vec()
    }

    pub fn list_profiles(&self) -> Result<Vec<ProfileSummary>, AppError> {
        list_profiles_sync(&self.storage)
    }

    #[cfg(test)]
    pub fn switch_profile(&self, index: i64) -> Result<ProfileSwitchResult, AppError> {
        let exists = profile_exists_sync(&self.storage, index)?;
        if !exists {
            return Err(AppError::InvalidArgument(format!(
                "profile index {index} does not exist"
            )));
        }

        // Cancel prior sync tasks before changing active profile state.
        self.sync_manager.gate().cancel();
        self.sync_manager.stop_periodic_nuvio_sync_pull();
        let _ = self.profile_preload.take(index as i32);

        self.storage
            .set_kv(KV_ACTIVE_PROFILE_INDEX, &index.to_string())?;
        self.lock_state()?.active_profile_index = index;

        // Reset profile-scoped in-memory metadata caches to prevent cross-profile bleed.
        self.mdblist_ratings.clear_cache();
        self.clear_phase34_caches();
        self.clear_phase56_caches_on_profile_switch();
        let tmdb_settings = TmdbSettings::load(&self.storage, index).unwrap_or_default();
        self.tmdb_client.update_settings(tmdb_settings);

        let theme = self.load_theme_for_profile(index)?;
        let prefs = self.load_shell_prefs_for_profile(index)?;

        self.host.emit_event(AppEvent::ProfileSwitched {
            active_profile_index: index,
        });
        self.host.emit_event(AppEvent::ThemeChanged {
            theme: theme.theme_id.clone(),
            amoled: theme.amoled,
        });

        Ok(ProfileSwitchResult {
            active_profile_index: index,
            theme,
            nav_bar_style: prefs.nav_bar_style,
            layout_mode: prefs.layout_mode,
        })
    }

    pub fn play_sfx(&self, kind: &str) -> Result<(), AppError> {
        let sfx_kind = match kind.trim() {
            "navigate" => SfxKind::Navigate,
            "select" => SfxKind::Select,
            "back" => SfxKind::Back,
            other => {
                return Err(AppError::InvalidArgument(format!(
                    "unsupported sfx kind: '{other}'"
                )));
            }
        };
        if let Some(ref player) = self.sfx {
            player.play(sfx_kind);
        }
        Ok(())
    }

    pub fn set_secret(&self, key: &str, value: &str) -> Result<SecretStatus, AppError> {
        let trimmed_key = key.trim();
        self.storage.vault().set_secret(trimmed_key, value)?;
        self.has_secret(trimmed_key)
    }

    pub fn has_secret(&self, key: &str) -> Result<SecretStatus, AppError> {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(AppError::InvalidArgument(
                "secret key must not be empty".to_owned(),
            ));
        }
        let has_secret = self.storage.vault().has_secret(trimmed_key)?;
        let hint = if has_secret {
            self.storage.vault().secret_hint(trimmed_key)?
        } else {
            None
        };
        Ok(SecretStatus {
            key: trimmed_key.to_owned(),
            has_secret,
            hint,
        })
    }

    pub fn clear_secret(&self, key: &str) -> Result<SecretStatus, AppError> {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(AppError::InvalidArgument(
                "secret key must not be empty".to_owned(),
            ));
        }
        self.storage.vault().delete_secret(trimmed_key)?;
        Ok(SecretStatus {
            key: trimmed_key.to_owned(),
            has_secret: false,
            hint: None,
        })
    }

    #[cfg(test)]
    pub fn wipe_local_data(&self) -> Result<(), AppError> {
        self.sync_manager.gate().cancel();
        self.sync_manager.stop_periodic_nuvio_sync_pull();
        self.storage.wipe()?;
        self.clear_in_memory_caches_after_wipe();
        self.emit_post_wipe_events();
        Ok(())
    }

    pub(crate) fn clear_phase34_caches(&self) {
        self.stream_sessions.clear();
        if let Ok(mut lc) = self.stream_link_cache.lock() {
            *lc = StreamLinkCache::new();
        }
        if let Ok(mut b) = self.binge_group_cache.lock() {
            *b = BingeGroupCache::new();
        }
        if let Ok(mut d) = self.debrid_resolve_cache.lock() {
            *d = DebridResolveCache::new();
        }
        if let Ok(mut s) = self.catalog_scroll_cache.lock() {
            *s = CatalogScrollCache::default();
        }
        if let Ok(mut l) = self.catalog_launches.lock() {
            l.clear();
        }
        self.invalidate_home_cache();
        self.addon_repo.clear_hydration_backoff();
        self.invalidate_cw_enrichment_cache();
        if let Ok(mut map) = self.active_search_cancels.lock() {
            for (_, (_, tok)) in map.drain() {
                tok.cancel();
            }
        }
        if let Ok(mut map) = self.active_stream_cancels.lock() {
            for (_, (_, tok)) in map.drain() {
                tok.cancel();
            }
        }
        if let Ok(mut p) = self.pending_tracking_addons.lock() {
            p.clear();
        }
        self.shuffle.clear();
        if let Ok(mut s) = self.shuffle_sessions.lock() {
            s.clear();
        }
        self.seriesgraph_repo.clear_cache();
    }

    pub(crate) fn clear_in_memory_caches_after_wipe(&self) {
        self.palette_cache.clear();
        self.tmdb_caches.clear_all();
        self.tmdb_client.update_settings(TmdbSettings::default());
        self.mdblist_ratings.clear_cache();
        self.clear_phase34_caches();
        self.clear_phase56_caches_on_profile_switch();
        self.clear_phase78_caches_on_wipe();
        let _ = self.cancel_and_take_p2p_stream();
        self.parental_client.clear_cache();
        let _ = self.usenet_unplayable.reload();
        for slot in 1..=6 {
            let _ = self.profile_preload.take(slot);
        }
        self.addon_repo.consent().clear_in_memory();
        if let Ok(mut u) = self.unlocked_profiles.lock() {
            u.clear();
        }
        self.auth_revision.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut m) = self.device_link_sessions.lock() {
            m.clear();
        }
        if let Ok(mut m) = self.mdblist_oauth_sessions.lock() {
            m.clear();
        }
        if let Some(ref sfx) = self.sfx {
            sfx.set_enabled(true);
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.active_profile_index = DEFAULT_PROFILE_INDEX;
            guard.pending_deep_links.clear();
            guard.legacy_import = None;
            guard.last_focus_refresh = None;
        }
        if let Ok(mut status) = self.last_sync_status.lock() {
            *status = SyncStatusDto {
                scope: "full".to_owned(),
                profile_index: DEFAULT_PROFILE_INDEX,
                refreshing: false,
                last_ok: true,
                last_synced_ms: None,
                error: None,
                network_condition: network_condition_to_str(self.network_status.condition())
                    .to_owned(),
            };
        }
    }

    pub(crate) fn emit_post_wipe_events(&self) {
        self.auth_revision.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.host.emit_event(AppEvent::AuthChanged {
            state: AuthStateDto::Unauthenticated {
                signed_out_notice: false,
                error: None,
            },
        });
        if let Ok(profiles) = self.list_profiles() {
            self.host.emit_event(AppEvent::ProfilesChanged {
                profiles,
                active_profile_index: DEFAULT_PROFILE_INDEX,
            });
        }
        self.host.emit_event(AppEvent::ProfileSwitched {
            active_profile_index: DEFAULT_PROFILE_INDEX,
        });
        let default_theme = ThemeSettings::default();
        self.host.emit_event(AppEvent::ThemeChanged {
            theme: default_theme.theme_id,
            amoled: default_theme.amoled,
        });
        let default_locale = self.get_locale_bundle("device");
        self.host
            .locale_changed(default_locale.resolved.clone(), default_locale.is_rtl);
        self.host.emit_event(AppEvent::LocaleChanged {
            tag: default_locale.resolved,
            is_rtl: default_locale.is_rtl,
        });
    }

    pub fn get_splash_data(&self) -> Result<Value, AppError> {
        splash_data_json()
    }

    pub fn open_external_url(&self, url: &str) -> Result<(), AppError> {
        let validated = validate_external_url(url)?;
        self.host.open_external_url(validated)
    }

    pub fn copy_clipboard(&self, text: &str) -> Result<(), AppError> {
        self.host.clipboard_write(text.to_owned())
    }

    pub fn load_window_bounds(&self) -> Option<WindowBounds> {
        let raw = self.storage.get_kv(KV_WINDOW_STATE).ok().flatten()?;
        serde_json::from_str::<WindowBounds>(&raw).ok()
    }

    pub fn save_window_bounds(&self, bounds: WindowBounds) -> Result<(), AppError> {
        let json = serde_json::to_string(&bounds)?;
        self.storage.set_kv(KV_WINDOW_STATE, &json)
    }

    pub(crate) fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, FacadeState>, AppError> {
        self.state
            .lock()
            .map_err(|_| AppError::Platform("facade state mutex poisoned".to_owned()))
    }

    fn load_requested_locale(&self) -> String {
        let Ok(Some(raw)) = self.storage.get_kv(KV_SELECTED_APP_LANGUAGE) else {
            return "device".to_owned();
        };
        if let Ok(Value::String(s)) = serde_json::from_str::<Value>(&raw) {
            return normalize_requested_locale(&s);
        }
        normalize_requested_locale(&raw)
    }

    pub(crate) fn schedule_profile_settings_push(&self, profile_index: i64) {
        if !self.auth_repo.state().is_registered_authenticated() {
            return;
        }
        let handle = tokio::runtime::Handle::try_current().ok().or_else(|| {
            self.state.lock().ok().and_then(|g| g.runtime_handle.clone())
        });
        if let Some(handle) = handle {
            let sync = Arc::clone(&self.sync_manager.services().profile_settings);
            handle.spawn(async move {
                let _ = sync.schedule_push(profile_index as i32).await;
            });
        }
    }

    pub(crate) fn load_theme_for_profile(&self, profile_index: i64) -> Result<ThemeSettings, AppError> {
        load_theme_for_profile_sync(&self.storage, profile_index)
    }

    fn save_theme_for_profile(
        &self,
        profile_index: i64,
        theme: &ThemeSettings,
    ) -> Result<(), AppError> {
        let json = serde_json::to_string(theme)?;
        self.storage
            .set_profile_setting(profile_index, NS_THEME, &json)
    }

    pub(crate) fn load_shell_prefs_for_profile(&self, profile_index: i64) -> Result<ShellPrefs, AppError> {
        load_shell_prefs_for_profile_sync(&self.storage, profile_index)
    }
}

pub(crate) fn load_theme_for_profile_sync(
    storage: &AppStorage,
    profile_index: i64,
) -> Result<ThemeSettings, AppError> {
    let Some(raw) = storage.get_profile_setting(profile_index, NS_THEME)? else {
        return Ok(ThemeSettings::default());
    };
    let mut parsed = serde_json::from_str::<ThemeSettings>(&raw).unwrap_or_default();
    if !is_valid_theme_id(&parsed.theme_id) {
        parsed.theme_id = ThemeSettings::default().theme_id;
    }
    if validate_custom_gradient(parsed.custom_gradient.clone()).is_err() {
        parsed.custom_gradient = ThemeSettings::default().custom_gradient;
    }
    Ok(parsed)
}

pub(crate) fn load_shell_prefs_for_profile_sync(
    storage: &AppStorage,
    profile_index: i64,
) -> Result<ShellPrefs, AppError> {
    let profile_prefs = storage
        .get_profile_setting(profile_index, NS_SHELL_PREFS)?
        .and_then(|raw| serde_json::from_str::<ProfileShellPrefs>(&raw).ok())
        .unwrap_or_default();
    let nav_bar_style = if validate_nav_bar_style(&profile_prefs.nav_bar_style).is_ok() {
        profile_prefs.nav_bar_style
    } else {
        ShellPrefs::default().nav_bar_style
    };
    let layout_mode = if validate_layout_mode(&profile_prefs.layout_mode).is_ok() {
        profile_prefs.layout_mode
    } else {
        ShellPrefs::default().layout_mode
    };
    Ok(ShellPrefs {
        nav_bar_style,
        layout_mode,
        close_to_tray: read_bool_kv(storage, KV_DESKTOP_TRAY, "close_to_tray", false),
        controller_enabled: read_bool_kv(storage, KV_CONTROLLER_INPUT, "enabled", true),
        controller_sound: read_bool_kv(storage, KV_CONTROLLER_SOUND, "enabled", true),
        launch_intro_enabled: read_bool_kv(storage, KV_LAUNCH_INTRO, "enabled", true),
    })
}

pub(crate) fn list_profiles_sync(storage: &AppStorage) -> Result<Vec<ProfileSummary>, AppError> {
    storage.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT profile_index, id, name, avatar_color_hex, avatar_id, avatar_url,
                    profile_background_id, profile_background_url, uses_primary_addons,
                    uses_primary_plugins, pin_enabled, pin_locked_until, updated_at
             FROM profiles
             ORDER BY profile_index ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let uses_primary_addons: i64 = row.get(8)?;
            let uses_primary_plugins: i64 = row.get(9)?;
            let pin_int: i64 = row.get(10)?;
            let updated_at: Option<String> = row.get(12)?;
            Ok(ProfileSummary {
                profile_index: row.get(0)?,
                id: row.get(1)?,
                name: row.get(2)?,
                avatar_color_hex: row.get(3)?,
                avatar_id: row.get(4)?,
                avatar_url: row.get(5)?,
                profile_background_id: row.get(6)?,
                profile_background_url: row.get(7)?,
                uses_primary_addons: uses_primary_addons != 0,
                uses_primary_plugins: uses_primary_plugins != 0,
                pin_enabled: pin_int != 0,
                pin_locked_until: row.get(11)?,
                updated_at: updated_at.filter(|s| !s.trim().is_empty()),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    })
}

pub(crate) fn profile_exists_sync(storage: &AppStorage, index: i64) -> Result<bool, AppError> {
    storage.with_conn(|conn| {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM profiles WHERE profile_index = ?1",
            [index],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    })
}

pub(crate) fn load_auth_flags_sync(storage: &AppStorage) -> AuthFlags {
    storage
        .get_kv(AUTH_FLAGS_KV_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<AuthFlags>(&raw).ok())
        .unwrap_or_default()
}

pub(crate) fn load_profile_meta_sync(storage: &AppStorage) -> StoredProfileMeta {
    storage
        .get_kv(PROFILE_META_KV_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<StoredProfileMeta>(&raw).ok())
        .unwrap_or_default()
}

pub(crate) fn load_initial_server_config(
    storage: &AppStorage,
    official: &ServerConfiguration,
) -> ServerConfiguration {
    if !AppFeaturePolicy::desktop().custom_server_connections_enabled {
        return official.clone();
    }
    storage
        .get_kv(SERVER_CONFIGURATION_KV_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<ServerConfiguration>(&raw).ok())
        .filter(|c| {
            c.is_custom && !c.backend_url.trim().is_empty() && !c.publishable_key.trim().is_empty()
        })
        .unwrap_or_else(|| official.clone())
}

#[derive(Deserialize)]
struct StoredMemberAccessRow {
    user_id: String,
    access: MemberAccess,
}

fn load_member_access_dto_sync(storage: &AppStorage, auth: &AuthStateDto) -> MemberAccessDto {
    let AuthStateDto::Authenticated {
        user_id,
        is_anonymous: false,
        ..
    } = auth
    else {
        return MemberAccessDto::default();
    };
    storage
        .get_kv(MEMBER_ACCESS_KV_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<StoredMemberAccessRow>(&raw).ok())
        .filter(|row| row.user_id == *user_id)
        .map(|row| member_access_to_dto(&row.access))
        .unwrap_or_default()
}

fn compute_startup_routing(
    auth: &AuthStateDto,
    profiles: &[ProfileSummary],
    remember_last_profile: bool,
    has_ever_selected_profile: bool,
    active_profile_index: i64,
) -> RememberedStartupDto {
    if !matches!(auth, AuthStateDto::Authenticated { .. }) {
        return RememberedStartupDto::RequireAuth;
    }
    if remember_last_profile && has_ever_selected_profile {
        return match profiles.iter().find(|p| p.profile_index == active_profile_index) {
            Some(profile) if profile.pin_enabled => RememberedStartupDto::Unlock {
                profile_index: profile.profile_index,
            },
            Some(profile) => RememberedStartupDto::Enter {
                profile_index: profile.profile_index,
            },
            None => RememberedStartupDto::ChooseProfile,
        };
    }
    // Matches AppGate.kt:412-421: single profile enters/unlocks directly after RememberedStartup.None.
    if profiles.len() == 1 {
        let only = &profiles[0];
        if only.pin_enabled {
            return RememberedStartupDto::Unlock {
                profile_index: only.profile_index,
            };
        }
        return RememberedStartupDto::Enter {
            profile_index: only.profile_index,
        };
    }
    RememberedStartupDto::ChooseProfile
}

pub(crate) const KV_ACTIVE_PROFILE_INDEX_KEY: &str = KV_ACTIVE_PROFILE_INDEX;

fn normalize_requested_locale(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("device") {
        "device".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn load_valid_active_profile_index(storage: &AppStorage) -> i64 {
    let candidate = storage
        .get_kv(KV_ACTIVE_PROFILE_INDEX)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<i64>(&raw).ok())
        .unwrap_or(DEFAULT_PROFILE_INDEX);
    let exists = storage
        .with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM profiles WHERE profile_index = ?1",
                [candidate],
                |r| r.get(0),
            )?;
            Ok(count > 0)
        })
        .unwrap_or(false);
    if exists {
        candidate
    } else {
        DEFAULT_PROFILE_INDEX
    }
}

fn read_bool_kv(storage: &AppStorage, key: &str, obj_field: &str, default: bool) -> bool {
    let Ok(Some(raw)) = storage.get_kv(key) else {
        return default;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return default;
    };
    match val {
        Value::Bool(b) => b,
        Value::Object(map) => map
            .get(obj_field)
            .or_else(|| map.get("enabled"))
            .or_else(|| map.get("closeToTray"))
            .and_then(Value::as_bool)
            .unwrap_or(default),
        _ => default,
    }
}

fn apply_os_icon(option: AppIconOption) -> Result<IconApplyResult, AppError> {
    #[cfg(target_os = "windows")]
    {
        let shortcuts = nuvio_os::app_icon::windows_icon::default_user_shortcut_paths();
        return nuvio_os::app_icon::windows_icon::apply_windows_icon(
            option,
            crate::ipc::bundled_icon_ico(option),
            &shortcuts,
        );
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(app_bundle) = exe
                .ancestors()
                .find(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
            {
                return nuvio_os::app_icon::apply_macos_icon(
                    option,
                    crate::ipc::bundled_icon_icns(option),
                    app_bundle,
                );
            }
        }
        return Ok(IconApplyResult {
            icon: option,
            installed_path: None,
            updated_entries: 0,
            requires_relaunch: false,
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let xdg_data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
        if let Some(dir) = xdg_data_home {
            return nuvio_os::app_icon::apply_linux_icon(
                option,
                crate::ipc::bundled_icon_png(option),
                &dir,
            );
        }
        Ok(IconApplyResult {
            icon: option,
            installed_path: None,
            updated_entries: 0,
            requires_relaunch: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use nuvio_core::MasterKeyProvider;

    use super::*;
    use crate::host::{BoxFuture, FileDialogSpec, PlayerTelemetry, TrailerFrame, WindowAction};
    use crate::ipc::{ALL_THEMES, theme_bg_rgb};

    struct MemoryKeyProvider(Mutex<Option<[u8; 32]>>);

    impl MemoryKeyProvider {
        fn new() -> Self {
            Self(Mutex::new(None))
        }
    }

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

    #[derive(Default)]
    struct MockUiHost {
        events: Mutex<Vec<AppEvent>>,
        locales: Mutex<Vec<(String, bool)>>,
        opened_urls: Mutex<Vec<String>>,
        clipboard: Mutex<Vec<String>>,
    }

    impl UiHost for MockUiHost {
        fn emit_event(&self, event: AppEvent) {
            self.events.lock().unwrap().push(event);
        }
        fn push_telemetry(&self, _frame: PlayerTelemetry) {}
        fn push_trailer_frame(&self, _frame: TrailerFrame) {}
        fn request_window_action(&self, _action: WindowAction) {}
        fn open_file_dialog(&self, _spec: FileDialogSpec) -> BoxFuture<'static, Option<PathBuf>> {
            Box::pin(async { None })
        }
        fn open_external_url(&self, url: String) -> Result<(), AppError> {
            self.opened_urls.lock().unwrap().push(url);
            Ok(())
        }
        fn clipboard_write(&self, text: String) -> Result<(), AppError> {
            self.clipboard.lock().unwrap().push(text);
            Ok(())
        }
        fn locale_changed(&self, tag: String, is_rtl: bool) {
            self.locales.lock().unwrap().push((tag, is_rtl));
        }
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nuvio_app_facade_{label}_{}_{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn setup(label: &str) -> (TestDir, Arc<MockUiHost>, AppFacade) {
        let dir = TestDir::new(label);
        let paths = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let storage =
            AppStorage::open_with_key_provider(paths, Arc::new(MemoryKeyProvider::new())).unwrap();
        let host = Arc::new(MockUiHost::default());
        let facade = AppFacade::from_storage(storage, host.clone(), None).unwrap();
        (dir, host, facade)
    }

    fn test_runtime() -> RuntimeInfo {
        RuntimeInfo::collect("same-hwnd".to_owned(), Some(12.5), None)
    }

    #[test]
    fn bootstrap_and_deep_link_queue_drain_on_app_ready() {
        let (_dir, host, facade) = setup("bootstrap");
        assert!(facade
            .handle_deep_link_raw("nuvio://downloads")
            .is_some());
        assert!(facade
            .handle_deep_link_raw("stremio://v3-cinemeta.strem.io/manifest.json")
            .is_some());
        assert!(host.events.lock().unwrap().is_empty());

        let boot = facade.bootstrap(42.0, test_runtime()).unwrap();
        assert_eq!(boot.startup_ms, 42.0);
        assert_eq!(boot.theme, ThemeSettings::default());
        assert_eq!(boot.nav_bar_style, "adaptive");
        assert_eq!(boot.layout_mode, "sidebar");
        assert!(!boot.close_to_tray);
        assert!(boot.controller_enabled);
        assert!(boot.controller_sound);
        assert_eq!(boot.active_icon, "arctic_blue");
        assert_eq!(boot.icons.len(), 7);
        assert_eq!(boot.active_profile_index, 1);
        assert_eq!(boot.profiles.len(), 1);
        assert_eq!(boot.pending_deep_links.len(), 2);
        assert_eq!(boot.pending_deep_links[0], AppDeepLink::Downloads);
        assert_eq!(boot.version.version_code, 45);
        assert_eq!(facade.list_locales().len(), 32); // "device" + 31 canonical

        // Subsequent bootstrap drains nothing.
        let boot2 = facade.bootstrap(50.0, test_runtime()).unwrap();
        assert!(boot2.pending_deep_links.is_empty());

        // Post-ready deep link emits immediately.
        facade.handle_deep_link_raw("nuvio://party/ABCD").unwrap();
        let events = host.events.lock().unwrap();
        assert!(events.iter().any(|e| matches!(
            e,
            AppEvent::DeepLink { link: AppDeepLink::Party { code } } if code == "ABCD"
        )));
    }

    #[test]
    fn all_13_themes_amoled_and_custom_gradient_persist() {
        let (_dir, host, facade) = setup("themes");
        for theme in ALL_THEMES {
            let saved = facade.set_theme(theme).unwrap();
            assert_eq!(saved.theme_id, theme);
            assert_eq!(facade.get_theme().unwrap().theme_id, theme);
        }
        assert!(facade.set_theme("neon_invalid").is_err());

        let amoled = facade.set_amoled(true).unwrap();
        assert!(amoled.amoled);
        assert_eq!(theme_bg_rgb("gold", true, &amoled.custom_gradient), 0x000000);
        assert_eq!(theme_bg_rgb("gold", false, &amoled.custom_gradient), 0x0F0E0B);

        assert!(facade
            .set_custom_theme_gradient(["nothex".into(), "#000000".into(), "#ffffff".into()])
            .is_err());
        let custom = facade
            .set_custom_theme_gradient(["#112233".into(), "#445566".into(), "#aabbcc".into()])
            .unwrap();
        assert_eq!(custom.theme_id, "custom");
        assert_eq!(facade.get_theme().unwrap().theme_id, "custom");
        assert_eq!(
            custom.custom_gradient,
            ["#112233".to_owned(), "#445566".to_owned(), "#AABBCC".to_owned()]
        );
        assert!(!host.events.lock().unwrap().is_empty());
    }

    #[test]
    fn live_rtl_locale_change_emits_host_callback_and_persists() {
        let (_dir, host, facade) = setup("locale");
        let ar = facade.set_locale("ar").unwrap();
        assert_eq!(ar.requested, "ar");
        assert_eq!(ar.resolved, "ar");
        assert!(ar.is_rtl);
        assert_eq!(ar.bundle.locale, "ar");

        let he = facade.set_locale("iw").unwrap();
        assert_eq!(he.resolved, "he");
        assert!(he.is_rtl);

        let en = facade.set_locale("en").unwrap();
        assert!(!en.is_rtl);

        let locales = host.locales.lock().unwrap();
        assert_eq!(
            locales.as_slice(),
            &[
                ("ar".to_owned(), true),
                ("he".to_owned(), true),
                ("en".to_owned(), false),
            ]
        );
    }

    #[test]
    fn secrets_live_only_in_vault_never_sqlite() {
        let (_dir, _host, facade) = setup("secrets");
        let secret_val = "ULTRA_SECRET_TMDB_KEY_9988";
        let status = facade.set_secret("p1:provider:tmdb_api_key", secret_val).unwrap();
        assert!(status.has_secret);
        assert_eq!(status.hint.as_deref(), Some("••••9988"));
        assert!(facade.has_secret("p1:provider:tmdb_api_key").unwrap().has_secret);

        let db_bytes = fs::read(facade.storage().paths().db_path()).unwrap();
        assert!(!db_bytes.windows(secret_val.len()).any(|w| w == secret_val.as_bytes()));
        let vault_bytes = fs::read(facade.storage().paths().vault_path()).unwrap();
        assert!(!vault_bytes.windows(secret_val.len()).any(|w| w == secret_val.as_bytes()));

        let cleared = facade.clear_secret("p1:provider:tmdb_api_key").unwrap();
        assert!(!cleared.has_secret);
        assert_eq!(cleared.hint, None);
    }

    #[test]
    fn wipe_clears_db_vault_palette_cache_and_resets_profile() {
        let (_dir, host, facade) = setup("wipe");
        facade.set_theme("ocean").unwrap();
        facade.set_secret("p1:debrid:torbox_api_key", "tb_secret_1234").unwrap();
        facade.palette_cache().insert("abc", "#112233");
        facade
            .addon_repo
            .consent()
            .grant_consent(1, "https://tracker.example/manifest.json");
        assert!(
            facade
                .addon_repo
                .consent()
                .has_consent(1, "https://tracker.example/manifest.json")
        );
        facade.save_window_bounds(WindowBounds {
            x: 100,
            y: 100,
            width: 1400,
            height: 900,
            maximized: false,
        }).unwrap();

        facade.wipe_local_data().unwrap();
        assert_eq!(facade.get_theme().unwrap(), ThemeSettings::default());
        assert!(!facade.has_secret("p1:debrid:torbox_api_key").unwrap().has_secret);
        assert!(facade.palette_cache().is_empty());
        assert!(
            !facade
                .addon_repo
                .consent()
                .has_consent(1, "https://tracker.example/manifest.json")
        );
        assert!(facade.load_window_bounds().is_none());
        assert_eq!(facade.active_profile_index(), DEFAULT_PROFILE_INDEX);
        let events = host.events.lock().unwrap();
        assert!(events.iter().any(|e| matches!(
            e,
            AppEvent::ProfileSwitched { active_profile_index: 1 }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AppEvent::ThemeChanged { theme, amoled: false } if theme == "white"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AppEvent::LocaleChanged { .. }
        )));
    }

    #[test]
    fn trim_caches_for_playback_preserves_home_and_stream_sessions() {
        let (_dir, _host, facade) = setup("trim_playback");
        facade.home_cache.lock().unwrap().insert(
            1,
            crate::phase3::HomeCacheSlot {
                fetched_at: std::time::Instant::now(),
                rows: Vec::new(),
                continuations: std::collections::HashMap::new(),
                descriptors_by_key: std::collections::HashMap::new(),
                hero_items: Vec::new(),
                continue_watching: Vec::new(),
                upcoming: Vec::new(),
            },
        );
        facade.catalog_launches.lock().unwrap().insert(
            1,
            crate::phase3::CatalogLaunchSlot {
                descriptor: nuvio_catalog::discovery::CatalogDescriptor {
                    addon_id: "test".to_owned(),
                    addon_name: "Test".to_owned(),
                    manifest_url: "https://example.com/manifest.json".to_owned(),
                    manifest_version: "1.0.0".to_owned(),
                    manifest_description: None,
                    manifest_logo_url: None,
                    manifest_types: vec!["movie".to_owned()],
                    manifest_id_prefixes: Vec::new(),
                    content_type: "movie".to_owned(),
                    catalog_id: "popular".to_owned(),
                    name: "Popular".to_owned(),
                    show_in_home: Some(true),
                    extra: Vec::new(),
                    extra_required: Vec::new(),
                    server_connection_id: None,
                    configurable: false,
                    configuration_required: false,
                    adult: false,
                    p2p: false,
                },
                genre: None,
                search: None,
                title: "Popular".to_owned(),
                subtitle: None,
                items: Vec::new(),
                raw_item_count: 0,
                next_skip: None,
                has_more: false,
                duplicate_pages: 0,
                scroll_offset: 0.0,
                target_cache_key: "cat:movie:popular".to_owned(),
                genre_options: Vec::new(),
                sort_options: Vec::new(),
                selected_sort: None,
            },
        );
        facade.cw_enrich_failures.lock().unwrap().insert(
            (1, "tt0111070".to_owned()),
            std::time::Instant::now(),
        );
        facade
            .tmdb_caches
            .imdb_to_tmdb_cache
            .insert("tt0111070".to_owned(), "603".to_owned());

        let sess_key = nuvio_streams::StreamSearchKey {
            profile_index: 1,
            source_key: "movie:tt0111070".to_owned(),
        };
        let group: nuvio_streams::AddonStreamGroup = serde_json::from_value(serde_json::json!({
            "addon_name": "test",
            "addon_id": "test",
            "streams": [{
                "addon_name": "test",
                "addon_id": "test",
                "url": "https://cdn.example.com/movie.mkv"
            }]
        }))
        .unwrap();
        facade.stream_sessions.put(sess_key.clone(), vec![group]);
        facade.catalog_scroll_cache.lock().unwrap().save(
            "cat:movie:popular".to_owned(),
            nuvio_catalog::discovery::CatalogScrollPosition {
                first_visible_item_index: 2,
                first_visible_item_scroll_offset: 320,
            },
        );
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let link: nuvio_streams::CachedStreamLink = serde_json::from_value(serde_json::json!({
            "url": "https://cdn.example.com/movie.mkv",
            "stream_name": "4K",
            "addon_name": "test",
            "addon_id": "test",
            "cached_at_ms": now_ms
        }))
        .unwrap();
        facade.stream_link_cache.lock().unwrap().save("movie|tt0111070", link, &[]);

        facade.trim_caches_for_playback();

        assert!(
            facade
                .catalog_scroll_cache
                .lock()
                .unwrap()
                .restore("cat:movie:popular")
                .is_none()
        );
        assert!(facade.cw_enrich_failures.lock().unwrap().is_empty());
        assert!(
            facade
                .tmdb_caches
                .imdb_to_tmdb_cache
                .get(&"tt0111070".to_owned())
                .is_none()
        );
        assert!(facade.home_cache.lock().unwrap().contains_key(&1));
        assert!(facade.catalog_launches.lock().unwrap().contains_key(&1));
        assert!(facade.stream_sessions.get(&sess_key).is_some());
        assert!(
            facade
                .stream_link_cache
                .lock()
                .unwrap()
                .get_valid("movie|tt0111070", 60_000, now_ms + 1_000)
                .is_some()
        );
    }

    #[tokio::test]
    async fn trim_caches_for_playback_with_tier_clears_home_only_on_low_ram() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"ratings":[{"source":"imdb","value":8.7}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let dir = TestDir::new("trim_playback_tier");
        let paths = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let storage =
            AppStorage::open_with_key_provider(paths, Arc::new(MemoryKeyProvider::new())).unwrap();
        let host = Arc::new(MockUiHost::default());
        let facade = AppFacade::from_storage_with_config(
            storage,
            host,
            RuntimeConfig::from_env(),
            NetworkProbeConfig::default(),
            DEFAULT_TMDB_BASE_URL,
            &format!("http://{addr}"),
        )
        .unwrap();

        facade.home_cache.lock().unwrap().insert(
            1,
            crate::phase3::HomeCacheSlot {
                fetched_at: std::time::Instant::now(),
                rows: Vec::new(),
                continuations: std::collections::HashMap::new(),
                descriptors_by_key: std::collections::HashMap::new(),
                hero_items: Vec::new(),
                continue_watching: Vec::new(),
                upcoming: Vec::new(),
            },
        );
        facade.catalog_launches.lock().unwrap().insert(
            1,
            crate::phase3::CatalogLaunchSlot {
                descriptor: nuvio_catalog::discovery::CatalogDescriptor {
                    addon_id: "test".to_owned(),
                    addon_name: "Test".to_owned(),
                    manifest_url: "https://example.com/manifest.json".to_owned(),
                    manifest_version: "1.0.0".to_owned(),
                    manifest_description: None,
                    manifest_logo_url: None,
                    manifest_types: vec!["movie".to_owned()],
                    manifest_id_prefixes: Vec::new(),
                    content_type: "movie".to_owned(),
                    catalog_id: "popular".to_owned(),
                    name: "Popular".to_owned(),
                    show_in_home: Some(true),
                    extra: Vec::new(),
                    extra_required: Vec::new(),
                    server_connection_id: None,
                    configurable: false,
                    configuration_required: false,
                    adult: false,
                    p2p: false,
                },
                genre: None,
                search: None,
                title: "Popular".to_owned(),
                subtitle: None,
                items: Vec::new(),
                raw_item_count: 0,
                next_skip: None,
                has_more: false,
                duplicate_pages: 0,
                scroll_offset: 0.0,
                target_cache_key: "cat:movie:popular".to_owned(),
                genre_options: Vec::new(),
                sort_options: Vec::new(),
                selected_sort: None,
            },
        );
        let sess_key = nuvio_streams::StreamSearchKey {
            profile_index: 1,
            source_key: "movie:tt0111070".to_owned(),
        };
        let group: nuvio_streams::AddonStreamGroup = serde_json::from_value(serde_json::json!({
            "addon_name": "test",
            "addon_id": "test",
            "streams": [{
                "addon_name": "test",
                "addon_id": "test",
                "name": "Movie.2160p.REMUX.mkv",
                "url": "https://cdn.example.com/movie.mkv"
            }]
        }))
        .unwrap();
        facade
            .stream_sessions
            .put(sess_key.clone(), vec![group.clone()]);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let link: nuvio_streams::CachedStreamLink = serde_json::from_value(serde_json::json!({
            "url": "https://cdn.example.com/movie.mkv",
            "stream_name": "4K",
            "addon_name": "test",
            "addon_id": "test",
            "cached_at_ms": now_ms
        }))
        .unwrap();
        facade
            .stream_link_cache
            .lock()
            .unwrap()
            .save("movie|tt0111070", link, &[]);

        facade.palette_cache.insert("art:1", "#112233");
        let rules = nuvio_streams::StreamBadgeRules::default()
            .upsert(nuvio_streams::builtin_badge_packs().remove(0), true);
        let _ = facade.badge_presentation.apply(&[group], &rules);
        let _ = facade
            .mdblist_ratings
            .get_ratings(
                "movie",
                "tt0111070",
                nuvio_catalog::MdbListRatingsCredential::ApiKey("test-key".to_owned()),
                &["imdb".to_owned()],
            )
            .await
            .unwrap();
        assert_eq!(facade.palette_cache.len(), 1);
        assert_eq!(facade.badge_presentation.cache_len(), 1);
        assert_eq!(facade.mdblist_ratings.cache_len(), 1);

        let epoch_before = facade.home_cache_epoch.load(Ordering::Acquire);
        facade.trim_caches_for_playback_with_tier(nuvio_core::RamTier::High);
        assert_eq!(facade.palette_cache.len(), 0);
        assert_eq!(facade.badge_presentation.cache_len(), 0);
        assert_eq!(facade.mdblist_ratings.cache_len(), 0);
        assert!(facade.home_cache.lock().unwrap().contains_key(&1));
        assert!(facade.catalog_launches.lock().unwrap().contains_key(&1));
        assert!(facade.stream_sessions.get(&sess_key).is_some());
        assert!(
            facade
                .stream_link_cache
                .lock()
                .unwrap()
                .get_valid("movie|tt0111070", 60_000, now_ms + 1_000)
                .is_some()
        );
        assert_eq!(
            facade.home_cache_epoch.load(Ordering::Acquire),
            epoch_before
        );

        facade.trim_caches_for_playback_with_tier(nuvio_core::RamTier::Low);
        assert!(facade.home_cache.lock().unwrap().is_empty());
        assert!(facade.catalog_launches.lock().unwrap().contains_key(&1));
        assert!(facade.stream_sessions.get(&sess_key).is_some());
        assert!(
            facade
                .stream_link_cache
                .lock()
                .unwrap()
                .get_valid("movie|tt0111070", 60_000, now_ms + 1_000)
                .is_some()
        );
        assert_eq!(
            facade.home_cache_epoch.load(Ordering::Acquire),
            epoch_before + 1
        );

        server.abort();
    }

    #[test]
    fn bounded_ttl_helpers_prune_expired_before_capacity_eviction() {
        let (_dir, _host, facade) = setup("bounded_ttl_helpers");
        let now = Instant::now();
        let now_ms = 1_000_000i64;

        // 1. cw_enrich_failures: stale entry pruned before evicting active entries; cap enforced.
        {
            let mut map = facade.cw_enrich_failures.lock().unwrap();
            map.insert((1, "stale".to_owned()), now - CW_ENRICH_FAILURE_TTL);
            for i in 0..(CW_ENRICH_FAILURE_CAP - 1) {
                map.insert(
                    (1, format!("active-{i}")),
                    now - Duration::from_secs((CW_ENRICH_FAILURE_CAP - i) as u64),
                );
            }
        }
        facade.record_cw_enrich_failure(1, "new".to_owned(), now, None);
        {
            let map = facade.cw_enrich_failures.lock().unwrap();
            assert_eq!(map.len(), CW_ENRICH_FAILURE_CAP);
            assert!(!map.contains_key(&(1, "stale".to_owned())));
            assert!(map.contains_key(&(1, "active-0".to_owned())));
            assert!(map.contains_key(&(1, "new".to_owned())));
        }
        facade.record_cw_enrich_failure(1, "overflow".to_owned(), now, None);
        {
            let map = facade.cw_enrich_failures.lock().unwrap();
            assert_eq!(map.len(), CW_ENRICH_FAILURE_CAP);
            assert!(!map.contains_key(&(1, "active-0".to_owned())));
            assert!(map.contains_key(&(1, "overflow".to_owned())));
        }
        let stale_epoch = facade.cw_cache_epoch.load(Ordering::Acquire).wrapping_add(1);
        facade.record_cw_enrich_failure(1, "wrong-epoch".to_owned(), now, Some(stale_epoch));
        assert!(
            !facade
                .cw_enrich_failures
                .lock()
                .unwrap()
                .contains_key(&(1, "wrong-epoch".to_owned()))
        );

        // 2. mdblist_oauth_sessions: expired entry pruned before evicting active; cap enforced.
        let mk_oauth = |expires_at_epoch_ms: i64| MdbListOAuthPending {
            profile_index: 1,
            session: MdbListDeviceSession {
                user_code: "CODE".to_owned(),
                verification_uri: "https://mdblist.com/device".to_owned(),
                verification_uri_complete: "https://mdblist.com/device?code=CODE".to_owned(),
                expires_at_epoch_ms,
                interval_seconds: 5,
                next_poll_at_epoch_ms: 0,
            },
        };
        {
            let mut map = facade.mdblist_oauth_sessions.lock().unwrap();
            map.insert("stale".to_owned(), mk_oauth(now_ms));
            for i in 0..(MDBLIST_OAUTH_SESSION_CAP - 1) {
                map.insert(format!("a-{i}"), mk_oauth(now_ms + 10_000 + i as i64));
            }
        }
        facade
            .insert_mdblist_oauth_session("new".to_owned(), mk_oauth(now_ms + 99_000), now_ms)
            .unwrap();
        {
            let map = facade.mdblist_oauth_sessions.lock().unwrap();
            assert_eq!(map.len(), MDBLIST_OAUTH_SESSION_CAP);
            assert!(!map.contains_key("stale"));
            assert!(map.contains_key("a-0"));
            assert!(map.contains_key("new"));
        }
        facade
            .insert_mdblist_oauth_session("overflow".to_owned(), mk_oauth(now_ms + 100_000), now_ms)
            .unwrap();
        {
            let map = facade.mdblist_oauth_sessions.lock().unwrap();
            assert_eq!(map.len(), MDBLIST_OAUTH_SESSION_CAP);
            assert!(!map.contains_key("a-0"));
            assert!(map.contains_key("overflow"));
        }

        // 3. plex_pending_pins: expired entry pruned before evicting active; cap enforced.
        let mk_pin = |id: i64, expires_at_ms: i64| PlexPin {
            id,
            code: format!("P{id}"),
            expires_at_ms,
            strong: true,
        };
        {
            let mut map = facade.plex_pending_pins.lock().unwrap();
            map.insert(0, mk_pin(0, now_ms));
            for i in 1..PLEX_PENDING_PIN_CAP as i64 {
                map.insert(i, mk_pin(i, now_ms + 10_000 + i));
            }
        }
        facade.insert_plex_pending_pin(100, mk_pin(100, now_ms + 99_000), now_ms);
        {
            let map = facade.plex_pending_pins.lock().unwrap();
            assert_eq!(map.len(), PLEX_PENDING_PIN_CAP);
            assert!(!map.contains_key(&0));
            assert!(map.contains_key(&1));
            assert!(map.contains_key(&100));
        }
        facade.insert_plex_pending_pin(101, mk_pin(101, now_ms + 100_000), now_ms);
        {
            let map = facade.plex_pending_pins.lock().unwrap();
            assert_eq!(map.len(), PLEX_PENDING_PIN_CAP);
            assert!(!map.contains_key(&1));
            assert!(map.contains_key(&101));
        }

        // 4. device_link_sessions: expired entry pruned before evicting active; cap enforced.
        let mk_link = |created_at: Instant| DeviceLinkPending {
            nonce: "n".to_owned(),
            consecutive_failures: 0,
            attempts: 0,
            created_at,
        };
        {
            let mut map = facade.device_link_sessions.lock().unwrap();
            map.insert("stale".to_owned(), mk_link(now - DEVICE_LINK_SESSION_TTL));
            for i in 0..(DEVICE_LINK_SESSION_CAP - 1) {
                map.insert(
                    format!("a-{i}"),
                    mk_link(now - Duration::from_secs((DEVICE_LINK_SESSION_CAP - i) as u64)),
                );
            }
        }
        facade
            .insert_device_link_session("new".to_owned(), mk_link(now), now)
            .unwrap();
        {
            let map = facade.device_link_sessions.lock().unwrap();
            assert_eq!(map.len(), DEVICE_LINK_SESSION_CAP);
            assert!(!map.contains_key("stale"));
            assert!(map.contains_key("a-0"));
            assert!(map.contains_key("new"));
        }
        facade
            .insert_device_link_session("overflow".to_owned(), mk_link(now), now)
            .unwrap();
        {
            let map = facade.device_link_sessions.lock().unwrap();
            assert_eq!(map.len(), DEVICE_LINK_SESSION_CAP);
            assert!(!map.contains_key("a-0"));
            assert!(map.contains_key("overflow"));
        }

        // 5. plex_pending_auth: expired entry pruned before evicting active; cap enforced.
        let mk_plex_auth = |id: &str, created_at: Instant| PendingPlexAuth {
            server: nuvio_streams::servers::PlexServer {
                machine_id: id.to_owned(),
                name: id.to_owned(),
                owned: true,
                access_token: String::new(),
                addresses: Vec::new(),
                address: None,
            },
            account: nuvio_streams::servers::PlexAccount {
                token: String::new(),
                id: "1".to_owned(),
                uuid: "u".to_owned(),
                name: "n".to_owned(),
            },
            created_at,
        };
        {
            let mut map = facade.plex_pending_auth.lock().unwrap();
            map.insert(
                "stale".to_owned(),
                mk_plex_auth("stale", now - PLEX_PENDING_AUTH_TTL),
            );
            for i in 0..(PLEX_PENDING_AUTH_CAP - 1) {
                let id = format!("a-{i}");
                map.insert(
                    id.clone(),
                    mk_plex_auth(
                        &id,
                        now - Duration::from_secs((PLEX_PENDING_AUTH_CAP - i) as u64),
                    ),
                );
            }
        }
        facade.insert_plex_pending_auth("new".to_owned(), mk_plex_auth("new", now), now);
        {
            let map = facade.plex_pending_auth.lock().unwrap();
            assert_eq!(map.len(), PLEX_PENDING_AUTH_CAP);
            assert!(!map.contains_key("stale"));
            assert!(map.contains_key("a-0"));
            assert!(map.contains_key("new"));
        }
        facade.insert_plex_pending_auth("overflow".to_owned(), mk_plex_auth("overflow", now), now);
        {
            let map = facade.plex_pending_auth.lock().unwrap();
            assert_eq!(map.len(), PLEX_PENDING_AUTH_CAP);
            assert!(!map.contains_key("a-0"));
            assert!(map.contains_key("overflow"));
        }
    }

    #[test]
    fn profile_switch_loads_target_theme_and_shell_prefs() {
        let (_dir, host, facade) = setup("profile");
        facade
            .storage()
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO profiles (profile_index, id, name, avatar_color_hex, pin_enabled)
                     VALUES (2, 'profile-2', 'Kids', '#42A5F5', 1)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(facade.switch_profile(99).is_err());

        let switched = facade.switch_profile(2).unwrap();
        assert_eq!(switched.active_profile_index, 2);
        assert_eq!(switched.theme, ThemeSettings::default());

        facade.set_theme("emerald").unwrap();
        facade
            .set_shell_prefs(ShellPrefsPatch {
                nav_bar_style: Some("compact".to_owned()),
                layout_mode: Some("top_bar".to_owned()),
                ..Default::default()
            })
            .unwrap();

        // Switch back to 1 (defaults), then to 2 (saved prefs).
        let back_to_1 = facade.switch_profile(1).unwrap();
        assert_eq!(back_to_1.theme.theme_id, "white");
        assert_eq!(back_to_1.nav_bar_style, "adaptive");
        assert_eq!(back_to_1.layout_mode, "sidebar");

        let back_to_2 = facade.switch_profile(2).unwrap();
        assert_eq!(back_to_2.theme.theme_id, "emerald");
        assert_eq!(back_to_2.nav_bar_style, "compact");
        assert_eq!(back_to_2.layout_mode, "top_bar");
        assert!(host.events.lock().unwrap().iter().any(|e| matches!(
            e,
            AppEvent::ProfileSwitched { active_profile_index: 2 }
        )));
    }

    #[test]
    fn gold_icon_keeps_close_to_tray_and_url_validator_blocks_unsafe_schemes() {
        let (_dir, host, facade) = setup("guardrails");
        let prefs = facade
            .set_shell_prefs(ShellPrefsPatch {
                close_to_tray: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert!(prefs.close_to_tray);

        // Selecting gold colorway must never disable close_to_tray (`P1-02`).
        facade
            .storage()
            .set_kv(KV_APP_ICON, "\"gold\"")
            .unwrap();
        assert_eq!(facade.get_active_icon(), AppIconOption::Gold);
        assert!(facade.get_shell_prefs().unwrap().close_to_tray);

        assert!(facade.set_shell_prefs(ShellPrefsPatch {
            nav_bar_style: Some("invalid".into()),
            ..Default::default()
        }).is_err());
        assert!(facade.set_shell_prefs(ShellPrefsPatch {
            layout_mode: Some("drawer".into()),
            ..Default::default()
        }).is_err());

        assert!(facade.open_external_url("javascript:alert(1)").is_err());
        assert!(facade.open_external_url("file:///C:/Windows/win.ini").is_err());
        assert!(facade.open_external_url("data:text/html,hi").is_err());
        assert!(facade.open_external_url("https://user:pass@example.com").is_err());
        facade.open_external_url("https://nuvio.tv").unwrap();
        assert_eq!(host.opened_urls.lock().unwrap().as_slice(), &["https://nuvio.tv".to_owned()]);

        let splash = facade.get_splash_data().unwrap();
        assert!(splash.get("lottie_json").is_some());
        assert!(splash.get("colorways").is_some());
    }

    #[test]
    fn launch_intro_defaults_true_persists_and_resets_on_wipe() {
        let (_dir, _host, facade) = setup("launch_intro");
        let rt = RuntimeInfo::collect("embedded_hwnd".into(), Some(12.0), None);
        let initial = facade.bootstrap(12.0, rt.clone()).unwrap();
        assert!(initial.launch_intro_enabled);
        assert!(facade.get_shell_prefs().unwrap().launch_intro_enabled);

        let updated = facade
            .set_shell_prefs(ShellPrefsPatch {
                launch_intro_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert!(!updated.launch_intro_enabled);
        assert!(!facade.get_shell_prefs().unwrap().launch_intro_enabled);
        assert!(!facade.bootstrap(12.0, rt.clone()).unwrap().launch_intro_enabled);

        facade.wipe_local_data().unwrap();
        assert!(facade.get_shell_prefs().unwrap().launch_intro_enabled);
        assert!(facade.bootstrap(12.0, rt).unwrap().launch_intro_enabled);
    }

    #[tokio::test]
    async fn remote_image_fetch_caches_png_blocks_svg_and_rejects_bad_redirects() {
        use std::sync::atomic::AtomicUsize;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // Minimal valid 1x1 PNG (header + IHDR + IDAT + IEND with valid CRCs).
        const SMALL_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let png_bytes: &'static [u8] = SMALL_PNG;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let hits_inner = Arc::clone(&hits_clone);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, ct, body): (&str, &str, Vec<u8>) = match path {
                        "/ok.png" => {
                            hits_inner.fetch_add(1, Ordering::SeqCst);
                            ("200 OK", "image/png", png_bytes.to_vec())
                        }
                        "/slow.png" => {
                            hits_inner.fetch_add(1, Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(180)).await;
                            ("200 OK", "image/png", png_bytes.to_vec())
                        }
                        "/cand-404" => ("404 Not Found", "text/plain", b"missing".to_vec()),
                        "/cand-500" => ("500 Internal Server Error", "text/plain", b"boom".to_vec()),
                        "/bad.svg" => (
                            "200 OK",
                            "image/svg+xml",
                            b"<svg xmlns='http://www.w3.org/2000/svg'></svg>".to_vec(),
                        ),
                        "/cross-scheme" => {
                            let resp = format!(
                                "HTTP/1.1 302 Found\r\nLocation: https://example.com/x.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                            return;
                        }
                        p if p.starts_with("/loop/") => {
                            let n_hop: usize = p
                                .trim_start_matches("/loop/")
                                .parse()
                                .unwrap_or(0);
                            let resp = format!(
                                "HTTP/1.1 302 Found\r\nLocation: /loop/{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                n_hop + 1
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                            return;
                        }
                        _ => ("404 Not Found", "text/plain", b"nope".to_vec()),
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                });
            }
        });

        let (_dir, _host, facade) = setup("remote-img");
        let dir = facade.images_cache_dir();
        let test_client = nuvio_core::build_ssrf_http_client(true, true, Duration::from_secs(5)).unwrap();
        let sem = Arc::new(tokio::sync::Semaphore::new(REMOTE_IMG_RESIZE_CONCURRENCY));
        let inflight = Arc::new(Mutex::new(HashMap::new()));

        // Public fetch_remote_image strictly rejects loopback.
        assert!(matches!(
            facade.fetch_remote_image(&format!("{base}/ok.png"), 640, false).await,
            Err(RemoteImageError::BadRequest(_))
        ));

        let ok_req = RemoteImageFetchRequest {
            url: format!("{base}/ok.png"),
            width: 640,
            blur: false,
        };
        let blur_req = RemoteImageFetchRequest {
            url: format!("{base}/ok.png"),
            width: 1280,
            blur: true,
        };
        let svg_req = RemoteImageFetchRequest {
            url: format!("{base}/bad.svg"),
            width: 640,
            blur: false,
        };
        let cross_req = RemoteImageFetchRequest {
            url: format!("{base}/cross-scheme"),
            width: 640,
            blur: false,
        };
        let loop_req = RemoteImageFetchRequest {
            url: format!("{base}/loop/0"),
            width: 640,
            blur: false,
        };

        // Cache miss -> fetch -> disk v3 .bin write -> cache hit without second HTTP hit.
        let (b1, m1) =
            fetch_remote_image_with_client(&test_client, &dir, &sem, &inflight, &ok_req, true)
                .await
                .unwrap();
        assert_eq!(m1, "image/png");
        assert_eq!(b1, png_bytes);
        let key = remote_image_cache_key(780, false, &ok_req.url);
        assert!(dir.join(format!("{key}.bin")).is_file());
        let (b2, m2) =
            fetch_remote_image_with_client(&test_client, &dir, &sem, &inflight, &ok_req, true)
                .await
                .unwrap();
        assert_eq!(m2, "image/png");
        assert_eq!(b2, png_bytes);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Pre-blurred fetch produces PNG cached under distinct v2 blur key.
        let (b_blur, m_blur) =
            fetch_remote_image_with_client(&test_client, &dir, &sem, &inflight, &blur_req, true)
                .await
                .unwrap();
        assert_eq!(m_blur, "image/png");
        assert_eq!(sniff_safe_image_mime(&b_blur).unwrap(), "image/png");
        let blur_key = remote_image_cache_key(160, true, &blur_req.url);
        assert_ne!(blur_key, key);
        assert!(dir.join(format!("{blur_key}.bin")).is_file());

        // Rejects SVG payloads with UnsupportedMedia.
        assert!(matches!(
            fetch_remote_image_with_client(&test_client, &dir, &sem, &inflight, &svg_req, true).await,
            Err(RemoteImageError::UnsupportedMedia)
        ));

        // Rejects cross-scheme redirects and redirect loops (>5 hops).
        assert!(matches!(
            fetch_remote_image_with_client(&test_client, &dir, &sem, &inflight, &cross_req, true).await,
            Err(RemoteImageError::BadRequest(_))
        ));
        assert!(matches!(
            fetch_remote_image_with_client(&test_client, &dir, &sem, &inflight, &loop_req, true).await,
            Err(RemoteImageError::Upstream(_))
        ));

        // TMDB original/w1280 URL downsize candidate rewrites strictly for https://image.tmdb.org.
        let tmdb_orig = url::Url::parse("https://image.tmdb.org/t/p/original/abc.jpg").unwrap();
        assert_eq!(
            tmdb_downsized_candidate_url(&tmdb_orig, 342).map(|u| u.to_string()),
            Some("https://image.tmdb.org/t/p/w342/abc.jpg".to_owned())
        );
        assert_eq!(
            tmdb_downsized_candidate_url(&tmdb_orig, 500).map(|u| u.to_string()),
            Some("https://image.tmdb.org/t/p/w500/abc.jpg".to_owned())
        );
        assert_eq!(
            tmdb_downsized_candidate_url(&tmdb_orig, 780).map(|u| u.to_string()),
            Some("https://image.tmdb.org/t/p/w780/abc.jpg".to_owned())
        );
        assert_eq!(
            tmdb_downsized_candidate_url(&tmdb_orig, 1280).map(|u| u.to_string()),
            Some("https://image.tmdb.org/t/p/w1280/abc.jpg".to_owned())
        );
        // TMDB has no w1920 tier, so 1920 requests fetch /original and downscale locally.
        assert_eq!(normalize_remote_image_width(Some(2880), false), 1920);
        assert!(tmdb_downsized_candidate_url(&tmdb_orig, 1920).is_none());
        let tmdb_1280 = url::Url::parse("https://image.tmdb.org/t/p/w1280/abc.jpg").unwrap();
        assert_eq!(
            tmdb_downsized_candidate_url(&tmdb_1280, 342).map(|u| u.to_string()),
            Some("https://image.tmdb.org/t/p/w342/abc.jpg".to_owned())
        );
        assert_eq!(
            tmdb_downsized_candidate_url(&tmdb_1280, 500).map(|u| u.to_string()),
            Some("https://image.tmdb.org/t/p/w500/abc.jpg".to_owned())
        );
        assert_eq!(
            tmdb_downsized_candidate_url(&tmdb_1280, 780).map(|u| u.to_string()),
            Some("https://image.tmdb.org/t/p/w780/abc.jpg".to_owned())
        );
        assert!(tmdb_downsized_candidate_url(&tmdb_1280, 1280).is_none());
        let non_tmdb = url::Url::parse("https://example.com/t/p/original/abc.jpg").unwrap();
        assert!(tmdb_downsized_candidate_url(&non_tmdb, 640).is_none());
        let with_query = url::Url::parse("https://image.tmdb.org/t/p/original/abc.jpg?x=1").unwrap();
        assert!(tmdb_downsized_candidate_url(&with_query, 640).is_none());
        let with_port = url::Url::parse("https://image.tmdb.org:8443/t/p/original/abc.jpg").unwrap();
        assert!(tmdb_downsized_candidate_url(&with_port, 640).is_none());
        let with_frag = url::Url::parse("https://image.tmdb.org/t/p/original/abc.jpg#v").unwrap();
        assert!(tmdb_downsized_candidate_url(&with_frag, 640).is_none());

        // Candidate fallback: 404 falls back to original; 500 does not fall back.
        let orig_ok = url::Url::parse(&format!("{base}/ok.png")).unwrap();
        let cand_404 = url::Url::parse(&format!("{base}/cand-404")).unwrap();
        let r_fb = fetch_response_with_candidate_fallback(&test_client, Some(cand_404), &orig_ok, true)
            .await
            .unwrap();
        assert_eq!(r_fb.status().as_u16(), 200);
        let cand_500 = url::Url::parse(&format!("{base}/cand-500")).unwrap();
        let r_no_fb = fetch_response_with_candidate_fallback(&test_client, Some(cand_500), &orig_ok, true)
            .await
            .unwrap();
        assert_eq!(r_no_fb.status().as_u16(), 500);

        // Single-flight coalescing: two concurrent misses hit upstream exactly once.
        let hits_before = hits.load(Ordering::SeqCst);
        let slow_req = RemoteImageFetchRequest {
            url: format!("{base}/slow.png"),
            width: 640,
            blur: false,
        };
        let (c1, c2) = tokio::join!(
            fetch_remote_image_with_client(&test_client, &dir, &sem, &inflight, &slow_req, true),
            fetch_remote_image_with_client(&test_client, &dir, &sem, &inflight, &slow_req, true),
        );
        assert_eq!(c1.unwrap().1, "image/png");
        assert_eq!(c2.unwrap().1, "image/png");
        assert_eq!(hits.load(Ordering::SeqCst) - hits_before, 1);

        // Cancelled leader wakes waiting follower cleanly.
        let cancel_req = RemoteImageFetchRequest {
            url: format!("{base}/slow.png"),
            width: 360,
            blur: false,
        };
        let c_client = test_client.clone();
        let c_dir = dir.clone();
        let c_sem = Arc::clone(&sem);
        let c_inf = Arc::clone(&inflight);
        let c_req = cancel_req.clone();
        let leader = tokio::spawn(async move {
            fetch_remote_image_with_client(&c_client, &c_dir, &c_sem, &c_inf, &c_req, true).await
        });
        tokio::time::sleep(Duration::from_millis(25)).await;
        let f_client = test_client.clone();
        let f_dir = dir.clone();
        let f_sem = Arc::clone(&sem);
        let f_inf = Arc::clone(&inflight);
        let f_req = cancel_req.clone();
        let follower = tokio::spawn(async move {
            fetch_remote_image_with_client(&f_client, &f_dir, &f_sem, &f_inf, &f_req, true).await
        });
        tokio::time::sleep(Duration::from_millis(25)).await;
        leader.abort();
        let follower_res = follower.await.unwrap().unwrap();
        assert_eq!(follower_res.1, "image/png");

        server.abort();
    }
}
