//! Server configuration, `/.well-known/nuvio` discovery, and fallback origin routing.

use std::sync::Arc;
use std::time::Duration;

use nuvio_core::{
    AppError, AppFeaturePolicy, AppStorage, RuntimeConfig, WELL_KNOWN_PATH, build_ssrf_http_client,
    is_blocked_ip, read_bounded_text, validate_url_for_ssrf,
};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

pub const SERVER_CONFIGURATION_KV_KEY: &str = "server_configuration";
pub const CANONICAL_OFFICIAL_BACKEND: &str = "https://api.nuvio.tv";
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
pub const DISCOVERY_MAX_BYTES: usize = 64 * 1024;

pub const ELIGIBLE_FALLBACK_STATUSES: &[u16] = &[
    502, 503, 504, 520, 521, 522, 523, 524, 525, 526,
];

pub const ORIGIN_FAILURE_MARKERS: &[&str] = &[
    "ssl",
    "tls",
    "certificate",
    "certpath",
    "handshake",
    "timeout",
    "timed out",
    "connection reset",
    "failed to connect",
    "unable to resolve host",
    "network is unreachable",
    "closed",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCapabilities {
    pub email_password_auth: bool,
    #[serde(default)]
    pub tv_login: bool,
    #[serde(default)]
    pub watch_party: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfiguration {
    pub backend_url: String,
    pub publishable_key: String,
    pub capabilities: ServerCapabilities,
    pub is_custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_backend_url: Option<String>,
}

impl ServerConfiguration {
    pub fn official(runtime: &RuntimeConfig) -> Self {
        let fallback = runtime.supabase_fallback_url.trim().trim_end_matches('/');
        Self {
            backend_url: runtime.supabase_url.trim().trim_end_matches('/').to_owned(),
            publishable_key: runtime.supabase_anon_key.trim().to_owned(),
            capabilities: ServerCapabilities {
                email_password_auth: true,
                tv_login: true,
                watch_party: true,
            },
            is_custom: false,
            discovery_url: None,
            fallback_backend_url: (!fallback.is_empty()).then(|| fallback.to_owned()),
        }
    }

    pub fn custom_for_test(backend_url: impl Into<String>, publishable_key: impl Into<String>) -> Self {
        Self {
            backend_url: normalize_base_url(&backend_url.into()),
            publishable_key: publishable_key.into().trim().to_owned(),
            capabilities: ServerCapabilities {
                email_password_auth: true,
                tv_login: true,
                watch_party: true,
            },
            is_custom: true,
            discovery_url: None,
            fallback_backend_url: None,
        }
    }

    pub fn is_secure(&self) -> bool {
        self.backend_url
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    }

    pub fn is_public_host(&self) -> bool {
        is_public_server_host(&self.backend_url)
    }

    pub fn endpoint_config(&self) -> SupabaseEndpointConfig {
        SupabaseEndpointConfig::new(
            self.backend_url.clone(),
            self.fallback_backend_url.clone(),
        )
    }

    pub fn device_link_redirect_url(&self) -> String {
        if self.is_custom {
            format!("{}/link", normalize_base_url(&self.backend_url))
        } else {
            "https://nuvio.tv/link".to_owned()
        }
    }
}

/// Persists custom vs official `ServerConfiguration` inside `kv_global["server_configuration"]`.
pub struct ServerConfigurationStore {
    storage: Arc<AppStorage>,
    official: ServerConfiguration,
}

impl ServerConfigurationStore {
    pub fn new(storage: Arc<AppStorage>, runtime: &RuntimeConfig) -> Self {
        Self {
            storage,
            official: ServerConfiguration::official(runtime),
        }
    }

    pub fn official(&self) -> &ServerConfiguration {
        &self.official
    }

    pub async fn load_active(&self) -> Result<ServerConfiguration, AppError> {
        if !AppFeaturePolicy::desktop().custom_server_connections_enabled {
            return Ok(self.official.clone());
        }
        let storage = self.storage.clone();
        let raw = tokio::task::spawn_blocking(move || storage.get_kv(SERVER_CONFIGURATION_KV_KEY))
            .await
            .map_err(|e| AppError::Platform(format!("server config load join error: {e}")))??;
        let Some(raw) = raw else {
            return Ok(self.official.clone());
        };
        let cfg = serde_json::from_str::<ServerConfiguration>(&raw).ok();
        match cfg {
            Some(c) if c.is_custom && !c.backend_url.trim().is_empty() && !c.publishable_key.trim().is_empty() => {
                Ok(c)
            }
            _ => Ok(self.official.clone()),
        }
    }

    pub async fn save_custom(&self, config: &ServerConfiguration) -> Result<(), AppError> {
        if !AppFeaturePolicy::desktop().custom_server_connections_enabled {
            return Err(AppError::InvalidArgument(
                "custom server connections are disabled by policy".to_owned(),
            ));
        }
        let mut custom = config.clone();
        custom.is_custom = true;
        custom.backend_url = normalize_base_url(&custom.backend_url);
        let serialized = serde_json::to_string(&custom)?;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.set_kv(SERVER_CONFIGURATION_KV_KEY, &serialized))
            .await
            .map_err(|e| AppError::Platform(format!("server config save join error: {e}")))??;
        Ok(())
    }

    pub async fn use_official(&self) -> Result<ServerConfiguration, AppError> {
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.delete_kv(SERVER_CONFIGURATION_KV_KEY))
            .await
            .map_err(|e| AppError::Platform(format!("server config clear join error: {e}")))??;
        Ok(self.official.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerDiscoveryFailure {
    InvalidUrl,
    OfficialServer,
    ConnectionFailed,
    HttpError,
    ResponseTooLarge,
    InvalidDocument,
    UnsupportedVersion,
    WrongService,
    NotSelfHosted,
    MissingConfiguration,
    UnsupportedAuthentication,
    InsecureBackendDowngrade,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerDiscoveryError {
    pub failure: ServerDiscoveryFailure,
    pub status_code: Option<u16>,
    pub message: String,
}

impl ServerDiscoveryError {
    fn new(failure: ServerDiscoveryFailure, message: impl Into<String>) -> Self {
        Self {
            failure,
            status_code: None,
            message: message.into(),
        }
    }

    fn http(status_code: u16) -> Self {
        Self {
            failure: ServerDiscoveryFailure::HttpError,
            status_code: Some(status_code),
            message: format!("discovery returned HTTP {status_code}"),
        }
    }
}

impl std::fmt::Display for ServerDiscoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.failure, self.message)
    }
}

impl std::error::Error for ServerDiscoveryError {}

#[derive(Debug, Deserialize)]
struct DiscoveryDocument {
    version: i64,
    service: String,
    self_hosted: bool,
    backend_url: String,
    publishable_key: String,
    capabilities: DiscoveryCapabilities,
}

#[derive(Debug, Deserialize)]
struct DiscoveryCapabilities {
    #[serde(default)]
    email_password_auth: bool,
    #[serde(default)]
    tv_login: bool,
    #[serde(default)]
    watch_party: bool,
}

/// Self-hosted `/.well-known/nuvio` discovery service with strict SSRF & host validation.
#[derive(Debug, Clone)]
pub struct ServerDiscoveryService {
    official_supabase_url: String,
    allow_private_network: bool,
}

impl ServerDiscoveryService {
    pub fn new(official_supabase_url: impl Into<String>) -> Self {
        Self {
            official_supabase_url: official_supabase_url.into(),
            allow_private_network: false,
        }
    }

    pub fn with_allow_private_network(mut self, allow: bool) -> Self {
        self.allow_private_network = allow;
        self
    }

    /// Discovers a custom backend at `input_url` (no redirects, 15s timeout, 64 KiB cap).
    pub async fn discover(&self, input_url: &str) -> Result<ServerConfiguration, ServerDiscoveryError> {
        let discovery_url = build_discovery_url(input_url)?;
        if is_official_url(&discovery_url, &self.official_supabase_url) {
            return Err(ServerDiscoveryError::new(
                ServerDiscoveryFailure::OfficialServer,
                "official Nuvio server cannot be added as a custom server",
            ));
        }
        validate_url_for_ssrf(&discovery_url, self.allow_private_network).map_err(|e| {
            ServerDiscoveryError::new(
                ServerDiscoveryFailure::InvalidUrl,
                format!("discovery URL blocked by SSRF policy: {e}"),
            )
        })?;

        let input_was_https = discovery_url
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"));

        // `manual_redirects = true` enforces `Policy::none()` to prevent redirect-based SSRF.
        let client = build_ssrf_http_client(self.allow_private_network, true, DISCOVERY_TIMEOUT)
            .map_err(|e| {
                ServerDiscoveryError::new(ServerDiscoveryFailure::ConnectionFailed, e.to_string())
            })?;

        let response = client
            .get(&discovery_url)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| {
                ServerDiscoveryError::new(
                    ServerDiscoveryFailure::ConnectionFailed,
                    format!("discovery request failed: {e}"),
                )
            })?;

        let status = response.status().as_u16();
        if !(200..=299).contains(&status) {
            return Err(ServerDiscoveryError::http(status));
        }

        let final_url = response.url().as_str();
        if input_was_https
            && !final_url
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        {
            return Err(ServerDiscoveryError::new(
                ServerDiscoveryFailure::ConnectionFailed,
                "https discovery unexpectedly resolved to non-https URL",
            ));
        }

        let body = read_bounded_text(response, DISCOVERY_MAX_BYTES)
            .await
            .map_err(|e| {
                let msg = e.to_string();
                if msg.contains("limit") {
                    ServerDiscoveryError::new(ServerDiscoveryFailure::ResponseTooLarge, msg)
                } else {
                    ServerDiscoveryError::new(ServerDiscoveryFailure::ConnectionFailed, msg)
                }
            })?;

        let cfg = self.parse_document(&discovery_url, input_was_https, &body)?;
        if !self.allow_private_network {
            let parsed = Url::parse(&cfg.backend_url).map_err(|e| {
                ServerDiscoveryError::new(
                    ServerDiscoveryFailure::InvalidUrl,
                    format!("invalid backend_url: {e}"),
                )
            })?;
            let host = normalized_host(&parsed).ok_or_else(|| {
                ServerDiscoveryError::new(
                    ServerDiscoveryFailure::InvalidUrl,
                    "backend_url host must not be empty",
                )
            })?;
            let port = parsed.port_or_known_default().ok_or_else(|| {
                ServerDiscoveryError::new(
                    ServerDiscoveryFailure::InvalidUrl,
                    "backend_url port is invalid",
                )
            })?;
            let resolved = tokio::time::timeout(
                DISCOVERY_TIMEOUT,
                tokio::net::lookup_host((host.as_str(), port)),
            )
            .await
            .map_err(|_| {
                ServerDiscoveryError::new(
                    ServerDiscoveryFailure::ConnectionFailed,
                    "backend_url DNS resolution timed out",
                )
            })?
            .map_err(|e| {
                ServerDiscoveryError::new(
                    ServerDiscoveryFailure::ConnectionFailed,
                    format!("backend_url DNS resolution failed: {e}"),
                )
            })?;
            let mut saw_any = false;
            for addr in resolved {
                saw_any = true;
                if is_blocked_ip(addr.ip()) {
                    return Err(ServerDiscoveryError::new(
                        ServerDiscoveryFailure::InvalidUrl,
                        "backend_url resolves to a blocked private or loopback IP",
                    ));
                }
            }
            if !saw_any {
                return Err(ServerDiscoveryError::new(
                    ServerDiscoveryFailure::InvalidUrl,
                    "backend_url DNS resolution returned no addresses",
                ));
            }
        }
        Ok(cfg)
    }

    pub fn parse_document(
        &self,
        discovery_url: &str,
        input_was_https: bool,
        document: &str,
    ) -> Result<ServerConfiguration, ServerDiscoveryError> {
        let payload: DiscoveryDocument = serde_json::from_str(document).map_err(|e| {
            ServerDiscoveryError::new(
                ServerDiscoveryFailure::InvalidDocument,
                format!("invalid discovery JSON: {e}"),
            )
        })?;

        if payload.version != 1 {
            return Err(ServerDiscoveryError::new(
                ServerDiscoveryFailure::UnsupportedVersion,
                format!("unsupported discovery version {}", payload.version),
            ));
        }
        if !payload.service.eq_ignore_ascii_case("nuvio") {
            return Err(ServerDiscoveryError::new(
                ServerDiscoveryFailure::WrongService,
                "discovery service must be 'nuvio'",
            ));
        }
        if !payload.self_hosted {
            return Err(ServerDiscoveryError::new(
                ServerDiscoveryFailure::NotSelfHosted,
                "server is not marked self_hosted",
            ));
        }

        let backend_url =
            validate_clean_http_url(&payload.backend_url, ServerDiscoveryFailure::MissingConfiguration)?;

        if !self.allow_private_network {
            validate_url_for_ssrf(&backend_url, false).map_err(|e| {
                ServerDiscoveryError::new(
                    ServerDiscoveryFailure::InvalidUrl,
                    format!("discovery backend_url blocked by SSRF policy: {e}"),
                )
            })?;
        }

        if is_official_url(&backend_url, &self.official_supabase_url) {
            return Err(ServerDiscoveryError::new(
                ServerDiscoveryFailure::OfficialServer,
                "discovery backend_url points to official Nuvio server",
            ));
        }
        if input_was_https
            && !backend_url
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        {
            return Err(ServerDiscoveryError::new(
                ServerDiscoveryFailure::InsecureBackendDowngrade,
                "https discovery requires https backend_url",
            ));
        }

        let key = payload.publishable_key.trim();
        if key.is_empty() {
            return Err(ServerDiscoveryError::new(
                ServerDiscoveryFailure::MissingConfiguration,
                "publishable_key must not be blank",
            ));
        }
        if !payload.capabilities.email_password_auth {
            return Err(ServerDiscoveryError::new(
                ServerDiscoveryFailure::UnsupportedAuthentication,
                "capabilities.email_password_auth must be true",
            ));
        }

        Ok(ServerConfiguration {
            backend_url,
            publishable_key: key.to_owned(),
            capabilities: ServerCapabilities {
                email_password_auth: payload.capabilities.email_password_auth,
                tv_login: payload.capabilities.tv_login,
                watch_party: payload.capabilities.watch_party,
            },
            is_custom: true,
            discovery_url: Some(discovery_url.to_owned()),
            fallback_backend_url: None,
        })
    }
}

