use nuvio_core::{AppError, AppStorage, SecretVault};
use serde::{Deserialize, Serialize};

use crate::models::MetaExternalRating;

pub const MDBLIST_SETTINGS_NAMESPACE: &str = "mdblist";
const LEGACY_MDBLIST_SETTINGS_NAMESPACE: &str = "mdblist_settings";

pub const PROVIDER_IMDB: &str = "imdb";
pub const PROVIDER_TMDB: &str = "tmdb";
pub const PROVIDER_TOMATOES: &str = "tomatoes";
pub const PROVIDER_METACRITIC: &str = "metacritic";
pub const PROVIDER_TRAKT: &str = "trakt";
pub const PROVIDER_LETTERBOXD: &str = "letterboxd";
pub const PROVIDER_AUDIENCE: &str = "audience";
pub const PROVIDER_MAL: &str = "mal";

pub const DEFAULT_RATING_ORDER: &[&str] = &[
    PROVIDER_IMDB,
    PROVIDER_TMDB,
    PROVIDER_TOMATOES,
    PROVIDER_METACRITIC,
    PROVIDER_TRAKT,
    PROVIDER_LETTERBOXD,
    PROVIDER_AUDIENCE,
    PROVIDER_MAL,
];

pub const DEFAULT_WATCHED_THRESHOLD_PERCENT: u8 = 80;

pub fn mdblist_api_key_vault_key(profile_index: i64) -> String {
    format!("p{profile_index}:provider:mdblist_api_key")
}

