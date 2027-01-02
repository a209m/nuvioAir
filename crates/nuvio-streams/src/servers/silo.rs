use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicI64, Ordering};

use nuvio_core::{API_RESPONSE_MAX_BYTES, AppVersionPolicy, read_bounded_text};
use regex::Regex;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

use crate::models::{StreamSubtitle, now_unix_ms};
use crate::servers::models::{
    ExternalIds, ServerCandidate, ServerCapability, ServerDownload, ServerEpisode,
    ServerEpisodeItem, ServerError, ServerFailure, ServerIndexEntry, ServerItemDetails,
    ServerLibrary, ServerMediaFacts, ServerMediaKind, ServerPage, ServerPlayMethod,
    ServerPlaybackEvent, ServerPlaybackEventType, ServerPlaybackRequest, ServerPlaybackSession,
    ServerPlaybackTarget, ServerSession, ServerSignIn, ServerTitle, ServerTrack, ServerUserState,
    build_server_http_client, build_server_url, desktop_client_platform, desktop_silo_platform,
    encode_path_segment, encode_server_id, is_same_origin, normalize_server_address,
    sanitize_ascii_header_value,
};
use crate::servers::store::ServerStore;

pub const SILO_ID: &str = "silo";
pub const SILO_API_MAJOR: i32 = 2;
pub const SILO_RENEW_BEFORE_MS: i64 = 60_000;
pub const SILO_ACCOUNT_REFRESH_MS: i64 = 7 * 24 * 60 * 60_000;
const SILO_PLAYBACK_PROTOCOL: i32 = 3;
const SILO_MAX_REPLANS: usize = 3;
const SILO_STOP_TRIES: usize = 3;
const SILO_STOP_RETRY_MS: u64 = 250;
const SILO_PLAY_EXPIRY_MS: i64 = 6 * 60 * 60_000;

const SILO_SYSTEM_INFO_PATH: &str = "/api/v2/system/info";
const SILO_IDENTITY_PATH: &str = "/api/v2/system/identity";
const SILO_LOGIN_PATH: &str = "/api/v2/auth/login";
const SILO_REFRESH_PATH: &str = "/api/v2/auth/refresh";
const SILO_LOGOUT_PATH: &str = "/api/v2/auth/logout";
const SILO_DEVICE_START_PATH: &str = "/api/v2/auth/device/start";
const SILO_DEVICE_POLL_PATH: &str = "/api/v2/auth/device/poll";
const SILO_DEVICE_CANCEL_PATH: &str = "/api/v2/auth/device/cancel";
const SILO_PROFILES_PATH: &str = "/api/v2/profiles";
const SILO_USER_LIBRARIES_PATH: &str = "/api/v2/user/libraries";
const SILO_CATALOG_PATH: &str = "/api/v2/catalog";
const SILO_CATALOG_ITEMS_PATH: &str = "/api/v2/catalog/items";
const SILO_SERIES_PATH: &str = "/api/v2/catalog/series";
const SILO_WATCHED_PATH: &str = "/api/v2/watched";
const SILO_WATCH_PATH: &str = "/api/v2/watch";
const SILO_PLAYBACK_CAPABILITIES_PATH: &str = "/api/v2/playback/capabilities";
const SILO_PLAYBACK_START_PATH: &str = "/api/v2/playback/start";
const SILO_PLAYBACK_PATH: &str = "/api/v2/playback";
const SILO_DIRECT_DOWNLOAD_PATH: &str = "/api/v2/direct-download";

/// Serialized token payload stored in vault under `p{idx}:server:{conn}:token`.
/// Refresh token itself is ALSO persisted strictly under `:refresh_token` and omitted here when
/// stored via `SiloProvider::sign_in_and_save` / `renew_if_due`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiloCredential {
    pub access: String,
    #[serde(default)]
    pub refresh: String,
    pub issued_at_ms: i64,
    pub access_expires_at_ms: i64,
    pub profile_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_token: Option<String>,
    pub sign_in_id: String,
    pub synced_at_ms: i64,
}

impl std::fmt::Debug for SiloCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiloCredential")
            .field("profile_id", &self.profile_id)
            .field("issued_at_ms", &self.issued_at_ms)
            .field("access_expires_at_ms", &self.access_expires_at_ms)
            .field("sign_in_id", &self.sign_in_id)
            .field("access", &"[REDACTED]")
            .field("refresh", &"[REDACTED]")
            .finish()
    }
}

impl SiloCredential {
    /// Returns `true` once >= 50% of the access token's lifetime has elapsed (or within 60s of expiry).
    pub fn renewal_due(&self, now_ms: i64) -> bool {
        if self.issued_at_ms > 0 && now_ms < self.issued_at_ms {
            return true;
        }
        let half_life = if self.issued_at_ms > 0 {
            self.access_expires_at_ms.saturating_sub(self.issued_at_ms).max(0) / 2
        } else {
            SILO_RENEW_BEFORE_MS
        };
        now_ms >= self.access_expires_at_ms.saturating_sub(half_life.max(SILO_RENEW_BEFORE_MS))
    }

