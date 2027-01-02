use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nuvio_core::db::AppStorage;
use nuvio_core::http::read_bounded_text;
use nuvio_core::ssrf::{shared_ssrf_http_client, validate_url_for_ssrf};
use nuvio_core::{AppError, redact_sensitive};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use url::Url;

use crate::models::{
    PluginManifest, PluginRepositoryItem, PluginScraper,
    PluginSettingsField, PluginSettingsViewItem, current_platform_tags,
};

const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_SCRAPER_CODE_BYTES: usize = 8 * 1024 * 1024;
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 10;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredRepoMetadata {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    scrapers: Vec<StoredScraperMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredScraperMetadata {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    version: String,
    filename: String,
    #[serde(default)]
    supported_types: Vec<String>,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    manifest_enabled: bool,
    #[serde(default)]
    has_settings: bool,
    #[serde(default)]
    logo: Option<String>,
    #[serde(default)]
    content_language: Vec<String>,
    #[serde(default)]
    formats: Option<Vec<String>>,
    #[serde(default)]
    settings_schema: Option<Vec<PluginSettingsField>>,
    #[serde(default)]
    allow_private_network: bool,
    #[serde(default)]
    allow_tmdb_key: bool,
}

fn validate_scraper_id(id: &str) -> Result<(), AppError> {
    if id.is_empty() {
        return Err(AppError::InvalidArgument(
            "scraper id must not be empty".to_owned(),
        ));
    }
    if id.trim() != id {
        return Err(AppError::InvalidArgument(format!(
            "scraper id must not have leading or trailing whitespace: '{id}'"
        )));
    }
    if id
        .chars()
        .any(|c| matches!(c, ':' | '/' | '\\') || c.is_whitespace() || c.is_control())
    {
        return Err(AppError::InvalidArgument(format!(
            "scraper id contains forbidden character: '{id}'"
        )));
    }
    Ok(())
}

fn validate_manifest_scraper_ids(manifest: &PluginManifest) -> Result<(), AppError> {
    let mut seen = BTreeSet::new();
    for info in &manifest.scrapers {
        validate_scraper_id(&info.id)?;
        if !seen.insert(info.id.as_str()) {
            return Err(AppError::InvalidArgument(format!(
                "plugin manifest contains duplicate scraper id: '{}'",
                info.id
            )));
        }
    }
    Ok(())
}

/// Parses and validates a plugin repository `manifest.json`.
pub fn parse_manifest(payload: &str) -> Result<PluginManifest, AppError> {
    let manifest: PluginManifest = serde_json::from_str(payload)
        .map_err(|e| AppError::InvalidArgument(format!("invalid plugin manifest JSON: {e}")))?;
    if manifest.name.trim().is_empty() {
        return Err(AppError::InvalidArgument(
            "plugin manifest is missing name".to_owned(),
        ));
    }
    if manifest.version.trim().is_empty() {
        return Err(AppError::InvalidArgument(
            "plugin manifest is missing version".to_owned(),
        ));
    }
    if manifest.scrapers.is_empty() {
        return Err(AppError::InvalidArgument(
            "plugin manifest contains no scrapers".to_owned(),
        ));
    }
    validate_manifest_scraper_ids(&manifest)?;
    Ok(manifest)
}

pub fn normalize_manifest_url(raw_url: &str) -> Result<String, AppError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidArgument(
            "plugin repository URL must not be empty".to_owned(),
        ));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|e| AppError::InvalidArgument(format!("invalid plugin repository URL: {e}")))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(AppError::InvalidArgument(format!(
                "unsupported plugin repository URL scheme '{other}'"
            )));
        }
    }
    Ok(parsed.to_string())
}

pub fn resolve_scraper_url(manifest_url: &str, filename: &str) -> Result<String, AppError> {
    let trimmed = filename.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidArgument(
            "scraper filename cannot be empty".to_owned(),
        ));
    }
    if trimmed
        .split(['/', '\\'])
        .any(|segment| segment == "..")
    {
        return Err(AppError::InvalidArgument(format!(
            "scraper filename contains path traversal: '{trimmed}'"
        )));
    }
    let parsed = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Url::parse(trimmed)
            .map_err(|e| AppError::InvalidArgument(format!("invalid scraper URL '{trimmed}': {e}")))?
    } else {
        let base = manifest_url.split('?').next().unwrap_or(manifest_url);
        let base_dir = base.strip_suffix("/manifest.json").unwrap_or_else(|| {
            base.rsplit_once('/').map(|(dir, _)| dir).unwrap_or(base)
        });
        let joined = format!("{}/{}", base_dir.trim_end_matches('/'), trimmed.trim_start_matches('/'));
        Url::parse(&joined)
            .map_err(|e| AppError::InvalidArgument(format!("invalid scraper URL '{joined}': {e}")))?
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::InvalidArgument(format!(
            "unsupported scraper URL scheme '{}'",
            parsed.scheme()
        )));
    }
    if parsed.path_segments().is_some_and(|mut segs| segs.any(|s| s == "..")) {
        return Err(AppError::InvalidArgument(format!(
            "scraper URL contains path traversal: '{}'",
            parsed.as_str()
        )));
    }
    Ok(parsed.to_string())
}

