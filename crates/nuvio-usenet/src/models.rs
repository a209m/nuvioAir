//! Shared Usenet data models, validation, vault key helpers, failure codes, and URL utilities.

use std::fmt;
use std::net::IpAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use nuvio_core::{AppError, AppVersionPolicy, SecretVault};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use url::Url;

pub const DEFAULT_API_PATH: &str = "/api";
pub const MIN_PRIORITY: u8 = 1;
pub const MAX_PRIORITY: u8 = 5;
pub const MAX_PROVIDERS: usize = 64;
pub const MAX_INDEXERS: usize = 20;
pub const MAX_TOTAL_CONNECTIONS: u32 = 4096;
pub const MAX_USER_AGENT_LEN: usize = 256;
pub const MAX_ADDONS_ABOVE: usize = 500;
pub const MAX_LISTED_RESULTS: usize = 500;
pub const DEFAULT_INDEXER_RESULTS: usize = 200;
pub const MAX_INDEXER_RESULTS: usize = 1000;
pub const MAX_ENGINE_PORTS: usize = 8;
pub const KEY_REFERENCE_PREFIX: &str = "{indexer-key:";
const MIN_REFERENCED_KEY_LEN: usize = 8;

/// Unreserved RFC 3986 path segment characters (matching `UsenetEngineUrls.kt`).
const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

/// Userinfo component encoding (alphanumeric + `.-*_`, `%20` for space).
const USERINFO_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'!')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}')
    .add(b'~');

static URL_REDACT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(https?|nntps?)://(?:[^@\s/"]*@)?([^/\s"?]+)[^\s"]*"#)
        .expect("valid url redaction regex")
});

static KEY_REF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{indexer-key:([^}]+)\}").expect("valid key ref regex"));

static QUERY_API_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)([?&](?:apikey|api_key)=)([^&#]*)").expect("valid query apikey regex")
});

static SESSION_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^http://127\.0\.0\.1:(\d{1,5})/stream/[0-9a-f]{48}/")
        .expect("valid session url regex")
});

static SUBTITLE_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^http://127\.0\.0\.1:(\d{1,5})/subtitle/[0-9a-f]{48}/")
        .expect("valid subtitle url regex")
});

static SESSION_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{48}$").expect("valid session id regex"));

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

pub fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

pub fn is_valid_user_agent(value: &str) -> bool {
    value.len() <= MAX_USER_AGENT_LEN && value.bytes().all(|b| (0x20..=0x7E).contains(&b))
}

pub fn is_valid_session_id(id: &str) -> bool {
    SESSION_ID_RE.is_match(id)
}

pub fn encode_url_component(value: &str) -> String {
    utf8_percent_encode(value, USERINFO_ENCODE_SET).to_string()
}

pub fn encode_path_segment(segment: &str) -> String {
    utf8_percent_encode(segment, PATH_SEGMENT_ENCODE_SET).to_string()
}

/// Truncates URLs to `scheme://host/…` so paths, queries, API keys, and logins never reach logs.
pub fn redact_urls(message: &str) -> String {
    let scrubbed = URL_REDACT_RE.replace_all(message, "$1://$2/…");
    let redacted = nuvio_core::redact_sensitive(&scrubbed);
    truncate_chars(&redacted, 240)
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => s[..idx].to_owned(),
        None => s.to_owned(),
    }
}

pub fn is_valid_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner.parse::<std::net::Ipv6Addr>().is_ok();
    }
    if trimmed.parse::<IpAddr>().is_ok() {
        return true;
    }
    if trimmed.len() > 253
        || trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.contains(':')
    {
        return false;
    }
    trimmed.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

pub fn parse_http_url(raw: &str) -> Option<Url> {
    let parsed = Url::parse(raw.trim()).ok()?;
    matches!(parsed.scheme(), "http" | "https").then_some(parsed)
}

/// Extracts `scheme://host:port` (or `scheme://host:-1` when port omitted), stripping credentials/path/query.
pub fn server_address(server: &str) -> String {
    let Some((scheme, rest)) = server.split_once("://") else {
        return String::new();
    };
    if scheme.is_empty() || !scheme.as_bytes()[0].is_ascii_alphabetic() {
        return String::new();
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_and_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    let (host, port_str) = if let Some(after_open) = host_and_port.strip_prefix('[') {
        let Some((inner, after_close)) = after_open.split_once(']') else {
            return String::new();
        };
        let port = after_close.strip_prefix(':').unwrap_or("");
        if !after_close.is_empty() && !after_close.starts_with(':') {
            return String::new();
        }
        (format!("[{inner}]"), port)
    } else {
        match host_and_port.split_once(':') {
            Some((h, p)) => (h.to_owned(), p),
            None => (host_and_port.to_owned(), ""),
        }
    };
    if !is_valid_host(&host) {
        return String::new();
    }
    let port_num = if port_str.is_empty() {
        -1
    } else {
        match port_str.parse::<i32>() {
            Ok(p) if (1..=65535).contains(&p) => p,
            _ => return String::new(),
        }
    };
    format!("{scheme}://{host}:{port_num}")
}

/// Exact 8 `X-Usenet-Failure` header values returned by the Go `nuvio-usenet` sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UsenetFailureCode {
    #[serde(rename = "configuration")]
    Configuration,
    #[serde(rename = "provider")]
    Provider,
    #[serde(rename = "missing-article")]
    MissingArticle,
    #[serde(rename = "hole-limit")]
    HoleLimit,
    #[serde(rename = "invalid-article")]
    InvalidArticle,
    #[serde(rename = "provider-authentication")]
    ProviderAuthentication,
    #[serde(rename = "provider-quota")]
    ProviderQuota,
    #[serde(rename = "blank-content")]
    BlankContent,
}

