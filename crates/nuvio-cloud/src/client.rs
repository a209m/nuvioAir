//! Thin custom Supabase HTTP client (Auth REST, PostgREST, Edge Functions, Storage)
//! with global rate-limit cooldown, safe-read retries, fallback URL rewriting,
//! and strict storage bucket/path validation.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use futures_util::future::BoxFuture;
use nuvio_core::{
    API_RESPONSE_MAX_BYTES, AppError, AppStorage, DEFAULT_REQUEST_TIMEOUT,
    build_http_client, generate_installation_id, is_valid_installation_id,
    read_bounded_bytes, read_bounded_text,
};
use reqwest::{Client, Method, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;
use url::Url;

use crate::endpoint::{ServerConfiguration, SupabaseEndpointConfig, normalize_base_url};
use crate::rate_limit::{
    BackendRateLimitCoordinator, MAX_SAFE_RETRIES, backend_retry_delay_ms,
    is_safe_backend_retry_request, should_apply_backend_cooldown,
};

pub const SYNC_CLIENT_IDENTITY_KV_KEY: &str = "sync_client_identity";
pub const SIGNED_URL_EXPIRES_IN_SECONDS: u64 = 86_400;
pub const MAX_STORAGE_BYTES: usize = API_RESPONSE_MAX_BYTES;

pub const JWT_EXPIRED_MARKERS: &[&str] = &[
    "jwt expired",
    "token is expired",
    "token has expired",
    "expired jwt",
];

pub type TokenRefresher =
    Arc<dyn Fn(String) -> BoxFuture<'static, Result<String, SupabaseError>> + Send + Sync>;

pub fn is_jwt_expired_response(resp: &SupabaseErrorResponse) -> bool {
    if !resp.is_json {
        return false;
    }
    let msg = resp.combined_text_lowercase();
    JWT_EXPIRED_MARKERS.iter().any(|m| msg.contains(m))
}

/// Strict Storage bucket allowlist preventing arbitrary bucket access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageBucket {
    Avatars,
    MemberProfileAvatars,
    MemberProfileBackgrounds,
}

impl StorageBucket {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Avatars => "avatars",
            Self::MemberProfileAvatars => "membership-profile-avatars",
            Self::MemberProfileBackgrounds => "membership-profile-backgrounds",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, SupabaseError> {
        match raw.trim() {
            "avatars" => Ok(Self::Avatars),
            "membership-profile-avatars" => Ok(Self::MemberProfileAvatars),
            "membership-profile-backgrounds" => Ok(Self::MemberProfileBackgrounds),
            other => Err(SupabaseError::InvalidInput(format!(
                "disallowed storage bucket: {other}"
            ))),
        }
    }
}

/// Validates a Supabase Storage object path rejecting traversal, encoded separators, and query/fragment injection.
pub fn validate_storage_path(path: &str) -> Result<String, SupabaseError> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(SupabaseError::InvalidInput(
            "storage object path must not be empty".to_owned(),
        ));
    }
    if trimmed.starts_with('/') || trimmed.contains('\\') || trimmed.contains('?') || trimmed.contains('#') {
        return Err(SupabaseError::InvalidInput(format!(
            "invalid storage object path: {trimmed}"
        )));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(SupabaseError::InvalidInput(
            "storage object path contains control characters".to_owned(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("..")
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
    {
        return Err(SupabaseError::InvalidInput(format!(
            "storage object path contains disallowed traversal or encoding: {trimmed}"
        )));
    }
    Ok(trimmed.to_owned())
}

fn signed_url_origin_key(url: &Url) -> Option<(String, String, u16)> {
    let scheme = url.scheme().to_ascii_lowercase();
    let host = url
        .host_str()?
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = url.port_or_known_default()?;
    Some((scheme, host, port))
}

fn validate_and_resolve_signed_url(
    raw_signed: &str,
    cfg: &ServerConfiguration,
) -> Result<String, SupabaseError> {
    let trimmed = raw_signed.trim();
    if trimmed.is_empty() {
        return Err(SupabaseError::InvalidInput(
            "signed URL missing in response".to_owned(),
        ));
    }
    if trimmed
        .bytes()
        .any(|b| b < 0x20 || b == 0x7f)
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(SupabaseError::InvalidInput(
            "signed URL contains control characters or whitespace".to_owned(),
        ));
    }
    let endpoints = cfg.endpoint_config();
    let primary_base = endpoints.primary_base_url();
    let primary_url = Url::parse(primary_base)
        .map_err(|e| SupabaseError::InvalidInput(format!("invalid configured backend URL: {e}")))?;
    let primary_origin = signed_url_origin_key(&primary_url)
        .ok_or_else(|| SupabaseError::InvalidInput("invalid configured backend origin".to_owned()))?;
    let fallback_origin = endpoints
        .fallback_base_url()
        .and_then(|fb| Url::parse(fb).ok())
        .and_then(|u| signed_url_origin_key(&u));

    let is_abs_http = trimmed
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        || trimmed
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"));

    if is_abs_http {
        let parsed = Url::parse(trimmed)
            .map_err(|e| SupabaseError::InvalidInput(format!("invalid signed URL: {e}")))?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(SupabaseError::InvalidInput(
                "signed URL must not contain userinfo".to_owned(),
            ));
        }
        let origin = signed_url_origin_key(&parsed)
            .ok_or_else(|| SupabaseError::InvalidInput("signed URL origin is invalid".to_owned()))?;
        let matches_https_host = |allowed: &(String, String, u16)| {
            allowed.0 == "https" && origin.0 == "http" && allowed.1 == origin.1
        };
        if matches_https_host(&primary_origin)
            || fallback_origin.as_ref().is_some_and(matches_https_host)
        {
            return Err(SupabaseError::InvalidInput(
                "signed URL downgraded from https to http".to_owned(),
            ));
        }
        let allowed = origin == primary_origin
            || fallback_origin.as_ref().is_some_and(|fb| origin == *fb);
        if !allowed {
            return Err(SupabaseError::InvalidInput(
                "signed URL origin does not match configured backend".to_owned(),
            ));
        }
        return Ok(parsed.to_string());
    }

    if trimmed.starts_with("//") || trimmed.contains('\\') {
        return Err(SupabaseError::InvalidInput(
            "relative signed URL contains disallowed prefix or backslash".to_owned(),
        ));
    }
    let joined = if trimmed.starts_with("/storage/v1/") {
        format!("{primary_base}{trimmed}")
    } else if trimmed.starts_with('/') {
        format!("{primary_base}/storage/v1{trimmed}")
    } else {
        format!("{primary_base}/storage/v1/{trimmed}")
    };
    let parsed = Url::parse(&joined)
        .map_err(|e| SupabaseError::InvalidInput(format!("invalid resolved signed URL: {e}")))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(SupabaseError::InvalidInput(
            "resolved signed URL must not contain userinfo".to_owned(),
        ));
    }
    let origin = signed_url_origin_key(&parsed)
        .ok_or_else(|| SupabaseError::InvalidInput("resolved signed URL origin is invalid".to_owned()))?;
    if origin != primary_origin || !parsed.path().starts_with("/storage/v1/") {
        return Err(SupabaseError::InvalidInput(
            "resolved signed URL escaped configured storage origin or path".to_owned(),
        ));
    }
    Ok(parsed.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthUser {
    pub id: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSession {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default = "default_token_type")]
    pub token_type: String,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default)]
    pub expires_at: Option<i64>,
    pub user: AuthUser,
}

