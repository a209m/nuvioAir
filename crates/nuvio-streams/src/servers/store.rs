use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nuvio_core::{AppError, AppStorage};
use serde::{Deserialize, Serialize};

use crate::servers::models::{ServerConnection, ServerLibrary, ServerMediaKind, ServerSession};

pub const MEDIA_SERVER_META_NAMESPACE: &str = "media_server_meta";
pub const MEDIA_SERVER_SYNC_NAMESPACE: &str = "media_server_sync";

/// Canonical vault key for server access token (`p{idx}:server:{connection_id}:token`).
pub fn server_token_vault_key(profile_index: i64, connection_id: &str) -> Result<String, AppError> {
    validate_connection_id(connection_id)?;
    Ok(format!("p{profile_index}:server:{connection_id}:token"))
}

/// Canonical vault key for server refresh token (`p{idx}:server:{connection_id}:refresh_token`).
pub fn server_refresh_token_vault_key(
    profile_index: i64,
    connection_id: &str,
) -> Result<String, AppError> {
    validate_connection_id(connection_id)?;
    Ok(format!(
        "p{profile_index}:server:{connection_id}:refresh_token"
    ))
}

fn validate_connection_id(connection_id: &str) -> Result<(), AppError> {
    if connection_id.is_empty()
        || !connection_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(AppError::InvalidArgument(format!(
            "invalid server connection_id: '{connection_id}'"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConnectionExtraMeta {
    remote_server_id: String,
    remote_user_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSyncState {
    pub pending_push: bool,
    pub synced_keys: Option<Vec<String>>,
}

/// Cloud-sync representation matching `SyncedServer` wire schema.
/// `Debug` redacts `token`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedServer {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    pub address: String,
    pub remote_server_id: String,
    pub remote_user_id: String,
    pub user_name: String,
    pub token: String,
    #[serde(default)]
    pub libraries: Vec<SyncedLibrary>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub use_catalog_metadata: bool,
    #[serde(default)]
    pub import_watch_state: Option<bool>,
}

const fn default_true() -> bool {
    true
}

impl SyncedServer {
    pub fn key(&self) -> String {
        server_key(&self.provider_id, &self.remote_server_id, &self.remote_user_id)
    }
}

impl std::fmt::Debug for SyncedServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncedServer")
            .field("id", &self.id)
            .field("provider_id", &self.provider_id)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedLibrary {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub selected: bool,
}

#[derive(Debug, Clone)]
pub struct ServerSyncSnapshot {
    pub profile_index: i64,
    pub version: i64,
    pub servers: Vec<SyncedServer>,
    pub pending_push: bool,
    pub synced_keys: Option<BTreeSet<String>>,
}

pub fn server_key(provider_id: &str, remote_server_id: &str, remote_user_id: &str) -> String {
    format!("{provider_id}|{remote_server_id}|{remote_user_id}")
}

pub fn merge_synced_servers(
    local: &[SyncedServer],
    remote: &[SyncedServer],
    synced_keys: Option<&BTreeSet<String>>,
) -> Vec<SyncedServer> {
    let local_by_key: BTreeMap<String, &SyncedServer> =
        local.iter().map(|s| (s.key(), s)).collect();
    let remote_keys: BTreeSet<String> = remote.iter().map(SyncedServer::key).collect();
    let mut kept: Vec<SyncedServer> = remote
        .iter()
        .map(|server| {
            if let Some(existing) = local_by_key.get(&server.key()) {
                let mut merged = server.clone();
                merged.id = existing.id.clone();
                if merged.import_watch_state.is_none() {
                    merged.import_watch_state = existing.import_watch_state;
                }
                merged
            } else {
                server.clone()
            }
        })
        .collect();
    for item in local {
        let key = item.key();
        if !remote_keys.contains(&key)
            && synced_keys.is_none_or(|synced| !synced.contains(&key))
        {
            kept.push(item.clone());
        }
    }
    kept
}

/// Profile-scoped SQLite `media_servers` repository with ALL tokens stored strictly in `SecretVault`.
pub struct ServerStore {
    storage: Arc<AppStorage>,
}

impl ServerStore {
    pub fn new(storage: Arc<AppStorage>) -> Self {
        Self { storage }
    }

    pub fn storage(&self) -> &Arc<AppStorage> {
        &self.storage
    }

    pub fn save(
        &self,
        profile_index: i64,
        connection: &ServerConnection,
        access_token: &str,
        refresh_token: Option<&str>,
    ) -> Result<(), AppError> {
        self.storage.ensure_profile_exists(profile_index)?;
        let token_key = server_token_vault_key(profile_index, &connection.id)?;
        let refresh_key = server_refresh_token_vault_key(profile_index, &connection.id)?;
        if access_token.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "server access token must not be empty".to_owned(),
            ));
        }

        // Write secrets strictly to encrypted vault first so SQLite never holds plaintext tokens.
        self.storage.vault().set_secret(&token_key, access_token)?;
        match refresh_token.filter(|s| !s.trim().is_empty()) {
            Some(rt) => self.storage.vault().set_secret(&refresh_key, rt)?,
            None => self.storage.vault().delete_secret(&refresh_key)?,
        }

        let libraries_json = serde_json::to_string(&connection.libraries)?;
        let enabled_int: i64 = i64::from(connection.enabled);
        let use_meta_int: i64 = i64::from(connection.use_catalog_metadata);
        let import_watch_int: i64 = i64::from(connection.import_watch_state);

        self.storage.with_conn(|conn| {
            conn.execute(
                "INSERT INTO media_servers (
                    profile_index, connection_id, provider_id, name, address, user_name,
                    enabled, use_catalog_metadata, import_watch_state, libraries_json, credential_ref
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(profile_index, connection_id) DO UPDATE SET
                    provider_id = excluded.provider_id,
                    name = excluded.name,
                    address = excluded.address,
                    user_name = excluded.user_name,
                    enabled = excluded.enabled,
                    use_catalog_metadata = excluded.use_catalog_metadata,
                    import_watch_state = excluded.import_watch_state,
                    libraries_json = excluded.libraries_json,
                    credential_ref = excluded.credential_ref",
                (
                    profile_index,
                    &connection.id,
                    &connection.provider_id,
                    &connection.name,
                    &connection.address,
                    &connection.user_name,
                    enabled_int,
                    use_meta_int,
                    import_watch_int,
                    &libraries_json,
                    &token_key,
                ),
            )?;
            Ok(())
        })?;

        let mut meta_map = self.load_meta_map(profile_index)?;
        meta_map.insert(
            connection.id.clone(),
            ConnectionExtraMeta {
                remote_server_id: connection.remote_server_id.clone(),
                remote_user_id: connection.remote_user_id.clone(),
            },
        );
        self.save_meta_map(profile_index, &meta_map)?;
        Ok(())
    }

    pub fn update_tokens(
        &self,
        profile_index: i64,
        connection_id: &str,
        access_token: &str,
        refresh_token: Option<&str>,
    ) -> Result<(), AppError> {
        if access_token.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "access_token cannot be blank".to_owned(),
            ));
        }
        let token_key = server_token_vault_key(profile_index, connection_id)?;
        let refresh_key = server_refresh_token_vault_key(profile_index, connection_id)?;
        let exists = self.storage.with_conn(|conn| {
            let found: i64 = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM media_servers WHERE profile_index = ?1 AND connection_id = ?2)",
                (profile_index, connection_id),
                |row| row.get(0),
            )?;
            Ok(found != 0)
        })?;
        if !exists {
            return Err(AppError::NotFound(format!(
                "server connection '{connection_id}' not found for profile {profile_index}"
            )));
        }
        if let Some(rt) = refresh_token.filter(|s| !s.trim().is_empty()) {
            self.storage.vault().set_secret(&refresh_key, rt)?;
        }
        self.storage.vault().set_secret(&token_key, access_token)?;
        Ok(())
    }

    pub fn list(&self, profile_index: i64) -> Result<Vec<ServerConnection>, AppError> {
        let meta_map = self.load_meta_map(profile_index)?;
        let rows = self.storage.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT connection_id, provider_id, name, address, user_name,
                        enabled, use_catalog_metadata, import_watch_state, libraries_json, credential_ref
                 FROM media_servers
                 WHERE profile_index = ?1
                 ORDER BY name ASC, connection_id ASC",
            )?;
            let mapped = stmt.query_map([profile_index], |row| {
                let connection_id: String = row.get(0)?;
                let provider_id: String = row.get(1)?;
                let name: String = row.get(2)?;
                let address: String = row.get(3)?;
                let user_name: Option<String> = row.get(4)?;
                let enabled: i64 = row.get(5)?;
                let use_catalog_metadata: i64 = row.get(6)?;
                let import_watch_state: i64 = row.get(7)?;
                let libraries_json: String = row.get(8)?;
                let credential_ref: String = row.get(9)?;
                Ok((
                    connection_id,
                    provider_id,
                    name,
                    address,
                    user_name.unwrap_or_default(),
                    enabled != 0,
                    use_catalog_metadata != 0,
                    import_watch_state != 0,
                    libraries_json,
                    credential_ref,
                ))
            })?;
            let mut out = Vec::new();
            for item in mapped {
                out.push(item?);
            }
            Ok(out)
        })?;

        let mut connections = Vec::with_capacity(rows.len());
        for (
            connection_id,
            provider_id,
            name,
            address,
            user_name,
            enabled,
            use_catalog_metadata,
            import_watch_state,
            libraries_json,
            credential_ref,
        ) in rows
        {
            let libraries: Vec<ServerLibrary> = serde_json::from_str(&libraries_json)?;
            let meta = meta_map.get(&connection_id);
            connections.push(ServerConnection {
                id: connection_id,
                provider_id,
                name,
                address,
                remote_server_id: meta.map(|m| m.remote_server_id.clone()).unwrap_or_default(),
                remote_user_id: meta.map(|m| m.remote_user_id.clone()).unwrap_or_default(),
                user_name,
                credential_ref,
                libraries,
                enabled,
                use_catalog_metadata,
                import_watch_state,
            });
        }
        Ok(connections)
    }

    pub fn get(
        &self,
        profile_index: i64,
        connection_id: &str,
    ) -> Result<Option<ServerConnection>, AppError> {
        Ok(self
            .list(profile_index)?
            .into_iter()
            .find(|c| c.id == connection_id))
    }

    pub fn load_tokens(
        &self,
        profile_index: i64,
        connection_id: &str,
    ) -> Result<(Option<String>, Option<String>), AppError> {
        let token_key = server_token_vault_key(profile_index, connection_id)?;
        let refresh_key = server_refresh_token_vault_key(profile_index, connection_id)?;
        Ok((
            self.storage.vault().get_secret(&token_key)?,
            self.storage.vault().get_secret(&refresh_key)?,
        ))
    }

    pub fn load_session(
        &self,
        profile_index: i64,
        connection_id: &str,
    ) -> Result<Option<ServerSession>, AppError> {
        let Some(connection) = self.get(profile_index, connection_id)? else {
            return Ok(None);
        };
        let (token, refresh_token) = self.load_tokens(profile_index, connection_id)?;
        let Some(token) = token else {
            return Ok(None);
        };
        Ok(Some(ServerSession {
            connection,
            token,
            refresh_token,
        }))
    }

    pub fn set_enabled(
        &self,
        profile_index: i64,
        connection_id: &str,
        enabled: bool,
    ) -> Result<bool, AppError> {
        let val = i64::from(enabled);
        self.storage.with_conn(|conn| {
            let n = conn.execute(
                "UPDATE media_servers SET enabled = ?1 WHERE profile_index = ?2 AND connection_id = ?3",
                (val, profile_index, connection_id),
            )?;
            Ok(n > 0)
        })
    }

    pub fn set_libraries(
        &self,
        profile_index: i64,
        connection_id: &str,
        libraries: &[ServerLibrary],
    ) -> Result<bool, AppError> {
        let json = serde_json::to_string(libraries)?;
        self.storage.with_conn(|conn| {
            let n = conn.execute(
                "UPDATE media_servers SET libraries_json = ?1 WHERE profile_index = ?2 AND connection_id = ?3",
                (&json, profile_index, connection_id),
            )?;
            Ok(n > 0)
        })
    }

    pub fn remove(&self, profile_index: i64, connection_id: &str) -> Result<bool, AppError> {
        let token_key = server_token_vault_key(profile_index, connection_id)?;
        let refresh_key = server_refresh_token_vault_key(profile_index, connection_id)?;
        self.storage.vault().delete_secret(&token_key)?;
        self.storage.vault().delete_secret(&refresh_key)?;
        let removed = self.storage.with_conn(|conn| {
            let n = conn.execute(
                "DELETE FROM media_servers WHERE profile_index = ?1 AND connection_id = ?2",
                (profile_index, connection_id),
            )?;
            Ok(n > 0)
        })?;
        let mut meta_map = self.load_meta_map(profile_index)?;
        if meta_map.remove(connection_id).is_some() {
            self.save_meta_map(profile_index, &meta_map)?;
        }
        Ok(removed)
    }

    pub fn load_sync_state(&self, profile_index: i64) -> Result<ServerSyncState, AppError> {
        let Some(raw) = self
            .storage
            .get_profile_setting(profile_index, MEDIA_SERVER_SYNC_NAMESPACE)?
        else {
            return Ok(ServerSyncState::default());
        };
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save_sync_state(
        &self,
        profile_index: i64,
        state: &ServerSyncState,
    ) -> Result<(), AppError> {
        self.storage.ensure_profile_exists(profile_index)?;
        let payload = serde_json::to_string(state)?;
        self.storage
            .set_profile_setting(profile_index, MEDIA_SERVER_SYNC_NAMESPACE, &payload)
    }

    fn load_meta_map(
        &self,
        profile_index: i64,
    ) -> Result<BTreeMap<String, ConnectionExtraMeta>, AppError> {
        let Some(raw) = self
            .storage
            .get_profile_setting(profile_index, MEDIA_SERVER_META_NAMESPACE)?
        else {
            return Ok(BTreeMap::new());
        };
        Ok(serde_json::from_str(&raw)?)
    }

    fn save_meta_map(
        &self,
        profile_index: i64,
        map: &BTreeMap<String, ConnectionExtraMeta>,
    ) -> Result<(), AppError> {
        let payload = serde_json::to_string(map)?;
        self.storage
            .set_profile_setting(profile_index, MEDIA_SERVER_META_NAMESPACE, &payload)
    }
}