pub fn build_discovery_url(input: &str) -> Result<String, ServerDiscoveryError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ServerDiscoveryError::new(
            ServerDiscoveryFailure::InvalidUrl,
            "server URL must not be empty",
        ));
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let clean = validate_clean_http_url(&with_scheme, ServerDiscoveryFailure::InvalidUrl)?;
    let parsed = Url::parse(&clean)
        .map_err(|e| ServerDiscoveryError::new(ServerDiscoveryFailure::InvalidUrl, e.to_string()))?;
    let base_path = parsed
        .path()
        .strip_suffix(WELL_KNOWN_PATH)
        .unwrap_or(parsed.path())
        .trim_end_matches('/');
    let resolved_path = if base_path.is_empty() {
        WELL_KNOWN_PATH.to_owned()
    } else {
        format!("{base_path}{WELL_KNOWN_PATH}")
    };
    Ok(format!("{}{}", origin_of(&parsed), resolved_path))
}

fn validate_clean_http_url(
    raw: &str,
    failure: ServerDiscoveryFailure,
) -> Result<String, ServerDiscoveryError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ServerDiscoveryError::new(failure, "URL must not be empty"));
    }
    // Reject literal `?` or `#` even when empty (Url::query()/fragment() returns Some("") or None depending on input).
    if trimmed.contains('?') || trimmed.contains('#') {
        return Err(ServerDiscoveryError::new(
            failure,
            "URL must not contain query or fragment",
        ));
    }
    let authority = trimmed
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
        .unwrap_or("");
    if authority.contains('@') {
        return Err(ServerDiscoveryError::new(
            failure,
            "URL must not contain userinfo",
        ));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|e| ServerDiscoveryError::new(failure, format!("invalid URL: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ServerDiscoveryError::new(
            failure,
            "URL scheme must be http or https",
        ));
    }
    if parsed.host_str().is_none_or(|h| h.trim().is_empty()) {
        return Err(ServerDiscoveryError::new(failure, "URL host must not be empty"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ServerDiscoveryError::new(
            failure,
            "URL must not contain userinfo",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ServerDiscoveryError::new(
            failure,
            "URL must not contain query or fragment",
        ));
    }
    Ok(format!("{}{}", origin_of(&parsed), parsed.path())
        .trim_end_matches('/')
        .to_owned())
}

fn origin_of(url: &Url) -> String {
    let scheme = url.scheme();
    let host = match url.host() {
        Some(Host::Ipv6(v6)) => format!("[{v6}]"),
        Some(Host::Ipv4(v4)) => v4.to_string(),
        Some(Host::Domain(d)) => d.to_owned(),
        None => String::new(),
    };
    let default_port = if scheme == "https" { 443 } else { 80 };
    match url.port() {
        Some(p) if p != default_port => format!("{scheme}://{host}:{p}"),
        _ => format!("{scheme}://{host}"),
    }
}

pub fn is_official_url(candidate_url: &str, official_supabase_url: &str) -> bool {
    matches_normalized_backend(candidate_url, CANONICAL_OFFICIAL_BACKEND)
        || (!official_supabase_url.trim().is_empty()
            && matches_normalized_backend(candidate_url, official_supabase_url))
}

fn matches_normalized_backend(candidate_url: &str, official_url: &str) -> bool {
    let (Ok(cand), Ok(off)) = (Url::parse(candidate_url.trim()), Url::parse(official_url.trim())) else {
        return false;
    };
    let Some(cand_host) = normalized_host(&cand) else {
        return false;
    };
    let Some(off_host) = normalized_host(&off) else {
        return false;
    };
    if cand_host != off_host {
        return false;
    }
    let cand_port = cand.port_or_known_default();
    let off_port = off.port_or_known_default();
    // Treat standard 80/443 aliases on the official hostname as official too (blocks scheme downgrade).
    cand_port == off_port || matches!(cand_port, Some(80) | Some(443))
}

fn normalized_host(url: &Url) -> Option<String> {
    let raw = url.host_str()?;
    let stripped = raw
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    (!stripped.is_empty()).then_some(stripped)
}

pub fn is_public_server_host(url: &str) -> bool {
    validate_url_for_ssrf(url, false).is_ok()
}

pub fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_owned()
}

