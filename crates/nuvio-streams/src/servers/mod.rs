//! Phase 6C Media Servers: Jellyfin (>= 10.9), Emby (>= 4.7), Plex (v2 PIN + resources),
//! and Silo (v2 device/password + 50% proactive refresh).
//!
//! Strictly NO WebDAV, SMB, or local filesystem providers (1:1 parity with NuvioDesktop 0.1.45-beta).
//! Enforces `P1-07`: real desktop OS platform header (`Windows` / `macOS` / `Linux`) and
//! `direct_play_all = true` for `libmpv`.

pub mod jellyfin;
pub mod matcher;
pub mod models;
pub mod playback;
pub mod plex;
pub mod silo;
pub mod store;
pub mod watched;

pub use jellyfin::{
    EMBY_ID, EMBY_MIN_VERSION, EmbyProvider, JELLYFIN_ID, JELLYFIN_MIN_VERSION, JellyfinProvider,
    MediaBrowserFlavor, MediaBrowserProvider, PublicInfo, is_supported_version,
};
pub use matcher::{
    LibraryIndex, MAX_AIR_DATE_DRIFT_DAYS, SERVER_INDEX_PAGE_SIZE, SERVER_INDEX_TIMEOUT,
    SERVER_LOOKUP_CACHE_LIMIT, SERVER_LOOKUP_TIMEOUT, SERVER_MATCH_CACHE_TTL_MS, ServerMatcher,
    dates_compatible, verified_title_matches,
};
pub use models::{
    ExternalIds, SERVER_HTTP_TIMEOUT, SERVER_ID_PREFIX, ServerCandidate, ServerCapability,
    ServerConnection, ServerDownload, ServerEpisode, ServerEpisodeItem, ServerError, ServerFailure,
    ServerIndexEntry, ServerItemDetails, ServerItemRef, ServerLibrary, ServerMediaFacts,
    ServerMediaKind, ServerPage, ServerPlayMethod, ServerPlaybackEvent, ServerPlaybackEventType,
    ServerPlaybackRequest, ServerPlaybackSession, ServerPlaybackTarget, ServerPlayerCapabilities,
    ServerSession, ServerSignIn, ServerTitle, ServerTitleQuery, ServerTrack, ServerUserState,
    TICKS_PER_MS, build_server_http_client, build_server_url, decode_server_id,
    desktop_client_platform, desktop_default_capabilities, desktop_silo_platform,
    encode_path_segment, encode_server_id, is_server_id, normalize_server_address, query_param_ci,
    sanitize_ascii_header_value, sanitize_header_value,
};
pub use playback::{
    ActivePlaybackTracker, PROGRESS_EVENT_BUFFER, PROGRESS_INTERVAL_MS, PlaybackEventQueue,
    QueuedPlaybackEvent, REPORT_TIMEOUT, RESUME_TIMEOUT, SEEK_THRESHOLD_MS, ServerPlayback,
};
pub use plex::{
    PLEX_ACCOUNT_BASE, PLEX_CLIENTS_BASE, PLEX_ID, PLEX_PRODUCT, PLEX_PROFILE_EXTRA_HEADER,
    PLEX_SESSION_HEADER, PLEX_TOKEN_HEADER, PlexAccount, PlexAddress, PlexClient, PlexHomeUser,
    PlexPin, PlexPinStatus, PlexProvider, PlexServer,
};
pub use silo::{
    SILO_ACCOUNT_REFRESH_MS, SILO_API_MAJOR, SILO_ID, SILO_RENEW_BEFORE_MS, SiloClient, SiloCode,
    SiloCodeStatus, SiloCredential, SiloProfile, SiloProvider, SiloTokens, parse_credential,
    token_for_account,
};
pub use store::{
    MEDIA_SERVER_META_NAMESPACE, MEDIA_SERVER_SYNC_NAMESPACE, ServerStore, ServerSyncSnapshot,
    ServerSyncState, SyncedLibrary, SyncedServer, connection_to_synced, merge_synced_servers,
    server_key, server_refresh_token_vault_key, server_token_vault_key, synced_to_connection,
};
pub use watched::{
    REFUSED_PROVIDER_BACKOFF_MS, RefusedServerTypes, SERVER_WATCHED_BATCH_SIZE, ServerWatched,
};

/// Canonical registered media server provider IDs (strict 1:1 parity: NO WebDAV/SMB/local).
pub const REGISTERED_SERVER_PROVIDERS: [&str; 4] = [JELLYFIN_ID, EMBY_ID, PLEX_ID, SILO_ID];