pub fn connection_to_synced(connection: &ServerConnection, token: String) -> SyncedServer {
    SyncedServer {
        id: connection.id.clone(),
        provider_id: connection.provider_id.clone(),
        name: connection.name.clone(),
        address: connection.address.clone(),
        remote_server_id: connection.remote_server_id.clone(),
        remote_user_id: connection.remote_user_id.clone(),
        user_name: connection.user_name.clone(),
        token,
        libraries: connection
            .libraries
            .iter()
            .map(|l| SyncedLibrary {
                id: l.id.clone(),
                name: l.name.clone(),
                kind: l.kind.content_type().to_owned(),
                selected: l.selected,
            })
            .collect(),
        enabled: connection.enabled,
        use_catalog_metadata: connection.use_catalog_metadata,
        import_watch_state: Some(connection.import_watch_state),
    }
}

pub fn synced_to_connection(
    synced: &SyncedServer,
    id: String,
    credential_ref: String,
) -> ServerConnection {
    ServerConnection {
        id,
        provider_id: synced.provider_id.clone(),
        name: synced.name.clone(),
        address: synced.address.clone(),
        remote_server_id: synced.remote_server_id.clone(),
        remote_user_id: synced.remote_user_id.clone(),
        user_name: synced.user_name.clone(),
        credential_ref,
        libraries: synced
            .libraries
            .iter()
            .filter_map(|l| {
                let kind = ServerMediaKind::from_content_type(Some(&l.kind))?;
                Some(ServerLibrary {
                    id: l.id.clone(),
                    name: l.name.clone(),
                    kind,
                    selected: l.selected,
                })
            })
            .collect(),
        enabled: synced.enabled,
        use_catalog_metadata: synced.use_catalog_metadata,
        import_watch_state: synced.import_watch_state.unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuvio_core::{AppPaths, MasterKeyProvider};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct MemKeyProvider;

    impl MasterKeyProvider for MemKeyProvider {
        fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
            Ok(Some([0x22u8; 32]))
        }
        fn set_key(&self, _key: &[u8; 32]) -> Result<(), AppError> {
            Ok(())
        }
        fn delete_key(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[test]
    fn update_tokens_rejects_missing_connection_without_writing_vault() {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "nuvio_server_store_test_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = AppPaths::from_roots(root.join("data"), root.join("cache"), None);
        let storage = Arc::new(AppStorage::open_with_key_provider(paths, Arc::new(MemKeyProvider)).unwrap());
        let store = ServerStore::new(Arc::clone(&storage));

        let err = store
            .update_tokens(1, "missing-conn", "tok-1", Some("ref-1"))
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound(_)), "expected NotFound, got {err:?}");
        assert_eq!(store.load_tokens(1, "missing-conn").unwrap(), (None, None));

        let conn = ServerConnection {
            id: "conn-1".to_owned(),
            provider_id: "silo".to_owned(),
            name: "Home".to_owned(),
            address: "http://127.0.0.1:8080".to_owned(),
            remote_server_id: "srv-1".to_owned(),
            remote_user_id: "u-1".to_owned(),
            user_name: "Alice".to_owned(),
            credential_ref: String::new(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: false,
        };
        store.save(1, &conn, "tok-old", Some("ref-old")).unwrap();
        store.update_tokens(1, "conn-1", "tok-new", Some("ref-new")).unwrap();
        assert_eq!(
            store.load_tokens(1, "conn-1").unwrap(),
            (Some("tok-new".to_owned()), Some("ref-new".to_owned()))
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
