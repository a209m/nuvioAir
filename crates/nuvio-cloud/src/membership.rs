//! Membership tiers, entitlements, theme/background gating, and overview/asset repositories.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};

use crate::client::{StorageBucket, SupabaseClient, SupabaseError, validate_storage_path};
use crate::rpc::{MembershipOverviewResponse, RemoteProfileBackgroundCatalogItem};

pub const MEMBER_ACCESS_KV_KEY: &str = "member_access_cache";
pub const PROFILE_BACKGROUND_CATALOG_KV_KEY: &str = "member_profile_background_catalog";
pub const MEMBER_ACCESS_VERIFY_INTERVAL: Duration = Duration::from_secs(15 * 60);
pub const MEMBER_ACCESS_RETRY_DELAYS: &[Duration] = &[
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MemberTier {
    Supporter,
    SupporterPlus,
}

impl MemberTier {
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim() {
            "SUPPORTER" => Some(Self::Supporter),
            "SUPPORTER_PLUS" => Some(Self::SupporterPlus),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CosmeticEntitlement {
    GoldTheme,
    JadeTheme,
    RoseGoldTheme,
    ArcticBlueTheme,
    GraphiteTheme,
    ProfileBackgrounds,
    ProfileAvatars,
}

impl CosmeticEntitlement {
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim() {
            "GOLD_THEME" => Some(Self::GoldTheme),
            "JADE_THEME" => Some(Self::JadeTheme),
            "ROSE_GOLD_THEME" => Some(Self::RoseGoldTheme),
            "ARCTIC_BLUE_THEME" => Some(Self::ArcticBlueTheme),
            "GRAPHITE_THEME" => Some(Self::GraphiteTheme),
            "PROFILE_BACKGROUNDS" => Some(Self::ProfileBackgrounds),
            "PROFILE_AVATARS" => Some(Self::ProfileAvatars),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CosmeticEntitlements {
    values: BTreeSet<CosmeticEntitlement>,
}

impl CosmeticEntitlements {
    pub fn new(values: impl IntoIterator<Item = CosmeticEntitlement>) -> Self {
        Self {
            values: values.into_iter().collect(),
        }
    }

    pub fn none() -> Self {
        Self::default()
    }

    pub fn includes(&self, entitlement: CosmeticEntitlement) -> bool {
        self.values.contains(&entitlement)
    }

    pub fn iter(&self) -> impl Iterator<Item = &CosmeticEntitlement> {
        self.values.iter()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MemberAccess {
    pub tier: Option<MemberTier>,
    pub entitlements: CosmeticEntitlements,
}

impl MemberAccess {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn from_wire(tier_raw: &str, entitlement_names: &[String]) -> Self {
        let Some(tier) = MemberTier::from_wire(tier_raw) else {
            return Self::none();
        };
        let entitlements = entitlement_names
            .iter()
            .filter_map(|s| CosmeticEntitlement::from_wire(s))
            .collect::<Vec<_>>();
        Self {
            tier: Some(tier),
            entitlements: CosmeticEntitlements::new(entitlements),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembershipOverview {
    pub status: String,
    pub tier: Option<MemberTier>,
    pub verified_at: Option<String>,
    pub supporter_since: Option<String>,
    pub provider_connected: bool,
    pub has_subscription: bool,
    pub subscription_active: bool,
    pub subscription_status: Option<String>,
    pub billing_provider: Option<String>,
    pub membership_level: Option<MemberTier>,
    pub current_period_end: Option<String>,
    pub cancels_at_period_end: bool,
    pub monthly_amount_cents: Option<i32>,
    pub currency_code: Option<String>,
    pub has_active_grant: bool,
    pub grant_is_lifetime: bool,
    pub grant_expires_at: Option<String>,
    pub grant_kind: Option<String>,
    pub grant_tier: Option<MemberTier>,
    pub grant_source: Option<String>,
    pub has_lifetime_grant: bool,
    pub lifetime_grant_tier: Option<MemberTier>,
}

impl Default for MembershipOverview {
    fn default() -> Self {
        Self {
            status: "inactive".to_owned(),
            tier: None,
            verified_at: None,
            supporter_since: None,
            provider_connected: false,
            has_subscription: false,
            subscription_active: false,
            subscription_status: None,
            billing_provider: None,
            membership_level: None,
            current_period_end: None,
            cancels_at_period_end: false,
            monthly_amount_cents: None,
            currency_code: None,
            has_active_grant: false,
            grant_is_lifetime: false,
            grant_expires_at: None,
            grant_kind: None,
            grant_tier: None,
            grant_source: None,
            has_lifetime_grant: false,
            lifetime_grant_tier: None,
        }
    }
}

impl MembershipOverview {
    pub fn is_active(&self) -> bool {
        self.status == "active" && self.tier.is_some()
    }

    pub fn from_response(resp: MembershipOverviewResponse) -> Self {
        let has_active_grant = resp.has_active_grant == Some(true);
        let subscription_active = resp.subscription_access_active == Some(true);
        let has_lifetime_grant = has_active_grant && resp.has_lifetime_grant == Some(true);
        Self {
            status: resp.status.unwrap_or_else(|| "inactive".to_owned()),
            tier: resp.tier.as_deref().and_then(MemberTier::from_wire),
            verified_at: resp.verified_at,
            supporter_since: resp.supporter_since,
            provider_connected: resp.provider_connected == Some(true),
            has_subscription: resp.has_subscription == Some(true),
            subscription_active,
            subscription_status: resp.subscription_status,
            billing_provider: resp.provider,
            membership_level: resp
                .membership_level
                .as_deref()
                .and_then(MemberTier::from_wire),
            current_period_end: resp.current_period_end,
            cancels_at_period_end: subscription_active && resp.cancels_at_period_end == Some(true),
            monthly_amount_cents: resp.monthly_amount_cents,
            currency_code: resp.currency_code,
            has_active_grant,
            grant_is_lifetime: has_active_grant && resp.grant_is_lifetime == Some(true),
            grant_expires_at: if has_active_grant { resp.grant_expires_at } else { None },
            grant_kind: if has_active_grant { resp.grant_kind } else { None },
            grant_tier: if has_active_grant {
                resp.grant_tier.as_deref().and_then(MemberTier::from_wire)
            } else {
                None
            },
            grant_source: if has_active_grant { resp.grant_source } else { None },
            has_lifetime_grant,
            lifetime_grant_tier: if has_lifetime_grant {
                resp.lifetime_grant_tier
                    .as_deref()
                    .and_then(MemberTier::from_wire)
            } else {
                None
            },
        }
    }
}

// ---- Theme & Profile Background entitlement helpers (`ThemeAccess.kt`, `ProfileBackground.kt`) ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AppTheme {
    Gold,
    Jade,
    RoseGold,
    ArcticBlue,
    Graphite,
    Custom,
    Crimson,
    Ocean,
    Violet,
    Emerald,
    Amber,
    Rose,
    White,
}

const SUPPORTER_THEMES: &[(AppTheme, CosmeticEntitlement)] = &[
    (AppTheme::Gold, CosmeticEntitlement::GoldTheme),
    (AppTheme::Jade, CosmeticEntitlement::JadeTheme),
    (AppTheme::RoseGold, CosmeticEntitlement::RoseGoldTheme),
    (AppTheme::ArcticBlue, CosmeticEntitlement::ArcticBlueTheme),
    (AppTheme::Graphite, CosmeticEntitlement::GraphiteTheme),
];

const STANDARD_THEMES: &[AppTheme] = &[
    AppTheme::White,
    AppTheme::Crimson,
    AppTheme::Ocean,
    AppTheme::Violet,
    AppTheme::Emerald,
    AppTheme::Amber,
    AppTheme::Rose,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomThemeColors {
    pub first: String,
    pub second: String,
    pub third: String,
}

impl CustomThemeColors {
    pub fn solid(hex: impl Into<String>) -> Self {
        let h = hex.into();
        Self {
            first: h.clone(),
            second: h.clone(),
            third: h,
        }
    }
}

pub fn available_app_themes(entitlements: &CosmeticEntitlements) -> Vec<AppTheme> {
    let mut out = Vec::with_capacity(13);
    for &(theme, ent) in SUPPORTER_THEMES {
        if entitlements.includes(ent) {
            out.push(theme);
        }
    }
    out.push(AppTheme::Custom);
    out.extend_from_slice(STANDARD_THEMES);
    out
}

pub fn resolve_app_theme(
    selected: Option<AppTheme>,
    entitlements: &CosmeticEntitlements,
) -> AppTheme {
    let Some(sel) = selected else {
        return SUPPORTER_THEMES
            .iter()
            .find(|&&(_, ent)| entitlements.includes(ent))
            .map(|&(theme, _)| theme)
            .unwrap_or(AppTheme::White);
    };
    if available_app_themes(entitlements).contains(&sel) {
        sel
    } else {
        AppTheme::White
    }
}

pub fn resolve_custom_theme_colors(
    colors: &CustomThemeColors,
    member_tier: Option<MemberTier>,
) -> CustomThemeColors {
    if member_tier.is_none() {
        CustomThemeColors::solid(colors.second.clone())
    } else {
        colors.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileBackgroundSelection {
    Catalog(String),
    Custom(String),
}

pub fn resolve_profile_background(
    profile_background_id: Option<&str>,
    profile_background_url: Option<&str>,
    entitlements: &CosmeticEntitlements,
) -> Option<ProfileBackgroundSelection> {
    if !entitlements.includes(CosmeticEntitlement::ProfileBackgrounds) {
        return None;
    }
    if let Some(url) = profile_background_url.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(ProfileBackgroundSelection::Custom(url.to_owned()));
    }
    if let Some(id) = profile_background_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(ProfileBackgroundSelection::Catalog(id.to_owned()));
    }
    None
}

// ---- Repositories ----

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredMemberAccess {
    user_id: String,
    access: MemberAccess,
}

pub struct MemberAccessRepository {
    client: Arc<SupabaseClient>,
    storage: Arc<AppStorage>,
    access: RwLock<MemberAccess>,
    verified: Mutex<Option<(String, Instant)>>,
    epoch: AtomicU64,
    retry_delays: Vec<Duration>,
}

impl MemberAccessRepository {
    pub fn new(client: Arc<SupabaseClient>, storage: Arc<AppStorage>) -> Arc<Self> {
        Arc::new(Self {
            client,
            storage,
            access: RwLock::new(MemberAccess::none()),
            verified: Mutex::new(None),
            epoch: AtomicU64::new(0),
            retry_delays: MEMBER_ACCESS_RETRY_DELAYS.to_vec(),
        })
    }

    pub fn with_retry_delays(
        client: Arc<SupabaseClient>,
        storage: Arc<AppStorage>,
        retry_delays: Vec<Duration>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            storage,
            access: RwLock::new(MemberAccess::none()),
            verified: Mutex::new(None),
            epoch: AtomicU64::new(0),
            retry_delays,
        })
    }

    pub async fn access(&self) -> MemberAccess {
        self.access.read().await.clone()
    }

    pub async fn hydrate_cached(&self, user_id: &str) -> Result<MemberAccess, AppError> {
        let epoch = self.epoch.load(Ordering::Acquire);
        let storage = self.storage.clone();
        let raw = tokio::task::spawn_blocking(move || storage.get_kv(MEMBER_ACCESS_KV_KEY))
            .await
            .map_err(|e| AppError::Platform(format!("member access hydrate join error: {e}")))??;
        let access = raw
            .and_then(|s| serde_json::from_str::<StoredMemberAccess>(&s).ok())
            .filter(|stored| stored.user_id == user_id)
            .map(|stored| stored.access)
            .unwrap_or_else(MemberAccess::none);
        let mut guard = self.access.write().await;
        if self.epoch.load(Ordering::Acquire) != epoch {
            return Ok(guard.clone());
        }
        *guard = access.clone();
        Ok(access)
    }

    pub async fn refresh_if_stale(&self, user_id: &str) -> MemberAccess {
        let is_stale = self
            .verified
            .lock()
            .await
            .as_ref()
            .is_none_or(|(uid, at)| uid != user_id || at.elapsed() >= MEMBER_ACCESS_VERIFY_INTERVAL);
        if !is_stale {
            return self.access().await;
        }
        self.refresh(user_id).await
    }

    /// Calls `get_my_member_access` with `[1, 2, 4]s` retries; retains cached access if unreachable.
    pub async fn refresh(&self, user_id: &str) -> MemberAccess {
        let epoch = self.epoch.load(Ordering::Acquire);
        let _ = self.hydrate_cached(user_id).await;
        let mut last_err = None;
        for attempt in 0..=self.retry_delays.len() {
            if self.epoch.load(Ordering::Acquire) != epoch {
                return MemberAccess::none();
            }
            match self.client.rpc_get_my_member_access().await {
                Ok(rows) => {
                    if self.epoch.load(Ordering::Acquire) != epoch {
                        return MemberAccess::none();
                    }
                    let remote = rows
                        .into_iter()
                        .next()
                        .map(|r| MemberAccess::from_wire(&r.tier, &r.entitlements))
                        .unwrap_or_else(MemberAccess::none);
                    let _ = self.save_cached(user_id, &remote).await;
                    let mut access_guard = self.access.write().await;
                    if self.epoch.load(Ordering::Acquire) != epoch {
                        drop(access_guard);
                        let storage = self.storage.clone();
                        let _ = tokio::task::spawn_blocking(move || storage.delete_kv(MEMBER_ACCESS_KV_KEY)).await;
                        return MemberAccess::none();
                    }
                    *access_guard = remote.clone();
                    drop(access_guard);
                    let mut verified_guard = self.verified.lock().await;
                    if self.epoch.load(Ordering::Acquire) == epoch {
                        *verified_guard = Some((user_id.to_owned(), Instant::now()));
                    }
                    return remote;
                }
                Err(err) => {
                    last_err = Some(err);
                    if let Some(delay) = self.retry_delays.get(attempt) {
                        tokio::time::sleep(*delay).await;
                    }
                }
            }
        }
        if self.epoch.load(Ordering::Acquire) != epoch {
            return MemberAccess::none();
        }
        if let Some(err) = last_err {
            tracing::warn!(%err, "member access verification failed; retaining cached access");
        }
        self.access().await
    }

    pub async fn fetch_overview(&self) -> Result<MembershipOverview, SupabaseError> {
        let rows = self.client.rpc_get_my_membership_overview().await?;
        Ok(rows
            .into_iter()
            .next()
            .map(MembershipOverview::from_response)
            .unwrap_or_default())
    }

    pub async fn clear_local_state(&self) -> Result<(), AppError> {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        *self.access.write().await = MemberAccess::none();
        *self.verified.lock().await = None;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.delete_kv(MEMBER_ACCESS_KV_KEY))
            .await
            .map_err(|e| AppError::Platform(format!("member access clear join error: {e}")))??;
        Ok(())
    }

    async fn save_cached(&self, user_id: &str, access: &MemberAccess) -> Result<(), AppError> {
        let serialized = serde_json::to_string(&StoredMemberAccess {
            user_id: user_id.to_owned(),
            access: access.clone(),
        })?;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.set_kv(MEMBER_ACCESS_KV_KEY, &serialized))
            .await
            .map_err(|e| AppError::Platform(format!("member access save join error: {e}")))??;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileBackgroundCatalogItem {
    pub id: String,
    pub display_name: String,
    pub landscape_asset_key: String,
    pub portrait_asset_key: Option<String>,
    pub storage_path: String,
    pub portrait_storage_path: Option<String>,
    pub asset_version: i32,
}

impl ProfileBackgroundCatalogItem {
    fn from_remote(remote: RemoteProfileBackgroundCatalogItem) -> Self {
        let landscape_asset_key = format!("{}-v{}.png", remote.id, remote.asset_version);
        let portrait_asset_key = remote
            .portrait_storage_path
            .as_ref()
            .map(|_| format!("{}-portrait-v{}.png", remote.id, remote.asset_version));
        Self {
            id: remote.id,
            display_name: remote.display_name,
            landscape_asset_key,
            portrait_asset_key,
            storage_path: remote.storage_path,
            portrait_storage_path: remote.portrait_storage_path,
            asset_version: remote.asset_version,
        }
    }
}

pub struct ProfileBackgroundRepository {
    client: Arc<SupabaseClient>,
    storage: Arc<AppStorage>,
    cache_dir: PathBuf,
    catalog: RwLock<Vec<ProfileBackgroundCatalogItem>>,
}

impl ProfileBackgroundRepository {
    pub fn new(client: Arc<SupabaseClient>, storage: Arc<AppStorage>) -> Arc<Self> {
        let cache_dir = storage
            .paths()
            .cache_dir
            .join("member_profile_backgrounds");
        Arc::new(Self {
            client,
            storage,
            cache_dir,
            catalog: RwLock::new(Vec::new()),
        })
    }

    pub async fn catalog(&self) -> Vec<ProfileBackgroundCatalogItem> {
        self.catalog.read().await.clone()
    }

    pub async fn hydrate_from_cache(&self) -> Vec<ProfileBackgroundCatalogItem> {
        if !self.catalog.read().await.is_empty() {
            return self.catalog.read().await.clone();
        }
        let storage = self.storage.clone();
        let raw = tokio::task::spawn_blocking(move || storage.get_kv(PROFILE_BACKGROUND_CATALOG_KV_KEY))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
        let items: Vec<ProfileBackgroundCatalogItem> = raw
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if !items.is_empty() {
            *self.catalog.write().await = items.clone();
        }
        items
    }

    pub async fn fetch_catalog(
        &self,
        entitlements: &CosmeticEntitlements,
    ) -> Result<Vec<ProfileBackgroundCatalogItem>, SupabaseError> {
        if !entitlements.includes(CosmeticEntitlement::ProfileBackgrounds) {
            return Ok(Vec::new());
        }
        let remote = self
            .client
            .rpc_get_member_profile_background_catalog()
            .await?;
        let items: Vec<ProfileBackgroundCatalogItem> = remote
            .into_iter()
            .map(ProfileBackgroundCatalogItem::from_remote)
            .collect();
        let serialized = serde_json::to_string(&items)?;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || {
            storage.set_kv(PROFILE_BACKGROUND_CATALOG_KV_KEY, &serialized)
        })
        .await
        .map_err(|e| AppError::Platform(format!("bg catalog save join error: {e}")))??;
        *self.catalog.write().await = items.clone();
        Ok(items)
    }

    pub async fn download_asset(
        &self,
        item: &ProfileBackgroundCatalogItem,
        portrait: bool,
    ) -> Result<Vec<u8>, SupabaseError> {
        let (key, path) = if portrait
            && let (Some(pk), Some(pp)) = (&item.portrait_asset_key, &item.portrait_storage_path)
        {
            (pk.as_str(), pp.as_str())
        } else {
            (item.landscape_asset_key.as_str(), item.storage_path.as_str())
        };
        let safe_key = sanitize_cache_key(key)?;
        let _ = validate_storage_path(path)?;
        let file_path = self.cache_dir.join(&safe_key);

        if let Ok(bytes) = tokio::task::spawn_blocking({
            let p = file_path.clone();
            move || fs::read(p)
        })
        .await
            && let Ok(data) = bytes
        {
            return Ok(data);
        }

        let bytes = self
            .client
            .storage_download_authenticated(StorageBucket::MemberProfileBackgrounds, path)
            .await?;
        let dir = self.cache_dir.clone();
        let data_clone = bytes.clone();
        let _ = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            fs::create_dir_all(&dir)?;
            fs::write(file_path, data_clone)?;
            Ok(())
        })
        .await;
        Ok(bytes)
    }

    pub async fn invalidate(&self) -> Result<(), AppError> {
        self.catalog.write().await.clear();
        let storage = self.storage.clone();
        let cache_dir = self.cache_dir.clone();
        tokio::task::spawn_blocking(move || -> Result<(), AppError> {
            storage.delete_kv(PROFILE_BACKGROUND_CATALOG_KV_KEY)?;
            if cache_dir.exists() {
                let _ = fs::remove_dir_all(&cache_dir);
            }
            Ok(())
        })
        .await
        .map_err(|e| AppError::Platform(format!("bg catalog clear join error: {e}")))??;
        Ok(())
    }
}

pub(crate) fn sanitize_cache_key(raw: &str) -> Result<String, SupabaseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.bytes().any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
    {
        return Err(SupabaseError::InvalidInput(format!(
            "invalid member asset cache key: {trimmed}"
        )));
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entitlement_gating_matches_reference() {
        let free = CosmeticEntitlements::none();
        assert_eq!(resolve_app_theme(Some(AppTheme::Gold), &free), AppTheme::White);
        assert_eq!(
            resolve_app_theme(Some(AppTheme::Crimson), &free),
            AppTheme::Crimson
        );
        let grad = CustomThemeColors {
            first: "#111111".to_owned(),
            second: "#222222".to_owned(),
            third: "#333333".to_owned(),
        };
        assert_eq!(
            resolve_custom_theme_colors(&grad, None),
            CustomThemeColors::solid("#222222")
        );
        assert_eq!(resolve_custom_theme_colors(&grad, Some(MemberTier::Supporter)), grad);
        assert_eq!(
            resolve_profile_background(Some("bg-1"), None, &free),
            None
        );

        let ent = CosmeticEntitlements::new([
            CosmeticEntitlement::GoldTheme,
            CosmeticEntitlement::ProfileBackgrounds,
        ]);
        assert_eq!(resolve_app_theme(Some(AppTheme::Gold), &ent), AppTheme::Gold);
        assert_eq!(
            resolve_profile_background(Some("bg-1"), None, &ent),
            Some(ProfileBackgroundSelection::Catalog("bg-1".to_owned()))
        );
    }
}
