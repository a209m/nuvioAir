//! Auth state machine, vault-backed session storage, hardened refresh dedup,
//! device-link + inline SVG QR auth, and throttled device session registration.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use nuvio_core::{
    AppError, AppFeaturePolicy, AppStorage, AppVersionPolicy, REGISTERED_CLIENT_NAME,
    format_device_platform,
};
use qrcode::QrCode;
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, broadcast, watch};

use crate::client::{
    AuthSession, SupabaseClient, SupabaseError, SupabaseErrorResponse, TokenRefresher,
    is_jwt_expired_response,
};
use crate::endpoint::{ServerConfiguration, ServerConfigurationStore, normalize_base_url};
use crate::profiles::{MAX_PROFILES, pin_cache_vault_key};
use crate::rpc::DeviceLinkStartItem;
use crate::sync::server_hash_for_url;

pub const AUTH_FLAGS_KV_KEY: &str = "auth_flags";
pub const MIN_PASSWORD_LEN: usize = 6;
pub const DEVICE_REGISTRATION_INTERVAL: Duration = Duration::from_secs(15 * 60);
pub const DEVICE_LINK_MAX_POLL_ATTEMPTS: u32 = 120;
pub const DEVICE_LINK_MAX_CONSECUTIVE_FAILURES: u32 = 3;

const INVALID_SESSION_MARKERS: &[&str] = &[
    "session not found",
    "session_not_found",
    "invalid session",
    "invalid token",
    "invalid jwt",
    "user not found",
    "user does not exist",
];

const INVALID_REFRESH_MARKERS: &[&str] = &[
    "invalid refresh token",
    "refresh token is not valid",
    "refresh token not found",
    "refresh_token_not_found",
    "invalid_grant",
    "session not found",
    "session_not_found",
    "invalid session",
];

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AuthState {
    #[default]
    Loading,
    Unauthenticated,
    Authenticated {
        user_id: String,
        email: Option<String>,
        is_anonymous: bool,
    },
}

impl AuthState {
    pub fn is_logged_in(&self) -> bool {
        matches!(self, Self::Authenticated { .. })
    }

    pub fn is_anonymous(&self) -> bool {
        matches!(self, Self::Authenticated { is_anonymous: true, .. })
    }

    pub fn is_registered_authenticated(&self) -> bool {
        matches!(self, Self::Authenticated { is_anonymous: false, .. })
    }