fn default_token_type() -> String {
    "bearer".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AuthTokenResponse {
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub expires_in: Option<i64>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub user: Option<AuthUser>,
}

impl AuthTokenResponse {
    pub fn into_session(self) -> Option<AuthSession> {
        let access_token = self.access_token.filter(|s| !s.trim().is_empty())?;
        let refresh_token = self.refresh_token.filter(|s| !s.trim().is_empty())?;
        let user = self.user?;
        Some(AuthSession {
            access_token,
            refresh_token,
            token_type: self
                .token_type
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(default_token_type),
            expires_in: self.expires_in.unwrap_or(0),
            expires_at: self.expires_at,
            user,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeviceLinkExchangeResponse {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub expires_in: Option<i64>,
    #[serde(default)]
    pub user: Option<AuthUser>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonRow {
    pub url: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRow {
    pub url: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i32,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct RestResponse {
    pub status: u16,
    pub body: String,
    pub retry_after: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SupabaseErrorResponse {
    pub status: u16,
    pub body: String,
    pub code: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
    pub message: Option<String>,
    pub is_json: bool,
}

impl SupabaseErrorResponse {
    pub fn from_raw(status: u16, body: String) -> Self {
        let parsed = serde_json::from_str::<Value>(&body).ok();
        let is_json = parsed.as_ref().is_some_and(Value::is_object);
        let field = |k: &str| {
            parsed
                .as_ref()
                .and_then(|v| v.get(k))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let code = field("code").or_else(|| field("error_code"));
        let error = field("error");
        let error_description = field("error_description");
        let message = field("message").or_else(|| field("msg"));
        Self {
            status,
            body,
            code,
            error,
            error_description,
            message,
            is_json,
        }
    }

    pub fn combined_text_lowercase(&self) -> String {
        let mut parts = Vec::with_capacity(5);
        if let Some(c) = &self.code {
            parts.push(c.as_str());
        }
        if let Some(e) = &self.error {
            parts.push(e.as_str());
        }
        if let Some(d) = &self.error_description {
            parts.push(d.as_str());
        }
        if let Some(m) = &self.message {
            parts.push(m.as_str());
        }
        if !self.is_json {
            parts.push(self.body.as_str());
        }
        parts.join(" ").to_ascii_lowercase()
    }
}

#[derive(Debug)]
pub enum SupabaseError {
    InvalidInput(String),
    Http(SupabaseErrorResponse),
    Network { message: String, is_timeout: bool },
    RateLimited { retry_after_ms: u64 },
    Serialization(serde_json::Error),
    Storage(AppError),
}

impl std::fmt::Display for SupabaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::Http(resp) => write!(f, "http {}: {}", resp.status, resp.message.as_deref().or(resp.error_description.as_deref()).unwrap_or(&resp.body)),
            Self::Network { message, .. } => write!(f, "network error: {message}"),
            Self::RateLimited { retry_after_ms } => write!(f, "rate limited (retry after {retry_after_ms}ms)"),
            Self::Serialization(err) => write!(f, "serialization error: {err}"),
            Self::Storage(err) => write!(f, "storage error: {err}"),
        }
    }
}

impl std::error::Error for SupabaseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Serialization(err) => Some(err),
            Self::Storage(err) => Some(err),
            _ => None,
        }
    }
}

impl From<serde_json::Error> for SupabaseError {
    fn from(err: serde_json::Error) -> Self {
        Self::Serialization(err)
    }
}

impl From<AppError> for SupabaseError {
    fn from(err: AppError) -> Self {
        Self::Storage(err)
    }
}

impl SupabaseError {
    pub fn is_pgrst202(&self) -> bool {
        match self {
            Self::Http(resp) => {
                resp.code.as_deref() == Some("PGRST202") || resp.body.contains("PGRST202")
            }
            _ => false,
        }
    }

    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::Http(resp) => Some(resp.status),
            Self::RateLimited { .. } => Some(429),
            _ => None,
        }
    }
}

impl From<SupabaseError> for AppError {
    fn from(err: SupabaseError) -> Self {
        match err {
            SupabaseError::InvalidInput(m) => AppError::InvalidArgument(m),
            SupabaseError::Http(r) => AppError::Http {
                status: r.status,
                message: r.message.or(r.error_description).unwrap_or(r.body),
            },
            SupabaseError::Network { message, .. } => AppError::Network(message),
            SupabaseError::RateLimited { retry_after_ms } => AppError::RateLimited { retry_after_ms },
            SupabaseError::Serialization(e) => AppError::Serialization(e),
            SupabaseError::Storage(e) => e,
        }
    }
}

/// Thin Supabase REST client shared by auth, profiles, membership, and Track 2C cloud sync.
pub struct SupabaseClient {
    http: Client,
    config: RwLock<ServerConfiguration>,
    rate_limiter: Arc<BackendRateLimitCoordinator>,
    storage: Arc<AppStorage>,
    access_token: RwLock<Option<String>>,
    origin_client_id: RwLock<Option<String>>,
    token_refresher: std::sync::RwLock<Option<TokenRefresher>>,
    supports_plugins_origin_client_id: AtomicBool,
    supports_watch_party_max_members: AtomicBool,
}

impl SupabaseClient {
    pub fn new(
        config: ServerConfiguration,
        storage: Arc<AppStorage>,
        rate_limiter: Arc<BackendRateLimitCoordinator>,
    ) -> Result<Arc<Self>, AppError> {
        let http = build_http_client(false, DEFAULT_REQUEST_TIMEOUT)?;
        Ok(Self::with_http_client(http, config, storage, rate_limiter))
    }

    pub fn with_http_client(
        http: Client,
        config: ServerConfiguration,
        storage: Arc<AppStorage>,
        rate_limiter: Arc<BackendRateLimitCoordinator>,
    ) -> Arc<Self> {
        Arc::new(Self {
            http,
            config: RwLock::new(config),
            rate_limiter,
            storage,
            access_token: RwLock::new(None),
            origin_client_id: RwLock::new(None),
            token_refresher: std::sync::RwLock::new(None),
            supports_plugins_origin_client_id: AtomicBool::new(true),
            supports_watch_party_max_members: AtomicBool::new(true),
        })
    }

    pub fn with_timeout(
        config: ServerConfiguration,
        storage: Arc<AppStorage>,
        rate_limiter: Arc<BackendRateLimitCoordinator>,
        timeout: Duration,
    ) -> Result<Arc<Self>, AppError> {
        let http = build_http_client(false, timeout)?;
        Ok(Arc::new(Self {
            http,
            config: RwLock::new(config),
            rate_limiter,
            storage,
            access_token: RwLock::new(None),
            origin_client_id: RwLock::new(None),
            token_refresher: std::sync::RwLock::new(None),
            supports_plugins_origin_client_id: AtomicBool::new(true),
            supports_watch_party_max_members: AtomicBool::new(true),
        }))
    }

    pub fn set_token_refresher(&self, refresher: Option<TokenRefresher>) {
        if let Ok(mut guard) = self.token_refresher.write() {
            *guard = refresher;
        }
    }

    pub async fn clear_cached_origin_client_id(&self) {
        *self.origin_client_id.write().await = None;
    }

    pub fn storage(&self) -> &Arc<AppStorage> {
        &self.storage
    }

    pub fn rate_limiter(&self) -> &Arc<BackendRateLimitCoordinator> {
        &self.rate_limiter
    }

    pub async fn server_config(&self) -> ServerConfiguration {
        self.config.read().await.clone()
    }

    pub async fn endpoint_config(&self) -> SupabaseEndpointConfig {
        self.config.read().await.endpoint_config()
    }

    pub async fn set_access_token(&self, token: Option<String>) {
        *self.access_token.write().await = token.filter(|t| !t.trim().is_empty());
    }

    pub async fn access_token(&self) -> Option<String> {
        self.access_token.read().await.clone()
    }

    pub fn supports_plugins_origin_client_id(&self) -> bool {
        self.supports_plugins_origin_client_id.load(Ordering::Acquire)
    }

    pub(crate) fn set_supports_plugins_origin_client_id(&self, supported: bool) {
        self.supports_plugins_origin_client_id
            .store(supported, Ordering::Release);
    }

    pub fn supports_watch_party_max_members(&self) -> bool {
        self.supports_watch_party_max_members.load(Ordering::Acquire)
    }

    pub(crate) fn set_supports_watch_party_max_members(&self, supported: bool) {
        self.supports_watch_party_max_members
            .store(supported, Ordering::Release);
    }

    /// Resets active server config, access token, cooldown, cached origin ID, and per-server RPC capability cache.
    pub async fn reset_for_server_switch(&self, new_config: ServerConfiguration) {
        *self.config.write().await = new_config;
        *self.access_token.write().await = None;
        self.clear_cached_origin_client_id().await;
        self.rate_limiter.clear();
        self.supports_plugins_origin_client_id
            .store(true, Ordering::Release);
        self.supports_watch_party_max_members
            .store(true, Ordering::Release);
    }

    /// Returns the persistent installation / origin client ID (`nuvio-mobile-<32 alnum>`),
    /// loaded or generated into `kv_global["sync_client_identity"]`.
    pub async fn origin_client_id(&self) -> Result<String, AppError> {
        if let Some(id) = self.origin_client_id.read().await.clone() {
            return Ok(id);
        }
        let storage = self.storage.clone();
        let resolved = tokio::task::spawn_blocking(move || -> Result<String, AppError> {
            if let Some(raw) = storage.get_kv(SYNC_CLIENT_IDENTITY_KV_KEY)? {
                let candidate = serde_json::from_str::<Value>(&raw)
                    .ok()
                    .and_then(|v| match v {
                        Value::String(s) => Some(s),
                        Value::Object(m) => m
                            .get("client_instance_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        _ => None,
                    })
                    .unwrap_or(raw);
                let trimmed = candidate.trim();
                if is_valid_installation_id(trimmed) {
                    return Ok(trimmed.to_owned());
                }
            }
            let generated = generate_installation_id();
            let serialized = serde_json::to_string(&generated)?;
            storage.set_kv(SYNC_CLIENT_IDENTITY_KV_KEY, &serialized)?;
            Ok(generated)
        })
        .await
        .map_err(|e| AppError::Platform(format!("origin_client_id join error: {e}")))??;

        let mut guard = self.origin_client_id.write().await;
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        *guard = Some(resolved.clone());
        Ok(resolved)
    }

    // ---- Auth REST endpoints ----

    pub async fn auth_signup_email(
        &self,
        email: &str,
        password: &str,
    ) -> Result<AuthTokenResponse, SupabaseError> {
        let body = json!({ "email": email, "password": password });
        let resp = self
            .send_json_request(Method::POST, "/auth/v1/signup", Some(&body), None, false)
            .await?;
        parse_json_or_http_error(resp)
    }

    pub async fn auth_signin_password(
        &self,
        email: &str,
        password: &str,
    ) -> Result<AuthSession, SupabaseError> {
        let body = json!({ "email": email, "password": password });
        let resp = self
            .send_json_request(
                Method::POST,
                "/auth/v1/token?grant_type=password",
                Some(&body),
                None,
                false,
            )
            .await?;
        let token_resp: AuthTokenResponse = parse_json_or_http_error(resp)?;
        token_resp.into_session().ok_or_else(|| {
            SupabaseError::InvalidInput("sign-in response missing session tokens or user".to_owned())
        })
    }

    pub async fn auth_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<AuthSession, SupabaseError> {
        let body = json!({ "refresh_token": refresh_token });
        let resp = self
            .send_json_request(
                Method::POST,
                "/auth/v1/token?grant_type=refresh_token",
                Some(&body),
                None,
                false,
            )
            .await?;
        let token_resp: AuthTokenResponse = parse_json_or_http_error(resp)?;
        token_resp.into_session().ok_or_else(|| {
            SupabaseError::InvalidInput("refresh response missing session tokens or user".to_owned())
        })
    }

    pub async fn auth_get_user(&self, access_token_override: Option<&str>) -> Result<AuthUser, SupabaseError> {
        let resp = self
            .send_json_request(
                Method::GET,
                "/auth/v1/user",
                None,
                access_token_override,
                true,
            )
            .await?;
        parse_json_or_http_error(resp)
    }

    pub async fn auth_logout(&self) -> Result<(), SupabaseError> {
        let resp = self
            .send_json_request(Method::POST, "/auth/v1/logout", None, None, true)
            .await?;
        ensure_ok(resp)?;
        Ok(())
    }

    // ---- Edge Functions ----

    pub async fn invoke_function(
        &self,
        function_name: &str,
        body: Option<&Value>,
        with_bearer: bool,
    ) -> Result<RestResponse, SupabaseError> {
        let path = format!("/functions/v1/{function_name}");
        let resp = self
            .send_json_request(Method::POST, &path, body, None, with_bearer)
            .await?;
        ensure_ok(resp)
    }

    pub async fn exchange_tv_login(
        &self,
        device_code: &str,
        device_nonce: &str,
    ) -> Result<DeviceLinkExchangeResponse, SupabaseError> {
        let body = json!({
            "code": device_code,
            "device_nonce": device_nonce,
        });
        let resp = self
            .invoke_function("tv-logins-exchange", Some(&body), false)
            .await?;
        serde_json::from_str(&resp.body).map_err(SupabaseError::from)
    }

    pub async fn invoke_delete_account(&self) -> Result<(), SupabaseError> {
        self.invoke_function("delete-account", None, true).await?;
        Ok(())
    }

    // ---- Direct PostgREST table selects ----

    pub async fn select_addons(&self, profile_id: i32) -> Result<Vec<AddonRow>, SupabaseError> {
        let path = format!("/rest/v1/addons?select=*&profile_id=eq.{profile_id}&order=sort_order.asc");
        let resp = self
            .send_json_request(Method::GET, &path, None, None, true)
            .await?;
        parse_json_or_http_error(resp)
    }

    pub async fn select_plugins(&self, profile_id: i32) -> Result<Vec<PluginRow>, SupabaseError> {
        let path = format!("/rest/v1/plugins?select=*&profile_id=eq.{profile_id}&order=sort_order.asc");
        let resp = self
            .send_json_request(Method::GET, &path, None, None, true)
            .await?;
        parse_json_or_http_error(resp)
    }

    // ---- Storage API ----

    pub async fn public_avatar_url(&self, storage_path: &str) -> Result<String, SupabaseError> {
        let trimmed = storage_path.trim();
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            return Ok(trimmed.to_owned());
        }
        let safe_path = validate_storage_path(trimmed)?;
        let cfg = self.config.read().await;
        let base_url = require_configured_base_url(&cfg)?;
        Ok(format!("{base_url}/storage/v1/object/public/avatars/{safe_path}"))
    }

    pub async fn validate_configured(&self) -> Result<(), SupabaseError> {
        let cfg = self.config.read().await;
        let _ = require_configured_base_url(&cfg)?;
        Ok(())
    }

    pub async fn storage_download_authenticated(
        &self,
        bucket: StorageBucket,
        object_path: &str,
    ) -> Result<Vec<u8>, SupabaseError> {
        let safe_path = validate_storage_path(object_path)?;
        let cfg = self.config.read().await.clone();
        let base_url = require_configured_base_url(&cfg)?;
        let mut token = self.access_token.read().await.clone();
        let url = format!(
            "{base_url}/storage/v1/object/authenticated/{}/{safe_path}",
            bucket.as_str(),
        );
        let mut refreshed_once = false;

        loop {
            self.rate_limiter.await_permission().await;
            let response = self
                .send_raw_once(Method::GET, &url, &cfg.publishable_key, token.as_deref(), None)
                .await?;
            let status = response.status().as_u16();
            let retry_after = header_str(&response, "retry-after");
            if should_apply_backend_cooldown(status, retry_after.as_deref()) {
                self.rate_limiter.record(retry_after.as_deref());
            }
            if !(200..=299).contains(&status) {
                let body = read_bounded_text(response, 64 * 1024).await.unwrap_or_default();
                let err_resp = SupabaseErrorResponse::from_raw(status, body);
                if !refreshed_once
                    && status == StatusCode::UNAUTHORIZED.as_u16()
                    && is_jwt_expired_response(&err_resp)
                    && let Some(failed_token) = token.clone()
                    && let Some(refresher) = self.get_token_refresher()
                {
                    let new_token = refresher(failed_token).await?;
                    token = Some(new_token);
                    refreshed_once = true;
                    continue;
                }
                return Err(SupabaseError::Http(err_resp));
            }
            let bytes = read_bounded_bytes(response, MAX_STORAGE_BYTES).await?;
            return Ok(bytes);
        }
    }

    fn get_token_refresher(&self) -> Option<TokenRefresher> {
        self.token_refresher.read().ok().and_then(|g| g.clone())
    }

    pub async fn storage_create_signed_url(
        &self,
        bucket: StorageBucket,
        object_path: &str,
        expires_in_seconds: u64,
    ) -> Result<String, SupabaseError> {
        if expires_in_seconds == 0 {
            return Err(SupabaseError::InvalidInput(
                "signed URL expires_in_seconds must be positive".to_owned(),
            ));
        }
        let safe_path = validate_storage_path(object_path)?;
        let path = format!("/storage/v1/object/sign/{}/{safe_path}", bucket.as_str());
        let body = json!({ "expiresIn": expires_in_seconds });
        let resp = self
            .send_json_request(Method::POST, &path, Some(&body), None, true)
            .await?;
        let v: Value = parse_json_or_http_error(resp)?;
        let raw_signed = v
            .get("signedURL")
            .or_else(|| v.get("signedUrl"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SupabaseError::InvalidInput("signed URL missing in response".to_owned()))?;
        let cfg = self.config.read().await.clone();
        validate_and_resolve_signed_url(raw_signed, &cfg)
    }

    // ---- Low-level RPC & HTTP pipeline ----

    pub async fn rpc_raw(&self, rpc_name: &str, params: Option<&Value>) -> Result<RestResponse, SupabaseError> {
        let path = format!("/rest/v1/rpc/{rpc_name}");
        let empty = json!({});
        let body = params.or(Some(&empty));
        let resp = self
            .send_json_request(Method::POST, &path, body, None, true)
            .await?;
        ensure_ok(resp)
    }

    pub async fn send_json_request(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&Value>,
        access_token_override: Option<&str>,
        with_bearer: bool,
    ) -> Result<RestResponse, SupabaseError> {
        let cfg = self.config.read().await.clone();
        let base_url = require_configured_base_url(&cfg)?;
        let endpoints = cfg.endpoint_config();
        let primary_url = format!("{base_url}{path_and_query}");
        let mut using_user_token = false;
        let mut token = if let Some(ov) = access_token_override {
            Some(ov.to_owned())
        } else if with_bearer {
            if let Some(user_tok) = self.access_token.read().await.clone() {
                using_user_token = true;
                Some(user_tok)
            } else if is_jwt_token(&cfg.publishable_key) {
                Some(cfg.publishable_key.trim().to_owned())
            } else {
                None
            }
        } else {
            None
        };
        let encoded_body = body.map(serde_json::to_vec).transpose()?;
        let safe_retry = is_safe_backend_retry_request(method.as_str(), path_and_query);

        let mut current_url = primary_url.clone();
        let mut used_fallback = false;
        let mut retry_count: u32 = 0;
        let mut refreshed_once = false;

        loop {
            self.rate_limiter.await_permission().await;
            match self
                .send_raw_once(
                    method.clone(),
                    &current_url,
                    &cfg.publishable_key,
                    token.as_deref(),
                    encoded_body.as_deref(),
                )
                .await
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let retry_after = header_str(&resp, "retry-after");
                    let apply_cooldown = should_apply_backend_cooldown(status, retry_after.as_deref());
                    if apply_cooldown {
                        self.rate_limiter.record(retry_after.as_deref());
                    }

                    // CRITICAL: Never rewrite to fallback origin when cooldown applies or is active.
                    let cooldown_active = apply_cooldown || self.rate_limiter.is_cooldown_active();
                    if safe_retry && retry_count < MAX_SAFE_RETRIES {
                        if !cooldown_active
                            && !used_fallback
                            && endpoints.should_retry_with_fallback_status(&current_url, status)
                            && let Some(fb_url) = endpoints.fallback_url_for(&current_url)
                        {
                            current_url = fb_url;
                            used_fallback = true;
                            retry_count += 1;
                            continue;
                        }
                        if matches!(status, 429 | 503) {
                            let delay_ms = backend_retry_delay_ms(
                                retry_count,
                                retry_after.as_deref(),
                                SystemTime::now(),
                            );
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                            retry_count += 1;
                            continue;
                        }
                    }

                    let body_text = read_bounded_text(resp, API_RESPONSE_MAX_BYTES).await?;
                    if using_user_token
                        && !refreshed_once
                        && status == StatusCode::UNAUTHORIZED.as_u16()
                        && let Some(failed_token) = token.clone()
                        && let Some(refresher) = self.get_token_refresher()
                        && is_jwt_expired_response(&SupabaseErrorResponse::from_raw(status, body_text.clone()))
                    {
                        let new_token = refresher(failed_token).await?;
                        token = Some(new_token);
                        current_url = primary_url.clone();
                        used_fallback = false;
                        retry_count = 0;
                        refreshed_once = true;
                        continue;
                    }
                    return Ok(RestResponse {
                        status,
                        body: body_text,
                        retry_after,
                    });
                }
                Err(err) => {
                    let msg = match &err {
                        SupabaseError::Network { message, .. } => message.clone(),
                        other => other.to_string(),
                    };
                    if safe_retry
                        && retry_count < MAX_SAFE_RETRIES
                        && !used_fallback
                        && !self.rate_limiter.is_cooldown_active()
                        && endpoints.should_retry_with_fallback_error(&current_url, &msg)
                        && let Some(fb_url) = endpoints.fallback_url_for(&current_url)
                    {
                        current_url = fb_url;
                        used_fallback = true;
                        retry_count += 1;
                        continue;
                    }
                    return Err(err);
                }
            }
        }
    }

    async fn send_raw_once(
        &self,
        method: Method,
        url: &str,
        api_key: &str,
        bearer_token: Option<&str>,
        json_body: Option<&[u8]>,
    ) -> Result<Response, SupabaseError> {
        let parsed = Url::parse(url)
            .map_err(|e| SupabaseError::InvalidInput(format!("invalid request URL {url}: {e}")))?;
        let mut req = self.http.request(method, parsed);
        if !api_key.trim().is_empty() {
            req = req.header("apikey", api_key.trim());
        }
        if let Some(token) = bearer_token
            && !token.trim().is_empty()
        {
            req = req.header("Authorization", format!("Bearer {}", token.trim()));
        }
        if let Some(bytes) = json_body {
            req = req
                .header("Content-Type", "application/json")
                .body(bytes.to_vec());
        }
        req.send().await.map_err(|e| {
            let is_timeout = e.is_timeout();
            let mut chain = e.to_string();
            let mut src = std::error::Error::source(&e);
            while let Some(cause) = src {
                chain.push(' ');
                chain.push_str(&cause.to_string());
                src = cause.source();
            }
            SupabaseError::Network {
                message: chain,
                is_timeout,
            }
        })
    }
}

pub fn ensure_ok(resp: RestResponse) -> Result<RestResponse, SupabaseError> {
    if (200..=299).contains(&resp.status) {
        Ok(resp)
    } else {
        Err(SupabaseError::Http(SupabaseErrorResponse::from_raw(
            resp.status,
            resp.body,
        )))
    }
}

pub fn parse_json_or_http_error<T: for<'de> Deserialize<'de>>(
    resp: RestResponse,
) -> Result<T, SupabaseError> {
    let ok = ensure_ok(resp)?;
    serde_json::from_str(&ok.body).map_err(SupabaseError::from)
}

fn header_str(resp: &Response, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

pub fn status_is_unauthorized(status: u16) -> bool {
    status == StatusCode::UNAUTHORIZED.as_u16()
}

pub fn query_headers_map(api_key: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert("apikey".to_owned(), api_key.to_owned());
    map
}

fn is_jwt_token(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && !p.chars().any(char::is_whitespace))
}

fn require_configured_base_url(cfg: &ServerConfiguration) -> Result<String, SupabaseError> {
    const MSG: &str = "Cloud server is not configured for this build. Open the menu (⋮) to connect a custom server, set NUVIO_SUPABASE_URL and NUVIO_SUPABASE_ANON_KEY in runtime.env, or choose Continue without an account.";
    let base = normalize_base_url(&cfg.backend_url);
    let rest = base
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &base[8..])
        .or_else(|| {
            base.get(..7)
                .filter(|p| p.eq_ignore_ascii_case("http://"))
                .map(|_| &base[7..])
        })
        .ok_or_else(|| SupabaseError::InvalidInput(MSG.to_owned()))?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err(SupabaseError::InvalidInput(MSG.to_owned()));
    }
    let parsed = url::Url::parse(&base).map_err(|_| SupabaseError::InvalidInput(MSG.to_owned()))?;
    if !matches!(parsed.scheme(), "https" | "http")
        || parsed.host_str().is_none_or(|h| h.trim().is_empty())
        || cfg.publishable_key.trim().is_empty()
    {
        return Err(SupabaseError::InvalidInput(MSG.to_owned()));
    }
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuvio_core::{AppPaths, MasterKeyProvider, RuntimeConfig};
    use std::sync::Mutex;

    struct MemKeyProvider(Mutex<Option<[u8; 32]>>);
    impl MasterKeyProvider for MemKeyProvider {
        fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
            Ok(*self.0.lock().unwrap())
        }
        fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
            *self.0.lock().unwrap() = Some(*key);
            Ok(())
        }
        fn delete_key(&self) -> Result<(), AppError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[tokio::test]
    async fn unconfigured_cloud_server_returns_actionable_error_before_request() {
        let tmp = std::env::temp_dir().join(format!(
            "nuvio_cloud_unconf_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(MemKeyProvider(Mutex::new(None))))
                .expect("open test storage"),
        );
        let client = SupabaseClient::new(
            ServerConfiguration::official(&RuntimeConfig::default()),
            storage,
            Arc::new(BackendRateLimitCoordinator::new()),
        )
        .expect("build client");

        for res in [
            client
                .auth_signin_password("user@example.com", "secret123")
                .await
                .map(|_| ()),
            client
                .storage_download_authenticated(StorageBucket::Avatars, "cat/a.png")
                .await
                .map(|_| ()),
            client.public_avatar_url("cat/a.png").await.map(|_| ()),
            client.validate_configured().await,
        ] {
            match res.expect_err("expected unconfigured error") {
                SupabaseError::InvalidInput(msg) => {
                    assert!(
                        msg.contains("Cloud server is not configured"),
                        "unexpected message: {msg}"
                    );
                    assert!(
                        !msg.contains("relative URL without a base"),
                        "raw reqwest error leaked: {msg}"
                    );
                }
                other => panic!("expected InvalidInput, got {other:?}"),
            }
        }

        // Uppercase HTTPS with publishable key is accepted.
        let upper = ServerConfiguration::custom_for_test("HTTPS://example.supabase.co/", "anon-key");
        assert_eq!(
            require_configured_base_url(&upper).unwrap(),
            "HTTPS://example.supabase.co"
        );

        // Hostless, non-HTTP, and empty-key configs are rejected.
        for bad in [
            ServerConfiguration::custom_for_test("https:///foo", "anon-key"),
            ServerConfiguration::custom_for_test("ftp://example.com", "anon-key"),
            ServerConfiguration::custom_for_test("https://example.supabase.co", "   "),
        ] {
            assert!(
                matches!(
                    require_configured_base_url(&bad),
                    Err(SupabaseError::InvalidInput(ref m)) if m.contains("Cloud server is not configured")
                ),
                "expected rejection for {:?}",
                bad.backend_url
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn storage_validation_blocks_traversal_and_unknown_buckets() {
        assert_eq!(StorageBucket::parse("avatars").unwrap(), StorageBucket::Avatars);
        assert_eq!(
            StorageBucket::parse("membership-profile-avatars").unwrap(),
            StorageBucket::MemberProfileAvatars
        );
        assert_eq!(
            StorageBucket::parse("membership-profile-backgrounds").unwrap(),
            StorageBucket::MemberProfileBackgrounds
        );
        assert!(StorageBucket::parse("private-secrets").is_err());

        assert!(validate_storage_path("cat/avatar-1.png").is_ok());
        assert!(validate_storage_path("../secret").is_err());
        assert!(validate_storage_path("a/%2e%2e/b").is_err());
        assert!(validate_storage_path("a%2fb.png").is_err());
        assert!(validate_storage_path("a\\b.png").is_err());
        assert!(validate_storage_path("a.png?token=1").is_err());
        assert!(validate_storage_path("a.png#frag").is_err());
        assert!(validate_storage_path("/leading.png").is_err());
        assert!(validate_storage_path("").is_err());
    }

    #[tokio::test]
    async fn anon_jwt_sends_bearer_without_refresh_and_publishable_omits_bearer() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let saw_bearer = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let saw_apikey = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let saw_bearer_srv = Arc::clone(&saw_bearer);
        let saw_apikey_srv = Arc::clone(&saw_apikey);
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_srv = Arc::clone(&req_count);

        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let raw = String::from_utf8_lossy(&buf[..n]).to_owned();
                let mut auth_hdr = None;
                let mut api_hdr = None;
                for line in raw.lines().skip(1) {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("authorization") {
                            auth_hdr = Some(v.trim().to_owned());
                        } else if k.eq_ignore_ascii_case("apikey") {
                            api_hdr = Some(v.trim().to_owned());
                        }
                    }
                }
                saw_bearer_srv.lock().unwrap().push(auth_hdr);
                saw_apikey_srv.lock().unwrap().push(api_hdr);
                let idx = req_count_srv.fetch_add(1, Ordering::SeqCst);
                let resp = if idx == 0 {
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: 25\r\nConnection: close\r\n\r\n{\"message\":\"JWT expired\"}"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]"
                };
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let tmp = std::env::temp_dir().join(format!("nuvio_cloud_anon_jwt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(MemKeyProvider(Mutex::new(None))))
                .unwrap(),
        );
        let anon_jwt = "eyJhbGciOiJIUzI1NiJ9.eyJyb2xlIjoiYW5vbiJ9.sig123";
        let client = SupabaseClient::new(
            ServerConfiguration::custom_for_test(&format!("http://{addr}"), anon_jwt),
            storage,
            Arc::new(BackendRateLimitCoordinator::new()),
        )
        .unwrap();
        let refreshed = Arc::new(AtomicBool::new(false));
        let refreshed_cb = Arc::clone(&refreshed);
        client.set_token_refresher(Some(Arc::new(move |_| {
            refreshed_cb.store(true, Ordering::SeqCst);
            Box::pin(async { Err(SupabaseError::InvalidInput("should not refresh anon".to_owned())) })
        })));

        let r1 = client
            .send_json_request(Method::POST, "/rest/v1/rpc/get_avatar_catalog", None, None, true)
            .await
            .unwrap();
        assert_eq!(r1.status, 401);
        assert!(!refreshed.load(Ordering::SeqCst));

        client
            .reset_for_server_switch(ServerConfiguration::custom_for_test(
                &format!("http://{addr}"),
                "sb_publishable_abc123",
            ))
            .await;
        let r2 = client
            .send_json_request(Method::POST, "/rest/v1/rpc/get_avatar_catalog", None, None, true)
            .await
            .unwrap();
        assert_eq!(r2.status, 200);

        srv.await.unwrap();
        let bearers = saw_bearer.lock().unwrap().clone();
        let apikeys = saw_apikey.lock().unwrap().clone();
        assert_eq!(bearers[0].as_deref(), Some("Bearer eyJhbGciOiJIUzI1NiJ9.eyJyb2xlIjoiYW5vbiJ9.sig123"));
        assert_eq!(apikeys[0].as_deref(), Some(anon_jwt));
        assert_eq!(bearers[1], None);
        assert_eq!(apikeys[1].as_deref(), Some("sb_publishable_abc123"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn signed_url_validator_rejects_origin_mismatch_downgrade_userinfo_and_escapes() {
        let mut cfg = ServerConfiguration::custom_for_test("https://api.example.com", "pk");
        cfg.fallback_backend_url = Some("https://fb.example.com".to_owned());

        // Valid relative & absolute primary/fallback URLs.
        assert_eq!(
            validate_and_resolve_signed_url("/storage/v1/object/sign/avatars/u1.png?token=abc", &cfg).unwrap(),
            "https://api.example.com/storage/v1/object/sign/avatars/u1.png?token=abc"
        );
        assert_eq!(
            validate_and_resolve_signed_url("/object/sign/avatars/u1.png?token=abc", &cfg).unwrap(),
            "https://api.example.com/storage/v1/object/sign/avatars/u1.png?token=abc"
        );
        assert_eq!(
            validate_and_resolve_signed_url("https://fb.example.com/storage/v1/object/sign/a?t=1", &cfg).unwrap(),
            "https://fb.example.com/storage/v1/object/sign/a?t=1"
        );

        // Rejected cases.
        for bad in [
            "",
            "   ",
            "/storage/v1/bad url",
            "/storage/v1/bad\nurl",
            "https://evil.example.com/storage/v1/a",
            "https://user:pass@api.example.com/storage/v1/a",
            "http://api.example.com/storage/v1/a",
            "http://api.example.com:443/storage/v1/a",
            "//evil.example.com/storage/v1/a",
            "/storage/v1/foo\\bar",
            "/storage/v1/../../rest/v1/secret",
        ] {
            assert!(
                validate_and_resolve_signed_url(bad, &cfg).is_err(),
                "expected rejection for signed URL {bad:?}"
            );
        }
    }
}