pub fn compute_code_sha256(code: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(code.as_bytes());
    hex::encode(hasher.finalize())
}

fn encode_vault_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '%' => out.push_str("%25"),
            ':' => out.push_str("%3A"),
            _ => out.push(ch),
        }
    }
    out
}

/// Canonical `SecretVault` key format for plugin `isPassword: true` settings (`P0-06`).
pub fn scraper_secret_vault_key(profile_index: i64, scraper_id: &str, setting_key: &str) -> String {
    format!(
        "p{profile_index}:plugin:{}:{setting_key}",
        encode_vault_segment(scraper_id)
    )
}

pub fn scraper_secret_vault_prefix(profile_index: i64, scraper_id: &str) -> String {
    format!("p{profile_index}:plugin:{}:", encode_vault_segment(scraper_id))
}

struct UpsertRepoManifest<'a> {
    profile_index: i64,
    manifest_url: &'a str,
    manifest: &'a PluginManifest,
    scripts_by_info_id: &'a BTreeMap<String, String>,
    preserve_failed_ids: &'a BTreeSet<String>,
    sort_order: i64,
    repo_enabled: bool,
}

/// Profile-scoped SQLite + `SecretVault` repository for JS plugin repositories and scrapers.
pub struct PluginRepository {
    storage: Arc<AppStorage>,
}

impl PluginRepository {
    pub fn new(storage: Arc<AppStorage>) -> Self {
        Self { storage }
    }

