//! Exact 1:1 typed wrappers for all 59 Supabase RPC endpoints in `NuvioDesktop 0.1.45-beta`.

use nuvio_core::{
    DEVICE_LOGIN_TYPE, HOME_CATALOG_SETTINGS_PLATFORM, PROFILE_SETTINGS_PLATFORM,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::{SupabaseClient, SupabaseError, parse_json_or_http_error};
use crate::profiles::{
    AvatarCatalogItem, MAX_PROFILES, MemberAvatarCatalogItem, NuvioProfile, PinVerifyResult,
    ProfileLockState, ProfilePushPayload,
};

// ---- Auth / Device DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLinkStartItem {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri_complete: String,
    #[serde(default = "default_poll_interval")]
    pub poll_interval_seconds: i32,
}

fn default_poll_interval() -> i32 {
    3
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLinkPollItem {
    pub status: String,
}

// ---- Membership DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberAccessResponse {
    pub tier: String,
    #[serde(default)]
    pub entitlements: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MembershipOverviewResponse {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub verified_at: Option<String>,
    #[serde(default)]
    pub supporter_since: Option<String>,
    #[serde(default)]
    pub provider_connected: Option<bool>,
    #[serde(default)]
    pub has_subscription: Option<bool>,
    #[serde(default)]
    pub subscription_access_active: Option<bool>,
    #[serde(default)]
    pub subscription_status: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub membership_level: Option<String>,
    #[serde(default)]
    pub current_period_end: Option<String>,
    #[serde(default)]
    pub cancels_at_period_end: Option<bool>,
    #[serde(default)]
    pub monthly_amount_cents: Option<i32>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub has_active_grant: Option<bool>,
    #[serde(default)]
    pub grant_is_lifetime: Option<bool>,
    #[serde(default)]
    pub grant_expires_at: Option<String>,
    #[serde(default)]
    pub grant_kind: Option<String>,
    #[serde(default)]
    pub grant_tier: Option<String>,
    #[serde(default)]
    pub grant_source: Option<String>,
    #[serde(default)]
    pub has_lifetime_grant: Option<bool>,
    #[serde(default)]
    pub lifetime_grant_tier: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteProfileBackgroundCatalogItem {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    pub storage_path: String,
    #[serde(default)]
    pub portrait_storage_path: Option<String>,
    #[serde(default)]
    pub asset_version: i32,
}

// ---- Settings / Credentials / Addons / Plugins / Servers DTOs ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsBlobRow {
    #[serde(default)]
    pub profile_id: i32,
    #[serde(default)]
    pub settings_json: Option<Value>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderCredentialRow {
    pub provider: String,
    pub credential_json: Value,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderCredentialPushItem {
    pub provider: String,
    pub credential_json: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonPushItem {
    pub url: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPushItem {
    pub url: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedLibrary {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedServer {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    pub address: String,
    pub remote_server_id: String,
    pub remote_user_id: String,
    pub user_name: String,
    pub token: String,
    #[serde(default)]
    pub libraries: Vec<SyncedLibrary>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub use_catalog_metadata: bool,
    #[serde(default)]
    pub import_watch_state: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaServersRow {
    #[serde(default)]
    pub servers_json: Vec<SyncedServer>,
}

// ---- Library / Watch Progress / Watched DTOs ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibrarySyncItem {
    pub content_id: String,
    pub content_type: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub poster: Option<String>,
    #[serde(default = "default_poster_shape")]
    pub poster_shape: String,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub release_info: Option<String>,
    #[serde(default)]
    pub imdb_rating: Option<f32>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub addon_base_url: Option<String>,
    #[serde(default)]
    pub added_at: i64,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub status_updated_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryDeltaSyncItem {
    pub event_id: i64,
    pub operation: String,
    pub content_id: String,
    pub content_type: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub poster: Option<String>,
    #[serde(default = "default_poster_shape")]
    pub poster_shape: String,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub release_info: Option<String>,
    #[serde(default)]
    pub imdb_rating: Option<f32>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub addon_base_url: Option<String>,
    #[serde(default)]
    pub added_at: i64,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub status_updated_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySyncKey {
    pub content_id: String,
    pub content_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchProgressSyncEntry {
    pub content_id: String,
    pub content_type: String,
    pub video_id: String,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub last_watched: i64,
    #[serde(default)]
    pub progress_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchProgressDeltaSyncEntry {
    pub event_id: i64,
    pub operation: String,
    pub progress_key: String,
    #[serde(default)]
    pub content_id: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub video_id: String,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub last_watched: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedSyncItem {
    pub content_id: String,
    pub content_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub watched_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedDeltaSyncItem {
    pub event_id: i64,
    pub operation: String,
    pub content_id: String,
    pub content_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub watched_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedDeleteKey {
    pub content_id: String,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
}

// ---- Collections / Home Catalog / Calendar DTOs ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionsBlobRow {
    #[serde(default)]
    pub collections_json: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HomeCatalogSettingsBlobRow {
    #[serde(default)]
    pub profile_id: i32,
    #[serde(default)]
    pub settings_json: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEpisode {
    pub video_id: String,
    pub season: i32,
    pub episode: i32,
    #[serde(default)]
    pub title: Option<String>,
    pub released: String,
    #[serde(default)]
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarSeries {
    pub content_id: String,
    pub content_type: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default)]
    pub episodes: Vec<CalendarEpisode>,
    pub fetched_at: i64,
    pub next_refresh_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarRemoteSeries {
    pub content_id: String,
    #[serde(default = "default_series_type")]
    pub content_type: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub poster: Option<String>,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub episodes: Vec<CalendarEpisode>,
    pub fetched_at: i64,
    pub next_refresh_at: i64,
    #[serde(default)]
    pub updated_at: String,
}

// ---- Watch Party DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyIdentity {
    pub device_id: String,
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub avatar_color: Option<String>,
    #[serde(default)]
    pub profile_index: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartySource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_idx: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binge_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addon_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyMedia {
    #[serde(rename = "type", default, deserialize_with = "null_to_default")]
    pub media_type: String,
    pub meta_id: String,
    #[serde(default, deserialize_with = "null_to_default")]
    pub meta_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i32>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PartySource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartyPlayback {
    pub seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    pub paused: bool,
    pub position_ms: i64,
    #[serde(default = "default_rate", deserialize_with = "null_to_default_rate")]
    pub rate: f32,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_key: Option<String>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub waiting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyMember {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub avatar_color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyPreview {
    #[serde(default)]
    pub media: Option<PartyMedia>,
    #[serde(default)]
    pub host: Option<PartyMember>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub members: i32,
    #[serde(default, deserialize_with = "null_to_default")]
    pub max_members: i32,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartyInfo {
    pub id: String,
    pub code: String,
    #[serde(default)]
    pub host_member_id: Option<String>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub host_only: bool,
    pub media: PartyMedia,
    #[serde(default)]
    pub playback: Option<PartyPlayback>,
    #[serde(
        default = "default_max_members",
        deserialize_with = "null_to_default_max_members"
    )]
    pub max_members: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartySnapshot {
    #[serde(default)]
    pub party: Option<PartyInfo>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub members: Vec<PartyMember>,
    #[serde(default)]
    pub member_id: Option<String>,
    #[serde(default)]
    pub server_time_ms: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub ok: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyChatPayload {
    pub id: i64,
    pub member_id: String,
    #[serde(default, deserialize_with = "null_to_default")]
    pub name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub avatar_color: Option<String>,
    pub body: String,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub sent_at: i64,
    #[serde(default, deserialize_with = "null_to_default")]
    pub mine: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyChatSendResult {
    #[serde(default)]
    pub message: Option<PartyChatPayload>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyChatHistory {
    #[serde(default, deserialize_with = "null_to_default")]
    pub messages: Vec<PartyChatPayload>,
    #[serde(default)]
    pub error: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_poster_shape() -> String {
    "POSTER".to_owned()
}

fn default_series_type() -> String {
    "series".to_owned()
}

fn default_rate() -> f32 {
    1.0
}

fn default_max_members() -> i32 {
    3
}

fn null_to_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn null_to_default_rate<'de, D>(deserializer: D) -> Result<f32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<f32>::deserialize(deserializer)?.unwrap_or_else(default_rate))
}

fn null_to_default_max_members<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<i32>::deserialize(deserializer)?.unwrap_or_else(default_max_members))
}

/// Complete 59-RPC surface matching `a5-accounts-sync-tracking.md` §1.7 verbatim.
impl SupabaseClient {
    // =========================================================
    // 1. Auth / Device (3 RPCs)
    // =========================================================

    pub async fn rpc_start_device_login_session(
        &self,
        device_nonce: &str,
        redirect_base_url: &str,
        device_name: &str,
    ) -> Result<Vec<DeviceLinkStartItem>, SupabaseError> {
        let params = json!({
            "p_device_nonce": device_nonce,
            "p_redirect_base_url": redirect_base_url,
            "p_device_name": device_name,
            "p_device_type": DEVICE_LOGIN_TYPE,
        });
        parse_json_or_http_error(self.rpc_raw("start_device_login_session", Some(&params)).await?)
    }

    pub async fn rpc_poll_tv_login_session(
        &self,
        code: &str,
        device_nonce: &str,
    ) -> Result<Vec<DeviceLinkPollItem>, SupabaseError> {
        let params = json!({
            "p_code": code,
            "p_device_nonce": device_nonce,
        });
        parse_json_or_http_error(self.rpc_raw("poll_tv_login_session", Some(&params)).await?)
    }

    pub async fn rpc_register_current_device(
        &self,
        installation_id: &str,
        client_name: &str,
        client_version: &str,
        platform: &str,
        device_name: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_installation_id": installation_id,
            "p_client_name": client_name,
            "p_client_version": client_version,
            "p_platform": platform,
            "p_device_name": device_name,
        });
        self.rpc_raw("register_current_device", Some(&params)).await?;
        Ok(())
    }

    // =========================================================
    // 2. Profiles & PIN (8 RPCs)
    // =========================================================

    pub async fn rpc_sync_pull_profiles(&self) -> Result<Vec<NuvioProfile>, SupabaseError> {
        parse_json_or_http_error(self.rpc_raw("sync_pull_profiles", None).await?)
    }

    pub async fn rpc_sync_push_profiles(
        &self,
        profiles: &[ProfilePushPayload],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_client_max_profiles": MAX_PROFILES,
            "p_profiles": profiles,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_profiles", Some(&params)).await?;
        Ok(())
    }

    pub async fn rpc_sync_delete_profile_data(
        &self,
        profile_id: i32,
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_delete_profile_data", Some(&params)).await?;
        Ok(())
    }

    pub async fn rpc_verify_profile_pin(
        &self,
        profile_id: i32,
        pin: &str,
    ) -> Result<PinVerifyResult, SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_pin": pin,
        });
        parse_json_or_http_error(self.rpc_raw("verify_profile_pin", Some(&params)).await?)
    }

    pub async fn rpc_set_profile_pin(
        &self,
        profile_id: i32,
        pin: &str,
        current_pin: Option<&str>,
    ) -> Result<(), SupabaseError> {
        let mut obj = serde_json::Map::new();
        obj.insert("p_profile_id".to_owned(), json!(profile_id));
        obj.insert("p_pin".to_owned(), json!(pin));
        if let Some(cur) = current_pin {
            obj.insert("p_current_pin".to_owned(), json!(cur));
        }
        self.rpc_raw("set_profile_pin", Some(&Value::Object(obj))).await?;
        Ok(())
    }

    pub async fn rpc_clear_profile_pin(
        &self,
        profile_id: i32,
        current_pin: Option<&str>,
    ) -> Result<(), SupabaseError> {
        let mut obj = serde_json::Map::new();
        obj.insert("p_profile_id".to_owned(), json!(profile_id));
        if let Some(cur) = current_pin {
            obj.insert("p_current_pin".to_owned(), json!(cur));
        }
        self.rpc_raw("clear_profile_pin", Some(&Value::Object(obj))).await?;
        Ok(())
    }

    pub async fn rpc_clear_profile_pin_with_account_password(
        &self,
        profile_id: i32,
        account_password: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_account_password": account_password,
            "p_profile_id": profile_id,
        });
        self.rpc_raw("clear_profile_pin_with_account_password", Some(&params))
            .await?;
        Ok(())
    }

    pub async fn rpc_sync_pull_profile_locks(&self) -> Result<Vec<ProfileLockState>, SupabaseError> {
        parse_json_or_http_error(self.rpc_raw("sync_pull_profile_locks", None).await?)
    }

    // =========================================================
    // 3. Avatars & Membership (5 RPCs)
    // =========================================================

    pub async fn rpc_get_avatar_catalog(&self) -> Result<Vec<AvatarCatalogItem>, SupabaseError> {
        parse_json_or_http_error(self.rpc_raw("get_avatar_catalog", None).await?)
    }

    pub async fn rpc_get_member_profile_avatar_catalog(
        &self,
    ) -> Result<Vec<MemberAvatarCatalogItem>, SupabaseError> {
        parse_json_or_http_error(
            self.rpc_raw("get_member_profile_avatar_catalog", None)
                .await?,
        )
    }

    pub async fn rpc_get_member_profile_background_catalog(
        &self,
    ) -> Result<Vec<RemoteProfileBackgroundCatalogItem>, SupabaseError> {
        parse_json_or_http_error(
            self.rpc_raw("get_member_profile_background_catalog", None)
                .await?,
        )
    }

    pub async fn rpc_get_my_member_access(
        &self,
    ) -> Result<Vec<MemberAccessResponse>, SupabaseError> {
        parse_json_or_http_error(self.rpc_raw("get_my_member_access", None).await?)
    }

    pub async fn rpc_get_my_membership_overview(
        &self,
    ) -> Result<Vec<MembershipOverviewResponse>, SupabaseError> {
        parse_json_or_http_error(self.rpc_raw("get_my_membership_overview", None).await?)
    }

    // =========================================================
    // 4. Settings & Provider Credentials (4 RPCs)
    // =========================================================

    pub async fn rpc_sync_pull_profile_settings_blob(
        &self,
        profile_id: i32,
    ) -> Result<Vec<SettingsBlobRow>, SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_platform": PROFILE_SETTINGS_PLATFORM,
        });
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_profile_settings_blob", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_push_profile_settings_blob(
        &self,
        profile_id: i32,
        settings_json: &Value,
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_platform": PROFILE_SETTINGS_PLATFORM,
            "p_settings_json": settings_json,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_profile_settings_blob", Some(&params))
            .await?;
        Ok(())
    }

    pub async fn rpc_sync_pull_provider_credentials(
        &self,
        profile_id: i32,
    ) -> Result<Vec<ProviderCredentialRow>, SupabaseError> {
        let params = json!({ "p_profile_id": profile_id });
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_provider_credentials", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_push_provider_credentials(
        &self,
        profile_id: i32,
        credentials: &[ProviderCredentialPushItem],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_credentials": credentials,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_provider_credentials", Some(&params))
            .await?;
        Ok(())
    }

    // =========================================================
    // 5. Addons / Plugins / Media Servers (4 RPCs)
    // =========================================================

    pub async fn rpc_sync_push_addons(
        &self,
        profile_id: i32,
        addons: &[AddonPushItem],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_addons": addons,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_addons", Some(&params)).await?;
        Ok(())
    }

    /// Sends `p_origin_client_id` while `supports_plugins_origin_client_id` is true.
    /// On `PGRST202`, retries once without `p_origin_client_id` and caches `false`
    /// ONLY if that retry succeeds (`P0-06`).
    pub async fn rpc_sync_push_plugins(
        &self,
        profile_id: i32,
        plugins: &[PluginPushItem],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        if self.supports_plugins_origin_client_id() {
            let params_with_origin = json!({
                "p_profile_id": profile_id,
                "p_plugins": plugins,
                "p_origin_client_id": origin_client_id,
            });
            match self
                .rpc_raw("sync_push_plugins", Some(&params_with_origin))
                .await
            {
                Ok(_) => return Ok(()),
                Err(err) if err.is_pgrst202() => {
                    let params_without_origin = json!({
                        "p_profile_id": profile_id,
                        "p_plugins": plugins,
                    });
                    self.rpc_raw("sync_push_plugins", Some(&params_without_origin))
                        .await?;
                    // Flip cache to false ONLY after the fallback retry actually succeeded.
                    self.set_supports_plugins_origin_client_id(false);
                    return Ok(());
                }
                Err(err) => return Err(err),
            }
        }
        let params = json!({
            "p_profile_id": profile_id,
            "p_plugins": plugins,
        });
        self.rpc_raw("sync_push_plugins", Some(&params)).await?;
        Ok(())
    }

    pub async fn rpc_sync_pull_media_servers(
        &self,
        profile_id: i32,
    ) -> Result<Vec<MediaServersRow>, SupabaseError> {
        let params = json!({ "p_profile_id": profile_id });
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_media_servers", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_push_media_servers(
        &self,
        profile_id: i32,
        servers: &[SyncedServer],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_servers": servers,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_media_servers", Some(&params))
            .await?;
        Ok(())
    }

    // =========================================================
    // 6. Library (5 RPCs)
    // =========================================================

    pub async fn rpc_sync_pull_library(
        &self,
        profile_id: i32,
        limit: i32,
        offset: i32,
    ) -> Result<Vec<LibrarySyncItem>, SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_limit": limit,
            "p_offset": offset,
        });
        parse_json_or_http_error(self.rpc_raw("sync_pull_library", Some(&params)).await?)
    }

    pub async fn rpc_sync_get_library_delta_cursor(
        &self,
        profile_id: i32,
    ) -> Result<i64, SupabaseError> {
        let params = json!({ "p_profile_id": profile_id });
        parse_json_or_http_error(
            self.rpc_raw("sync_get_library_delta_cursor", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_pull_library_delta(
        &self,
        profile_id: i32,
        since_event_id: i64,
        limit: i32,
    ) -> Result<Vec<LibraryDeltaSyncItem>, SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_since_event_id": since_event_id,
            "p_limit": limit,
        });
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_library_delta", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_push_library_items(
        &self,
        profile_id: i32,
        items: &[LibrarySyncItem],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_items": items,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_library_items", Some(&params))
            .await?;
        Ok(())
    }

    pub async fn rpc_sync_delete_library_items(
        &self,
        profile_id: i32,
        keys: &[LibrarySyncKey],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_keys": keys,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_delete_library_items", Some(&params))
            .await?;
        Ok(())
    }

    // =========================================================
    // 7. Watch Progress (5 RPCs)
    // =========================================================

    pub async fn rpc_sync_get_watch_progress_delta_cursor(
        &self,
        profile_id: i32,
    ) -> Result<i64, SupabaseError> {
        let params = json!({ "p_profile_id": profile_id });
        parse_json_or_http_error(
            self.rpc_raw("sync_get_watch_progress_delta_cursor", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_pull_watch_progress_delta(
        &self,
        profile_id: i32,
        since_event_id: i64,
        limit: i32,
    ) -> Result<Vec<WatchProgressDeltaSyncEntry>, SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_since_event_id": since_event_id,
            "p_limit": limit,
        });
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_watch_progress_delta", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_pull_watch_progress(
        &self,
        profile_id: i32,
        since_last_watched: Option<i64>,
        limit: Option<i32>,
    ) -> Result<Vec<WatchProgressSyncEntry>, SupabaseError> {
        let mut obj = serde_json::Map::new();
        obj.insert("p_profile_id".to_owned(), json!(profile_id));
        if let Some(since) = since_last_watched {
            obj.insert("p_since_last_watched".to_owned(), json!(since));
        }
        if let Some(lim) = limit {
            obj.insert("p_limit".to_owned(), json!(lim));
        }
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_watch_progress", Some(&Value::Object(obj)))
                .await?,
        )
    }

    pub async fn rpc_sync_push_watch_progress(
        &self,
        profile_id: i32,
        entries: &[WatchProgressSyncEntry],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_entries": entries,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_watch_progress", Some(&params))
            .await?;
        Ok(())
    }

    pub async fn rpc_sync_delete_watch_progress(
        &self,
        profile_id: i32,
        keys: &[String],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_keys": keys,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_delete_watch_progress", Some(&params))
            .await?;
        Ok(())
    }

    // =========================================================
    // 8. Watched Items (5 RPCs)
    // =========================================================

    pub async fn rpc_sync_get_watched_items_delta_cursor(
        &self,
        profile_id: i32,
    ) -> Result<i64, SupabaseError> {
        let params = json!({ "p_profile_id": profile_id });
        parse_json_or_http_error(
            self.rpc_raw("sync_get_watched_items_delta_cursor", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_pull_watched_items_delta(
        &self,
        profile_id: i32,
        since_event_id: i64,
        limit: i32,
    ) -> Result<Vec<WatchedDeltaSyncItem>, SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_since_event_id": since_event_id,
            "p_limit": limit,
        });
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_watched_items_delta", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_pull_watched_items(
        &self,
        profile_id: i32,
        page: i32,
        page_size: i32,
    ) -> Result<Vec<WatchedSyncItem>, SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_page": page,
            "p_page_size": page_size,
        });
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_watched_items", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_push_watched_items(
        &self,
        profile_id: i32,
        items: &[WatchedSyncItem],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_items": items,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_watched_items", Some(&params))
            .await?;
        Ok(())
    }

    pub async fn rpc_sync_delete_watched_items(
        &self,
        profile_id: i32,
        keys: &[WatchedDeleteKey],
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_keys": keys,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_delete_watched_items", Some(&params))
            .await?;
        Ok(())
    }

    // =========================================================
    // 9. Collections / Home Catalog / Calendar (6 RPCs)
    // =========================================================

    pub async fn rpc_sync_pull_collections(
        &self,
        profile_id: i32,
    ) -> Result<Vec<CollectionsBlobRow>, SupabaseError> {
        let params = json!({ "p_profile_id": profile_id });
        parse_json_or_http_error(self.rpc_raw("sync_pull_collections", Some(&params)).await?)
    }

    pub async fn rpc_sync_push_collections(
        &self,
        profile_id: i32,
        collections_json: &Value,
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_collections_json": collections_json,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_collections", Some(&params)).await?;
        Ok(())
    }

    pub async fn rpc_sync_pull_home_catalog_settings(
        &self,
        profile_id: i32,
    ) -> Result<Vec<HomeCatalogSettingsBlobRow>, SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_platform": HOME_CATALOG_SETTINGS_PLATFORM,
        });
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_home_catalog_settings", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_sync_push_home_catalog_settings(
        &self,
        profile_id: i32,
        settings_json: &Value,
        origin_client_id: &str,
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_profile_id": profile_id,
            "p_platform": HOME_CATALOG_SETTINGS_PLATFORM,
            "p_settings_json": settings_json,
            "p_origin_client_id": origin_client_id,
        });
        self.rpc_raw("sync_push_home_catalog_settings", Some(&params))
            .await?;
        Ok(())
    }

    pub async fn rpc_sync_pull_calendar_series(
        &self,
        profile_id: i32,
        since: Option<&str>,
    ) -> Result<Vec<CalendarRemoteSeries>, SupabaseError> {
        let mut obj = serde_json::Map::new();
        obj.insert("p_profile_id".to_owned(), json!(profile_id));
        if let Some(s) = since {
            obj.insert("p_since".to_owned(), json!(s));
        }
        parse_json_or_http_error(
            self.rpc_raw("sync_pull_calendar_series", Some(&Value::Object(obj)))
                .await?,
        )
    }

    pub async fn rpc_sync_push_calendar_series(
        &self,
        profile_id: i32,
        series: &[CalendarSeries],
    ) -> Result<(), SupabaseError> {
        let params = json!({
            "p_series": series,
            "p_profile_id": profile_id,
        });
        self.rpc_raw("sync_push_calendar_series", Some(&params))
            .await?;
        Ok(())
    }

    // =========================================================
    // 10. Watch Party (14 RPCs)
    // =========================================================

    pub async fn rpc_watch_party_create(
        &self,
        identity: &PartyIdentity,
        media: &PartyMedia,
        playback: Option<&PartyPlayback>,
    ) -> Result<PartySnapshot, SupabaseError> {
        self.rpc_watch_party_create_with_limit(identity, media, playback, None)
            .await
    }

    pub async fn rpc_watch_party_create_with_limit(
        &self,
        identity: &PartyIdentity,
        media: &PartyMedia,
        playback: Option<&PartyPlayback>,
        max_members: Option<i32>,
    ) -> Result<PartySnapshot, SupabaseError> {
        let obj = {
            let mut obj = identity_map(identity);
            obj.insert("p_media".to_owned(), serde_json::to_value(media)?);
            obj.insert(
                "p_playback".to_owned(),
                match playback {
                    Some(p) => serde_json::to_value(p)?,
                    None => Value::Null,
                },
            );
            obj
        };
        if let Some(limit) = max_members
            && self.supports_watch_party_max_members()
        {
            let mut with_limit = obj.clone();
            with_limit.insert("p_max_members".to_owned(), json!(limit));
            return match self
                .party_call_with_profile("watch_party_create", identity.profile_index, with_limit)
                .await
            {
                Ok(snapshot) => Ok(snapshot),
                Err(err) if err.is_pgrst202() => {
                    self.set_supports_watch_party_max_members(false);
                    self.party_call_with_profile("watch_party_create", identity.profile_index, obj)
                        .await
                }
                Err(err) => Err(err),
            };
        }
        self.party_call_with_profile("watch_party_create", identity.profile_index, obj)
            .await
    }

    pub async fn rpc_watch_party_join(
        &self,
        code: &str,
        identity: &PartyIdentity,
    ) -> Result<PartySnapshot, SupabaseError> {
        let mut obj = identity_map(identity);
        obj.insert("p_code".to_owned(), json!(code));
        self.party_call_with_profile("watch_party_join", identity.profile_index, obj)
            .await
    }

    pub async fn rpc_watch_party_link_profile(
        &self,
        device_id: &str,
        profile_index: i32,
        member_id: Option<&str>,
    ) -> Result<PartySnapshot, SupabaseError> {
        let mut obj = serde_json::Map::new();
        obj.insert("p_device_id".to_owned(), json!(device_id));
        obj.insert("p_profile_index".to_owned(), json!(profile_index));
        if let Some(m) = member_id {
            obj.insert("p_member_id".to_owned(), json!(m));
        }
        parse_json_or_http_error(
            self.rpc_raw("watch_party_link_profile", Some(&Value::Object(obj)))
                .await?,
        )
    }

    pub async fn rpc_watch_party_preview(&self, code: &str) -> Result<PartyPreview, SupabaseError> {
        let params = json!({ "p_code": code });
        parse_json_or_http_error(self.rpc_raw("watch_party_preview", Some(&params)).await?)
    }

    pub async fn rpc_watch_party_heartbeat(
        &self,
        party_id: &str,
        device_id: &str,
    ) -> Result<PartySnapshot, SupabaseError> {
        let params = json!({
            "p_party_id": party_id,
            "p_device_id": device_id,
        });
        parse_json_or_http_error(self.rpc_raw("watch_party_heartbeat", Some(&params)).await?)
    }

    pub async fn rpc_watch_party_update(
        &self,
        party_id: &str,
        device_id: &str,
        media: Option<&PartyMedia>,
        playback: Option<&PartyPlayback>,
    ) -> Result<PartySnapshot, SupabaseError> {
        let mut obj = serde_json::Map::new();
        obj.insert("p_party_id".to_owned(), json!(party_id));
        obj.insert("p_device_id".to_owned(), json!(device_id));
        if let Some(m) = media {
            obj.insert("p_media".to_owned(), serde_json::to_value(m)?);
        }
        if let Some(p) = playback {
            obj.insert("p_playback".to_owned(), serde_json::to_value(p)?);
        }
        parse_json_or_http_error(
            self.rpc_raw("watch_party_update", Some(&Value::Object(obj)))
                .await?,
        )
    }

    pub async fn rpc_watch_party_leave(
        &self,
        party_id: &str,
        device_id: &str,
    ) -> Result<PartySnapshot, SupabaseError> {
        let params = json!({
            "p_party_id": party_id,
            "p_device_id": device_id,
        });
        parse_json_or_http_error(self.rpc_raw("watch_party_leave", Some(&params)).await?)
    }

    pub async fn rpc_watch_party_end(
        &self,
        party_id: &str,
        device_id: &str,
    ) -> Result<PartySnapshot, SupabaseError> {
        let params = json!({
            "p_party_id": party_id,
            "p_device_id": device_id,
        });
        parse_json_or_http_error(self.rpc_raw("watch_party_end", Some(&params)).await?)
    }

    pub async fn rpc_watch_party_set_host_only(
        &self,
        party_id: &str,
        device_id: &str,
        host_only: bool,
    ) -> Result<PartySnapshot, SupabaseError> {
        let params = json!({
            "p_party_id": party_id,
            "p_device_id": device_id,
            "p_host_only": host_only,
        });
        parse_json_or_http_error(
            self.rpc_raw("watch_party_set_host_only", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_watch_party_remove_member(
        &self,
        party_id: &str,
        device_id: &str,
        member_id: &str,
    ) -> Result<PartySnapshot, SupabaseError> {
        let params = json!({
            "p_party_id": party_id,
            "p_device_id": device_id,
            "p_member_id": member_id,
        });
        parse_json_or_http_error(
            self.rpc_raw("watch_party_remove_member", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_watch_party_send_message(
        &self,
        party_id: &str,
        device_id: &str,
        body: &str,
        client_id: &str,
    ) -> Result<PartyChatSendResult, SupabaseError> {
        let params = json!({
            "p_party_id": party_id,
            "p_device_id": device_id,
            "p_body": body,
            "p_client_id": client_id,
        });
        parse_json_or_http_error(
            self.rpc_raw("watch_party_send_message", Some(&params))
                .await?,
        )
    }

    pub async fn rpc_watch_party_list_messages(
        &self,
        party_id: &str,
        device_id: &str,
        after: Option<i64>,
    ) -> Result<PartyChatHistory, SupabaseError> {
        let mut obj = serde_json::Map::new();
        obj.insert("p_party_id".to_owned(), json!(party_id));
        obj.insert("p_device_id".to_owned(), json!(device_id));
        if let Some(a) = after {
            obj.insert("p_after".to_owned(), json!(a));
        }
        parse_json_or_http_error(
            self.rpc_raw("watch_party_list_messages", Some(&Value::Object(obj)))
                .await?,
        )
    }

    pub async fn rpc_watch_party_clock(&self) -> Result<i64, SupabaseError> {
        let resp = self.rpc_raw("watch_party_clock", None).await?;
        resp.body
            .trim()
            .parse::<i64>()
            .map_err(|e| SupabaseError::InvalidInput(format!("invalid clock response: {e}")))
    }

    pub async fn rpc_watch_party_enabled(&self) -> Result<bool, SupabaseError> {
        let resp = self.rpc_raw("watch_party_enabled", None).await?;
        resp.body
            .trim()
            .parse::<bool>()
            .map_err(|e| SupabaseError::InvalidInput(format!("invalid enabled response: {e}")))
    }

    async fn party_call_with_profile(
        &self,
        function_name: &str,
        profile_index: Option<i32>,
        base_obj: serde_json::Map<String, Value>,
    ) -> Result<PartySnapshot, SupabaseError> {
        let Some(idx) = profile_index else {
            return parse_json_or_http_error(
                self.rpc_raw(function_name, Some(&Value::Object(base_obj)))
                    .await?,
            );
        };
        let mut with_profile = base_obj.clone();
        with_profile.insert("p_profile_index".to_owned(), json!(idx));
        match self
            .rpc_raw(function_name, Some(&Value::Object(with_profile)))
            .await
        {
            Ok(resp) => parse_json_or_http_error(resp),
            Err(err) if err.is_pgrst202() => parse_json_or_http_error(
                self.rpc_raw(function_name, Some(&Value::Object(base_obj)))
                    .await?,
            ),
            Err(err) => Err(err),
        }
    }
}

fn identity_map(identity: &PartyIdentity) -> serde_json::Map<String, Value> {
    let mut obj = serde_json::Map::new();
    obj.insert("p_device_id".to_owned(), json!(identity.device_id));
    obj.insert("p_display_name".to_owned(), json!(identity.display_name));
    obj.insert(
        "p_avatar_url".to_owned(),
        identity.avatar_url.as_deref().map_or(Value::Null, |url| json!(url)),
    );
    obj.insert(
        "p_avatar_color".to_owned(),
        identity
            .avatar_color
            .as_deref()
            .map_or(Value::Null, |color| json!(color)),
    );
    obj
}
