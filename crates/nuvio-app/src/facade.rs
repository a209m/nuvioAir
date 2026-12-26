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
use nuvio_streams::servers::{EmbyProvider, JellyfinProvider, PlexPin, PlexProvider, ServerStore, SiloProvider};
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
    I18nCatalog, LazyBinaryManager, LegacyImportReport, RuntimeConfig, build_ssrf_http_client,
    ensure_rustls_ring_provider, import_legacy_if_needed, is_rtl, normalize_locale_tag,
    parse_app_deep_link, read_bounded_bytes, validate_url_for_ssrf,
};
use nuvio_os::{
    AppIconMetadata, AppIconOption, IconApplyResult, KeepAwakeGuard, KeepAwakeManager,
    LogRingBuffer, OsMediaControls, PaletteCache, SentryConfig, SfxKind, SfxPlayer, WindowBounds,
    sniff_safe_image_mime, sync_crash_hook,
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
use crate::phase7::WatchPartyStateDto;
use crate::state::RuntimeInfo;

const KV_ACTIVE_PROFILE_INDEX: &str = "active_profile_index";
const KV_APP_ICON: &str = "app_icon";
const KV_CONTROLLER_INPUT: &str = "controller_input";
const KV_CONTROLLER_SOUND: &str = "controller_sound";
const KV_DESKTOP_TRAY: &str = "desktop_tray";
const KV_SELECTED_APP_LANGUAGE: &str = "selected_app_language";
const KV_WINDOW_STATE: &str = "window_state";

const NS_SHELL_PREFS: &str = "shell_prefs";
const NS_THEME: &str = "theme";

const MAX_PENDING_DEEP_LINKS: usize = 64;
const REMOTE_IMAGE_ALLOWED_HOSTS: &[&str] = &["", "localhost", "nuvio-img.localhost"];
const MAX_REMOTE_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_REMOTE_IMAGE_REDIRECTS: usize = 5;
const MAX_IMAGE_CACHE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_IMAGE_CACHE_FILES: usize = 2000;
static REMOTE_IMG_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteImageError {
    BadRequest(String),
    UnsupportedMedia,
    Upstream(String),
    Io(String),
}

pub fn parse_remote_image_fetch_uri(raw_uri: &str) -> Result<(String, u32), AppError> {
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
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "url" if target_url.is_none() => target_url = Some(v.into_owned()),
            "w" if width_raw.is_none() => width_raw = Some(v.into_owned()),
            _ => {}
        }
    }
    let target = target_url
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::InvalidArgument("missing url query parameter".to_owned()))?;
    validate_url_for_ssrf(&target, false)?;
    let width = match width_raw.and_then(|s| s.trim().parse::<u32>().ok()) {
        Some(w) if w > 640 => 2048,
        _ => 640,
    };
    Ok((target, width))
}

pub fn remote_image_cache_key(width: u32, target_url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("v1:{width}:{target_url}").as_bytes());
    hex::encode(hasher.finalize())
}