    /// Refresh-token-only cloud sync copy (`access`, `issued_at_ms`, `access_expires_at_ms` cleared).
    pub fn to_account_sync_json(&self, refresh_token: &str) -> Result<String, ServerError> {
        let mut copy = self.clone();
        copy.access.clear();
        copy.refresh = refresh_token.to_owned();
        copy.issued_at_ms = 0;
        copy.access_expires_at_ms = 0;
        serde_json::to_string(&copy)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SiloTokens {
    pub access: String,
    pub refresh: String,
    pub issued_at_ms: i64,
    pub access_expires_at_ms: i64,
    pub user_id: String,
    pub user_name: String,
    pub password_change_needed: bool,
}

impl std::fmt::Debug for SiloTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiloTokens")
            .field("user_id", &self.user_id)
            .field("issued_at_ms", &self.issued_at_ms)
            .field("access_expires_at_ms", &self.access_expires_at_ms)
            .field("access", &"[REDACTED]")
            .field("refresh", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiloProfile {
    pub id: String,
    pub name: String,
    pub has_pin: bool,
    pub is_child: bool,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiloCode {
    pub device_code: String,
    pub user_code: String,
    pub link: String,
    pub expires_at_ms: i64,
    pub poll_every_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiloCodeStatus {
    Waiting { poll_after_ms: i64 },
    Approved(SiloTokens),
    Ended(String),
}

struct SiloPlayState {
    installation_id: String,
    timeline_offset_seconds: f64,
    sequence: AtomicI64,
    prepared_at_ms: i64,
}

/// Silo v2 HTTP client reporting real desktop OS (`Windows`/`macOS`/`Linux`, NEVER `"Android"`).
#[derive(Clone)]
pub struct SiloClient {
    http: Client,
    device_id: String,
}

impl SiloClient {
    pub fn new(device_id: impl Into<String>) -> Result<Self, ServerError> {
        let http = build_server_http_client()
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        Ok(Self {
            http,
            device_id: device_id.into(),
        })
    }

    pub fn with_client(device_id: impl Into<String>, http: Client) -> Self {
        Self {
            http,
            device_id: device_id.into(),
        }
    }

    pub fn platform(&self) -> &'static str {
        desktop_silo_platform()
    }

    pub fn device_name(&self) -> String {
        format!("Nuvio Desktop on {}", desktop_client_platform())
    }

    pub fn device_headers(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        map.insert("X-Device-ID".to_owned(), self.device_id.clone());
        map.insert("X-Silo-Device-Id".to_owned(), self.device_id.clone());
        map.insert("X-Client-Name".to_owned(), "Nuvio Desktop".to_owned());
        map.insert(
            "X-Client-Version".to_owned(),
            AppVersionPolicy::VERSION_NAME.chars().take(64).collect(),
        );
        map
    }

    async fn execute(
        &self,
        method: Method,
        base_url: &str,
        path: &str,
        headers_in: &BTreeMap<String, String>,
        query: &[(&str, &str)],
        body: Option<String>,
    ) -> Result<(u16, String), ServerError> {
        let url = build_server_url(base_url, path, query)?;
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let ua = HeaderValue::from_str(&sanitize_ascii_header_value(&self.device_name()))
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        headers.insert(reqwest::header::USER_AGENT, ua);
        for (k, v) in headers_in {
            let name = HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            let val = HeaderValue::from_str(&sanitize_ascii_header_value(v))
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            headers.insert(name, val);
        }
        let mut req = self.http.request(method, &url).headers(headers);
        if let Some(payload) = body {
            req = req
                .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
                .body(payload);
        }
        let resp = req
            .send()
            .await
            .map_err(|_| ServerError::from_failure(ServerFailure::Unreachable))?;
        let status = resp.status().as_u16();
        let text = read_bounded_text(resp, API_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| ServerError::new(ServerFailure::Unreachable, e.to_string()))?;
        if (200..=299).contains(&status) {
            return Ok((status, text));
        }
        let code = serde_json::from_str::<ProblemWire>(&text)
            .ok()
            .and_then(|p| p.problem_type)
            .and_then(|t| t.rsplit('/').next().map(str::to_owned))
            .filter(|c| !c.is_empty());
        let failure = match status {
            401 => ServerFailure::AuthRequired,
            403 => ServerFailure::Forbidden,
            404 => ServerFailure::NotFound,
            500..=599 => ServerFailure::Unreachable,
            _ => ServerFailure::Failed,
        };
        let msg = match code {
            Some(c) => format!("Silo {status} {c}"),
            None => format!("Silo {status}"),
        };
        Err(ServerError::new(failure, msg))
    }
}

/// Silo v2 provider with single-flight 50% lifetime proactive token refresh and refresh-only sync.
pub struct SiloProvider {
    client: SiloClient,
    refresh_locks: StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    plays: StdMutex<HashMap<String, SiloPlayState>>,
    installations: StdMutex<HashMap<(String, String, String, String), String>>,
    clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl SiloProvider {
    pub fn new(device_id: impl Into<String>) -> Result<Self, ServerError> {
        Ok(Self {
            client: SiloClient::new(device_id)?,
            refresh_locks: StdMutex::new(HashMap::new()),
            plays: StdMutex::new(HashMap::new()),
            installations: StdMutex::new(HashMap::new()),
            clock_ms: Arc::new(now_unix_ms),
        })
    }

    pub fn with_http_client(device_id: impl Into<String>, http: Client) -> Self {
        Self {
            client: SiloClient::with_client(device_id, http),
            refresh_locks: StdMutex::new(HashMap::new()),
            plays: StdMutex::new(HashMap::new()),
            installations: StdMutex::new(HashMap::new()),
            clock_ms: Arc::new(now_unix_ms),
        }
    }

    pub fn with_client_and_clock(
        client: SiloClient,
        clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            client,
            refresh_locks: StdMutex::new(HashMap::new()),
            plays: StdMutex::new(HashMap::new()),
            installations: StdMutex::new(HashMap::new()),
            clock_ms,
        }
    }

    pub fn id(&self) -> &'static str {
        SILO_ID
    }

    pub fn display_name(&self) -> &'static str {
        "Silo"
    }

    pub fn client(&self) -> &SiloClient {
        &self.client
    }

    pub fn capabilities(&self) -> &'static [ServerCapability] {
        const ALL: [ServerCapability; 5] = [
            ServerCapability::Search,
            ServerCapability::ExternalIdLookup,
            ServerCapability::UserStateRead,
            ServerCapability::UserStateWrite,
            ServerCapability::Transcoding,
        ];
        &ALL
    }

    pub async fn probe_server(&self, typed: &str) -> Result<(String, String), ServerError> {
        let addr = normalize_server_address(typed, "")
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;
        let (_, body) = self
            .client
            .execute(Method::GET, &addr, SILO_SYSTEM_INFO_PATH, &BTreeMap::new(), &[], None)
            .await?;
        let info: SystemInfoWire = serde_json::from_str(&body)
            .map_err(|_| ServerError::new(ServerFailure::Failed, "not_silo"))?;
        if info.api_major != SILO_API_MAJOR {
            return Err(ServerError::new(ServerFailure::Failed, "not_silo"));
        }
        let server_id = match self
            .client
            .execute(Method::GET, &addr, SILO_IDENTITY_PATH, &BTreeMap::new(), &[], None)
            .await
        {
            Ok((_, id_body)) => serde_json::from_str::<IdentityWire>(&id_body)
                .ok()
                .map(|i| i.server_id)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| addr.clone()),
            Err(e) if e.failure == ServerFailure::NotFound => addr.clone(),
            Err(e) => return Err(e),
        };
        Ok((addr, server_id))
    }

    pub async fn start_device_code(&self, address: &str) -> Result<SiloCode, ServerError> {
        let started_at = (self.clock_ms)();
        let name: String = self.client.device_name().chars().take(120).collect();
        let body = serde_json::to_string(&json!({ "device_name": name }))
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let (_, resp) = self
            .client
            .execute(
                Method::POST,
                address,
                SILO_DEVICE_START_PATH,
                &BTreeMap::new(),
                &[],
                Some(body),
            )
            .await?;
        let wire: DeviceStartWire = serde_json::from_str(&resp)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        if wire.device_code.trim().is_empty() || wire.user_code.trim().is_empty() {
            return Err(ServerError::from_failure(ServerFailure::Failed));
        }
        Ok(SiloCode {
            device_code: wire.device_code,
            user_code: wire.user_code,
            link: wire.verification_uri,
            expires_at_ms: started_at.saturating_add(wire.expires_in.max(1).saturating_mul(1_000)),
            poll_every_ms: wire.interval.max(1).saturating_mul(1_000),
        })
    }

    pub async fn poll_device_code(
        &self,
        address: &str,
        code: &SiloCode,
    ) -> Result<SiloCodeStatus, ServerError> {
        let body = serde_json::to_string(&json!({ "device_code": code.device_code }))
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let resp = match self
            .client
            .execute(
                Method::POST,
                address,
                SILO_DEVICE_POLL_PATH,
                &BTreeMap::new(),
                &[],
                Some(body),
            )
            .await
        {
            Ok((_, b)) => b,
            Err(e) if e.failure == ServerFailure::NotFound => {
                return Ok(SiloCodeStatus::Ended("expired".to_owned()));
            }
            Err(e) => return Err(e),
        };
        let wire: DevicePollWire = serde_json::from_str(&resp)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let poll_after_ms = wire
            .poll_after
            .unwrap_or(0)
            .saturating_mul(1_000)
            .max(code.poll_every_ms);
        match wire.status.as_str() {
            "pending" => Ok(SiloCodeStatus::Waiting { poll_after_ms }),
            "approved" => match wire.tokens {
                Some(t) => Ok(SiloCodeStatus::Approved(self.to_tokens(t)?)),
                None => Ok(SiloCodeStatus::Ended("consumed".to_owned())),
            },
            other => Ok(SiloCodeStatus::Ended(other.to_owned())),
        }
    }

    pub async fn cancel_device_code(&self, address: &str, device_code: &str) {
        let body = json!({ "device_code": device_code }).to_string();
        if let Err(err) = self
            .client
            .execute(
                Method::POST,
                address,
                SILO_DEVICE_CANCEL_PATH,
                &BTreeMap::new(),
                &[],
                Some(body),
            )
            .await
        {
            tracing::warn!(%err, "failed cancelling Silo device code");
        }
    }

    pub async fn password_sign_in(
        &self,
        address: &str,
        username: &str,
        password: &str,
    ) -> Result<SiloTokens, ServerError> {
        let body = json!({ "username": username.trim(), "password": password }).to_string();
        let (_, resp) = self
            .client
            .execute(
                Method::POST,
                address,
                SILO_LOGIN_PATH,
                &BTreeMap::new(),
                &[],
                Some(body),
            )
            .await?;
        let wire: TokenPairWire = serde_json::from_str(&resp)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let tokens = self.to_tokens(wire)?;
        if tokens.password_change_needed {
            let _ = self.logout(address, &tokens.access).await;
            return Err(ServerError::new(
                ServerFailure::Forbidden,
                "Silo 403 password_change_required",
            ));
        }
        Ok(tokens)
    }

