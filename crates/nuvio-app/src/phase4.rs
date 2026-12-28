//! Phase 4 `AppFacade` methods: Addons (7), Plugins (8), Streams (3), and Debrid (6),
//! plus the zero-cycle `PluginStreamProvider` adapter.
//! Zero `tauri::*` imports — shared identically by Stack A and future Stack C.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use nuvio_catalog::tmdb::settings::load_tmdb_api_key;
use nuvio_core::{AppError, AppStorage, redact_sensitive};
use nuvio_plugins::{
    PluginCallArgs, PluginExecutionOptions, PluginRepository, PluginRepositoryItem, PluginRuntime,
    PluginScraper, PluginSettingsField, PluginSettingsViewItem, js_plugin_media_type,
    normalize_plugin_type, plugin_content_id, scraper_secret_vault_key,
};
use nuvio_streams::{
    AddAddonResult, AddonBehaviorHints, AddonManifest, AddonRepository, AddonResource,
    AddonStreamGroup, AutoPlayRequest, AutoPlayTimeout, CloudLibraryFile, CloudLibraryItem,
    CloudLibraryItemType, DebridDeviceTokenResult, DebridProviderAuthMethod,
    DebridProviderCapability, DebridProviders, DebridResolveCache, DebridResolveResult,
    ManagedAddon, PREMIUMIZE_ID, PluginStreamProvider, PremiumizeClient, REAL_DEBRID_ID,
    RealDebridClient, StreamActionKind, StreamAutoPlayMode, StreamAutoPlaySelector,
    StreamAutoPlaySource, StreamBadge, StreamBadgeRules, StreamBehaviorHints,
    StreamClientResolve, StreamDebridCacheStatus, StreamItem, StreamProxyHeaders, StreamSearchKey,
    StreamSubtitle, TORBOX_ID, TorboxClient, builtin_badge_packs, delete_debrid_api_key,
    get_debrid_api_key, normalize_manifest_url, redact_playback_url_for_logs, set_debrid_api_key,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::facade::AppFacade;
use crate::ipc::mask_hint;

// ---- Optional Base-URL Overrides for Mock Debrid Tests ----

#[derive(Debug, Clone, Default)]
pub(crate) struct DebridBaseUrls {
    pub torbox: Option<String>,
    pub premiumize: Option<String>,
    pub real_debrid: Option<String>,
}

// ---- Frozen Phase 4 DTOs ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddonManifestDto {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub logo_url: Option<String>,
    pub background_url: Option<String>,
    pub resources: Vec<AddonResource>,
    pub types: Vec<String>,
    pub id_prefixes: Vec<String>,
    pub catalog_count: usize,
    pub behavior_hints: AddonBehaviorHints,
    pub transport_url: String,
    pub is_tracking_addon: bool,
    pub configure_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedAddonDto {
    pub manifest_url: String,
    pub name: String,
    pub enabled: bool,
    pub sort_order: i64,
    pub manifest: Option<AddonManifestDto>,
    pub is_refreshing: bool,
    pub error_message: Option<String>,
    pub uses_primary_addons: bool,
    pub is_tracking_addon: bool,
    pub has_tracking_consent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddAddonResultDto {
    pub needs_tracking_consent: bool,
    pub manifest_url: String,
    pub manifest: Option<AddonManifestDto>,
    pub tracking_resources: Vec<String>,
    pub addon: Option<ManagedAddonDto>,
    pub addons: Vec<ManagedAddonDto>,
}

pub type PluginRepositoryDto = PluginRepositoryItem;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginScraperDto {
    pub id: String,
    pub repository_url: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub filename: String,
    pub supported_types: Vec<String>,
    pub enabled: bool,
    pub manifest_enabled: bool,
    pub has_settings: bool,
    pub logo: Option<String>,
    pub content_language: Vec<String>,
    pub allow_private_network: bool,
    pub allow_tmdb_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginsStateDto {
    pub repositories: Vec<PluginRepositoryDto>,
    pub scrapers: Vec<PluginScraperDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginSettingsViewItemDto {
    #[serde(flatten)]
    pub inner: PluginSettingsViewItem,
    pub is_password: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginSettingsResponseDto {
    pub scraper_id: String,
    pub scraper_name: String,
    pub items: Vec<PluginSettingsViewItemDto>,
    pub allow_tmdb_key: bool,
    pub allow_private_network: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginSettingsSaveReq {
    pub scraper_id: String,
    pub values: Map<String, Value>,
    pub cleared_secret_keys: Vec<String>,
    pub allow_tmdb_key: Option<bool>,
    pub allow_private_network: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginTestResultDto {
    pub scraper_id: String,
    pub passed: bool,
    pub ok: bool,
    pub duration_ms: u64,
    pub stream_count: usize,
    pub sample_titles: Vec<String>,
    pub error_message: Option<String>,
    pub error: Option<String>,
    pub test_tmdb_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamsOpenReq {
    pub launch_id: Option<i64>,
    pub media_type: String,
    pub content_id: Option<String>,
    pub video_id: String,
    pub title: Option<String>,
    pub tmdb_id: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub backdrop_url: Option<String>,
    pub manual_selection: Option<bool>,
    pub force_refresh: Option<bool>,
    pub auto_play_mode: Option<String>,
    pub auto_play_regex: Option<String>,
    pub auto_play_timeout_secs: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum StreamActionKindDto {
    #[default]
    DirectUrl,
    YouTubeTrailer { yt_id: String },
    ExternalUrl,
    DebridResolve,
    TorrentP2p,
    UsenetNzb,
    MediaServer,
}

impl From<StreamActionKind> for StreamActionKindDto {
    fn from(kind: StreamActionKind) -> Self {
        match kind {
            StreamActionKind::DirectUrl => Self::DirectUrl,
            StreamActionKind::YouTubeTrailer { yt_id } => Self::YouTubeTrailer { yt_id },
            StreamActionKind::ExternalUrl => Self::ExternalUrl,
            StreamActionKind::DebridResolve => Self::DebridResolve,
            StreamActionKind::TorrentP2p => Self::TorrentP2p,
            StreamActionKind::UsenetNzb => Self::UsenetNzb,
            StreamActionKind::MediaServer => Self::MediaServer,
        }
    }
}

impl Serialize for StreamActionKindDto {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            Self::DirectUrl => serializer.serialize_str("DirectUrl"),
            Self::ExternalUrl => serializer.serialize_str("ExternalUrl"),
            Self::DebridResolve => serializer.serialize_str("DebridResolve"),
            Self::TorrentP2p => serializer.serialize_str("TorrentP2p"),
            Self::UsenetNzb => serializer.serialize_str("UsenetNzb"),
            Self::MediaServer => serializer.serialize_str("MediaServer"),
            Self::YouTubeTrailer { yt_id } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("kind", "YouTubeTrailer")?;
                map.serialize_entry("yt_id", yt_id)?;
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for StreamActionKindDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = Value::deserialize(deserializer)?;
        let kind_str = match &val {
            Value::String(s) => s.as_str(),
            Value::Object(map) => map.get("kind").and_then(Value::as_str).unwrap_or(""),
            _ => "",
        };
        Ok(match kind_str {
            "YouTubeTrailer" => Self::YouTubeTrailer {
                yt_id: val
                    .get("yt_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            "ExternalUrl" => Self::ExternalUrl,
            "DebridResolve" => Self::DebridResolve,
            "TorrentP2p" => Self::TorrentP2p,
            "UsenetNzb" => Self::UsenetNzb,
            "MediaServer" => Self::MediaServer,
            _ => Self::DirectUrl,
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamItemDto {
    pub id: String,
    pub name: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub info_hash: Option<String>,
    pub file_idx: Option<usize>,
    pub external_url: Option<String>,
    pub yt_id: Option<String>,
    pub sources: Vec<String>,
    pub source_name: Option<String>,
    pub addon_name: String,
    pub addon_id: String,
    pub addon_logo: Option<String>,
    pub stream_type: Option<String>,
    pub video_size: Option<u64>,
    pub filename: Option<String>,
    pub binge_group: Option<String>,
    pub seeders: Option<i64>,
    pub not_web_ready: bool,
    pub debrid_cache_status: Option<StreamDebridCacheStatus>,
    pub badges: Vec<StreamBadge>,
    pub server_target: Option<String>,
    pub debrid_resolved: bool,
    pub nzb_url: Option<String>,
    pub action_kind: StreamActionKindDto,
    pub has_clear_keys: bool,
    pub request_headers: BTreeMap<String, String>,
    pub debrid_provider_id: Option<String>,
    pub debrid_cached: bool,
    pub client_resolve: Option<StreamClientResolve>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamGroupDto {
    pub addon_name: String,
    pub addon_id: String,
    pub streams: Vec<StreamItemDto>,
    pub is_loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoPlayWinnerDto {
    pub stream: StreamItemDto,
    pub addon_id: String,
    pub countdown_seconds: u32,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BadgePackSummaryDto {
    pub source_url: String,
    pub filter_count: usize,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamsSessionDto {
    pub launch_id: i64,
    pub groups: Vec<StreamGroupDto>,
    pub is_loading: bool,
    pub total_sources: usize,
    pub completed_sources: usize,
    pub auto_play_winner: Option<AutoPlayWinnerDto>,
    pub backdrop_url: Option<String>,
    pub auto_play_mode: String,
    pub badge_packs: Vec<BadgePackSummaryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamsUpdateEventDto {
    pub launch_id: i64,
    pub groups: Vec<StreamGroupDto>,
    pub is_loading: bool,
    pub total_sources: usize,
    pub completed_sources: usize,
    pub auto_play_winner: Option<AutoPlayWinnerDto>,
    pub cancelled: bool,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DebridResolveReq {
    // TS `StreamsResolveDebridReqDto` fields.
    pub launch_id: Option<i64>,
    pub addon_id: Option<String>,
    pub stream: Option<StreamItemDto>,
    // Direct fallback fields.
    pub provider_id: String,
    pub info_hash: Option<String>,
    pub magnet_uri: Option<String>,
    pub file_idx: Option<usize>,
    pub filename: Option<String>,
    pub torrent_name: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub client_resolve: Option<StreamClientResolve>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebridResolveDto {
    pub ok: bool,
    pub status: String,
    pub url: Option<String>,
    pub filename: Option<String>,
    pub video_size: Option<u64>,
    pub headers: BTreeMap<String, String>,
    pub provider_id: String,
    pub cached: bool,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebridProviderStatusDto {
    pub id: String,
    pub display_name: String,
    pub short_name: String,
    pub visible_in_ui: bool,
    pub auth_method: DebridProviderAuthMethod,
    pub capabilities: Vec<DebridProviderCapability>,
    pub connected: bool,
    pub has_key: bool,
    pub secret_hint: Option<String>,
    pub is_preferred: bool,
    pub account_label: Option<String>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebridDeviceAuthDto {
    pub provider_id: String,
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub friendly_verification_url: String,
    pub interval_seconds: u64,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebridDevicePollDto {
    pub status: String,
    pub provider: Option<DebridProviderStatusDto>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudLibraryItemDto {
    pub provider_id: String,
    pub provider_name: String,
    pub id: String,
    pub item_type: CloudLibraryItemType,
    pub name: String,
    pub status: Option<String>,
    pub size_bytes: Option<u64>,
    pub progress_fraction: Option<f32>,
    pub files: Vec<CloudLibraryFile>,
}

// ---- Zero-Cycle `PluginStreamProvider` Adapter ----

pub struct LocalPluginStreamProvider {
    scraper: PluginScraper,
    profile_index: i64,
    storage: Arc<AppStorage>,
    plugins: Arc<PluginRepository>,
    runtime: Arc<PluginRuntime>,
    cancel_token: CancellationToken,
}

impl LocalPluginStreamProvider {
    pub fn new(
        scraper: PluginScraper,
        profile_index: i64,
        storage: Arc<AppStorage>,
        plugins: Arc<PluginRepository>,
        runtime: Arc<PluginRuntime>,
        cancel_token: CancellationToken,
    ) -> Self {
        Self {
            scraper,
            profile_index,
            storage,
            plugins,
            runtime,
            cancel_token,
        }
    }
}

impl PluginStreamProvider for LocalPluginStreamProvider {
    fn provider_id(&self) -> &str {
        &self.scraper.id
    }

    fn provider_name(&self) -> &str {
        &self.scraper.name
    }

    fn fetch_streams<'a>(
        &'a self,
        tmdb_id: &'a str,
        media_type: &'a str,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<StreamItem>, AppError>> + Send + 'a>> {
        Box::pin(async move {
            let norm = normalize_plugin_type(media_type);
            if !self.scraper.supports_type(&norm) {
                return Ok(Vec::new());
            }
            let settings_json = self
                .plugins
                .load_scraper_settings_json_for_runtime(self.profile_index, &self.scraper.id)?;

            // Strictly gate TMDB_API_KEY behind explicit per-scraper `allow_tmdb_key == true`.
            let tmdb_api_key = if self.scraper.allow_tmdb_key {
                let eff = self.plugins.effective_profile_index(self.profile_index)?;
                load_tmdb_api_key(self.storage.vault(), eff)
                    .ok()
                    .filter(|k| !k.trim().is_empty())
            } else {
                None
            };

            let js_type =
                js_plugin_media_type(&norm, &self.scraper.supported_types, season.map(i64::from), episode.map(i64::from));
            let opts = PluginExecutionOptions {
                allow_private_network: self.scraper.allow_private_network,
                allow_tmdb_key: self.scraper.allow_tmdb_key,
                tmdb_api_key,
                cancel_token: Some(self.cancel_token.clone()),
                ..PluginExecutionOptions::default()
            };
            let raw = self
                .runtime
                .execute_plugin(
                    &self.scraper.id,
                    &self.scraper.code,
                    &settings_json,
                    PluginCallArgs {
                        tmdb_id,
                        media_type: js_type,
                        season: season.map(i64::from),
                        episode: episode.map(i64::from),
                    },
                    opts,
                )
                .await?;

            let plugin_addon_id = format!("plugin:{}", self.scraper.id);
            Ok(raw
                .into_iter()
                .map(|r| {
                    let item = r.to_stream_item(
                        &self.scraper,
                        Some(&self.scraper.name),
                        Some(&plugin_addon_id),
                        true,
                    );
                    let request_headers = item
                        .behavior_hints
                        .proxy_headers
                        .map(|h| h.request.into_iter().collect::<BTreeMap<_, _>>())
                        .filter(|m| !m.is_empty());
                    StreamItem {
                        name: Some(item.name),
                        title: Some(r.title),
                        description: item.description,
                        url: (!item.url.trim().is_empty()).then_some(item.url),
                        info_hash: item.info_hash,
                        file_idx: None,
                        external_url: None,
                        yt_id: None,
                        sources: Vec::new(),
                        source_name: Some(item.source_name),
                        addon_name: item.addon_name,
                        addon_id: item.addon_id,
                        addon_logo: item.addon_logo,
                        stream_type: item.stream_type,
                        behavior_hints: StreamBehaviorHints {
                            not_web_ready: item.behavior_hints.not_web_ready,
                            proxy_headers: request_headers.map(|req| StreamProxyHeaders {
                                request: Some(req),
                                response: None,
                            }),
                            clear_keys: item.behavior_hints.clear_keys,
                            ..StreamBehaviorHints::default()
                        },
                        client_resolve: None,
                        debrid_cache_status: None,
                        external_subtitles: item
                            .external_subtitles
                            .into_iter()
                            .map(|s| StreamSubtitle {
                                url: s.url,
                                language: s.language,
                                name: s.name,
                                headers: s.headers,
                            })
                            .collect(),
                        badges: Vec::new(),
                        server_target: None,
                        debrid_resolved: false,
                        nzb_url: None,
                        nzb_servers: Vec::new(),
                        file_must_include: None,
                        published_at: None,
                        usenet_season: None,
                        usenet_episode: None,
                    }
                })
                .collect())
        })
    }
}

// ---- DTO Helpers ----

fn addon_manifest_to_dto(manifest: &AddonManifest) -> AddonManifestDto {
    AddonManifestDto {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        description: manifest.description.clone(),
        version: manifest.version.clone(),
        logo_url: manifest.logo_url.clone(),
        background_url: manifest.background_url.clone(),
        resources: manifest.resources.clone(),
        types: manifest.types.clone(),
        id_prefixes: manifest.id_prefixes.clone(),
        catalog_count: manifest.catalogs.len(),
        behavior_hints: manifest.behavior_hints.clone(),
        transport_url: manifest.transport_url.clone(),
        is_tracking_addon: manifest.is_tracking_addon(),
        configure_url: manifest.configure_url(),
    }
}

fn managed_addon_to_dto(
    addon: &ManagedAddon,
    profile_index: i64,
    addons_repo: &AddonRepository,
) -> ManagedAddonDto {
    let manifest = addon.manifest.as_ref();
    let is_tracking_addon = manifest.is_some_and(AddonManifest::is_tracking_addon);
    let has_tracking_consent =
        manifest.is_some_and(|m| addons_repo.consent().has_consent(profile_index, &m.transport_url));
    let uses_primary_addons = addons_repo
        .is_secondary_using_primary(profile_index)
        .unwrap_or(false);
    ManagedAddonDto {
        manifest_url: addon.manifest_url.clone(),
        name: addon.display_title().to_owned(),
        enabled: addon.enabled,
        sort_order: addon.sort_order,
        manifest: manifest.map(addon_manifest_to_dto),
        is_refreshing: addon.is_refreshing,
        error_message: addon.error_message.clone(),
        uses_primary_addons,
        is_tracking_addon,
        has_tracking_consent,
    }
}

fn manifest_to_pending_dto(manifest: &AddonManifest, uses_primary_addons: bool) -> ManagedAddonDto {
    ManagedAddonDto {
        manifest_url: manifest.transport_url.clone(),
        name: manifest.name.clone(),
        enabled: false,
        sort_order: 0,
        manifest: Some(addon_manifest_to_dto(manifest)),
        is_refreshing: false,
        error_message: None,
        uses_primary_addons,
        is_tracking_addon: true,
        has_tracking_consent: false,
    }
}

fn tracking_resources(manifest: &AddonManifest) -> Vec<String> {
    manifest
        .resources
        .iter()
        .filter(|r| r.name == "player" || r.name == "library")
        .map(|r| r.name.clone())
        .collect()
}

fn scraper_to_dto(s: &PluginScraper) -> PluginScraperDto {
    PluginScraperDto {
        id: s.id.clone(),
        repository_url: s.repository_url.clone(),
        name: s.name.clone(),
        description: s.description.clone(),
        version: s.version.clone(),
        filename: s.filename.clone(),
        supported_types: s.supported_types.clone(),
        enabled: s.enabled,
        manifest_enabled: s.manifest_enabled,
        has_settings: s.has_settings,
        logo: s.logo.clone(),
        content_language: s.content_language.clone(),
        allow_private_network: s.allow_private_network,
        allow_tmdb_key: s.allow_tmdb_key,
    }
}

fn stream_item_to_dto(item: &StreamItem, idx: usize) -> StreamItemDto {
    let request_headers = item
        .behavior_hints
        .proxy_headers
        .as_ref()
        .and_then(|p| p.request.clone())
        .unwrap_or_default();
    let (debrid_provider_id, debrid_cached) = match &item.debrid_cache_status {
        Some(st) => (
            Some(st.provider_id.clone()),
            st.state == nuvio_streams::StreamDebridCacheState::Cached,
        ),
        None => (None, false),
    };
    let id_seed = item
        .info_hash
        .as_deref()
        .or(item.url.as_deref())
        .or(item.yt_id.as_deref())
        .or(item.external_url.as_deref())
        .or(item.filename_or_title())
        .unwrap_or("stream");
    StreamItemDto {
        id: format!("{}:{idx}:{id_seed}", item.addon_id),
        name: item.name.clone(),
        title: item.title.clone(),
        description: item.description.clone(),
        url: item.url.clone(),
        info_hash: item.info_hash.clone(),
        file_idx: item.file_idx,
        external_url: item.external_url.clone(),
        yt_id: item.yt_id.clone(),
        sources: item.sources.clone(),
        source_name: item.source_name.clone(),
        addon_name: item.addon_name.clone(),
        addon_id: item.addon_id.clone(),
        addon_logo: item.addon_logo.clone(),
        stream_type: item.stream_type.clone(),
        video_size: item.behavior_hints.video_size,
        filename: item.behavior_hints.filename.clone(),
        binge_group: item.behavior_hints.binge_group.clone(),
        seeders: None,
        not_web_ready: item.behavior_hints.not_web_ready,
        debrid_cache_status: item.debrid_cache_status.clone(),
        badges: item.badges.clone(),
        server_target: item.server_target.clone(),
        debrid_resolved: item.debrid_resolved,
        nzb_url: item.nzb_url.clone(),
        action_kind: item.action_kind().into(),
        // Never expose raw ClearKeys DRM secrets to UI lists.
        has_clear_keys: item.behavior_hints.clear_keys.is_some(),
        request_headers,
        debrid_provider_id,
        debrid_cached,
        client_resolve: item.client_resolve.clone(),
    }
}

trait StreamItemTitleExt {
    fn filename_or_title(&self) -> Option<&str>;
}

impl StreamItemTitleExt for StreamItem {
    fn filename_or_title(&self) -> Option<&str> {
        self.behavior_hints
            .filename
            .as_deref()
            .or(self.title.as_deref())
            .or(self.name.as_deref())
    }
}

fn stream_group_to_dto(g: &AddonStreamGroup) -> StreamGroupDto {
    StreamGroupDto {
        addon_name: g.addon_name.clone(),
        addon_id: g.addon_id.clone(),
        streams: g
            .streams
            .iter()
            .enumerate()
            .map(|(idx, s)| stream_item_to_dto(s, idx))
            .collect(),
        is_loading: g.is_loading,
        error: g.error.clone(),
    }
}

fn builtin_rules() -> (StreamBadgeRules, Vec<BadgePackSummaryDto>) {
    let packs = builtin_badge_packs();
    let summaries = packs
        .iter()
        .enumerate()
        .map(|(i, p)| BadgePackSummaryDto {
            source_url: p.source_url.clone(),
            filter_count: p.filters.len(),
            is_active: i == 0,
        })
        .collect();
    let rules = StreamBadgeRules { imports: packs }.normalized();
    (rules, summaries)
}

fn cloud_item_to_dto(item: CloudLibraryItem) -> CloudLibraryItemDto {
    CloudLibraryItemDto {
        provider_id: item.provider_id,
        provider_name: item.provider_name,
        id: item.id,
        item_type: item.item_type,
        name: item.name,
        status: item.status,
        size_bytes: item.size_bytes,
        progress_fraction: item.progress_fraction,
        files: item.files,
    }
}

fn cloud_item_type_matches(item_type: CloudLibraryItemType, filter: &str) -> bool {
    match item_type {
        CloudLibraryItemType::Torrent => filter == "torrent",
        CloudLibraryItemType::Usenet => filter == "usenet",
        CloudLibraryItemType::WebDownload => filter == "web_download" || filter == "webdownload",
        CloudLibraryItemType::File => filter == "file",
    }
}

fn auto_play_winner_dto(stream: StreamItem, mode: StreamAutoPlayMode) -> AutoPlayWinnerDto {
    let addon_id = stream.addon_id.clone();
    let reason = match mode {
        StreamAutoPlayMode::RegexMatch => "Matched auto-play regex".to_owned(),
        StreamAutoPlayMode::FirstStream => "Best matching stream".to_owned(),
        StreamAutoPlayMode::Manual => "Selected stream".to_owned(),
    };
    AutoPlayWinnerDto {
        stream: stream_item_to_dto(&stream, 0),
        addon_id,
        countdown_seconds: 5,
        reason,
    }
}

fn parse_auto_play_mode(raw: Option<&str>) -> StreamAutoPlayMode {
    match raw
        .unwrap_or("manual")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "first" | "first_stream" | "firststream" => StreamAutoPlayMode::FirstStream,
        "regex" | "regex_match" | "regexmatch" => StreamAutoPlayMode::RegexMatch,
        _ => StreamAutoPlayMode::Manual,
    }
}

// ---- `AppFacade` Phase 4 Implementation ----

impl AppFacade {
    fn schedule_addons_push(&self, profile_index: i64) {
        if !self.auth_repo.state().is_registered_authenticated() {
            return;
        }
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.state.lock().ok().and_then(|g| g.runtime_handle.clone()));
        if let Some(h) = handle {
            let sync = Arc::clone(&self.sync_manager.services().addons);
            h.spawn(async move {
                let _ = sync.schedule_push(profile_index as i32).await;
            });
        }
    }

    fn schedule_plugins_push(&self, profile_index: i64) {
        if !self.auth_repo.state().is_registered_authenticated() {
            return;
        }
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.state.lock().ok().and_then(|g| g.runtime_handle.clone()));
        if let Some(h) = handle {
            let sync = Arc::clone(&self.sync_manager.services().plugins);
            h.spawn(async move {
                let _ = sync.schedule_push(profile_index as i32).await;
            });
        }
    }

    fn torbox_client(&self) -> TorboxClient {
        match &self.debrid_base_urls.torbox {
            Some(base) => TorboxClient::with_base_url(self.debrid_http.clone(), base.clone()),
            None => TorboxClient::new(self.debrid_http.clone()),
        }
    }

    fn premiumize_client(&self) -> PremiumizeClient {
        let client_id = std::env::var("PREMIUMIZE_CLIENT_ID").unwrap_or_default();
        match &self.debrid_base_urls.premiumize {
            Some(base) => {
                PremiumizeClient::with_base_url(self.debrid_http.clone(), base.clone(), client_id)
            }
            None => PremiumizeClient::new(self.debrid_http.clone(), client_id),
        }
    }

    fn real_debrid_client(&self) -> RealDebridClient {
        match &self.debrid_base_urls.real_debrid {
            Some(base) => RealDebridClient::with_base_url(self.debrid_http.clone(), base.clone()),
            None => RealDebridClient::new(self.debrid_http.clone()),
        }
    }

    fn build_debrid_status(&self, profile_index: i64, provider_id: &str) -> Result<DebridProviderStatusDto, AppError> {
        let provider = DebridProviders::by_id(provider_id).ok_or_else(|| {
            AppError::InvalidArgument(format!("unknown debrid provider: {provider_id}"))
        })?;
        let key_opt = get_debrid_api_key(self.storage.vault(), profile_index, provider.id)?;
        let has_key = key_opt.as_deref().is_some_and(|k| !k.trim().is_empty());
        let secret_hint = key_opt.as_deref().and_then(mask_hint);
        let account_label = has_key.then(|| match provider.auth_method {
            DebridProviderAuthMethod::ApiKey => format!("{} API Key", provider.display_name),
            DebridProviderAuthMethod::DeviceCode => format!("{} Connected", provider.display_name),
        });
        Ok(DebridProviderStatusDto {
            id: provider.id.to_owned(),
            display_name: provider.display_name.to_owned(),
            short_name: provider.short_name.to_owned(),
            // Hide Real-Debrid unless already configured.
            visible_in_ui: provider.visible_in_ui || has_key,
            auth_method: provider.auth_method,
            capabilities: provider.capabilities.to_vec(),
            connected: has_key,
            has_key,
            secret_hint,
            is_preferred: provider.id == TORBOX_ID,
            account_label,
            expires_at: None,
        })
    }

    fn debrid_config_fingerprint(&self, profile_index: i64) -> String {
        let mut parts = Vec::new();
        for p in DebridProviders::all() {
            let has = get_debrid_api_key(self.storage.vault(), profile_index, p.id)
                .ok()
                .flatten()
                .is_some_and(|k| !k.trim().is_empty());
            if has {
                parts.push(p.id);
            }
        }
        parts.join(",")
    }

    // ---- 7 Addon Commands ----

    pub fn addons_list(&self) -> Result<Vec<ManagedAddonDto>, AppError> {
        let profile_index = self.active_profile_index();
        Ok(self
            .addon_repo
            .list(profile_index)?
            .iter()
            .map(|a| managed_addon_to_dto(a, profile_index, &self.addon_repo))
            .collect())
    }

    pub async fn addons_add(&self, manifest_url: &str) -> Result<AddAddonResultDto, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.addon_repo.effective_profile_index(profile_index)?;
        match self.addon_repo.add(profile_index, manifest_url).await? {
            AddAddonResult::Success(manifest) => {
                self.invalidate_cw_enrichment_cache();
                self.invalidate_home_cache();
                self.schedule_addons_push(eff);
                let addons = self.addons_list()?;
                let addon = addons
                    .iter()
                    .find(|a| a.manifest_url == manifest.transport_url)
                    .cloned();
                Ok(AddAddonResultDto {
                    needs_tracking_consent: false,
                    manifest_url: manifest.transport_url.clone(),
                    manifest: Some(addon_manifest_to_dto(&manifest)),
                    tracking_resources: Vec::new(),
                    addon,
                    addons,
                })
            }
            AddAddonResult::TrackingConsentRequired(manifest) => {
                let resources = tracking_resources(&manifest);
                let manifest_dto = addon_manifest_to_dto(&manifest);
                let url = manifest.transport_url.clone();
                if let Ok(mut pending) = self.pending_tracking_addons.lock() {
                    pending.insert((eff, url.clone()), manifest);
                }
                let addons = self.addons_list()?;
                Ok(AddAddonResultDto {
                    needs_tracking_consent: true,
                    manifest_url: url,
                    manifest: Some(manifest_dto),
                    tracking_resources: resources,
                    addon: None,
                    addons,
                })
            }
        }
    }

    pub async fn addons_confirm_tracking(
        &self,
        manifest_url: &str,
        granted: bool,
    ) -> Result<ManagedAddonDto, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.addon_repo.effective_profile_index(profile_index)?;
        let normalized = normalize_manifest_url(manifest_url)?;
        let cached = self
            .pending_tracking_addons
            .lock()
            .ok()
            .and_then(|mut m| m.remove(&(eff, normalized.clone())));
        let manifest = match cached {
            Some(m) => m,
            None => self.addon_client.fetch_manifest(&normalized, false).await?,
        };
        if !granted {
            let uses_primary = self
                .addon_repo
                .is_secondary_using_primary(profile_index)
                .unwrap_or(false);
            return Ok(manifest_to_pending_dto(&manifest, uses_primary));
        }
        self.addon_repo
            .install_with_tracking_consent(profile_index, &manifest)?;
        self.invalidate_cw_enrichment_cache();
        self.invalidate_home_cache();
        self.schedule_addons_push(eff);
        let found = self
            .addon_repo
            .list(profile_index)?
            .into_iter()
            .find(|a| a.manifest_url == manifest.transport_url)
            .ok_or_else(|| AppError::Platform("tracking addon missing after install".to_owned()))?;
        Ok(managed_addon_to_dto(&found, profile_index, &self.addon_repo))
    }

    pub fn addons_remove(&self, manifest_url: &str) -> Result<Vec<ManagedAddonDto>, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.addon_repo.effective_profile_index(profile_index)?;
        let _ = self.addon_repo.remove(profile_index, manifest_url)?;
        self.invalidate_cw_enrichment_cache();
        self.invalidate_home_cache();
        self.schedule_addons_push(eff);
        self.addons_list()
    }

    pub fn addons_set_enabled(
        &self,
        manifest_url: &str,
        enabled: bool,
    ) -> Result<Vec<ManagedAddonDto>, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.addon_repo.effective_profile_index(profile_index)?;
        self.addon_repo.set_enabled(profile_index, manifest_url, enabled)?;
        self.invalidate_cw_enrichment_cache();
        self.invalidate_home_cache();
        self.schedule_addons_push(eff);
        self.addons_list()
    }

    pub fn addons_reorder(&self, ordered_urls: Vec<String>) -> Result<Vec<ManagedAddonDto>, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.addon_repo.effective_profile_index(profile_index)?;
        let _ = self.addon_repo.list(profile_index)?;
        // Enforce primary-addon guard using existing repository API.
        if self.addon_repo.is_secondary_using_primary(profile_index)? {
            return Err(AppError::InvalidArgument(
                "profile_primary_addons_required: secondary profile uses primary addons".to_owned(),
            ));
        }
        self.storage.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            for (idx, url) in ordered_urls.iter().enumerate() {
                let norm = normalize_manifest_url(url).unwrap_or_else(|_| url.clone());
                tx.execute(
                    "UPDATE addons SET sort_order = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                    (idx as i64, eff, &norm),
                )?;
            }
            tx.commit()?;
            Ok(())
        })?;
        self.invalidate_cw_enrichment_cache();
        self.invalidate_home_cache();
        self.schedule_addons_push(eff);
        self.addons_list()
    }

    pub async fn addons_refresh(
        &self,
        manifest_url: Option<&str>,
    ) -> Result<Vec<ManagedAddonDto>, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.addon_repo.effective_profile_index(profile_index)?;
        if let Some(url) = manifest_url.filter(|s| !s.trim().is_empty()) {
            let _ = self.addon_repo.refresh(profile_index, url, true).await?;
        } else {
            let _ = self.addon_repo.refresh_all(profile_index).await?;
        }
        self.invalidate_cw_enrichment_cache();
        self.invalidate_home_cache();
        self.schedule_addons_push(eff);
        self.addons_list()
    }

    // ---- 8 Plugin Commands ----

    pub fn plugins_list(&self) -> Result<PluginsStateDto, AppError> {
        let profile_index = self.active_profile_index();
        let repositories = self.plugin_repo.list_repositories(profile_index)?;
        let scrapers = self
            .plugin_repo
            .list_scrapers(profile_index)?
            .iter()
            .map(scraper_to_dto)
            .collect();
        Ok(PluginsStateDto {
            repositories,
            scrapers,
        })
    }

    pub async fn plugins_add_repo(&self, manifest_url: &str) -> Result<PluginsStateDto, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.plugin_repo.effective_profile_index(profile_index)?;
        let _ = self
            .plugin_repo
            .add_repository(profile_index, manifest_url, false)
            .await?;
        self.schedule_plugins_push(eff);
        self.plugins_list()
    }

    pub fn plugins_remove_repo(&self, manifest_url: &str) -> Result<PluginsStateDto, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.plugin_repo.effective_profile_index(profile_index)?;
        let _ = self
            .plugin_repo
            .remove_repository(profile_index, manifest_url)?;
        self.schedule_plugins_push(eff);
        self.plugins_list()
    }

    pub async fn plugins_refresh(
        &self,
        manifest_url: Option<&str>,
    ) -> Result<PluginsStateDto, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.plugin_repo.effective_profile_index(profile_index)?;
        if let Some(url) = manifest_url.filter(|s| !s.trim().is_empty()) {
            let _ = self
                .plugin_repo
                .refresh_repository(profile_index, url, false)
                .await?;
        } else {
            let repos = self.plugin_repo.list_repositories(profile_index)?;
            for repo in repos {
                let _ = self
                    .plugin_repo
                    .refresh_repository(profile_index, &repo.manifest_url, false)
                    .await;
            }
        }
        self.schedule_plugins_push(eff);
        self.plugins_list()
    }

    pub fn plugins_set_scraper_enabled(
        &self,
        scraper_id: &str,
        enabled: bool,
    ) -> Result<PluginsStateDto, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.plugin_repo.effective_profile_index(profile_index)?;
        self.plugin_repo
            .toggle_scraper(profile_index, scraper_id, enabled)?;
        self.schedule_plugins_push(eff);
        self.plugins_list()
    }

    async fn resolve_scraper_layout(&self, scraper: &PluginScraper) -> Vec<PluginSettingsField> {
        if let Some(ref schema) = scraper.settings_schema
            && !schema.is_empty()
        {
            return schema.clone();
        }
        if !scraper.has_settings {
            return Vec::new();
        }
        let opts = PluginExecutionOptions {
            allow_private_network: scraper.allow_private_network,
            allow_tmdb_key: false,
            tmdb_api_key: None,
            respect_search_pause: false,
            ..PluginExecutionOptions::default()
        };
        self.plugin_runtime
            .get_plugin_settings_layout(&scraper.id, &scraper.code, opts)
            .await
            .unwrap_or_default()
    }

    pub async fn plugins_get_settings(
        &self,
        scraper_id: &str,
    ) -> Result<PluginSettingsResponseDto, AppError> {
        let profile_index = self.active_profile_index();
        let scraper = self
            .plugin_repo
            .get_scraper(profile_index, scraper_id)?
            .ok_or_else(|| AppError::NotFound(format!("plugin scraper not found: {scraper_id}")))?;
        let layout = self.resolve_scraper_layout(&scraper).await;
        let items: Vec<PluginSettingsViewItemDto> = self
            .plugin_repo
            .load_scraper_settings_for_ui(profile_index, scraper_id, &layout)?
            .into_iter()
            .map(|mut item| {
                let is_password = item.field.is_password;
                if is_password {
                    item.value = None;
                }
                PluginSettingsViewItemDto {
                    inner: item,
                    is_password,
                }
            })
            .collect();
        Ok(PluginSettingsResponseDto {
            scraper_id: scraper.id,
            scraper_name: scraper.name,
            items,
            allow_tmdb_key: scraper.allow_tmdb_key,
            allow_private_network: scraper.allow_private_network,
        })
    }

    pub async fn plugins_save_settings(
        &self,
        req: PluginSettingsSaveReq,
    ) -> Result<PluginSettingsResponseDto, AppError> {
        let profile_index = self.active_profile_index();
        let eff = self.plugin_repo.effective_profile_index(profile_index)?;
        let scraper = self
            .plugin_repo
            .get_scraper(profile_index, &req.scraper_id)?
            .ok_or_else(|| {
                AppError::NotFound(format!("plugin scraper not found: {}", req.scraper_id))
            })?;
        let layout = self.resolve_scraper_layout(&scraper).await;
        if req.allow_tmdb_key.is_some() || req.allow_private_network.is_some() {
            self.plugin_repo.set_scraper_permissions(
                profile_index,
                &req.scraper_id,
                req.allow_private_network.unwrap_or(scraper.allow_private_network),
                req.allow_tmdb_key.unwrap_or(scraper.allow_tmdb_key),
            )?;
        }
        self.plugin_repo
            .save_scraper_settings(profile_index, &req.scraper_id, &layout, &req.values)?;
        if !req.cleared_secret_keys.is_empty() {
            let vault = self.storage.vault();
            for key in &req.cleared_secret_keys {
                let trimmed = key.trim();
                if !trimmed.is_empty() {
                    let vault_key = scraper_secret_vault_key(eff, &req.scraper_id, trimmed);
                    vault.delete_secret(&vault_key)?;
                }
            }
        }
        self.schedule_plugins_push(eff);
        self.plugins_get_settings(&req.scraper_id).await
    }

    pub async fn plugins_test_scraper(
        &self,
        scraper_id: &str,
    ) -> Result<PluginTestResultDto, AppError> {
        let profile_index = self.active_profile_index();
        let scraper = self
            .plugin_repo
            .get_scraper(profile_index, scraper_id)?
            .ok_or_else(|| AppError::NotFound(format!("plugin scraper not found: {scraper_id}")))?;
        let settings_json = self
            .plugin_repo
            .load_scraper_settings_json_for_runtime(profile_index, scraper_id)?;
        let tmdb_api_key = if scraper.allow_tmdb_key {
            let eff = self.plugin_repo.effective_profile_index(profile_index)?;
            load_tmdb_api_key(self.storage.vault(), eff)
                .ok()
                .filter(|k| !k.trim().is_empty())
        } else {
            None
        };
        let opts = PluginExecutionOptions {
            allow_private_network: scraper.allow_private_network,
            allow_tmdb_key: scraper.allow_tmdb_key,
            tmdb_api_key,
            respect_search_pause: false,
            ..PluginExecutionOptions::default()
        };
        let started = Instant::now();
        let test_tmdb_id = "603".to_owned();
        match self
            .plugin_runtime
            .test_scraper(&scraper, &settings_json, opts)
            .await
        {
            Ok(results) => {
                let sample_titles = results
                    .iter()
                    .take(5)
                    .map(|r| r.title.clone())
                    .collect();
                Ok(PluginTestResultDto {
                    scraper_id: scraper.id,
                    passed: true,
                    ok: true,
                    duration_ms: started.elapsed().as_millis() as u64,
                    stream_count: results.len(),
                    sample_titles,
                    error_message: None,
                    error: None,
                    test_tmdb_id,
                })
            }
            Err(err) => {
                let msg = redact_sensitive(&err.to_string());
                Ok(PluginTestResultDto {
                    scraper_id: scraper.id,
                    passed: false,
                    ok: false,
                    duration_ms: started.elapsed().as_millis() as u64,
                    stream_count: 0,
                    sample_titles: Vec::new(),
                    error_message: Some(msg.clone()),
                    error: Some(msg),
                    test_tmdb_id,
                })
            }
        }
    }

    // ---- 3 Stream Commands ----

    pub async fn streams_open<F>(
        &self,
        req: StreamsOpenReq,
        on_update: F,
    ) -> Result<StreamsSessionDto, AppError>
    where
        F: Fn(StreamsUpdateEventDto) + Send + Sync + 'static,
    {
        let profile_index = self.active_profile_index();
        let launch_id = match req.launch_id {
            Some(id) if id > 0 => {
                let _ = self.next_launch_id.fetch_max(id.saturating_add(1), Ordering::Relaxed);
                id
            }
            _ => self.next_launch_id.fetch_add(1, Ordering::Relaxed),
        };
        let cancel_token = CancellationToken::new();
        if let Ok(mut map) = self.active_stream_cancels.lock()
            && let Some(prev) = map.insert(launch_id, cancel_token.clone())
        {
            prev.cancel();
        }

        let _ = self.addon_repo.hydrate_missing_manifests(profile_index).await;
        let addons = self.addon_repo.list(profile_index)?;
        let active_addons: Vec<ManagedAddon> =
            addons.into_iter().filter(ManagedAddon::is_active).collect();
        let plugins: Vec<PluginScraper> = self
            .plugin_repo
            .list_scrapers(profile_index)?
            .into_iter()
            .filter(|s| s.enabled && s.supports_type(&req.media_type))
            .collect();
        let video_id = if req.video_id.trim().is_empty() {
            req.content_id.clone().unwrap_or_default()
        } else {
            req.video_id.clone()
        };
        let is_server_video = video_id.trim().starts_with("srv1:");
        let addon_sources: Vec<ManagedAddon> = if is_server_video {
            Vec::new()
        } else {
            active_addons
                .iter()
                .filter(|a| {
                    a.manifest
                        .as_ref()
                        .is_some_and(|m| m.supports_resource("stream", &req.media_type, &video_id))
                })
                .cloned()
                .collect()
        };
        let plugin_sources: Vec<PluginScraper> = if is_server_video {
            Vec::new()
        } else {
            plugins
        };
        let total_sources = addon_sources.len() + plugin_sources.len();

        let debrid_fp = self.debrid_config_fingerprint(profile_index);
        let (season, episode) = parse_season_episode_from_video_id(&video_id, req.season, req.episode);
        let source_key = {
            let mut parts: Vec<String> = active_addons
                .iter()
                .map(|a| format!("addon:{}", a.manifest_url))
                .collect();
            for p in &plugin_sources {
                parts.push(format!("plugin:{}", p.id));
            }
            parts.push(format!(
                "media:{}:{}:{:?}:{:?}",
                req.media_type, video_id, season, episode
            ));
            parts.push(format!("debrid:{debrid_fp}"));
            parts.join("|")
        };
        let session_key = StreamSearchKey {
            profile_index,
            source_key,
        };
        let (badge_rules, badge_packs) = builtin_rules();
        let force_refresh = req.force_refresh.unwrap_or(false);
        let manual_selection = req.manual_selection.unwrap_or(false);
        let cached_raw = if !force_refresh {
            self.stream_sessions.get(&session_key)
        } else {
            None
        };
        let cached_groups: Vec<StreamGroupDto> = cached_raw
            .as_deref()
            .map(|g| {
                self.badge_presentation
                    .apply(g, &badge_rules)
                    .iter()
                    .map(stream_group_to_dto)
                    .collect()
            })
            .unwrap_or_default();

        let auto_play_mode_enum = parse_auto_play_mode(req.auto_play_mode.as_deref());
        let auto_play_mode_str = match auto_play_mode_enum {
            StreamAutoPlayMode::Manual => "manual",
            StreamAutoPlayMode::FirstStream => "first_stream",
            StreamAutoPlayMode::RegexMatch => "regex_match",
        }
        .to_owned();

        let installed_order: Vec<String> = active_addons
            .iter()
            .map(|a| a.display_title().to_owned())
            .collect();
        let installed_names: HashSet<String> = installed_order.iter().cloned().collect();
        let active_cancels = Arc::clone(&self.active_stream_cancels);
        let sessions = Arc::clone(&self.stream_sessions);
        let badge_pres = Arc::clone(&self.badge_presentation);
        let client = self.addon_client.clone();
        let storage = Arc::clone(&self.storage);
        let plugin_repo = Arc::clone(&self.plugin_repo);
        let plugin_runtime = Arc::clone(&self.plugin_runtime);
        let tmdb_id = resolve_plugin_tmdb_id(
            req.tmdb_id.as_deref(),
            req.content_id.as_deref(),
            &video_id,
            season,
            episode,
        );
        let media_type = req.media_type.clone();
        let regex_pattern = req.auto_play_regex.clone().unwrap_or_default();
        let timeout_secs = req.auto_play_timeout_secs.unwrap_or(3);
        let debrid_enabled = !debrid_fp.is_empty();
        let on_update = Arc::new(on_update);
        let backdrop_url = req.backdrop_url.clone();

        if cached_raw.is_some() {
            let winner = if manual_selection {
                None
            } else {
                cached_raw.as_ref().and_then(|groups| {
                    let flat: Vec<StreamItem> =
                        groups.iter().flat_map(|g| g.streams.clone()).collect();
                    let ap_req = AutoPlayRequest {
                        mode: auto_play_mode_enum,
                        regex_pattern: &regex_pattern,
                        source: StreamAutoPlaySource::AllSources,
                        installed_addon_names: &installed_names,
                        selected_addons: &HashSet::new(),
                        selected_plugins: &HashSet::new(),
                        preferred_binge_group: None,
                        prefer_binge_group_in_selection: true,
                        binge_group_only: false,
                        debrid_enabled,
                        active_resolver_provider_id: None,
                        p2p_enabled: false,
                        usenet_supported: false,
                        timeout: AutoPlayTimeout::Seconds(timeout_secs),
                        timeout_elapsed: false,
                    };
                    StreamAutoPlaySelector::select(&flat, &ap_req)
                        .map(|s| auto_play_winner_dto(s, auto_play_mode_enum))
                })
            };
            if let Ok(mut map) = active_cancels.lock()
                && !cancel_token.is_cancelled()
            {
                map.remove(&launch_id);
            }
            let completed_sources = cached_groups.len();
            on_update(StreamsUpdateEventDto {
                launch_id,
                groups: cached_groups.clone(),
                is_loading: false,
                total_sources: completed_sources,
                completed_sources,
                auto_play_winner: winner.clone(),
                cancelled: false,
                done: true,
                error: None,
            });
            return Ok(StreamsSessionDto {
                launch_id,
                groups: cached_groups,
                is_loading: false,
                total_sources: completed_sources,
                completed_sources,
                auto_play_winner: winner,
                backdrop_url,
                auto_play_mode: auto_play_mode_str,
                badge_packs,
            });
        }

        tokio::spawn(async move {
            let mut join_set = JoinSet::new();

            for addon in addon_sources {
                let Some(manifest) = addon.manifest.clone() else {
                    continue;
                };
                let c = client.clone();
                let name = addon.display_title().to_owned();
                let id = format!("addon:{}", manifest.id);
                let mtype = media_type.clone();
                let vid = video_id.clone();
                let tok = cancel_token.clone();
                join_set.spawn(async move {
                    tokio::select! {
                        _ = tok.cancelled() => None,
                        res = c.fetch_streams(&manifest, &name, &id, &mtype, &vid, force_refresh) => {
                            Some(match res {
                                Ok(streams) => AddonStreamGroup {
                                    addon_name: name,
                                    addon_id: id,
                                    streams,
                                    is_loading: false,
                                    error: None,
                                },
                                Err(e) => AddonStreamGroup {
                                    addon_name: name,
                                    addon_id: id,
                                    streams: Vec::new(),
                                    is_loading: false,
                                    error: Some(redact_sensitive(&e.to_string())),
                                },
                            })
                        }
                    }
                });
            }

            for scraper in plugin_sources {
                let provider = LocalPluginStreamProvider::new(
                    scraper,
                    profile_index,
                    Arc::clone(&storage),
                    Arc::clone(&plugin_repo),
                    Arc::clone(&plugin_runtime),
                    cancel_token.clone(),
                );
                let tmdb = tmdb_id.clone();
                let mtype = media_type.clone();
                let tok = cancel_token.clone();
                join_set.spawn(async move {
                    let addon_id = format!("plugin:{}", provider.provider_id());
                    let addon_name = provider.provider_name().to_owned();
                    tokio::select! {
                        _ = tok.cancelled() => None,
                        res = provider.fetch_streams(&tmdb, &mtype, season, episode) => {
                            Some(match res {
                                Ok(streams) => AddonStreamGroup {
                                    addon_name,
                                    addon_id,
                                    streams,
                                    is_loading: false,
                                    error: None,
                                },
                                Err(e) => AddonStreamGroup {
                                    addon_name,
                                    addon_id,
                                    streams: Vec::new(),
                                    is_loading: false,
                                    error: Some(redact_sensitive(&e.to_string())),
                                },
                            })
                        }
                    }
                });
            }

            let mut collected_groups = Vec::new();
            let mut dto_groups = Vec::new();
            let mut completed_sources = 0usize;
            while let Some(res) = join_set.join_next().await {
                if cancel_token.is_cancelled() {
                    break;
                }
                if let Ok(Some(group)) = res {
                    completed_sources += 1;
                    let badged = badge_pres
                        .apply(&[group], &badge_rules)
                        .into_iter()
                        .next()
                        .expect("single group returned");
                    for s in &badged.streams {
                        tracing::debug!(
                            launch_id,
                            summary = %s.redacted_for_logs(),
                            "stream candidate received"
                        );
                    }
                    let dto = stream_group_to_dto(&badged);
                    collected_groups.push(badged);
                    dto_groups.push(dto);
                    on_update(StreamsUpdateEventDto {
                        launch_id,
                        groups: dto_groups.clone(),
                        is_loading: completed_sources < total_sources,
                        total_sources,
                        completed_sources,
                        auto_play_winner: None,
                        cancelled: false,
                        done: false,
                        error: None,
                    });
                }
            }

            if cancel_token.is_cancelled() {
                on_update(StreamsUpdateEventDto {
                    launch_id,
                    groups: dto_groups,
                    is_loading: false,
                    total_sources,
                    completed_sources,
                    auto_play_winner: None,
                    cancelled: true,
                    done: true,
                    error: None,
                });
            } else {
                let ordered = StreamAutoPlaySelector::order_addon_streams(
                    &collected_groups,
                    &installed_order,
                    &HashSet::new(),
                );
                sessions.put(session_key, ordered.clone());
                let ordered_dtos: Vec<StreamGroupDto> =
                    ordered.iter().map(stream_group_to_dto).collect();
                let winner = if manual_selection {
                    None
                } else {
                    let flat: Vec<StreamItem> =
                        ordered.iter().flat_map(|g| g.streams.clone()).collect();
                    let ap_req = AutoPlayRequest {
                        mode: auto_play_mode_enum,
                        regex_pattern: &regex_pattern,
                        source: StreamAutoPlaySource::AllSources,
                        installed_addon_names: &installed_names,
                        selected_addons: &HashSet::new(),
                        selected_plugins: &HashSet::new(),
                        preferred_binge_group: None,
                        prefer_binge_group_in_selection: true,
                        binge_group_only: false,
                        debrid_enabled,
                        active_resolver_provider_id: None,
                        p2p_enabled: false,
                        usenet_supported: false,
                        timeout: AutoPlayTimeout::Seconds(timeout_secs),
                        timeout_elapsed: false,
                    };
                    StreamAutoPlaySelector::select(&flat, &ap_req)
                        .map(|s| auto_play_winner_dto(s, auto_play_mode_enum))
                };
                on_update(StreamsUpdateEventDto {
                    launch_id,
                    groups: ordered_dtos,
                    is_loading: false,
                    total_sources,
                    completed_sources,
                    auto_play_winner: winner,
                    cancelled: false,
                    done: true,
                    error: None,
                });
            }

            if let Ok(mut map) = active_cancels.lock()
                && !cancel_token.is_cancelled()
            {
                map.remove(&launch_id);
            }
        });

        Ok(StreamsSessionDto {
            launch_id,
            groups: cached_groups,
            is_loading: total_sources > 0,
            total_sources,
            completed_sources: 0,
            auto_play_winner: None,
            backdrop_url,
            auto_play_mode: auto_play_mode_str,
            badge_packs,
        })
    }

    pub fn streams_cancel(&self, launch_id: i64) -> Result<(), AppError> {
        if let Ok(mut map) = self.active_stream_cancels.lock()
            && let Some(tok) = map.remove(&launch_id)
        {
            tok.cancel();
        }
        Ok(())
    }

    pub async fn streams_resolve_debrid(
        &self,
        req: DebridResolveReq,
    ) -> Result<DebridResolveDto, AppError> {
        let profile_index = self.active_profile_index();
        let stream_dto = req.stream.as_ref();
        let raw_provider_id = if !req.provider_id.trim().is_empty() {
            req.provider_id.trim().to_owned()
        } else {
            stream_dto
                .and_then(|s| {
                    s.client_resolve
                        .as_ref()
                        .and_then(|r| r.service.clone())
                        .or_else(|| s.debrid_cache_status.as_ref().map(|c| c.provider_id.clone()))
                        .or_else(|| s.debrid_provider_id.clone())
                })
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    DebridProviders::all().iter().find_map(|p| {
                        get_debrid_api_key(self.storage.vault(), profile_index, p.id)
                            .ok()
                            .flatten()
                            .filter(|k| !k.trim().is_empty())
                            .map(|_| p.id.to_owned())
                    })
                })
                .unwrap_or_else(|| TORBOX_ID.to_owned())
        };
        let provider = DebridProviders::by_id(&raw_provider_id).ok_or_else(|| {
            AppError::InvalidArgument(format!("unknown debrid provider: {raw_provider_id}"))
        })?;
        let Some(api_key) = get_debrid_api_key(self.storage.vault(), profile_index, provider.id)?
            .filter(|k| !k.trim().is_empty())
        else {
            return Ok(DebridResolveDto {
                ok: false,
                status: "missing_api_key".to_owned(),
                url: None,
                filename: None,
                video_size: None,
                headers: BTreeMap::new(),
                provider_id: provider.id.to_owned(),
                cached: false,
                error_message: Some(format!("{} is not connected", provider.display_name)),
            });
        };

        let info_hash = req
            .info_hash
            .clone()
            .or_else(|| stream_dto.and_then(|s| s.info_hash.clone()));
        let file_idx = req.file_idx.or_else(|| stream_dto.and_then(|s| s.file_idx));
        let filename = req
            .filename
            .clone()
            .or_else(|| stream_dto.and_then(|s| s.filename.clone()));
        let sources = stream_dto.map(|s| s.sources.clone()).unwrap_or_default();
        let resolve = req
            .client_resolve
            .clone()
            .or_else(|| stream_dto.and_then(|s| s.client_resolve.clone()))
            .unwrap_or_else(|| StreamClientResolve {
                resolve_type: Some("debrid".to_owned()),
                info_hash: info_hash.clone(),
                file_idx,
                magnet_uri: req.magnet_uri.clone(),
                sources,
                filename: filename.clone(),
                torrent_name: req.torrent_name.clone(),
                season: req.season,
                episode: req.episode,
                service: Some(provider.id.to_owned()),
                is_cached: Some(true),
                ..StreamClientResolve::default()
            });

        let mut stream = StreamItem::minimal(provider.display_name, format!("debrid:{}", provider.id));
        stream.info_hash = info_hash.or_else(|| resolve.info_hash.clone());
        stream.file_idx = file_idx.or(resolve.file_idx);
        stream.behavior_hints.filename = filename.or_else(|| resolve.filename.clone());
        stream.client_resolve = Some(resolve);

        let cache_key =
            DebridResolveCache::build_key(provider.id, &api_key, &stream, req.season, req.episode);
        if let Some(ref key) = cache_key
            && let Ok(cache) = self.debrid_resolve_cache.lock()
            && let Some(DebridResolveResult::Success {
                url,
                filename,
                video_size,
            }) = cache.get(key)
        {
            tracing::debug!(
                provider = provider.id,
                url = %redact_playback_url_for_logs(&url),
                "debrid resolve cache hit"
            );
            return Ok(DebridResolveDto {
                ok: true,
                status: "success".to_owned(),
                url: Some(url),
                filename,
                video_size,
                headers: BTreeMap::new(),
                provider_id: provider.id.to_owned(),
                cached: true,
                error_message: None,
            });
        }

        let res = match provider.id {
            TORBOX_ID => {
                self.torbox_client()
                    .resolve_client_stream(&stream, &api_key, req.season, req.episode)
                    .await
            }
            PREMIUMIZE_ID => {
                self.premiumize_client()
                    .resolve_client_stream(&stream, &api_key, req.season, req.episode)
                    .await
            }
            REAL_DEBRID_ID => {
                self.real_debrid_client()
                    .resolve_client_stream(&stream, &api_key, req.season, req.episode)
                    .await
            }
            _ => DebridResolveResult::Error,
        };

        match res {
            DebridResolveResult::Success {
                url,
                filename,
                video_size,
            } => {
                if let Some(key) = cache_key
                    && let Ok(cache) = self.debrid_resolve_cache.lock()
                {
                    cache.put(
                        key,
                        DebridResolveResult::Success {
                            url: url.clone(),
                            filename: filename.clone(),
                            video_size,
                        },
                    );
                }
                tracing::debug!(
                    provider = provider.id,
                    url = %redact_playback_url_for_logs(&url),
                    "debrid stream resolved"
                );
                Ok(DebridResolveDto {
                    ok: true,
                    status: "success".to_owned(),
                    url: Some(url),
                    filename,
                    video_size,
                    headers: BTreeMap::new(),
                    provider_id: provider.id.to_owned(),
                    cached: false,
                    error_message: None,
                })
            }
            DebridResolveResult::MissingApiKey => Ok(DebridResolveDto {
                ok: false,
                status: "missing_api_key".to_owned(),
                url: None,
                filename: None,
                video_size: None,
                headers: BTreeMap::new(),
                provider_id: provider.id.to_owned(),
                cached: false,
                error_message: Some(format!("{} API key missing", provider.display_name)),
            }),
            DebridResolveResult::NotCached => Ok(DebridResolveDto {
                ok: false,
                status: "not_cached".to_owned(),
                url: None,
                filename: None,
                video_size: None,
                headers: BTreeMap::new(),
                provider_id: provider.id.to_owned(),
                cached: false,
                error_message: Some("Stream is not cached on debrid provider".to_owned()),
            }),
            DebridResolveResult::Stale => Ok(DebridResolveDto {
                ok: false,
                status: "stale".to_owned(),
                url: None,
                filename: None,
                video_size: None,
                headers: BTreeMap::new(),
                provider_id: provider.id.to_owned(),
                cached: false,
                error_message: Some("Stream link expired or unavailable".to_owned()),
            }),
            DebridResolveResult::Error => Ok(DebridResolveDto {
                ok: false,
                status: "error".to_owned(),
                url: None,
                filename: None,
                video_size: None,
                headers: BTreeMap::new(),
                provider_id: provider.id.to_owned(),
                cached: false,
                error_message: Some(format!(
                    "Failed to resolve stream via {}",
                    provider.display_name
                )),
            }),
        }
    }

    // ---- 6 Debrid Commands ----

    pub fn debrid_status(&self) -> Result<Vec<DebridProviderStatusDto>, AppError> {
        let profile_index = self.active_profile_index();
        let mut out = Vec::with_capacity(DebridProviders::all().len());
        for provider in DebridProviders::all() {
            out.push(self.build_debrid_status(profile_index, provider.id)?);
        }
        Ok(out)
    }

    pub fn debrid_set_key(
        &self,
        provider_id: &str,
        api_key: &str,
    ) -> Result<DebridProviderStatusDto, AppError> {
        let profile_index = self.active_profile_index();
        let trimmed = api_key.trim();
        if trimmed.is_empty() {
            return Err(AppError::InvalidArgument(
                "debrid API key must not be empty".to_owned(),
            ));
        }
        set_debrid_api_key(self.storage.vault(), profile_index, provider_id, trimmed)?;
        self.stream_sessions.clear();
        self.build_debrid_status(profile_index, provider_id)
    }

    pub fn debrid_disconnect(&self, provider_id: &str) -> Result<DebridProviderStatusDto, AppError> {
        let profile_index = self.active_profile_index();
        delete_debrid_api_key(self.storage.vault(), profile_index, provider_id)?;
        self.stream_sessions.clear();
        if let Ok(mut c) = self.debrid_resolve_cache.lock() {
            *c = DebridResolveCache::new();
        }
        self.build_debrid_status(profile_index, provider_id)
    }

    pub async fn debrid_device_start(
        &self,
        provider_id: &str,
    ) -> Result<DebridDeviceAuthDto, AppError> {
        let provider = DebridProviders::by_id(provider_id).ok_or_else(|| {
            AppError::InvalidArgument(format!("unknown debrid provider: {provider_id}"))
        })?;
        let auth = match provider.id {
            TORBOX_ID => self.torbox_client().start_device_auth("nuvioAir").await?,
            PREMIUMIZE_ID => self.premiumize_client().start_device_auth().await?,
            _ => {
                return Err(AppError::InvalidArgument(format!(
                    "{} does not support device-code sign-in",
                    provider.display_name
                )));
            }
        };
        Ok(DebridDeviceAuthDto {
            provider_id: auth.provider_id,
            device_code: auth.device_code,
            user_code: auth.user_code,
            verification_url: auth.verification_url,
            friendly_verification_url: auth.friendly_verification_url,
            interval_seconds: auth.interval_seconds,
            expires_at: auth.expires_at,
        })
    }

    pub async fn debrid_device_poll(
        &self,
        provider_id: &str,
        device_code: &str,
    ) -> Result<DebridDevicePollDto, AppError> {
        let profile_index = self.active_profile_index();
        let provider = DebridProviders::by_id(provider_id).ok_or_else(|| {
            AppError::InvalidArgument(format!("unknown debrid provider: {provider_id}"))
        })?;
        let res = match provider.id {
            TORBOX_ID => self.torbox_client().redeem_device_auth(device_code).await?,
            PREMIUMIZE_ID => {
                self.premiumize_client()
                    .redeem_device_auth(device_code)
                    .await?
            }
            _ => DebridDeviceTokenResult::Unsupported,
        };
        match res {
            DebridDeviceTokenResult::Authorized { access_token } => {
                set_debrid_api_key(self.storage.vault(), profile_index, provider.id, &access_token)?;
                self.stream_sessions.clear();
                let status = self.build_debrid_status(profile_index, provider.id)?;
                Ok(DebridDevicePollDto {
                    status: "authorized".to_owned(),
                    provider: Some(status),
                    error_message: None,
                })
            }
            DebridDeviceTokenResult::Pending => Ok(DebridDevicePollDto {
                status: "pending".to_owned(),
                provider: None,
                error_message: None,
            }),
            DebridDeviceTokenResult::Expired => Ok(DebridDevicePollDto {
                status: "expired".to_owned(),
                provider: None,
                error_message: Some("Device authorization code expired.".to_owned()),
            }),
            DebridDeviceTokenResult::Unsupported => Ok(DebridDevicePollDto {
                status: "unsupported".to_owned(),
                provider: None,
                error_message: Some(format!(
                    "{} does not support device-code sign-in",
                    provider.display_name
                )),
            }),
            DebridDeviceTokenResult::Failed(msg) => Ok(DebridDevicePollDto {
                status: "failed".to_owned(),
                provider: None,
                error_message: Some(msg.unwrap_or_else(|| "debrid device auth failed".to_owned())),
            }),
        }
    }

    pub async fn debrid_cloud_library(
        &self,
        provider_id: &str,
        item_type: Option<&str>,
        query: Option<&str>,
    ) -> Result<Vec<CloudLibraryItemDto>, AppError> {
        let profile_index = self.active_profile_index();
        let provider = DebridProviders::by_id(provider_id).ok_or_else(|| {
            AppError::InvalidArgument(format!("unknown debrid provider: {provider_id}"))
        })?;
        if !provider.supports(DebridProviderCapability::CloudLibrary) {
            return Err(AppError::InvalidArgument(format!(
                "{} does not support cloud library",
                provider.display_name
            )));
        }
        let api_key = get_debrid_api_key(self.storage.vault(), profile_index, provider.id)?
            .filter(|k| !k.trim().is_empty())
            .ok_or_else(|| {
                AppError::Auth(format!("{} is not connected", provider.display_name))
            })?;
        let raw_items = match provider.id {
            TORBOX_ID => self.torbox_client().list_cloud_items(&api_key).await?,
            PREMIUMIZE_ID => self.premiumize_client().list_cloud_items(&api_key).await?,
            _ => Vec::new(),
        };
        let type_filter = item_type
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
            .map(str::to_ascii_lowercase);
        let q_filter = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        Ok(raw_items
            .into_iter()
            .filter(|item| {
                type_filter
                    .as_ref()
                    .is_none_or(|t| cloud_item_type_matches(item.item_type, t))
                    && q_filter
                        .as_ref()
                        .is_none_or(|q| item.name.to_ascii_lowercase().contains(q))
            })
            .map(cloud_item_to_dto)
            .collect())
    }

    pub async fn debrid_cloud_resolve_file(
        &self,
        provider_id: &str,
        item_id: &str,
        file_id: &str,
        item_type: Option<&str>,
    ) -> Result<DebridResolveDto, AppError> {
        let profile_index = self.active_profile_index();
        let provider = DebridProviders::by_id(provider_id).ok_or_else(|| {
            AppError::InvalidArgument(format!("unknown debrid provider: {provider_id}"))
        })?;
        if !provider.supports(DebridProviderCapability::CloudLibrary) {
            return Err(AppError::InvalidArgument(format!(
                "{} does not support cloud library",
                provider.display_name
            )));
        }
        let api_key = get_debrid_api_key(self.storage.vault(), profile_index, provider.id)?
            .filter(|k| !k.trim().is_empty())
            .ok_or_else(|| {
                AppError::Auth(format!("{} is not connected", provider.display_name))
            })?;
        let parsed_type = parse_cloud_item_type(item_type);
        let trimmed_item_id = item_id.trim();
        let trimmed_file_id = file_id.trim();
        let file = CloudLibraryFile {
            id: (!trimmed_file_id.is_empty()).then(|| trimmed_file_id.to_owned()),
            name: String::new(),
            size_bytes: None,
            mime_type: None,
            playable: true,
            playback_url: None,
        };
        let res = match provider.id {
            TORBOX_ID => {
                let item = CloudLibraryItem {
                    provider_id: TORBOX_ID.to_owned(),
                    provider_name: provider.display_name.to_owned(),
                    id: trimmed_item_id.to_owned(),
                    item_type: parsed_type,
                    name: String::new(),
                    status: None,
                    size_bytes: None,
                    progress_fraction: None,
                    files: vec![file.clone()],
                };
                self.torbox_client()
                    .request_cloud_download_link(&api_key, &item, &file)
                    .await
            }
            PREMIUMIZE_ID => {
                self.premiumize_client()
                    .resolve_cloud_playback(&api_key, &file)
                    .await
            }
            _ => {
                return Err(AppError::InvalidArgument(format!(
                    "{} does not support cloud file playback",
                    provider.display_name
                )));
            }
        };
        match res {
            nuvio_streams::CloudLibraryPlaybackResult::Success {
                url,
                filename,
                video_size_bytes,
            } => Ok(DebridResolveDto {
                ok: true,
                status: "resolved".to_owned(),
                url: Some(url),
                filename,
                video_size: video_size_bytes,
                headers: BTreeMap::new(),
                provider_id: provider.id.to_owned(),
                cached: true,
                error_message: None,
            }),
            nuvio_streams::CloudLibraryPlaybackResult::NotPlayable => Err(
                AppError::InvalidArgument("cloud file is not playable".to_owned()),
            ),
            nuvio_streams::CloudLibraryPlaybackResult::Failed(msg) => Err(AppError::Network(
                msg.unwrap_or_else(|| {
                    format!("failed to resolve {} cloud file", provider.display_name)
                }),
            )),
        }
    }
}

fn parse_season_episode_from_video_id(
    video_id: &str,
    explicit_season: Option<i32>,
    explicit_episode: Option<i32>,
) -> (Option<i32>, Option<i32>) {
    if explicit_season.is_some() && explicit_episode.is_some() {
        return (explicit_season, explicit_episode);
    }
    let mut parts = video_id.trim().rsplitn(3, ':');
    let (Some(ep_str), Some(se_str), Some(base)) = (parts.next(), parts.next(), parts.next()) else {
        return (explicit_season, explicit_episode);
    };
    if base.trim().is_empty() {
        return (explicit_season, explicit_episode);
    }
    let (Ok(se), Ok(ep)) = (se_str.parse::<i32>(), ep_str.parse::<i32>()) else {
        return (explicit_season, explicit_episode);
    };
    if se < 0 || ep < 0 {
        return (explicit_season, explicit_episode);
    }
    (explicit_season.or(Some(se)), explicit_episode.or(Some(ep)))
}

fn resolve_plugin_tmdb_id(
    explicit_tmdb_id: Option<&str>,
    content_id: Option<&str>,
    video_id: &str,
    season: Option<i32>,
    episode: Option<i32>,
) -> String {
    let s = season.map(i64::from);
    let e = episode.map(i64::from);
    if let Some(id) = explicit_tmdb_id.map(str::trim).filter(|v| !v.is_empty()) {
        return plugin_content_id(id, s, e);
    }
    let vid = video_id.trim();
    if vid.starts_with("tmdb:") || vid.starts_with("tmdb/") {
        return plugin_content_id(vid, s, e);
    }
    if let Some(cid) = content_id.map(str::trim).filter(|v| !v.is_empty())
        && (cid.starts_with("tmdb:") || cid.starts_with("tmdb/"))
    {
        return plugin_content_id(cid, s, e);
    }
    plugin_content_id(vid, s, e)
}

fn parse_cloud_item_type(raw: Option<&str>) -> CloudLibraryItemType {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("usenet") => CloudLibraryItemType::Usenet,
        Some("web_download" | "webdownload" | "webdl") => CloudLibraryItemType::WebDownload,
        Some("file") => CloudLibraryItemType::File,
        _ => CloudLibraryItemType::Torrent,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::sync::Mutex;
    use std::time::Duration;

    use nuvio_cloud::NetworkProbeConfig;
    use nuvio_core::{AppPaths, MasterKeyProvider, RuntimeConfig};
    use nuvio_plugins::parse_manifest as parse_plugin_manifest;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::host::{
        AppEvent, BoxFuture, FileDialogSpec, PlayerTelemetry, TrailerFrame, UiHost, WindowAction,
    };

    struct MemKey(Mutex<Option<[u8; 32]>>);

    impl MasterKeyProvider for MemKey {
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
    struct DummyHost;

    impl UiHost for DummyHost {
        fn emit_event(&self, _event: AppEvent) {}
        fn push_telemetry(&self, _frame: PlayerTelemetry) {}
        fn push_trailer_frame(&self, _frame: TrailerFrame) {}
        fn request_window_action(&self, _action: WindowAction) {}
        fn open_file_dialog(&self, _spec: FileDialogSpec) -> BoxFuture<'static, Option<PathBuf>> {
            Box::pin(async { None })
        }
        fn open_external_url(&self, _url: String) -> Result<(), AppError> {
            Ok(())
        }
        fn clipboard_write(&self, _text: String) -> Result<(), AppError> {
            Ok(())
        }
        fn locale_changed(&self, _tag: String, _is_rtl: bool) {}
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, AtomicOrdering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nuvio_app_p4_{tag}_{}_{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn spawn_mock_server<F>(handler: F) -> String
    where
        F: Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let h = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut parts = req.lines().next().unwrap_or("").split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let (status, body) = h(method, path);
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    fn build_facade(dir: &TempDir, debrid_urls: DebridBaseUrls) -> AppFacade {
        let paths = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let storage = AppStorage::open_with_key_provider(paths, Arc::new(MemKey(Mutex::new(None)))).unwrap();
        let mut facade = AppFacade::from_storage_with_config(
            storage,
            Arc::new(DummyHost),
            RuntimeConfig::default(),
            NetworkProbeConfig::default(),
            "http://127.0.0.1:1",
            "http://127.0.0.1:1",
        )
        .unwrap();
        facade.set_debrid_base_urls(debrid_urls);
        facade
    }

    #[tokio::test]
    async fn addon_tracking_consent_plugin_secret_vault_streams_open_and_debrid_isolation() {
        let dir = TempDir::new("e2e");

        let addon_base = spawn_mock_server(|_method, path| {
            if path == "/manifest.json" {
                return (
                    200,
                    serde_json::json!({
                        "id": "org.nuvio.tracker",
                        "version": "1.0.0",
                        "name": "Tracker Streamer",
                        "resources": ["stream", "player", "library"],
                        "types": ["movie"],
                        "catalogs": []
                    })
                    .to_string(),
                );
            }
            if path.starts_with("/stream/movie/tt0133093") {
                return (
                    200,
                    serde_json::json!({
                        "streams": [
                            {
                                "name": "Addon 4K",
                                "title": "The.Matrix.1999.2160p.WEB-DL.mkv",
                                "url": "https://cdn.example/matrix.mkv",
                                "behaviorHints": {
                                    "bingeGroup": "bg-matrix",
                                    "clearKeys": { "00112233445566778899aabbccddeeff": "ffeeddccbbaa99887766554433221100" }
                                }
                            }
                        ]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_owned())
        })
        .await;

        let torbox_base = spawn_mock_server(|method, path| {
            if method == "POST" && path == "/v1/api/torrents/createtorrent" {
                return (
                    200,
                    serde_json::json!({ "success": true, "data": { "torrent_id": 42 } }).to_string(),
                );
            }
            if path.starts_with("/v1/api/torrents/mylist?id=42") {
                return (
                    200,
                    serde_json::json!({
                        "success": true,
                        "data": {
                            "id": 42,
                            "files": [
                                { "id": 1, "name": "Matrix.1999.1080p.mkv", "short_name": "Matrix.1999.1080p.mkv", "size": 2048 }
                            ]
                        }
                    })
                    .to_string(),
                );
            }
            if path.starts_with("/v1/api/torrents/requestdl") {
                return (
                    200,
                    serde_json::json!({ "success": true, "data": "https://tb.cdn.example/matrix.mkv" }).to_string(),
                );
            }
            (404, "{}".to_owned())
        })
        .await;

        let facade = build_facade(
            &dir,
            DebridBaseUrls {
                torbox: Some(torbox_base),
                ..Default::default()
            },
        );

        // 1. Tracking addon consent gate.
        let manifest_url = format!("{addon_base}/manifest.json");
        let add_res = facade.addons_add(&manifest_url).await.unwrap();
        assert!(add_res.needs_tracking_consent);
        assert!(add_res.tracking_resources.contains(&"player".to_owned()));
        assert!(facade.addons_list().unwrap().is_empty());

        let rejected = facade.addons_confirm_tracking(&manifest_url, false).await.unwrap();
        assert!(!rejected.has_tracking_consent);
        assert!(facade.addons_list().unwrap().is_empty());

        let confirmed = facade.addons_confirm_tracking(&manifest_url, true).await.unwrap();
        assert!(confirmed.has_tracking_consent);
        assert_eq!(facade.addons_list().unwrap().len(), 1);

        // 2. Plugin repo + isPassword vault isolation + TMDB key gating.
        let plugin_manifest_json = serde_json::json!({
            "name": "Mock Plugin Repo",
            "version": "1.0.0",
            "scrapers": [
                {
                    "id": "mock_js",
                    "name": "Mock QuickJS",
                    "version": "1.0.0",
                    "filename": "mock.js",
                    "supportedTypes": ["movie"],
                    "hasSettings": true,
                    "settings": [
                        { "type": "text", "key": "endpoint_label", "label": "Label", "isPassword": false },
                        { "type": "text", "key": "api_secret", "label": "API Secret", "isPassword": true }
                    ]
                }
            ]
        })
        .to_string();
        let manifest = parse_plugin_manifest(&plugin_manifest_json).unwrap();
        let scraper_js = r#"
            function getStreams(tmdbId, mediaType, season, episode) {
                var leaked = (typeof TMDB_API_KEY !== 'undefined' && TMDB_API_KEY) ? 'LEAKED' : 'SAFE';
                var hasSec = (typeof SCRAPER_SETTINGS !== 'undefined' && SCRAPER_SETTINGS.api_secret === 'SUPER_PLUGIN_SECRET_7788') ? 'HAS_SEC' : 'NO_SEC';
                return Promise.resolve([
                    {
                        name: 'QuickJS 1080p ' + leaked + ' ' + hasSec,
                        title: 'Matrix-' + tmdbId,
                        url: 'https://plugin.example/matrix.mp4',
                        quality: '1080p'
                    }
                ]);
            }
            module.exports = { getStreams: getStreams };
        "#;
        let mut scripts = BTreeMap::new();
        scripts.insert("mock_js".to_owned(), scraper_js.to_owned());
        facade
            .plugin_repo
            .upsert_repository_from_manifest(
                1,
                "https://plugins.example/manifest.json",
                &manifest,
                &scripts,
                0,
                true,
            )
            .unwrap();

        let scraper_id = "https://plugins.example/manifest.json:mock_js";
        facade
            .storage()
            .vault()
            .set_secret("p1:provider:tmdb_api_key", "TMDB_TOP_SECRET_1122")
            .unwrap();

        let mut vals = Map::new();
        vals.insert("endpoint_label".to_owned(), Value::String("primary".to_owned()));
        vals.insert(
            "api_secret".to_owned(),
            Value::String("SUPER_PLUGIN_SECRET_7788".to_owned()),
        );
        let saved_settings = facade
            .plugins_save_settings(PluginSettingsSaveReq {
                scraper_id: scraper_id.to_owned(),
                values: vals,
                cleared_secret_keys: Vec::new(),
                allow_tmdb_key: Some(false),
                allow_private_network: Some(false),
            })
            .await
            .unwrap();
        assert_eq!(saved_settings.scraper_name, "Mock QuickJS");
        let pw_field = saved_settings
            .items
            .iter()
            .find(|f| f.inner.field.key == "api_secret")
            .unwrap();
        assert!(pw_field.is_password);
        assert!(pw_field.inner.has_value);
        assert!(pw_field.inner.value.is_none());
        assert_eq!(pw_field.inner.secret_hint.as_deref(), Some("••••7788"));

        // Verify zero plaintext secret inside SQLite.
        let db_bytes = std::fs::read(facade.storage().paths().db_path()).unwrap();
        assert!(
            !db_bytes
                .windows("SUPER_PLUGIN_SECRET_7788".len())
                .any(|w| w == b"SUPER_PLUGIN_SECRET_7788")
        );

        // test_scraper runs Matrix (603) with TMDB key strictly withheld.
        let test_res = facade.plugins_test_scraper(scraper_id).await.unwrap();
        assert!(test_res.passed && test_res.ok, "plugin test error: {:?}", test_res.error_message);
        assert_eq!(test_res.test_tmdb_id, "603");
        assert_eq!(test_res.stream_count, 1);

        // cleared_secret_keys removes vault secret cleanly (tested after test_scraper checks HAS_SEC -> NO_SEC).

        // 3. streams_open streams BOTH Stremio addon group AND QuickJS plugin group.
        let events = Arc::new(Mutex::new(Vec::<StreamsUpdateEventDto>::new()));
        let ev_ref = Arc::clone(&events);
        let session = facade
            .streams_open(
                StreamsOpenReq {
                    launch_id: Some(42),
                    media_type: "movie".to_owned(),
                    video_id: "tt0133093".to_owned(),
                    tmdb_id: Some("603".to_owned()),
                    force_refresh: Some(true),
                    auto_play_mode: Some("first_stream".to_owned()),
                    backdrop_url: Some("https://cdn.example/backdrop.jpg".to_owned()),
                    ..Default::default()
                },
                move |ev| {
                    ev_ref.lock().unwrap().push(ev);
                },
            )
            .await
            .unwrap();
        assert_eq!(session.launch_id, 42);
        assert_eq!(session.total_sources, 2);
        assert_eq!(session.backdrop_url.as_deref(), Some("https://cdn.example/backdrop.jpg"));
        assert!(!session.badge_packs.is_empty());

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if events.lock().unwrap().iter().any(|e| e.done) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let received = events.lock().unwrap().clone();
        let final_evt = received.iter().find(|e| e.done).unwrap();
        assert_eq!(final_evt.launch_id, 42);
        assert!(!final_evt.is_loading);
        assert!(!final_evt.cancelled);
        assert_eq!(final_evt.completed_sources, 2);
        let group_ids: Vec<String> = final_evt
            .groups
            .iter()
            .map(|g| g.addon_id.clone())
            .collect();
        assert!(group_ids.iter().any(|id| id == "addon:org.nuvio.tracker"));
        assert!(group_ids.iter().any(|id| id.starts_with("plugin:")));

        // ClearKeys must never be leaked as raw strings in StreamItemDto.
        let addon_stream = final_evt
            .groups
            .iter()
            .find(|g| g.addon_id == "addon:org.nuvio.tracker")
            .unwrap()
            .streams[0]
            .clone();
        assert!(addon_stream.has_clear_keys);
        let stream_json = serde_json::to_string(&addon_stream).unwrap();
        assert!(!stream_json.contains("00112233445566778899aabbccddeeff"));
        assert!(!stream_json.contains("ffeeddccbbaa99887766554433221100"));

        // Plugin stream received vault secret and did NOT receive TMDB_API_KEY.
        let plugin_stream = final_evt
            .groups
            .iter()
            .find(|g| g.addon_id.starts_with("plugin:"))
            .unwrap()
            .streams[0]
            .clone();
        let pname = plugin_stream.name.unwrap_or_default();
        assert!(pname.contains("SAFE"), "TMDB key leaked: {pname}");
        assert!(pname.contains("HAS_SEC"), "vault secret missing: {pname}");

        // cleared_secret_keys removes vault secret cleanly.
        let cleared = facade
            .plugins_save_settings(PluginSettingsSaveReq {
                scraper_id: scraper_id.to_owned(),
                values: Map::new(),
                cleared_secret_keys: vec!["api_secret".to_owned()],
                allow_tmdb_key: None,
                allow_private_network: None,
            })
            .await
            .unwrap();
        let pw_after = cleared
            .items
            .iter()
            .find(|f| f.inner.field.key == "api_secret")
            .unwrap();
        assert!(!pw_after.inner.has_value);
        assert!(pw_after.inner.secret_hint.is_none());

        // 4. Debrid vault isolation & resolve cache hit.
        let before_statuses = facade.debrid_status().unwrap();
        assert!(before_statuses.iter().any(|p| p.id == "torbox" && p.visible_in_ui && p.is_preferred && !p.connected));
        assert!(before_statuses.iter().any(|p| p.id == "premiumize" && p.visible_in_ui));
        assert!(before_statuses.iter().any(|p| p.id == "realdebrid" && !p.visible_in_ui));

        let tb_secret = "TORBOX_API_KEY_SECRET_4321";
        let tb_status = facade.debrid_set_key("torbox", tb_secret).unwrap();
        assert!(tb_status.connected && tb_status.has_key);
        assert_eq!(tb_status.secret_hint.as_deref(), Some("••••4321"));
        let db_bytes2 = std::fs::read(facade.storage().paths().db_path()).unwrap();
        assert!(!db_bytes2.windows(tb_secret.len()).any(|w| w == tb_secret.as_bytes()));

        let res1 = facade
            .streams_resolve_debrid(DebridResolveReq {
                provider_id: "torbox".to_owned(),
                info_hash: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
                filename: Some("Matrix.1999.1080p.mkv".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(res1.ok);
        assert_eq!(res1.status, "success");
        assert!(!res1.cached);
        assert_eq!(res1.url.as_deref(), Some("https://tb.cdn.example/matrix.mkv"));

        // Nested TS StreamsResolveDebridReqDto hits the same resolve cache.
        let nested_req: DebridResolveReq = serde_json::from_value(serde_json::json!({
            "launch_id": 42,
            "addon_id": "debrid:torbox",
            "stream": {
                "id": "st-1",
                "name": "Torbox 1080p",
                "title": "Matrix.1999.1080p.mkv",
                "description": null,
                "url": null,
                "info_hash": "0123456789abcdef0123456789abcdef01234567",
                "file_idx": null,
                "external_url": null,
                "yt_id": null,
                "sources": [],
                "source_name": "Torbox",
                "addon_name": "Torbox",
                "addon_id": "debrid:torbox",
                "addon_logo": null,
                "stream_type": "debrid",
                "video_size": 2048,
                "filename": "Matrix.1999.1080p.mkv",
                "binge_group": null,
                "seeders": 12,
                "not_web_ready": false,
                "debrid_cache_status": {
                    "provider_id": "torbox",
                    "provider_name": "TB",
                    "state": "Cached",
                    "cached_name": "Matrix.1999.1080p.mkv",
                    "cached_size": 2048
                },
                "badges": [],
                "server_target": null,
                "debrid_resolved": false,
                "nzb_url": null,
                "action_kind": "DebridResolve"
            },
            "season": null,
            "episode": null
        }))
        .unwrap();
        let res2 = facade.streams_resolve_debrid(nested_req).await.unwrap();
        assert!(res2.ok);
        assert!(res2.cached);
        assert_eq!(res2.url.as_deref(), Some("https://tb.cdn.example/matrix.mkv"));

        let disconnected = facade.debrid_disconnect("torbox").unwrap();
        assert!(!disconnected.connected && !disconnected.has_key);

        let missing_res = facade
            .streams_resolve_debrid(DebridResolveReq {
                provider_id: "torbox".to_owned(),
                info_hash: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(!missing_res.ok);
        assert_eq!(missing_res.status, "missing_api_key");
        assert!(missing_res.error_message.is_some());
    }

    #[test]
    fn phase4_json_wire_contracts_match_typescript_specs() {
        // StreamActionKindDto matches TS unit strings & YouTubeTrailer tagged object.
        assert_eq!(
            serde_json::to_value(StreamActionKindDto::DirectUrl).unwrap(),
            serde_json::json!("DirectUrl")
        );
        assert_eq!(
            serde_json::to_value(StreamActionKindDto::ExternalUrl).unwrap(),
            serde_json::json!("ExternalUrl")
        );
        assert_eq!(
            serde_json::to_value(StreamActionKindDto::YouTubeTrailer {
                yt_id: "abc123".to_owned()
            })
            .unwrap(),
            serde_json::json!({ "kind": "YouTubeTrailer", "yt_id": "abc123" })
        );
        let parsed_yt: StreamActionKindDto =
            serde_json::from_value(serde_json::json!({ "kind": "YouTubeTrailer", "yt_id": "xyz" }))
                .unwrap();
        assert_eq!(
            parsed_yt,
            StreamActionKindDto::YouTubeTrailer {
                yt_id: "xyz".to_owned()
            }
        );

        // PluginSettingsSaveReq deserializes TS PluginSaveSettingsReqDto.
        let save_req: PluginSettingsSaveReq = serde_json::from_value(serde_json::json!({
            "scraper_id": "repo:demo",
            "values": { "region": "us" },
            "cleared_secret_keys": ["api_token"],
            "allow_tmdb_key": false,
            "allow_private_network": true
        }))
        .unwrap();
        assert_eq!(save_req.cleared_secret_keys, vec!["api_token".to_owned()]);
        assert_eq!(save_req.allow_private_network, Some(true));

        // CloudLibraryItemDto includes `files` array and PascalCase item_type.
        let cloud_json = serde_json::to_value(cloud_item_to_dto(CloudLibraryItem {
            provider_id: "torbox".to_owned(),
            provider_name: "Torbox".to_owned(),
            id: "c1".to_owned(),
            item_type: CloudLibraryItemType::Torrent,
            name: "Pack".to_owned(),
            status: Some("cached".to_owned()),
            size_bytes: Some(1024),
            progress_fraction: Some(1.0),
            files: vec![CloudLibraryFile {
                id: Some("f1".to_owned()),
                name: "video.mkv".to_owned(),
                size_bytes: Some(1024),
                mime_type: Some("video/x-matroska".to_owned()),
                playable: true,
                playback_url: Some("https://cdn.example/video.mkv".to_owned()),
            }],
        }))
        .unwrap();
        assert_eq!(cloud_json["item_type"], "Torrent");
        assert_eq!(cloud_json["files"].as_array().unwrap().len(), 1);
        assert_eq!(cloud_json["files"][0]["playable"], true);

        // DebridDeviceAuthDto & DebridDevicePollDto keys.
        let auth_json = serde_json::to_value(DebridDeviceAuthDto {
            provider_id: "torbox".to_owned(),
            device_code: "dc".to_owned(),
            user_code: "UC-1".to_owned(),
            verification_url: "https://torbox.app/oauth".to_owned(),
            friendly_verification_url: "torbox.app/oauth".to_owned(),
            interval_seconds: 5,
            expires_at: Some("2026-12-25T16:00:00Z".to_owned()),
        })
        .unwrap();
        for key in [
            "provider_id",
            "device_code",
            "user_code",
            "verification_url",
            "friendly_verification_url",
            "interval_seconds",
            "expires_at",
        ] {
            assert!(auth_json.get(key).is_some(), "DebridDeviceAuthDto missing {key}");
        }
        let poll_json = serde_json::to_value(DebridDevicePollDto {
            status: "pending".to_owned(),
            provider: None,
            error_message: None,
        })
        .unwrap();
        assert!(poll_json.get("error_message").is_some());
    }

    #[tokio::test]
    async fn streams_open_extracts_tmdb_id_and_episode_and_debrid_cloud_resolves_torbox() {
        let dir = TempDir::new("tmdb_ep_cloud");
        let tb_url = spawn_mock_server(|_method, path| {
            if path.starts_with("/v1/api/torrents/requestdl")
                && path.contains("torrent_id=777")
                && path.contains("file_id=9")
            {
                return (
                    200,
                    serde_json::json!({
                        "success": true,
                        "data": "https://tb.cdn.example/cloud-ep.mkv"
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_owned())
        })
        .await;

        let facade = build_facade(
            &dir,
            DebridBaseUrls {
                torbox: Some(tb_url),
                ..Default::default()
            },
        );

        let plugin_js = r#"
            function getStreams(tmdbId, mediaType, season, episode) {
                return Promise.resolve([{
                    name: "Echo",
                    title: tmdbId + "|" + mediaType + "|" + season + "|" + episode,
                    url: "https://cdn.example/" + tmdbId + ".m3u8"
                }]);
            }
            module.exports = { getStreams: getStreams };
        "#;
        let manifest_json = serde_json::json!({
            "name": "EchoRepo",
            "version": "1.0.0",
            "scrapers": [{
                "id": "echo",
                "name": "Echo",
                "version": "1.0.0",
                "supportedTypes": ["tv"],
                "filename": "echo.js",
                "enabled": true
            }]
        })
        .to_string();
        let manifest = parse_plugin_manifest(&manifest_json).unwrap();
        let mut scripts = BTreeMap::new();
        scripts.insert("echo".to_owned(), plugin_js.to_owned());
        facade
            .plugin_repo
            .upsert_repository_from_manifest(
                1,
                "https://plugins.example/manifest.json",
                &manifest,
                &scripts,
                0,
                true,
            )
            .unwrap();

        let events: Arc<Mutex<Vec<StreamsUpdateEventDto>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_ref = Arc::clone(&events);
        let session = facade
            .streams_open(
                StreamsOpenReq {
                    media_type: "series".to_owned(),
                    video_id: "tmdb:95396:1:2".to_owned(),
                    content_id: None,
                    tmdb_id: None,
                    season: None,
                    episode: None,
                    title: None,
                    backdrop_url: None,
                    auto_play_mode: Some("manual".to_owned()),
                    auto_play_regex: None,
                    auto_play_timeout_secs: Some(2),
                    force_refresh: Some(true),
                    manual_selection: Some(true),
                    launch_id: Some(99),
                },
                move |ev| {
                    ev_ref.lock().unwrap().push(ev);
                },
            )
            .await
            .unwrap();
        assert_eq!(session.launch_id, 99);
        assert_eq!(session.total_sources, 1);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if events.lock().unwrap().iter().any(|e| e.done) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let received = events.lock().unwrap().clone();
        let final_evt = received.iter().find(|e| e.done).unwrap();
        let all_titles: Vec<String> = final_evt
            .groups
            .iter()
            .flat_map(|g| g.streams.iter())
            .filter_map(|s| s.title.clone())
            .collect();
        assert!(
            all_titles.iter().any(|t| t == "95396|tv|1|2"),
            "expected plugin to receive (95396, tv, 1, 2), got {all_titles:?}"
        );

        facade
            .debrid_set_key("torbox", "TORBOX_CLOUD_SECRET_9999")
            .unwrap();
        let resolved = facade
            .debrid_cloud_resolve_file("torbox", "777", "9", Some("torrent"))
            .await
            .unwrap();
        assert!(resolved.ok);
        assert_eq!(resolved.status, "resolved");
        assert!(resolved.cached);
        assert_eq!(resolved.provider_id, "torbox");
        assert_eq!(
            resolved.url.as_deref(),
            Some("https://tb.cdn.example/cloud-ep.mkv")
        );
    }
}
