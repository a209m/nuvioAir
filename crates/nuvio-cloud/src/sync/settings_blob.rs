//! `MobileProfileSettingsBlob` v4, typed preference JSON envelopes (`SyncPreferenceJson.kt`),
//! `ProfileSettingsCredentialPolicy.kt` (exact stripping/preservation), and `ProfileSettingsSync`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::auth::AuthRepository;
use crate::client::{SupabaseClient, SupabaseError};
use crate::profiles::ProfileRepository;
use crate::sync::credentials::ProviderCredentialSync;
use crate::sync::{DebouncedTaskSlot, SyncScopeGuard, run_blocking, sha256_hex};

pub const MOBILE_PROFILE_SETTINGS_BLOB_VERSION: i32 = 4;
pub const PROFILE_SETTINGS_PUSH_DEBOUNCE_MS: u64 = 500;
pub const SYNC_V4_NAMESPACE_PREFIX: &str = "sync_v4:";
pub const FLAT_TMDB_SETTINGS_NAMESPACE: &str = "tmdb";
pub const FLAT_MDBLIST_SETTINGS_NAMESPACE: &str = "mdblist";
pub const FLAT_THEME_SETTINGS_NAMESPACE: &str = "theme";

pub fn sync_v4_namespace(feature: &str) -> String {
    format!("{SYNC_V4_NAMESPACE_PREFIX}{feature}")
}

pub const THEME_SETTINGS_FEATURE: &str = "theme_settings";
pub const POSTER_CARD_STYLE_SETTINGS_PAYLOAD_KEY: &str = "poster_card_style_settings_payload";
pub const CUSTOM_POSTER_URL_PATTERN_KEY: &str = "custom_poster_url_pattern";
pub const CUSTOM_POSTER_ENABLED_SCREENS_KEY: &str = "custom_poster_enabled_screens";
pub const CARD_DEPTH_STYLE_SETTINGS_PAYLOAD_KEY: &str = "card_depth_style_settings_payload";
pub const PLAYER_SETTINGS_FEATURE: &str = "player_settings";
pub const STREAM_BADGE_SETTINGS_FEATURE: &str = "stream_badge_settings";
pub const DEBRID_SETTINGS_FEATURE: &str = "debrid_settings";
pub const TMDB_SETTINGS_FEATURE: &str = "tmdb_settings";
pub const MDBLIST_SETTINGS_FEATURE: &str = "mdblist_settings";
pub const META_SCREEN_SETTINGS_PAYLOAD_KEY: &str = "meta_screen_settings_payload";
pub const COLLECTION_MOBILE_SETTINGS_PAYLOAD_KEY: &str = "collection_mobile_settings_payload";
pub const CONTINUE_WATCHING_SETTINGS_PAYLOAD_KEY: &str = "continue_watching_settings_payload";
pub const TRAKT_SETTINGS_PAYLOAD_KEY: &str = "trakt_settings_payload";
pub const TRAKT_COMMENTS_SETTINGS_FEATURE: &str = "trakt_comments_settings";
pub const NOTIFICATIONS_SETTINGS_FEATURE: &str = "notifications_settings";

const OMITTED_THEME_KEYS: &[&str] = &["selected_app_language"];
const OMITTED_STREAM_BADGE_KEYS: &[&str] = &["show_addon_logo"];

const PLAYER_CREDENTIAL_KEYS: &[&str] = &["animeskip_client_id", "introdb_api_key"];
const DEBRID_CREDENTIAL_KEYS: &[&str] = &[
    "debrid_torbox_api_key",
    "debrid_premiumize_api_key",
    "debrid_real_debrid_api_key",
];
const TMDB_CREDENTIAL_KEYS: &[&str] = &["tmdb_api_key"];
const MDBLIST_CREDENTIAL_KEYS: &[&str] = &["mdblist_api_key"];

fn credential_keys_for_feature(feature: &str) -> &'static [&'static str] {
    match feature {
        PLAYER_SETTINGS_FEATURE => PLAYER_CREDENTIAL_KEYS,
        DEBRID_SETTINGS_FEATURE => DEBRID_CREDENTIAL_KEYS,
        TMDB_SETTINGS_FEATURE => TMDB_CREDENTIAL_KEYS,
        MDBLIST_SETTINGS_FEATURE => MDBLIST_CREDENTIAL_KEYS,
        _ => &[],
    }
}

/// Typed preference JSON envelope (`SyncPreferenceJson.kt`).
#[derive(Debug, Clone, PartialEq)]
pub enum SyncPreferenceValue {
    String(String),
    Boolean(bool),
    Int(i32),
    Float(f32),
    StringSet(Vec<String>),
}