    pub async fn profiles(
        &self,
        address: &str,
        access_token: &str,
    ) -> Result<Vec<SiloProfile>, ServerError> {
        let mut h = BTreeMap::new();
        h.insert("Authorization".to_owned(), format!("Bearer {access_token}"));
        let (_, body) = self
            .client
            .execute(Method::GET, address, SILO_PROFILES_PATH, &h, &[], None)
            .await?;
        let wire: ProfilesWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        Ok(wire
            .items
            .into_iter()
            .filter(|p| !p.id.trim().is_empty())
            .map(|p| SiloProfile {
                name: if p.name.is_empty() {
                    p.id.clone()
                } else {
                    p.name
                },
                id: p.id,
                has_pin: p.has_pin,
                is_child: p.is_child,
                is_primary: p.is_primary,
            })
            .collect())
    }

    pub async fn verify_pin(
        &self,
        address: &str,
        access_token: &str,
        profile_id: &str,
        pin: &str,
    ) -> Result<Option<String>, ServerError> {
        if pin.trim().is_empty() {
            return Ok(None);
        }
        let mut h = BTreeMap::new();
        h.insert("Authorization".to_owned(), format!("Bearer {access_token}"));
        let path = format!("{SILO_PROFILES_PATH}/{}/verify-pin", encode_path_segment(profile_id));
        let body = json!({ "pin": pin }).to_string();
        let (_, resp) = self
            .client
            .execute(Method::POST, address, &path, &h, &[], Some(body))
            .await?;
        let wire: PinVerifyWire = serde_json::from_str(&resp)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        Ok(wire
            .profile_token
            .filter(|t| wire.valid && !t.trim().is_empty()))
    }

    pub fn build_sign_in(
        address: &str,
        server_name: &str,
        server_id: &str,
        tokens: &SiloTokens,
        profile: &SiloProfile,
        profile_token: Option<String>,
    ) -> Result<ServerSignIn, ServerError> {
        let cred = SiloCredential {
            access: tokens.access.clone(),
            refresh: String::new(),
            issued_at_ms: tokens.issued_at_ms,
            access_expires_at_ms: tokens.access_expires_at_ms,
            profile_id: profile.id.clone(),
            profile_token: profile_token.filter(|_| profile.has_pin),
            sign_in_id: hex::encode(rand::random::<[u8; 16]>()),
            synced_at_ms: tokens.issued_at_ms,
        };
        let encoded = serde_json::to_string(&cred)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        Ok(ServerSignIn {
            address: address.to_owned(),
            server_name: server_name.to_owned(),
            server_id: server_id.to_owned(),
            user_id: format!("{}/{}", tokens.user_id, profile.id),
            user_name: format!("{} · {}", tokens.user_name, profile.name),
            token: encoded,
            refresh_token: Some(tokens.refresh.clone()),
        })
    }

    /// Single-flight proactive refresh at >= 50% of access token lifetime.
    /// Concurrent callers share one per-connection async lock and reload from `ServerStore`,
    /// guaranteeing only ONE `/api/v2/auth/refresh` request executes per expiry window.
    pub async fn ensure_fresh_session(
        &self,
        store: &ServerStore,
        profile_index: i64,
        session: &ServerSession,
    ) -> Result<ServerSession, ServerError> {
        let lock = self.refresh_lock(&session.connection.id);
        let _guard = lock.lock().await;

        let latest = store
            .load_session(profile_index, &session.connection.id)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;
        let cred = parse_credential(&latest.token)?;
        let now = (self.clock_ms)();
        if !cred.renewal_due(now) {
            return Ok(latest);
        }
        let refresh_tok = latest
            .refresh_token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (!cred.refresh.trim().is_empty()).then_some(cred.refresh.as_str()))
            .ok_or_else(|| ServerError::from_failure(ServerFailure::AuthRequired))?;

        let started_at = now;
        let body = json!({ "refresh_token": refresh_tok }).to_string();
        let (_, resp) = match self
            .client
            .execute(
                Method::POST,
                &latest.connection.address,
                SILO_REFRESH_PATH,
                &BTreeMap::new(),
                &[],
                Some(body),
            )
            .await
        {
            Ok(ok) => ok,
            Err(e)
                if e.message.starts_with("Silo 400")
                    || e.message.starts_with("Silo 401")
                    || e.message.starts_with("Silo 403") =>
            {
                return Err(ServerError::new(ServerFailure::AuthRequired, e.message));
            }
            Err(e) => return Err(e),
        };
        let wire: TokenPairWire = serde_json::from_str(&resp)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        if wire.access_token.trim().is_empty() {
            return Err(ServerError::from_failure(ServerFailure::Failed));
        }
        let new_refresh = if wire.refresh_token.trim().is_empty() {
            refresh_tok.to_owned()
        } else {
            wire.refresh_token
        };
        let new_cred = SiloCredential {
            access: wire.access_token,
            refresh: String::new(),
            issued_at_ms: started_at,
            access_expires_at_ms: started_at.saturating_add(wire.expires_in.saturating_mul(1_000)),
            profile_id: cred.profile_id,
            profile_token: cred.profile_token,
            sign_in_id: cred.sign_in_id,
            synced_at_ms: if started_at < cred.synced_at_ms
                || started_at.saturating_sub(cred.synced_at_ms) >= SILO_ACCOUNT_REFRESH_MS
            {
                started_at
            } else {
                cred.synced_at_ms
            },
        };
        let token_json = serde_json::to_string(&new_cred)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        store
            .update_tokens(
                profile_index,
                &latest.connection.id,
                &token_json,
                Some(&new_refresh),
            )
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;

