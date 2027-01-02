//! MDBList OAuth Device Flow strictly pinned to `https://mdblist.com:443` verification URLs.

use std::sync::Arc;

use nuvio_core::{AppError, SecretVault};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use url::Url;

use crate::mdblist::http::{MdbListHttpClient, MdbListHttpRequest, MdbListHttpResponse};
use crate::mdblist::settings::{MdbListAuthScope, mdblist_auth_vault_key};

pub const PROACTIVE_REFRESH_MARGIN_MS: i64 = 60_000;
pub const MAX_POLL_INTERVAL_SECONDS: u64 = 3_600;
pub const SLOW_DOWN_INCREMENT_SECONDS: u64 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListUser {
    #[serde(rename = "user_id")]
    pub id: Option<i64>,
    pub username: Option<String>,
    #[serde(default)]
    pub is_supporter: bool,
    pub rate_limit: Option<i32>,
    pub rate_limit_remaining: Option<i32>,
    pub rate_limit_reset: Option<i64>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_epoch_ms: i64,
}

impl std::fmt::Debug for MdbListTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MdbListTokens")
            .field("expires_at_epoch_ms", &self.expires_at_epoch_ms)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListDeviceSession {
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub expires_at_epoch_ms: i64,
    pub interval_seconds: u64,
    pub next_poll_at_epoch_ms: i64,
}

impl std::fmt::Debug for MdbListDeviceSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MdbListDeviceSession")
            .field("expires_at_epoch_ms", &self.expires_at_epoch_ms)
            .field("interval_seconds", &self.interval_seconds)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdbListDevicePollResult {
    Pending,
    Authorized,
    Expired,
    Denied,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct MdbListStoredAuth {
    pub tokens: Option<MdbListTokens>,
    pub user: Option<MdbListUser>,
    pub session: Option<MdbListDeviceSession>,
    pub device_code: Option<String>,
}

impl std::fmt::Debug for MdbListStoredAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MdbListStoredAuth([REDACTED])")
    }
}

#[derive(Debug, Deserialize)]
struct MdbListDeviceResponse {
    device_code: Option<String>,
    user_code: Option<String>,
    verification_uri: Option<String>,
    verification_uri_complete: Option<String>,
    expires_in: Option<i64>,
    #[serde(default = "default_interval")]
    interval: i64,
}

fn default_interval() -> i64 {
    5
}

#[derive(Debug, Deserialize)]
struct MdbListTokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
}