impl UsenetFailureCode {
    pub const ALL: [Self; 8] = [
        Self::Configuration,
        Self::Provider,
        Self::MissingArticle,
        Self::HoleLimit,
        Self::InvalidArticle,
        Self::ProviderAuthentication,
        Self::ProviderQuota,
        Self::BlankContent,
    ];

    pub fn from_header(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "configuration" => Some(Self::Configuration),
            "provider" => Some(Self::Provider),
            "missing-article" => Some(Self::MissingArticle),
            "hole-limit" => Some(Self::HoleLimit),
            "invalid-article" => Some(Self::InvalidArticle),
            "provider-authentication" => Some(Self::ProviderAuthentication),
            "provider-quota" => Some(Self::ProviderQuota),
            "blank-content" => Some(Self::BlankContent),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Configuration => "configuration",
            Self::Provider => "provider",
            Self::MissingArticle => "missing-article",
            Self::HoleLimit => "hole-limit",
            Self::InvalidArticle => "invalid-article",
            Self::ProviderAuthentication => "provider-authentication",
            Self::ProviderQuota => "provider-quota",
            Self::BlankContent => "blank-content",
        }
    }

    pub const fn scope(self) -> UsenetFailureScope {
        match self {
            Self::Configuration => UsenetFailureScope::Engine,
            Self::Provider => UsenetFailureScope::Provider,
            Self::MissingArticle
            | Self::HoleLimit
            | Self::InvalidArticle
            | Self::ProviderAuthentication
            | Self::ProviderQuota
            | Self::BlankContent => UsenetFailureScope::Source,
        }
    }

    pub const fn is_unplayable_kind(self) -> bool {
        matches!(
            self,
            Self::MissingArticle | Self::HoleLimit | Self::InvalidArticle | Self::BlankContent
        )
    }

    pub const fn reason_message(self) -> &'static str {
        match self {
            Self::Configuration => "Usenet engine configuration error",
            Self::Provider => "Provider unavailable",
            Self::MissingArticle => "Articles missing on your providers",
            Self::HoleLimit => "Too many missing articles",
            Self::InvalidArticle => "Damaged articles",
            Self::ProviderAuthentication => "Provider login failed",
            Self::ProviderQuota => "Provider quota reached",
            Self::BlankContent => "Empty release",
        }
    }
}

impl fmt::Display for UsenetFailureCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum UsenetFailureScope {
    Source,
    Provider,
    Engine,
}

#[derive(Debug, Clone)]
pub struct UsenetPreparationError {
    pub message: String,
    pub scope: UsenetFailureScope,
    pub failure: Option<UsenetFailureCode>,
    pub providers_report: Option<String>,
}

impl UsenetPreparationError {
    pub fn new(
        message: impl Into<String>,
        scope: UsenetFailureScope,
        failure: Option<UsenetFailureCode>,
        providers_report: Option<String>,
    ) -> Self {
        Self {
            message: redact_urls(&message.into()),
            scope,
            failure,
            providers_report,
        }
    }

    pub fn engine(message: impl Into<String>) -> Self {
        Self::new(message, UsenetFailureScope::Engine, None, None)
    }

    pub fn from_response(
        status: u16,
        body: &str,
        failure_header: Option<&str>,
        providers_header: Option<&str>,
    ) -> Self {
        let code = failure_header.and_then(UsenetFailureCode::from_header);
        let scope = code
            .map(UsenetFailureCode::scope)
            .unwrap_or(UsenetFailureScope::Source);
        let trimmed = body.trim();
        let message = if trimmed.is_empty() {
            format!("The Usenet engine answered HTTP {status}.")
        } else {
            truncate_chars(trimmed, 240)
        };
        Self::new(
            message,
            scope,
            code,
            providers_header.map(|s| s.to_owned()),
        )
    }
}

impl fmt::Display for UsenetPreparationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UsenetPreparationError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsenetMemoryProfile {
    #[serde(rename = "low-memory")]
    LowMemory,
    #[serde(rename = "balanced")]
    Balanced,
    #[serde(rename = "throughput")]
    Throughput,
}