        Ok(ServerSession {
            connection: latest.connection,
            token: token_json,
            refresh_token: Some(new_refresh),
        })
    }

    pub async fn libraries(&self, session: &ServerSession) -> Result<Vec<ServerLibrary>, ServerError> {
        let headers = auth_headers(session)?;
        let (_, body) = self
            .client
            .execute(
                Method::GET,
                &session.connection.address,
                SILO_USER_LIBRARIES_PATH,
                &headers,
                &[],
                None,
            )
            .await?;
        let mut wire: UserLibrariesWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        wire.items.sort_by_key(|i| i.sort_order);
        Ok(wire
            .items
            .into_iter()
            .filter_map(|lib| {
                let kind = silo_library_kind(&lib.lib_type)?;
                Some(ServerLibrary {
                    name: if lib.name.trim().is_empty() {
                        lib.id.clone()
                    } else {
                        lib.name
                    },
                    id: lib.id,
                    kind,
                    selected: true,
                })
            })
            .collect())
    }

    pub async fn catalog_page(
        &self,
        session: &ServerSession,
        library: &ServerLibrary,
        query_term: Option<&str>,
        limit: usize,
    ) -> Result<ServerPage<ServerTitle>, ServerError> {
        let headers = auth_headers(session)?;
        let limit_s = limit.clamp(1, 200).to_string();
        let mut query = vec![
            ("source", "query"),
            ("library_id", library.id.as_str()),
            ("image_size", "medium"),
            ("limit", limit_s.as_str()),
        ];
        if library.kind == ServerMediaKind::Movie || library.kind == ServerMediaKind::Series {
            query.push(("type", library.kind.content_type()));
        }
        if let Some(q) = query_term {
            query.push(("q", q));
        }
        let (_, body) = self
            .client
            .execute(
                Method::GET,
                &session.connection.address,
                SILO_CATALOG_PATH,
                &headers,
                &query,
                None,
            )
            .await?;
        let wire: CatalogPageWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let items = wire
            .items
            .iter()
            .filter_map(|i| map_title(&session.connection.id, i))
            .collect();
        Ok(ServerPage {
            items,
            total_count: wire.total_exact.then_some(wire.total).flatten(),
        })
    }

    pub async fn details(
        &self,
        session: &ServerSession,
        item_id: &str,
    ) -> Result<ServerItemDetails, ServerError> {
        let headers = auth_headers(session)?;
        let path = format!("{SILO_CATALOG_ITEMS_PATH}/{}", encode_path_segment(item_id));
        let (_, body) = self
            .client
            .execute(
                Method::GET,
                &session.connection.address,
                &path,
                &headers,
                &[("image_size", "large")],
                None,
            )
            .await?;
        let item: CatalogItemWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let title = map_title(&session.connection.id, &item)
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;
        let external_ids = item.external_ids();
        let mut episodes = Vec::new();
        let mut user_states = Vec::new();
        if silo_kind(&item.item_type) == Some(ServerMediaKind::Series) {
            let seasons_path = format!("{SILO_SERIES_PATH}/{}/seasons", encode_path_segment(item_id));
            let (_, s_body) = self
                .client
                .execute(
                    Method::GET,
                    &session.connection.address,
                    &seasons_path,
                    &headers,
                    &[("include_artwork", "false")],
                    None,
                )
                .await?;
            let seasons: SeasonsWire = serde_json::from_str(&s_body)
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            for s in seasons.items {
                let ep_path = format!(
                    "{SILO_SERIES_PATH}/{}/seasons/{}/episodes",
                    encode_path_segment(item_id),
                    s.season_number
                );
                let (_, e_body) = self
                    .client
                    .execute(
                        Method::GET,
                        &session.connection.address,
                        &ep_path,
                        &headers,
                        &[("image_size", "small")],
                        None,
                    )
                    .await?;
                let eps: EpisodesWire = serde_json::from_str(&e_body)
                    .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
                for ep in eps.items {
                    if ep.content_id.trim().is_empty() {
                        continue;
                    }
                    let st = ServerUserState {
                        video_id: encode_server_id(&session.connection.id, &ep.content_id),
                        position_ms: {
                            let pos = ep.position_seconds.unwrap_or(0.0);
                            if pos.is_finite() {
                                (pos * 1_000.0).clamp(i64::MIN as f64, i64::MAX as f64) as i64
                            } else {
                                0
                            }
                        },
                        duration_ms: ep.duration_seconds.unwrap_or(0).saturating_mul(1_000),
                        played: ep.watched,
                        last_played_epoch_ms: None,
                        season: Some(s.season_number),
                        episode: Some(ep.episode_number),
                        title: ep.title.clone(),
                    };
                    user_states.push(st.clone());
                    episodes.push(ServerEpisodeItem {
                        id: encode_server_id(&session.connection.id, &ep.content_id),
                        name: ep.title.unwrap_or_default(),
                        season: s.season_number,
                        episode: ep.episode_number,
                        overview: ep.overview,
                        premiere_date: ep.air_date,
                        user_state: Some(st),
                    });
                }
            }
        }
        Ok(ServerItemDetails {
            title,
            episodes,
            external_ids,
            user_states,
        })
    }

    pub async fn candidates(
        &self,
        session: &ServerSession,
        item_id: &str,
    ) -> Result<Vec<ServerCandidate>, ServerError> {
        let state = self.watch_state(session, item_id).await?;
        Ok(state
            .versions
            .into_iter()
            .map(|v| ServerCandidate {
                target: ServerPlaybackTarget {
                    item: crate::servers::models::ServerItemRef {
                        connection_id: session.connection.id.clone(),
                        item_id: item_id.to_owned(),
                    },
                    media_source_id: Some(v.file_id.clone()),
                },
                title: v.file_name.clone().unwrap_or_else(|| v.file_id.clone()),
                description: Some(v.container),
                filename: v.file_name,
                size_bytes: v.file_size.and_then(|n| u64::try_from(n).ok()),
                media: ServerMediaFacts {
                    resolution: parse_resolution_label(&v.resolution),
                    video_codec: ServerMediaFacts::codec_label(Some(&v.codec_video)),
                    labels: Vec::new(),
                    bitrate_kbps: v.bitrate,
                },
            })
            .collect())
    }

    pub async fn external_id_index(
        &self,
        session: &ServerSession,
        library: &ServerLibrary,
        limit: usize,
    ) -> Result<ServerPage<ServerIndexEntry>, ServerError> {
        let headers = auth_headers(session)?;
        let limit_s = limit.clamp(1, 200).to_string();
        let mut query = vec![
            ("source", "query"),
            ("library_id", library.id.as_str()),
            ("sort", "title"),
            ("image_size", "small"),
            ("limit", limit_s.as_str()),
        ];
        if library.kind == ServerMediaKind::Movie || library.kind == ServerMediaKind::Series {
            query.push(("type", library.kind.content_type()));
        }
        let (_, body) = self
            .client
            .execute(
                Method::GET,
                &session.connection.address,
                SILO_CATALOG_PATH,
                &headers,
                &query,
                None,
            )
            .await?;
        let wire: CatalogPageWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        Ok(ServerPage {
            items: wire
                .items
                .into_iter()
                .map(|i| ServerIndexEntry {
                    ids: i.external_ids(),
                    item_id: i.content_id,
                    year: i.year,
                })
                .collect(),
            total_count: wire.total_exact.then_some(wire.total).flatten(),
        })
    }

    pub async fn find_episode(
        &self,
        session: &ServerSession,
        series_item_id: &str,
        season: i32,
        episode: i32,
    ) -> Result<Option<ServerEpisode>, ServerError> {
        let headers = auth_headers(session)?;
        let ep_path = format!(
            "{SILO_SERIES_PATH}/{}/seasons/{season}/episodes",
            encode_path_segment(series_item_id)
        );
        let (_, body) = self
            .client
            .execute(
                Method::GET,
                &session.connection.address,
                &ep_path,
                &headers,
                &[("image_size", "small")],
                None,
            )
            .await?;
        let eps: EpisodesWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let matches: Vec<_> = eps
            .items
            .into_iter()
            .filter(|e| e.episode_number == episode)
            .collect();
        if matches.len() == 1 {
            Ok(Some(ServerEpisode {
                item_id: matches[0].content_id.clone(),
                premiere_date: matches[0].air_date.clone(),
            }))
        } else {
            Ok(None)
        }
    }

    pub async fn prepare_playback(
        &self,
        session: &ServerSession,
        request: &ServerPlaybackRequest,
    ) -> Result<ServerPlaybackSession, ServerError> {
        let cred = parse_credential(&session.token)?;
        let item_id = &request.target.item.item_id;
        let installation_id = self.installation_id(session).await?;
        let state = self.watch_state(session, item_id).await?;
        let file_id = request
            .target
            .media_source_id
            .clone()
            .or_else(|| {
                state
                    .user_data
                    .as_ref()
                    .and_then(|u| u.last_file_id.clone())
                    .filter(|last| state.versions.iter().any(|v| &v.file_id == last))
            })
            .or_else(|| state.versions.first().map(|v| v.file_id.clone()))
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;

        let attempt_id = hex::encode(rand::random::<[u8; 16]>());
        let start_body = build_silo_start_body(
            &installation_id,
            &file_id,
            &cred.profile_id,
            &attempt_id,
            request.capabilities.allow_direct_play,
            request.capabilities.direct_play_all,
            request.audio_stream_index,
            request.subtitle_stream_index,
            self.client.platform(),
        );
        let mut headers = auth_headers(session)?;
        headers.extend(self.client.device_headers());
        let (_, resp) = self
            .client
            .execute(
                Method::POST,
                &session.connection.address,
                SILO_PLAYBACK_START_PATH,
                &headers,
                &[],
                Some(start_body.to_string()),
            )
            .await?;
        let decision: DecisionWire = serde_json::from_str(&resp)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let started_plan = decision
            .plan
            .ok_or_else(|| ServerError::from_failure(ServerFailure::Unsupported))?;
        let started_sid = decision
            .session_id
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| ServerError::from_failure(ServerFailure::Unsupported))?;
        if decision.outcome != "playable" || started_plan.stream.url.trim().is_empty() {
            return Err(ServerError::new(
                ServerFailure::Unsupported,
                decision.terminal.map(|t| t.reason).unwrap_or_default(),
            ));
        }
        let (session_id, plan) = self
            .ensure_seekable_plan(session, &headers, &start_body, started_sid, started_plan)
            .await;
        let effective_file = plan
            .effective_media_file_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(file_id);
        let method = if plan.delivery == "original_http" {
            ServerPlayMethod::DirectPlay
        } else if plan.delivery.starts_with("server_remux") {
            ServerPlayMethod::DirectStream
        } else {
            ServerPlayMethod::Transcode
        };
        let auth_hdrs = auth_headers(session)?;
        let subtitles = plan
            .subtitle
            .inventory
            .iter()
            .filter(|s| s.delivery == "sidecar" && s.url.as_deref().is_some_and(|u| !u.is_empty()))
            .filter(|s| method != ServerPlayMethod::DirectPlay || s.source != "embedded")
            .filter_map(|s| {
                let raw_url = s.url.as_deref()?;
                let resolved = resolve_playback_url(&session.connection.address, raw_url)?;
                let sub_headers = is_same_origin(&session.connection.address, &resolved)
                    .then(|| auth_hdrs.clone());
                Some(StreamSubtitle {
                    url: resolved,
                    language: s.language.clone().unwrap_or_else(|| "und".to_owned()),
                    name: s.label.clone().or_else(|| Some("Silo".to_owned())),
                    headers: sub_headers,
                })
            })
            .collect();
        let selected_sub = plan.selected_tracks.subtitle.and_then(|t| t.index);
        let burn_in_subtitles = plan
            .subtitle
            .inventory
            .iter()
            .filter(|s| s.delivery == "burn_in_only" && !s.unplayable)
            .map(|s| ServerTrack {
                index: s.combined_index,
                label: s
                    .label
                    .clone()
                    .or_else(|| s.language.clone())
                    .unwrap_or_else(|| s.combined_index.to_string()),
                language: s.language.clone(),
                selected: Some(s.combined_index) == selected_sub,
            })
            .collect();
        let now = (self.clock_ms)();
        if let Ok(mut guard) = self.plays.lock() {
            guard.retain(|_, p| {
                now >= p.prepared_at_ms
                    && now.saturating_sub(p.prepared_at_ms) <= SILO_PLAY_EXPIRY_MS
            });
            guard.insert(
                session_id.clone(),
                SiloPlayState {
                    installation_id,
                    timeline_offset_seconds: plan.timeline.timeline_offset_seconds,
                    sequence: AtomicI64::new(0),
                    prepared_at_ms: now,
                },
            );
        }
        let url = resolve_playback_url(&session.connection.address, &plan.stream.url)
            .ok_or_else(|| ServerError::from_failure(ServerFailure::Failed))?;
        let stream_headers = if is_same_origin(&session.connection.address, &url) {
            auth_hdrs
        } else {
            BTreeMap::new()
        };
        Ok(ServerPlaybackSession {
            target: ServerPlaybackTarget {
                item: request.target.item.clone(),
                media_source_id: Some(effective_file.clone()),
            },
            media_source_id: effective_file,
            url,
            headers: stream_headers,
            subtitles,
            play_session_id: Some(session_id),
            play_method: method,
            audio_tracks: Vec::new(),
            burn_in_subtitles,
            transcode_reasons: if method == ServerPlayMethod::DirectPlay {
                Vec::new()
            } else {
                plan.decision_reason.into_iter().collect()
            },
        })
    }

    pub async fn report(
        &self,
        session: &ServerSession,
        playback: &ServerPlaybackSession,
        event: &ServerPlaybackEvent,
    ) -> Result<(), ServerError> {
        let Some(sid) = playback.play_session_id.as_deref() else {
            return Ok(());
        };
        if event.event_type == ServerPlaybackEventType::Start {
            return Ok(());
        }
        let (installation_id, seq, position) = {
            let Ok(guard) = self.plays.lock() else {
                return Ok(());
            };
            let Some(st) = guard.get(sid) else {
                return Ok(());
            };
            let seq = st.sequence.fetch_add(1, Ordering::Relaxed) + 1;
            let pos = (event.position_ms.max(0) as f64) / 1_000.0 + st.timeline_offset_seconds;
            (st.installation_id.clone(), seq, pos)
        };
        let mut headers = auth_headers(session)?;
        headers.extend(self.client.device_headers());
        let path = format!("{SILO_PLAYBACK_PATH}/{}", encode_path_segment(sid));
        if event.event_type == ServerPlaybackEventType::Stop {
            let body = json!({
                "installation_id": installation_id,
                "stop_id": hex::encode(rand::random::<[u8; 16]>()),
                "sequence": seq,
                "position": position,
                "is_paused": true,
            })
            .to_string();
            let mut last_err = None;
            for attempt in 0..SILO_STOP_TRIES {
                match self
                    .client
                    .execute(
                        Method::DELETE,
                        &session.connection.address,
                        &path,
                        &headers,
                        &[],
                        Some(body.clone()),
                    )
                    .await
                {
                    Ok(_) => {
                        if let Ok(mut guard) = self.plays.lock() {
                            guard.remove(sid);
                        }
                        return Ok(());
                    }
                    Err(e) if e.failure == ServerFailure::Unreachable && attempt + 1 < SILO_STOP_TRIES => {
                        last_err = Some(e);
                        tokio::time::sleep(std::time::Duration::from_millis(
                            SILO_STOP_RETRY_MS * (attempt as u64 + 1),
                        ))
                        .await;
                    }
                    Err(e) => {
                        if let Ok(mut guard) = self.plays.lock() {
                            guard.remove(sid);
                        }
                        return Err(e);
                    }
                }
            }
            if let Ok(mut guard) = self.plays.lock() {
                guard.remove(sid);
            }
            return Err(last_err.unwrap_or_else(|| ServerError::from_failure(ServerFailure::Unreachable)));
        }

        let body = json!({
            "installation_id": installation_id,
            "sequence": seq,
            "position": position,
            "is_paused": event.is_paused,
        })
        .to_string();
        let prog_path = format!("{path}/progress");
        self.client
            .execute(
                Method::POST,
                &session.connection.address,
                &prog_path,
                &headers,
                &[],
                Some(body),
            )
            .await?;
        Ok(())
    }

    pub async fn set_played(
        &self,
        session: &ServerSession,
        item_id: &str,
        played: bool,
    ) -> Result<(), ServerError> {
        let headers = auth_headers(session)?;
        let path = format!("{SILO_WATCHED_PATH}/{}", encode_path_segment(item_id));
        let method = if played { Method::POST } else { Method::DELETE };
        self.client
            .execute(method, &session.connection.address, &path, &headers, &[], None)
            .await?;
        Ok(())
    }

    pub async fn download_for_target(
        &self,
        session: &ServerSession,
        target: &ServerPlaybackTarget,
    ) -> Result<ServerDownload, ServerError> {
        let headers = auth_headers(session)?;
        let file_id = match target.media_source_id.clone() {
            Some(id) => id,
            None => self
                .watch_state(session, &target.item.item_id)
                .await?
                .versions
                .into_iter()
                .next()
                .map(|v| v.file_id)
                .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?,
        };
        Ok(ServerDownload {
            url: build_server_url(
                &session.connection.address,
                SILO_DIRECT_DOWNLOAD_PATH,
                &[("file_id", &file_id)],
            )?,
            headers,
            subtitles: Vec::new(),
        })
    }

    async fn watch_state(
        &self,
        session: &ServerSession,
        item_id: &str,
    ) -> Result<WatchStateWire, ServerError> {
        let mut headers = auth_headers(session)?;
        headers.extend(self.client.device_headers());
        let path = format!("{SILO_WATCH_PATH}/{}", encode_path_segment(item_id));
        let (_, body) = self
            .client
            .execute(Method::GET, &session.connection.address, &path, &headers, &[], None)
            .await?;
        serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))
    }

    async fn installation_id(&self, session: &ServerSession) -> Result<String, ServerError> {
        let profile_id = parse_credential(&session.token)?.profile_id;
        let normalized_address = normalize_server_address(&session.connection.address, "")
            .unwrap_or_else(|| session.connection.address.trim().trim_end_matches('/').to_owned());
        let key = (
            session.connection.id.clone(),
            normalized_address,
            session.connection.remote_user_id.clone(),
            profile_id,
        );
        if let Ok(guard) = self.installations.lock()
            && let Some(id) = guard.get(&key)
        {
            return Ok(id.clone());
        }
        let headers = auth_headers(session)?;
        let (_, body) = self
            .client
            .execute(
                Method::GET,
                &session.connection.address,
                SILO_PLAYBACK_CAPABILITIES_PATH,
                &headers,
                &[],
                None,
            )
            .await?;
        let caps: PlaybackCapabilitiesWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let usable = caps.state == "available"
            && caps.allowed
            && caps.protocol_versions.contains(&SILO_PLAYBACK_PROTOCOL)
            && caps.features.iter().any(|f| f == "sequenced_progress_v1");
        let id = caps
            .installation_id
            .filter(|i| usable && !i.trim().is_empty())
            .ok_or_else(|| ServerError::from_failure(ServerFailure::Unsupported))?;
        if let Ok(mut guard) = self.installations.lock() {
            guard.insert(key, id.clone());
        }
        Ok(id)
    }

    async fn ensure_seekable_plan(
        &self,
        session: &ServerSession,
        headers: &BTreeMap<String, String>,
        start_body: &Value,
        session_id: String,
        plan: PlanWire,
    ) -> (String, PlanWire) {
        let mut current = (session_id, plan);
        let mut attempted = Vec::new();
        while !current.1.timeline.can_seek_anywhere
            && current.1.delivery.starts_with("server_remux")
            && !current.1.plan_id.is_empty()
            && !current.1.plan_attempt_key.is_empty()
            && attempted.len() < SILO_MAX_REPLANS
        {
            attempted.push(current.1.plan_attempt_key.clone());
            let replan_id = hex::encode(rand::random::<[u8; 16]>());
            let body = json!({
                "installation_id": start_body.get("installation_id"),
                "protocol_version": SILO_PLAYBACK_PROTOCOL,
                "operation": "failure_recovery",
                "replan_request_id": replan_id,
                "failed_plan_id": current.1.plan_id,
                "plan_attempt_key": current.1.plan_attempt_key,
                "attempted_plan_keys": attempted,
                "attempt_count": attempted.len(),
                "position_seconds": 0,
                "failure": { "classification": "player_failure" },
                "client_capabilities": start_body.get("client_capabilities"),
                "client_playback_context": start_body.get("client_playback_context"),
            });
            let path = format!("{SILO_PLAYBACK_PATH}/{}/replan", encode_path_segment(&current.0));
            let Ok((_, resp)) = self
                .client
                .execute(
                    Method::POST,
                    &session.connection.address,
                    &path,
                    headers,
                    &[],
                    Some(body.to_string()),
                )
                .await
            else {
                break;
            };
            let Ok(next) = serde_json::from_str::<DecisionWire>(&resp) else {
                break;
            };
            let Some(next_plan) = next.plan.filter(|p| next.outcome == "playable" && !p.stream.url.is_empty()) else {
                break;
            };
            let next_sid = next.session_id.filter(|s| !s.is_empty()).unwrap_or(current.0);
            current = (next_sid, next_plan);
        }
        current
    }

    async fn logout(&self, address: &str, access: &str) {
        let mut h = BTreeMap::new();
        h.insert("Authorization".to_owned(), format!("Bearer {access}"));
        if let Err(err) = self
            .client
            .execute(Method::POST, address, SILO_LOGOUT_PATH, &h, &[], None)
            .await
        {
            tracing::warn!(%err, "failed logging out of Silo");
        }
    }

    fn refresh_lock(&self, connection_id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self
            .refresh_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            guard
                .entry(connection_id.to_owned())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn to_tokens(&self, wire: TokenPairWire) -> Result<SiloTokens, ServerError> {
        if wire.access_token.trim().is_empty() || wire.refresh_token.trim().is_empty() {
            return Err(ServerError::from_failure(ServerFailure::Failed));
        }
        let user = wire
            .user
            .ok_or_else(|| ServerError::from_failure(ServerFailure::Failed))?;
        let issued_at = (self.clock_ms)();
        Ok(SiloTokens {
            access: wire.access_token,
            refresh: wire.refresh_token,
            issued_at_ms: issued_at,
            access_expires_at_ms: issued_at.saturating_add(wire.expires_in.saturating_mul(1_000)),
            user_id: user.id,
            user_name: user.username,
            password_change_needed: user.password_change_required,
        })
    }
}