/// Strictly validates MDBList OAuth verification URLs:
/// `https` scheme, exact host `mdblist.com`, default HTTPS port `443`, no userinfo.
pub fn validate_verification_url(raw: &str) -> Result<Url, AppError> {
    let url = Url::parse(raw.trim())
        .map_err(|_| AppError::Auth("invalid MDBList verification URL".to_owned()))?;
    if url.scheme() != "https" {
        return Err(AppError::Auth(
            "MDBList verification URL must use https scheme".to_owned(),
        ));
    }
    if url.host_str() != Some("mdblist.com") {
        return Err(AppError::Auth(
            "MDBList verification URL host must be mdblist.com".to_owned(),
        ));
    }
    if url.port_or_known_default() != Some(443) {
        return Err(AppError::Auth(
            "MDBList verification URL port must be 443".to_owned(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::Auth(
            "MDBList verification URL must not include userinfo".to_owned(),
        ));
    }
    Ok(url)
}

pub fn load_stored_auth(vault: &SecretVault, profile_index: i64) -> Result<MdbListStoredAuth, AppError> {
    let Some(raw) = vault.get_secret(&mdblist_auth_vault_key(profile_index))? else {
        return Ok(MdbListStoredAuth::default());
    };
    serde_json::from_str::<MdbListStoredAuth>(&raw).map_err(AppError::Serialization)
}

pub fn save_stored_auth(
    vault: &SecretVault,
    profile_index: i64,
    stored: &MdbListStoredAuth,
) -> Result<(), AppError> {
    let key = mdblist_auth_vault_key(profile_index);
    let json = serde_json::to_string(stored)?;
    vault.set_secret(&key, &json)
}

pub fn clear_stored_auth(vault: &SecretVault, profile_index: i64) -> Result<(), AppError> {
    vault.delete_secret(&mdblist_auth_vault_key(profile_index))
}

pub struct MdbListAuthClient {
    http: Arc<MdbListHttpClient>,
    client_id: String,
    vault: Option<Arc<SecretVault>>,
    refresh_mutex: Mutex<()>,
    device_mutex: Mutex<()>,
}

impl MdbListAuthClient {
    pub fn new(
        http: Arc<MdbListHttpClient>,
        client_id: impl Into<String>,
        vault: Option<Arc<SecretVault>>,
    ) -> Self {
        Self {
            http,
            client_id: client_id.into().trim().to_owned(),
            vault,
            refresh_mutex: Mutex::new(()),
            device_mutex: Mutex::new(()),
        }
    }

    pub fn has_client_id(&self) -> bool {
        !self.client_id.is_empty()
    }

    pub fn load(&self, profile_id: i64) -> Result<MdbListStoredAuth, AppError> {
        let Some(ref vault) = self.vault else {
            return Ok(MdbListStoredAuth::default());
        };
        load_stored_auth(vault, profile_id)
    }

    pub fn save(&self, profile_id: i64, stored: &MdbListStoredAuth) -> Result<(), AppError> {
        if let Some(ref vault) = self.vault {
            save_stored_auth(vault, profile_id, stored)?;
        }
        Ok(())
    }

    pub fn clear(&self, profile_id: i64) -> Result<(), AppError> {
        if let Some(ref vault) = self.vault {
            clear_stored_auth(vault, profile_id)?;
        }
        Ok(())
    }

    pub(crate) async fn load_async(&self, profile_id: i64) -> Result<MdbListStoredAuth, AppError> {
        let Some(vault) = self.vault.clone() else {
            return Ok(MdbListStoredAuth::default());
        };
        tokio::task::spawn_blocking(move || load_stored_auth(&vault, profile_id))
            .await
            .map_err(|e| AppError::Platform(format!("MDBList vault load task failed: {e}")))?
    }

    pub(crate) async fn save_async(
        &self,
        profile_id: i64,
        stored: MdbListStoredAuth,
    ) -> Result<(), AppError> {
        let Some(vault) = self.vault.clone() else {
            return Ok(());
        };
        tokio::task::spawn_blocking(move || save_stored_auth(&vault, profile_id, &stored))
            .await
            .map_err(|e| AppError::Platform(format!("MDBList vault save task failed: {e}")))?
    }

    pub(crate) async fn clear_async(&self, profile_id: i64) -> Result<(), AppError> {
        let Some(vault) = self.vault.clone() else {
            return Ok(());
        };
        tokio::task::spawn_blocking(move || clear_stored_auth(&vault, profile_id))
            .await
            .map_err(|e| AppError::Platform(format!("MDBList vault clear task failed: {e}")))?
    }

    pub async fn clear_if_token_matches_async(
        &self,
        profile_id: i64,
        expected_access_token: &str,
    ) -> Result<bool, AppError> {
        let _guard = self.refresh_mutex.lock().await;
        let stored = self.load_async(profile_id).await?;
        let matches = stored
            .tokens
            .as_ref()
            .is_some_and(|t| t.access_token == expected_access_token);
        if matches {
            self.clear_async(profile_id).await?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) async fn limit_key_async(&self, scope: MdbListAuthScope) -> String {
        if let Ok(stored) = self.load_async(scope.profile_id).await {
            if let Some(id) = stored.user.and_then(|u| u.id) {
                return format!("user:{id}");
            }
        }
        format!("profile:{}:{}", scope.profile_id, scope.generation)
    }

    pub async fn start_device_authorization(
        &self,
        scope: MdbListAuthScope,
    ) -> Result<MdbListDeviceSession, AppError> {
        let _guard = self.device_mutex.lock().await;
        if self.client_id.is_empty() {
            return Err(AppError::Auth("MDBList OAuth client_id is missing".to_owned()));
        }

        let response = self
            .oauth_post(
                "/oauth/device-authorization/",
                vec![("scope".to_owned(), "write".to_owned())],
                scope,
            )
            .await?;
        if !(200..=299).contains(&response.status) {
            return Err(AppError::Http {
                status: response.status,
                message: response
                    .error_code()
                    .unwrap_or_else(|| "device authorization failed".to_owned()),
            });
        }

        let payload: MdbListDeviceResponse = serde_json::from_str(&response.body)?;
        let device_code = payload
            .device_code
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::Auth("missing device_code in MDBList response".to_owned()))?;
        let user_code = payload
            .user_code
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::Auth("missing user_code in MDBList response".to_owned()))?;
        let verification_uri = payload
            .verification_uri
            .as_deref()
            .ok_or_else(|| AppError::Auth("missing verification_uri in MDBList response".to_owned()))
            .and_then(validate_verification_url)?;
        let complete_uri = match payload.verification_uri_complete.as_deref() {
            Some(raw) => validate_verification_url(raw)?,
            None => {
                let mut built = verification_uri.clone();
                built.query_pairs_mut().append_pair("user_code", &user_code);
                built
            }
        };
        if !(1..=MAX_POLL_INTERVAL_SECONDS as i64).contains(&payload.interval) {
            return Err(AppError::Auth("invalid polling interval from MDBList".to_owned()));
        }
        let interval = payload.interval as u64;
        let now = self.http.now_epoch_ms();
        let expires_at = expires_at_ms(payload.expires_in, now)?;
        let session = MdbListDeviceSession {
            user_code,
            verification_uri: verification_uri.to_string(),
            verification_uri_complete: complete_uri.to_string(),
            expires_at_epoch_ms: expires_at,
            interval_seconds: interval,
            next_poll_at_epoch_ms: now.saturating_add(interval.saturating_mul(1_000) as i64),
        };

        let mut stored = self.load_async(scope.profile_id).await?;
        stored.session = Some(session.clone());
        stored.device_code = Some(device_code);
        self.save_async(scope.profile_id, stored).await?;
        Ok(session)
    }

    pub async fn poll_device_authorization(
        &self,
        scope: MdbListAuthScope,
    ) -> Result<MdbListDevicePollResult, AppError> {
        let guard = self.device_mutex.lock().await;
        let mut stored = self.load_async(scope.profile_id).await?;
        let Some(mut session) = stored.session.clone() else {
            return Err(AppError::Auth("no active MDBList device session".to_owned()));
        };
        let now = self.http.now_epoch_ms();
        if now >= session.expires_at_epoch_ms {
            stored.session = None;
            stored.device_code = None;
            self.save_async(scope.profile_id, stored).await?;
            return Ok(MdbListDevicePollResult::Expired);
        }
        if now < session.next_poll_at_epoch_ms {
            return Ok(MdbListDevicePollResult::Pending);
        }
        let Some(device_code) = stored.device_code.clone() else {
            return Err(AppError::Auth("missing MDBList device code".to_owned()));
        };

        let bounded_interval = session.interval_seconds.min(MAX_POLL_INTERVAL_SECONDS);
        session.next_poll_at_epoch_ms =
            now.saturating_add(bounded_interval.saturating_mul(1_000) as i64);
        stored.session = Some(session.clone());
        self.save_async(scope.profile_id, stored.clone()).await?;

        let response = self
            .oauth_post(
                "/oauth/token/",
                vec![
                    (
                        "grant_type".to_owned(),
                        "urn:ietf:params:oauth:grant-type:device_code".to_owned(),
                    ),
                    ("device_code".to_owned(), device_code),
                    ("scope".to_owned(), "write".to_owned()),
                ],
                scope,
            )
            .await?;

        if (200..=299).contains(&response.status) {
            let tokens = parse_tokens(&response.body, None, self.http.now_epoch_ms())?;
            let access_token = tokens.access_token.clone();
            stored.tokens = Some(tokens);
            stored.user = None;
            stored.session = None;
            stored.device_code = None;
            self.save_async(scope.profile_id, stored).await?;
            drop(guard);
            if let Err(err) = self.fetch_user_with_token(scope, &access_token).await {
                tracing::debug!(
                    %err,
                    profile_id = scope.profile_id,
                    "MDBList /user fetch after device auth failed"
                );
            }
            return Ok(MdbListDevicePollResult::Authorized);
        }

        match response.error_code().as_deref() {
            Some("authorization_pending") => Ok(MdbListDevicePollResult::Pending),
            Some("slow_down") => {
                let next_interval = bounded_interval
                    .saturating_add(SLOW_DOWN_INCREMENT_SECONDS)
                    .min(MAX_POLL_INTERVAL_SECONDS);
                session.interval_seconds = next_interval;
                session.next_poll_at_epoch_ms = self
                    .http
                    .now_epoch_ms()
                    .saturating_add(next_interval.saturating_mul(1_000) as i64);
                stored.session = Some(session);
                self.save_async(scope.profile_id, stored).await?;
                Ok(MdbListDevicePollResult::Pending)
            }
            Some("access_denied") => {
                stored.session = None;
                stored.device_code = None;
                self.save_async(scope.profile_id, stored).await?;
                Ok(MdbListDevicePollResult::Denied)
            }
            Some("expired_token") => {
                stored.session = None;
                stored.device_code = None;
                self.save_async(scope.profile_id, stored).await?;
                Ok(MdbListDevicePollResult::Expired)
            }
            other => Err(AppError::Http {
                status: response.status,
                message: other.unwrap_or("token polling failed").to_owned(),
            }),
        }
    }

    /// Fetches the authenticated MDBList user (`GET /user`), persists it into
    /// `MdbListStoredAuth`, and associates the HTTP rate-limit bucket with `user:{user_id}`.
    pub async fn fetch_user(&self, scope: MdbListAuthScope) -> Result<MdbListUser, AppError> {
        let mut tokens = self.authorization(scope, None).await?;
        for attempt in 0..2 {
            let prev_key = self.limit_key_async(scope).await;
            let req = MdbListHttpRequest::get("/user", prev_key.clone())
                .with_bearer(tokens.access_token.clone())
                .with_retry_safe(true);
            let resp = self.http.execute(&req).await?;
            if resp.status == 401 {
                if attempt == 1 {
                    let _ = self
                        .clear_if_token_matches_async(scope.profile_id, &tokens.access_token)
                        .await;
                    return Err(AppError::Auth("MDBList authorization revoked".to_owned()));
                }
                tokens = self
                    .authorization(scope, Some(&tokens.access_token))
                    .await?;
                continue;
            }
            if !(200..=299).contains(&resp.status) {
                return Err(AppError::Http {
                    status: resp.status,
                    message: resp
                        .error_code()
                        .unwrap_or_else(|| "MDBList request failed on /user".to_owned()),
                });
            }
            return self.persist_user_response(scope, &prev_key, &resp.body).await;
        }
        Err(AppError::Auth("MDBList authorization revoked".to_owned()))
    }

    async fn fetch_user_with_token(
        &self,
        scope: MdbListAuthScope,
        access_token: &str,
    ) -> Result<MdbListUser, AppError> {
        let prev_key = self.limit_key_async(scope).await;
        let req = MdbListHttpRequest::get("/user", prev_key.clone())
            .with_bearer(access_token)
            .with_retry_safe(true);
        let resp = self.http.execute(&req).await?;
        if !(200..=299).contains(&resp.status) {
            return Err(AppError::Http {
                status: resp.status,
                message: resp
                    .error_code()
                    .unwrap_or_else(|| "MDBList request failed on /user".to_owned()),
            });
        }
        self.persist_user_response(scope, &prev_key, &resp.body).await
    }

    async fn persist_user_response(
        &self,
        scope: MdbListAuthScope,
        prev_key: &str,
        body: &str,
    ) -> Result<MdbListUser, AppError> {
        let user: MdbListUser = serde_json::from_str(body)?;
        let user_id = user
            .id
            .filter(|&id| id > 0)
            .ok_or_else(|| AppError::Auth("MDBList /user missing valid user_id".to_owned()))?;
        let mut stored = self.load_async(scope.profile_id).await?;
        stored.user = Some(user.clone());
        self.save_async(scope.profile_id, stored).await?;
        self.http
            .associate_account_limit(prev_key, &format!("user:{user_id}"));
        Ok(user)
    }

    /// Returns a valid access token, proactively refreshing when `<= 60_000ms` remain,
    /// or reactively refreshing when `rejected_access_token` matches the stored token.
    pub async fn authorization(
        &self,
        scope: MdbListAuthScope,
        rejected_access_token: Option<&str>,
    ) -> Result<MdbListTokens, AppError> {
        let _guard = self.refresh_mutex.lock().await;
        let mut stored = self.load_async(scope.profile_id).await?;
        let Some(current) = stored.tokens.clone() else {
            return Err(AppError::Auth("MDBList authorization revoked".to_owned()));
        };

        if let Some(rejected) = rejected_access_token {
            if current.access_token != rejected {
                return Ok(current);
            }
        } else if current
            .expires_at_epoch_ms
            .saturating_sub(self.http.now_epoch_ms())
            > PROACTIVE_REFRESH_MARGIN_MS
        {
            return Ok(current);
        }

        let response = self
            .oauth_post(
                "/oauth/token/",
                vec![
                    ("grant_type".to_owned(), "refresh_token".to_owned()),
                    ("refresh_token".to_owned(), current.refresh_token.clone()),
                ],
                scope,
            )
            .await?;

        if !(200..=299).contains(&response.status) {
            let code = response.error_code();
            if matches!(code.as_deref(), Some("invalid_grant") | Some("invalid_token")) {
                stored.tokens = None;
                self.save_async(scope.profile_id, stored).await?;
                return Err(AppError::Auth("MDBList authorization revoked".to_owned()));
            }
            return Err(AppError::Http {
                status: response.status,
                message: code.unwrap_or_else(|| "token refresh failed".to_owned()),
            });
        }

        let tokens = parse_tokens(
            &response.body,
            Some(&current.refresh_token),
            self.http.now_epoch_ms(),
        )?;
        stored.tokens = Some(tokens.clone());
        self.save_async(scope.profile_id, stored).await?;
        Ok(tokens)
    }

    pub async fn revoke(&self, scope: MdbListAuthScope) -> Result<bool, AppError> {
        let stored = self.load_async(scope.profile_id).await?;
        self.clear_async(scope.profile_id).await?;
        let Some(tokens) = stored.tokens else {
            return Ok(true);
        };
        let req = MdbListHttpRequest::post_form(
            "/oauth/revoke_token/",
            vec![
                ("client_id".to_owned(), self.client_id.clone()),
                ("token".to_owned(), tokens.refresh_token),
                ("token_type_hint".to_owned(), "refresh_token".to_owned()),
            ],
            format!("oauth:{}", scope.profile_id),
        );
        match self.http.execute(&req).await {
            Ok(resp) => Ok((200..=299).contains(&resp.status)),
            Err(_) => Ok(false),
        }
    }

    async fn oauth_post(
        &self,
        path: &str,
        mut fields: Vec<(String, String)>,
        scope: MdbListAuthScope,
    ) -> Result<MdbListHttpResponse, AppError> {
        fields.push(("client_id".to_owned(), self.client_id.clone()));
        let req = MdbListHttpRequest::post_form(path, fields, format!("oauth:{}", scope.profile_id));
        self.http.execute(&req).await
    }
}

fn parse_tokens(
    body: &str,
    previous_refresh: Option<&str>,
    now_ms: i64,
) -> Result<MdbListTokens, AppError> {
    let payload: MdbListTokenResponse = serde_json::from_str(body)?;
    let access_token = payload
        .access_token
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::Auth("missing access_token in MDBList response".to_owned()))?;
    let refresh_token = payload
        .refresh_token
        .filter(|s| !s.trim().is_empty())
        .or_else(|| previous_refresh.map(str::to_owned))
        .ok_or_else(|| AppError::Auth("missing refresh_token in MDBList response".to_owned()))?;
    if !payload
        .token_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("Bearer"))
    {
        return Err(AppError::Auth("MDBList token_type must be Bearer".to_owned()));
    }
    if let Some(ref scope) = payload.scope {
        if !scope.split_whitespace().any(|s| s == "write") {
            return Err(AppError::Auth(
                "MDBList token missing required write scope".to_owned(),
            ));
        }
    }
    let expires_at_epoch_ms = expires_at_ms(payload.expires_in, now_ms)?;
    Ok(MdbListTokens {
        access_token,
        refresh_token,
        expires_at_epoch_ms,
    })
}