async fn fetch_remote_image_with_client(
    client: &reqwest::Client,
    images_dir: &Path,
    target_url: &str,
    width: u32,
    allow_private_network: bool,
) -> Result<(Vec<u8>, &'static str), RemoteImageError> {
    let initial = validate_url_for_ssrf(target_url, allow_private_network)
        .map_err(|e| RemoteImageError::BadRequest(e.to_string()))?;
    let initial_scheme = initial.scheme().to_owned();
    let clamped_w = if width > 640 { 2048 } else { 640 };
    let key = remote_image_cache_key(clamped_w, initial.as_str());
    let cache_path = images_dir.join(format!("{key}.bin"));

    if let Ok(Some(bytes)) = tokio::task::spawn_blocking({
        let p = cache_path.clone();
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
            return Ok((bytes, mime));
        }
        let _ = tokio::task::spawn_blocking({
            let p = cache_path.clone();
            move || std::fs::remove_file(p)
        })
        .await;
    }

    let mut current = initial;
    let resp = {
        let mut final_resp = None;
        for hop in 0..=MAX_REMOTE_IMAGE_REDIRECTS {
            let r = client
                .get(current.clone())
                .send()
                .await
                .map_err(|e| RemoteImageError::Upstream(e.to_string()))?;
            if r.status().is_redirection() {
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
            final_resp = Some(r);
            break;
        }
        final_resp.ok_or_else(|| RemoteImageError::Upstream("too many redirects".to_owned()))?
    };

    if !resp.status().is_success() {
        return Err(RemoteImageError::Upstream(format!(
            "remote image returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    let bytes = read_bounded_bytes(resp, MAX_REMOTE_IMAGE_BYTES)
        .await
        .map_err(|e| RemoteImageError::Upstream(e.to_string()))?;
    let mime = sniff_safe_image_mime(&bytes).map_err(|_| RemoteImageError::UnsupportedMedia)?;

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
            return Err(err.into());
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
    pub(crate) next_launch_id: AtomicI64,
    pub(crate) next_search_req_id: AtomicU64,
    pub(crate) active_search_cancels: Arc<Mutex<HashMap<u64, CancellationToken>>>,
    pub(crate) active_stream_cancels: Arc<Mutex<HashMap<i64, CancellationToken>>>,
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
    pub(crate) p2p_active_stream_id: Mutex<Option<String>>,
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
    pub(crate) party_active: AtomicBool,
    pub(crate) party_device_id: Mutex<String>,
    pub(crate) party_cache_state: Mutex<WatchPartyStateDto>,
    // Phase 8: Trackers, WatchProgressEngine & OS Integrations
    pub(crate) trakt_client: Arc<TraktClient>,
    pub(crate) simkl_client: Arc<SimklClient>,
    pub(crate) mdblist_tracker_client: Arc<MdbListClient>,
    pub(crate) pending_trakt_auth: Mutex<Option<TraktDeviceCode>>,
    pub(crate) pending_simkl_auth: Mutex<Option<SimklPinCode>>,
    pub(crate) tracker_last_synced: Mutex<(Option<i64>, Option<i64>, Option<i64>)>,
    pub(crate) media_controls: Arc<OsMediaControls>,
    pub(crate) keep_awake: KeepAwakeManager,
    pub(crate) keep_awake_guard: Mutex<Option<KeepAwakeGuard>>,
    pub(crate) discord_worker: Arc<crate::phase8::DiscordRpcWorker>,
    pub(crate) active_playback_title: Mutex<Option<String>>,
    pub(crate) log_ring: LogRingBuffer,
    pub(crate) sentry_config: Mutex<SentryConfig>,
    pub(crate) profile_switch_mutex: tokio::sync::Mutex<()>,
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
        let rate_limiter = Arc::new(BackendRateLimitCoordinator::new());
        let supabase = SupabaseClient::new(initial_server, Arc::clone(&storage), rate_limiter)?;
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
        let network_status = NetworkStatusService::new(network_probe_config)?;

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

        let asset_http =
            nuvio_core::build_http_client(false, nuvio_core::DEFAULT_REQUEST_TIMEOUT)?;
        let remote_img_http =
            build_ssrf_http_client(false, true, Duration::from_secs(15))?;
        let tmdb_caches = Arc::new(TmdbCaches::new(Some(Arc::clone(&storage))));
        let initial_tmdb = TmdbSettings::load(&storage, active_profile_index).unwrap_or_default();
        let tmdb_http = nuvio_core::build_http_client(true, nuvio_core::DEFAULT_REQUEST_TIMEOUT)?;
        let tmdb_client = Arc::new(TmdbClient::with_http_client(
            tmdb_http,
            tmdb_base_url,
            runtime_config.clone(),
            initial_tmdb,
            Arc::clone(&tmdb_caches),
        ));
        let mdblist_http = Arc::new(MdbListHttpClient::new(mdblist_base_url)?);
        let mdblist_auth = Arc::new(MdbListAuthClient::new(
            Arc::clone(&mdblist_http),
            runtime_config.mdblist_client_id.clone(),
            Some(storage.vault_arc()),
        ));
        let mdblist_ratings = Arc::new(MdbListRatingsService::new(
            Arc::clone(&mdblist_http),
            Some(Arc::clone(&mdblist_auth)),
        ));
        let seriesgraph_client = SeriesGraphClient::new("https://seriesgraph.com")?;
        let seriesgraph_repo = Arc::new(ImdbEpisodeRatingsRepository::new(seriesgraph_client));
        let addon_client = AddonClient::new()?;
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
        let debrid_http =
            nuvio_core::build_http_client(true, nuvio_core::DEFAULT_REQUEST_TIMEOUT)?;

        // Phase 5+6 engines & stores (all lazy-loaded; zero network or spawned binaries at startup).
        let introdb_base = std::env::var("NUVIO_INTRODB_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let simkl_cid = (!runtime_config.simkl_client_id.trim().is_empty())
            .then(|| runtime_config.simkl_client_id.clone());
        let skip_client = Arc::new(SkipProviderClient::new(introdb_base, simkl_cid)?);
        let parental_client = Arc::new(ParentalGuideClient::new()?);
        let trailer_extractor = Arc::new(TrailerExtractor::new()?);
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
        let jellyfin_provider = Arc::new(
            JellyfinProvider::jellyfin(device_id.clone())
                .map_err(|e| AppError::Platform(e.to_string()))?,
        );
        let emby_provider = Arc::new(
            EmbyProvider::emby(device_id.clone())
                .map_err(|e| AppError::Platform(e.to_string()))?,
        );
        let plex_provider = Arc::new(
            PlexProvider::new(device_id.clone()).map_err(|e| AppError::Platform(e.to_string()))?,
        );
        let silo_provider = Arc::new(
            SiloProvider::new(device_id).map_err(|e| AppError::Platform(e.to_string()))?,
        );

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
        let trakt_client = Arc::new(
            TraktClient::new(
                TraktConfig::new(
                    runtime_config.trakt_client_id.clone(),
                    runtime_config.trakt_client_secret.clone(),
                ),
                Arc::clone(&storage),
            )
            .map_err(|e| AppError::Platform(e.to_string()))?,
        );
        let simkl_client = Arc::new(
            SimklClient::new(
                SimklConfig::new(runtime_config.simkl_client_id.clone()),
                Arc::clone(&storage),
            )
            .map_err(|e| AppError::Platform(e.to_string()))?,
        );
        let mdblist_tracker_client = Arc::new(
            MdbListClient::new(MdbListConfig::new(), Arc::clone(&storage))
                .map_err(|e| AppError::Platform(e.to_string()))?,
        );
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
            next_launch_id: AtomicI64::new(1),
            next_search_req_id: AtomicU64::new(1),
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
            p2p_active_stream_id: Mutex::new(None),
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
            party_active: AtomicBool::new(false),
            party_device_id: Mutex::new(party_device_id),
            party_cache_state: Mutex::new(WatchPartyStateDto::inactive()),
            trakt_client,
            simkl_client,
            mdblist_tracker_client,
            pending_trakt_auth: Mutex::new(None),
            pending_simkl_auth: Mutex::new(None),
            tracker_last_synced: Mutex::new((None, None, None)),
            media_controls,
            keep_awake,
            keep_awake_guard: Mutex::new(None),
            discord_worker,
            active_playback_title: Mutex::new(None),
            log_ring,
            sentry_config: Mutex::new(sentry_config),
            profile_switch_mutex: tokio::sync::Mutex::new(()),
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
    ) -> Result<(Vec<u8>, &'static str), RemoteImageError> {
        let dir = self.images_cache_dir();
        fetch_remote_image_with_client(&self.remote_img_http, &dir, target_url, width, false).await
    }

    pub fn member_assets_cache_dir(&self) -> PathBuf {
        self.storage.paths().cache_dir.join("member_assets")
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
        let startup_routing = compute_startup_routing(
            &profiles,
            meta.remember_last_profile_enabled,
            meta.has_ever_selected_profile,
            active_profile_index,
        );
        let member_access = load_member_access_dto_sync(&self.storage, &auth);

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
            active_icon: active_icon.key().to_owned(),
            icons: self.list_app_icons(),
            active_profile_index,
            profiles,
            auth,
            server,
            network_condition,
            remember_last_profile: meta.remember_last_profile_enabled,
            has_ever_selected_profile: meta.has_ever_selected_profile,
            startup_routing,
            member_access,
            signed_out_notice: flags.signed_out_notice,
            pending_deep_links,
            legacy_import,
            using_fallback_vault: self.storage.vault().using_fallback_vault(),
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
        Ok(prefs)
    }

    pub fn get_active_icon(&self) -> AppIconOption {
        let Ok(Some(raw)) = self.storage.get_kv(KV_APP_ICON) else {
            return AppIconOption::Original;
        };
        if let Ok(Value::String(key)) = serde_json::from_str::<Value>(&raw) {
            return AppIconOption::from_key(&key).unwrap_or(AppIconOption::Original);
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
        AppIconOption::from_key(raw.trim()).unwrap_or(AppIconOption::Original)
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
        if let Ok(mut h) = self.home_cache.lock() {
            h.clear();
        }
        if let Ok(mut map) = self.active_search_cancels.lock() {
            for (_, tok) in map.drain() {
                tok.cancel();
            }
        }
        if let Ok(mut map) = self.active_stream_cancels.lock() {
            for (_, tok) in map.drain() {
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
        self.parental_client.clear_cache();
        let _ = self.usenet_unplayable.reload();
        for slot in 1..=6 {
            let _ = self.profile_preload.take(slot);
        }
        self.addon_repo.consent().clear_in_memory();
        if let Ok(mut u) = self.unlocked_profiles.lock() {
            u.clear();
        }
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
    profiles: &[ProfileSummary],
    remember_last_profile: bool,
    has_ever_selected_profile: bool,
    active_profile_index: i64,
) -> RememberedStartupDto {
    if !remember_last_profile || !has_ever_selected_profile {
        return RememberedStartupDto::ChooseProfile;
    }
    let Some(profile) = profiles
        .iter()
        .find(|p| p.profile_index == active_profile_index)
    else {
        return RememberedStartupDto::ChooseProfile;
    };
    if profile.pin_enabled {
        RememberedStartupDto::Unlock {
            profile_index: profile.profile_index,
        }
    } else {
        RememberedStartupDto::Enter {
            profile_index: profile.profile_index,
        }
    }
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
        assert_eq!(boot.active_icon, "original");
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

    #[tokio::test]
    async fn remote_image_fetch_caches_png_blocks_svg_and_rejects_bad_redirects() {
        use std::sync::atomic::AtomicUsize;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let png_bytes: &'static [u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R',
        ];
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
        let test_client = build_ssrf_http_client(true, true, Duration::from_secs(5)).unwrap();

        // Public fetch_remote_image strictly rejects loopback.
        assert!(matches!(
            facade.fetch_remote_image(&format!("{base}/ok.png"), 640).await,
            Err(RemoteImageError::BadRequest(_))
        ));

        // Cache miss -> fetch -> disk .bin write -> cache hit without second HTTP hit.
        let (b1, m1) = fetch_remote_image_with_client(&test_client, &dir, &format!("{base}/ok.png"), 640, true)
            .await
            .unwrap();
        assert_eq!(m1, "image/png");
        assert_eq!(b1, png_bytes);
        let key = remote_image_cache_key(640, &format!("{base}/ok.png"));
        assert!(dir.join(format!("{key}.bin")).is_file());
        let (b2, m2) = fetch_remote_image_with_client(&test_client, &dir, &format!("{base}/ok.png"), 640, true)
            .await
            .unwrap();
        assert_eq!(m2, "image/png");
        assert_eq!(b2, png_bytes);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Rejects SVG payloads with UnsupportedMedia.
        assert!(matches!(
            fetch_remote_image_with_client(&test_client, &dir, &format!("{base}/bad.svg"), 640, true).await,
            Err(RemoteImageError::UnsupportedMedia)
        ));

        // Rejects cross-scheme redirects and redirect loops (>5 hops).
        assert!(matches!(
            fetch_remote_image_with_client(&test_client, &dir, &format!("{base}/cross-scheme"), 640, true).await,
            Err(RemoteImageError::BadRequest(_))
        ));
        assert!(matches!(
            fetch_remote_image_with_client(&test_client, &dir, &format!("{base}/loop/0"), 640, true).await,
            Err(RemoteImageError::Upstream(_))
        ));

        server.abort();
    }
}