pub fn parse_credential(token: &str) -> Result<SiloCredential, ServerError> {
    serde_json::from_str(token).map_err(|_| ServerError::from_failure(ServerFailure::AuthRequired))
}

/// Computes refresh-token-only cloud sync JSON (strips `access`, `issued_at_ms`, `access_expires_at_ms`).
pub fn token_for_account(token: &str, refresh_token: &str) -> Result<String, ServerError> {
    parse_credential(token)?.to_account_sync_json(refresh_token)
}

fn auth_headers(session: &ServerSession) -> Result<BTreeMap<String, String>, ServerError> {
    let cred = parse_credential(&session.token)?;
    let mut map = BTreeMap::new();
    map.insert("Authorization".to_owned(), format!("Bearer {}", cred.access));
    map.insert("X-Profile-Id".to_owned(), cred.profile_id);
    if let Some(pt) = cred.profile_token {
        map.insert("X-Profile-Token".to_owned(), pt);
    }
    Ok(map)
}

fn build_silo_start_body(
    installation_id: &str,
    file_id: &str,
    profile_id: &str,
    attempt_id: &str,
    direct: bool,
    direct_play_all: bool,
    audio_index: Option<i32>,
    subtitle_index: Option<i32>,
    platform: &str,
) -> Value {
    let video_codecs: Vec<&str> = if direct && direct_play_all {
        vec!["h264", "hevc", "av1", "vp9", "vp8", "mpeg2video", "mpeg4", "vc1"]
    } else if direct {
        vec!["h264", "hevc", "vp8", "vp9", "av1"]
    } else {
        vec!["h264", "hevc"]
    };
    let audio_codecs: Vec<&str> = if direct && direct_play_all {
        vec![
            "aac", "ac3", "eac3", "truehd", "mlp", "dts", "flac", "alac", "opus", "vorbis", "mp3",
            "mp2", "pcm_s16le", "pcm_s24le",
        ]
    } else if direct {
        vec!["aac", "mp3", "ac3", "eac3", "flac", "opus", "vorbis"]
    } else {
        vec!["aac", "ac3", "eac3"]
    };
    let containers: Vec<&str> = if direct && direct_play_all {
        vec![
            "mkv", "matroska", "mp4", "m4v", "mov", "webm", "avi", "ts", "mpegts", "m2ts", "wmv",
            "asf", "flv", "ogg",
        ]
    } else if direct {
        vec!["mp4", "m4v", "mkv", "matroska", "webm", "mov"]
    } else {
        vec!["m3u8", "hls", "ts", "mp4"]
    };
    let mut obj = json!({
        "installation_id": installation_id,
        "protocol_version": SILO_PLAYBACK_PROTOCOL,
        "client_features": ["playback_plan_v3", "direct_stream_resume_v1"],
        "file_id": file_id,
        "profile_id": profile_id,
        "playback_attempt_id": attempt_id,
        "quality_preference": "auto",
        "subtitle_fidelity_preference": if direct { "preserve" } else { "compatible" },
        "start_position": 0,
        "client_capabilities": {
            "video_evidence": "exact",
            "audio_evidence": "exact",
            "codecs_video": video_codecs,
            "codecs_audio": audio_codecs,
            "containers": containers,
            "max_resolution": "2160p",
            "hdr": direct,
        },
        "client_playback_context": {
            "protocol_version": SILO_PLAYBACK_PROTOCOL,
            "form_factor": "desktop",
            "app_version": AppVersionPolicy::VERSION_NAME,
            "device": { "platform": platform },
            "deliveries": {
                "original_http": {
                    "enabled": direct,
                    "supported_on_device": direct,
                    "containers": containers,
                    "video_codecs": video_codecs,
                    "audio_decode_codecs": audio_codecs,
                },
                "hls": {
                    "enabled": true,
                    "supported_on_device": true,
                    "containers": ["m3u8", "hls", "ts", "mp4"],
                    "video_codecs": ["h264", "hevc"],
                    "audio_decode_codecs": ["aac", "ac3", "eac3"],
                }
            }
        }
    });
    if let Some(a) = audio_index {
        obj["audio_track_index"] = json!(a);
    }
    if let Some(s) = subtitle_index {
        obj["subtitle_track_index"] = json!(s);
    }
    obj
}