    pub fn user_id(&self) -> Option<&str> {
        match self {
            Self::Authenticated { user_id, .. } => Some(user_id.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthEvent {
    AuthInvalidated { reason: String },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthFlags {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anonymous_user_id: Option<String>,
    #[serde(default)]
    pub had_account_session: bool,
    #[serde(default)]
    pub signed_out_notice: bool,
}

/// Vault key format matching `c1` §4.2: `supabase:session:<server_hash>`.
pub fn session_vault_key(backend_url: &str) -> String {
    let normalized = normalize_base_url(backend_url).to_ascii_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    format!("supabase:session:{}", &hex::encode(digest)[..16])
}

/// Generates an RFC 4122 UUID v4 using `OsRng` (zero extra crate dep).
pub fn generate_uuid_v4() -> String {
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

// ---- Hardened AuthSessionErrors classification (`AuthSessionErrors.kt`) ----

pub fn is_jwt_expired_error(err: &SupabaseError) -> bool {
    let SupabaseError::Http(resp) = err else {
        return false;
    };
    is_jwt_expired_response(resp)
}

pub fn is_deleted_account_error(err: &SupabaseError) -> bool {
    let SupabaseError::Http(resp) = err else {
        return false;
    };
    if !resp.is_json || resp.status == 429 || resp.status >= 500 {
        return false;
    }
    let msg = resp.combined_text_lowercase();
    (msg.contains("user")
        && (msg.contains("does not exist") || msg.contains("not found") || msg.contains("deleted")))
        || (msg.contains("foreign key") && (msg.contains("auth.users") || msg.contains("user_id")))
}

/// Hardened invalid-refresh check: ONLY structured JSON `400`/`401`/`403` auth errors with explicit
/// invalid-refresh markers trigger session wipe. `429`, `5xx`, timeouts, and HTML pages NEVER wipe.
pub fn is_invalid_refresh_error(err: &SupabaseError) -> bool {
    let SupabaseError::Http(resp) = err else {
        return false;
    };
    if !resp.is_json || !matches!(resp.status, 400 | 401 | 403) {
        return false;
    }
    let msg = resp.combined_text_lowercase();
    INVALID_REFRESH_MARKERS.iter().any(|m| msg.contains(m))
}

/// Hardened invalid-session check for `/auth/v1/user` session validation.
/// Ignores `429`, `5xx`, timeouts, non-JSON HTML responses, and random unvalidated data-RPC 401s.
pub fn is_invalid_session_error(err: &SupabaseError) -> bool {
    // Must check JWT expiry BEFORE INVALID_SESSION_MARKERS ("invalid jwt") so GoTrue
    // "invalid JWT: unable to parse or verify signature, token is expired" refreshes instead of wiping.
    if is_jwt_expired_error(err) {
        return false;
    }
    let SupabaseError::Http(resp) = err else {
        return false;
    };
    if !resp.is_json || resp.status == 429 || resp.status >= 500 {
        return false;
    }
    if is_deleted_account_error(err) {
        return true;
    }
    let msg = resp.combined_text_lowercase();
    if INVALID_SESSION_MARKERS.iter().any(|m| msg.contains(m)) {
        return true;
    }
    // Accept auth-endpoint 401 only when it carries a structured Supabase error body.
    resp.status == 401 && has_structured_auth_error(resp)
}

fn has_structured_auth_error(resp: &SupabaseErrorResponse) -> bool {
    resp.code.is_some() || resp.error.is_some() || resp.error_description.is_some() || resp.message.is_some()
}

pub struct AuthRepository {
    client: Arc<SupabaseClient>,
    storage: Arc<AppStorage>,
    server_store: Arc<ServerConfigurationStore>,
    state_tx: watch::Sender<AuthState>,
    state_rx: watch::Receiver<AuthState>,
    event_tx: broadcast::Sender<AuthEvent>,
    error_tx: watch::Sender<Option<String>>,
    error_rx: watch::Receiver<Option<String>>,
    refresh_mutex: Mutex<()>,
    commit_mutex: Mutex<()>,
    validated_user_id: Mutex<Option<String>>,
    auth_epoch: AtomicU64,
}

impl AuthRepository {
    pub fn new(
        client: Arc<SupabaseClient>,
        storage: Arc<AppStorage>,
        server_store: Arc<ServerConfigurationStore>,
    ) -> Arc<Self> {
        let (state_tx, state_rx) = watch::channel(AuthState::Loading);
        let (event_tx, _) = broadcast::channel(16);
        let (error_tx, error_rx) = watch::channel(None);
        let repo = Arc::new(Self {
            client: client.clone(),
            storage,
            server_store,
            state_tx,
            state_rx,
            event_tx,
            error_tx,
            error_rx,
            refresh_mutex: Mutex::new(()),
            commit_mutex: Mutex::new(()),
            validated_user_id: Mutex::new(None),
            auth_epoch: AtomicU64::new(0),
        });
        let weak = Arc::downgrade(&repo);
        let refresher: TokenRefresher = Arc::new(move |failed_token: String| {
            let weak = weak.clone();
            Box::pin(async move {
                let auth = weak.upgrade().ok_or_else(|| {
                    SupabaseError::InvalidInput("auth repository dropped".to_owned())
                })?;
                let session = auth.refresh_session(&failed_token).await?;
                Ok(session.access_token)
            })
        });
        client.set_token_refresher(Some(refresher));
        repo
    }

    pub fn auth_epoch(&self) -> u64 {
        self.auth_epoch.load(Ordering::Acquire)
    }

    pub fn state(&self) -> AuthState {
        self.state_rx.borrow().clone()
    }

    pub fn subscribe_state(&self) -> watch::Receiver<AuthState> {
        self.state_rx.clone()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<AuthEvent> {
        self.event_tx.subscribe()
    }

    pub fn last_error(&self) -> Option<String> {
        self.error_rx.borrow().clone()
    }

    pub fn clear_error(&self) {
        let _ = self.error_tx.send(None);
    }

    /// Loads anonymous flag or vault-backed Supabase session and validates remotely once per user.
    pub async fn initialize(&self) -> Result<AuthState, AppError> {
        let flags = self.load_flags().await?;
        if let Some(anon_id) = flags.anonymous_user_id.filter(|s| !s.trim().is_empty()) {
            self.client.set_access_token(None).await;
            let state = AuthState::Authenticated {
                user_id: anon_id,
                email: None,
                is_anonymous: true,
            };
            let _ = self.state_tx.send(state.clone());
            return Ok(state);
        }

        if flags.signed_out_notice {
            let _ = self
                .error_tx
                .send(Some("Your session ended. Please sign in again.".to_owned()));
        }

        let Some(session) = self.load_stored_session().await? else {
            self.client.set_access_token(None).await;
            if flags.had_account_session {
                self.reset_after_lost_session("missing stored session").await;
            } else {
                let _ = self.state_tx.send(AuthState::Unauthenticated);
            }
            return Ok(AuthState::Unauthenticated);
        };

        self.client
            .set_access_token(Some(session.access_token.clone()))
            .await;
        let state = AuthState::Authenticated {
            user_id: session.user.id.clone(),
            email: session.user.email.clone(),
            is_anonymous: false,
        };
        let _ = self.state_tx.send(state.clone());
        Ok(state)
    }

    /// Validates the currently stored session against `/auth/v1/user`.
    /// Transient/`429`/`5xx`/HTML errors keep cached auth state intact.
    pub async fn validate_session(&self) -> bool {
        let Some(session) = self.load_stored_session().await.ok().flatten() else {
            return false;
        };
        if self.validated_user_id.lock().await.as_deref() == Some(session.user.id.as_str()) {
            return true;
        }
        let start_epoch = self.auth_epoch();
        match self.client.auth_get_user(Some(&session.access_token)).await {
            Ok(_user) => {
                *self.validated_user_id.lock().await = Some(session.user.id);
                true
            }
            Err(err) if is_jwt_expired_error(&err) => {
                match self.refresh_session(&session.access_token).await {
                    Ok(refreshed) => {
                        if self.auth_epoch() == start_epoch {
                            *self.validated_user_id.lock().await = Some(refreshed.user.id);
                        }
                        true
                    }
                    Err(_) => false,
                }
            }
            Err(err) if is_invalid_session_error(&err) => {
                self.clear_local_session_after_invalidation(start_epoch, err.to_string())
                    .await;
                false
            }
            Err(err) if self.auth_epoch() != start_epoch || is_invalid_refresh_error(&err) => {
                false
            }
            Err(_transient) => true,
        }
    }

    pub async fn sign_in_anonymously(&self) -> Result<AuthState, AppError> {
        self.clear_error();
        let _commit = self.commit_mutex.lock().await;
        let user_id = generate_uuid_v4();
        let mut flags = self.load_flags().await?;
        flags.anonymous_user_id = Some(user_id.clone());
        flags.signed_out_notice = false;
        self.save_flags(&flags).await?;
        self.client.set_access_token(None).await;
        self.auth_epoch.fetch_add(1, Ordering::AcqRel);
        *self.validated_user_id.lock().await = None;
        let state = AuthState::Authenticated {
            user_id,
            email: None,
            is_anonymous: true,
        };
        let _ = self.state_tx.send(state.clone());
        Ok(state)
    }

    pub async fn sign_up_with_email(
        &self,
        email: &str,
        password: &str,
    ) -> Result<Option<AuthSession>, SupabaseError> {
        self.clear_error();
        validate_email_password(email, password)?;
        let resp = self.client.auth_signup_email(email.trim(), password).await?;
        if let Some(session) = resp.into_session() {
            self.import_session(session.clone()).await?;
            Ok(Some(session))
        } else {
            Ok(None)
        }
    }

    pub async fn sign_in_with_email(
        &self,
        email: &str,
        password: &str,
    ) -> Result<AuthSession, SupabaseError> {
        self.clear_error();
        validate_email_password(email, password)?;
        let session = self
            .client
            .auth_signin_password(email.trim(), password)
            .await?;
        self.import_session(session.clone()).await?;
        Ok(session)
    }

    pub async fn import_session(&self, session: AuthSession) -> Result<(), AppError> {
        let _commit = self.commit_mutex.lock().await;
        let prev_user_id = self.state().user_id().map(str::to_owned);
        if let Some(prev) = prev_user_id.as_deref()
            && prev != session.user.id
        {
            self.clear_pin_caches_for_current_server(prev).await;
        }
        self.save_session_to_vault(&session).await?;
        self.client
            .set_access_token(Some(session.access_token.clone()))
            .await;
        let mut flags = self.load_flags().await?;
        flags.anonymous_user_id = None;
        flags.had_account_session = true;
        flags.signed_out_notice = false;
        self.save_flags(&flags).await?;
        self.auth_epoch.fetch_add(1, Ordering::AcqRel);
        *self.validated_user_id.lock().await = Some(session.user.id.clone());
        let _ = self.state_tx.send(AuthState::Authenticated {
            user_id: session.user.id,
            email: session.user.email,
            is_anonymous: false,
        });
        Ok(())
    }

    /// Refresh deduplication with epoch-checked commit: `refresh_mutex` only serializes
    /// concurrent `refresh_session()` callers (for rotating refresh tokens) and is never acquired
    /// by `sign_out()` / `switch_server()` / `delete_account()`. `auth_epoch` is re-checked under
    /// the short `commit_mutex` right before persisting or clearing state so a mid-flight sign-out
    /// or server switch can never be resurrected.
    pub async fn refresh_session(
        &self,
        failed_access_token: &str,
    ) -> Result<AuthSession, SupabaseError> {
        let start_epoch = self.auth_epoch();
        let invalidation_reason: Option<String>;
        let result: Result<AuthSession, SupabaseError>;

        {
            let _guard = self.refresh_mutex.lock().await;
            if self.auth_epoch() != start_epoch {
                return Err(SupabaseError::InvalidInput(
                    "session was invalidated".to_owned(),
                ));
            }
            let current = match self.load_stored_session().await? {
                Some(s) => s,
                None => {
                    return Err(SupabaseError::InvalidInput(if self.auth_epoch() != start_epoch {
                        "session was invalidated".to_owned()
                    } else {
                        "no stored session to refresh".to_owned()
                    }));
                }
            };

            if current.access_token != failed_access_token && !current.access_token.is_empty() {
                let _commit = self.commit_mutex.lock().await;
                if self.auth_epoch() != start_epoch {
                    return Err(SupabaseError::InvalidInput(
                        "session was invalidated".to_owned(),
                    ));
                }
                self.client
                    .set_access_token(Some(current.access_token.clone()))
                    .await;
                return Ok(current);
            }

            if self.auth_epoch() != start_epoch {
                return Err(SupabaseError::InvalidInput(
                    "session was invalidated".to_owned(),
                ));
            }

            let refresh_res = self.client.auth_refresh_token(&current.refresh_token).await;
            {
                let _commit = self.commit_mutex.lock().await;
                if self.auth_epoch() != start_epoch {
                    return Err(SupabaseError::InvalidInput(
                        "session was invalidated".to_owned(),
                    ));
                }
                match refresh_res {
                    Ok(new_session) => {
                        self.save_session_to_vault(&new_session).await?;
                        self.client
                            .set_access_token(Some(new_session.access_token.clone()))
                            .await;
                        *self.validated_user_id.lock().await = None;
                        let _ = self.state_tx.send(AuthState::Authenticated {
                            user_id: new_session.user.id.clone(),
                            email: new_session.user.email.clone(),
                            is_anonymous: false,
                        });
                        return Ok(new_session);
                    }
                    Err(err) => {
                        if is_invalid_refresh_error(&err) {
                            self.clear_session_state_locked().await;
                            invalidation_reason = Some(err.to_string());
                        } else {
                            invalidation_reason = None;
                        }
                        result = Err(err);
                    }
                }
            }
            // `_guard` drops here before emitting AuthInvalidated!
        }

        if let Some(reason) = invalidation_reason {
            let _ = self.event_tx.send(AuthEvent::AuthInvalidated { reason });
        }
        result
    }

    /// Checks whether a failed auth-scoped error confirms session invalidation.
    /// Generic data-RPC 401s without structured deleted-account or expired-JWT markers do NOT wipe.
    pub async fn sign_out_if_session_invalid(&self, err: &SupabaseError, failed_access_token: &str) -> bool {
        let start_epoch = self.auth_epoch();
        let invalid = if is_jwt_expired_error(err) {
            match self.refresh_session(failed_access_token).await {
                Ok(_) => false,
                Err(refresh_err) => is_invalid_refresh_error(&refresh_err),
            }
        } else {
            is_deleted_account_error(err)
        };
        if invalid && !is_jwt_expired_error(err) {
            self.clear_local_session_after_invalidation(start_epoch, err.to_string())
                .await;
        }
        invalid
    }

    pub async fn sign_out(&self) -> Result<(), AppError> {
        self.clear_error();
        // Bump epoch immediately so any in-flight refresh_session() discards its result.
        let signout_epoch = self.auth_epoch.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let was_anon = self.state().is_anonymous();
        if !was_anon {
            let _ = self.client.auth_logout().await;
        }
        let wipe_res = {
            let _commit = self.commit_mutex.lock().await;
            if self.auth_epoch() != signout_epoch {
                return Ok(());
            }
            let _ = self.delete_stored_session().await;
            self.client.set_access_token(None).await;
            self.client.clear_cached_origin_client_id().await;
            *self.validated_user_id.lock().await = None;

            let storage = self.storage.clone();
            let res = tokio::task::spawn_blocking(move || storage.wipe())
                .await
                .map_err(|e| AppError::Platform(format!("wipe join error: {e}")))?;
            self.client
                .reset_for_server_switch(self.server_store.official().clone())
                .await;
            let _ = self.state_tx.send(AuthState::Unauthenticated);
            res
        };
        wipe_res
    }

    /// Gated on `AppFeaturePolicy::desktop().account_deletion_enabled`.
    pub async fn delete_account(&self) -> Result<(), AppError> {
        if !AppFeaturePolicy::desktop().account_deletion_enabled {
            return Err(AppError::InvalidArgument(
                "account deletion is disabled on desktop".to_owned(),
            ));
        }
        self.clear_error();
        self.client.invoke_delete_account().await?;
        let signout_epoch = self.auth_epoch.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let _ = self.client.auth_logout().await;
        let wipe_res = {
            let _commit = self.commit_mutex.lock().await;
            if self.auth_epoch() != signout_epoch {
                return Ok(());
            }
            let _ = self.delete_stored_session().await;
            self.client.set_access_token(None).await;
            self.client.clear_cached_origin_client_id().await;
            *self.validated_user_id.lock().await = None;

            let storage = self.storage.clone();
            let res = tokio::task::spawn_blocking(move || storage.wipe())
                .await
                .map_err(|e| AppError::Platform(format!("wipe join error: {e}")))?;
            self.client
                .reset_for_server_switch(self.server_store.official().clone())
                .await;
            let _ = self.state_tx.send(AuthState::Unauthenticated);
            res
        };
        wipe_res
    }

    /// Clears anonymous ID, `had_account_session`, vault session, PIN caches, resets client + cooldown +
    /// per-server capability cache, persists new server config (or reverts to official), and reinitializes.
    pub async fn switch_server(&self, custom: Option<ServerConfiguration>) -> Result<ServerConfiguration, AppError> {
        self.clear_error();
        // Bump epoch immediately so any in-flight refresh_session() discards its result.
        self.auth_epoch.fetch_add(1, Ordering::AcqRel);
        let next_cfg = {
            let _commit = self.commit_mutex.lock().await;
            if let Some(prev_uid) = self.state().user_id() {
                self.clear_pin_caches_for_current_server(prev_uid).await;
            }
            let _ = self.delete_stored_session().await;
            let mut flags = self.load_flags().await?;
            flags.anonymous_user_id = None;
            flags.had_account_session = false;
            flags.signed_out_notice = false;
            self.save_flags(&flags).await?;
            *self.validated_user_id.lock().await = None;

            let next_cfg = match custom {
                Some(cfg) => {
                    self.server_store.save_custom(&cfg).await?;
                    cfg
                }
                None => self.server_store.use_official().await?,
            };
            self.client.reset_for_server_switch(next_cfg.clone()).await;
            let _ = self.state_tx.send(AuthState::Loading);
            next_cfg
        };
        self.initialize().await?;
        Ok(next_cfg)
    }

    pub async fn load_stored_session(&self) -> Result<Option<AuthSession>, AppError> {
        let cfg = self.client.server_config().await;
        let key = session_vault_key(&cfg.backend_url);
        let storage = self.storage.clone();
        let raw = tokio::task::spawn_blocking(move || storage.vault().get_secret(&key))
            .await
            .map_err(|e| AppError::Platform(format!("vault session read join error: {e}")))??;
        let Some(raw) = raw else {
            return Ok(None);
        };
        Ok(serde_json::from_str::<AuthSession>(&raw).ok())
    }

    async fn save_session_to_vault(&self, session: &AuthSession) -> Result<(), AppError> {
        let cfg = self.client.server_config().await;
        let key = session_vault_key(&cfg.backend_url);
        let serialized = serde_json::to_string(session)?;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.vault().set_secret(&key, &serialized))
            .await
            .map_err(|e| AppError::Platform(format!("vault session write join error: {e}")))??;
        Ok(())
    }

    async fn delete_stored_session(&self) -> Result<(), AppError> {
        let cfg = self.client.server_config().await;
        let key = session_vault_key(&cfg.backend_url);
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.vault().delete_secret(&key))
            .await
            .map_err(|e| AppError::Platform(format!("vault session delete join error: {e}")))??;
        Ok(())
    }

    async fn load_flags(&self) -> Result<AuthFlags, AppError> {
        let storage = self.storage.clone();
        let raw = tokio::task::spawn_blocking(move || storage.get_kv(AUTH_FLAGS_KV_KEY))
            .await
            .map_err(|e| AppError::Platform(format!("auth flags load join error: {e}")))??;
        let Some(raw) = raw else {
            return Ok(AuthFlags::default());
        };
        Ok(serde_json::from_str(&raw).unwrap_or_default())
    }

    async fn save_flags(&self, flags: &AuthFlags) -> Result<(), AppError> {
        let serialized = serde_json::to_string(flags)?;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.set_kv(AUTH_FLAGS_KV_KEY, &serialized))
            .await
            .map_err(|e| AppError::Platform(format!("auth flags save join error: {e}")))??;
        Ok(())
    }

    async fn clear_pin_caches_for_current_server(&self, user_id: &str) {
        if user_id.trim().is_empty() {
            return;
        }
        let cfg = self.client.server_config().await;
        let server_hash = server_hash_for_url(&cfg.backend_url);
        let keys: Vec<String> = (1..=MAX_PROFILES as i32)
            .map(|idx| pin_cache_vault_key(&server_hash, user_id, idx))
            .collect();
        let storage = self.storage.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for key in keys {
                let _ = storage.vault().delete_secret(&key);
            }
        })
        .await;
    }

    async fn clear_session_state_locked(&self) {
        if let Some(prev_uid) = self.state().user_id() {
            self.clear_pin_caches_for_current_server(prev_uid).await;
        }
        let _ = self.delete_stored_session().await;
        self.client.set_access_token(None).await;
        self.auth_epoch.fetch_add(1, Ordering::AcqRel);
        self.reset_after_lost_session("session invalidated").await;
    }

    async fn clear_local_session_after_invalidation(&self, expected_epoch: u64, reason: String) {
        {
            let _commit = self.commit_mutex.lock().await;
            if self.auth_epoch() != expected_epoch {
                return;
            }
            self.clear_session_state_locked().await;
        }
        let _ = self.event_tx.send(AuthEvent::AuthInvalidated { reason });
    }

    async fn reset_after_lost_session(&self, _reason: &str) {
        *self.validated_user_id.lock().await = None;
        let flags = AuthFlags {
            anonymous_user_id: None,
            had_account_session: false,
            signed_out_notice: true,
        };
        let _ = self.save_flags(&flags).await;
        let _ = self
            .error_tx
            .send(Some("Your session ended. Please sign in again.".to_owned()));
        let _ = self.state_tx.send(AuthState::Unauthenticated);
    }
}

fn validate_email_password(email: &str, password: &str) -> Result<(), SupabaseError> {
    if email.trim().is_empty() {
        return Err(SupabaseError::InvalidInput("email must not be empty".to_owned()));
    }
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(SupabaseError::InvalidInput(format!(
            "password must be at least {MIN_PASSWORD_LEN} characters"
        )));
    }
    Ok(())
}

// ---- Device-Link Auth + inline SVG QR (`P1-23`) ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceLinkAuthFailure {
    Start,
    Expired,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceLinkAuthState {
    Idle,
    Starting,
    Waiting {
        code: String,
        verification_url: String,
        qr_svg: String,
        is_completing: bool,
    },
    Failed(DeviceLinkAuthFailure),
}

pub fn format_device_link_code(raw: &str) -> String {
    let normalized: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if normalized.len() <= 3 {
        normalized
    } else {
        format!("{}-{}", &normalized[..3], &normalized[3..])
    }
}

/// Generates a crisp inline vector `<svg>` QR code without requiring optional `qrcode/svg` feature (`P1-23`).
pub fn render_qr_svg(data: &str) -> Result<String, AppError> {
    let code = QrCode::new(data.as_bytes())
        .map_err(|e| AppError::InvalidArgument(format!("QR code generation failed: {e}")))?;
    let width = code.width();
    let quiet = 4usize;
    let total = width + quiet * 2;
    let mut svg = String::with_capacity(width * width * 8 + 256);
    svg.push_str(&format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total} {total}" shape-rendering="crispEdges"><rect width="{total}" height="{total}" fill="#ffffff"/><path fill="#000000" d=""##
    ));
    let colors = code.to_colors();
    for y in 0..width {
        for x in 0..width {
            if matches!(colors[y * width + x], qrcode::Color::Dark) {
                let px = x + quiet;
                let py = y + quiet;
                svg.push_str(&format!("M{px},{py}h1v1h-1z"));
            }
        }
    }
    svg.push_str(r##""/></svg>"##);
    Ok(svg)
}