impl SyncPreferenceValue {
    pub fn string_set(values: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut cleaned: Vec<String> = values
            .into_iter()
            .map(Into::into)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        cleaned.sort();
        cleaned.dedup();
        Self::StringSet(cleaned)
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::String(v) => serde_json::json!({ "type": "string", "value": v }),
            Self::Boolean(v) => serde_json::json!({ "type": "boolean", "value": v }),
            Self::Int(v) => serde_json::json!({ "type": "int", "value": v }),
            Self::Float(v) => serde_json::json!({ "type": "float", "value": v }),
            Self::StringSet(values) => {
                let mut sorted: Vec<String> = values
                    .iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                sorted.sort();
                sorted.dedup();
                serde_json::json!({ "type": "string_set", "value": sorted })
            }
        }
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let kind = obj.get("type")?.as_str()?;
        let val = obj.get("value")?;
        match kind {
            "string" => val.as_str().map(|s| Self::String(s.to_owned())),
            "boolean" => val.as_bool().map(Self::Boolean),
            "int" => val
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .map(Self::Int),
            "float" => val.as_f64().map(|n| Self::Float(n as f32)),
            "string_set" => {
                let arr = val.as_array()?;
                let mut out: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                out.sort();
                out.dedup();
                Some(Self::StringSet(out))
            }
            _ => None,
        }
    }
}

pub type TypedPreferenceMap = Map<String, Value>;

pub fn encode_sync_string(value: impl Into<String>) -> Value {
    SyncPreferenceValue::String(value.into()).to_json()
}

pub fn encode_sync_boolean(value: bool) -> Value {
    SyncPreferenceValue::Boolean(value).to_json()
}

pub fn encode_sync_int(value: i32) -> Value {
    SyncPreferenceValue::Int(value).to_json()
}

pub fn encode_sync_float(value: f32) -> Value {
    SyncPreferenceValue::Float(value).to_json()
}

pub fn encode_sync_string_set(values: impl IntoIterator<Item = impl Into<String>>) -> Value {
    SyncPreferenceValue::string_set(values).to_json()
}

pub fn decode_sync_string(map: &TypedPreferenceMap, key: &str) -> Option<String> {
    match SyncPreferenceValue::from_json(map.get(key)?)? {
        SyncPreferenceValue::String(v) => Some(v),
        _ => None,
    }
}

pub fn decode_sync_boolean(map: &TypedPreferenceMap, key: &str) -> Option<bool> {
    match SyncPreferenceValue::from_json(map.get(key)?)? {
        SyncPreferenceValue::Boolean(v) => Some(v),
        _ => None,
    }
}

pub fn decode_sync_int(map: &TypedPreferenceMap, key: &str) -> Option<i32> {
    match SyncPreferenceValue::from_json(map.get(key)?)? {
        SyncPreferenceValue::Int(v) => Some(v),
        _ => None,
    }
}

pub fn decode_sync_float(map: &TypedPreferenceMap, key: &str) -> Option<f32> {
    match SyncPreferenceValue::from_json(map.get(key)?)? {
        SyncPreferenceValue::Float(v) => Some(v),
        _ => None,
    }
}

pub fn decode_sync_string_set(map: &TypedPreferenceMap, key: &str) -> Option<Vec<String>> {
    match SyncPreferenceValue::from_json(map.get(key)?)? {
        SyncPreferenceValue::StringSet(v) => Some(v),
        _ => None,
    }
}