impl Default for UsenetMemoryProfile {
    fn default() -> Self {
        Self::default_for_ram_tier(nuvio_core::RamTier::from_total_bytes(
            nuvio_core::detect_total_ram_bytes(),
        ))
    }
}

impl UsenetMemoryProfile {
    pub fn default_for_ram_tier(tier: nuvio_core::RamTier) -> Self {
        match tier {
            nuvio_core::RamTier::Low => Self::LowMemory,
            nuvio_core::RamTier::Standard | nuvio_core::RamTier::High => Self::Balanced,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LowMemory => "low-memory",
            Self::Balanced => "balanced",
            Self::Throughput => "throughput",
        }
    }

    pub const fn memory_mib(self) -> u32 {
        match self {
            Self::LowMemory => 96,
            Self::Balanced => 144,
            Self::Throughput => 224,
        }
    }

    pub fn from_name(raw: &str) -> Self {
        match raw.trim() {
            "low-memory" => Self::LowMemory,
            "throughput" => Self::Throughput,
            _ => Self::Balanced,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UsenetProvider {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: String,
    pub password: String,
    pub connections: u32,
    pub enabled: bool,
    pub priority: u8,
}

impl Default for UsenetProvider {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            host: String::new(),
            port: 563,
            tls: true,
            username: String::new(),
            password: String::new(),
            connections: 20,
            enabled: true,
            priority: 1,
        }
    }
}

impl fmt::Debug for UsenetProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsenetProvider")
            .field("id", &self.id)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls)
            .field("connections", &self.connections)
            .field("enabled", &self.enabled)
            .field("priority", &self.priority)
            .field("credentials", &"[REDACTED]")
            .finish()
    }
}

impl UsenetProvider {
    pub fn server_url(&self) -> String {
        let host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let credentials = if !self.username.is_empty() || !self.password.is_empty() {
            format!(
                "{}:{}@",
                encode_url_component(&self.username),
                encode_url_component(&self.password)
            )
        } else {
            String::new()
        };
        let scheme = if self.tls { "nntps" } else { "nntp" };
        format!(
            "{scheme}://{credentials}{host}:{}/{}?priority={}",
            self.port, self.connections, self.priority
        )
    }

    pub fn validate(&self) -> Result<(), AppError> {
        if self.name.trim().is_empty() || self.host.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "Name and server host are required".to_owned(),
            ));
        }
        if self.port == 0 || !(1..=MAX_TOTAL_CONNECTIONS).contains(&self.connections) {
            return Err(AppError::InvalidArgument(
                "Invalid port or connection limit".to_owned(),
            ));
        }
        if !(MIN_PRIORITY..=MAX_PRIORITY).contains(&self.priority) {
            return Err(AppError::InvalidArgument("Invalid priority".to_owned()));
        }
        if self
            .host
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '@' | '?' | '#'))
        {
            return Err(AppError::InvalidArgument(
                "Enter a server host without a URL or port".to_owned(),
            ));
        }
        if self.username.contains(':')
            || self
                .username
                .bytes()
                .chain(self.password.bytes())
                .any(|b| matches!(b, b'\r' | b'\n' | 0))
        {
            return Err(AppError::InvalidArgument(
                "Invalid provider credentials".to_owned(),
            ));
        }
        if !is_valid_host(&self.host) {
            return Err(AppError::InvalidArgument(
                "Enter a valid server host".to_owned(),
            ));
        }
        Ok(())
    }

    /// Strips credentials before persisting non-secret metadata outside `SecretVault`.
    pub fn without_secrets(&self) -> Self {
        let mut copy = self.clone();
        copy.username.clear();
        copy.password.clear();
        copy
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UsenetIndexer {
    pub id: String,
    pub name: String,
    pub api_url: String,
    pub api_key: String,
    pub enabled: bool,
    pub priority: u8,
    pub api_path: String,
    pub fetch_results_limit: Option<usize>,
}

impl Default for UsenetIndexer {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            api_url: String::new(),
            api_key: String::new(),
            enabled: true,
            priority: 1,
            api_path: String::new(),
            fetch_results_limit: None,
        }
    }
}

impl fmt::Debug for UsenetIndexer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsenetIndexer")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("priority", &self.priority)
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