pub struct DeviceLinkAuth {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    state_tx: watch::Sender<DeviceLinkAuthState>,
    state_rx: watch::Receiver<DeviceLinkAuthState>,
    poll_interval_override: Option<Duration>,
    max_poll_attempts: u32,
}

impl DeviceLinkAuth {
    pub fn new(client: Arc<SupabaseClient>, auth_repo: Arc<AuthRepository>) -> Self {
        let (state_tx, state_rx) = watch::channel(DeviceLinkAuthState::Idle);
        Self {
            client,
            auth_repo,
            state_tx,
            state_rx,
            poll_interval_override: None,
            max_poll_attempts: DEVICE_LINK_MAX_POLL_ATTEMPTS,
        }
    }

    pub fn with_poll_options(mut self, interval_override: Duration, max_attempts: u32) -> Self {
        self.poll_interval_override = Some(interval_override);
        self.max_poll_attempts = max_attempts;
        self
    }

    pub fn state(&self) -> DeviceLinkAuthState {
        self.state_rx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<DeviceLinkAuthState> {
        self.state_rx.clone()
    }

    pub async fn run_flow(&self, device_name: &str) -> Result<AuthSession, DeviceLinkAuthFailure> {
        let _ = self.state_tx.send(DeviceLinkAuthState::Starting);
        let cfg = self.client.server_config().await;
        let nonce = generate_uuid_v4();
        let redirect_url = cfg.device_link_redirect_url();

        let started = self
            .client
            .rpc_start_device_login_session(&nonce, &redirect_url, device_name)
            .await
            .ok()
            .and_then(|mut list| list.drain(..).next())
            .filter(|s| {
                !s.device_code.trim().is_empty()
                    && !s.user_code.trim().is_empty()
                    && !s.verification_uri_complete.trim().is_empty()
            })
            .ok_or_else(|| {
                let _ = self
                    .state_tx
                    .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Start));
                DeviceLinkAuthFailure::Start
            })?;