/// Drops platform-local keys that must never sync (`selected_app_language`, `show_addon_logo`).
pub fn filter_omitted_feature_keys(feature: &str, payload: &TypedPreferenceMap) -> TypedPreferenceMap {
    let omitted: &[&str] = match feature {
        THEME_SETTINGS_FEATURE => OMITTED_THEME_KEYS,
        STREAM_BADGE_SETTINGS_FEATURE => OMITTED_STREAM_BADGE_KEYS,
        _ => &[],
    };
    if omitted.is_empty() {
        return payload.clone();
    }
    payload
        .iter()
        .filter(|(k, _)| !omitted.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Strips credential keys from feature maps on push (`ProfileSettingsCredentialPolicy.kt`).
pub fn without_profile_credentials(feature: &str, payload: &TypedPreferenceMap) -> TypedPreferenceMap {
    let keys = credential_keys_for_feature(feature);
    if keys.is_empty() || !payload.keys().any(|k| keys.contains(&k.as_str())) {
        return payload.clone();
    }
    payload
        .iter()
        .filter(|(k, _)| !keys.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// On pull, preserves local credential keys for all features EXCEPT `tmdb_settings`,
/// where `tmdb_api_key` is stripped in **both** directions (matching `ProfileSettingsCredentialPolicy.kt`).
pub fn preserving_local_profile_credentials(
    feature: &str,
    remote_payload: &TypedPreferenceMap,
    local_payload: &TypedPreferenceMap,
) -> TypedPreferenceMap {
    if feature == TMDB_SETTINGS_FEATURE {
        return without_profile_credentials(feature, remote_payload);
    }
    let keys = credential_keys_for_feature(feature);
    if keys.is_empty() {
        return remote_payload.clone();
    }
    let mut merged = remote_payload.clone();
    for key in keys {
        match local_payload.get(*key) {
            Some(local_val) => {
                merged.insert((*key).to_owned(), local_val.clone());
            }
            None => {
                merged.remove(*key);
            }
        }
    }
    merged
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NotificationsSettingsPayload {
    #[serde(default)]
    pub episode_release_alerts_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MobileProfileSettingsFeatures {
    #[serde(default)]
    pub theme_settings: TypedPreferenceMap,
    #[serde(default)]
    pub poster_card_style_settings_payload: String,
    #[serde(default)]
    pub custom_poster_url_pattern: String,
    #[serde(default)]
    pub custom_poster_enabled_screens: String,
    #[serde(default)]
    pub card_depth_style_settings_payload: String,
    #[serde(default)]
    pub player_settings: TypedPreferenceMap,
    #[serde(default)]
    pub stream_badge_settings: TypedPreferenceMap,
    #[serde(default)]
    pub debrid_settings: TypedPreferenceMap,
    #[serde(default)]
    pub tmdb_settings: TypedPreferenceMap,
    #[serde(default)]
    pub mdblist_settings: TypedPreferenceMap,
    #[serde(default)]
    pub meta_screen_settings_payload: String,
    #[serde(default)]
    pub collection_mobile_settings_payload: String,
    #[serde(default)]
    pub continue_watching_settings_payload: String,
    #[serde(default)]
    pub trakt_settings_payload: String,
    #[serde(default)]
    pub trakt_comments_settings: TypedPreferenceMap,
    #[serde(default)]
    pub notifications_settings: NotificationsSettingsPayload,
}

impl MobileProfileSettingsFeatures {
    /// Returns a push-safe copy omitting `selected_app_language`, `show_addon_logo`,
    /// and all 7 credential keys via `ProfileSettingsCredentialPolicy`.
    pub fn sanitized_for_push(&self) -> Self {
        Self {
            theme_settings: filter_omitted_feature_keys(THEME_SETTINGS_FEATURE, &self.theme_settings),
            poster_card_style_settings_payload: self.poster_card_style_settings_payload.trim().to_owned(),
            custom_poster_url_pattern: self.custom_poster_url_pattern.trim().to_owned(),
            custom_poster_enabled_screens: self.custom_poster_enabled_screens.trim().to_owned(),
            card_depth_style_settings_payload: self.card_depth_style_settings_payload.trim().to_owned(),
            player_settings: without_profile_credentials(PLAYER_SETTINGS_FEATURE, &self.player_settings),
            stream_badge_settings: filter_omitted_feature_keys(
                STREAM_BADGE_SETTINGS_FEATURE,
                &self.stream_badge_settings,
            ),
            debrid_settings: without_profile_credentials(DEBRID_SETTINGS_FEATURE, &self.debrid_settings),
            tmdb_settings: without_profile_credentials(TMDB_SETTINGS_FEATURE, &self.tmdb_settings),
            mdblist_settings: without_profile_credentials(MDBLIST_SETTINGS_FEATURE, &self.mdblist_settings),
            meta_screen_settings_payload: self.meta_screen_settings_payload.trim().to_owned(),
            collection_mobile_settings_payload: self.collection_mobile_settings_payload.trim().to_owned(),
            continue_watching_settings_payload: self.continue_watching_settings_payload.trim().to_owned(),
            trakt_settings_payload: self.trakt_settings_payload.trim().to_owned(),
            trakt_comments_settings: self.trakt_comments_settings.clone(),
            notifications_settings: self.notifications_settings.clone(),
        }
    }

    /// Merges an incoming remote blob into local features preserving local credentials
    /// (stripping `tmdb_api_key` in both directions) and omitted local keys.
    pub fn merge_from_remote(&self, remote: &Self) -> Self {
        let mut theme_merged =
            filter_omitted_feature_keys(THEME_SETTINGS_FEATURE, &remote.theme_settings);
        for key in OMITTED_THEME_KEYS {
            if let Some(v) = self.theme_settings.get(*key) {
                theme_merged.insert((*key).to_owned(), v.clone());
            }
        }
        let mut stream_badge_merged = filter_omitted_feature_keys(
            STREAM_BADGE_SETTINGS_FEATURE,
            &remote.stream_badge_settings,
        );
        for key in OMITTED_STREAM_BADGE_KEYS {
            if let Some(v) = self.stream_badge_settings.get(*key) {
                stream_badge_merged.insert((*key).to_owned(), v.clone());
            }
        }
        Self {
            theme_settings: theme_merged,
            poster_card_style_settings_payload: remote.poster_card_style_settings_payload.clone(),
            custom_poster_url_pattern: remote.custom_poster_url_pattern.clone(),
            custom_poster_enabled_screens: remote.custom_poster_enabled_screens.clone(),
            card_depth_style_settings_payload: remote.card_depth_style_settings_payload.clone(),
            player_settings: preserving_local_profile_credentials(
                PLAYER_SETTINGS_FEATURE,
                &remote.player_settings,
                &self.player_settings,
            ),
            stream_badge_settings: stream_badge_merged,
            debrid_settings: preserving_local_profile_credentials(
                DEBRID_SETTINGS_FEATURE,
                &remote.debrid_settings,
                &self.debrid_settings,
            ),
            tmdb_settings: preserving_local_profile_credentials(
                TMDB_SETTINGS_FEATURE,
                &remote.tmdb_settings,
                &self.tmdb_settings,
            ),
            mdblist_settings: preserving_local_profile_credentials(
                MDBLIST_SETTINGS_FEATURE,
                &remote.mdblist_settings,
                &self.mdblist_settings,
            ),
            meta_screen_settings_payload: remote.meta_screen_settings_payload.clone(),
            collection_mobile_settings_payload: remote.collection_mobile_settings_payload.clone(),
            continue_watching_settings_payload: remote.continue_watching_settings_payload.clone(),
            trakt_settings_payload: remote.trakt_settings_payload.clone(),
            trakt_comments_settings: remote.trakt_comments_settings.clone(),
            notifications_settings: remote.notifications_settings.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MobileProfileSettingsBlob {
    #[serde(default = "default_blob_version")]
    pub version: i32,
    #[serde(default)]
    pub features: MobileProfileSettingsFeatures,
}

fn default_blob_version() -> i32 {
    MOBILE_PROFILE_SETTINGS_BLOB_VERSION
}

impl Default for MobileProfileSettingsBlob {
    fn default() -> Self {
        Self {
            version: MOBILE_PROFILE_SETTINGS_BLOB_VERSION,
            features: MobileProfileSettingsFeatures::default(),
        }
    }
}

impl MobileProfileSettingsBlob {
    pub fn sanitized_for_push(&self) -> Self {
        Self {
            version: MOBILE_PROFILE_SETTINGS_BLOB_VERSION,
            features: self.features.sanitized_for_push(),
        }
    }

    pub fn canonical_signature(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_default();
        sha256_hex(&json)
    }
}

struct SettingsSyncState {
    skip_next_push_signature: Option<String>,
    last_synced_signature: Option<String>,
    is_applying_remote: bool,
}

/// Syncs `MobileProfileSettingsBlob` v4 to SQLite `profile_settings` and Supabase RPCs
/// using `PROFILE_SETTINGS_PLATFORM` (`"desktop"`), echo suppression, and `500ms` debounce.
pub struct ProfileSettingsSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    credentials_sync: Option<Arc<ProviderCredentialSync>>,
    sync_mutex: Mutex<()>,
    state: std::sync::Mutex<SettingsSyncState>,
    debounce_slot: DebouncedTaskSlot,
    debounce_duration: Duration,
}

impl ProfileSettingsSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            credentials_sync: None,
            sync_mutex: Mutex::new(()),
            state: std::sync::Mutex::new(SettingsSyncState {
                skip_next_push_signature: None,
                last_synced_signature: None,
                is_applying_remote: false,
            }),
            debounce_slot: DebouncedTaskSlot::default(),
            debounce_duration: Duration::from_millis(PROFILE_SETTINGS_PUSH_DEBOUNCE_MS),
        })
    }

    pub fn with_credentials_sync(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
        credentials_sync: Arc<ProviderCredentialSync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            credentials_sync: Some(credentials_sync),
            sync_mutex: Mutex::new(()),
            state: std::sync::Mutex::new(SettingsSyncState {
                skip_next_push_signature: None,
                last_synced_signature: None,
                is_applying_remote: false,
            }),
            debounce_slot: DebouncedTaskSlot::default(),
            debounce_duration: Duration::from_millis(PROFILE_SETTINGS_PUSH_DEBOUNCE_MS),
        })
    }

    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce_duration = debounce;
        self
    }

    pub async fn export_local_blob(&self, profile_id: i32) -> Result<MobileProfileSettingsBlob, AppError> {
        let storage = self.storage.clone();
        run_blocking("export_settings_blob", move || load_local_blob_sync(&storage, profile_id)).await
    }

    pub async fn save_local_blob(
        &self,
        profile_id: i32,
        blob: &MobileProfileSettingsBlob,
    ) -> Result<(), AppError> {
        let storage = self.storage.clone();
        let owned = blob.clone();
        run_blocking("save_settings_blob", move || save_local_blob_sync(&storage, profile_id, &owned)).await
    }

    /// Suppresses spurious echo pushes on profile switch and cascades to `ProviderCredentialSync`.
    pub async fn on_profile_changed(&self, profile_id: i32) {
        self.debounce_slot.cancel();
        let sig = self
            .export_local_blob(profile_id)
            .await
            .ok()
            .map(|b| b.sanitized_for_push().canonical_signature());
        if let Ok(mut guard) = self.state.lock() {
            guard.skip_next_push_signature = sig.clone();
            guard.last_synced_signature = sig;
        }
        if let Some(creds) = &self.credentials_sync {
            creds.on_profile_changed(profile_id).await;
        }
    }

    pub fn clear_account_state(&self) {
        self.debounce_slot.cancel();
        if let Ok(mut guard) = self.state.lock() {
            guard.skip_next_push_signature = None;
            guard.last_synced_signature = None;
            guard.is_applying_remote = false;
        }
    }

    pub fn skip_next_push_signature(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|g| g.skip_next_push_signature.clone())
    }

    pub async fn pull(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        self.pull_guarded(profile_id, None).await
    }

    pub async fn pull_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };

        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let local_blob = self.export_local_blob(profile_id).await?;
        let local_sig = local_blob.sanitized_for_push().canonical_signature();
        let rows = self.client.rpc_sync_pull_profile_settings_blob(profile_id).await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let Some(remote_json) = rows.into_iter().next().and_then(|r| r.settings_json) else {
            return Ok(false);
        };
        let remote_blob: MobileProfileSettingsBlob = serde_json::from_value(remote_json)?;
        let remote_sig = remote_blob.sanitized_for_push().canonical_signature();
        if remote_sig == local_sig {
            return Ok(false);
        }

        let merged = MobileProfileSettingsBlob {
            version: MOBILE_PROFILE_SETTINGS_BLOB_VERSION,
            features: local_blob.features.merge_from_remote(&remote_blob.features),
        };
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        if let Ok(mut st) = self.state.lock() {
            st.is_applying_remote = true;
        }
        let save_res = self.save_local_blob(profile_id, &merged).await;
        let merged_sig = merged.sanitized_for_push().canonical_signature();
        if let Ok(mut st) = self.state.lock() {
            st.is_applying_remote = false;
            if save_res.is_ok() {
                st.skip_next_push_signature = Some(merged_sig.clone());
                st.last_synced_signature = Some(merged_sig);
            }
        }
        save_res?;
        Ok(true)
    }

    pub async fn push_current(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        self.push_with_guard(&guard, None).await
    }

    /// Schedules a `500ms` debounced push capturing `(server_hash, user_id, profile_id, profile_epoch)`.
    /// Drops the push if any scope component changed or if signature matches `skip_next_push_signature`.
    pub async fn schedule_push(self: &Arc<Self>, profile_id: i32) -> Option<tokio::task::JoinHandle<bool>> {
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await?;
        let token = self.debounce_slot.replace();
        let delay = self.debounce_duration;
        let this = self.clone();
        Some(tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => false,
                _ = tokio::time::sleep(delay) => {
                    this.push_with_guard(&guard, Some(&token)).await.unwrap_or(false)
                }
            }
        }))
    }

    async fn push_with_guard(
        &self,
        guard: &SyncScopeGuard,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let blob = self.export_local_blob(guard.profile_id).await?;
        let sanitized = blob.sanitized_for_push();
        let sig = sanitized.canonical_signature();

        {
            let mut st = self
                .state
                .lock()
                .map_err(|_| AppError::Platform("settings sync mutex poisoned".to_owned()))?;
            if st.is_applying_remote {
                return Ok(false);
            }
            // Clear unconditionally on next observer cycle so A -> B -> A edits are never swallowed.
            if let Some(skip_sig) = st.skip_next_push_signature.take()
                && skip_sig == sig
            {
                st.last_synced_signature = Some(sig);
                return Ok(false);
            }
            if st.last_synced_signature.as_deref() == Some(sig.as_str()) {
                return Ok(false);
            }
        }

        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let origin_id = self.client.origin_client_id().await?;
        let json_val = serde_json::to_value(&sanitized)?;
        self.client
            .rpc_sync_push_profile_settings_blob(guard.profile_id, &json_val, &origin_id)
            .await?;
        if let Ok(mut st) = self.state.lock() {
            st.last_synced_signature = Some(sig);
        }
        Ok(true)
    }
}

