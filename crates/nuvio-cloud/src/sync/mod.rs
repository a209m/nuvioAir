//! Cloud sync engine (`SyncManager`, `MobileProfileSettingsBlob` v4, `ProviderCredentialSync`
//! with `P0-14` persisted empty-wipe guard, and all entity sync services incl. `P0-06`).

pub mod credentials;
pub mod entities;
pub mod manager;
pub mod settings_blob;

use std::time::{SystemTime, UNIX_EPOCH};

use nuvio_core::AppError;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::auth::{AuthRepository, AuthState};
use crate::client::SupabaseClient;
use crate::endpoint::normalize_base_url;
use crate::profiles::ProfileRepository;

pub use credentials::{
    ALL_CREDENTIAL_PROVIDERS, CREDENTIAL_BASELINE_NAMESPACE, CredentialBaseline,
    PROVIDER_ANIMESKIP, PROVIDER_API_KEY_FIELD, PROVIDER_CLIENT_ID_FIELD,
    PROVIDER_DEBRID_PREMIUMIZE, PROVIDER_DEBRID_REALDEBRID, PROVIDER_DEBRID_TORBOX,
    PROVIDER_INTRODB, PROVIDER_MDBLIST, PROVIDER_TMDB, ProviderCredentialEntry,
    ProviderCredentialSync, credential_vault_key, provider_credential_field, sha256_hex,
};
pub use entities::{
    ADDONS_PUSH_DEBOUNCE_MS, AddonsSync, CALENDAR_PULL_OVERLAP_MS, CALENDAR_PUSH_BATCH_SIZE,
    COLLECTION_FLOW_DEBOUNCE_MS, COLLECTION_MANUAL_DEBOUNCE_MS, CalendarSync, CollectionSync,
    HOME_CATALOG_PUSH_DEBOUNCE_MS, HomeCatalogSettingsSync, LIBRARY_DELTA_PAGE_SIZE,
    LIBRARY_MUTATION_BATCH_SIZE, LIBRARY_SNAPSHOT_PAGE_SIZE, LibraryItemRecord, LibrarySync,
    MEDIA_SERVER_PUSH_DEBOUNCE_MS, MediaServerSync, MediaServerSyncSnapshot,
    PLUGINS_PUSH_DEBOUNCE_MS, PluginsSync, REFUSED_SERVER_RETRY_AFTER_MS,
    REFUSED_SERVER_TYPES_NAMESPACE, RefusedServerTypes, SyncCatalogItem, SyncHomeCatalogPayload,
    WATCH_PROGRESS_DELTA_PAGE_SIZE, WATCH_PROGRESS_DEDUP_WINDOW_MS,
    WATCH_PROGRESS_SNAPSHOT_CONFLICT_TOLERANCE_MS, WATCHED_DELTA_PAGE_SIZE,
    WATCHED_PENDING_DELETES_NAMESPACE, WATCHED_SNAPSHOT_PAGE_SIZE,
    WatchProgressIdentityReconciliation, WatchProgressRecord,
    WatchProgressSync, WatchedItemRecord, WatchedSync, calendar_pull_since,
    canonical_plugin_list_hash, iso_utc_timestamp, load_watched_pending_deletes_sync,
    merge_collection_json_preserving_unknown,
    merge_home_catalog_settings_json, merge_synced_servers, normalize_watched_marked_at_epoch_ms,
    parse_zoned_iso_to_epoch_ms, reconcile_local_progress_keys, server_key,
    should_replace_progress_snapshot_entry, watched_item_key, watched_item_type_aliases,
};
pub use manager::{
    FOREGROUND_ACTIVITY_PULL_MIN_INTERVAL_MS, FOREGROUND_PULL_DELAY_MS, FULL_PULL_MIN_INTERVAL_MS,
    PERIODIC_NUVIO_SYNC_PULL_INTERVAL_MS, OrderedProfileSyncOps, ProfilePullFreshness, ProfileSyncRequestGate,
    ProfileSyncRequestKind, ProfileSyncRequestResult, ProfileSyncResult, ProfileSyncStep,
    SyncManager, SyncScope, SyncServices, SyncStatusEvent, run_activity_profile_sync,
    run_ordered_profile_sync,
};
pub use settings_blob::{
    COLLECTION_MOBILE_SETTINGS_PAYLOAD_KEY, CONTINUE_WATCHING_SETTINGS_PAYLOAD_KEY,
    CARD_DEPTH_STYLE_SETTINGS_PAYLOAD_KEY, CUSTOM_POSTER_ENABLED_SCREENS_KEY,
    CUSTOM_POSTER_URL_PATTERN_KEY, DEBRID_SETTINGS_FEATURE, FLAT_MDBLIST_SETTINGS_NAMESPACE,
    FLAT_THEME_SETTINGS_NAMESPACE, FLAT_TMDB_SETTINGS_NAMESPACE, MDBLIST_SETTINGS_FEATURE,
    META_SCREEN_SETTINGS_PAYLOAD_KEY, MOBILE_PROFILE_SETTINGS_BLOB_VERSION,
    MobileProfileSettingsBlob, MobileProfileSettingsFeatures, NOTIFICATIONS_SETTINGS_FEATURE,
    NotificationsSettingsPayload, PLAYER_SETTINGS_FEATURE, POSTER_CARD_STYLE_SETTINGS_PAYLOAD_KEY,
    PROFILE_SETTINGS_PUSH_DEBOUNCE_MS, ProfileSettingsSync, STREAM_BADGE_SETTINGS_FEATURE,
    SYNC_V4_NAMESPACE_PREFIX, SyncPreferenceValue, THEME_SETTINGS_FEATURE, TMDB_SETTINGS_FEATURE,
    TRAKT_COMMENTS_SETTINGS_FEATURE, TRAKT_SETTINGS_PAYLOAD_KEY, TypedPreferenceMap,
    decode_sync_boolean, decode_sync_float, decode_sync_int, decode_sync_string,
    decode_sync_string_set, encode_sync_boolean, encode_sync_float, encode_sync_int,
    encode_sync_string, encode_sync_string_set, filter_omitted_feature_keys,
    preserving_local_profile_credentials, project_flat_mdblist_to_v4, project_flat_theme_to_v4,
    project_flat_tmdb_to_v4, project_v4_mdblist_to_flat, project_v4_theme_to_flat,
    project_v4_tmdb_to_flat, sync_v4_namespace, without_profile_credentials,
};

