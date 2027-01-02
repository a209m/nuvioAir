pub mod cache_dir;
pub mod config;
pub mod db;
pub mod deeplink;
pub mod error;
pub mod http;
pub mod i18n;
pub mod lazy_binary;
pub mod legacy_import;
pub mod paths;
pub mod policy;
pub mod ram;
pub mod redact;
pub mod ssrf;
pub mod vault;
pub mod wire_compat;

pub use cache_dir::{
    compute_version_tag, stage_versioned_dir, sweep_trash_dirs, trash_and_recreate_dir,
    validate_namespace, validate_version_tag,
};
pub use config::RuntimeConfig;
pub use db::{
    AppStorage, DEFAULT_PROFILE_COLOR_HEX, DEFAULT_PROFILE_ID, DEFAULT_PROFILE_INDEX,
    DEFAULT_PROFILE_NAME, SCHEMA_VERSION,
};
pub use deeplink::{AppDeepLink, is_desktop_app_url, parse_app_deep_link};
pub use error::AppError;
pub use http::{
    API_RESPONSE_MAX_BYTES, DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT,
    DEFAULT_REQUEST_TIMEOUT, Ipv4FirstDnsResolver, POOL_IDLE_TIMEOUT, POOL_MAX_IDLE_PER_HOST,
    build_http_client, constant_time_eq, ensure_rustls_ring_provider, parse_retry_after_ms,
    read_bounded_bytes, read_bounded_text, sort_ipv4_first,
};
pub use i18n::{
    DEVICE_LANGUAGE_TAG, I18nCatalog, cldr_plural_category, is_rtl, normalize_locale_tag,
    resolve_language,
};
pub use lazy_binary::{
    InstalledPack, LazyBinaryManager, MAX_PACK_DOWNLOAD_BYTES, PACK_PROGRESS_THROTTLE,
    PackArchiveFormat, PackArchiveSpec, PackDownloadSpec, PackProgress, sha256_file,
    verify_ed25519_bytes,
};
pub use legacy_import::{
    LEGACY_IMPORT_MARKER_KEY, LegacyImportReport, MAX_PROPERTIES_BYTES, decode_java_prefs_name,
    import_legacy_from_dir, import_legacy_if_needed, parse_java_properties, parse_linux_prefs_xml,
    parse_macos_plist_xml,
};
pub use paths::AppPaths;
pub use policy::{AppFeaturePolicy, AppVersionPolicy, TrailerPlaybackMode};
pub use ram::{DemuxerBudget, NetworkBufferMode, RamTier, detect_total_ram_bytes};
pub use redact::{is_loopback_host, is_loopback_url, redact_sensitive};
pub use ssrf::{
    SafeDnsResolver, build_ssrf_http_client, is_blocked_ip, is_blocked_ipv4, is_blocked_ipv6,
    is_followable_redirect, is_sensitive_redirect_header, shared_ssrf_http_client,
    validate_url_for_ssrf,
};
pub use vault::{KEYRING_SERVICE, MASTER_KEY_USER, MasterKeyProvider, OsKeyringProvider, SecretVault};
pub use wire_compat::*;