const TMDB_FLAT_BOOL_KEYS: &[&str] = &[
    "enabled",
    "use_trailers",
    "use_artwork",
    "use_basic_info",
    "use_details",
    "use_credits",
    "use_productions",
    "use_networks",
    "use_episodes",
    "use_season_posters",
    "use_more_like_this",
    "use_collections",
];

const MDBLIST_FLAT_BOOL_KEYS: &[&str] = &[
    "enabled",
    "use_imdb",
    "use_tmdb",
    "use_tomatoes",
    "use_metacritic",
    "use_trakt",
    "use_letterboxd",
    "use_audience",
    "use_mal",
    "show_on_hero",
];

pub fn project_v4_tmdb_to_flat(v4: &TypedPreferenceMap) -> Map<String, Value> {
    let mut out = Map::new();
    for &key in TMDB_FLAT_BOOL_KEYS {
        if let Some(v) = decode_sync_boolean(v4, key) {
            out.insert(key.to_owned(), Value::Bool(v));
        }
    }
    if let Some(lang) = decode_sync_string(v4, "language") {
        out.insert("language".to_owned(), Value::String(lang));
    }
    out
}

pub fn project_flat_tmdb_to_v4(flat: &Map<String, Value>) -> TypedPreferenceMap {
    let mut out = Map::new();
    for &key in TMDB_FLAT_BOOL_KEYS {
        if let Some(v) = flat.get(key).and_then(Value::as_bool) {
            out.insert(key.to_owned(), encode_sync_boolean(v));
        }
    }
    if let Some(lang) = flat.get("language").and_then(Value::as_str) {
        out.insert("language".to_owned(), encode_sync_string(lang));
    }
    out
}

