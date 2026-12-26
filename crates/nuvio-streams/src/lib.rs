//! Stremio addon protocol, stream aggregation, dual GB/GiB release parsers, template DSL,
//! regex badge packs, fancy-regex auto-play selector, and Debrid (TorBox/Premiumize/RD).

pub mod addons;
pub mod aggregator;
pub mod autoplay;
pub mod badges;
pub mod binge;
pub mod debrid;
pub mod downloads;
pub mod models;
pub mod parsers;
pub mod preferences;
pub mod servers;
pub mod sessions;
pub mod skip;
pub mod subtitles;
pub mod template;

pub use addons::{
    ADDON_CLIENT_TIMEOUT, ADDON_LIBRARY_RESOURCE, ADDON_META_TIMEOUT, ADDON_PLAYER_RESOURCE,
    ADDON_SUBTITLE_TIMEOUT, AddAddonResult, AddonBehaviorHints, AddonCatalog, AddonClient,
    AddonEventDispatcher, AddonExtraProperty, AddonLibraryAction, AddonManifest,
    AddonPlayerAction, AddonRefreshJobs, AddonRepository, AddonResource,
    LIBRARY_EVENT_VIDEOS_CHUNK_SIZE, ManagedAddon, StreamParser, TRACKING_EVENT_TIMEOUT,
    TrackingAddonConsent, addon_transport_base_url, build_addon_event_url,
    build_addon_resource_url, build_catalog_url, canonical_subtitle_type,
    encode_addon_path_segment, encode_unsafe_http_url_chars, ensure_manifest_suffix,
    is_media_server_id, library_video_id_chunks, normalize_clear_keys, normalize_manifest_url,
    parse_manifest, parse_subtitles_response, plan_library_event_urls,
    plan_library_video_event_urls, plan_player_event_urls, resolve_against_manifest,
    to_configure_url,
};
pub use aggregator::{StreamAggregationRequest, StreamAggregator};
pub use autoplay::{
    AutoPlayRequest, AutoPlayTimeout, DEFAULT_AUTOPLAY_TIMEOUT_SECS,
    MAX_BOUNDED_AUTOPLAY_TIMEOUT_SECS, StreamAutoPlayEvaluation, StreamAutoPlayMode,
    StreamAutoPlaySelector, StreamAutoPlaySource, UNLIMITED_AUTOPLAY_HARD_FALLBACK_SECS,
    build_negative_lookahead_exclusion_regex,
};
pub use badges::{
    CompiledBadgeRegex, CompiledStreamBadgeFilter, DEFERRED_BADGE_BATCH_SIZE,
    DeferredStreamBadges, MATCHED_CACHE_LIMIT, STREAM_BADGE_IMPORT_LIMIT, StreamBadgeFilter,
    StreamBadgeGroup, StreamBadgeImport, StreamBadgeMatcher, StreamBadgePresentation,
    StreamBadgeRules, builtin_badge_packs, parse_badge_pack, with_badges,
};
pub use binge::{BingeGroupCache, BingeGroupEntry, FilenameEpisodeMatcher};
pub use debrid::{
    BACKGROUND_PREPARES_PER_HOUR_WINDOW_MS, BACKGROUND_PREPARES_PER_MINUTE_WINDOW_MS,
    CLOUD_LIST_RESPONSE_MAX_BYTES, CloudLibraryFile, CloudLibraryItem, CloudLibraryItemType,
    CloudLibraryPlaybackResult, DEBRID_RESOLVE_CACHE_TTL_MS, DebridDeviceAuthorization,
    DebridDeviceTokenResult, DebridProvider, DebridProviderAuthMethod, DebridProviderCapability,
    DebridProviders, DebridResolveCache, DebridResolveResult, DirectDebridStreamPreparer,
    LocalDebridCachedItem, MAX_BACKGROUND_PREPARES_PER_HOUR, MAX_BACKGROUND_PREPARES_PER_MINUTE,
    PREMIUMIZE_ID, PrepareBudget, PremiumizeClient, PremiumizeDirectDownloadFileDto,
    PremiumizeDirectDownloadFileSelector, REAL_DEBRID_ID, RealDebridClient,
    RealDebridFileSelector, RealDebridTorrentFileDto, TORBOX_ID, TorboxClient, TorboxFileSelector,
    TorboxTorrentFileDto, debrid_vault_key, delete_debrid_api_key, get_debrid_api_key,
    resolve_torbox_alias_matches, set_debrid_api_key,
};
pub use models::{
    AddonStreamGroup, PluginStreamProvider, StreamActionKind, StreamBadge, StreamBehaviorHints,
    StreamClientResolve, StreamClientResolveParsed, StreamClientResolveRaw,
    StreamClientResolveStream, StreamDebridCacheState, StreamDebridCacheStatus, StreamItem,
    StreamProxyHeaders, StreamSubtitle, normalize_stream_type,
};
pub use parsers::{
    BINARY_GIB_BYTES, DebridStreamFacts, DebridStreamMetadata, MAX_RELEASE_NAME_CHARS,
    StreamReleaseFacts, StreamReleaseParser, StreamReleaseQuality,
};
pub use preferences::{
    DEBRID_PREPARE_INSTANT_PLAYBACK_DEFAULT_LIMIT, DEBRID_PREPARE_INSTANT_PLAYBACK_MAX_LIMIT,
    DECIMAL_GB_BYTES, DebridStreamAudioChannel, DebridStreamAudioTag, DebridStreamCodecFilter,
    DebridStreamEncode, DebridStreamFeatureFilter, DebridStreamLanguage,
    DebridStreamMinimumQuality, DebridStreamPreferences, DebridStreamQuality,
    DebridStreamResolution, DebridStreamSortCriterion, DebridStreamSortDirection,
    DebridStreamSortKey, DebridStreamSortMode, DebridStreamVisualTag,
    filter_and_sort_debrid_streams, normalize_debrid_instant_playback_preparation_limit,
    normalize_debrid_stream_max_results,
};
pub use sessions::{
    CachedSearchSession, CachedStreamLink, MAX_SEARCH_SESSIONS, SEARCH_SESSION_TTL_MS,
    StreamLinkCache, StreamSearchKey, StreamSearchSessions,
    has_likely_expiring_playback_credentials, redact_playback_url_for_logs,
    restore_indexer_api_keys, strip_indexer_api_keys,
};
pub use template::{
    DEFAULT_DESCRIPTION_TEMPLATE, DEFAULT_NAME_TEMPLATE, DebridStreamTemplateEngine,
    LEGACY_NAME_TEMPLATE, PREVIOUS_NAME_TEMPLATE, TemplateValue, format_bytes, format_time,
};
