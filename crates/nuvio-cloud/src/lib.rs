//! NuvioAir Supabase cloud client (59 RPCs), endpoint discovery/fallback, rate-limit cooldown,
//! network reachability, Phoenix Realtime WebSocket, auth/device-link/QR, 6-profile + PIN system,
//! membership/entitlement repositories, and Track 2C cloud sync engine.

pub mod auth;
pub mod client;
pub mod endpoint;
pub mod membership;
pub mod network_status;
pub mod party;
pub mod profiles;
pub mod rate_limit;
pub mod realtime;
pub mod rpc;
pub mod sync;
pub mod trackers;

pub use auth::{
    AUTH_FLAGS_KV_KEY, AuthEvent, AuthFlags, AuthRepository, AuthState,
    DEVICE_LINK_MAX_CONSECUTIVE_FAILURES, DEVICE_LINK_MAX_POLL_ATTEMPTS,
    DEVICE_REGISTRATION_INTERVAL, DeviceClientMetadata, DeviceLinkAuth, DeviceLinkAuthFailure,
    DeviceLinkAuthState, DeviceSessionRegistration, MIN_PASSWORD_LEN, format_device_link_code,
    generate_uuid_v4, is_deleted_account_error, is_invalid_refresh_error, is_invalid_session_error,
    is_jwt_expired_error, render_qr_svg, session_vault_key,
};
pub use client::{
    AddonRow, AuthSession, AuthTokenResponse, AuthUser, DeviceLinkExchangeResponse,
    JWT_EXPIRED_MARKERS, MAX_STORAGE_BYTES, PluginRow, RestResponse, SIGNED_URL_EXPIRES_IN_SECONDS,
    SYNC_CLIENT_IDENTITY_KV_KEY, StorageBucket, SupabaseClient, SupabaseError,
    SupabaseErrorResponse, TokenRefresher, is_jwt_expired_response, validate_storage_path,
};
pub use endpoint::{
    CANONICAL_OFFICIAL_BACKEND, DISCOVERY_MAX_BYTES, DISCOVERY_TIMEOUT,
    ELIGIBLE_FALLBACK_STATUSES, ORIGIN_FAILURE_MARKERS, SERVER_CONFIGURATION_KV_KEY,
    ServerCapabilities, ServerConfiguration, ServerConfigurationStore, ServerDiscoveryError,
    ServerDiscoveryFailure, ServerDiscoveryService, SupabaseEndpointConfig, build_discovery_url,
    is_official_url, is_origin_failure_message, is_origin_failure_status, is_public_server_host,
    normalize_base_url,
};
pub use membership::{
    AppTheme, CosmeticEntitlement, CosmeticEntitlements, CustomThemeColors,
    MEMBER_ACCESS_KV_KEY, MEMBER_ACCESS_RETRY_DELAYS, MEMBER_ACCESS_VERIFY_INTERVAL, MemberAccess,
    MemberAccessRepository, MemberTier, MembershipOverview, PROFILE_BACKGROUND_CATALOG_KV_KEY,
    ProfileBackgroundCatalogItem, ProfileBackgroundRepository, ProfileBackgroundSelection,
    available_app_themes, resolve_app_theme, resolve_custom_theme_colors,
    resolve_profile_background,
};
pub use network_status::{
    FOREGROUND_FAILURE_CONFIRM_DELAY_MS, FOREGROUND_REFRESH_DELAY_MS, NetworkCondition,
    NetworkProbeConfig, NetworkStatusService, PUBLIC_PROBE_FALLBACK, PUBLIC_PROBE_PRIMARY,
    REQUEST_TIMEOUT_MS,
};
pub use profiles::{
    AVATAR_CATALOG_KV_KEY, AVATAR_CATALOG_REFRESH_INTERVAL, AvatarCatalogItem, AvatarRepository,
    MAX_PROFILES, MemberAvatarCatalogItem, NuvioProfile, PROFILE_COLORS, PROFILE_META_KV_KEY,
    PinVerifyResult, ProfileCreationResult, ProfileLockState, ProfilePreload, ProfilePushPayload,
    ProfileRepository, ProfileState, RememberedStartup, SIGNED_AVATAR_URL_TTL, StoredProfileMeta,
    avatar_storage_url, generate_pin_salt, is_valid_avatar_url, normalized_avatar_url,
    pin_cache_vault_key, profile_avatar_image_url, remembered_startup, sha256_pin_digest,
    verify_pin_digest,
};
pub use rate_limit::{
    BackendRateLimitCoordinator, DEFAULT_RETRY_DELAY_MS, MAX_BACKOFF_DELAY_MS, MAX_JITTER_MS,
    MAX_RETRY_AFTER_MS, MAX_SAFE_RETRIES, SAFE_READ_RPC_NAMES, backend_retry_delay_ms,
    backend_retry_delay_ms_with_jitter, is_retryable_backend_response,
    is_safe_backend_retry_request, retry_after_delay_ms, should_apply_backend_cooldown,
};
pub use realtime::{
    COMPANION_EVENTS, HEARTBEAT_EVENT, MAX_RECONNECT_DELAY, PARTY_EVENTS, PHOENIX_TOPIC,
    PhoenixHeartbeatTracker, PhoenixRealtimeClient, RECONNECT_DELAY, RealtimeMessage,
    realtime_url, reconnect_backoff_delay, reconnect_backoff_delay_with_jitter, watch_party_topic,
};
pub use rpc::{
    AddonPushItem, CalendarEpisode, CalendarRemoteSeries, CalendarSeries, CollectionsBlobRow,
    DeviceLinkPollItem, DeviceLinkStartItem, HomeCatalogSettingsBlobRow, LibraryDeltaSyncItem,
    LibrarySyncItem, LibrarySyncKey, MediaServersRow, MemberAccessResponse,
    MembershipOverviewResponse, PartyChatHistory, PartyChatPayload, PartyChatSendResult,
    PartyIdentity, PartyInfo, PartyMedia, PartyMember, PartyPlayback, PartyPreview, PartySnapshot,
    PartySource,
    PluginPushItem, ProviderCredentialPushItem, ProviderCredentialRow,
    RemoteProfileBackgroundCatalogItem, SettingsBlobRow, SyncedLibrary, SyncedServer,
    WatchProgressDeltaSyncEntry, WatchProgressSyncEntry, WatchedDeleteKey, WatchedDeltaSyncItem,
    WatchedSyncItem,
};
pub use sync::{
    ADDONS_PUSH_DEBOUNCE_MS, ALL_CREDENTIAL_PROVIDERS, AddonsSync, CALENDAR_PULL_OVERLAP_MS,
    CALENDAR_PUSH_BATCH_SIZE, CARD_DEPTH_STYLE_SETTINGS_PAYLOAD_KEY,
    COLLECTION_FLOW_DEBOUNCE_MS, COLLECTION_MANUAL_DEBOUNCE_MS,
    COLLECTION_MOBILE_SETTINGS_PAYLOAD_KEY, CONTINUE_WATCHING_SETTINGS_PAYLOAD_KEY,
    CREDENTIAL_BASELINE_NAMESPACE, CUSTOM_POSTER_ENABLED_SCREENS_KEY,
    CUSTOM_POSTER_URL_PATTERN_KEY, CalendarSync, CollectionSync, CredentialBaseline,
    DEBRID_SETTINGS_FEATURE, FLAT_MDBLIST_SETTINGS_NAMESPACE, FLAT_THEME_SETTINGS_NAMESPACE,
    FLAT_TMDB_SETTINGS_NAMESPACE, FOREGROUND_ACTIVITY_PULL_MIN_INTERVAL_MS, FOREGROUND_PULL_DELAY_MS,
    FULL_PULL_MIN_INTERVAL_MS, HOME_CATALOG_PUSH_DEBOUNCE_MS, HomeCatalogSettingsSync,
    LIBRARY_DELTA_PAGE_SIZE, LIBRARY_MUTATION_BATCH_SIZE, LIBRARY_SNAPSHOT_PAGE_SIZE,
    LibraryItemRecord, LibrarySync, MDBLIST_SETTINGS_FEATURE, MEDIA_SERVER_PUSH_DEBOUNCE_MS,
    META_SCREEN_SETTINGS_PAYLOAD_KEY, MOBILE_PROFILE_SETTINGS_BLOB_VERSION, MediaServerSync,
    MediaServerSyncSnapshot, MobileProfileSettingsBlob, MobileProfileSettingsFeatures,
    NOTIFICATIONS_SETTINGS_FEATURE, NotificationsSettingsPayload,
    PERIODIC_NUVIO_SYNC_PULL_INTERVAL_MS, OrderedProfileSyncOps, PLAYER_SETTINGS_FEATURE, PLUGINS_PUSH_DEBOUNCE_MS,
    POSTER_CARD_STYLE_SETTINGS_PAYLOAD_KEY, PROFILE_SETTINGS_PUSH_DEBOUNCE_MS,
    PROVIDER_ANIMESKIP, PROVIDER_API_KEY_FIELD, PROVIDER_CLIENT_ID_FIELD,
    PROVIDER_DEBRID_PREMIUMIZE, PROVIDER_DEBRID_REALDEBRID, PROVIDER_DEBRID_TORBOX,
    PROVIDER_INTRODB, PROVIDER_MDBLIST, PROVIDER_TMDB, PluginsSync, ProfilePullFreshness,
    ProfileSettingsSync, ProfileSyncRequestGate, ProfileSyncRequestKind, ProfileSyncRequestResult,
    ProfileSyncResult, ProfileSyncStep, ProviderCredentialEntry, ProviderCredentialSync,
    REFUSED_SERVER_RETRY_AFTER_MS, REFUSED_SERVER_TYPES_NAMESPACE, RefusedServerTypes,
    SERVER_ITEM_PREFIX, STREAM_BADGE_SETTINGS_FEATURE, SYNC_V4_NAMESPACE_PREFIX, SyncCatalogItem, SyncHomeCatalogPayload,
    SyncManager, SyncPreferenceValue, SyncScope, SyncScopeGuard, SyncServices, SyncStatusEvent,
    THEME_SETTINGS_FEATURE, TMDB_SETTINGS_FEATURE, TRAKT_COMMENTS_SETTINGS_FEATURE,
    TRAKT_SETTINGS_PAYLOAD_KEY, TypedPreferenceMap, WATCH_PROGRESS_DEDUP_WINDOW_MS,
    WATCH_PROGRESS_DELTA_PAGE_SIZE, WATCH_PROGRESS_SNAPSHOT_CONFLICT_TOLERANCE_MS,
    WATCHED_DELTA_PAGE_SIZE, WATCHED_SNAPSHOT_PAGE_SIZE, WatchProgressIdentityReconciliation,
    WatchProgressRecord, WatchProgressSync, WatchedItemRecord, WatchedSync, calendar_pull_since,
    canonical_plugin_list_hash, credential_vault_key, decode_sync_boolean, decode_sync_float,
    decode_sync_int, decode_sync_string, decode_sync_string_set, encode_sync_boolean,
    encode_sync_float, encode_sync_int, encode_sync_string, encode_sync_string_set,
    filter_omitted_feature_keys, is_server_item_id, iso_utc_timestamp,
    merge_collection_json_preserving_unknown, merge_home_catalog_settings_json,
    merge_synced_servers, normalize_watched_marked_at_epoch_ms, now_unix_ms,
    parse_zoned_iso_to_epoch_ms, preserving_local_profile_credentials,
    project_flat_mdblist_to_v4, project_flat_theme_to_v4, project_flat_tmdb_to_v4,
    project_v4_mdblist_to_flat, project_v4_theme_to_flat, project_v4_tmdb_to_flat,
    provider_credential_field, reconcile_local_progress_keys, run_activity_profile_sync,
    run_ordered_profile_sync, server_hash_for_url, server_key, sha256_hex,
    should_replace_progress_snapshot_entry, sync_v4_namespace, watched_item_key, watched_item_type_aliases,
    without_profile_credentials,
};