fn resolve_playback_url(base_url: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(trimmed.to_owned())
    } else if trimmed.starts_with('/') {
        Some(format!("{}{trimmed}", base_url.trim_end_matches('/')))
    } else {
        None
    }
}

fn map_title(conn_id: &str, item: &CatalogItemWire) -> Option<ServerTitle> {
    let kind = silo_kind(&item.item_type)?;
    Some(ServerTitle {
        id: encode_server_id(conn_id, &item.content_id),
        content_type: kind.content_type().to_owned(),
        name: item.title.clone(),
        year: item.year,
        poster_url: item.poster_url.clone(),
        backdrop_url: item.backdrop_url.clone(),
        overview: item.overview.clone(),
        external_ids: item.external_ids(),
    })
}

fn silo_library_kind(raw: &str) -> Option<ServerMediaKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "movies" | "movie" => Some(ServerMediaKind::Movie),
        "series" | "shows" | "tv" | "tvshows" => Some(ServerMediaKind::Series),
        "mixed" | "video" => Some(ServerMediaKind::Mixed),
        _ => None,
    }
}

fn silo_kind(raw: &str) -> Option<ServerMediaKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "movie" => Some(ServerMediaKind::Movie),
        "series" | "show" => Some(ServerMediaKind::Series),
        _ => None,
    }
}

