use std::collections::{BTreeMap, BTreeSet};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS: i64 = 6 * 60 * 60 * 1_000;

pub fn is_plugin_repository_refresh_due(last_updated_epoch_ms: i64, now_epoch_ms: i64) -> bool {
    last_updated_epoch_ms <= 0
        || now_epoch_ms.saturating_sub(last_updated_epoch_ms) >= PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub scrapers: Vec<PluginManifestScraper>,
}

fn default_supported_types() -> Vec<String> {
    vec!["movie".to_owned(), "tv".to_owned()]
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifestScraper {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub version: String,
    pub filename: String,
    #[serde(rename = "supportedTypes", default = "default_supported_types")]
    pub supported_types: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(rename = "hasSettings", default)]
    pub has_settings: bool,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(rename = "contentLanguage", default)]
    pub content_language: Option<Vec<String>>,
    #[serde(rename = "supportedPlatforms", default)]
    pub supported_platforms: Option<Vec<String>>,
    #[serde(rename = "disabledPlatforms", default)]
    pub disabled_platforms: Option<Vec<String>>,
    #[serde(default)]
    pub formats: Option<Vec<String>>,
    #[serde(rename = "supportedFormats", default)]
    pub supported_formats: Option<Vec<String>>,
    #[serde(rename = "supportsExternalPlayer", default)]
    pub supports_external_player: Option<bool>,
    #[serde(default)]
    pub limited: Option<bool>,
    #[serde(default)]
    pub settings: Option<Vec<PluginSettingsField>>,
}

impl PluginManifestScraper {
    pub fn effective_enabled(&self) -> bool {
        self.enabled && !self.disabled.unwrap_or(false)
    }