pub const SERVER_ITEM_PREFIX: &str = "srv1:";

/// Returns true for media-server item/content IDs that must never be pushed to Nuvio Supabase.
pub fn is_server_item_id(id: &str) -> bool {
    id.trim().starts_with(SERVER_ITEM_PREFIX)
}

/// Stable 16-hex SHA-256 hash of normalized backend URL for account/server scoping.
pub fn server_hash_for_url(backend_url: &str) -> String {
    let normalized = normalize_base_url(backend_url).to_ascii_lowercase();
    hex::encode(Sha256::digest(normalized.as_bytes()))[..16].to_owned()
}

pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Captured identity + epoch guard preventing stale debounced pushes or in-flight pulls
/// from writing into a switched server, account, or profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncScopeGuard {
    pub server_hash: String,
    pub user_id: String,
    pub profile_id: i32,
    pub profile_epoch: u64,
}

impl SyncScopeGuard {
    pub async fn capture(
        client: &SupabaseClient,
        auth_repo: &AuthRepository,
        profile_repo: &ProfileRepository,
        profile_id: i32,
    ) -> Option<Self> {
        let AuthState::Authenticated {
            user_id,
            is_anonymous: false,
            ..
        } = auth_repo.state()
        else {
            return None;
        };
        if profile_repo.active_profile_index() != profile_id {
            return None;
        }
        let cfg = client.server_config().await;
        Some(Self {
            server_hash: server_hash_for_url(&cfg.backend_url),
            user_id,
            profile_id,
            profile_epoch: profile_repo.profile_epoch(),
        })
    }

    pub async fn is_current(
        &self,
        client: &SupabaseClient,
        auth_repo: &AuthRepository,
        profile_repo: &ProfileRepository,
        cancel: Option<&CancellationToken>,
    ) -> bool {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return false;
        }
        let AuthState::Authenticated {
            user_id,
            is_anonymous: false,
            ..
        } = auth_repo.state()
        else {
            return false;
        };
        if user_id != self.user_id
            || profile_repo.active_profile_index() != self.profile_id
            || profile_repo.profile_epoch() != self.profile_epoch
        {
            return false;
        }
        let cfg = client.server_config().await;
        server_hash_for_url(&cfg.backend_url) == self.server_hash
    }
}

pub(crate) async fn run_blocking<T, F>(label: &'static str, f: F) -> Result<T, AppError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, AppError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AppError::Platform(format!("{label} join error: {e}")))?
}

/// Manages cancellable single-slot debounced push tasks.
#[derive(Default)]
pub(crate) struct DebouncedTaskSlot {
    cancel: std::sync::Mutex<Option<CancellationToken>>,
}

impl DebouncedTaskSlot {
    pub(crate) fn replace(&self) -> CancellationToken {
        let next = CancellationToken::new();
        if let Ok(mut guard) = self.cancel.lock()
            && let Some(prev) = guard.replace(next.clone())
        {
            prev.cancel();
        }
        next
    }

    pub(crate) fn cancel(&self) {
        if let Ok(mut guard) = self.cancel.lock()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
    }
}