pub fn project_v4_mdblist_to_flat(v4: &TypedPreferenceMap) -> Map<String, Value> {
    let mut out = Map::new();
    for &key in MDBLIST_FLAT_BOOL_KEYS {
        if let Some(v) = decode_sync_boolean(v4, key) {
            out.insert(key.to_owned(), Value::Bool(v));
        }
    }
    if let Some(threshold) = decode_sync_int(v4, "watched_threshold_percent")
        && let Ok(v) = u8::try_from(threshold)
    {
        out.insert("watched_threshold_percent".to_owned(), Value::from(v));
    }
    if let Some(raw_order) = decode_sync_string(v4, "rating_order") {
        let items: Vec<Value> = raw_order
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_owned()))
            .collect();
        if !items.is_empty() {
            out.insert("rating_order".to_owned(), Value::Array(items));
        }
    } else if let Some(items) = decode_sync_string_set(v4, "rating_order") {
        out.insert(
            "rating_order".to_owned(),
            Value::Array(items.into_iter().map(Value::String).collect()),
        );
    }
    out
}

pub fn project_flat_mdblist_to_v4(flat: &Map<String, Value>) -> TypedPreferenceMap {
    let mut out = Map::new();
    for &key in MDBLIST_FLAT_BOOL_KEYS {
        if let Some(v) = flat.get(key).and_then(Value::as_bool) {
            out.insert(key.to_owned(), encode_sync_boolean(v));
        }
    }
    if let Some(threshold) = flat
        .get("watched_threshold_percent")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
    {
        out.insert(
            "watched_threshold_percent".to_owned(),
            encode_sync_int(threshold),
        );
    }
    if let Some(arr) = flat.get("rating_order").and_then(Value::as_array) {
        let joined = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(",");
        if !joined.is_empty() {
            out.insert("rating_order".to_owned(), encode_sync_string(joined));
        }
    }
    out
}