impl UsenetIndexer {
    pub fn endpoint_url(&self) -> Option<Url> {
        let mut url = parse_http_url(&self.api_url)?;
        let path = self.api_path.trim().trim_matches('/');
        if path.is_empty() {
            return Some(url);
        }
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let existing: Vec<&str> = url
            .path_segments()
            .map(|iter| iter.filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        if existing.len() >= segments.len()
            && existing[existing.len() - segments.len()..] == segments[..]
        {
            return Some(url);
        }
        {
            let mut segs = url.path_segments_mut().ok()?;
            segs.pop_if_empty();
            for seg in segments {
                segs.push(seg);
            }
        }
        Some(url)
    }

    pub fn endpoint(&self) -> String {
        if self.api_path.trim().is_empty() {
            self.api_url.clone()
        } else {
            self.endpoint_url()
                .map(|u| u.to_string())
                .unwrap_or_else(|| self.api_url.clone())
        }
    }

    pub fn state_key(&self) -> String {
        sha256_hex(&format!("{}\n{}", self.endpoint(), self.api_key))
    }

    pub fn validate(&self) -> Result<(), AppError> {
        let url = self.endpoint_url().ok_or_else(|| {
            AppError::InvalidArgument("A name and valid HTTP(S) API URL are required".to_owned())
        })?;
        if self.name.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "A name and valid HTTP(S) API URL are required".to_owned(),
            ));
        }
        if !(MIN_PRIORITY..=MAX_PRIORITY).contains(&self.priority) {
            return Err(AppError::InvalidArgument("Invalid priority".to_owned()));
        }
        if let Some(limit) = self.fetch_results_limit
            && limit > MAX_INDEXER_RESULTS
        {
            return Err(AppError::InvalidArgument("Invalid fetch limit".to_owned()));
        }
        if self
            .api_path
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '?' | '#' | '\\'))
            || self.api_path.split('/').any(|seg| seg == "." || seg == "..")
        {
            return Err(AppError::InvalidArgument(
                "Enter an API path such as /api".to_owned(),
            ));
        }
        if !url.username().is_empty() || url.password().is_some() || self.api_url.contains('#') {
            return Err(AppError::InvalidArgument(
                "Use an API URL without user credentials or a fragment".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn redacted_key_token(&self) -> String {
        format!("{KEY_REFERENCE_PREFIX}{}}}", self.id)
    }

    /// Replaces any occurrence of this indexer's secret API key with `{indexer-key:<id>}`.
    pub fn scrub_api_key(&self, text: &str) -> String {
        if self.api_key.is_empty() {
            return text.to_owned();
        }
        replace_api_key_variants(text, &self.api_key, &self.redacted_key_token())
    }

    pub fn without_secret(&self) -> Self {
        let mut copy = self.clone();
        copy.api_key.clear();
        copy
    }
}

pub fn indexer_api_key_vault_key(profile_index: i64, indexer_id: &str) -> String {
    format!("p{profile_index}:usenet:indexer:{indexer_id}:api_key")
}

pub fn provider_username_vault_key(profile_index: i64, provider_id: &str) -> String {
    format!("p{profile_index}:usenet:provider:{provider_id}:username")
}

pub fn provider_password_vault_key(profile_index: i64, provider_id: &str) -> String {
    format!("p{profile_index}:usenet:provider:{provider_id}:password")
}

pub fn store_indexer_api_key(
    vault: &SecretVault,
    profile_index: i64,
    indexer: &UsenetIndexer,
) -> Result<(), AppError> {
    let key = indexer_api_key_vault_key(profile_index, &indexer.id);
    if indexer.api_key.is_empty() {
        vault.delete_secret(&key)
    } else {
        vault.set_secret(&key, &indexer.api_key)
    }
}

pub fn hydrate_indexer_api_key(
    vault: &SecretVault,
    profile_index: i64,
    indexer: &mut UsenetIndexer,
) -> Result<(), AppError> {
    let key = indexer_api_key_vault_key(profile_index, &indexer.id);
    if let Some(secret) = vault.get_secret(&key)? {
        indexer.api_key = secret;
    }
    Ok(())
}

pub fn store_provider_credentials(
    vault: &SecretVault,
    profile_index: i64,
    provider: &UsenetProvider,
) -> Result<(), AppError> {
    let user_key = provider_username_vault_key(profile_index, &provider.id);
    let pass_key = provider_password_vault_key(profile_index, &provider.id);
    if provider.username.is_empty() {
        vault.delete_secret(&user_key)?;
    } else {
        vault.set_secret(&user_key, &provider.username)?;
    }
    if provider.password.is_empty() {
        vault.delete_secret(&pass_key)?;
    } else {
        vault.set_secret(&pass_key, &provider.password)?;
    }
    Ok(())
}

pub fn hydrate_provider_credentials(
    vault: &SecretVault,
    profile_index: i64,
    provider: &mut UsenetProvider,
) -> Result<(), AppError> {
    if let Some(u) = vault.get_secret(&provider_username_vault_key(profile_index, &provider.id))? {
        provider.username = u;
    }
    if let Some(p) = vault.get_secret(&provider_password_vault_key(profile_index, &provider.id))? {
        provider.password = p;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UsenetSort {
    #[default]
    Quality,
    Largest,
    Smallest,
    Newest,
    Indexer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UsenetConfiguration {
    pub profile: UsenetMemoryProfile,
    pub read_ahead: u32,
    pub max_connections: u32,
    pub prewarm_on_launch: bool,
    pub fast_mkv_startup: bool,
    pub fast_nzb_fetch: bool,
    pub prefetch_results: bool,
    pub cache_nzb: bool,
    pub allow_private_network: bool,
    pub hole_filling: bool,
    pub max_missing_articles: u32,
    pub max_consecutive_missing: u32,
    pub search_user_agent: String,
    pub download_user_agent: String,
    pub fallback_enabled: bool,
    pub fallback_max_attempts: usize,
}

impl Default for UsenetConfiguration {
    fn default() -> Self {
        Self {
            profile: UsenetMemoryProfile::default(),
            read_ahead: 0,
            max_connections: 0,
            prewarm_on_launch: false,
            fast_mkv_startup: true,
            fast_nzb_fetch: true,
            prefetch_results: false,
            cache_nzb: true,
            allow_private_network: false,
            hole_filling: false,
            max_missing_articles: 5,
            max_consecutive_missing: 2,
            search_user_agent: String::new(),
            download_user_agent: String::new(),
            fallback_enabled: false,
            fallback_max_attempts: 5,
        }
    }
}

impl UsenetConfiguration {
    pub fn search_agent(&self) -> String {
        let trimmed = self.search_user_agent.trim();
        if trimmed.is_empty() {
            AppVersionPolicy::user_agent().to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    pub fn download_agent(&self) -> String {
        let trimmed = self.download_user_agent.trim();
        if trimmed.is_empty() {
            AppVersionPolicy::user_agent().to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    pub fn sanitized(&self) -> Self {
        let default_ua = AppVersionPolicy::user_agent();
        let custom_agent = |raw: &str| {
            let trimmed = raw.trim();
            if trimmed == default_ua || !is_valid_user_agent(trimmed) {
                String::new()
            } else {
                trimmed.to_owned()
            }
        };
        let missing = self.max_missing_articles.clamp(1, 50);
        Self {
            profile: self.profile,
            read_ahead: self.read_ahead.clamp(0, 512),
            max_connections: self.max_connections.clamp(0, MAX_TOTAL_CONNECTIONS),
            prewarm_on_launch: self.prewarm_on_launch,
            fast_mkv_startup: self.fast_mkv_startup,
            fast_nzb_fetch: self.fast_nzb_fetch,
            prefetch_results: self.prefetch_results,
            cache_nzb: self.cache_nzb,
            allow_private_network: self.allow_private_network,
            hole_filling: self.hole_filling,
            max_missing_articles: missing,
            max_consecutive_missing: self.max_consecutive_missing.clamp(1, missing.min(10)),
            search_user_agent: custom_agent(&self.search_user_agent),
            download_user_agent: custom_agent(&self.download_user_agent),
            fallback_enabled: self.fallback_enabled,
            fallback_max_attempts: self.fallback_max_attempts.clamp(1, 50),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UsenetSourceConfiguration {
    pub enabled: bool,
    pub first_use_accepted: bool,
    pub providers: Vec<UsenetProvider>,
    pub indexers: Vec<UsenetIndexer>,
    pub sort: UsenetSort,
    pub ranking: crate::ranker::StreamRankingSettings,
    pub min_resolution: u32,
    pub max_size_gb: u32,
    pub max_age_days: u32,
    pub max_results: usize,
    pub indexer_results_limit: usize,
    pub exclude_low_quality: bool,
    pub exclude_full_disc: bool,
    pub indexer_fallback: bool,
    pub hide_duplicates: bool,
    pub show_release_names: bool,
    pub use_stream_formatter: bool,
    pub available_first: bool,
    pub progressive_results: bool,
    pub addons_above: Option<Vec<String>>,
}

impl Default for UsenetSourceConfiguration {
    fn default() -> Self {
        Self {
            enabled: false,
            first_use_accepted: false,
            providers: Vec::new(),
            indexers: Vec::new(),
            sort: UsenetSort::Quality,
            ranking: crate::ranker::StreamRankingSettings::default(),
            min_resolution: 0,
            max_size_gb: 0,
            max_age_days: 0,
            max_results: 50,
            indexer_results_limit: DEFAULT_INDEXER_RESULTS,
            exclude_low_quality: true,
            exclude_full_disc: false,
            indexer_fallback: false,
            hide_duplicates: false,
            show_release_names: true,
            use_stream_formatter: false,
            available_first: false,
            progressive_results: false,
            addons_above: None,
        }
    }
}

impl UsenetSourceConfiguration {
    pub fn ready(&self) -> bool {
        self.enabled
            && self.providers.iter().any(|p| p.enabled)
            && self.indexers.iter().any(|i| i.enabled)
    }

    pub fn configured(&self) -> bool {
        !self.providers.is_empty() && !self.indexers.is_empty()
    }

    pub fn result_limit(&self) -> usize {
        if self.max_results == 0 {
            usize::MAX
        } else {
            self.max_results
        }
    }

    pub fn indexer_results(&self) -> usize {
        if (1..=MAX_INDEXER_RESULTS).contains(&self.indexer_results_limit) {
            self.indexer_results_limit
        } else if self.max_results == 0 {
            MAX_INDEXER_RESULTS
        } else {
            DEFAULT_INDEXER_RESULTS.max(self.max_results)
        }
    }

    pub fn indexer_results_for(&self, indexer: &UsenetIndexer) -> usize {
        indexer
            .fetch_results_limit
            .unwrap_or_else(|| self.indexer_results())
    }

    pub fn servers(&self) -> Vec<String> {
        self.providers
            .iter()
            .filter(|p| p.enabled)
            .map(UsenetProvider::server_url)
            .collect()
    }

    pub fn normalized(&self) -> Self {
        let mut copy = self.clone();
        copy.providers.sort_by_key(|p| p.priority);
        copy.indexers.sort_by_key(|i| i.priority);
        copy
    }

    pub fn validate(&self) -> Result<(), AppError> {
        self.ranking.validate()?;
        if self.providers.len() > MAX_PROVIDERS || self.indexers.len() > MAX_INDEXERS {
            return Err(AppError::InvalidArgument(
                "Too many providers or indexers".to_owned(),
            ));
        }
        if self.addons_above.as_ref().is_some_and(|v| v.len() > MAX_ADDONS_ABOVE) {
            return Err(AppError::InvalidArgument(
                "Too many addons above built-in Usenet".to_owned(),
            ));
        }
        let mut seen_providers = std::collections::HashSet::new();
        for provider in &self.providers {
            if !seen_providers.insert(&provider.id) {
                return Err(AppError::InvalidArgument("Duplicate provider id".to_owned()));
            }
            provider.validate()?;
        }
        let mut seen_indexers = std::collections::HashSet::new();
        for indexer in &self.indexers {
            if !seen_indexers.insert(&indexer.id) {
                return Err(AppError::InvalidArgument("Duplicate indexer id".to_owned()));
            }
            indexer.validate()?;
        }
        let total_conns: u32 = self
            .providers
            .iter()
            .filter(|p| p.enabled)
            .map(|p| p.connections)
            .sum();
        if total_conns > MAX_TOTAL_CONNECTIONS {
            return Err(AppError::InvalidArgument(
                "Total connections exceed 4096".to_owned(),
            ));
        }
        if !matches!(self.min_resolution, 0 | 480 | 720 | 1080 | 2160) {
            return Err(AppError::InvalidArgument("Invalid minimum resolution".to_owned()));
        }
        if self.max_size_gb > 1000
            || self.max_age_days > 10_000
            || self.max_results > MAX_LISTED_RESULTS
            || self.indexer_results_limit > MAX_INDEXER_RESULTS
        {
            return Err(AppError::InvalidArgument(
                "Usenet limit out of range".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Replaces raw and percent-encoded variants (case-insensitive hex escapes) of `key`.
fn replace_api_key_variants(text: &str, key: &str, replacement: &str) -> String {
    if key.is_empty() {
        return text.to_owned();
    }
    let mut pattern = String::with_capacity(key.len() * 6);
    let mut utf8_buf = [0u8; 4];
    for ch in key.chars() {
        let raw: &str = ch.encode_utf8(&mut utf8_buf);
        let encoded = encode_url_component(raw);
        if encoded == raw {
            pattern.push_str(&regex::escape(raw));
        } else {
            pattern.push_str("(?:");
            pattern.push_str(&regex::escape(raw));
            pattern.push('|');
            push_case_insensitive_percent(&mut pattern, &encoded);
            pattern.push(')');
        }
    }
    match Regex::new(&pattern) {
        Ok(re) => re
            .replace_all(text, regex::NoExpand(replacement))
            .into_owned(),
        Err(_) => {
            let replaced = text.replace(key, replacement);
            let encoded = encode_url_component(key);
            if encoded.is_empty() {
                replaced
            } else {
                replaced.replace(&encoded, replacement)
            }
        }
    }
}

fn push_case_insensitive_percent(out: &mut String, encoded: &str) {
    let bytes = encoded.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push('%');
            for &hex_byte in &bytes[i + 1..i + 3] {
                if hex_byte.is_ascii_alphabetic() {
                    out.push('[');
                    out.push(hex_byte.to_ascii_lowercase() as char);
                    out.push(hex_byte.to_ascii_uppercase() as char);
                    out.push(']');
                } else {
                    out.push(hex_byte as char);
                }
            }
            i += 3;
        } else {
            out.push_str(&regex::escape(&(bytes[i] as char).to_string()));
            i += 1;
        }
    }
}

fn scrub_remaining_api_key_params(url: &str) -> String {
    QUERY_API_KEY_RE
        .replace_all(url, |caps: &regex::Captures<'_>| {
            let prefix = &caps[1];
            let val = &caps[2];
            if val.is_empty()
                || val == "[REDACTED]"
                || KEY_REF_RE
                    .find(val)
                    .is_some_and(|m| m.start() == 0 && m.end() == val.len())
            {
                caps[0].to_owned()
            } else {
                format!("{prefix}[REDACTED]")
            }
        })
        .into_owned()
}

/// Replaces API keys in persisted NZB links with `{indexer-key:<id>}` placeholders.
pub struct UsenetKeptLinks;

impl UsenetKeptLinks {
    pub fn without_api_keys(nzb_url: &str, config: &UsenetSourceConfiguration) -> String {
        let mut indexers: Vec<&UsenetIndexer> = config
            .indexers
            .iter()
            .filter(|i| !i.api_key.is_empty() && i.api_key.len() >= MIN_REFERENCED_KEY_LEN)
            .collect();
        indexers.sort_by(|a, b| b.api_key.len().cmp(&a.api_key.len()));
        let replaced = indexers.into_iter().fold(nzb_url.to_owned(), |url, indexer| {
            replace_api_key_variants(&url, &indexer.api_key, &indexer.redacted_key_token())
        });
        scrub_remaining_api_key_params(&replaced)
    }

    pub fn with_api_keys(stored: &str, config: &UsenetSourceConfiguration) -> Option<String> {
        let mut missing = false;
        let out = KEY_REF_RE.replace_all(stored, |caps: &regex::Captures<'_>| {
            let id = &caps[1];
            match config.indexers.iter().find(|i| i.id == id) {
                Some(idx) if !idx.api_key.is_empty() => idx.api_key.as_str(),
                _ => {
                    missing = true;
                    ""
                }
            }
        });
        (!missing).then(|| out.into_owned())
    }

    pub fn indexer_of<'a>(
        stored: &str,
        config: &'a UsenetSourceConfiguration,
    ) -> Option<&'a UsenetIndexer> {
        let id = KEY_REF_RE.captures(stored)?.get(1)?.as_str();
        config.indexers.iter().find(|i| i.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsenetSubtitle {
    pub url: String,
    pub language: String,
    pub name: Option<String>,
}

/// Minimal Usenet stream item carried through sidecar session open, fallback, and unplayable tracking.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UsenetStreamItem {
    pub name: String,
    pub title: Option<String>,
    pub url: Option<String>,
    pub external_url: Option<String>,
    pub yt_id: Option<String>,
    pub nzb_url: Option<String>,
    pub nzb_servers: Vec<String>,
    pub file_idx: Option<i32>,
    pub file_must_include: Option<String>,
    pub filename: Option<String>,
    pub video_size: Option<i64>,
    pub published_at: Option<i64>,
    pub request_headers: Vec<(String, String)>,
    pub external_subtitles: Vec<UsenetSubtitle>,
}

impl UsenetStreamItem {
    pub fn is_usenet(&self) -> bool {
        self.nzb_url.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    pub fn playable_direct_url(&self) -> Option<&str> {
        self.url.as_deref().filter(|s| !s.trim().is_empty())
    }
}

/// Tracks up to 8 loopback engine ports and constructs properly encoded stream/subtitle URLs.
#[derive(Debug, Default)]
pub struct UsenetEngineUrls {
    ports: std::sync::Mutex<Vec<u16>>,
}

impl UsenetEngineUrls {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn remember(&self, port: u16) {
        if let Ok(mut guard) = self.ports.lock() {
            guard.retain(|&p| p != port);
            guard.push(port);
            if guard.len() > MAX_ENGINE_PORTS {
                guard.remove(0);
            }
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.ports.lock() {
            guard.clear();
        }
    }

    pub fn is_session(&self, url: &str) -> bool {
        self.matches_port(&SESSION_URL_RE, url)
    }

    pub fn is_subtitle(&self, url: &str) -> bool {
        self.matches_port(&SUBTITLE_URL_RE, url)
    }

    fn matches_port(&self, re: &Regex, url: &str) -> bool {
        let Some(port) = re
            .captures(url)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u16>().ok())
        else {
            return false;
        };
        self.ports
            .lock()
            .map(|guard| guard.contains(&port))
            .unwrap_or(false)
    }

    /// Preserves `BDMV/STREAM/...` path segments while encoding each segment per RFC 3986.
    /// Rejects empty, `.`, `..`, and backslash-containing segments.
    pub fn stream_url(endpoint: &str, id: &str, path: &str) -> Result<String, UsenetPreparationError> {
        if !is_valid_session_id(id) {
            return Err(UsenetPreparationError::engine(
                "Usenet engine returned invalid session identity.",
            ));
        }
        let prefix = format!("/stream/{id}/");
        let name = path.strip_prefix(&prefix).unwrap_or(path);
        let mut encoded = Vec::new();
        for seg in name.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
                return Err(UsenetPreparationError::engine(
                    "Usenet engine returned invalid stream path segment.",
                ));
            }
            encoded.push(encode_path_segment(seg));
        }
        Ok(format!("{endpoint}/stream/{id}/{}", encoded.join("/")))
    }

    pub fn subtitle_url(
        endpoint: &str,
        id: &str,
        sub_id: &str,
        filename: &str,
    ) -> Result<String, UsenetPreparationError> {
        if !is_valid_session_id(id) {
            return Err(UsenetPreparationError::engine(
                "Usenet engine returned invalid session identity.",
            ));
        }
        if filename.is_empty()
            || filename == "."
            || filename == ".."
            || filename.contains(['/', '\\'])
        {
            return Err(UsenetPreparationError::engine(
                "Usenet engine returned invalid subtitle filename.",
            ));
        }
        Ok(format!(
            "{endpoint}/subtitle/{id}/{sub_id}/{}",
            encode_path_segment(filename)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuvio_core::RamTier;

    #[test]
    fn memory_profile_defaults_to_low_memory_only_on_low_ram_tier() {
        assert_eq!(
            UsenetMemoryProfile::default_for_ram_tier(RamTier::Low),
            UsenetMemoryProfile::LowMemory
        );
        assert_eq!(UsenetMemoryProfile::LowMemory.memory_mib(), 96);
        assert_eq!(
            UsenetMemoryProfile::default_for_ram_tier(RamTier::Standard),
            UsenetMemoryProfile::Balanced
        );
        assert_eq!(
            UsenetMemoryProfile::default_for_ram_tier(RamTier::High),
            UsenetMemoryProfile::Balanced
        );
        assert_eq!(UsenetMemoryProfile::Balanced.memory_mib(), 144);
    }

    #[test]
    fn api_key_redaction_handles_percent_encoding_and_empty_keys() {
        let special_key = "ab+cd/ef=12";
        let idx = UsenetIndexer {
            id: "idx1".to_owned(),
            api_key: special_key.to_owned(),
            ..UsenetIndexer::default()
        };
        let empty_idx = UsenetIndexer {
            id: "empty".to_owned(),
            api_key: String::new(),
            ..UsenetIndexer::default()
        };
        let cfg = UsenetSourceConfiguration {
            indexers: vec![empty_idx.clone(), idx.clone()],
            ..UsenetSourceConfiguration::default()
        };

        // Empty key must leave text untouched.
        assert_eq!(
            empty_idx.scrub_api_key("https://example.test/api?t=get"),
            "https://example.test/api?t=get"
        );

        let raw = "https://example.test/api?t=get&apikey=ab+cd/ef=12&id=9";
        let upper = "https://example.test/api?t=get&apikey=ab%2Bcd%2Fef%3D12&id=9";
        let lower = "https://example.test/api?t=get&api_key=ab%2bcd%2fef%3d12&id=9";
        let mixed = "https://example.test/api?t=get&apikey=ab%2bcd/ef%3D12&id=9";
        for url in [raw, upper, lower, mixed] {
            let scrubbed = UsenetKeptLinks::without_api_keys(url, &cfg);
            assert!(
                scrubbed.contains("{indexer-key:idx1}"),
                "missing placeholder for {url}: {scrubbed}"
            );
            assert!(!scrubbed.contains("ab+cd"), "raw key leaked: {scrubbed}");
            assert!(!scrubbed.contains("%2b"), "lowercase encoded leaked: {scrubbed}");
            assert!(!scrubbed.contains("%2B"), "uppercase encoded leaked: {scrubbed}");
            assert_eq!(idx.scrub_api_key(url).contains("{indexer-key:idx1}"), true);
        }

        // Unmatched / short apikey query params must still be scrubbed.
        assert_eq!(
            UsenetKeptLinks::without_api_keys("https://example.test/api?t=get&apikey=short+1&id=9", &cfg),
            "https://example.test/api?t=get&apikey=[REDACTED]&id=9"
        );
        assert_eq!(
            UsenetKeptLinks::without_api_keys("https://example.test/api?t=get&API_KEY=xyz%2b1", &cfg),
            "https://example.test/api?t=get&API_KEY=[REDACTED]"
        );

        // Config with only empty key must not corrupt URL.
        let empty_cfg = UsenetSourceConfiguration {
            indexers: vec![empty_idx],
            ..UsenetSourceConfiguration::default()
        };
        assert_eq!(
            UsenetKeptLinks::without_api_keys("https://example.test/get?id=9", &empty_cfg),
            "https://example.test/get?id=9"
        );
    }

    #[test]
    fn engine_urls_reject_traversal_and_bad_segments() {
        let sid = "0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            UsenetEngineUrls::stream_url(
                "http://127.0.0.1:1234",
                sid,
                &format!("/stream/{sid}/BDMV/STREAM/00001.m2ts"),
            )
            .unwrap(),
            format!("http://127.0.0.1:1234/stream/{sid}/BDMV/STREAM/00001.m2ts")
        );
        for bad in ["../secret", "./x", "a//b", "a\\b", "", "BDMV/../secret"] {
            assert!(UsenetEngineUrls::stream_url("http://127.0.0.1:1234", sid, bad).is_err(), "expected err for {bad}");
        }
        assert!(UsenetEngineUrls::subtitle_url("http://127.0.0.1:1234", sid, "1", "en.srt").is_ok());
        for bad in ["", ".", "..", "a/b.srt", "a\\b.srt"] {
            assert!(UsenetEngineUrls::subtitle_url("http://127.0.0.1:1234", sid, "1", bad).is_err(), "expected err for {bad}");
        }
    }
}
