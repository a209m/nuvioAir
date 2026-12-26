//! `ProviderCredentialSync` storing secrets EXCLUSIVELY in `SecretVault`, with the `P0-14`
//! persisted empty-remote-wipe guard stored in SQLite `local_caches` (SHA-256 hash only).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::auth::AuthRepository;
use crate::client::{SupabaseClient, SupabaseError};
use crate::profiles::ProfileRepository;
use crate::rpc::{ProviderCredentialPushItem, ProviderCredentialRow};
use crate::sync::{DebouncedTaskSlot, SyncScopeGuard, run_blocking};

pub const PROVIDER_API_KEY_FIELD: &str = "api_key";
pub const PROVIDER_CLIENT_ID_FIELD: &str = "client_id";

pub const PROVIDER_DEBRID_TORBOX: &str = "debrid:torbox";
pub const PROVIDER_DEBRID_PREMIUMIZE: &str = "debrid:premiumize";
pub const PROVIDER_DEBRID_REALDEBRID: &str = "debrid:realdebrid";
pub const PROVIDER_TMDB: &str = "tmdb";
pub const PROVIDER_MDBLIST: &str = "mdblist";
pub const PROVIDER_ANIMESKIP: &str = "animeskip";
pub const PROVIDER_INTRODB: &str = "introdb";

pub const ALL_CREDENTIAL_PROVIDERS: &[&str] = &[
    PROVIDER_DEBRID_TORBOX,
    PROVIDER_DEBRID_PREMIUMIZE,
    PROVIDER_DEBRID_REALDEBRID,
    PROVIDER_TMDB,
    PROVIDER_MDBLIST,
    PROVIDER_ANIMESKIP,
    PROVIDER_INTRODB,
];

pub const CREDENTIAL_BASELINE_NAMESPACE: &str = "provider_cred_baseline";
pub const PROVIDER_CREDENTIAL_PUSH_DEBOUNCE_MS: u64 = 500;

pub fn provider_credential_field(provider: &str) -> &'static str {
    if provider.eq_ignore_ascii_case(PROVIDER_ANIMESKIP) {
        PROVIDER_CLIENT_ID_FIELD
    } else {
        PROVIDER_API_KEY_FIELD
    }
}

/// Exact `c1` §4.2 vault key mapping (secrets NEVER enter SQLite).
pub fn credential_vault_key(profile_id: i32, provider: &str) -> Result<String, AppError> {
    let key = match provider.trim().to_ascii_lowercase().as_str() {
        PROVIDER_DEBRID_TORBOX => format!("p{profile_id}:debrid:torbox_api_key"),
        PROVIDER_DEBRID_PREMIUMIZE => format!("p{profile_id}:debrid:premiumize_api_key"),
        PROVIDER_DEBRID_REALDEBRID => format!("p{profile_id}:debrid:realdebrid_api_key"),
        PROVIDER_TMDB => format!("p{profile_id}:provider:tmdb_api_key"),
        PROVIDER_MDBLIST => format!("p{profile_id}:provider:mdblist_api_key"),
        PROVIDER_ANIMESKIP => format!("p{profile_id}:provider:animeskip_client_id"),
        PROVIDER_INTRODB => format!("p{profile_id}:provider:introdb_api_key"),
        other => {
            return Err(AppError::InvalidArgument(format!(
                "unknown credential provider: {other}"
            )));
        }
    };
    Ok(key)
}

pub fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

fn baseline_cache_key(guard: &SyncScopeGuard, provider: &str) -> String {
    format!(
        "{}|{}|{}|{}",
        guard.server_hash,
        guard.user_id,
        guard.profile_id,
        provider.to_ascii_lowercase()
    )
}

/// Persisted `P0-14` baseline metadata stored in SQLite `local_caches`.
/// Contains ONLY the SHA-256 hex digest of the last synced value — never plaintext secrets.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CredentialBaseline {
    pub established_non_empty_remote: bool,
    pub last_synced_sha256: String,
    pub local_dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCredentialEntry {
    pub provider: String,
    pub field: &'static str,
    pub value: String,
}