pub fn project_v4_theme_to_flat(v4: &TypedPreferenceMap) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(theme_id) = decode_sync_string(v4, "theme_id") {
        out.insert("theme_id".to_owned(), Value::String(theme_id));
    }
    if let Some(amoled) = decode_sync_boolean(v4, "amoled") {
        out.insert("amoled".to_owned(), Value::Bool(amoled));
    }
    if let Some(raw_grad) = decode_sync_string(v4, "custom_gradient") {
        let colors: Vec<Value> = raw_grad
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_owned()))
            .collect();
        if colors.len() == 3 {
            out.insert("custom_gradient".to_owned(), Value::Array(colors));
        }
    }
    out
}

pub fn project_flat_theme_to_v4(flat: &Map<String, Value>) -> TypedPreferenceMap {
    let mut out = Map::new();
    if let Some(theme_id) = flat.get("theme_id").and_then(Value::as_str) {
        out.insert("theme_id".to_owned(), encode_sync_string(theme_id));
    }
    if let Some(amoled) = flat.get("amoled").and_then(Value::as_bool) {
        out.insert("amoled".to_owned(), encode_sync_boolean(amoled));
    }
    if let Some(arr) = flat.get("custom_gradient").and_then(Value::as_array) {
        let colors: Vec<&str> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if colors.len() == 3 {
            out.insert(
                "custom_gradient".to_owned(),
                encode_sync_string(colors.join(",")),
            );
        }
    }
    out
}