pub fn mdblist_auth_vault_key(profile_index: i64) -> String {
    format!("p{profile_index}:tracker:mdblist_auth")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MdbListAuthScope {
    pub profile_id: i64,
    pub generation: u64,
}

impl Default for MdbListAuthScope {
    fn default() -> Self {
        Self {
            profile_id: 1,
            generation: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MdbListSettings {
    pub enabled: bool,
    /// Never persisted in SQLite `profile_settings`; stored exclusively in `SecretVault`.
    #[serde(skip)]
    pub api_key: String,
    pub use_imdb: bool,
    pub use_tmdb: bool,
    pub use_tomatoes: bool,
    pub use_metacritic: bool,
    pub use_trakt: bool,
    pub use_letterboxd: bool,
    pub use_audience: bool,
    pub use_mal: bool,
    pub show_on_hero: bool,
    pub rating_order: Vec<String>,
    pub watched_threshold_percent: u8,
    #[serde(skip)]
    pub account_scope: Option<MdbListAuthScope>,
}

impl Default for MdbListSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            api_key: String::new(),
            use_imdb: true,
            use_tmdb: true,
            use_tomatoes: true,
            use_metacritic: true,
            use_trakt: true,
            use_letterboxd: true,
            use_audience: true,
            use_mal: true,
            show_on_hero: false,
            rating_order: DEFAULT_RATING_ORDER.iter().map(|&s| s.to_owned()).collect(),
            watched_threshold_percent: DEFAULT_WATCHED_THRESHOLD_PERCENT,
            account_scope: None,
        }
    }
}

impl MdbListSettings {
    pub fn has_api_key(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    pub fn has_credentials(&self) -> bool {
        self.has_api_key() || self.account_scope.is_some()
    }

    pub fn is_active(&self) -> bool {
        self.enabled && self.has_credentials()
    }

    pub fn is_provider_enabled(&self, provider_id: &str) -> bool {
        match provider_id {
            PROVIDER_IMDB => self.use_imdb,
            PROVIDER_TMDB => self.use_tmdb,
            PROVIDER_TOMATOES => self.use_tomatoes,
            PROVIDER_METACRITIC => self.use_metacritic,
            PROVIDER_TRAKT => self.use_trakt,
            PROVIDER_LETTERBOXD => self.use_letterboxd,
            PROVIDER_AUDIENCE => self.use_audience,
            PROVIDER_MAL => self.use_mal,
            _ => false,
        }
    }

    pub fn enabled_providers_in_priority_order(&self) -> Vec<String> {
        normalize_mdblist_rating_order(&self.rating_order)
            .into_iter()
            .filter(|p| self.is_provider_enabled(p))
            .collect()
    }

    pub fn load(storage: &AppStorage, profile_index: i64) -> Result<Self, AppError> {
        let mut settings = match storage.get_profile_setting(profile_index, MDBLIST_SETTINGS_NAMESPACE)? {
            Some(json) => serde_json::from_str::<MdbListSettings>(&json)?,
            None => storage
                .get_profile_setting(profile_index, LEGACY_MDBLIST_SETTINGS_NAMESPACE)?
                .and_then(|json| parse_legacy_flat_mdblist_settings(&json))
                .unwrap_or_default(),
        };
        settings.rating_order = normalize_mdblist_rating_order(&settings.rating_order);
        settings.api_key = load_mdblist_api_key(storage.vault(), profile_index)?;
        Ok(settings)
    }

    pub fn save(&self, storage: &AppStorage, profile_index: i64) -> Result<(), AppError> {
        storage.ensure_profile_exists(profile_index)?;
        let mut clean = self.clone();
        clean.rating_order = normalize_mdblist_rating_order(&clean.rating_order);
        clean.api_key.clear();
        clean.account_scope = None;
        let json = serde_json::to_string(&clean)?;
        storage.set_profile_setting(profile_index, MDBLIST_SETTINGS_NAMESPACE, &json)?;
        save_mdblist_api_key(storage.vault(), profile_index, &self.api_key)?;
        Ok(())
    }
}

pub fn load_mdblist_api_key(vault: &SecretVault, profile_index: i64) -> Result<String, AppError> {
    Ok(vault
        .get_secret(&mdblist_api_key_vault_key(profile_index))?
        .map(|s| s.trim().to_owned())
        .unwrap_or_default())
}

pub fn save_mdblist_api_key(
    vault: &SecretVault,
    profile_index: i64,
    api_key: &str,
) -> Result<(), AppError> {
    let key = mdblist_api_key_vault_key(profile_index);
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        vault.delete_secret(&key)
    } else {
        vault.set_secret(&key, trimmed)
    }
}

fn parse_legacy_flat_mdblist_settings(json: &str) -> Option<MdbListSettings> {
    let val = serde_json::from_str::<serde_json::Value>(json).ok()?;
    let obj = val.as_object()?;
    if obj
        .values()
        .any(|v| v.get("type").is_some() && v.get("value").is_some())
    {
        return None;
    }
    serde_json::from_value(val).ok()
}

pub fn normalize_mdblist_rating_order(order: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(DEFAULT_RATING_ORDER.len());
    for raw in order {
        let lower = raw.trim().to_ascii_lowercase();
        if DEFAULT_RATING_ORDER.contains(&lower.as_str()) && !out.contains(&lower) {
            out.push(lower);
        }
    }
    for &provider in DEFAULT_RATING_ORDER {
        if !out.iter().any(|p| p == provider) {
            out.push(provider.to_owned());
        }
    }
    out
}

pub fn parse_mdblist_rating_order(raw: Option<&str>) -> Vec<String> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(text) => {
            let parts: Vec<String> = text.split(',').map(str::to_owned).collect();
            normalize_mdblist_rating_order(&parts)
        }
        None => DEFAULT_RATING_ORDER.iter().map(|&s| s.to_owned()).collect(),
    }
}

pub fn format_mdblist_rating_order(order: &[String]) -> String {
    normalize_mdblist_rating_order(order).join(",")
}

pub fn order_ratings_for_display(
    ratings: &[MetaExternalRating],
    order: &[String],
    max_items: usize,
) -> Vec<MetaExternalRating> {
    if ratings.is_empty() || max_items == 0 {
        return Vec::new();
    }
    if order.is_empty() {
        return ratings.iter().take(max_items).cloned().collect();
    }
    let mut ordered = Vec::with_capacity(ratings.len().min(max_items));
    for source in order {
        if ordered.len() >= max_items {
            break;
        }
        if let Some(found) = ratings.iter().find(|r| r.source == *source) {
            if !ordered.iter().any(|r: &MetaExternalRating| r.source == found.source) {
                ordered.push(found.clone());
            }
        }
    }
    for rating in ratings {
        if ordered.len() >= max_items {
            break;
        }
        if !ordered.iter().any(|r| r.source == rating.source) {
            ordered.push(rating.clone());
        }
    }
    ordered
}