    /// Resolves `profile_index`, honoring secondary profile `uses_primary_plugins` (`-> 1`).
    pub fn effective_profile_index(&self, profile_index: i64) -> Result<i64, AppError> {
        if !(1..=6).contains(&profile_index) {
            return Err(AppError::InvalidArgument(format!(
                "profile_index must be between 1 and 6, got {profile_index}"
            )));
        }
        if profile_index == 1 {
            return Ok(1);
        }
        let uses_primary: Option<i64> = self.storage.with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT uses_primary_plugins FROM profiles WHERE profile_index = ?1")?;
            let mut rows = stmt.query_map((profile_index,), |row| row.get(0))?;
            match rows.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })?;
        Ok(if uses_primary.unwrap_or(0) != 0 {
            1
        } else {
            profile_index
        })
    }

    pub fn list_repositories(&self, profile_index: i64) -> Result<Vec<PluginRepositoryItem>, AppError> {
        let eff = self.effective_profile_index(profile_index)?;
        self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT manifest_url, name, enabled, sort_order, repo_json, refreshed_at
                 FROM plugins
                 WHERE profile_index = ?1
                 ORDER BY sort_order ASC, manifest_url ASC",
            )?;
            let rows = stmt.query_map((eff,), |row| {
                let manifest_url: String = row.get(0)?;
                let name: Option<String> = row.get(1)?;
                let enabled: i64 = row.get(2)?;
                let sort_order: i64 = row.get(3)?;
                let repo_json: Option<String> = row.get(4)?;
                let refreshed_at: Option<i64> = row.get(5)?;
                Ok((manifest_url, name, enabled, sort_order, repo_json, refreshed_at))
            })?;

            let mut out = Vec::new();
            for row in rows {
                let (manifest_url, name, enabled, sort_order, repo_json, refreshed_at) = row?;
                let meta: StoredRepoMetadata = repo_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                out.push(PluginRepositoryItem {
                    name: name.unwrap_or_else(|| fallback_repo_name(&manifest_url)),
                    manifest_url,
                    description: meta.description,
                    version: meta.version,
                    author: meta.author,
                    enabled: enabled != 0,
                    sort_order,
                    scraper_count: meta.scrapers.len(),
                    last_updated: refreshed_at.unwrap_or(0),
                    is_refreshing: false,
                    error_message: None,
                });
            }
            Ok(out)
        })
    }

    pub fn list_scrapers(&self, profile_index: i64) -> Result<Vec<PluginScraper>, AppError> {
        let eff = self.effective_profile_index(profile_index)?;
        self.storage.with_conn(|conn| {
            let mut repo_stmt = conn.prepare(
                "SELECT manifest_url, enabled, repo_json
                 FROM plugins
                 WHERE profile_index = ?1
                 ORDER BY sort_order ASC, manifest_url ASC",
            )?;
            let repo_rows = repo_stmt.query_map((eff,), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })?;

            let mut scraper_stmt = conn.prepare(
                "SELECT scraper_id, code_sha256, code_js
                 FROM plugin_scrapers
                 WHERE profile_index = ?1 AND manifest_url = ?2",
            )?;

            let mut out = Vec::new();
            for repo_row in repo_rows {
                let (manifest_url, repo_enabled, repo_json) = repo_row?;
                let meta: StoredRepoMetadata = repo_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();

                let mut code_map: BTreeMap<String, (String, String)> = BTreeMap::new();
                let scraper_rows =
                    scraper_stmt.query_map((eff, &manifest_url), |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })?;
                for sr in scraper_rows {
                    let (id, sha, code) = sr?;
                    code_map.insert(id, (sha, code));
                }

                for s in meta.scrapers {
                    let Some((sha, code)) = code_map.remove(&s.id) else {
                        continue;
                    };
                    out.push(PluginScraper {
                        id: s.id,
                        repository_url: manifest_url.clone(),
                        name: s.name,
                        description: s.description,
                        version: s.version,
                        filename: s.filename,
                        supported_types: s.supported_types,
                        enabled: repo_enabled != 0 && s.enabled,
                        manifest_enabled: s.manifest_enabled,
                        has_settings: s.has_settings,
                        logo: s.logo,
                        content_language: s.content_language,
                        formats: s.formats,
                        settings_schema: s.settings_schema,
                        allow_private_network: s.allow_private_network,
                        allow_tmdb_key: s.allow_tmdb_key,
                        code_sha256: sha,
                        code,
                    });
                }
            }
            Ok(out)
        })
    }

    pub fn get_scraper(
        &self,
        profile_index: i64,
        scraper_id: &str,
    ) -> Result<Option<PluginScraper>, AppError> {
        Ok(self
            .list_scrapers(profile_index)?
            .into_iter()
            .find(|s| s.id == scraper_id))
    }

    /// Fetches a manifest + supported scraper scripts (SSRF-guarded unless `allow_private_network`)
    /// and persists them in `plugins` and `plugin_scrapers`.
    pub async fn add_repository(
        &self,
        profile_index: i64,
        raw_url: &str,
        allow_private_network: bool,
    ) -> Result<PluginRepositoryItem, AppError> {
        let manifest_url = normalize_manifest_url(raw_url)?;
        let existing = self.list_repositories(profile_index)?;
        if existing.iter().any(|r| r.manifest_url == manifest_url) {
            return Err(AppError::InvalidArgument(format!(
                "plugin repository already installed: {manifest_url}"
            )));
        }
        let sort_order = existing
            .iter()
            .map(|r| r.sort_order)
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let (manifest, codes, failed_scrapers) =
            fetch_manifest_and_scripts(&manifest_url, allow_private_network).await?;
        let mut item = self.upsert_repository_from_manifest(
            profile_index,
            &manifest_url,
            &manifest,
            &codes,
            sort_order,
            true,
        )?;
        if !failed_scrapers.is_empty() {
            let summary = failed_scrapers
                .iter()
                .map(|(_, msg)| msg.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            item.error_message = Some(format!("failed to fetch scraper(s): {summary}"));
        }
        Ok(item)
    }

    /// Refreshes an existing repository while preserving user enable/disable toggles,
    /// explicit per-scraper permissions (`allow_private_network`, `allow_tmdb_key`), and
    /// previously stored scraper code/metadata when individual scraper fetches fail.
    pub async fn refresh_repository(
        &self,
        profile_index: i64,
        raw_url: &str,
        allow_private_network: bool,
    ) -> Result<PluginRepositoryItem, AppError> {
        let manifest_url = normalize_manifest_url(raw_url)?;
        let existing = self
            .list_repositories(profile_index)?
            .into_iter()
            .find(|r| r.manifest_url == manifest_url)
            .ok_or_else(|| {
                AppError::NotFound(format!("plugin repository not found: {manifest_url}"))
            })?;
        let (manifest, codes, failed_scrapers) =
            fetch_manifest_and_scripts(&manifest_url, allow_private_network).await?;
        let preserve_ids: BTreeSet<String> = failed_scrapers
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        let mut item = self.upsert_repository_from_manifest_inner(UpsertRepoManifest {
            profile_index,
            manifest_url: &manifest_url,
            manifest: &manifest,
            scripts_by_info_id: &codes,
            preserve_failed_ids: &preserve_ids,
            sort_order: existing.sort_order,
            repo_enabled: existing.enabled,
        })?;
        if !failed_scrapers.is_empty() {
            let summary = failed_scrapers
                .iter()
                .map(|(_, msg)| msg.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            item.error_message = Some(format!("failed to fetch scraper(s): {summary}"));
        }
        Ok(item)
    }

    /// Persists a parsed manifest and map of `manifest_scraper.id -> js_code`.
    pub fn upsert_repository_from_manifest(
        &self,
        profile_index: i64,
        manifest_url: &str,
        manifest: &PluginManifest,
        scripts_by_info_id: &BTreeMap<String, String>,
        sort_order: i64,
        repo_enabled: bool,
    ) -> Result<PluginRepositoryItem, AppError> {
        let empty = BTreeSet::new();
        self.upsert_repository_from_manifest_inner(UpsertRepoManifest {
            profile_index,
            manifest_url,
            manifest,
            scripts_by_info_id,
            preserve_failed_ids: &empty,
            sort_order,
            repo_enabled,
        })
    }

    fn upsert_repository_from_manifest_inner(
        &self,
        args: UpsertRepoManifest<'_>,
    ) -> Result<PluginRepositoryItem, AppError> {
        let UpsertRepoManifest {
            profile_index,
            manifest_url,
            manifest,
            scripts_by_info_id,
            preserve_failed_ids,
            sort_order,
            repo_enabled,
        } = args;
        let eff = self.effective_profile_index(profile_index)?;
        self.storage.ensure_profile_exists(eff)?;
        validate_manifest_scraper_ids(manifest)?;
        let normalized_url = normalize_manifest_url(manifest_url)?;
        let url_lower = normalized_url.to_ascii_lowercase();
        let platform_tags = current_platform_tags();
        let now = now_unix_ms();

        let previous_meta = self.load_repo_meta(eff, &normalized_url)?;
        let prev_by_id: BTreeMap<String, StoredScraperMetadata> = previous_meta
            .map(|m| m.scrapers.into_iter().map(|s| (s.id.clone(), s)).collect())
            .unwrap_or_default();
        let existing_code_ids: BTreeSet<String> = if preserve_failed_ids.is_empty() {
            BTreeSet::new()
        } else {
            self.storage.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT scraper_id FROM plugin_scrapers WHERE profile_index = ?1 AND manifest_url = ?2",
                )?;
                let rows = stmt.query_map((eff, &normalized_url), |r| r.get::<_, String>(0))?;
                rows.collect::<Result<BTreeSet<_>, _>>().map_err(AppError::from)
            })?
        };

        let mut stored_scrapers = Vec::new();
        let mut code_entries: Vec<(String, String, String)> = Vec::new();

        for info in &manifest.scrapers {
            if !info.is_supported_on_platform(&platform_tags) {
                continue;
            }
            let scraper_id = format!("{url_lower}:{}", info.id);
            let Some(code) = scripts_by_info_id.get(&info.id) else {
                if preserve_failed_ids.contains(&info.id)
                    && let Some(prev_meta) = prev_by_id.get(&scraper_id)
                    && existing_code_ids.contains(&scraper_id)
                {
                    stored_scrapers.push(prev_meta.clone());
                }
                continue;
            };
            let prev = prev_by_id.get(&scraper_id);
            let manifest_enabled = info.effective_enabled();
            let enabled = if !manifest_enabled {
                false
            } else {
                prev.map(|p| p.enabled).unwrap_or(true)
            };
            let allow_private = prev.map(|p| p.allow_private_network).unwrap_or(false);
            let allow_tmdb = prev.map(|p| p.allow_tmdb_key).unwrap_or(false);

            let has_settings = info.has_settings
                || info
                    .settings
                    .as_ref()
                    .is_some_and(|s| !s.is_empty());

            stored_scrapers.push(StoredScraperMetadata {
                id: scraper_id.clone(),
                name: info.name.clone(),
                description: info.description.clone().unwrap_or_default(),
                version: info.version.clone(),
                filename: info.filename.clone(),
                supported_types: info.supported_types.clone(),
                enabled,
                manifest_enabled,
                has_settings,
                logo: info.logo.clone(),
                content_language: info.content_language.clone().unwrap_or_default(),
                formats: info
                    .formats
                    .clone()
                    .or_else(|| info.supported_formats.clone()),
                settings_schema: info.settings.clone(),
                allow_private_network: allow_private,
                allow_tmdb_key: allow_tmdb,
            });
            code_entries.push((scraper_id, compute_code_sha256(code), code.clone()));
        }

        let kept_ids: BTreeSet<String> = stored_scrapers.iter().map(|s| s.id.clone()).collect();
        let removed_ids: Vec<String> = prev_by_id
            .keys()
            .filter(|id| !kept_ids.contains(*id))
            .cloned()
            .collect();

        let scraper_count = stored_scrapers.len();
        let meta = StoredRepoMetadata {
            description: manifest.description.clone(),
            version: Some(manifest.version.clone()),
            author: manifest.author.clone(),
            scrapers: stored_scrapers,
        };
        let repo_json = serde_json::to_string(&meta)?;

        self.storage.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO plugins (profile_index, manifest_url, name, enabled, sort_order, repo_json, refreshed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(profile_index, manifest_url) DO UPDATE SET
                   name = excluded.name,
                   enabled = excluded.enabled,
                   sort_order = excluded.sort_order,
                   repo_json = excluded.repo_json,
                   refreshed_at = excluded.refreshed_at",
                (
                    eff,
                    &normalized_url,
                    &manifest.name,
                    if repo_enabled { 1i64 } else { 0i64 },
                    sort_order,
                    &repo_json,
                    now,
                ),
            )?;

            for (scraper_id, sha, code) in &code_entries {
                tx.execute(
                    "INSERT INTO plugin_scrapers (profile_index, scraper_id, manifest_url, code_sha256, code_js, settings_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, '{}')
                     ON CONFLICT(profile_index, scraper_id) DO UPDATE SET
                       manifest_url = excluded.manifest_url,
                       code_sha256 = excluded.code_sha256,
                       code_js = excluded.code_js",
                    (eff, scraper_id, &normalized_url, sha, code),
                )?;
            }

            for removed in &removed_ids {
                tx.execute(
                    "DELETE FROM plugin_scrapers WHERE profile_index = ?1 AND scraper_id = ?2",
                    (eff, removed),
                )?;
            }
            tx.commit()?;
            Ok(())
        })?;

        for removed in &removed_ids {
            self.delete_vault_secrets_for_scraper(eff, removed)?;
        }

        Ok(PluginRepositoryItem {
            manifest_url: normalized_url,
            name: manifest.name.clone(),
            description: manifest.description.clone(),
            version: Some(manifest.version.clone()),
            author: manifest.author.clone(),
            enabled: repo_enabled,
            sort_order,
            scraper_count,
            last_updated: now,
            is_refreshing: false,
            error_message: None,
        })
    }

    pub fn remove_repository(&self, profile_index: i64, manifest_url: &str) -> Result<bool, AppError> {
        let eff = self.effective_profile_index(profile_index)?;
        let normalized_url = normalize_manifest_url(manifest_url)?;

        let scraper_ids: Vec<String> = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT scraper_id FROM plugin_scrapers WHERE profile_index = ?1 AND manifest_url = ?2",
            )?;
            let rows = stmt.query_map((eff, &normalized_url), |r| r.get(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
        })?;

        let deleted = self.storage.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "DELETE FROM plugin_scrapers WHERE profile_index = ?1 AND manifest_url = ?2",
                (eff, &normalized_url),
            )?;
            let count = tx.execute(
                "DELETE FROM plugins WHERE profile_index = ?1 AND manifest_url = ?2",
                (eff, &normalized_url),
            )?;
            tx.commit()?;
            Ok(count > 0)
        })?;

        for id in scraper_ids {
            self.delete_vault_secrets_for_scraper(eff, &id)?;
        }
        Ok(deleted)
    }

    pub fn toggle_repository(
        &self,
        profile_index: i64,
        manifest_url: &str,
        enabled: bool,
    ) -> Result<(), AppError> {
        let eff = self.effective_profile_index(profile_index)?;
        let normalized_url = normalize_manifest_url(manifest_url)?;
        let updated = self.storage.with_conn(|conn| {
            conn.execute(
                "UPDATE plugins SET enabled = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                (if enabled { 1i64 } else { 0i64 }, eff, &normalized_url),
            )
            .map_err(AppError::from)
        })?;
        if updated == 0 {
            return Err(AppError::NotFound(format!(
                "plugin repository not found: {normalized_url}"
            )));
        }
        Ok(())
    }

    pub fn reorder_repositories(
        &self,
        profile_index: i64,
        ordered_manifest_urls: &[String],
    ) -> Result<(), AppError> {
        let eff = self.effective_profile_index(profile_index)?;
        let normalized_urls: Vec<String> = ordered_manifest_urls
            .iter()
            .map(|url| normalize_manifest_url(url))
            .collect::<Result<_, _>>()?;
        self.storage.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            for (idx, url) in normalized_urls.iter().enumerate() {
                tx.execute(
                    "UPDATE plugins SET sort_order = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                    (idx as i64, eff, url),
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn toggle_scraper(
        &self,
        profile_index: i64,
        scraper_id: &str,
        enabled: bool,
    ) -> Result<(), AppError> {
        self.mutate_scraper_meta(profile_index, scraper_id, |s| {
            s.enabled = enabled;
        })
    }

    pub fn set_scraper_permissions(
        &self,
        profile_index: i64,
        scraper_id: &str,
        allow_private_network: bool,
        allow_tmdb_key: bool,
    ) -> Result<(), AppError> {
        self.mutate_scraper_meta(profile_index, scraper_id, |s| {
            s.allow_private_network = allow_private_network;
            s.allow_tmdb_key = allow_tmdb_key;
        })
    }

    /// Saves scraper settings, routing every `isPassword: true` key strictly into `SecretVault`
    /// under `p{effective_idx}:plugin:{scraper_id}:{setting_key}` and NEVER writing secret values
    /// into SQLite `plugin_scrapers.settings_json` (`P0-06`).
    ///
    /// For password fields:
    /// - Present + non-empty string -> stored in `SecretVault`, stripped from `settings_json`.
    /// - Present + empty string or `null` -> deleted from `SecretVault`, stripped from `settings_json`.
    /// - Absent from `updates` -> existing `SecretVault` secret is left intact.
    pub fn save_scraper_settings(
        &self,
        profile_index: i64,
        scraper_id: &str,
        layout: &[PluginSettingsField],
        updates: &Map<String, Value>,
    ) -> Result<(), AppError> {
        let eff = self.effective_profile_index(profile_index)?;
        let password_keys: BTreeSet<&str> = layout
            .iter()
            .filter(|f| f.is_password && !f.key.is_empty())
            .map(|f| f.key.as_str())
            .collect();

        let existing_raw: Option<String> = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT settings_json FROM plugin_scrapers WHERE profile_index = ?1 AND scraper_id = ?2",
            )?;
            let mut rows = stmt.query_map((eff, scraper_id), |row| row.get(0))?;
            match rows.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })?;
        let Some(existing_raw) = existing_raw else {
            return Err(AppError::NotFound(format!(
                "plugin scraper not found: {scraper_id}"
            )));
        };

        let mut merged: Map<String, Value> = serde_json::from_str(&existing_raw).unwrap_or_default();

        // Scrub any pre-existing plaintext secret keys from SQLite settings_json (`P0-06`).
        for secret_key in &password_keys {
            merged.remove(*secret_key);
        }

        let vault = self.storage.vault();
        for (key, value) in updates {
            if password_keys.contains(key.as_str()) {
                let vault_key = scraper_secret_vault_key(eff, scraper_id, key);
                match value {
                    Value::Null => {
                        vault.delete_secret(&vault_key)?;
                    }
                    Value::String(secret_val) if secret_val.is_empty() => {
                        vault.delete_secret(&vault_key)?;
                    }
                    Value::String(secret_val) => {
                        vault.set_secret(&vault_key, secret_val)?;
                    }
                    other => {
                        let text = other.to_string();
                        if text.is_empty() {
                            vault.delete_secret(&vault_key)?;
                        } else {
                            vault.set_secret(&vault_key, &text)?;
                        }
                    }
                }
                merged.remove(key);
            } else {
                merged.insert(key.clone(), value.clone());
            }
        }

        let serialized = serde_json::to_string(&Value::Object(merged))?;
        self.storage.with_conn(|conn| {
            conn.execute(
                "UPDATE plugin_scrapers SET settings_json = ?1 WHERE profile_index = ?2 AND scraper_id = ?3",
                (&serialized, eff, scraper_id),
            )?;
            Ok(())
        })
    }

    /// Loads settings for UI rendering: password fields return `value: None` with `has_value` and
    /// masked `secret_hint` only (`P0-06`).
    pub fn load_scraper_settings_for_ui(
        &self,
        profile_index: i64,
        scraper_id: &str,
        layout: &[PluginSettingsField],
    ) -> Result<Vec<PluginSettingsViewItem>, AppError> {
        let eff = self.effective_profile_index(profile_index)?;
        let non_secret = self.load_raw_settings_map(eff, scraper_id)?;
        let vault = self.storage.vault();

        let mut out = Vec::with_capacity(layout.len());
        for field in layout {
            if field.is_password && !field.key.is_empty() {
                let vault_key = scraper_secret_vault_key(eff, scraper_id, &field.key);
                let has_value = vault.has_secret(&vault_key)?;
                let secret_hint = vault.secret_hint(&vault_key)?;
                out.push(PluginSettingsViewItem {
                    field: field.clone(),
                    value: None,
                    has_value,
                    secret_hint,
                });
            } else {
                let value = non_secret
                    .get(&field.key)
                    .cloned()
                    .or_else(|| field.default_value.clone());
                let has_value = value
                    .as_ref()
                    .is_some_and(|v| !v.is_null() && v.as_str() != Some(""));
                out.push(PluginSettingsViewItem {
                    field: field.clone(),
                    value,
                    has_value,
                    secret_hint: None,
                });
            }
        }
        Ok(out)
    }

    /// Builds the full runtime `SCRAPER_SETTINGS` JSON object by merging non-secret SQLite settings
    /// with `SecretVault` entries prefixed `p{effective_idx}:plugin:{scraper_id}:`.
    pub fn load_scraper_settings_json_for_runtime(
        &self,
        profile_index: i64,
        scraper_id: &str,
    ) -> Result<String, AppError> {
        let eff = self.effective_profile_index(profile_index)?;
        let mut map = self.load_raw_settings_map(eff, scraper_id)?;
        let prefix = scraper_secret_vault_prefix(eff, scraper_id);
        let vault = self.storage.vault();
        for key in vault.list_keys()? {
            if let Some(setting_key) = key.strip_prefix(&prefix)
                && !setting_key.is_empty()
                && let Some(secret_val) = vault.get_secret(&key)?
            {
                map.insert(setting_key.to_owned(), Value::String(secret_val));
            }
        }
        serde_json::to_string(&Value::Object(map)).map_err(AppError::from)
    }

    fn load_raw_settings_map(
        &self,
        effective_profile_index: i64,
        scraper_id: &str,
    ) -> Result<Map<String, Value>, AppError> {
        let raw: Option<String> = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT settings_json FROM plugin_scrapers WHERE profile_index = ?1 AND scraper_id = ?2",
            )?;
            let mut rows = stmt.query_map((effective_profile_index, scraper_id), |row| row.get(0))?;
            match rows.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })?;
        Ok(raw
            .as_deref()
            .and_then(|s| serde_json::from_str::<Map<String, Value>>(s).ok())
            .unwrap_or_default())
    }

    fn load_repo_meta(
        &self,
        effective_profile_index: i64,
        manifest_url: &str,
    ) -> Result<Option<StoredRepoMetadata>, AppError> {
        let raw: Option<String> = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT repo_json FROM plugins WHERE profile_index = ?1 AND manifest_url = ?2",
            )?;
            let mut rows = stmt.query_map((effective_profile_index, manifest_url), |row| row.get(0))?;
            match rows.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })?;
        Ok(raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok()))
    }

    fn mutate_scraper_meta(
        &self,
        profile_index: i64,
        scraper_id: &str,
        mutate: impl FnOnce(&mut StoredScraperMetadata),
    ) -> Result<(), AppError> {
        let eff = self.effective_profile_index(profile_index)?;
        let manifest_url: Option<String> = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT manifest_url FROM plugin_scrapers WHERE profile_index = ?1 AND scraper_id = ?2",
            )?;
            let mut rows = stmt.query_map((eff, scraper_id), |row| row.get(0))?;
            match rows.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })?;
        let Some(manifest_url) = manifest_url else {
            return Err(AppError::NotFound(format!(
                "plugin scraper not found: {scraper_id}"
            )));
        };
        let mut meta = self.load_repo_meta(eff, &manifest_url)?.ok_or_else(|| {
            AppError::NotFound(format!("plugin repository not found: {manifest_url}"))
        })?;
        let entry = meta
            .scrapers
            .iter_mut()
            .find(|s| s.id == scraper_id)
            .ok_or_else(|| {
                AppError::NotFound(format!("plugin scraper metadata not found: {scraper_id}"))
            })?;
        mutate(entry);
        let updated_json = serde_json::to_string(&meta)?;
        self.storage.with_conn(|conn| {
            conn.execute(
                "UPDATE plugins SET repo_json = ?1 WHERE profile_index = ?2 AND manifest_url = ?3",
                (&updated_json, eff, &manifest_url),
            )?;
            Ok(())
        })
    }

    fn delete_vault_secrets_for_scraper(
        &self,
        effective_profile_index: i64,
        scraper_id: &str,
    ) -> Result<(), AppError> {
        let prefix = scraper_secret_vault_prefix(effective_profile_index, scraper_id);
        let vault = self.storage.vault();
        for key in vault.list_keys()? {
            if key.starts_with(&prefix) {
                vault.delete_secret(&key)?;
            }
        }
        Ok(())
    }
}