fn load_flat_object(storage: &AppStorage, profile_id: i64, namespace: &str) -> Result<Map<String, Value>, AppError> {
    Ok(storage
        .get_profile_setting(profile_id, namespace)?
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default())
}

fn merge_and_save_flat_object(
    storage: &AppStorage,
    profile_id: i64,
    namespace: &str,
    projected: Map<String, Value>,
) -> Result<(), AppError> {
    if projected.is_empty() {
        return Ok(());
    }
    let mut existing = load_flat_object(storage, profile_id, namespace)?;
    for (k, v) in projected {
        existing.insert(k, v);
    }
    storage.set_profile_setting(profile_id, namespace, &serde_json::to_string(&existing)?)
}

fn overlay_map(base: &mut TypedPreferenceMap, overlay: TypedPreferenceMap) {
    for (k, v) in overlay {
        base.insert(k, v);
    }
}

fn load_local_blob_sync(
    storage: &AppStorage,
    profile_id: i32,
) -> Result<MobileProfileSettingsBlob, AppError> {
    let pid = profile_id as i64;
    let load_map = |ns: &str| -> Result<TypedPreferenceMap, AppError> {
        let v4_ns = sync_v4_namespace(ns);
        match storage.get_profile_setting(pid, &v4_ns)? {
            Some(raw) => Ok(serde_json::from_str::<TypedPreferenceMap>(&raw).unwrap_or_default()),
            None => Ok(Map::new()),
        }
    };
    let load_str = |ns: &str| -> Result<String, AppError> {
        let v4_ns = sync_v4_namespace(ns);
        Ok(storage.get_profile_setting(pid, &v4_ns)?.unwrap_or_default())
    };
    let notifications_settings = storage
        .get_profile_setting(pid, &sync_v4_namespace(NOTIFICATIONS_SETTINGS_FEATURE))?
        .and_then(|raw| serde_json::from_str::<NotificationsSettingsPayload>(&raw).ok())
        .unwrap_or_default();

    let mut theme_settings = load_map(THEME_SETTINGS_FEATURE)?;
    overlay_map(
        &mut theme_settings,
        project_flat_theme_to_v4(&load_flat_object(storage, pid, FLAT_THEME_SETTINGS_NAMESPACE)?),
    );
    let mut tmdb_settings = load_map(TMDB_SETTINGS_FEATURE)?;
    overlay_map(
        &mut tmdb_settings,
        project_flat_tmdb_to_v4(&load_flat_object(storage, pid, FLAT_TMDB_SETTINGS_NAMESPACE)?),
    );
    let mut mdblist_settings = load_map(MDBLIST_SETTINGS_FEATURE)?;
    overlay_map(
        &mut mdblist_settings,
        project_flat_mdblist_to_v4(&load_flat_object(storage, pid, FLAT_MDBLIST_SETTINGS_NAMESPACE)?),
    );

    Ok(MobileProfileSettingsBlob {
        version: MOBILE_PROFILE_SETTINGS_BLOB_VERSION,
        features: MobileProfileSettingsFeatures {
            theme_settings,
            poster_card_style_settings_payload: load_str(POSTER_CARD_STYLE_SETTINGS_PAYLOAD_KEY)?,
            custom_poster_url_pattern: load_str(CUSTOM_POSTER_URL_PATTERN_KEY)?,
            custom_poster_enabled_screens: load_str(CUSTOM_POSTER_ENABLED_SCREENS_KEY)?,
            card_depth_style_settings_payload: load_str(CARD_DEPTH_STYLE_SETTINGS_PAYLOAD_KEY)?,
            player_settings: load_map(PLAYER_SETTINGS_FEATURE)?,
            stream_badge_settings: load_map(STREAM_BADGE_SETTINGS_FEATURE)?,
            debrid_settings: load_map(DEBRID_SETTINGS_FEATURE)?,
            tmdb_settings,
            mdblist_settings,
            meta_screen_settings_payload: load_str(META_SCREEN_SETTINGS_PAYLOAD_KEY)?,
            collection_mobile_settings_payload: load_str(COLLECTION_MOBILE_SETTINGS_PAYLOAD_KEY)?,
            continue_watching_settings_payload: load_str(CONTINUE_WATCHING_SETTINGS_PAYLOAD_KEY)?,
            trakt_settings_payload: load_str(TRAKT_SETTINGS_PAYLOAD_KEY)?,
            trakt_comments_settings: load_map(TRAKT_COMMENTS_SETTINGS_FEATURE)?,
            notifications_settings,
        },
    })
}

