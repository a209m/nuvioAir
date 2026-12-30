//! Multi-profile system (max 6), avatar catalog + signed URL cache, vault-backed offline PIN cache,
//! remembered startup routing, and single-slot profile preload.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use nuvio_core::{AppError, AppStorage, constant_time_eq};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, RwLock};

use crate::auth::{AuthRepository, AuthState};
use crate::client::{
    SIGNED_URL_EXPIRES_IN_SECONDS, StorageBucket, SupabaseClient, SupabaseError,
    validate_storage_path,
};
use crate::endpoint::normalize_base_url;
use crate::membership::{CosmeticEntitlement, CosmeticEntitlements, sanitize_cache_key};
use crate::sync::{now_unix_ms, parse_zoned_iso_to_epoch_ms, server_hash_for_url};

pub const MAX_PROFILES: usize = 6;
pub const PROFILE_META_KV_KEY: &str = "profile_meta";
pub const AVATAR_CATALOG_KV_KEY: &str = "avatar_catalog_cache";
pub const AVATAR_CATALOG_REFRESH_INTERVAL: Duration = Duration::from_secs(15 * 60);
pub const SIGNED_AVATAR_URL_TTL: Duration = Duration::from_secs(SIGNED_URL_EXPIRES_IN_SECONDS);

pub const PROFILE_COLORS: &[&str] = &[
    "#1E88E5", "#E53935", "#43A047", "#FB8C00",
    "#8E24AA", "#00ACC1", "#F4511E", "#3949AB",
    "#C0CA33", "#D81B60", "#00897B", "#5E35B1",
    "#7CB342", "#039BE5", "#FFB300", "#6D4C41",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileCreationResult {
    Created,
    Failed,
    LimitReached,
    SignInRequired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NuvioProfile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default = "default_profile_index")]
    pub profile_index: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_avatar_color")]
    pub avatar_color_hex: String,
    #[serde(default)]
    pub avatar_id: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub profile_background_id: Option<String>,
    #[serde(default)]
    pub profile_background_url: Option<String>,
    #[serde(default)]
    pub uses_primary_addons: bool,
    #[serde(default)]
    pub uses_primary_plugins: bool,
    #[serde(default)]
    pub pin_enabled: bool,
    #[serde(default)]
    pub pin_locked_until: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

fn default_profile_index() -> i32 {
    1
}