        let code = format_device_link_code(&started.user_code);
        let qr_svg = render_qr_svg(&started.verification_uri_complete).map_err(|_| {
            let _ = self
                .state_tx
                .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Start));
            DeviceLinkAuthFailure::Start
        })?;
        let _ = self.state_tx.send(DeviceLinkAuthState::Waiting {
            code: code.clone(),
            verification_url: started.verification_uri_complete.clone(),
            qr_svg: qr_svg.clone(),
            is_completing: false,
        });

        let session = self
            .poll_and_complete(&started, &nonce, &code, &qr_svg)
            .await?;
        let _ = self.state_tx.send(DeviceLinkAuthState::Idle);
        Ok(session)
    }

    async fn poll_and_complete(
        &self,
        started: &DeviceLinkStartItem,
        nonce: &str,
        formatted_code: &str,
        qr_svg: &str,
    ) -> Result<AuthSession, DeviceLinkAuthFailure> {
        let interval = self
            .poll_interval_override
            .unwrap_or_else(|| Duration::from_secs(started.poll_interval_seconds.clamp(2, 10) as u64));

        let mut consecutive_failures: u32 = 0;
        for _ in 0..self.max_poll_attempts {
            tokio::time::sleep(interval).await;
            let poll = match self
                .client
                .rpc_poll_tv_login_session(&started.device_code, nonce)
                .await
            {
                Ok(mut items) => {
                    consecutive_failures = 0;
                    items.drain(..).next().ok_or_else(|| {
                        let _ = self
                            .state_tx
                            .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Complete));
                        DeviceLinkAuthFailure::Complete
                    })?
                }
                Err(_) => {
                    consecutive_failures += 1;
                    if consecutive_failures >= DEVICE_LINK_MAX_CONSECUTIVE_FAILURES {
                        let _ = self
                            .state_tx
                            .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Complete));
                        return Err(DeviceLinkAuthFailure::Complete);
                    }
                    continue;
                }
            };

            match poll.status.trim().to_ascii_lowercase().as_str() {
                "pending" => continue,
                "approved" => {
                    let _ = self.state_tx.send(DeviceLinkAuthState::Waiting {
                        code: formatted_code.to_owned(),
                        verification_url: started.verification_uri_complete.clone(),
                        qr_svg: qr_svg.to_owned(),
                        is_completing: true,
                    });
                    return self.complete_exchange(&started.device_code, nonce).await;
                }
                _ => {
                    let _ = self
                        .state_tx
                        .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Expired));
                    return Err(DeviceLinkAuthFailure::Expired);
                }
            }
        }

        let _ = self
            .state_tx
            .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Expired));
        Err(DeviceLinkAuthFailure::Expired)
    }

    async fn complete_exchange(
        &self,
        device_code: &str,
        nonce: &str,
    ) -> Result<AuthSession, DeviceLinkAuthFailure> {
        let exchanged = self
            .client
            .exchange_tv_login(device_code, nonce)
            .await
            .map_err(|_| {
                let _ = self
                    .state_tx
                    .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Complete));
                DeviceLinkAuthFailure::Complete
            })?;
        let expires_in = exchanged.expires_in.filter(|&e| e > 0).ok_or_else(|| {
            let _ = self
                .state_tx
                .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Complete));
            DeviceLinkAuthFailure::Complete
        })?;
        let user = match exchanged.user {
            Some(u) => u,
            None => self
                .client
                .auth_get_user(Some(&exchanged.access_token))
                .await
                .map_err(|_| {
                    let _ = self
                        .state_tx
                        .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Complete));
                    DeviceLinkAuthFailure::Complete
                })?,
        };
        let session = AuthSession {
            access_token: exchanged.access_token,
            refresh_token: exchanged.refresh_token,
            token_type: exchanged
                .token_type
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "bearer".to_owned()),
            expires_in,
            expires_at: None,
            user,
        };
        self.auth_repo.import_session(session.clone()).await.map_err(|_| {
            let _ = self
                .state_tx
                .send(DeviceLinkAuthState::Failed(DeviceLinkAuthFailure::Complete));
            DeviceLinkAuthFailure::Complete
        })?;
        Ok(session)
    }
}