fn save_local_blob_sync(
    storage: &AppStorage,
    profile_id: i32,
    blob: &MobileProfileSettingsBlob,
) -> Result<(), AppError> {
    let pid = profile_id as i64;
    storage.ensure_profile_exists(pid)?;
    let f = &blob.features;
    let map_entries: &[(&str, &TypedPreferenceMap)] = &[
        (THEME_SETTINGS_FEATURE, &f.theme_settings),
        (PLAYER_SETTINGS_FEATURE, &f.player_settings),
        (STREAM_BADGE_SETTINGS_FEATURE, &f.stream_badge_settings),
        (DEBRID_SETTINGS_FEATURE, &f.debrid_settings),
        (TMDB_SETTINGS_FEATURE, &f.tmdb_settings),
        (MDBLIST_SETTINGS_FEATURE, &f.mdblist_settings),
        (TRAKT_COMMENTS_SETTINGS_FEATURE, &f.trakt_comments_settings),
    ];
    for (ns, map) in map_entries {
        storage.set_profile_setting(pid, &sync_v4_namespace(ns), &serde_json::to_string(map)?)?;
    }
    let str_entries: &[(&str, &str)] = &[
        (POSTER_CARD_STYLE_SETTINGS_PAYLOAD_KEY, &f.poster_card_style_settings_payload),
        (CUSTOM_POSTER_URL_PATTERN_KEY, &f.custom_poster_url_pattern),
        (CUSTOM_POSTER_ENABLED_SCREENS_KEY, &f.custom_poster_enabled_screens),
        (CARD_DEPTH_STYLE_SETTINGS_PAYLOAD_KEY, &f.card_depth_style_settings_payload),
        (META_SCREEN_SETTINGS_PAYLOAD_KEY, &f.meta_screen_settings_payload),
        (COLLECTION_MOBILE_SETTINGS_PAYLOAD_KEY, &f.collection_mobile_settings_payload),
        (CONTINUE_WATCHING_SETTINGS_PAYLOAD_KEY, &f.continue_watching_settings_payload),
        (TRAKT_SETTINGS_PAYLOAD_KEY, &f.trakt_settings_payload),
    ];
    for (ns, val) in str_entries {
        storage.set_profile_setting(pid, &sync_v4_namespace(ns), val)?;
    }
    storage.set_profile_setting(
        pid,
        &sync_v4_namespace(NOTIFICATIONS_SETTINGS_FEATURE),
        &serde_json::to_string(&f.notifications_settings)?,
    )?;

    // Project known fields into flat app namespaces (merging with existing local fields).
    merge_and_save_flat_object(
        storage,
        pid,
        FLAT_TMDB_SETTINGS_NAMESPACE,
        project_v4_tmdb_to_flat(&f.tmdb_settings),
    )?;
    merge_and_save_flat_object(
        storage,
        pid,
        FLAT_MDBLIST_SETTINGS_NAMESPACE,
        project_v4_mdblist_to_flat(&f.mdblist_settings),
    )?;
    merge_and_save_flat_object(
        storage,
        pid,
        FLAT_THEME_SETTINGS_NAMESPACE,
        project_v4_theme_to_flat(&f.theme_settings),
    )?;
    Ok(())
}

/// Convenience helper for converting a typed map into a `BTreeMap<String, SyncPreferenceValue>`.
pub fn decode_typed_preference_map(map: &TypedPreferenceMap) -> BTreeMap<String, SyncPreferenceValue> {
    map.iter()
        .filter_map(|(k, v)| SyncPreferenceValue::from_json(v).map(|parsed| (k.clone(), parsed)))
        .collect()
}