async fn fetch_manifest_and_scripts(
    manifest_url: &str,
    allow_private_network: bool,
) -> Result<(PluginManifest, BTreeMap<String, String>, Vec<(String, String)>), AppError> {
    let manifest_text =
        fetch_text_ssrf_guarded(manifest_url, allow_private_network, MAX_MANIFEST_BYTES).await?;
    let manifest = parse_manifest(&manifest_text)?;
    let platform_tags = current_platform_tags();

    let mut scripts = BTreeMap::new();
    let mut failed_scrapers = Vec::new();
    for info in &manifest.scrapers {
        if !info.is_supported_on_platform(&platform_tags) {
            continue;
        }
        let code_url = match resolve_scraper_url(manifest_url, &info.filename) {
            Ok(url) => url,
            Err(err) => {
                let safe_err = redact_sensitive(&err.to_string());
                tracing::warn!(
                    scraper_id = %info.id,
                    filename = %redact_sensitive(&info.filename),
                    error = %safe_err,
                    "invalid plugin scraper URL"
                );
                failed_scrapers.push((info.id.clone(), format!("{}: {safe_err}", info.id)));
                continue;
            }
        };
        match fetch_text_ssrf_guarded(&code_url, allow_private_network, MAX_SCRAPER_CODE_BYTES).await
        {
            Ok(code) => {
                scripts.insert(info.id.clone(), code);
            }
            Err(err) => {
                let safe_err = redact_sensitive(&err.to_string());
                tracing::warn!(
                    scraper_id = %info.id,
                    url = %redact_sensitive(&code_url),
                    error = %safe_err,
                    "failed to fetch plugin scraper script"
                );
                failed_scrapers.push((info.id.clone(), format!("{}: {safe_err}", info.id)));
            }
        }
    }
    if scripts.is_empty() && !failed_scrapers.is_empty() {
        let summary = failed_scrapers
            .iter()
            .map(|(_, msg)| msg.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        return Err(AppError::Network(format!(
            "failed to fetch all plugin scraper script(s): {summary}"
        )));
    }
    Ok((manifest, scripts, failed_scrapers))
}

async fn fetch_text_ssrf_guarded(
    raw_url: &str,
    allow_private_network: bool,
    max_bytes: usize,
) -> Result<String, AppError> {
    let client = shared_ssrf_http_client(allow_private_network)?;
    let mut current_url = validate_url_for_ssrf(raw_url, allow_private_network)?;
    for _ in 0..=MAX_REDIRECTS {
        let resp = client
            .get(current_url.clone())
            .timeout(MANIFEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&format!("HTTP GET failed: {e}"))))?;
        let status = resp.status();
        if nuvio_core::is_followable_redirect(status) {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    AppError::Network("redirect response missing Location header".to_owned())
                })?;
            let next = current_url
                .join(loc)
                .map_err(|e| AppError::InvalidArgument(format!("invalid redirect URL: {e}")))?;
            current_url = validate_url_for_ssrf(next.as_str(), allow_private_network)?;
            continue;
        }
        if !status.is_success() {
            return Err(AppError::Http {
                status: status.as_u16(),
                message: format!("plugin fetch returned HTTP {}", status.as_u16()),
            });
        }
        return read_bounded_text(resp, max_bytes).await;
    }
    Err(AppError::Network(format!(
        "exceeded {MAX_REDIRECTS} redirects fetching plugin resource"
    )))
}