/// Primary + optional fallback origin rewriting matching `SupabaseEndpointConfig.kt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupabaseEndpointConfig {
    primary_base_url: String,
    fallback_base_url: Option<String>,
}

impl SupabaseEndpointConfig {
    pub fn new(primary_base_url: impl Into<String>, fallback_base_url: Option<String>) -> Self {
        let primary = normalize_base_url(&primary_base_url.into());
        let fallback = fallback_base_url
            .map(|s| normalize_base_url(&s))
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(&primary));
        Self {
            primary_base_url: primary,
            fallback_base_url: fallback,
        }
    }

    pub fn primary_base_url(&self) -> &str {
        &self.primary_base_url
    }

    pub fn fallback_base_url(&self) -> Option<&str> {
        self.fallback_base_url.as_deref()
    }

    pub fn has_fallback(&self) -> bool {
        self.fallback_base_url.is_some()
    }

    pub fn rest_endpoint_urls(&self) -> Vec<String> {
        let mut urls = Vec::with_capacity(2);
        if !self.primary_base_url.is_empty() {
            urls.push(format!("{}/rest/v1/", self.primary_base_url));
        }
        if let Some(fb) = &self.fallback_base_url {
            urls.push(format!("{fb}/rest/v1/"));
        }
        urls
    }

    /// Prefix-replaces primary origin with fallback origin preserving path and query.
    pub fn fallback_url_for(&self, request_url: &str) -> Option<String> {
        let fallback = self.fallback_base_url.as_deref()?;
        if self.primary_base_url.is_empty() {
            return None;
        }
        let trimmed = request_url.trim();
        let primary_len = self.primary_base_url.len();
        let prefix = trimmed.get(..primary_len)?;
        if !prefix.eq_ignore_ascii_case(&self.primary_base_url) {
            return None;
        }
        // Guard against matching `https://api.example.com.evil.com/...` as prefix of `https://api.example.com`.
        let remainder = &trimmed[primary_len..];
        if !remainder.is_empty()
            && !matches!(remainder.as_bytes()[0], b'/' | b'?' | b'#')
        {
            return None;
        }
        Some(format!("{fallback}{remainder}"))
    }

    pub fn should_retry_with_fallback_status(&self, request_url: &str, status_code: u16) -> bool {
        self.fallback_url_for(request_url).is_some() && is_origin_failure_status(status_code)
    }

    pub fn should_retry_with_fallback_error(&self, request_url: &str, error_text: &str) -> bool {
        self.fallback_url_for(request_url).is_some() && is_origin_failure_message(error_text)
    }
}

