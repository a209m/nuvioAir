use nuvio_core::{AppError, AppStorage, RuntimeConfig, SecretVault};
use serde::{Deserialize, Serialize};

pub const TMDB_SETTINGS_NAMESPACE: &str = "tmdb";
const LEGACY_TMDB_SETTINGS_NAMESPACE: &str = "tmdb_settings";

pub fn tmdb_api_key_vault_key(profile_index: i64) -> String {
    format!("p{profile_index}:provider:tmdb_api_key")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TmdbSettings {
    pub enabled: bool,
    /// Never serialized into SQLite `profile_settings`; persisted exclusively in `SecretVault`.
    #[serde(skip)]
    pub api_key: String,
    pub language: String,
    pub use_trailers: bool,
    pub use_artwork: bool,
    pub use_basic_info: bool,
    pub use_details: bool,
    pub use_credits: bool,
    pub use_productions: bool,
    pub use_networks: bool,
    pub use_episodes: bool,
    pub use_season_posters: bool,
    pub use_more_like_this: bool,
    pub use_collections: bool,
}

impl Default for TmdbSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            api_key: String::new(),
            language: "en".to_owned(),
            use_trailers: true,
            use_artwork: true,
            use_basic_info: true,
            use_details: true,
            use_credits: true,
            use_productions: true,
            use_networks: true,
            use_episodes: true,
            use_season_posters: true,
            use_more_like_this: true,
            use_collections: true,
        }
    }
}

impl TmdbSettings {
    /// Returns the custom vault API key when non-blank, otherwise falls back to `RuntimeConfig::tmdb_api_key`.
    pub fn effective_api_key(&self, config: &RuntimeConfig) -> String {
        let custom = self.api_key.trim();
        if !custom.is_empty() {
            return custom.to_owned();
        }
        config.tmdb_api_key.trim().to_owned()
    }

    pub fn normalized_language(&self) -> String {
        normalize_tmdb_language(Some(&self.language))
    }

    /// Loads non-secret settings from SQLite `profile_settings` and custom API key from `SecretVault`.
    pub fn load(storage: &AppStorage, profile_index: i64) -> Result<Self, AppError> {
        let mut settings = match storage.get_profile_setting(profile_index, TMDB_SETTINGS_NAMESPACE)? {
            Some(json) => serde_json::from_str::<TmdbSettings>(&json)?,
            None => storage
                .get_profile_setting(profile_index, LEGACY_TMDB_SETTINGS_NAMESPACE)?
                .and_then(|json| parse_legacy_flat_tmdb_settings(&json))
                .unwrap_or_default(),
        };
        settings.language = normalize_tmdb_language(Some(&settings.language));
        settings.api_key = load_tmdb_api_key(storage.vault(), profile_index)?;
        Ok(settings)
    }

    /// Saves non-secret settings into SQLite `profile_settings` (`api_key` skipped by serde)
    /// and stores/deletes the custom API key solely in `SecretVault`.
    pub fn save(&self, storage: &AppStorage, profile_index: i64) -> Result<(), AppError> {
        storage.ensure_profile_exists(profile_index)?;
        let mut clean = self.clone();
        clean.language = normalize_tmdb_language(Some(&clean.language));
        clean.api_key.clear();
        let json = serde_json::to_string(&clean)?;
        storage.set_profile_setting(profile_index, TMDB_SETTINGS_NAMESPACE, &json)?;
        save_tmdb_api_key(storage.vault(), profile_index, &self.api_key)?;
        Ok(())
    }
}

pub fn load_tmdb_api_key(vault: &SecretVault, profile_index: i64) -> Result<String, AppError> {
    Ok(vault
        .get_secret(&tmdb_api_key_vault_key(profile_index))?
        .map(|s| s.trim().to_owned())
        .unwrap_or_default())
}

pub fn save_tmdb_api_key(
    vault: &SecretVault,
    profile_index: i64,
    api_key: &str,
) -> Result<(), AppError> {
    let key = tmdb_api_key_vault_key(profile_index);
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        vault.delete_secret(&key)
    } else {
        vault.set_secret(&key, trimmed)
    }
}

fn parse_legacy_flat_tmdb_settings(json: &str) -> Option<TmdbSettings> {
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

/// Normalizes TMDB language tags (`xx_YY` / `xx-yy` -> `xx-YY`), mapping `"es-419"` -> `"es-MX"`.
pub fn normalize_tmdb_language(language: Option<&str>) -> String {
    let Some(raw) = language.map(str::trim).filter(|s| !s.is_empty()) else {
        return "en".to_owned();
    };
    let replaced = raw.replace('_', "-");
    let mut parts = replaced.split('-');
    let first = parts.next().unwrap_or_default();
    let normalized = match (parts.next(), parts.next()) {
        (Some(region), None) => format!("{}-{}", first.to_ascii_lowercase(), region.to_ascii_uppercase()),
        _ => replaced.to_ascii_lowercase(),
    };
    if normalized == "es-419" {
        "es-MX".to_owned()
    } else {
        normalized
    }
}