static SILO_W_X_H_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^0-9])(\d{3,5})\s*[x×]\s*(\d{3,5})(?:$|[^0-9])").unwrap());
static SILO_HEIGHT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(\d{3,4})[pi](?:$|[^a-z0-9])").unwrap());
static SILO_RES_8K_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])8k(?:$|[^a-z0-9])").unwrap());
static SILO_RES_4K_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(?:4k|uhd)(?:$|[^a-z0-9])").unwrap());
static SILO_RES_2K_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(?:2k|qhd)(?:$|[^a-z0-9])").unwrap());
static SILO_RES_FHD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(?:fhd|full[ ._-]?hd)(?:$|[^a-z0-9])").unwrap());
static SILO_RES_HD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])hd(?:$|[^a-z0-9])").unwrap());
static SILO_RES_SD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])sd(?:$|[^a-z0-9])").unwrap());

fn parse_resolution_label(label: &str) -> Option<i32> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(caps) = SILO_W_X_H_RE.captures(trimmed)
        && let (Ok(w), Ok(h)) = (caps[1].parse::<i32>(), caps[2].parse::<i32>())
    {
        return ServerMediaFacts::lines_from_dims(Some(w), Some(h));
    }
    if let Some(caps) = SILO_HEIGHT_RE.captures(trimmed)
        && let Ok(h) = caps[1].parse::<i32>()
        && h > 0
    {
        return Some(h);
    }
    if SILO_RES_8K_RE.is_match(trimmed) {
        Some(4320)
    } else if SILO_RES_4K_RE.is_match(trimmed) {
        Some(2160)
    } else if SILO_RES_2K_RE.is_match(trimmed) {
        Some(1440)
    } else if SILO_RES_FHD_RE.is_match(trimmed) {
        Some(1080)
    } else if SILO_RES_HD_RE.is_match(trimmed) {
        Some(720)
    } else if SILO_RES_SD_RE.is_match(trimmed) {
        Some(480)
    } else if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        trimmed.parse::<i32>().ok().filter(|&h| h > 0)
    } else {
        None
    }
}