fn default_avatar_color() -> String {
    "#1E88E5".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfilePushPayload {
    pub profile_index: i32,
    pub name: String,
    pub avatar_color_hex: String,
    #[serde(default)]
    pub uses_primary_addons: bool,
    #[serde(default)]
    pub uses_primary_plugins: bool,
    #[serde(default)]
    pub avatar_id: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub profile_background_id: Option<String>,
    #[serde(default)]
    pub profile_background_url: Option<String>,
}

impl From<&NuvioProfile> for ProfilePushPayload {
    fn from(p: &NuvioProfile) -> Self {
        Self {
            profile_index: p.profile_index,
            name: p.name.clone(),
            avatar_color_hex: p.avatar_color_hex.clone(),
            uses_primary_addons: p.uses_primary_addons,
            uses_primary_plugins: p.uses_primary_plugins,
            avatar_id: p.avatar_id.clone(),
            avatar_url: p.avatar_url.clone(),
            profile_background_id: p.profile_background_id.clone(),
            profile_background_url: p.profile_background_url.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinVerifyResult {
    #[serde(default)]
    pub unlocked: bool,
    #[serde(default)]
    pub retry_after_seconds: i32,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLockState {
    pub profile_index: i32,
    #[serde(default)]
    pub pin_enabled: bool,
    #[serde(default)]
    pub pin_locked_until: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredProfileMeta {
    #[serde(default)]
    pub user_id: String,
    #[serde(default = "default_profile_index")]
    pub active_profile_index: i32,
    #[serde(default)]
    pub has_ever_selected_profile: bool,
    #[serde(default)]
    pub remember_last_profile_enabled: bool,
    #[serde(default)]
    pub remember_last_profile_explicit: bool,
}

impl StoredProfileMeta {
    pub fn effective_remember_last_profile(&self) -> bool {
        self.remember_last_profile_enabled
    }
}

impl Default for StoredProfileMeta {
    fn default() -> Self {
        Self {
            user_id: String::new(),
            active_profile_index: 1,
            has_ever_selected_profile: false,
            remember_last_profile_enabled: false,
            remember_last_profile_explicit: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProfileState {
    pub profiles: Vec<NuvioProfile>,
    pub active_profile: Option<NuvioProfile>,
    pub is_loaded: bool,
    pub has_ever_selected_profile: bool,
    pub remember_last_profile_enabled: bool,
    pub remember_last_profile_explicit: bool,
}

impl Default for ProfileState {
    fn default() -> Self {
        Self {
            profiles: Vec::new(),
            active_profile: None,
            is_loaded: false,
            has_ever_selected_profile: false,
            remember_last_profile_enabled: false,
            remember_last_profile_explicit: false,
        }
    }
}

// ---- Avatar catalog DTOs & URL helpers ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarCatalogItem {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub storage_path: String,
    #[serde(default = "default_avatar_category")]
    pub category: String,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default = "default_true")]
    pub is_active: bool,
    #[serde(default)]
    pub bg_color: Option<String>,
    #[serde(skip)]
    pub local_image_path: Option<String>,
    #[serde(skip)]
    pub member_only: bool,
}

fn default_avatar_category() -> String {
    "character".to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberAvatarCatalogItem {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    pub storage_path: String,
    #[serde(default = "default_avatar_category")]
    pub category: String,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default)]
    pub bg_color: Option<String>,
    #[serde(default)]
    pub asset_version: i32,
}

pub fn is_valid_avatar_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.len() <= 2048
        && !trimmed.chars().any(char::is_whitespace)
        && (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
}

pub fn normalized_avatar_url(url: Option<&str>) -> Option<String> {
    url.map(str::trim)
        .filter(|s| is_valid_avatar_url(s))
        .map(str::to_owned)
}

pub fn avatar_storage_url(backend_url: &str, storage_path: &str) -> String {
    if storage_path.starts_with("https://") || storage_path.starts_with("http://") {
        storage_path.to_owned()
    } else {
        format!(
            "{}/storage/v1/object/public/avatars/{}",
            normalize_base_url(backend_url),
            storage_path.trim_start_matches('/')
        )
    }
}

pub fn profile_avatar_image_url(
    backend_url: &str,
    profile: &NuvioProfile,
    avatar: Option<&AvatarCatalogItem>,
) -> Option<String> {
    if let Some(custom) = normalized_avatar_url(profile.avatar_url.as_deref()) {
        return Some(custom);
    }
    let item = avatar?;
    if let Some(local) = &item.local_image_path {
        return Some(local.clone());
    }
    if !item.member_only && !item.storage_path.trim().is_empty() {
        return Some(avatar_storage_url(backend_url, &item.storage_path));
    }
    None
}

// ---- Offline PIN crypto & vault storage ----

pub fn pin_cache_vault_key(server_hash: &str, user_id: &str, profile_index: i32) -> String {
    format!("{server_hash}:{user_id}:p{profile_index}:profile_pin_cache")
}

fn is_raster_image_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xFF\xD8\xFF")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

pub fn generate_pin_salt() -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Exact ref-compatible digest: `sha256_hex("profile:<idx>:<salt>:<pin>")`.
pub fn sha256_pin_digest(profile_index: i32, salt: &str, pin: &str) -> String {
    let input = format!("profile:{profile_index}:{salt}:{pin}");
    hex::encode(Sha256::digest(input.as_bytes()))
}

pub fn verify_pin_digest(profile_index: i32, salt: &str, pin: &str, expected_hex: &str) -> bool {
    let computed = sha256_pin_digest(profile_index, salt, pin);
    constant_time_eq(computed.as_bytes(), expected_hex.as_bytes())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedProfilePinPayload {
    salt: String,
    digest: String,
    #[serde(default)]
    profile_updated_at: String,
}

// ---- Remembered startup routing (`ProfileSelectionRouting.kt`) ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RememberedStartup {
    ChooseProfile,
    Enter(NuvioProfile),
    Unlock(NuvioProfile),
}

pub fn remembered_startup(
    profiles: &[NuvioProfile],
    remember_last_profile_enabled: bool,
    has_ever_selected_profile: bool,
    active_profile_index: i32,
) -> RememberedStartup {
    if !remember_last_profile_enabled || !has_ever_selected_profile {
        return RememberedStartup::ChooseProfile;
    }
    let Some(profile) = profiles.iter().find(|p| p.profile_index == active_profile_index) else {
        return RememberedStartup::ChooseProfile;
    };
    if profile.pin_enabled {
        RememberedStartup::Unlock(profile.clone())
    } else {
        RememberedStartup::Enter(profile.clone())
    }
}

// ---- Single-slot warm preload (`ProfilePreload.kt`) ----

pub struct ProfilePreload<T> {
    slot: std::sync::Mutex<Option<(i32, T)>>,
}

impl<T> Default for ProfilePreload<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ProfilePreload<T> {
    pub const fn new() -> Self {
        Self {
            slot: std::sync::Mutex::new(None),
        }
    }

    pub fn put(&self, profile_id: i32, value: T) {
        if let Ok(mut guard) = self.slot.lock() {
            *guard = Some((profile_id, value));
        }
    }

    pub fn take(&self, profile_id: i32) -> Option<T> {
        let mut guard = self.slot.lock().ok()?;
        let entry = guard.take()?;
        if entry.0 == profile_id {
            Some(entry.1)
        } else {
            None
        }
    }
}

// ---- AvatarRepository ----

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredAvatarCatalog {
    #[serde(default)]
    items: Vec<AvatarCatalogItem>,
    #[serde(default)]
    member_items: Vec<MemberAvatarCatalogItem>,
}

pub struct AvatarRepository {
    client: Arc<SupabaseClient>,
    storage: Arc<AppStorage>,
    cache_dir: PathBuf,
    avatars: RwLock<Vec<AvatarCatalogItem>>,
    cache_mutex: Mutex<()>,
    last_standard_refresh: Mutex<Option<Instant>>,
    last_member_refresh: Mutex<Option<Instant>>,
    signed_url_cache: Mutex<HashMap<String, (String, Instant)>>,
}

impl AvatarRepository {
    pub fn new(client: Arc<SupabaseClient>, storage: Arc<AppStorage>) -> Arc<Self> {
        let cache_dir = storage.paths().cache_dir.join("member_profile_avatars");
        Arc::new(Self {
            client,
            storage,
            cache_dir,
            avatars: RwLock::new(Vec::new()),
            cache_mutex: Mutex::new(()),
            last_standard_refresh: Mutex::new(None),
            last_member_refresh: Mutex::new(None),
            signed_url_cache: Mutex::new(HashMap::new()),
        })
    }

    fn normalize_standard_items(items: &mut Vec<AvatarCatalogItem>) {
        items.retain(|i| i.is_active);
        items.sort_by(|a, b| {
            a.category
                .cmp(&b.category)
                .then_with(|| a.sort_order.cmp(&b.sort_order))
        });
    }

    pub async fn avatars(&self) -> Vec<AvatarCatalogItem> {
        self.avatars.read().await.clone()
    }

    /// Clears in-memory avatar catalog, refresh timestamps, signed URL cache, KV cache,
    /// and cached member avatar files on disk (used on sign-out, wipe, server switch, AuthInvalidated).
    pub async fn invalidate(&self) -> Result<(), AppError> {
        let _cache_guard = self.cache_mutex.lock().await;
        self.avatars.write().await.clear();
        *self.last_standard_refresh.lock().await = None;
        *self.last_member_refresh.lock().await = None;
        self.signed_url_cache.lock().await.clear();
        let storage = self.storage.clone();
        let cache_dir = self.cache_dir.clone();
        tokio::task::spawn_blocking(move || -> Result<(), AppError> {
            storage.delete_kv(AVATAR_CATALOG_KV_KEY)?;
            if cache_dir.exists() {
                let _ = fs::remove_dir_all(&cache_dir);
            }
            Ok(())
        })
        .await
        .map_err(|e| AppError::Platform(format!("avatar catalog clear join error: {e}")))??;
        Ok(())
    }

    pub async fn hydrate_from_cache(&self, include_member: bool) -> Vec<AvatarCatalogItem> {
        let mut stored = self.load_cached().await.ok().flatten().unwrap_or_default();
        Self::normalize_standard_items(&mut stored.items);
        let mut combined = stored.items;
        if include_member && !stored.member_items.is_empty() {
            let mut member_cached = self.load_cached_member_items(&stored.member_items).await;
            member_cached
                .sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.sort_order.cmp(&b.sort_order)));
            combined.extend(member_cached);
        }
        if !combined.is_empty() {
            *self.avatars.write().await = combined.clone();
        }
        combined
    }

    pub async fn refresh_avatars(
        &self,
        entitlements: &CosmeticEntitlements,
        force: bool,
        allow_member_rpc: bool,
    ) -> Result<Vec<AvatarCatalogItem>, SupabaseError> {
        let has_member =
            allow_member_rpc && entitlements.includes(CosmeticEntitlement::ProfileAvatars);
        let mut stored = self.load_cached().await.ok().flatten().unwrap_or_default();
        Self::normalize_standard_items(&mut stored.items);

        // Publish warm disk cache before touching the network so offline/failing calls still render.
        let cached_member_preview = if has_member && !stored.member_items.is_empty() {
            let mut m = self.load_cached_member_items(&stored.member_items).await;
            m.sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.sort_order.cmp(&b.sort_order)));
            m
        } else {
            Vec::new()
        };
        if !stored.items.is_empty() || !cached_member_preview.is_empty() {
            let mut guard = self.avatars.write().await;
            if guard.is_empty() {
                let mut initial = stored.items.clone();
                initial.extend(cached_member_preview.clone());
                *guard = initial;
            }
        }

        let std_due = force
            || self
                .last_standard_refresh
                .lock()
                .await
                .is_none_or(|t| t.elapsed() >= AVATAR_CATALOG_REFRESH_INTERVAL);
        let mem_due = has_member
            && (force
                || self
                    .last_member_refresh
                    .lock()
                    .await
                    .is_none_or(|t| t.elapsed() >= AVATAR_CATALOG_REFRESH_INTERVAL));

        let mut std_updated = false;
        let mut mem_updated = false;
        let mut std_err: Option<SupabaseError> = None;

        match (std_due, mem_due) {
            (true, true) => {
                let (std_res, mem_res) = tokio::join!(
                    self.client.rpc_get_avatar_catalog(),
                    self.client.rpc_get_member_profile_avatar_catalog()
                );
                match std_res {
                    Ok(mut items) => {
                        Self::normalize_standard_items(&mut items);
                        stored.items = items;
                        *self.last_standard_refresh.lock().await = Some(Instant::now());
                        std_updated = true;
                    }
                    Err(err) => {
                        std_err = Some(err);
                    }
                }
                match mem_res {
                    Ok(items) => {
                        stored.member_items = items;
                        *self.last_member_refresh.lock().await = Some(Instant::now());
                        mem_updated = true;
                    }
                    Err(_) => {
                        // Member catalog failure must never discard standard avatars.
                    }
                }
            }
            (true, false) => match self.client.rpc_get_avatar_catalog().await {
                Ok(mut items) => {
                    Self::normalize_standard_items(&mut items);
                    stored.items = items;
                    *self.last_standard_refresh.lock().await = Some(Instant::now());
                    std_updated = true;
                }
                Err(err) => {
                    std_err = Some(err);
                }
            },
            (false, true) => match self.client.rpc_get_member_profile_avatar_catalog().await {
                Ok(items) => {
                    stored.member_items = items;
                    *self.last_member_refresh.lock().await = Some(Instant::now());
                    mem_updated = true;
                }
                Err(_) => {
                    // Non-fatal: keep cached member metadata.
                }
            },
            (false, false) => {}
        }

        let mut member_resolved = Vec::new();
        if has_member {
            for item in &stored.member_items {
                if let Ok(path) = self.ensure_member_avatar_cached(item).await {
                    member_resolved.push(AvatarCatalogItem {
                        id: item.id.clone(),
                        display_name: item.display_name.clone(),
                        storage_path: item.storage_path.clone(),
                        category: item.category.clone(),
                        sort_order: item.sort_order,
                        is_active: true,
                        bg_color: item.bg_color.clone(),
                        local_image_path: Some(path),
                        member_only: true,
                    });
                }
            }
            member_resolved
                .sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.sort_order.cmp(&b.sort_order)));
        }

        if std_updated || mem_updated {
            let _cache_guard = self.cache_mutex.lock().await;
            if !std_updated || !mem_updated {
                if let Ok(opt) = self.load_cached().await {
                    let mut latest = opt.unwrap_or_default();
                    Self::normalize_standard_items(&mut latest.items);
                    if !std_updated {
                        stored.items = latest.items;
                    }
                    if !mem_updated {
                        stored.member_items = latest.member_items;
                    }
                }
            }
            let _ = self.save_cached(&stored).await;
        }

        let mut guard = self.avatars.write().await;
        let standard_items = if std_updated {
            stored.items
        } else {
            let existing_std: Vec<AvatarCatalogItem> =
                guard.iter().filter(|a| !a.member_only).cloned().collect();
            if !existing_std.is_empty() {
                existing_std
            } else {
                stored.items
            }
        };
        let member_items = if !has_member {
            Vec::new()
        } else if mem_updated {
            member_resolved
        } else {
            let existing_mem: Vec<AvatarCatalogItem> =
                guard.iter().filter(|a| a.member_only).cloned().collect();
            if !existing_mem.is_empty() {
                existing_mem
            } else {
                member_resolved
            }
        };

        let mut combined = standard_items;
        combined.extend(member_items);
        if combined.is_empty()
            && let Some(err) = std_err
        {
            return Err(err);
        }
        *guard = combined.clone();
        Ok(combined)
    }

    async fn load_cached_member_items(
        &self,
        items: &[MemberAvatarCatalogItem],
    ) -> Vec<AvatarCatalogItem> {
        let mut candidates = Vec::with_capacity(items.len());
        for item in items {
            if let Ok(file_path) = self.member_avatar_cache_path(item) {
                candidates.push((item.clone(), file_path));
            }
        }
        if candidates.is_empty() {
            return Vec::new();
        }
        tokio::task::spawn_blocking(move || {
            candidates
                .into_iter()
                .filter_map(|(item, path)| {
                    if path.exists() {
                        Some(AvatarCatalogItem {
                            id: item.id,
                            display_name: item.display_name,
                            storage_path: item.storage_path,
                            category: item.category,
                            sort_order: item.sort_order,
                            is_active: true,
                            bg_color: item.bg_color,
                            local_image_path: Some(path.to_string_lossy().into_owned()),
                            member_only: true,
                        })
                    } else {
                        None
                    }
                })
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    fn member_avatar_cache_path(
        &self,
        item: &MemberAvatarCatalogItem,
    ) -> Result<PathBuf, SupabaseError> {
        let ext = item
            .storage_path
            .rsplit_once('.')
            .map(|(_, e)| e)
            .filter(|e| (2..=5).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .unwrap_or("img");
        let cache_key = sanitize_cache_key(&format!("{}-v{}.{ext}", item.id, item.asset_version))?;
        let _ = validate_storage_path(&item.storage_path)?;
        Ok(self.cache_dir.join(&cache_key))
    }

    pub async fn shareable_image_url(&self, profile: &NuvioProfile) -> Option<String> {
        let cfg = self.client.server_config().await;
        let storage_prefix = format!("{}/storage/v1/object/", normalize_base_url(&cfg.backend_url));
        if let Some(custom) = normalized_avatar_url(profile.avatar_url.as_deref()) {
            return custom.starts_with(&storage_prefix).then_some(custom);
        }
        let avatar_id = profile.avatar_id.as_deref()?;
        let avatar = self
            .avatars
            .read()
            .await
            .iter()
            .find(|a| a.id == avatar_id)
            .cloned()?;
        if !avatar.member_only {
            return (!avatar.storage_path.trim().is_empty())
                .then(|| avatar_storage_url(&cfg.backend_url, &avatar.storage_path));
        }
        {
            let cache = self.signed_url_cache.lock().await;
            if let Some((url, expires_at)) = cache.get(&avatar.storage_path)
                && Instant::now() < *expires_at
            {
                return Some(url.clone());
            }
        }
        let signed = self
            .client
            .storage_create_signed_url(
                StorageBucket::MemberProfileAvatars,
                &avatar.storage_path,
                SIGNED_URL_EXPIRES_IN_SECONDS,
            )
            .await
            .ok()?;
        self.signed_url_cache.lock().await.insert(
            avatar.storage_path,
            (signed.clone(), Instant::now() + SIGNED_AVATAR_URL_TTL),
        );
        Some(signed)
    }

    async fn ensure_member_avatar_cached(
        &self,
        item: &MemberAvatarCatalogItem,
    ) -> Result<String, SupabaseError> {
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let ext = item
            .storage_path
            .rsplit_once('.')
            .map(|(_, e)| e)
            .filter(|e| (2..=5).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .unwrap_or("img");
        let cache_key = sanitize_cache_key(&format!("{}-v{}.{ext}", item.id, item.asset_version))?;
        let _ = validate_storage_path(&item.storage_path)?;
        let file_path = self.cache_dir.join(&cache_key);
        let exists_check = file_path.clone();
        let already_cached = tokio::task::spawn_blocking(move || exists_check.exists())
            .await
            .map_err(|e| AppError::Platform(format!("avatar cache exists join error: {e}")))?;
        if already_cached {
            return Ok(file_path.to_string_lossy().into_owned());
        }
        let bytes = self
            .client
            .storage_download_authenticated(StorageBucket::MemberProfileAvatars, &item.storage_path)
            .await?;
        if !is_raster_image_magic(&bytes) {
            return Err(SupabaseError::InvalidInput(
                "member avatar is not a valid raster image (png/jpeg/gif/webp)".to_owned(),
            ));
        }
        let dir = self.cache_dir.clone();
        let target = file_path.clone();
        let tmp_name = format!(
            "{cache_key}.{}.{}.tmp",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let tmp_path = self.cache_dir.join(tmp_name);
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            fs::create_dir_all(&dir)?;
            if let Err(err) = fs::write(&tmp_path, &bytes) {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
            if let Err(err) = fs::rename(&tmp_path, &target) {
                let _ = fs::remove_file(&tmp_path);
                if target.exists() {
                    return Ok(());
                }
                return Err(err);
            }
            Ok(())
        })
        .await
        .map_err(|e| AppError::Platform(format!("avatar cache write join error: {e}")))?
        .map_err(AppError::Io)?;
        Ok(file_path.to_string_lossy().into_owned())
    }

    async fn load_cached(&self) -> Result<Option<StoredAvatarCatalog>, AppError> {
        let storage = self.storage.clone();
        let raw = tokio::task::spawn_blocking(move || storage.get_kv(AVATAR_CATALOG_KV_KEY))
            .await
            .map_err(|e| AppError::Platform(format!("avatar cache load join error: {e}")))??;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    async fn save_cached(&self, stored: &StoredAvatarCatalog) -> Result<(), AppError> {
        let serialized = serde_json::to_string(stored)?;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.set_kv(AVATAR_CATALOG_KV_KEY, &serialized))
            .await
            .map_err(|e| AppError::Platform(format!("avatar cache save join error: {e}")))??;
        Ok(())
    }
}

// ---- ProfileRepository ----

pub struct ProfileRepository {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    storage: Arc<AppStorage>,
    state: RwLock<ProfileState>,
    active_profile_index: AtomicU64,
    profile_epoch: AtomicU64,
    profile_creation_mutex: Mutex<()>,
    profile_switch_mutex: Mutex<()>,
}

impl ProfileRepository {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            storage,
            state: RwLock::new(ProfileState::default()),
            active_profile_index: AtomicU64::new(1),
            profile_epoch: AtomicU64::new(0),
            profile_creation_mutex: Mutex::new(()),
            profile_switch_mutex: Mutex::new(()),
        })
    }

    pub fn active_profile_index(&self) -> i32 {
        self.active_profile_index.load(Ordering::Acquire) as i32
    }

    pub fn profile_epoch(&self) -> u64 {
        self.profile_epoch.load(Ordering::Acquire)
    }

    pub async fn state(&self) -> ProfileState {
        self.state.read().await.clone()
    }

    /// Resolves `uses_primary_addons` -> profile `1` for secondary profiles.
    pub async fn effective_addon_profile_id(&self, profile_index: i32) -> i32 {
        if profile_index == 1 {
            return 1;
        }
        let guard = self.state.read().await;
        if guard
            .profiles
            .iter()
            .find(|p| p.profile_index == profile_index)
            .is_some_and(|p| p.uses_primary_addons)
        {
            1
        } else {
            profile_index
        }
    }

    /// Resolves `uses_primary_plugins` -> profile `1` for secondary profiles.
    pub async fn effective_plugin_profile_id(&self, profile_index: i32) -> i32 {
        if profile_index == 1 {
            return 1;
        }
        let guard = self.state.read().await;
        if guard
            .profiles
            .iter()
            .find(|p| p.profile_index == profile_index)
            .is_some_and(|p| p.uses_primary_plugins)
        {
            1
        } else {
            profile_index
        }
    }

    pub async fn load_cached(&self) -> Result<bool, AppError> {
        let owner = self.auth_repo.state().user_id().map(str::to_owned);
        self.load_cached_for_user(owner.as_deref()).await
    }

    pub async fn load_cached_for_user(
        &self,
        expected_user_id: Option<&str>,
    ) -> Result<bool, AppError> {
        let storage = self.storage.clone();
        let (meta, profiles) = tokio::task::spawn_blocking(move || {
                let meta = storage
                    .get_kv(PROFILE_META_KV_KEY)?
                    .and_then(|s| serde_json::from_str::<StoredProfileMeta>(&s).ok())
                    .unwrap_or_default();
                let profiles = storage.with_conn(|conn| {
                    let mut stmt = conn.prepare(
                        "SELECT id, user_id, profile_index, name, avatar_color_hex, avatar_id, avatar_url,
                                profile_background_id, profile_background_url, uses_primary_addons,
                                uses_primary_plugins, pin_enabled, pin_locked_until, created_at, updated_at
                         FROM profiles ORDER BY profile_index ASC",
                    )?;
                    let rows = stmt.query_map((), |r| {
                        Ok(NuvioProfile {
                            id: r.get(0)?,
                            user_id: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                            profile_index: r.get(2)?,
                            name: r.get(3)?,
                            avatar_color_hex: r.get(4)?,
                            avatar_id: r.get(5)?,
                            avatar_url: r.get(6)?,
                            profile_background_id: r.get(7)?,
                            profile_background_url: r.get(8)?,
                            uses_primary_addons: r.get::<_, i64>(9)? != 0,
                            uses_primary_plugins: r.get::<_, i64>(10)? != 0,
                            pin_enabled: r.get::<_, i64>(11)? != 0,
                            pin_locked_until: r.get(12)?,
                            created_at: r.get::<_, Option<String>>(13)?.unwrap_or_default(),
                            updated_at: r.get::<_, Option<String>>(14)?.unwrap_or_default(),
                        })
                    })?;
                    let mut out = Vec::new();
                    for row in rows {
                        out.push(row?);
                    }
                    Ok(out)
                })?;
                Ok::<_, AppError>((meta, profiles))
        })
        .await
        .map_err(|e| AppError::Platform(format!("profile cache load join error: {e}")))??;

        let expected = expected_user_id.map(str::trim).filter(|s| !s.is_empty());
        let cached_owner = Some(meta.user_id.trim()).filter(|s| !s.is_empty());
        let is_anonymous = self.auth_repo.state().is_anonymous();
        let owner_mismatch = match (expected, cached_owner) {
            (Some(exp), Some(owner)) => exp != owner,
            (None, Some(_)) => true,
            (Some(_), None) => !is_anonymous,
            (None, None) => false,
        };
        if owner_mismatch {
            self.active_profile_index.store(1, Ordering::Release);
            *self.state.write().await = ProfileState::default();
            return Ok(false);
        }

        let active_idx = meta.active_profile_index.clamp(1, MAX_PROFILES as i32);
        let active_profile = profiles
            .iter()
            .find(|p| p.profile_index == active_idx)
            .or_else(|| profiles.first())
            .cloned();
        let resolved_idx = active_profile
            .as_ref()
            .map(|p| p.profile_index)
            .unwrap_or(1);
        self.active_profile_index
            .store(resolved_idx as u64, Ordering::Release);

        *self.state.write().await = ProfileState {
            is_loaded: !profiles.is_empty(),
            active_profile,
            profiles: profiles.clone(),
            has_ever_selected_profile: meta.has_ever_selected_profile,
            remember_last_profile_enabled: meta.effective_remember_last_profile(),
            remember_last_profile_explicit: meta.remember_last_profile_explicit,
        };
        self.sync_pin_cache(&profiles).await;
        Ok(!profiles.is_empty())
    }

    pub async fn set_remember_last_profile_enabled(&self, enabled: bool) -> Result<(), AppError> {
        let _switch_guard = self.profile_switch_mutex.lock().await;
        let prev = {
            let mut guard = self.state.write().await;
            if guard.remember_last_profile_enabled == enabled && guard.remember_last_profile_explicit
            {
                return Ok(());
            }
            let prev = (
                guard.remember_last_profile_enabled,
                guard.remember_last_profile_explicit,
            );
            guard.remember_last_profile_enabled = enabled;
            guard.remember_last_profile_explicit = true;
            prev
        };
        if let Err(err) = self.persist_meta_inner().await {
            let mut guard = self.state.write().await;
            guard.remember_last_profile_enabled = prev.0;
            guard.remember_last_profile_explicit = prev.1;
            return Err(err);
        }
        Ok(())
    }

    pub async fn pull_profiles(&self) -> Result<Option<Vec<NuvioProfile>>, SupabaseError> {
        let auth = self.auth_repo.state();
        if auth.is_anonymous() {
            let mut guard = self.state.write().await;
            guard.is_loaded = true;
            return Ok(Some(guard.profiles.clone()));
        }

        let mut profiles = self.client.rpc_sync_pull_profiles().await?;
        profiles.sort_by_key(|p| p.profile_index);
        if self.auth_repo.state() != auth {
            return Ok(None);
        }

        let _switch_guard = self.profile_switch_mutex.lock().await;
        if self.auth_repo.state() != auth {
            return Ok(None);
        }
        let current_idx = self.active_profile_index();
        let active = profiles
            .iter()
            .find(|p| p.profile_index == current_idx)
            .or_else(|| profiles.first())
            .cloned();
        if let Some(a) = &active {
            self.active_profile_index
                .store(a.profile_index as u64, Ordering::Release);
        }

        {
            let mut guard = self.state.write().await;
            guard.profiles = profiles.clone();
            guard.active_profile = active;
            guard.is_loaded = true;
        }

        self.persist_profiles_sql(&profiles).await?;
        self.persist_meta_inner().await?;
        drop(_switch_guard);
        self.sync_pin_cache(&profiles).await;
        Ok(Some(profiles))
    }

    /// Serialized profile creation: pulls remote first when signed in, picks first free slot `1..=6`,
    /// pushes full list via `sync_push_profiles(p_client_max_profiles = 6)`, and pulls back.
    pub async fn create_profile(
        &self,
        name: &str,
        avatar_color_hex: &str,
        avatar_id: Option<String>,
        avatar_url: Option<String>,
        uses_primary_addons: bool,
        uses_primary_plugins: bool,
    ) -> ProfileCreationResult {
        let _guard = self.profile_creation_mutex.lock().await;
        let auth = self.auth_repo.state();
        let AuthState::Authenticated {
            user_id,
            is_anonymous,
            ..
        } = auth.clone()
        else {
            return ProfileCreationResult::SignInRequired;
        };

        let existing = if is_anonymous {
            self.state.read().await.profiles.clone()
        } else {
            match self.pull_profiles().await {
                Ok(Some(list)) => list,
                Ok(None) => return ProfileCreationResult::SignInRequired,
                Err(_) => return ProfileCreationResult::Failed,
            }
        };

        if self.auth_repo.state() != auth {
            return ProfileCreationResult::SignInRequired;
        }
        let next_index = (1..=MAX_PROFILES as i32)
            .find(|idx| !existing.iter().any(|p| p.profile_index == *idx));
        let Some(next_index) = next_index else {
            return ProfileCreationResult::LimitReached;
        };

        let mut payloads: Vec<ProfilePushPayload> =
            existing.iter().map(ProfilePushPayload::from).collect();
        payloads.push(ProfilePushPayload {
            profile_index: next_index,
            name: name.to_owned(),
            avatar_color_hex: avatar_color_hex.to_owned(),
            uses_primary_addons,
            uses_primary_plugins,
            avatar_id,
            avatar_url,
            profile_background_id: None,
            profile_background_url: None,
        });

        if is_anonymous {
            let local_profiles: Vec<NuvioProfile> = payloads
                .into_iter()
                .map(|p| NuvioProfile {
                    id: format!("profile-{}", p.profile_index),
                    user_id: user_id.clone(),
                    profile_index: p.profile_index,
                    name: p.name,
                    avatar_color_hex: p.avatar_color_hex,
                    avatar_id: p.avatar_id,
                    avatar_url: p.avatar_url,
                    profile_background_id: p.profile_background_id,
                    profile_background_url: p.profile_background_url,
                    uses_primary_addons: p.uses_primary_addons,
                    uses_primary_plugins: p.uses_primary_plugins,
                    pin_enabled: false,
                    pin_locked_until: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                })
                .collect();
            {
                let mut g = self.state.write().await;
                g.profiles = local_profiles.clone();
                g.is_loaded = true;
                g.active_profile = local_profiles
                    .iter()
                    .find(|p| p.profile_index == self.active_profile_index())
                    .or_else(|| local_profiles.first())
                    .cloned();
            }
            if self.persist_profiles_sql(&local_profiles).await.is_err() {
                return ProfileCreationResult::Failed;
            }
            let _ = self.persist_meta().await;
            return ProfileCreationResult::Created;
        }

        let Ok(origin_id) = self.client.origin_client_id().await else {
            return ProfileCreationResult::Failed;
        };
        if self
            .client
            .rpc_sync_push_profiles(&payloads, &origin_id)
            .await
            .is_err()
        {
            return ProfileCreationResult::Failed;
        }
        let _ = self.pull_profiles().await;
        ProfileCreationResult::Created
    }

    pub async fn update_profile(&self, updated: ProfilePushPayload) -> Result<(), SupabaseError> {
        let _guard = self.profile_creation_mutex.lock().await;
        let existing = self.state.read().await.profiles.clone();
        if !existing.iter().any(|p| p.profile_index == updated.profile_index) {
            return Err(SupabaseError::InvalidInput(format!(
                "profile {} does not exist",
                updated.profile_index
            )));
        }
        let payloads: Vec<ProfilePushPayload> = existing
            .iter()
            .map(|p| {
                if p.profile_index == updated.profile_index {
                    updated.clone()
                } else {
                    ProfilePushPayload::from(p)
                }
            })
            .collect();

        if self.auth_repo.state().is_anonymous() {
            let user_id = self.auth_repo.state().user_id().unwrap_or("").to_owned();
            let local_profiles: Vec<NuvioProfile> = payloads
                .into_iter()
                .map(|p| NuvioProfile {
                    id: format!("profile-{}", p.profile_index),
                    user_id: user_id.clone(),
                    profile_index: p.profile_index,
                    name: p.name,
                    avatar_color_hex: p.avatar_color_hex,
                    avatar_id: p.avatar_id,
                    avatar_url: p.avatar_url,
                    profile_background_id: p.profile_background_id,
                    profile_background_url: p.profile_background_url,
                    uses_primary_addons: p.uses_primary_addons,
                    uses_primary_plugins: p.uses_primary_plugins,
                    pin_enabled: false,
                    pin_locked_until: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                })
                .collect();
            self.persist_profiles_sql(&local_profiles).await?;
            let mut g = self.state.write().await;
            g.active_profile = local_profiles
                .iter()
                .find(|p| p.profile_index == self.active_profile_index())
                .or_else(|| local_profiles.first())
                .cloned();
            g.profiles = local_profiles;
            return Ok(());
        }

        let origin_id = self.client.origin_client_id().await?;
        self.client
            .rpc_sync_push_profiles(&payloads, &origin_id)
            .await?;
        let _ = self.pull_profiles().await;
        Ok(())
    }

    pub async fn delete_profile(&self, profile_index: i32) -> Result<(), SupabaseError> {
        let _creation_guard = self.profile_creation_mutex.lock().await;
        if !self.auth_repo.state().is_anonymous() {
            let origin_id = self.client.origin_client_id().await?;
            self.client
                .rpc_sync_delete_profile_data(profile_index, &origin_id)
                .await?;
        }
        self.remove_pin_cache(profile_index).await;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || {
            storage.with_conn(|conn| {
                conn.execute(
                    "DELETE FROM profiles WHERE profile_index = ?1",
                    [profile_index],
                )?;
                Ok(())
            })
        })
        .await
        .map_err(|e| AppError::Platform(format!("profile delete join error: {e}")))??;

        if self.auth_repo.state().is_anonymous() {
            let mut g = self.state.write().await;
            g.profiles.retain(|p| p.profile_index != profile_index);
            if g.active_profile.as_ref().is_some_and(|a| a.profile_index == profile_index) {
                g.active_profile = g.profiles.first().cloned();
                if let Some(a) = &g.active_profile {
                    self.active_profile_index
                        .store(a.profile_index as u64, Ordering::Release);
                }
            }
            drop(g);
            let _ = self.persist_meta().await;
        } else {
            let _ = self.pull_profiles().await;
        }
        Ok(())
    }

    /// Serialized profile switch updating monotonic `profile_epoch` before persisting metadata.
    pub async fn switch_to_profile(&self, profile_index: i32) -> Result<u64, AppError> {
        let _guard = self.profile_switch_mutex.lock().await;
        let epoch = self.profile_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.active_profile_index
            .store(profile_index as u64, Ordering::Release);
        {
            let mut g = self.state.write().await;
            let selected = g
                .profiles
                .iter()
                .find(|p| p.profile_index == profile_index)
                .cloned();
            if selected.is_some() {
                g.has_ever_selected_profile = true;
            }
            g.active_profile = selected;
        }
        self.persist_meta_inner().await?;
        Ok(epoch)
    }

    // ---- 4-digit PIN (online RPCs + vault-backed offline SHA-256 cache) ----

    pub async fn verify_pin(&self, profile_index: i32, pin: &str) -> PinVerifyResult {
        if !self.auth_repo.state().is_registered_authenticated() {
            return self.verify_pin_locally(profile_index, pin).await;
        }
        match self.client.rpc_verify_profile_pin(profile_index, pin).await {
            Ok(result) => {
                if result.unlocked {
                    let _ = self.pull_profiles().await;
                    let _ = self.remember_verified_pin(profile_index, pin).await;
                }
                result
            }
            // Only transport/network failures may fall back to offline PIN cache — NEVER HTTP 4xx/5xx/401/403/429.
            Err(SupabaseError::Network { .. }) => self.verify_pin_locally(profile_index, pin).await,
            Err(err) => PinVerifyResult {
                unlocked: false,
                retry_after_seconds: match &err {
                    SupabaseError::RateLimited { retry_after_ms } => {
                        ((*retry_after_ms + 999) / 1_000).min(i32::MAX as u64) as i32
                    }
                    _ => 0,
                },
                message: Some(err.to_string()),
            },
        }
    }

    pub async fn set_pin(
        &self,
        profile_index: i32,
        pin: &str,
        current_pin: Option<&str>,
    ) -> PinVerifyResult {
        if !self.auth_repo.state().is_registered_authenticated() {
            return PinVerifyResult {
                unlocked: false,
                retry_after_seconds: 0,
                message: Some("Setting a PIN requires an internet connection.".to_owned()),
            };
        }
        match self
            .client
            .rpc_set_profile_pin(profile_index, pin, current_pin)
            .await
        {
            Ok(()) => {
                let _ = self.pull_profiles().await;
                let _ = self.remember_verified_pin(profile_index, pin).await;
                PinVerifyResult {
                    unlocked: true,
                    retry_after_seconds: 0,
                    message: None,
                }
            }
            Err(e) => PinVerifyResult {
                unlocked: false,
                retry_after_seconds: 0,
                message: Some(e.to_string()),
            },
        }
    }

    pub async fn clear_pin(
        &self,
        profile_index: i32,
        current_pin: Option<&str>,
    ) -> PinVerifyResult {
        if !self.auth_repo.state().is_registered_authenticated() {
            return PinVerifyResult {
                unlocked: false,
                retry_after_seconds: 0,
                message: Some("Clearing a PIN requires an internet connection.".to_owned()),
            };
        }
        match self
            .client
            .rpc_clear_profile_pin(profile_index, current_pin)
            .await
        {
            Ok(()) => {
                let _ = self.pull_profiles().await;
                self.remove_pin_cache(profile_index).await;
                PinVerifyResult {
                    unlocked: true,
                    retry_after_seconds: 0,
                    message: None,
                }
            }
            Err(e) => PinVerifyResult {
                unlocked: false,
                retry_after_seconds: 0,
                message: Some(e.to_string()),
            },
        }
    }

    pub async fn clear_pin_with_password(
        &self,
        profile_index: i32,
        account_password: &str,
    ) -> Result<(), SupabaseError> {
        self.client
            .rpc_clear_profile_pin_with_account_password(profile_index, account_password)
            .await?;
        let _ = self.pull_profiles().await;
        self.remove_pin_cache(profile_index).await;
        Ok(())
    }

    pub async fn pull_profile_locks(&self) -> Result<Vec<ProfileLockState>, SupabaseError> {
        self.client.rpc_sync_pull_profile_locks().await
    }

    pub async fn remember_verified_pin(
        &self,
        profile_index: i32,
        pin: &str,
    ) -> Result<(), AppError> {
        let Some(key) = self.pin_vault_key(profile_index).await else {
            return Ok(());
        };
        let updated_at = self
            .state
            .read()
            .await
            .profiles
            .iter()
            .find(|p| p.profile_index == profile_index)
            .map(|p| p.updated_at.clone())
            .unwrap_or_default();
        if updated_at.is_empty() {
            return Ok(());
        }
        let salt = generate_pin_salt();
        let digest = sha256_pin_digest(profile_index, &salt, pin);
        let payload = CachedProfilePinPayload {
            salt,
            digest,
            profile_updated_at: updated_at,
        };
        let serialized = serde_json::to_string(&payload)?;
        let storage = self.storage.clone();
        // Stored EXCLUSIVELY in encrypted SecretVault (NEVER plaintext SQLite).
        tokio::task::spawn_blocking(move || storage.vault().set_secret(&key, &serialized))
            .await
            .map_err(|e| AppError::Platform(format!("pin cache save join error: {e}")))??;
        Ok(())
    }

    pub async fn clear_pin_cache_for_account(&self, server_hash: &str, user_id: &str) {
        let keys: Vec<String> = (1..=MAX_PROFILES as i32)
            .map(|idx| pin_cache_vault_key(server_hash, user_id, idx))
            .collect();
        let storage = self.storage.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for key in keys {
                let _ = storage.vault().delete_secret(&key);
            }
        })
        .await;
    }

    pub async fn clear_current_pin_caches(&self) {
        let Some(user_id) = self.auth_repo.state().user_id().map(str::to_owned) else {
            return;
        };
        let cfg = self.client.server_config().await;
        let server_hash = server_hash_for_url(&cfg.backend_url);
        self.clear_pin_cache_for_account(&server_hash, &user_id).await;
    }

    pub async fn verify_pin_locally(&self, profile_index: i32, pin: &str) -> PinVerifyResult {
        let profile = self
            .state
            .read()
            .await
            .profiles
            .iter()
            .find(|p| p.profile_index == profile_index)
            .cloned();
        let Some(profile) = profile else {
            return PinVerifyResult {
                unlocked: false,
                retry_after_seconds: 0,
                message: Some("Profile not found locally; please verify online.".to_owned()),
            };
        };
        if !profile.pin_enabled {
            return PinVerifyResult {
                unlocked: true,
                retry_after_seconds: 0,
                message: None,
            };
        }
        if let Some(locked_until_raw) = profile.pin_locked_until.as_deref() {
            if let Some(locked_until_ms) = parse_zoned_iso_to_epoch_ms(locked_until_raw) {
                let now_ms = now_unix_ms();
                if locked_until_ms > now_ms {
                    let remaining_secs = ((locked_until_ms - now_ms + 999) / 1_000)
                        .min(i32::MAX as i64) as i32;
                    return PinVerifyResult {
                        unlocked: false,
                        retry_after_seconds: remaining_secs.max(1),
                        message: Some("Profile PIN is temporarily locked.".to_owned()),
                    };
                }
            } else if !locked_until_raw.trim().is_empty() {
                return PinVerifyResult {
                    unlocked: false,
                    retry_after_seconds: 0,
                    message: Some("Profile PIN is locked; please verify online.".to_owned()),
                };
            }
        }

        let Some(cached) = self.load_pin_cache(profile_index).await else {
            return PinVerifyResult {
                unlocked: false,
                retry_after_seconds: 0,
                message: Some("Offline PIN verification requires online unlock first.".to_owned()),
            };
        };
        if cached.profile_updated_at.is_empty()
            || profile.updated_at.is_empty()
            || cached.profile_updated_at != profile.updated_at
        {
            self.remove_pin_cache(profile_index).await;
            return PinVerifyResult {
                unlocked: false,
                retry_after_seconds: 0,
                message: Some("Profile PIN changed; please verify online.".to_owned()),
            };
        }

        if verify_pin_digest(profile_index, &cached.salt, pin, &cached.digest) {
            PinVerifyResult {
                unlocked: true,
                retry_after_seconds: 0,
                message: None,
            }
        } else {
            PinVerifyResult {
                unlocked: false,
                retry_after_seconds: 0,
                message: Some("Incorrect PIN.".to_owned()),
            }
        }
    }

    async fn sync_pin_cache(&self, profiles: &[NuvioProfile]) {
        for idx in 1..=MAX_PROFILES as i32 {
            let profile = profiles.iter().find(|p| p.profile_index == idx);
            let Some(p) = profile else {
                self.remove_pin_cache(idx).await;
                continue;
            };
            if !p.pin_enabled {
                self.remove_pin_cache(idx).await;
                continue;
            }
            if let Some(cached) = self.load_pin_cache(idx).await
                && (cached.profile_updated_at.is_empty()
                    || p.updated_at.is_empty()
                    || cached.profile_updated_at != p.updated_at)
            {
                self.remove_pin_cache(idx).await;
            }
        }
    }

    async fn pin_vault_key(&self, profile_index: i32) -> Option<String> {
        let user_id = self.auth_repo.state().user_id()?.to_owned();
        if user_id.trim().is_empty() {
            return None;
        }
        let cfg = self.client.server_config().await;
        let hash = server_hash_for_url(&cfg.backend_url);
        Some(pin_cache_vault_key(&hash, &user_id, profile_index))
    }

    async fn load_pin_cache(&self, profile_index: i32) -> Option<CachedProfilePinPayload> {
        let key = self.pin_vault_key(profile_index).await?;
        let storage = self.storage.clone();
        let raw = tokio::task::spawn_blocking(move || storage.vault().get_secret(&key))
            .await
            .ok()?
            .ok()??;
        serde_json::from_str(&raw).ok()
    }

    async fn remove_pin_cache(&self, profile_index: i32) {
        let Some(key) = self.pin_vault_key(profile_index).await else {
            return;
        };
        let storage = self.storage.clone();
        let _ = tokio::task::spawn_blocking(move || storage.vault().delete_secret(&key)).await;
    }

    async fn persist_profiles_sql(&self, profiles: &[NuvioProfile]) -> Result<(), AppError> {
        let list = profiles.to_vec();
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || {
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let mut valid_indices = Vec::new();
                for p in &list {
                    if !(1..=6).contains(&p.profile_index) {
                        continue;
                    }
                    valid_indices.push(p.profile_index);
                    // Keep pin_cache_* columns strictly NULL in SQLite; offline PIN cache lives in SecretVault.
                    tx.execute(
                        "INSERT INTO profiles (
                            profile_index, id, user_id, name, avatar_color_hex, avatar_id, avatar_url,
                            profile_background_id, profile_background_url, uses_primary_addons,
                            uses_primary_plugins, pin_enabled, pin_locked_until,
                            pin_cache_salt, pin_cache_digest, pin_cache_profile_ts,
                            created_at, updated_at
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, NULL, NULL, ?14, ?15)
                        ON CONFLICT(profile_index) DO UPDATE SET
                            id = excluded.id,
                            user_id = excluded.user_id,
                            name = excluded.name,
                            avatar_color_hex = excluded.avatar_color_hex,
                            avatar_id = excluded.avatar_id,
                            avatar_url = excluded.avatar_url,
                            profile_background_id = excluded.profile_background_id,
                            profile_background_url = excluded.profile_background_url,
                            uses_primary_addons = excluded.uses_primary_addons,
                            uses_primary_plugins = excluded.uses_primary_plugins,
                            pin_enabled = excluded.pin_enabled,
                            pin_locked_until = excluded.pin_locked_until,
                            pin_cache_salt = NULL,
                            pin_cache_digest = NULL,
                            pin_cache_profile_ts = NULL,
                            created_at = excluded.created_at,
                            updated_at = excluded.updated_at",
                        (
                            p.profile_index,
                            p.id.as_str(),
                            p.user_id.as_str(),
                            p.name.as_str(),
                            p.avatar_color_hex.as_str(),
                            p.avatar_id.as_deref(),
                            p.avatar_url.as_deref(),
                            p.profile_background_id.as_deref(),
                            p.profile_background_url.as_deref(),
                            i64::from(p.uses_primary_addons),
                            i64::from(p.uses_primary_plugins),
                            i64::from(p.pin_enabled),
                            p.pin_locked_until.as_deref(),
                            p.created_at.as_str(),
                            p.updated_at.as_str(),
                        ),
                    )?;
                }
                if !valid_indices.is_empty() {
                    let fallback = valid_indices[0];
                    let slot = |i: usize| valid_indices.get(i).copied().unwrap_or(fallback);
                    tx.execute(
                        "DELETE FROM profiles WHERE profile_index NOT IN (?1, ?2, ?3, ?4, ?5, ?6)",
                        [slot(0), slot(1), slot(2), slot(3), slot(4), slot(5)],
                    )?;
                }
                tx.commit()?;
                Ok(())
            })
        })
        .await
        .map_err(|e| AppError::Platform(format!("profile persist join error: {e}")))??;
        Ok(())
    }

    async fn persist_meta(&self) -> Result<(), AppError> {
        let _switch_guard = self.profile_switch_mutex.lock().await;
        self.persist_meta_inner().await
    }

    async fn persist_meta_inner(&self) -> Result<(), AppError> {
        let user_id = self.auth_repo.state().user_id().unwrap_or("").to_owned();
        let state = self.state.read().await;
        let meta = StoredProfileMeta {
            user_id,
            active_profile_index: self.active_profile_index(),
            has_ever_selected_profile: state.has_ever_selected_profile,
            remember_last_profile_enabled: state.remember_last_profile_enabled,
            remember_last_profile_explicit: state.remember_last_profile_explicit,
        };
        drop(state);
        let serialized = serde_json::to_string(&meta)?;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.set_kv(PROFILE_META_KV_KEY, &serialized))
            .await
            .map_err(|e| AppError::Platform(format!("profile meta persist join error: {e}")))??;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_digest_matches_ref_and_url_validator_works() {
        let digest = sha256_pin_digest(1, "salt", "1234");
        let expected = hex::encode(Sha256::digest(b"profile:1:salt:1234"));
        assert_eq!(digest, expected);
        assert!(verify_pin_digest(1, "salt", "1234", &expected));
        assert!(!verify_pin_digest(1, "salt", "9999", &expected));
        assert_eq!(
            pin_cache_vault_key("0123456789abcdef", "u1", 2),
            "0123456789abcdef:u1:p2:profile_pin_cache"
        );
        assert!(is_raster_image_magic(b"\x89PNG\r\n\x1a\nrest"));
        assert!(is_raster_image_magic(b"\xFF\xD8\xFF\xE0rest"));
        assert!(is_raster_image_magic(b"GIF89arest"));
        assert!(is_raster_image_magic(b"RIFF\x00\x00\x00\x00WEBPrest"));
        assert!(!is_raster_image_magic(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>"));
        assert!(!is_raster_image_magic(b"<!DOCTYPE html><html></html>"));

        assert_eq!(PROFILE_COLORS.len(), 16);
        assert!(is_valid_avatar_url("https://example.com/a.png"));
        assert!(!is_valid_avatar_url("ftp://example.com/a.png"));
        assert!(!is_valid_avatar_url("https://example.com/a b.png"));
        assert!(!is_valid_avatar_url(&format!("https://example.com/{}", "a".repeat(2040))));

        let preload = ProfilePreload::new();
        preload.put(2, "warm");
        assert_eq!(preload.take(1), None);
        assert_eq!(preload.take(2), None); // consumed on mismatch per ref atomic getAndSet(null)
        preload.put(3, "ok");
        assert_eq!(preload.take(3), Some("ok"));
    }

    #[test]
    fn remembered_last_profile_defaults_off_matching_upstream() {
        assert!(!StoredProfileMeta::default().effective_remember_last_profile());

        let legacy: StoredProfileMeta = serde_json::from_str(
            r#"{"user_id":"u1","active_profile_index":1,"has_ever_selected_profile":false,"remember_last_profile_enabled":false}"#,
        )
        .unwrap();
        assert!(!legacy.effective_remember_last_profile());

        let explicit_on: StoredProfileMeta = serde_json::from_str(
            r#"{"user_id":"u1","active_profile_index":1,"has_ever_selected_profile":true,"remember_last_profile_enabled":true,"remember_last_profile_explicit":true}"#,
        )
        .unwrap();
        assert!(explicit_on.effective_remember_last_profile());

        let p1 = NuvioProfile {
            id: "p1".to_owned(),
            user_id: "u1".to_owned(),
            profile_index: 1,
            name: "One".to_owned(),
            avatar_color_hex: "#1E88E5".to_owned(),
            avatar_id: None,
            avatar_url: None,
            profile_background_id: None,
            profile_background_url: None,
            uses_primary_addons: false,
            uses_primary_plugins: false,
            pin_enabled: false,
            pin_locked_until: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let mut p1_locked = p1.clone();
        p1_locked.pin_enabled = true;
        let mut p2 = p1.clone();
        p2.id = "p2".to_owned();
        p2.profile_index = 2;

        // Strictly requires both remember_last_profile_enabled AND has_ever_selected_profile.
        assert_eq!(
            remembered_startup(std::slice::from_ref(&p1), true, false, 1),
            RememberedStartup::ChooseProfile
        );
        assert_eq!(
            remembered_startup(std::slice::from_ref(&p1_locked), true, false, 1),
            RememberedStartup::ChooseProfile
        );
        assert_eq!(
            remembered_startup(&[p1.clone(), p2.clone()], true, false, 1),
            RememberedStartup::ChooseProfile
        );
        assert_eq!(
            remembered_startup(&[p1.clone(), p2.clone()], true, true, 1),
            RememberedStartup::Enter(p1.clone())
        );
        assert_eq!(
            remembered_startup(std::slice::from_ref(&p1_locked), true, true, 1),
            RememberedStartup::Unlock(p1_locked.clone())
        );
        assert_eq!(
            remembered_startup(std::slice::from_ref(&p1), false, true, 1),
            RememberedStartup::ChooseProfile
        );
        assert_eq!(
            remembered_startup(&[p1, p2], false, false, 1),
            RememberedStartup::ChooseProfile
        );
    }

    #[tokio::test]
    async fn avatar_repo_cache_fallback_and_decoupled_member_failure() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        struct MemKey(std::sync::Mutex<Option<[u8; 32]>>);
        impl nuvio_core::MasterKeyProvider for MemKey {
            fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
                Ok(*self.0.lock().unwrap())
            }
            fn set_key(&self, k: &[u8; 32]) -> Result<(), AppError> {
                *self.0.lock().unwrap() = Some(*k);
                Ok(())
            }
            fn delete_key(&self) -> Result<(), AppError> {
                *self.0.lock().unwrap() = None;
                Ok(())
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let phase = Arc::new(AtomicUsize::new(0));
        let phase_srv = Arc::clone(&phase);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let p = phase_srv.load(Ordering::SeqCst);
                let resp = if p == 0 {
                    if raw.contains("get_avatar_catalog") {
                        let body = r##"[{"id":"a1","display_name":"Alpha","storage_path":"cat/a1.png","category":"core","sort_order":1,"is_active":true,"bg_color":"#1E88E5"}]"##;
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    } else {
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 23\r\nConnection: close\r\n\r\n{\"message\":\"mem_boom!\"}".to_owned()
                    }
                } else {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"message\":\"down!\"}".to_owned()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let tmp = std::env::temp_dir().join(format!("nuvio_avatar_repo_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = nuvio_core::AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(MemKey(std::sync::Mutex::new(None))))
                .unwrap(),
        );
        let client = SupabaseClient::new(
            crate::ServerConfiguration::custom_for_test(&format!("http://{addr}"), "anon"),
            Arc::clone(&storage),
            Arc::new(crate::BackendRateLimitCoordinator::new()),
        )
        .unwrap();
        let repo = AvatarRepository::new(Arc::clone(&client), Arc::clone(&storage));

        // 1. Standard succeeds + member RPC fails -> still returns standard avatar.
        let ents = CosmeticEntitlements::new([CosmeticEntitlement::ProfileAvatars]);
        let list = repo.refresh_avatars(&ents, true, true).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "a1");

        // 2. Warm disk cache + network failure -> returns Ok(cached).
        phase.store(1, Ordering::SeqCst);
        let repo_warm = AvatarRepository::new(Arc::clone(&client), Arc::clone(&storage));
        let warm = repo_warm
            .refresh_avatars(&CosmeticEntitlements::default(), true, false)
            .await
            .unwrap();
        assert_eq!(warm.len(), 1);
        assert_eq!(warm[0].id, "a1");

        // 3. Empty cache + network failure -> returns Err.
        repo_warm.invalidate().await.unwrap();
        let err = repo_warm
            .refresh_avatars(&CosmeticEntitlements::default(), true, false)
            .await;
        assert!(err.is_err());

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn avatar_repo_failed_refresh_preserves_fresher_in_memory_catalog() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        struct MemKey(std::sync::Mutex<Option<[u8; 32]>>);
        impl nuvio_core::MasterKeyProvider for MemKey {
            fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
                Ok(*self.0.lock().unwrap())
            }
            fn set_key(&self, k: &[u8; 32]) -> Result<(), AppError> {
                *self.0.lock().unwrap() = Some(*k);
                Ok(())
            }
            fn delete_key(&self) -> Result<(), AppError> {
                *self.0.lock().unwrap() = None;
                Ok(())
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let phase = Arc::new(AtomicUsize::new(0));
        let std_hits = Arc::new(AtomicUsize::new(0));
        let mem_hits = Arc::new(AtomicUsize::new(0));
        let phase_srv = Arc::clone(&phase);
        let std_hits_srv = Arc::clone(&std_hits);
        let mem_hits_srv = Arc::clone(&mem_hits);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let is_member = raw.contains("get_member_profile_avatar_catalog");
                if is_member {
                    mem_hits_srv.fetch_add(1, Ordering::SeqCst);
                } else if raw.contains("get_avatar_catalog") {
                    std_hits_srv.fetch_add(1, Ordering::SeqCst);
                }
                let p = phase_srv.load(Ordering::SeqCst);
                let resp = if p == 0 {
                    let body = r##"[{"id":"a1","display_name":"Alpha","storage_path":"cat/a1.png","category":"core","sort_order":1,"is_active":true,"bg_color":"#1E88E5"}]"##;
                    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                } else if p == 1 && is_member {
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]".to_owned()
                } else {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"message\":\"down!\"}".to_owned()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let tmp = std::env::temp_dir().join(format!("nuvio_avatar_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = nuvio_core::AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(MemKey(std::sync::Mutex::new(None))))
                .unwrap(),
        );
        let client = SupabaseClient::new(
            crate::ServerConfiguration::custom_for_test(&format!("http://{addr}"), "anon"),
            Arc::clone(&storage),
            Arc::new(crate::BackendRateLimitCoordinator::new()),
        )
        .unwrap();
        let repo = AvatarRepository::new(Arc::clone(&client), Arc::clone(&storage));

        // Seed disk cache with [a1].
        let seeded = repo
            .refresh_avatars(&CosmeticEntitlements::default(), true, false)
            .await
            .unwrap();
        assert_eq!(seeded.len(), 1);
        assert_eq!(seeded[0].id, "a1");
        assert_eq!(std_hits.load(Ordering::SeqCst), 1);
        assert_eq!(mem_hits.load(Ordering::SeqCst), 0);

        // Simulate a concurrent refresh having populated fresher [a1, a2] in memory.
        let mut a2 = seeded[0].clone();
        a2.id = "a2".to_owned();
        a2.sort_order = 2;
        *repo.avatars.write().await = vec![seeded[0].clone(), a2.clone()];

        // Subsequent failed refresh must return and retain [a1, a2], not stale disk [a1].
        phase.store(1, Ordering::SeqCst);
        let res = repo
            .refresh_avatars(&CosmeticEntitlements::default(), true, false)
            .await
            .unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].id, "a1");
        assert_eq!(res[1].id, "a2");
        assert_eq!(std_hits.load(Ordering::SeqCst), 2);
        assert_eq!(mem_hits.load(Ordering::SeqCst), 0);
        let current = repo.avatars.read().await.clone();
        assert_eq!(current.len(), 2);
        assert_eq!(current[1].id, "a2");

        // (true, true) partial failure: standard RPC 500 while member RPC succeeds 200 [] must
        // preserve fresher in-memory standard items [a1, a2] and disk [a1].
        let ents = CosmeticEntitlements::new([CosmeticEntitlement::ProfileAvatars]);
        let partial = repo.refresh_avatars(&ents, true, true).await.unwrap();
        assert_eq!(partial.len(), 2);
        assert_eq!(partial[0].id, "a1");
        assert_eq!(partial[1].id, "a2");
        assert_eq!(repo.avatars.read().await.len(), 2);
        assert_eq!(std_hits.load(Ordering::SeqCst), 3);
        assert_eq!(mem_hits.load(Ordering::SeqCst), 1);
        let disk = repo.load_cached().await.unwrap().unwrap();
        assert_eq!(disk.items.len(), 1);
        assert_eq!(disk.items[0].id, "a1");

        // (false, false) non-forced no-op within refresh TTL must hit 0 RPCs and preserve [a1, a2].
        let noop = repo
            .refresh_avatars(&CosmeticEntitlements::default(), false, false)
            .await
            .unwrap();
        assert_eq!(noop.len(), 2);
        assert_eq!(noop[1].id, "a2");
        assert_eq!(repo.avatars.read().await.len(), 2);
        assert_eq!(std_hits.load(Ordering::SeqCst), 3);
        assert_eq!(mem_hits.load(Ordering::SeqCst), 1);

        // Member preservation when !mem_updated && has_member, then drop when !has_member.
        let mut m1 = seeded[0].clone();
        m1.id = "m1".to_owned();
        m1.member_only = true;
        *repo.avatars.write().await = vec![seeded[0].clone(), a2, m1];
        phase.store(2, Ordering::SeqCst);
        let kept_mem = repo.refresh_avatars(&ents, true, true).await.unwrap();
        assert_eq!(kept_mem.len(), 3);
        assert!(kept_mem.iter().any(|a| a.id == "m1" && a.member_only));
        let dropped_mem = repo
            .refresh_avatars(&CosmeticEntitlements::default(), false, false)
            .await
            .unwrap();
        assert_eq!(dropped_mem.len(), 2);
        assert!(dropped_mem.iter().all(|a| !a.member_only));

        // Emptied disk list must NOT be resurrected by a partial (mem_updated && !std_updated) save.
        repo.save_cached(&StoredAvatarCatalog::default()).await.unwrap();
        phase.store(1, Ordering::SeqCst);
        let _ = repo.refresh_avatars(&ents, true, true).await.unwrap();
        assert!(repo.load_cached().await.unwrap().unwrap().items.is_empty());

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn profile_repo_load_cached_for_user_asymmetric_owner_checks() {
        struct MemKey(std::sync::Mutex<Option<[u8; 32]>>);
        impl nuvio_core::MasterKeyProvider for MemKey {
            fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
                Ok(*self.0.lock().unwrap())
            }
            fn set_key(&self, k: &[u8; 32]) -> Result<(), AppError> {
                *self.0.lock().unwrap() = Some(*k);
                Ok(())
            }
            fn delete_key(&self) -> Result<(), AppError> {
                *self.0.lock().unwrap() = None;
                Ok(())
            }
        }

        let tmp = std::env::temp_dir().join(format!("nuvio_profile_owner_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = nuvio_core::AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(MemKey(std::sync::Mutex::new(None))))
                .unwrap(),
        );
        let server_store = Arc::new(crate::ServerConfigurationStore::new(
            Arc::clone(&storage),
            &nuvio_core::RuntimeConfig::default(),
        ));
        let client = SupabaseClient::new(
            crate::ServerConfiguration::custom_for_test("http://127.0.0.1:9", "anon"),
            Arc::clone(&storage),
            Arc::new(crate::BackendRateLimitCoordinator::new()),
        )
        .unwrap();
        let auth_repo = AuthRepository::new(
            Arc::clone(&client),
            Arc::clone(&storage),
            server_store,
        );
        let repo = ProfileRepository::new(
            Arc::clone(&client),
            Arc::clone(&auth_repo),
            Arc::clone(&storage),
        );

        storage
            .with_conn(|conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO profiles (
                        profile_index, id, user_id, name, avatar_color_hex, avatar_id, avatar_url,
                        profile_background_id, profile_background_url, uses_primary_addons,
                        uses_primary_plugins, pin_enabled, pin_locked_until,
                        pin_cache_salt, pin_cache_digest, pin_cache_profile_ts,
                        created_at, updated_at
                    ) VALUES (1, 'p1', 'user-a', 'Alpha', '#1E88E5', NULL, NULL, NULL, NULL, 0, 0, 0, NULL, NULL, NULL, NULL, '', '')",
                    (),
                )?;
                Ok(())
            })
            .unwrap();
        storage
            .set_kv(
                PROFILE_META_KV_KEY,
                &serde_json::to_string(&StoredProfileMeta {
                    user_id: "user-a".to_owned(),
                    active_profile_index: 1,
                    has_ever_selected_profile: true,
                    remember_last_profile_enabled: false,
                    remember_last_profile_explicit: true,
                })
                .unwrap(),
            )
            .unwrap();

        // (None, Some("user-a")) -> mismatch
        assert!(!repo.load_cached_for_user(None).await.unwrap());
        assert!(repo.state().await.profiles.is_empty());

        // (Some("user-b"), Some("user-a")) -> mismatch
        assert!(!repo.load_cached_for_user(Some("user-b")).await.unwrap());
        assert!(repo.state().await.profiles.is_empty());

        // (Some("user-a"), Some("user-a")) -> match
        assert!(repo.load_cached_for_user(Some("user-a")).await.unwrap());
        assert_eq!(repo.state().await.profiles.len(), 1);

        // Empty cached owner: rejected when non-anonymous, allowed when anonymous guest.
        storage
            .set_kv(
                PROFILE_META_KV_KEY,
                &serde_json::to_string(&StoredProfileMeta {
                    user_id: String::new(),
                    active_profile_index: 1,
                    has_ever_selected_profile: false,
                    remember_last_profile_enabled: false,
                    remember_last_profile_explicit: false,
                })
                .unwrap(),
            )
            .unwrap();
        assert!(!repo.load_cached_for_user(Some("user-a")).await.unwrap());
        assert!(repo.state().await.profiles.is_empty());

        let anon = auth_repo.sign_in_anonymously().await.unwrap();
        assert!(repo.load_cached_for_user(anon.user_id()).await.unwrap());
        assert_eq!(repo.state().await.profiles.len(), 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
