//! Hardened QuickJS (`rquickjs`) plugin/scraper runtime, SSRF-guarded fetch, `DomBridge`,
//! `CryptoJS` / WebCrypto shims, and repository manager (`P0-04`, `P0-05`, `P0-06`, `P1-18`).

pub mod crypto_bridge;
pub mod dom_bridge;
pub mod fetch_bridge;
pub mod models;
pub mod polyfills;
pub mod repo;
pub mod runtime;

pub use dom_bridge::{MAX_CACHED_DOCUMENTS, max_cached_documents_for_tier};
pub use fetch_bridge::{MAX_FETCH_BODY_BYTES, resolve_and_validate_redirect};
pub use models::{
    PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS, PluginManifest, PluginManifestScraper,
    PluginRepositoryItem, PluginRuntimeResult, PluginScraper, PluginSettingsField,
    PluginSettingsFieldOption, PluginSettingsViewItem, PluginStreamBehaviorHints,
    PluginStreamItem, PluginStreamProxyHeaders, PluginSubtitleResult, current_platform_tags,
    is_plugin_repository_refresh_due, js_plugin_media_type, normalize_plugin_type,
    plugin_content_id, to_stream_clear_keys,
};
pub use polyfills::{CALL_JS, POLYFILL_JS, POLYFILL_VERSION, SETTINGS_CALL_JS};
pub use repo::{
    PluginRepository, compute_code_sha256, normalize_manifest_url, parse_manifest,
    resolve_scraper_url, scraper_secret_vault_key, scraper_secret_vault_prefix,
};
pub use runtime::{
    DEFAULT_GC_THRESHOLD_BYTES, DEFAULT_MAX_STACK_SIZE_BYTES, DEFAULT_MEMORY_LIMIT_BYTES,
    DEFAULT_PLUGIN_TIMEOUT, MAX_CONCURRENT_PLUGINS, PluginCallArgs, PluginExecutionOptions,
    PluginRuntime, max_concurrent_plugins_for_tier, memory_limit_for_tier, parse_stream_results,
};