#[derive(Debug, Deserialize)]
struct ProblemWire {
    #[serde(rename = "type")]
    problem_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SystemInfoWire {
    #[serde(default)]
    api_major: i32,
}

#[derive(Debug, Deserialize)]
struct IdentityWire {
    #[serde(default)]
    server_id: String,
}

#[derive(Debug, Deserialize)]
struct DeviceStartWire {
    #[serde(default)]
    device_code: String,
    #[serde(default)]
    user_code: String,
    #[serde(default)]
    verification_uri: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    interval: i64,
}

#[derive(Debug, Deserialize)]
struct DevicePollWire {
    #[serde(default)]
    status: String,
    poll_after: Option<i64>,
    tokens: Option<TokenPairWire>,
}

#[derive(Debug, Deserialize)]
struct TokenPairWire {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
    user: Option<SiloUserWire>,
}

#[derive(Debug, Deserialize)]
struct SiloUserWire {
    #[serde(default)]
    id: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password_change_required: bool,
}

#[derive(Debug, Deserialize)]
struct ProfilesWire {
    #[serde(default)]
    items: Vec<ProfileWire>,
}

#[derive(Debug, Deserialize)]
struct ProfileWire {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    has_pin: bool,
    #[serde(default)]
    is_child: bool,
    #[serde(default)]
    is_primary: bool,
}

#[derive(Debug, Deserialize)]
struct PinVerifyWire {
    #[serde(default)]
    valid: bool,
    profile_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserLibrariesWire {
    #[serde(default)]
    items: Vec<UserLibraryWire>,
}

#[derive(Debug, Deserialize)]
struct UserLibraryWire {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    lib_type: String,
    #[serde(default)]
    sort_order: i32,
}

#[derive(Debug, Deserialize)]
struct CatalogPageWire {
    #[serde(default)]
    items: Vec<CatalogItemWire>,
    total: Option<usize>,
    #[serde(default)]
    total_exact: bool,
}

#[derive(Debug, Deserialize)]
struct CatalogItemWire {
    #[serde(default)]
    content_id: String,
    #[serde(rename = "type", default)]
    item_type: String,
    #[serde(default)]
    title: String,
    year: Option<i32>,
    overview: Option<String>,
    poster_url: Option<String>,
    backdrop_url: Option<String>,
    imdb_id: Option<String>,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
}

impl CatalogItemWire {
    fn external_ids(&self) -> ExternalIds {
        ExternalIds {
            imdb: self.imdb_id.clone(),
            tmdb: self.tmdb_id,
            tvdb: self.tvdb_id,
            ..ExternalIds::default()
        }
    }
}

#[derive(Debug, Deserialize)]
struct SeasonsWire {
    #[serde(default)]
    items: Vec<SeasonWire>,
}

#[derive(Debug, Deserialize)]
struct SeasonWire {
    #[serde(default)]
    season_number: i32,
}

#[derive(Debug, Deserialize)]
struct EpisodesWire {
    #[serde(default)]
    items: Vec<EpisodeWire>,
}

#[derive(Debug, Deserialize)]
struct EpisodeWire {
    #[serde(default)]
    content_id: String,
    #[serde(default)]
    episode_number: i32,
    title: Option<String>,
    overview: Option<String>,
    air_date: Option<String>,
    position_seconds: Option<f64>,
    duration_seconds: Option<i64>,
    #[serde(default)]
    watched: bool,
}

#[derive(Debug, Deserialize)]
struct WatchStateWire {
    #[serde(default)]
    versions: Vec<WatchVersionWire>,
    user_data: Option<WatchUserDataWire>,
}

#[derive(Debug, Deserialize)]
struct WatchUserDataWire {
    last_file_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WatchVersionWire {
    #[serde(default)]
    file_id: String,
    #[serde(default)]
    resolution: String,
    #[serde(default)]
    codec_video: String,
    #[serde(default)]
    container: String,
    file_size: Option<i64>,
    bitrate: Option<i64>,
    file_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PlaybackCapabilitiesWire {
    installation_id: Option<String>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    allowed: bool,
    #[serde(default)]
    protocol_versions: Vec<i32>,
    #[serde(default)]
    features: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DecisionWire {
    #[serde(default)]
    outcome: String,
    session_id: Option<String>,
    terminal: Option<TerminalWire>,
    #[serde(rename = "playback_plan")]
    plan: Option<PlanWire>,
}

#[derive(Debug, Deserialize)]
struct TerminalWire {
    #[serde(default)]
    reason: String,
}

#[derive(Debug, Deserialize)]
struct PlanWire {
    #[serde(default)]
    plan_id: String,
    #[serde(default)]
    plan_attempt_key: String,
    #[serde(default)]
    delivery: String,
    #[serde(default)]
    stream: PlanStreamWire,
    #[serde(default)]
    timeline: PlanTimelineWire,
    #[serde(default)]
    selected_tracks: PlanSelectedTracksWire,
    #[serde(default)]
    subtitle: PlanSubtitleWire,
    decision_reason: Option<String>,
    effective_media_file_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct PlanStreamWire {
    #[serde(default)]
    url: String,
}

#[derive(Debug, Default, Deserialize)]
struct PlanTimelineWire {
    #[serde(default)]
    timeline_offset_seconds: f64,
    #[serde(default = "default_true")]
    can_seek_anywhere: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
struct PlanSelectedTracksWire {
    subtitle: Option<PlanTrackIdWire>,
}

#[derive(Debug, Deserialize)]
struct PlanTrackIdWire {
    index: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
struct PlanSubtitleWire {
    #[serde(default)]
    inventory: Vec<PlanSubtitleEntryWire>,
}

#[derive(Debug, Deserialize)]
struct PlanSubtitleEntryWire {
    #[serde(default)]
    combined_index: i32,
    #[serde(default)]
    source: String,
    language: Option<String>,
    label: Option<String>,
    #[serde(default)]
    delivery: String,
    url: Option<String>,
    #[serde(default)]
    unplayable: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::servers::models::ServerConnection;
    use nuvio_core::{AppError, AppPaths, AppStorage, MasterKeyProvider};
    use std::sync::atomic::AtomicU64;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct MemKeyProvider;

    impl MasterKeyProvider for MemKeyProvider {
        fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
            Ok(Some([0x33u8; 32]))
        }
        fn set_key(&self, _key: &[u8; 32]) -> Result<(), AppError> {
            Ok(())
        }
        fn delete_key(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    fn make_session(conn_id: &str, addr: &str, user_id: &str, profile_id: &str) -> ServerSession {
        let cred = SiloCredential {
            access: "acc".to_owned(),
            refresh: String::new(),
            issued_at_ms: 1_000,
            access_expires_at_ms: 100_000,
            profile_id: profile_id.to_owned(),
            profile_token: None,
            sign_in_id: "sid".to_owned(),
            synced_at_ms: 1_000,
        };
        ServerSession {
            connection: ServerConnection {
                id: conn_id.to_owned(),
                provider_id: SILO_ID.to_owned(),
                name: "Silo".to_owned(),
                address: addr.to_owned(),
                remote_server_id: "srv".to_owned(),
                remote_user_id: user_id.to_owned(),
                user_name: "User".to_owned(),
                credential_ref: String::new(),
                libraries: Vec::new(),
                enabled: true,
                use_catalog_metadata: false,
                import_watch_state: false,
            },
            token: serde_json::to_string(&cred).unwrap(),
            refresh_token: Some("ref".to_owned()),
        }
    }

    #[test]
    fn parse_resolution_label_and_renewal_due_handle_edge_cases() {
        assert_eq!(parse_resolution_label("1920x1080"), Some(1080));
        assert_eq!(parse_resolution_label("3840×1600"), Some(2160));
        assert_eq!(parse_resolution_label("1080p HEVC"), Some(1080));
        assert_eq!(parse_resolution_label("720i"), Some(720));
        assert_eq!(parse_resolution_label("8K"), Some(4320));
        assert_eq!(parse_resolution_label("4K HDR"), Some(2160));
        assert_eq!(parse_resolution_label("UHD"), Some(2160));
        assert_eq!(parse_resolution_label("QHD"), Some(1440));
        assert_eq!(parse_resolution_label("2K"), Some(1440));
        assert_eq!(parse_resolution_label("Full HD"), Some(1080));
        assert_eq!(parse_resolution_label("FHD"), Some(1080));
        assert_eq!(parse_resolution_label("HD"), Some(720));
        assert_eq!(parse_resolution_label("SD"), Some(480));
        assert_eq!(parse_resolution_label("h264"), None);
        assert_eq!(parse_resolution_label(""), None);

        let cred = SiloCredential {
            access: "a".to_owned(),
            refresh: String::new(),
            issued_at_ms: 100_000,
            access_expires_at_ms: 300_000,
            profile_id: "p1".to_owned(),
            profile_token: None,
            sign_in_id: "s".to_owned(),
            synced_at_ms: 100_000,
        };
        assert!(!cred.renewal_due(150_000));
        assert!(cred.renewal_due(200_000));
        // Backward clock skew before issued_at_ms forces renewal without overflow.
        assert!(cred.renewal_due(50_000));
        assert!(cred.renewal_due(i64::MIN));
    }

    #[tokio::test]
    async fn ensure_fresh_session_returns_not_found_when_deleted_from_store() {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("nuvio_silo_store_{}_{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = AppPaths::from_roots(root.join("data"), root.join("cache"), None);
        let storage = Arc::new(AppStorage::open_with_key_provider(paths, Arc::new(MemKeyProvider)).unwrap());
        let store = ServerStore::new(storage);
        nuvio_core::ensure_rustls_ring_provider();
        let provider = SiloProvider::with_http_client("dev", reqwest::Client::builder().no_proxy().build().unwrap());
        let session = make_session("deleted-conn", "http://127.0.0.1:9", "u1", "p1");
        let err = provider
            .ensure_fresh_session(&store, 1, &session)
            .await
            .unwrap_err();
        assert_eq!(err.failure, ServerFailure::NotFound);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn installation_id_cache_keys_by_connection_address_user_and_profile_and_plays_prune() {
        let install_seq = Arc::new(AtomicI64::new(0));
        let install_seq_srv = Arc::clone(&install_seq);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let Ok(n) = sock.read(&mut buf).await else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let body = if first.starts_with("GET /api/v2/playback/capabilities") {
                    let n = install_seq_srv.fetch_add(1, Ordering::SeqCst) + 1;
                    format!(
                        r#"{{"installation_id":"inst-{n}","state":"available","allowed":true,"protocol_versions":[3],"features":["sequenced_progress_v1"]}}"#
                    )
                } else if first.starts_with("GET /api/v2/watch/") {
                    r#"{"versions":[{"file_id":"f1","resolution":"1080p","codec_video":"h264","container":"mkv"}]}"#.to_owned()
                } else if first.starts_with("POST /api/v2/playback/start") {
                    r#"{"outcome":"playable","session_id":"s-new","playback_plan":{"plan_id":"pl1","plan_attempt_key":"k1","delivery":"original_http","stream":{"url":"/stream.mkv"},"timeline":{"timeline_offset_seconds":0,"can_seek_anywhere":true},"selected_tracks":{},"subtitle":{"inventory":[]}}}"#.to_owned()
                } else {
                    "{}".to_owned()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let clock = Arc::new(AtomicI64::new(10_000_000));
        let clock_ref = Arc::clone(&clock);
        nuvio_core::ensure_rustls_ring_provider();
        let client = SiloClient::with_client("dev", reqwest::Client::builder().no_proxy().build().unwrap());
        let provider = SiloProvider::with_client_and_clock(
            client,
            Arc::new(move || clock_ref.load(Ordering::Relaxed)),
        );
        let base = format!("http://{addr}");
        let s1 = make_session("c1", &base, "u1", "p1");
        let s1_trailing = make_session("c1", &format!("{base}/"), "u1", "p1");
        let s_other_profile = make_session("c1", &base, "u1", "p2");
        let s_other_user = make_session("c1", &base, "u2", "p1");
        let s_other_conn = make_session("c2", &base, "u1", "p1");

        assert_eq!(provider.installation_id(&s1).await.unwrap(), "inst-1");
        assert_eq!(provider.installation_id(&s1_trailing).await.unwrap(), "inst-1");
        assert_eq!(provider.installation_id(&s_other_profile).await.unwrap(), "inst-2");
        assert_eq!(provider.installation_id(&s_other_user).await.unwrap(), "inst-3");
        assert_eq!(provider.installation_id(&s_other_conn).await.unwrap(), "inst-4");

        let now = clock.load(Ordering::Relaxed);
        {
            let mut guard = provider.plays.lock().unwrap();
            guard.insert(
                "expired".to_owned(),
                SiloPlayState {
                    installation_id: "i".to_owned(),
                    timeline_offset_seconds: 0.0,
                    sequence: AtomicI64::new(0),
                    prepared_at_ms: now - SILO_PLAY_EXPIRY_MS - 1,
                },
            );
            guard.insert(
                "future-skew".to_owned(),
                SiloPlayState {
                    installation_id: "i".to_owned(),
                    timeline_offset_seconds: 0.0,
                    sequence: AtomicI64::new(0),
                    prepared_at_ms: now + 60_000,
                },
            );
        }
        let _ = provider
            .prepare_playback(
                &s1,
                &ServerPlaybackRequest {
                    target: ServerPlaybackTarget {
                        item: crate::servers::models::ServerItemRef {
                            connection_id: "c1".to_owned(),
                            item_id: "m1".to_owned(),
                        },
                        media_source_id: Some("f1".to_owned()),
                    },
                    capabilities: crate::servers::models::ServerPlayerCapabilities::default(),
                    audio_stream_index: None,
                    subtitle_stream_index: None,
                },
            )
            .await
            .unwrap();
        let plays = provider.plays.lock().unwrap();
        assert!(!plays.contains_key("expired"));
        assert!(!plays.contains_key("future-skew"));
        assert!(plays.contains_key("s-new"));
        srv.abort();
    }
}