fn fallback_repo_name(manifest_url: &str) -> String {
    let no_query = manifest_url.split('?').next().unwrap_or(manifest_url);
    no_query
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("Plugin Repository")
        .to_owned()
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_with_ids(ids: &[&str]) -> String {
        let scrapers: Vec<Value> = ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": id,
                    "name": "Test Scraper",
                    "version": "1.0.0",
                    "filename": "s.js"
                })
            })
            .collect();
        serde_json::json!({
            "name": "Repo",
            "version": "1.0.0",
            "scrapers": scrapers
        })
        .to_string()
    }

    #[test]
    fn parse_manifest_rejects_invalid_and_duplicate_scraper_ids() {
        for bad_id in [
            "",
            " lead",
            "trail ",
            "a:b",
            "a/b",
            "a\\b",
            "a b",
            "a\tb",
            "a\nb",
            "a\0b",
            "a\x1fb",
        ] {
            let err = parse_manifest(&manifest_with_ids(&[bad_id]));
            assert!(
                matches!(err, Err(AppError::InvalidArgument(_))),
                "expected InvalidArgument for scraper id {bad_id:?}, got {err:?}"
            );
        }

        let dup = parse_manifest(&manifest_with_ids(&["alpha", "beta", "alpha"]));
        assert!(matches!(dup, Err(AppError::InvalidArgument(_))));

        assert!(parse_manifest(&manifest_with_ids(&["alpha-1", "beta_2.0"])).is_ok());
    }

    #[test]
    fn vault_keys_percent_encode_colons_and_percents_without_prefix_collision() {
        let id_a = "https://h.test/a:b";
        let id_b = "https://h.test/a:b:c";
        let prefix_a = scraper_secret_vault_prefix(1, id_a);
        let key_a = scraper_secret_vault_key(1, id_a, "token");
        let key_b = scraper_secret_vault_key(1, id_b, "token");

        assert_eq!(prefix_a, "p1:plugin:https%3A//h.test/a%3Ab:");
        assert_eq!(key_a, "p1:plugin:https%3A//h.test/a%3Ab:token");
        assert_eq!(key_b, "p1:plugin:https%3A//h.test/a%3Ab%3Ac:token");
        assert!(!key_b.starts_with(&prefix_a));
        assert!(key_a.starts_with(&prefix_a));

        // Encoding `%` prevents crafted `%3A` collisions with literal `:`.
        let id_pct = "https://h.test/a%3Ab";
        assert_ne!(
            scraper_secret_vault_key(1, id_a, "k"),
            scraper_secret_vault_key(1, id_pct, "k")
        );
    }
}