impl ProviderCredentialEntry {
    pub fn to_push_item(&self) -> ProviderCredentialPushItem {
        ProviderCredentialPushItem {
            provider: self.provider.clone(),
            credential_json: json!({ self.field: self.value.trim() }),
        }
    }
}

pub struct ProviderCredentialSync {
    client: Arc<SupabaseClient>,
    auth_repo: Arc<AuthRepository>,
    profile_repo: Arc<ProfileRepository>,
    storage: Arc<AppStorage>,
    sync_mutex: Mutex<()>,
    debounce_slot: DebouncedTaskSlot,
    debounce_duration: Duration,
}

impl ProviderCredentialSync {
    pub fn new(
        client: Arc<SupabaseClient>,
        auth_repo: Arc<AuthRepository>,
        profile_repo: Arc<ProfileRepository>,
        storage: Arc<AppStorage>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            auth_repo,
            profile_repo,
            storage,
            sync_mutex: Mutex::new(()),
            debounce_slot: DebouncedTaskSlot::default(),
            debounce_duration: Duration::from_millis(PROVIDER_CREDENTIAL_PUSH_DEBOUNCE_MS),
        })
    }

    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce_duration = debounce;
        self
    }

    /// Reads a single provider credential from `SecretVault`.
    pub async fn get_local_credential(
        &self,
        profile_id: i32,
        provider: &str,
    ) -> Result<Option<String>, AppError> {
        let key = credential_vault_key(profile_id, provider)?;
        let storage = self.storage.clone();
        run_blocking("get_cred_secret", move || storage.vault().get_secret(&key)).await
    }

    /// Writes a local credential exclusively to `SecretVault` and marks persisted baseline `local_dirty = true`.
    pub async fn set_local_credential(
        &self,
        profile_id: i32,
        provider: &str,
        value: &str,
    ) -> Result<(), AppError> {
        let trimmed = value.trim().to_owned();
        let key = credential_vault_key(profile_id, provider)?;
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await;
        let provider_lc = provider.trim().to_ascii_lowercase();
        let storage = self.storage.clone();
        run_blocking("set_cred_secret", move || {
            if trimmed.is_empty() {
                storage.vault().delete_secret(&key)?;
            } else {
                storage.vault().set_secret(&key, &trimmed)?;
            }
            if let Some(g) = guard {
                let ck = baseline_cache_key(&g, &provider_lc);
                let mut baseline = load_baseline_sync(&storage, &ck)?.unwrap_or_default();
                baseline.local_dirty = true;
                save_baseline_sync(&storage, &ck, &baseline)?;
            }
            Ok(())
        })
        .await
    }

    /// Deliberate user clear: deletes vault secret and marks `local_dirty = true` so the next push
    /// clears the remote provider entry cleanly.
    pub async fn explicit_clear_local_credential(
        &self,
        profile_id: i32,
        provider: &str,
    ) -> Result<(), AppError> {
        self.set_local_credential(profile_id, provider, "").await
    }

    /// Loads persisted `P0-14` baseline metadata for the current `(server_hash, user_id, profile_id, provider)`.
    pub async fn get_baseline(
        &self,
        profile_id: i32,
        provider: &str,
    ) -> Result<Option<CredentialBaseline>, AppError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(None);
        };
        let ck = baseline_cache_key(&guard, provider);
        let storage = self.storage.clone();
        run_blocking("get_cred_baseline", move || load_baseline_sync(&storage, &ck)).await
    }

    pub async fn on_profile_changed(&self, _profile_id: i32) {
        self.debounce_slot.cancel();
    }

    /// Cancels pending pushes and deletes all persisted `P0-14` baselines so Account A's baseline
    /// can NEVER authorize wiping Account B's credentials after sign-out or account/server switch.
    pub async fn clear_account_state(&self) -> Result<(), AppError> {
        self.debounce_slot.cancel();
        let storage = self.storage.clone();
        run_blocking("clear_cred_baselines", move || {
            storage.with_conn(|conn| {
                conn.execute(
                    "DELETE FROM local_caches WHERE namespace = ?1",
                    [CREDENTIAL_BASELINE_NAMESPACE],
                )?;
                Ok(())
            })
        })
        .await
    }

    pub async fn sync_from_remote(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        self.sync_from_remote_guarded(profile_id, None).await
    }

    /// Pulls remote provider credentials and applies `P0-14` empty-remote-wipe protection:
    /// a local credential is deleted ONLY when ALL THREE hold:
    /// 1. Pull RPC succeeded and returned an explicit empty or absent entry for that provider,
    /// 2. Local credential is NOT `local_dirty`, AND
    /// 3. Persisted baseline confirms `established_non_empty_remote == true` for the exact
    ///    `(server_hash, user_id, profile_id, provider)`.
    pub async fn sync_from_remote_guarded(
        &self,
        profile_id: i32,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };

        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let rows = self
            .client
            .rpc_sync_pull_provider_credentials(profile_id)
            .await?;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let remote_values = parse_remote_credentials(&rows)?;

        let storage = self.storage.clone();
        let g = guard.clone();
        let applied = run_blocking("apply_remote_creds", move || -> Result<bool, AppError> {
            let mut changed = false;
            for &provider in ALL_CREDENTIAL_PROVIDERS {
                let vault_key = credential_vault_key(g.profile_id, provider)?;
                let ck = baseline_cache_key(&g, provider);
                let local_val = storage.vault().get_secret(&vault_key)?.unwrap_or_default();
                let baseline = load_baseline_sync(&storage, &ck)?.unwrap_or_default();
                let local_dirty = baseline.local_dirty
                    || (!baseline.last_synced_sha256.is_empty()
                        && sha256_hex(&local_val) != baseline.last_synced_sha256);
                let remote_val = remote_values
                    .get(provider)
                    .map(String::as_str)
                    .unwrap_or("")
                    .trim();

                if !remote_val.is_empty() {
                    if local_dirty {
                        // Preserve unpushed local edit or explicit clear until user push runs.
                        continue;
                    }
                    if local_val != remote_val {
                        storage.vault().set_secret(&vault_key, remote_val)?;
                        changed = true;
                    }
                    save_baseline_sync(
                        &storage,
                        &ck,
                        &CredentialBaseline {
                            established_non_empty_remote: true,
                            last_synced_sha256: sha256_hex(remote_val),
                            local_dirty: false,
                        },
                    )?;
                } else {
                    // Explicit empty or absent remote entry: apply P0-14 3-part guard.
                    let may_delete_local = !local_dirty
                        && baseline.established_non_empty_remote;
                    if may_delete_local {
                        if !local_val.is_empty() {
                            storage.vault().delete_secret(&vault_key)?;
                            changed = true;
                        }
                        save_baseline_sync(
                            &storage,
                            &ck,
                            &CredentialBaseline {
                                established_non_empty_remote: false,
                                last_synced_sha256: sha256_hex(""),
                                local_dirty: false,
                            },
                        )?;
                    }
                }
            }
            Ok(changed)
        })
        .await?;

        Ok(applied)
    }

    pub async fn push_current(&self, profile_id: i32) -> Result<bool, SupabaseError> {
        let Some(guard) = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await
        else {
            return Ok(false);
        };
        self.push_with_guard(&guard, None).await
    }

    pub async fn schedule_push(
        self: &Arc<Self>,
        profile_id: i32,
    ) -> Option<tokio::task::JoinHandle<bool>> {
        let guard = SyncScopeGuard::capture(
            &self.client,
            &self.auth_repo,
            &self.profile_repo,
            profile_id,
        )
        .await?;
        let token = self.debounce_slot.replace();
        let delay = self.debounce_duration;
        let this = self.clone();
        Some(tokio::spawn(async move {
            tokio::select! {
                _ = token.cancelled() => false,
                _ = tokio::time::sleep(delay) => {
                    this.push_with_guard(&guard, Some(&token)).await.unwrap_or(false)
                }
            }
        }))
    }

    async fn push_with_guard(
        &self,
        guard: &SyncScopeGuard,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, SupabaseError> {
        let _lock = self.sync_mutex.lock().await;
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let storage = self.storage.clone();
        let pid = guard.profile_id;
        let g = guard.clone();
        let (items, any_differs) = run_blocking("load_local_creds", move || {
            let mut entries = Vec::with_capacity(ALL_CREDENTIAL_PROVIDERS.len());
            let mut differs = false;
            for &provider in ALL_CREDENTIAL_PROVIDERS {
                let vault_key = credential_vault_key(pid, provider)?;
                let value = storage
                    .vault()
                    .get_secret(&vault_key)?
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let ck = baseline_cache_key(&g, provider);
                let baseline = load_baseline_sync(&storage, &ck)?;
                let digest = sha256_hex(&value);
                if baseline
                    .as_ref()
                    .is_none_or(|b| b.local_dirty || b.last_synced_sha256 != digest)
                {
                    differs = true;
                }
                entries.push(ProviderCredentialEntry {
                    provider: provider.to_owned(),
                    field: provider_credential_field(provider),
                    value,
                });
            }
            Ok((entries, differs))
        })
        .await?;

        if !any_differs {
            return Ok(false);
        }
        if !guard
            .is_current(&self.client, &self.auth_repo, &self.profile_repo, cancel)
            .await
        {
            return Ok(false);
        }

        let payload: Vec<ProviderCredentialPushItem> =
            items.iter().map(ProviderCredentialEntry::to_push_item).collect();
        let origin_id = self.client.origin_client_id().await?;
        self.client
            .rpc_sync_push_provider_credentials(guard.profile_id, &payload, &origin_id)
            .await?;

        let storage = self.storage.clone();
        let g = guard.clone();
        run_blocking("save_pushed_cred_baselines", move || {
            for entry in &items {
                let ck = baseline_cache_key(&g, &entry.provider);
                let val_trimmed = entry.value.trim();
                save_baseline_sync(
                    &storage,
                    &ck,
                    &CredentialBaseline {
                        established_non_empty_remote: !val_trimmed.is_empty(),
                        last_synced_sha256: sha256_hex(val_trimmed),
                        local_dirty: false,
                    },
                )?;
            }
            Ok(())
        })
        .await?;

        Ok(true)
    }
}