pub fn is_origin_failure_status(status_code: u16) -> bool {
    ELIGIBLE_FALLBACK_STATUSES.contains(&status_code)
}

pub fn is_origin_failure_message(error_text: &str) -> bool {
    let lower = error_text.to_ascii_lowercase();
    ORIGIN_FAILURE_MARKERS.iter().any(|m| lower.contains(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_url_rewrites_origin_preserving_path_and_query() {
        let cfg = SupabaseEndpointConfig::new(
            "https://primary.example.com/",
            Some("https://fallback.example.com/".to_owned()),
        );
        assert!(cfg.has_fallback());
        assert_eq!(
            cfg.fallback_url_for("https://primary.example.com/rest/v1/rpc/sync_pull_profiles?select=*"),
            Some("https://fallback.example.com/rest/v1/rpc/sync_pull_profiles?select=*".to_owned())
        );
        assert_eq!(
            cfg.fallback_url_for("https://primary.example.com.evil.com/rest/v1/"),
            None
        );
        let same = SupabaseEndpointConfig::new(
            "https://primary.example.com",
            Some("https://PRIMARY.EXAMPLE.COM/".to_owned()),
        );
        assert!(!same.has_fallback());
    }

    #[test]
    fn discovery_rejects_official_hosts_and_bad_urls() {
        let svc = ServerDiscoveryService::new("https://custom-official.supabase.co");
        assert!(is_official_url("https://api.nuvio.tv", "https://custom-official.supabase.co"));
        assert!(is_official_url("https://api.nuvio.tv.:443/", "https://custom-official.supabase.co"));
        assert!(is_official_url("https://API.NUVIO.TV./.well-known/nuvio", "https://custom-official.supabase.co"));
        assert!(is_official_url("http://api.nuvio.tv:80/", "https://custom-official.supabase.co"));
        assert!(is_official_url("https://custom-official.supabase.co:443", "https://custom-official.supabase.co"));
        assert!(build_discovery_url("https://user:pass@self.example.com").is_err());
        assert!(build_discovery_url("https://self.example.com?foo=bar").is_err());
        assert!(build_discovery_url("https://self.example.com#frag").is_err());
        assert!(svc.parse_document(
            "https://self.example.com/.well-known/nuvio",
            true,
            r#"{"version":1,"service":"nuvio","self_hosted":true,"backend_url":"http://self.example.com","publishable_key":"k","capabilities":{"email_password_auth":true}}"#,
        ).is_err());
    }
}