    pub fn is_supported_on_platform(&self, platform_tags: &BTreeSet<String>) -> bool {
        if let Some(supported) = &self.supported_platforms
            && !supported.is_empty()
            && !supported
                .iter()
                .any(|tag| platform_tags.contains(&tag.to_ascii_lowercase()))
        {
            return false;
        }
        if let Some(disabled) = &self.disabled_platforms
            && disabled
                .iter()
                .any(|tag| platform_tags.contains(&tag.to_ascii_lowercase()))
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRepositoryItem {
    pub manifest_url: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub scraper_count: usize,
    #[serde(default)]
    pub last_updated: i64,
    #[serde(default)]
    pub is_refreshing: bool,
    #[serde(default)]
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginScraper {
    pub id: String,
    pub repository_url: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    pub filename: String,
    #[serde(default = "default_supported_types")]
    pub supported_types: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub manifest_enabled: bool,
    #[serde(default)]
    pub has_settings: bool,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub content_language: Vec<String>,
    #[serde(default)]
    pub formats: Option<Vec<String>>,
    #[serde(default)]
    pub settings_schema: Option<Vec<PluginSettingsField>>,
    /// Explicitly opt-in network access to loopback/private IPs (`P0-05`). Defaults to `false`.
    #[serde(default)]
    pub allow_private_network: bool,
    /// Explicitly opt-in injection of `TMDB_API_KEY` into JS globals (`P0-05`). Defaults to `false`.
    #[serde(default)]
    pub allow_tmdb_key: bool,
    #[serde(default)]
    pub code_sha256: String,
    #[serde(default)]
    pub code: String,
}

impl PluginScraper {
    pub fn supports_type(&self, media_type: &str) -> bool {
        let normalized = normalize_plugin_type(media_type);
        self.supported_types
            .iter()
            .any(|t| normalize_plugin_type(t) == normalized)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSettingsFieldOption {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSettingsField {
    #[serde(rename = "type", default = "default_info_type")]
    pub field_type: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub options: Option<Vec<PluginSettingsFieldOption>>,
    #[serde(rename = "defaultValue", default)]
    pub default_value: Option<Value>,
    #[serde(rename = "isPassword", default)]
    pub is_password: bool,
}

fn default_info_type() -> String {
    "info".to_owned()
}

/// UI-safe view of a plugin setting field. Secret (`isPassword: true`) values are NEVER returned;
/// only `has_value` and masked `secret_hint` are exposed (`P0-06`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSettingsViewItem {
    pub field: PluginSettingsField,
    /// Non-secret value when `is_password == false`; always `None` when `is_password == true`.
    pub value: Option<Value>,
    pub has_value: bool,
    pub secret_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSubtitleResult {
    pub url: String,
    pub language: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub headers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRuntimeResult {
    pub title: String,
    #[serde(default)]
    pub name: Option<String>,
    pub url: String,
    #[serde(default)]
    pub quality: Option<String>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub stream_type: Option<String>,
    #[serde(default)]
    pub seeders: Option<i64>,
    #[serde(default)]
    pub peers: Option<i64>,
    #[serde(default)]
    pub info_hash: Option<String>,
    #[serde(default)]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub subtitles: Option<Vec<PluginSubtitleResult>>,
    #[serde(default)]
    pub clear_keys: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStreamProxyHeaders {
    #[serde(default)]
    pub request: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PluginStreamBehaviorHints {
    #[serde(default)]
    pub not_web_ready: bool,
    #[serde(default)]
    pub proxy_headers: Option<PluginStreamProxyHeaders>,
    #[serde(default)]
    pub clear_keys: Option<String>,
}

/// Normalized stream item produced from `PluginRuntimeResult` (`StreamFetchSupport.kt:82-135`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStreamItem {
    pub name: String,
    pub description: Option<String>,
    pub url: String,
    pub info_hash: Option<String>,
    pub source_name: String,
    pub addon_logo: Option<String>,
    pub addon_name: String,
    pub addon_id: String,
    pub stream_type: Option<String>,
    pub behavior_hints: PluginStreamBehaviorHints,
    pub external_subtitles: Vec<PluginSubtitleResult>,
}

impl PluginRuntimeResult {
    /// Converts a raw plugin result into a normalized stream item, stripping `Range` headers and
    /// flagging `not_web_ready = true` whenever remaining request headers are present.
    pub fn to_stream_item(
        &self,
        scraper: &PluginScraper,
        addon_name: Option<&str>,
        addon_id: Option<&str>,
        include_scraper_name_in_subtitle: bool,
    ) -> PluginStreamItem {
        let mut subtitle_parts = Vec::new();
        if include_scraper_name_in_subtitle && !scraper.name.trim().is_empty() {
            subtitle_parts.push(scraper.name.as_str());
        }
        for part in [&self.quality, &self.size, &self.language] {
            if let Some(text) = part.as_deref()
                && !text.trim().is_empty()
            {
                subtitle_parts.push(text);
            }
        }
        let description = if subtitle_parts.is_empty() {
            None
        } else {
            Some(subtitle_parts.join(" • "))
        };

        let mut request_headers = BTreeMap::new();
        if let Some(headers) = &self.headers {
            for (k, v) in headers {
                let name = k.trim();
                let value = v.trim();
                if !name.is_empty() && !value.is_empty() && !name.eq_ignore_ascii_case("range") {
                    request_headers.insert(name.to_owned(), value.to_owned());
                }
            }
        }

        let behavior_hints = if request_headers.is_empty() {
            PluginStreamBehaviorHints {
                not_web_ready: false,
                proxy_headers: None,
                clear_keys: self.clear_keys.clone(),
            }
        } else {
            PluginStreamBehaviorHints {
                not_web_ready: true,
                proxy_headers: Some(PluginStreamProxyHeaders {
                    request: request_headers,
                }),
                clear_keys: self.clear_keys.clone(),
            }
        };

        PluginStreamItem {
            name: self.name.clone().unwrap_or_else(|| self.title.clone()),
            description,
            url: self.url.clone(),
            info_hash: self.info_hash.clone(),
            source_name: scraper.name.clone(),
            addon_logo: scraper
                .logo
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            addon_name: addon_name.unwrap_or(&scraper.name).to_owned(),
            addon_id: addon_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("plugin:{}", scraper.id)),
            stream_type: self
                .stream_type
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty()),
            behavior_hints,
            external_subtitles: self.subtitles.clone().unwrap_or_default(),
        }
    }
}

pub fn normalize_plugin_type(value: &str) -> String {
    match value.to_ascii_lowercase().as_str() {
        "series" | "show" | "other" => "tv".to_owned(),
        other => other.to_owned(),
    }
}

/// Restores declared episodic `"series"` JS type after TMDB bridge normalized it to `"tv"`.
pub fn js_plugin_media_type<'a>(
    media_type: &'a str,
    supported_types: &[String],
    season: Option<i64>,
    episode: Option<i64>,
) -> &'a str {
    if media_type.eq_ignore_ascii_case("tv")
        && season.is_some()
        && episode.is_some()
        && supported_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case("series"))
    {
        "series"
    } else {
        media_type
    }
}

/// Strips `tmdb:` / `tmdb/` prefix, `:season:episode` suffix, and trailing path segment.
pub fn plugin_content_id(video_id: &str, season: Option<i64>, episode: Option<i64>) -> String {
    let trimmed = video_id.trim();
    if trimmed.is_empty() {
        return video_id.to_owned();
    }
    let without_prefix = trimmed
        .strip_prefix("tmdb:")
        .or_else(|| trimmed.strip_prefix("tmdb/"))
        .unwrap_or(trimmed);
    let without_suffix = match (season, episode) {
        (Some(s), Some(e)) => {
            let suffix = format!(":{s}:{e}");
            without_prefix.strip_suffix(&suffix).unwrap_or(without_prefix)
        }
        _ => without_prefix,
    };
    let head = without_suffix.split('/').next().unwrap_or(without_suffix);
    if head.is_empty() {
        trimmed.to_owned()
    } else {
        head.to_owned()
    }
}

/// Normalizes ClearKey JSON representations (string `kid:k,...`, object `{kid:k}`, or
/// array `[{kid,k}]`) into deduplicated lowercase hex pairs `"kid:key,..."` (`StreamClearKeys.kt`).
pub fn to_stream_clear_keys(value: Option<&Value>) -> Option<String> {
    let pairs: Vec<(Option<&str>, Option<&str>)> = match value? {
        Value::String(raw) => raw
            .split([',', ';'])
            .map(|entry| match entry.split_once(':') {
                Some((kid, k)) => (Some(kid), Some(k)),
                None => (None, None),
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .map(|(kid, key)| (Some(kid.as_str()), key.as_str()))
            .collect(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let obj = item.as_object()?;
                Some((
                    obj.get("kid").and_then(Value::as_str),
                    obj.get("k").and_then(Value::as_str),
                ))
            })
            .collect(),
        _ => return None,
    };

    let mut seen = BTreeSet::new();
    let mut normalized = Vec::new();
    for (kid, key) in pairs {
        if let (Some(kid_hex), Some(key_hex)) = (clear_key_hex(kid), clear_key_hex(key)) {
            let pair = format!("{kid_hex}:{key_hex}");
            if seen.insert(pair.clone()) {
                normalized.push(pair);
            }
        }
    }
    if normalized.is_empty() {
        None
    } else {
        Some(normalized.join(","))
    }
}

fn clear_key_hex(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    let stripped = text.replace('-', "");
    if stripped.len() == 32 && stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(stripped.to_ascii_lowercase());
    }
    let normalized_b64 = text
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_owned();
    let bytes = URL_SAFE_NO_PAD.decode(normalized_b64).ok()?;
    if bytes.len() == 16 {
        Some(hex::encode(bytes))
    } else {
        None
    }
}

pub fn current_platform_tags() -> BTreeSet<String> {
    let mut tags = BTreeSet::new();
    tags.insert("desktop".to_owned());
    tags.insert("jvm".to_owned());
    if cfg!(target_os = "windows") {
        tags.insert("windows".to_owned());
    } else if cfg!(target_os = "macos") {
        tags.insert("macos".to_owned());
    } else if cfg!(target_os = "linux") {
        tags.insert("linux".to_owned());
    }
    tags
}