fn parse_remote_credentials(
    rows: &[ProviderCredentialRow],
) -> Result<HashMap<String, String>, SupabaseError> {
    let mut out = HashMap::with_capacity(rows.len());
    for row in rows {
        let provider_lc = row.provider.trim().to_ascii_lowercase();
        if !ALL_CREDENTIAL_PROVIDERS.contains(&provider_lc.as_str()) {
            continue;
        }
        let field = provider_credential_field(&provider_lc);
        let val = row
            .credential_json
            .as_object()
            .and_then(|obj| obj.get(field))
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                SupabaseError::InvalidInput(format!(
                    "invalid credential payload for {provider_lc}: missing string field '{field}'"
                ))
            })?;
        out.insert(provider_lc, val.trim().to_owned());
    }
    Ok(out)
}

fn load_baseline_sync(
    storage: &AppStorage,
    cache_key: &str,
) -> Result<Option<CredentialBaseline>, AppError> {
    storage.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT value_json FROM local_caches WHERE namespace = ?1 AND cache_key = ?2",
        )?;
        let mut rows = stmt.query_map((CREDENTIAL_BASELINE_NAMESPACE, cache_key), |r| {
            r.get::<_, String>(0)
        })?;
        let raw = match rows.next() {
            Some(row) => Some(row?),
            None => None,
        };
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    })
}

fn save_baseline_sync(
    storage: &AppStorage,
    cache_key: &str,
    baseline: &CredentialBaseline,
) -> Result<(), AppError> {
    let serialized = serde_json::to_string(baseline)?;
    storage.with_conn(|conn| {
        conn.execute(
            "INSERT INTO local_caches (namespace, cache_key, value_json, expires_at)
             VALUES (?1, ?2, ?3, NULL)
             ON CONFLICT(namespace, cache_key) DO UPDATE SET value_json = excluded.value_json, expires_at = NULL",
            (CREDENTIAL_BASELINE_NAMESPACE, cache_key, serialized.as_str()),
        )?;
        Ok(())
    })
}