const MAX_EXPIRES_IN_SECONDS: i64 = 365 * 86_400;

fn expires_at_ms(seconds: Option<i64>, now_ms: i64) -> Result<i64, AppError> {
    let secs = seconds
        .filter(|&s| s > 0)
        .ok_or_else(|| AppError::Auth("invalid expires_in in MDBList response".to_owned()))?;
    let bounded_ms = secs.min(MAX_EXPIRES_IN_SECONDS).saturating_mul(1_000);
    Ok(now_ms.saturating_add(bounded_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_at_ms_bounds_large_values_and_rejects_non_positive() {
        let now = 1_700_000_000_000i64;
        assert_eq!(expires_at_ms(Some(3600), now).unwrap(), now + 3_600_000);
        assert_eq!(
            expires_at_ms(Some(i64::MAX), now).unwrap(),
            now + MAX_EXPIRES_IN_SECONDS * 1_000
        );
        assert_eq!(expires_at_ms(Some(i64::MAX), -10).unwrap(), -10 + MAX_EXPIRES_IN_SECONDS * 1_000);
        assert_eq!(expires_at_ms(Some(3600), i64::MAX).unwrap(), i64::MAX);
        assert!(expires_at_ms(None, now).is_err());
        assert!(expires_at_ms(Some(0), now).is_err());
        assert!(expires_at_ms(Some(-1), now).is_err());
    }

    #[tokio::test]
    async fn clear_if_token_matches_does_not_wipe_fresh_token() {
        let tmp = std::env::temp_dir().join(format!("nuvio_mdb_clear_match_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        struct MemKey(std::sync::Mutex<Option<[u8; 32]>>);
        impl nuvio_core::MasterKeyProvider for MemKey {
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
        let paths = nuvio_core::AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = nuvio_core::AppStorage::open_with_key_provider(
            paths,
            Arc::new(MemKey(std::sync::Mutex::new(Some([9u8; 32])))),
        )
        .unwrap();
        let vault = storage.vault_arc();
        let http = Arc::new(MdbListHttpClient::new("http://127.0.0.1:1").unwrap());
        let auth = MdbListAuthClient::new(http, "cid", Some(vault));
        auth.save(
            1,
            &MdbListStoredAuth {
                tokens: Some(MdbListTokens {
                    access_token: "fresh-tok".to_owned(),
                    refresh_token: "ref".to_owned(),
                    expires_at_epoch_ms: 9_999_999_999_999,
                }),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(!auth.clear_if_token_matches_async(1, "stale-tok").await.unwrap());
        assert_eq!(
            auth.load(1).unwrap().tokens.unwrap().access_token,
            "fresh-tok"
        );
        assert!(auth.clear_if_token_matches_async(1, "fresh-tok").await.unwrap());
        assert!(auth.load(1).unwrap().tokens.is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