// ---- Device Session Registration (`DeviceSessionRegistration.kt`) ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceClientMetadata {
    pub client_name: String,
    pub device_name: String,
    pub platform: String,
}

impl DeviceClientMetadata {
    pub fn current_desktop() -> Self {
        let os_name = std::env::consts::OS;
        let os_label = match os_name {
            "windows" => "Windows",
            "macos" => "macOS",
            "linux" => "Linux",
            other => other,
        };
        let device_name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{os_label} device"));
        Self {
            client_name: REGISTERED_CLIENT_NAME.to_owned(),
            device_name,
            platform: format_device_platform(os_label, std::env::consts::ARCH),
        }
    }
}

pub struct DeviceSessionRegistration {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    last_registered: Mutex<Option<Instant>>,
    interval: Duration,
}

impl DeviceSessionRegistration {
    pub fn new(client: Arc<SupabaseClient>, auth_repo: Arc<AuthRepository>) -> Self {
        Self {
            client,
            auth_repo,
            last_registered: Mutex::new(None),
            interval: DEVICE_REGISTRATION_INTERVAL,
        }
    }

    pub async fn register_if_authenticated(&self, force: bool, metadata: &DeviceClientMetadata) -> bool {
        if !self.auth_repo.state().is_registered_authenticated() {
            return false;
        }
        {
            let last = self.last_registered.lock().await;
            if !force && last.is_some_and(|t| t.elapsed() < self.interval) {
                return true;
            }
        }
        let Ok(installation_id) = self.client.origin_client_id().await else {
            return false;
        };
        let ok = self
            .client
            .rpc_register_current_device(
                &installation_id,
                &metadata.client_name,
                AppVersionPolicy::VERSION_NAME,
                &metadata.platform,
                &metadata.device_name,
            )
            .await
            .is_ok();
        if ok {
            *self.last_registered.lock().await = Some(Instant::now());
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_device_code_and_renders_svg_qr() {
        assert_eq!(format_device_link_code("ab12cd"), "AB1-2CD");
        assert_eq!(format_device_link_code("a-b 1 2"), "AB1-2");
        assert_eq!(format_device_link_code("xy"), "XY");
        let svg = render_qr_svg("https://nuvio.tv/link?code=AB12CD").unwrap();
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("<path fill=\"#000000\" d=\"M"));
        assert!(svg.ends_with("</svg>"));
    }

    #[test]
    fn hardened_auth_error_classification_protects_session() {
        let html_503 = SupabaseError::Http(SupabaseErrorResponse::from_raw(
            503,
            "<html>Cloudflare error</html>".to_owned(),
        ));
        assert!(!is_invalid_refresh_error(&html_503));
        assert!(!is_invalid_session_error(&html_503));

        let html_401 = SupabaseError::Http(SupabaseErrorResponse::from_raw(
            401,
            "<html>Unauthorized</html>".to_owned(),
        ));
        assert!(!is_invalid_refresh_error(&html_401));
        assert!(!is_invalid_session_error(&html_401));

        let rate_429 = SupabaseError::Http(SupabaseErrorResponse::from_raw(
            429,
            r#"{"error":"invalid_grant"}"#.to_owned(),
        ));
        assert!(!is_invalid_refresh_error(&rate_429));
        assert!(!is_invalid_session_error(&rate_429));

        let invalid_refresh = SupabaseError::Http(SupabaseErrorResponse::from_raw(
            400,
            r#"{"error":"invalid_grant","error_description":"Invalid Refresh Token"}"#.to_owned(),
        ));
        assert!(is_invalid_refresh_error(&invalid_refresh));

        let deleted_user = SupabaseError::Http(SupabaseErrorResponse::from_raw(
            400,
            r#"{"message":"User not found"}"#.to_owned(),
        ));
        assert!(is_deleted_account_error(&deleted_user));
        assert!(is_invalid_session_error(&deleted_user));

        for msg in [
            "JWT expired",
            "invalid JWT: unable to parse or verify signature, token is expired",
            "token has expired",
            "expired jwt",
        ] {
            let expired = SupabaseError::Http(SupabaseErrorResponse::from_raw(
                401,
                serde_json::json!({ "message": msg }).to_string(),
            ));
            assert!(is_jwt_expired_error(&expired), "expected expired for: {msg}");
            assert!(!is_invalid_session_error(&expired), "must not wipe for: {msg}");
        }

        let net_err = SupabaseError::Network {
            message: "timed out".to_owned(),
            is_timeout: true,
        };
        assert!(!is_invalid_refresh_error(&net_err));
        assert!(!is_invalid_session_error(&net_err));
    }

    async fn spawn_gated_refresh_server() -> (
        String,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let refresh_started = Arc::new(tokio::sync::Notify::new());
        let refresh_release = Arc::new(tokio::sync::Notify::new());
        let started_tx = Arc::clone(&refresh_started);
        let release_rx = Arc::clone(&refresh_release);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let started_tx = Arc::clone(&started_tx);
                let release_rx = Arc::clone(&release_rx);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("POST /auth/v1/token") {
                        started_tx.notify_one();
                        release_rx.notified().await;
                        let body = r#"{"access_token":"resurrected-jwt","refresh_token":"rt-2","token_type":"bearer","expires_in":3600,"user":{"id":"user-1","email":"u@example.com"}}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                            .await;
                    }
                });
            }
        });
        (format!("http://{addr}"), refresh_started, refresh_release, handle)
    }

    fn make_test_auth_repo(
        label: &str,
        base_url: &str,
    ) -> (Arc<AuthRepository>, Arc<SupabaseClient>, std::path::PathBuf) {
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
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "nuvio_auth_race_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = nuvio_core::AppPaths::from_roots(tmp.clone(), tmp.join("cache"), None);
        let storage = Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(MemKey(std::sync::Mutex::new(None))))
                .unwrap(),
        );
        let server_store = Arc::new(ServerConfigurationStore::new(
            Arc::clone(&storage),
            &nuvio_core::RuntimeConfig::default(),
        ));
        let client = SupabaseClient::new(
            ServerConfiguration::custom_for_test(base_url, "anon"),
            Arc::clone(&storage),
            Arc::new(crate::BackendRateLimitCoordinator::new()),
        )
        .unwrap();
        let auth_repo = AuthRepository::new(Arc::clone(&client), storage, server_store);
        (auth_repo, client, tmp)
    }

    fn test_session(access_token: &str, refresh_token: &str) -> AuthSession {
        AuthSession {
            access_token: access_token.to_owned(),
            refresh_token: refresh_token.to_owned(),
            token_type: "bearer".to_owned(),
            expires_in: 3600,
            expires_at: None,
            user: crate::client::AuthUser {
                id: "user-1".to_owned(),
                email: Some("u@example.com".to_owned()),
                role: None,
            },
        }
    }

    #[tokio::test]
    async fn sign_out_during_in_flight_refresh_never_resurrects_session() {
        let (base_url, refresh_started, refresh_release, server) =
            spawn_gated_refresh_server().await;
        let (auth_repo, client, tmp) = make_test_auth_repo("signout", &base_url);
        auth_repo
            .import_session(test_session("old-access", "rt-1"))
            .await
            .unwrap();

        let repo_for_refresh = Arc::clone(&auth_repo);
        let refresh_task =
            tokio::spawn(async move { repo_for_refresh.refresh_session("old-access").await });

        refresh_started.notified().await;
        // sign_out must complete immediately without waiting for the refresh HTTP call.
        tokio::time::timeout(Duration::from_secs(2), auth_repo.sign_out())
            .await
            .expect("sign_out blocked on in-flight refresh")
            .unwrap();

        refresh_release.notify_one();
        let refresh_res = refresh_task.await.unwrap();
        assert!(refresh_res.is_err(), "stale refresh must fail after sign_out");
        assert_eq!(auth_repo.state(), AuthState::Unauthenticated);
        assert!(auth_repo.load_stored_session().await.unwrap().is_none());
        assert!(client.access_token().await.is_none());

        server.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn switch_server_during_in_flight_refresh_never_resurrects_session() {
        let (base_url, refresh_started, refresh_release, server) =
            spawn_gated_refresh_server().await;
        let (auth_repo, client, tmp) = make_test_auth_repo("switch", &base_url);
        auth_repo
            .import_session(test_session("old-access", "rt-1"))
            .await
            .unwrap();

        let repo_for_refresh = Arc::clone(&auth_repo);
        let refresh_task =
            tokio::spawn(async move { repo_for_refresh.refresh_session("old-access").await });

        refresh_started.notified().await;
        let other = ServerConfiguration::custom_for_test("http://127.0.0.1:9", "anon-other");
        tokio::time::timeout(Duration::from_secs(2), auth_repo.switch_server(Some(other)))
            .await
            .expect("switch_server blocked on in-flight refresh")
            .unwrap();

        refresh_release.notify_one();
        let refresh_res = refresh_task.await.unwrap();
        assert!(refresh_res.is_err(), "stale refresh must fail after switch_server");
        assert_eq!(auth_repo.state(), AuthState::Unauthenticated);
        assert!(auth_repo.load_stored_session().await.unwrap().is_none());
        assert!(client.access_token().await.is_none());

        server.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn stale_invalidation_after_epoch_bump_preserves_new_session() {
        let (auth_repo, client, tmp) = make_test_auth_repo("stale-inval", "http://127.0.0.1:9");
        auth_repo
            .import_session(test_session("old-access", "rt-old"))
            .await
            .unwrap();
        let stale_epoch = auth_repo.auth_epoch();

        // Simulate a concurrent new sign-in / import bumping auth_epoch.
        auth_repo
            .import_session(test_session("new-access", "rt-new"))
            .await
            .unwrap();
        assert_ne!(auth_repo.auth_epoch(), stale_epoch);

        auth_repo
            .clear_local_session_after_invalidation(stale_epoch, "stale 401".to_owned())
            .await;

        assert_eq!(
            auth_repo.load_stored_session().await.unwrap().map(|s| s.access_token),
            Some("new-access".to_owned())
        );
        assert_eq!(client.access_token().await.as_deref(), Some("new-access"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn sign_out_aborts_wipe_when_import_session_races_logout() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let logout_started = Arc::new(tokio::sync::Notify::new());
        let logout_release = Arc::new(tokio::sync::Notify::new());
        let started_tx = Arc::clone(&logout_started);
        let release_rx = Arc::clone(&logout_release);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let started_tx = Arc::clone(&started_tx);
                let release_rx = Arc::clone(&release_rx);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.contains("/auth/v1/logout") {
                        started_tx.notify_one();
                        release_rx.notified().await;
                    }
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                        .await;
                });
            }
        });

        let base_url = format!("http://{addr}");
        let (auth_repo, client, tmp) = make_test_auth_repo("signout-race-import", &base_url);
        auth_repo
            .import_session(test_session("old-access", "rt-old"))
            .await
            .unwrap();

        let repo_for_signout = Arc::clone(&auth_repo);
        let signout_task = tokio::spawn(async move { repo_for_signout.sign_out().await });

        logout_started.notified().await;
        // New login completes while auth_logout() is still in flight.
        auth_repo
            .import_session(test_session("new-access", "rt-new"))
            .await
            .unwrap();

        logout_release.notify_one();
        signout_task.await.unwrap().unwrap();

        assert_eq!(
            auth_repo.load_stored_session().await.unwrap().map(|s| s.access_token),
            Some("new-access".to_owned())
        );
        assert_eq!(client.access_token().await.as_deref(), Some("new-access"));
        assert!(auth_repo.state().is_registered_authenticated());

        server.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn sign_in_anonymously_bumps_epoch_and_blocks_stale_refresh() {
        let (base_url, refresh_started, refresh_release, server) =
            spawn_gated_refresh_server().await;
        let (auth_repo, client, tmp) = make_test_auth_repo("anon-epoch", &base_url);
        auth_repo
            .import_session(test_session("old-access", "rt-1"))
            .await
            .unwrap();
        let before_epoch = auth_repo.auth_epoch();

        let repo_for_refresh = Arc::clone(&auth_repo);
        let refresh_task =
            tokio::spawn(async move { repo_for_refresh.refresh_session("old-access").await });

        refresh_started.notified().await;
        let anon = auth_repo.sign_in_anonymously().await.unwrap();
        assert!(anon.is_anonymous());
        assert!(auth_repo.auth_epoch() > before_epoch);

        refresh_release.notify_one();
        assert!(refresh_task.await.unwrap().is_err());
        assert!(auth_repo.state().is_anonymous());
        assert!(client.access_token().await.is_none());

        server.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
