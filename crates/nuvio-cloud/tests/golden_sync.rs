//! Golden offline HTTP/1.1 integration & unit tests for Track 2C cloud sync engine.
//! Uses in-process `tokio::net::TcpListener` mock server (zero live network).

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nuvio_cloud::*;
use nuvio_core::{AppError, AppPaths, AppStorage, MasterKeyProvider, RuntimeConfig};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

struct MemKeyProvider(Mutex<Option<[u8; 32]>>);

impl MemKeyProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Some([0x42u8; 32]))))
    }
}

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

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nuvio_sync_golden_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn open_storage(&self, key_provider: Arc<MemKeyProvider>) -> Arc<AppStorage> {
        let paths = AppPaths::from_roots(self.0.join("data"), self.0.join("cache"), None);
        Arc::new(AppStorage::open_with_key_provider(paths, key_provider).unwrap())
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
struct CapturedReq {
    target: String,
    body: String,
}

#[derive(Debug, Clone)]
struct MockResp {
    status: u16,
    body: Vec<u8>,
}

impl MockResp {
    fn json(status: u16, value: Value) -> Self {
        Self {
            status,
            body: serde_json::to_vec(&value).unwrap(),
        }
    }

    fn empty(status: u16) -> Self {
        Self {
            status,
            body: Vec::new(),
        }
    }
}

struct MockHttpServer {
    base_url: String,
    captured: Arc<Mutex<Vec<CapturedReq>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl MockHttpServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(CapturedReq) -> MockResp + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_clone = captured.clone();
        let handler = Arc::new(handler);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let captured = captured_clone.clone();
                let handler = handler.clone();
                tokio::spawn(async move {
                    let _ = handle_conn(stream, captured, handler).await;
                });
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            captured,
            handle,
        }
    }

    fn requests(&self) -> Vec<CapturedReq> {
        self.captured.lock().unwrap().clone()
    }

    fn clear_requests(&self) {
        self.captured.lock().unwrap().clear();
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn handle_conn<F>(
    mut stream: TcpStream,
    captured: Arc<Mutex<Vec<CapturedReq>>>,
    handler: Arc<F>,
) -> std::io::Result<()>
where
    F: Fn(CapturedReq) -> MockResp + Send + Sync + 'static,
{
    loop {
        let mut buf = Vec::with_capacity(4096);
        let mut tmp = [0u8; 2048];
        let header_end = loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let mut lines = header_str.split("\r\n");
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let _method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("").to_owned();
        let mut content_len: usize = 0;
        for line in lines {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("content-length")
            {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
        while buf.len() < header_end + content_len {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = String::from_utf8_lossy(&buf[header_end..header_end + content_len]).into_owned();
        let req = CapturedReq {
            target,
            body,
        };
        captured.lock().unwrap().push(req.clone());
        let resp = handler(req);
        let header = format!(
            "HTTP/1.1 {} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            resp.status,
            resp.body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(&resp.body).await?;
        stream.flush().await?;
        return Ok(());
    }
}

async fn make_signed_in_env(
    server_url: &str,
    storage: Arc<AppStorage>,
    user_id: &str,
) -> (Arc<SupabaseClient>, Arc<AuthRepository>, Arc<ProfileRepository>) {
    let runtime_cfg = RuntimeConfig {
        supabase_url: server_url.to_owned(),
        supabase_anon_key: "anon-key-test".to_owned(),
        ..Default::default()
    };
    let server_store = Arc::new(ServerConfigurationStore::new(storage.clone(), &runtime_cfg));
    let cfg = server_store.load_active().await.unwrap();
    let rate_limiter = Arc::new(BackendRateLimitCoordinator::new());
    let client = SupabaseClient::new(cfg, storage.clone(), rate_limiter).unwrap();
    let auth_repo = AuthRepository::new(client.clone(), storage.clone(), server_store);
    let session = AuthSession {
        access_token: "access-token-1".to_owned(),
        refresh_token: "refresh-token-1".to_owned(),
        token_type: "bearer".to_owned(),
        expires_in: 3600,
        expires_at: None,
        user: AuthUser {
            id: user_id.to_owned(),
            email: Some(format!("{user_id}@example.com")),
            role: Some("authenticated".to_owned()),
        },
    };
    auth_repo.import_session(session).await.unwrap();
    let profile_repo = ProfileRepository::new(client.clone(), auth_repo.clone(), storage);
    (client, auth_repo, profile_repo)
}

fn build_services(
    client: &Arc<SupabaseClient>,
    auth_repo: &Arc<AuthRepository>,
    profile_repo: &Arc<ProfileRepository>,
    storage: &Arc<AppStorage>,
) -> SyncServices {
    let creds = ProviderCredentialSync::new(
        client.clone(),
        auth_repo.clone(),
        profile_repo.clone(),
        storage.clone(),
    );
    let settings = ProfileSettingsSync::with_credentials_sync(
        client.clone(),
        auth_repo.clone(),
        profile_repo.clone(),
        storage.clone(),
        creds.clone(),
    );
    SyncServices {
        profile_settings: settings,
        provider_credentials: creds,
        addons: AddonsSync::new(
            client.clone(),
            auth_repo.clone(),
            profile_repo.clone(),
            storage.clone(),
        ),
        plugins: PluginsSync::new(
            client.clone(),
            auth_repo.clone(),
            profile_repo.clone(),
            storage.clone(),
        ),
        library: LibrarySync::new(
            client.clone(),
            auth_repo.clone(),
            profile_repo.clone(),
            storage.clone(),
        ),
        watch_progress: WatchProgressSync::new(
            client.clone(),
            auth_repo.clone(),
            profile_repo.clone(),
            storage.clone(),
        ),
        watched: WatchedSync::new(
            client.clone(),
            auth_repo.clone(),
            profile_repo.clone(),
            storage.clone(),
        ),
        collections: CollectionSync::new(
            client.clone(),
            auth_repo.clone(),
            profile_repo.clone(),
            storage.clone(),
        ),
        home_catalog_settings: HomeCatalogSettingsSync::new(
            client.clone(),
            auth_repo.clone(),
            profile_repo.clone(),
            storage.clone(),
        ),
        media_servers: MediaServerSync::new(
            client.clone(),
            auth_repo.clone(),
            profile_repo.clone(),
            storage.clone(),
        ),
    }
}

// ============================================================================
// 1. MobileProfileSettingsBlob v4 golden round-trip + credential policy + echo suppression
// ============================================================================

#[tokio::test]
async fn settings_blob_v4_round_trip_credential_policy_and_echo_suppression() {
    let remote_blob_store: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let remote_clone = remote_blob_store.clone();
    let server = MockHttpServer::start(move |req| {
        if req.target.ends_with("/rpc/sync_push_profile_settings_blob") {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(body["p_platform"], "desktop");
            *remote_clone.lock().unwrap() = Some(body["p_settings_json"].clone());
            MockResp::empty(204)
        } else if req.target.ends_with("/rpc/sync_pull_profile_settings_blob") {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(body["p_platform"], "desktop");
            let current = remote_clone.lock().unwrap().clone();
            match current {
                Some(settings_json) => MockResp::json(
                    200,
                    json!([{ "profile_id": 1, "settings_json": settings_json }]),
                ),
                None => MockResp::json(200, json!([])),
            }
        } else {
            MockResp::json(200, json!([]))
        }
    })
    .await;

    let tmp = TestDir::new("settings_v4");
    let storage = tmp.open_storage(MemKeyProvider::new());
    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "user-1").await;
    let settings_sync = ProfileSettingsSync::new(
        client.clone(),
        auth_repo.clone(),
        profile_repo.clone(),
        storage.clone(),
    );

    // Build blob containing all 16 keys + all 5 typed envelope variants + omitted & secret keys.
    let mut theme = Map::new();
    theme.insert("palette".into(), encode_sync_string("gold"));
    theme.insert("amoled".into(), encode_sync_boolean(true));
    theme.insert("scale_pct".into(), encode_sync_int(108));
    theme.insert("opacity".into(), encode_sync_float(0.75));
    theme.insert(
        "pinned_tabs".into(),
        encode_sync_string_set([" z ", "a", "", "   ", "a", "m"]),
    );
    theme.insert("selected_app_language".into(), encode_sync_string("ar"));

    assert_eq!(decode_sync_string(&theme, "palette").as_deref(), Some("gold"));
    assert_eq!(decode_sync_boolean(&theme, "amoled"), Some(true));
    assert_eq!(decode_sync_int(&theme, "scale_pct"), Some(108));
    assert!((decode_sync_float(&theme, "opacity").unwrap() - 0.75).abs() < 1e-6);
    assert_eq!(
        decode_sync_string_set(&theme, "pinned_tabs").unwrap(),
        vec!["a", "m", "z"]
    );

    let mut player = Map::new();
    player.insert("speed".into(), encode_sync_float(1.25));
    player.insert("animeskip_client_id".into(), encode_sync_string("local-as-id"));
    player.insert("introdb_api_key".into(), encode_sync_string("local-intro-key"));

    let mut badges = Map::new();
    badges.insert("show_hdr".into(), encode_sync_boolean(true));
    badges.insert("show_addon_logo".into(), encode_sync_boolean(true));

    let mut debrid = Map::new();
    debrid.insert("enabled".into(), encode_sync_boolean(true));
    debrid.insert("debrid_torbox_api_key".into(), encode_sync_string("tb-secret"));
    debrid.insert("debrid_premiumize_api_key".into(), encode_sync_string("pm-secret"));
    debrid.insert("debrid_real_debrid_api_key".into(), encode_sync_string("rd-secret"));

    let mut tmdb = Map::new();
    tmdb.insert("enrich".into(), encode_sync_boolean(true));
    tmdb.insert("tmdb_api_key".into(), encode_sync_string("tmdb-local-secret"));

    let mut mdblist = Map::new();
    mdblist.insert("ratings".into(), encode_sync_boolean(true));
    mdblist.insert("mdblist_api_key".into(), encode_sync_string("mdb-local-secret"));

    let mut trakt_comments = Map::new();
    trakt_comments.insert("trakt_comments_enabled".into(), encode_sync_boolean(true));

    let blob = MobileProfileSettingsBlob {
        version: 4,
        features: MobileProfileSettingsFeatures {
            theme_settings: theme,
            poster_card_style_settings_payload: r#"{"radius":12}"#.into(),
            custom_poster_url_pattern: "https://posters.example/{id}".into(),
            custom_poster_enabled_screens: "home,details".into(),
            card_depth_style_settings_payload: r#"{"depth":2}"#.into(),
            player_settings: player,
            stream_badge_settings: badges,
            debrid_settings: debrid,
            tmdb_settings: tmdb,
            mdblist_settings: mdblist,
            meta_screen_settings_payload: r#"{"sections":["OVERVIEW"]}"#.into(),
            collection_mobile_settings_payload: r#"{"layout":"rows"}"#.into(),
            continue_watching_settings_payload: r#"{"mode":"default"}"#.into(),
            trakt_settings_payload: r#"{"days":60}"#.into(),
            trakt_comments_settings: trakt_comments,
            notifications_settings: NotificationsSettingsPayload {
                episode_release_alerts_enabled: true,
            },
        },
    };
    settings_sync.save_local_blob(1, &blob).await.unwrap();
    assert!(settings_sync.push_current(1).await.unwrap());

    // Assert exact 16 keys and all stripped fields on push.
    let pushed = remote_blob_store.lock().unwrap().clone().unwrap();
    assert_eq!(pushed["version"], 4);
    let features = pushed["features"].as_object().unwrap();
    assert_eq!(features.len(), 16);
    for key in [
        "theme_settings",
        "poster_card_style_settings_payload",
        "custom_poster_url_pattern",
        "custom_poster_enabled_screens",
        "card_depth_style_settings_payload",
        "player_settings",
        "stream_badge_settings",
        "debrid_settings",
        "tmdb_settings",
        "mdblist_settings",
        "meta_screen_settings_payload",
        "collection_mobile_settings_payload",
        "continue_watching_settings_payload",
        "trakt_settings_payload",
        "trakt_comments_settings",
        "notifications_settings",
    ] {
        assert!(features.contains_key(key), "missing key {key}");
    }
    assert!(features["theme_settings"].get("selected_app_language").is_none());
    assert!(features["stream_badge_settings"].get("show_addon_logo").is_none());
    assert!(features["player_settings"].get("animeskip_client_id").is_none());
    assert!(features["player_settings"].get("introdb_api_key").is_none());
    assert!(features["debrid_settings"].get("debrid_torbox_api_key").is_none());
    assert!(features["debrid_settings"].get("debrid_premiumize_api_key").is_none());
    assert!(features["debrid_settings"].get("debrid_real_debrid_api_key").is_none());
    assert!(features["tmdb_settings"].get("tmdb_api_key").is_none());
    assert!(features["mdblist_settings"].get("mdblist_api_key").is_none());

    // Inject remote change INCLUDING malicious/stale remote credential keys including tmdb_api_key.
    {
        let mut guard = remote_blob_store.lock().unwrap();
        let obj = guard.as_mut().unwrap();
        obj["features"]["theme_settings"]["palette"] = encode_sync_string("emerald");
        obj["features"]["theme_settings"]["selected_app_language"] = encode_sync_string("fr");
        obj["features"]["stream_badge_settings"]["show_addon_logo"] = encode_sync_boolean(false);
        obj["features"]["player_settings"]["animeskip_client_id"] = encode_sync_string("REMOTE-BAD");
        obj["features"]["player_settings"]["introdb_api_key"] = encode_sync_string("REMOTE-BAD");
        obj["features"]["debrid_settings"]["debrid_torbox_api_key"] = encode_sync_string("REMOTE-BAD");
        obj["features"]["debrid_settings"]["debrid_premiumize_api_key"] = encode_sync_string("REMOTE-BAD");
        obj["features"]["debrid_settings"]["debrid_real_debrid_api_key"] = encode_sync_string("REMOTE-BAD");
        obj["features"]["mdblist_settings"]["mdblist_api_key"] = encode_sync_string("REMOTE-BAD");
        obj["features"]["tmdb_settings"]["tmdb_api_key"] = encode_sync_string("REMOTE-BAD-TMDB");
    }

    server.clear_requests();
    assert!(settings_sync.pull(1).await.unwrap());
    let local_after = settings_sync.export_local_blob(1).await.unwrap();
    assert_eq!(
        decode_sync_string(&local_after.features.theme_settings, "palette").as_deref(),
        Some("emerald")
    );
    // Omitted keys preserved locally.
    assert_eq!(
        decode_sync_string(&local_after.features.theme_settings, "selected_app_language").as_deref(),
        Some("ar")
    );
    assert_eq!(
        decode_sync_boolean(&local_after.features.stream_badge_settings, "show_addon_logo"),
        Some(true)
    );
    // Non-TMDB local credential keys preserved; remote overwritten values ignored.
    assert_eq!(
        decode_sync_string(&local_after.features.player_settings, "animeskip_client_id").as_deref(),
        Some("local-as-id")
    );
    assert_eq!(
        decode_sync_string(&local_after.features.player_settings, "introdb_api_key").as_deref(),
        Some("local-intro-key")
    );
    assert_eq!(
        decode_sync_string(&local_after.features.debrid_settings, "debrid_torbox_api_key").as_deref(),
        Some("tb-secret")
    );
    assert_eq!(
        decode_sync_string(&local_after.features.debrid_settings, "debrid_premiumize_api_key").as_deref(),
        Some("pm-secret")
    );
    assert_eq!(
        decode_sync_string(&local_after.features.debrid_settings, "debrid_real_debrid_api_key").as_deref(),
        Some("rd-secret")
    );
    assert_eq!(
        decode_sync_string(&local_after.features.mdblist_settings, "mdblist_api_key").as_deref(),
        Some("mdb-local-secret")
    );
    // tmdb_api_key stripped in BOTH directions (neither remote nor local retained!).
    assert!(local_after.features.tmdb_settings.get("tmdb_api_key").is_none());

    // skip_next_push_signature suppresses echo push right after pull!
    assert!(settings_sync.skip_next_push_signature().is_some());
    server.clear_requests();
    assert!(!settings_sync.push_current(1).await.unwrap());
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.target.ends_with("/rpc/sync_push_profile_settings_blob"))
    );

    // Profile switch also suppresses spurious echo push.
    profile_repo.switch_to_profile(1).await.unwrap();
    settings_sync.on_profile_changed(1).await;
    assert!(!settings_sync.push_current(1).await.unwrap());
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.target.ends_with("/rpc/sync_push_profile_settings_blob"))
    );
}

// ============================================================================
// 2. ProviderCredentialSync (`P0-14` persisted empty-remote-wipe guard)
// ============================================================================

#[tokio::test]
async fn provider_credentials_p0_14_guard_and_vault_isolation() {
    let remote_rows: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let remote_clone = remote_rows.clone();
    let server = MockHttpServer::start(move |req| {
        if req.target.ends_with("/rpc/sync_pull_provider_credentials") {
            MockResp::json(200, Value::Array(remote_clone.lock().unwrap().clone()))
        } else if req.target.ends_with("/rpc/sync_push_provider_credentials") {
            MockResp::empty(204)
        } else {
            MockResp::json(200, json!([]))
        }
    })
    .await;

    let tmp = TestDir::new("creds_p0_14");
    let kp = MemKeyProvider::new();
    let storage = tmp.open_storage(kp.clone());
    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "acct-a").await;
    let creds = ProviderCredentialSync::new(
        client.clone(),
        auth_repo.clone(),
        profile_repo.clone(),
        storage.clone(),
    );

    // Verify exact c1 §4.2 vault key mapping & field names.
    assert_eq!(credential_vault_key(1, PROVIDER_TMDB).unwrap(), "p1:provider:tmdb_api_key");
    assert_eq!(credential_vault_key(1, PROVIDER_MDBLIST).unwrap(), "p1:provider:mdblist_api_key");
    assert_eq!(credential_vault_key(1, PROVIDER_ANIMESKIP).unwrap(), "p1:provider:animeskip_client_id");
    assert_eq!(credential_vault_key(1, PROVIDER_INTRODB).unwrap(), "p1:provider:introdb_api_key");
    assert_eq!(credential_vault_key(1, PROVIDER_DEBRID_TORBOX).unwrap(), "p1:debrid:torbox_api_key");
    assert_eq!(credential_vault_key(1, PROVIDER_DEBRID_PREMIUMIZE).unwrap(), "p1:debrid:premiumize_api_key");
    assert_eq!(credential_vault_key(1, PROVIDER_DEBRID_REALDEBRID).unwrap(), "p1:debrid:realdebrid_api_key");
    assert_eq!(provider_credential_field(PROVIDER_ANIMESKIP), "client_id");
    assert_eq!(provider_credential_field(PROVIDER_TMDB), "api_key");

    // (a) Fresh profile with local TMDB key + empty remote pull -> PRESERVES local key!
    storage
        .vault()
        .set_secret("p1:provider:tmdb_api_key", "LOCAL_TMDB_SECRET_999")
        .unwrap();
    creds.sync_from_remote(1).await.unwrap();
    assert_eq!(
        creds.get_local_credential(1, PROVIDER_TMDB).await.unwrap().as_deref(),
        Some("LOCAL_TMDB_SECRET_999")
    );

    // Verify ZERO plaintext secret exists in SQLite database file bytes.
    let db_bytes = fs::read(storage.paths().db_path()).unwrap();
    assert!(!db_bytes.windows(17).any(|w| w == b"LOCAL_TMDB_SECRET"));

    // (b) Non-empty remote pull establishes persisted baseline (surviving restart!),
    // then subsequent empty remote pull when NOT dirty -> clears local key!
    *remote_rows.lock().unwrap() = vec![
        json!({ "provider": "tmdb", "credential_json": { "api_key": "REMOTE_TMDB_ESTABLISHED" } }),
        json!({ "provider": "animeskip", "credential_json": { "client_id": "AS_CLIENT_123" } }),
    ];
    assert!(creds.sync_from_remote(1).await.unwrap());
    assert_eq!(
        creds.get_local_credential(1, PROVIDER_TMDB).await.unwrap().as_deref(),
        Some("REMOTE_TMDB_ESTABLISHED")
    );
    assert_eq!(
        creds.get_local_credential(1, PROVIDER_ANIMESKIP).await.unwrap().as_deref(),
        Some("AS_CLIENT_123")
    );
    let baseline = creds.get_baseline(1, PROVIDER_TMDB).await.unwrap().unwrap();
    assert!(baseline.established_non_empty_remote);
    assert!(!baseline.local_dirty);
    assert_eq!(baseline.last_synced_sha256, sha256_hex("REMOTE_TMDB_ESTABLISHED"));

    // Simulate app restart by reopening AppStorage + new ProviderCredentialSync instance.
    drop(creds);
    drop(profile_repo);
    drop(auth_repo);
    drop(client);
    drop(storage);

    let storage2 = tmp.open_storage(kp.clone());
    let (client2, auth_repo2, profile_repo2) =
        make_signed_in_env(&server.base_url, storage2.clone(), "acct-a").await;
    let creds2 = ProviderCredentialSync::new(
        client2.clone(),
        auth_repo2.clone(),
        profile_repo2.clone(),
        storage2.clone(),
    );

    // Remote now returns empty for TMDB -> baseline persisted across restart authorizes wipe!
    *remote_rows.lock().unwrap() = vec![
        json!({ "provider": "tmdb", "credential_json": { "api_key": "" } }),
        json!({ "provider": "animeskip", "credential_json": { "client_id": "AS_CLIENT_123" } }),
    ];
    assert!(creds2.sync_from_remote(1).await.unwrap());
    assert_eq!(creds2.get_local_credential(1, PROVIDER_TMDB).await.unwrap(), None);
    assert_eq!(
        creds2.get_local_credential(1, PROVIDER_ANIMESKIP).await.unwrap().as_deref(),
        Some("AS_CLIENT_123")
    );

    // (c) If local is DIRTY, empty remote pull preserves local key!
    *remote_rows.lock().unwrap() = vec![
        json!({ "provider": "tmdb", "credential_json": { "api_key": "ESTABLISHED_2" } }),
    ];
    creds2.sync_from_remote(1).await.unwrap();
    creds2.set_local_credential(1, PROVIDER_TMDB, "DIRTY_LOCAL_EDIT").await.unwrap();
    *remote_rows.lock().unwrap() = vec![];
    creds2.sync_from_remote(1).await.unwrap();
    assert_eq!(
        creds2.get_local_credential(1, PROVIDER_TMDB).await.unwrap().as_deref(),
        Some("DIRTY_LOCAL_EDIT")
    );

    // Deliberate clear marks dirty and clears vault key.
    creds2.explicit_clear_local_credential(1, PROVIDER_TMDB).await.unwrap();
    assert_eq!(creds2.get_local_credential(1, PROVIDER_TMDB).await.unwrap(), None);
    assert!(creds2.get_baseline(1, PROVIDER_TMDB).await.unwrap().unwrap().local_dirty);

    // (d) Switching accounts clears persisted baselines so Account B's local key is protected!
    creds2.clear_account_state().await.unwrap();
    let (client_b, auth_b, profile_b) =
        make_signed_in_env(&server.base_url, storage2.clone(), "acct-b").await;
    let creds_b = ProviderCredentialSync::new(client_b, auth_b, profile_b, storage2.clone());
    storage2
        .vault()
        .set_secret("p1:provider:tmdb_api_key", "ACCT_B_PROTECTED_KEY")
        .unwrap();
    *remote_rows.lock().unwrap() = vec![];
    creds_b.sync_from_remote(1).await.unwrap();
    assert_eq!(
        creds_b.get_local_credential(1, PROVIDER_TMDB).await.unwrap().as_deref(),
        Some("ACCT_B_PROTECTED_KEY")
    );
}

// ============================================================================
// 3. PluginsSync (`P0-06`): anon guard, debounce, profile switch drop, PGRST202 fallback, echo hash
// ============================================================================

#[tokio::test]
async fn plugins_sync_p0_06_safety_and_pgrst202_fallback() {
    let push_calls = Arc::new(AtomicUsize::new(0));
    let push_calls_clone = push_calls.clone();
    let server = MockHttpServer::start(move |req| {
        if req.target.starts_with("/rest/v1/plugins") {
            MockResp::json(
                200,
                json!([
                    { "url": "https://p1.example/manifest.json", "name": "P1", "enabled": true, "sort_order": 0 }
                ]),
            )
        } else if req.target.ends_with("/rpc/sync_push_plugins") {
            let n = push_calls_clone.fetch_add(1, Ordering::SeqCst);
            let body: Value = serde_json::from_str(&req.body).unwrap();
            if n == 0 && body.get("p_origin_client_id").is_some() {
                // Legacy server rejects p_origin_client_id with PGRST202.
                MockResp::json(
                    404,
                    json!({ "code": "PGRST202", "message": "function not found" }),
                )
            } else {
                MockResp::empty(204)
            }
        } else {
            MockResp::json(200, json!([]))
        }
    })
    .await;

    let tmp = TestDir::new("plugins_p0_06");
    let storage = tmp.open_storage(MemKeyProvider::new());
    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "user-1").await;
    let plugins_sync = PluginsSync::new(
        client.clone(),
        auth_repo.clone(),
        profile_repo.clone(),
        storage.clone(),
    );

    // 1. Echo pull sets canonical hash -> push_current is suppressed!
    let pulled = plugins_sync.pull(1).await.unwrap();
    assert_eq!(pulled.len(), 1);
    assert!(plugins_sync.skip_next_push_signature().is_some());
    server.clear_requests();
    assert!(!plugins_sync.push_current(1).await.unwrap());
    assert!(server.requests().is_empty());

    // 2. Local mutation changes canonical hash -> push runs, sends p_origin_client_id,
    // gets PGRST202, retries WITHOUT p_origin_client_id, and caches fallback!
    storage
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO plugins (profile_index, manifest_url, name, enabled, sort_order)
                 VALUES (1, 'https://p2.example/manifest.json', 'P2', 1, 1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(client.supports_plugins_origin_client_id());
    assert!(plugins_sync.push_current(1).await.unwrap());
    assert!(!client.supports_plugins_origin_client_id());
    let reqs = server.requests();
    assert_eq!(reqs.len(), 2);
    let first: Value = serde_json::from_str(&reqs[0].body).unwrap();
    let second: Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert!(first.get("p_origin_client_id").is_some());
    assert!(second.get("p_origin_client_id").is_none());

    // 3. Debounce coalesces rapid updates & drops stale push if profile switches mid-debounce!
    server.clear_requests();
    let h1 = plugins_sync.schedule_push(1).await.unwrap();
    let h2 = plugins_sync.schedule_push(1).await.unwrap();
    profile_repo.switch_to_profile(2).await.unwrap();
    assert!(!h1.await.unwrap());
    assert!(!h2.await.unwrap());
    assert!(server.requests().is_empty());

    // 4. Anonymous guest skips pull & push!
    auth_repo.sign_in_anonymously().await.unwrap();
    profile_repo.switch_to_profile(1).await.unwrap();
    server.clear_requests();
    assert!(plugins_sync.pull(1).await.unwrap().is_empty());
    assert!(!plugins_sync.push_current(1).await.unwrap());
    assert!(server.requests().is_empty());
}

// ============================================================================
// 4. Library, WatchProgress, Watched, Collection, HomeCatalog, Calendar, MediaServers
// ============================================================================

#[tokio::test]
async fn library_chunking_srv1_exclusion_and_dirty_preservation() {
    let server = MockHttpServer::start(move |req| {
        if req.target.ends_with("/rpc/sync_get_library_delta_cursor") {
            MockResp::json(200, json!(10))
        } else if req.target.ends_with("/rpc/sync_pull_library") {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            if body["p_offset"] == 0 {
                MockResp::json(
                    200,
                    json!([
                        { "content_id": "tt111", "content_type": "movie", "name": "Remote One", "added_at": 100 }
                    ]),
                )
            } else {
                MockResp::json(200, json!([]))
            }
        } else if req.target.ends_with("/rpc/sync_pull_library_delta") {
            MockResp::json(
                200,
                json!([
                    { "event_id": 11, "operation": "delete", "content_id": "tt_dirty", "content_type": "movie" },
                    { "event_id": 12, "operation": "upsert", "content_id": "tt222", "content_type": "series", "name": "Delta Show", "added_at": 200 }
                ]),
            )
        } else {
            MockResp::empty(204)
        }
    })
    .await;

    let tmp = TestDir::new("library");
    let storage = tmp.open_storage(MemKeyProvider::new());
    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "user-1").await;
    let lib = LibrarySync::new(client, auth_repo, profile_repo, storage.clone());

    // Seed dirty local item -> must survive bootstrap AND delta delete!
    storage
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO library_items (profile_index, content_id, content_type, name, added_at, dirty)
                 VALUES (1, 'tt_dirty', 'movie', 'Local Dirty', 999, 1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    // Bootstrap pull + delta pull.
    assert!(lib.pull(1).await.unwrap());
    assert!(lib.pull(1).await.unwrap());

    let ids: Vec<String> = storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT content_id FROM library_items ORDER BY content_id")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.filter_map(Result::ok).collect())
        })
        .unwrap();
    assert_eq!(ids, vec!["tt111", "tt222", "tt_dirty"]);

    // Push 550 real items + 2 srv1:* items -> must send 2 batches (500 + 50) and drop srv1:*.
    server.clear_requests();
    let mut items: Vec<LibrarySyncItem> = (0..550)
        .map(|i| LibrarySyncItem {
            content_id: format!("tt{i:07}"),
            content_type: "movie".into(),
            name: format!("M{i}"),
            poster: None,
            poster_shape: "POSTER".into(),
            background: None,
            logo: None,
            description: None,
            release_info: None,
            imdb_rating: None,
            genres: vec![],
            addon_base_url: None,
            added_at: i as i64,
            status: None,
            status_updated_at: None,
        })
        .collect();
    items.push(LibrarySyncItem {
        content_id: "srv1:conn1:item1".into(),
        content_type: "movie".into(),
        name: "Server Movie".into(),
        poster: None,
        poster_shape: "POSTER".into(),
        background: None,
        logo: None,
        description: None,
        release_info: None,
        imdb_rating: None,
        genres: vec![],
        addon_base_url: None,
        added_at: 1,
        status: None,
        status_updated_at: None,
    });
    assert_eq!(lib.push_items(1, &items).await.unwrap(), 550);
    let push_reqs: Vec<Value> = server
        .requests()
        .into_iter()
        .filter(|r| r.target.ends_with("/rpc/sync_push_library_items"))
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect();
    assert_eq!(push_reqs.len(), 2);
    assert_eq!(push_reqs[0]["p_items"].as_array().unwrap().len(), 500);
    assert_eq!(push_reqs[1]["p_items"].as_array().unwrap().len(), 50);

    // Delete filters srv1:* as well.
    server.clear_requests();
    let deleted = lib
        .delete_items(
            1,
            &[
                LibrarySyncKey {
                    content_id: "srv1:conn1:skip".into(),
                    content_type: "movie".into(),
                },
                LibrarySyncKey {
                    content_id: "tt999".into(),
                    content_type: "movie".into(),
                },
            ],
        )
        .await
        .unwrap();
    assert_eq!(deleted, 1);
}

#[tokio::test]
async fn watch_progress_and_watched_rules() {
    // 1_000ms conflict tolerance unit checks.
    let completed = WatchProgressRecord {
        progress_key: "k1".into(),
        content_id: "tt1".into(),
        content_type: "movie".into(),
        video_id: "tt1".into(),
        season: None,
        episode: None,
        position_ms: 940_000, // 94% -> completed, raw value preserved!
        duration_ms: 1_000_000,
        last_watched: 10_000,
        dirty: false,
    };
    let in_prog_within = WatchProgressRecord {
        position_ms: 500_000,
        last_watched: 9_000, // exactly -1_000ms -> beats completed!
        ..completed.clone()
    };
    let in_prog_too_old = WatchProgressRecord {
        position_ms: 500_000,
        last_watched: 8_999, // -1_001ms -> loses to completed!
        ..completed.clone()
    };
    assert!(should_replace_progress_snapshot_entry(&completed, &in_prog_within));
    assert!(!should_replace_progress_snapshot_entry(&completed, &in_prog_too_old));
    assert_eq!(completed.to_sync_entry().position, 940_000); // NO 94%->100% rewrite!

    // Opaque key reconciliation: unique key migrates, ambiguous stays untouched.
    let server_records = vec![
        WatchProgressSyncEntry {
            content_id: "tt_unique".into(),
            content_type: "series".into(),
            video_id: "tt_unique:1:2".into(),
            season: Some(1),
            episode: Some(2),
            position: 100,
            duration: 1000,
            last_watched: 5,
            progress_key: "opaque-srv-key".into(),
        },
        WatchProgressSyncEntry {
            content_id: "tt_ambig".into(),
            content_type: "movie".into(),
            video_id: "tt_ambig".into(),
            season: None,
            episode: None,
            position: 100,
            duration: 1000,
            last_watched: 5,
            progress_key: "opaque-a".into(),
        },
        WatchProgressSyncEntry {
            content_id: "tt_ambig".into(),
            content_type: "movie".into(),
            video_id: "tt_ambig".into(),
            season: None,
            episode: None,
            position: 100,
            duration: 1000,
            last_watched: 5,
            progress_key: "opaque-b".into(),
        },
    ];
    let local_entries = vec![
        WatchProgressRecord {
            progress_key: "tt_unique_s1e2".into(),
            content_id: "tt_unique".into(),
            content_type: "series".into(),
            video_id: "tt_unique:1:2".into(),
            season: Some(1),
            episode: Some(2),
            position_ms: 50,
            duration_ms: 1000,
            last_watched: 1,
            dirty: false,
        },
        WatchProgressRecord {
            progress_key: "tt_ambig".into(),
            content_id: "tt_ambig".into(),
            content_type: "movie".into(),
            video_id: "tt_ambig".into(),
            season: None,
            episode: None,
            position_ms: 50,
            duration_ms: 1000,
            last_watched: 1,
            dirty: false,
        },
    ];
    let rec = reconcile_local_progress_keys(&server_records, &local_entries);
    assert_eq!(rec.migrated_keys.get("tt_unique_s1e2").map(String::as_str), Some("opaque-srv-key"));
    assert_eq!(rec.entries[0].progress_key, "opaque-srv-key");
    assert_eq!(rec.entries[1].progress_key, "tt_ambig");

    // Compact watched timestamp normalization.
    assert_eq!(
        normalize_watched_marked_at_epoch_ms(20250101000000),
        parse_zoned_iso_to_epoch_ms("2025-01-01T00:00:00Z").unwrap()
    );

    // Watched type-alias delete fallback + srv1 exclusion + progress dedup.
    let server = MockHttpServer::start(move |req| {
        if req.target.ends_with("/rpc/sync_get_watched_items_delta_cursor") {
            MockResp::json(200, json!(1))
        } else if req.target.ends_with("/rpc/sync_pull_watched_items") {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(body["p_page"], 1);
            assert_eq!(body["p_page_size"], 900);
            MockResp::json(
                200,
                json!([
                    { "content_id": "tt_show", "content_type": "series", "title": "Show", "season": 1, "episode": 1, "watched_at": 100 }
                ]),
            )
        } else if req.target.ends_with("/rpc/sync_pull_watched_items_delta") {
            MockResp::json(
                200,
                json!([
                    // Delete sent with alias "anime" must delete local row stored under "series"!
                    { "event_id": 2, "operation": "delete", "content_id": "tt_show", "content_type": "anime", "season": 1, "episode": 1 }
                ]),
            )
        } else {
            MockResp::empty(204)
        }
    })
    .await;

    let tmp = TestDir::new("watch_watched");
    let storage = tmp.open_storage(MemKeyProvider::new());
    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "user-1").await;
    let wp = WatchProgressSync::new(client.clone(), auth_repo.clone(), profile_repo.clone(), storage.clone());
    let watched = WatchedSync::new(client, auth_repo, profile_repo, storage.clone());

    assert!(watched.pull(1).await.unwrap());
    assert!(watched.pull(1).await.unwrap());
    let remaining: i64 = storage
        .with_conn(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM watched_items", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(remaining, 0);

    // 5_000ms dedup & srv1:* filter on WatchProgress push.
    server.clear_requests();
    let srv_entry = WatchProgressRecord {
        content_id: "srv1:abc:1".into(),
        ..completed.clone()
    };
    assert_eq!(wp.push_entries(1, &[completed.clone(), srv_entry]).await.unwrap(), 1);
    assert_eq!(wp.push_entries(1, &[completed]).await.unwrap(), 0); // deduplicated!
}

#[tokio::test]
async fn collections_home_catalog_calendar_and_media_servers() {
    // 1. CollectionJsonPreserver preserves unknown fields at every nesting level.
    let raw = json!([{
        "id": "c1",
        "title": "Old",
        "futureColField": 42,
        "folders": [{
            "id": "f1",
            "futureFolderField": "keep-me",
            "sources": [{ "provider": "tmdb", "tmdbSourceType": "discover", "tmdbId": "9", "mediaType": "movie", "sortBy": "pop", "unknownSrc": true }],
            "catalogSources": [{ "addonId": "a1", "type": "movie", "catalogId": "top", "unknownCat": "yes" }]
        }]
    }]);
    let updated = json!([{
        "id": "c1",
        "title": "New",
        "folders": [{
            "id": "f1",
            "sources": [{ "provider": "tmdb", "tmdbSourceType": "discover", "tmdbId": "9", "mediaType": "movie", "sortBy": "pop" }],
            "catalogSources": [{ "addonId": "a1", "type": "movie", "catalogId": "top" }]
        }]
    }]);
    let merged = merge_collection_json_preserving_unknown(&raw, &updated);
    assert_eq!(merged[0]["title"], "New");
    assert_eq!(merged[0]["futureColField"], 42);
    assert_eq!(merged[0]["folders"][0]["futureFolderField"], "keep-me");
    assert_eq!(merged[0]["folders"][0]["sources"][0]["unknownSrc"], true);
    assert_eq!(merged[0]["folders"][0]["catalogSources"][0]["unknownCat"], "yes");

    // 2. HomeCatalogSettingsSync push gate + empty-remote local-order preservation + heroSourceEnabled + calendar + media servers.
    let seen_calendar_since = Arc::new(Mutex::new(None::<String>));
    let seen_since_clone = seen_calendar_since.clone();
    let refused_once = Arc::new(AtomicUsize::new(0));
    let refused_clone = refused_once.clone();
    let server = MockHttpServer::start(move |req| {
        if req.target.ends_with("/rpc/sync_pull_home_catalog_settings") {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(body["p_platform"], "home_catalog_shared");
            MockResp::json(
                200,
                json!([{ "profile_id": 1, "settings_json": { "show_catalog_type": false, "items": [], "future_mobile_key": "preserve" } }]),
            )
        } else if req.target.ends_with("/rpc/sync_pull_calendar_series") {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            *seen_since_clone.lock().unwrap() = body.get("p_since").and_then(Value::as_str).map(str::to_owned);
            MockResp::json(
                200,
                json!([
                    { "content_id": "tt_cal", "name": "Newer", "fetched_at": 200, "next_refresh_at": 300, "updated_at": "2026-06-01T12:02:00.000Z" }
                ]),
            )
        } else if req.target.ends_with("/rpc/sync_push_media_servers") {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            let srvs = body["p_servers"].as_array().unwrap();
            if srvs.iter().any(|s| s["provider_id"] == "silo") {
                refused_clone.fetch_add(1, Ordering::SeqCst);
                MockResp::json(
                    400,
                    json!({ "message": "Unsupported media server provider: silo" }),
                )
            } else {
                MockResp::empty(204)
            }
        } else if req.target.ends_with("/rpc/sync_pull_media_servers") {
            MockResp::json(200, json!([]))
        } else {
            MockResp::empty(204)
        }
    })
    .await;

    let tmp = TestDir::new("misc_entities");
    let storage = tmp.open_storage(MemKeyProvider::new());
    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "user-1").await;

    let home = HomeCatalogSettingsSync::new(client.clone(), auth_repo.clone(), profile_repo.clone(), storage.clone());
    let local_home = SyncHomeCatalogPayload {
        show_catalog_type: true,
        hide_unreleased_content: false,
        items: vec![
            SyncCatalogItem {
                addon_id: "a1".into(),
                item_type: "movie".into(),
                catalog_id: "top".into(),
                enabled: true,
                order: 0,
                custom_title: "".into(),
                is_collection: false,
                collection_id: "".into(),
                key: "a1:movie:top".into(),
                hero_source_enabled: true,
            },
            SyncCatalogItem {
                addon_id: "srv1:c1".into(),
                item_type: "movie".into(),
                catalog_id: "lib".into(),
                enabled: true,
                order: 1,
                custom_title: "".into(),
                is_collection: false,
                collection_id: "".into(),
                key: "srv1:c1:movie:lib".into(),
                hero_source_enabled: false,
            },
        ],
    };
    home.save_local(1, &local_home).await.unwrap();
    // Push MUST be blocked before initial pull!
    assert!(!home.push_current(1).await.unwrap());
    // Initial pull with empty remote `items` preserves local order & updates show_catalog_type.
    assert!(home.pull(1).await.unwrap());
    let after_home = home.load_local(1).await.unwrap();
    assert!(!after_home.show_catalog_type);
    assert_eq!(after_home.items.len(), 2);
    // Export strictly drops srv1:* catalog.
    assert_eq!(HomeCatalogSettingsSync::export_for_sync(&after_home).items.len(), 1);
    // Push merges unknown remote key (`future_mobile_key`).
    server.clear_requests();
    assert!(home.push_current(1).await.unwrap());
    let pushed_home: Value = serde_json::from_str(&server.requests()[0].body).unwrap();
    assert_eq!(pushed_home["p_platform"], "home_catalog_shared");
    assert_eq!(pushed_home["p_settings_json"]["future_mobile_key"], "preserve");

    // Calendar: 100-batch chunking (150 -> 100 + 50) & 120s overlap in p_since.
    let cal = CalendarSync::new(client.clone(), auth_repo.clone(), profile_repo.clone(), storage.clone());
    assert_eq!(cal.pull(1).await.unwrap().len(), 1);
    assert!(seen_calendar_since.lock().unwrap().is_none());
    cal.pull(1).await.unwrap();
    assert_eq!(
        seen_calendar_since.lock().unwrap().as_deref(),
        Some("2026-06-01T12:00:00.000Z") // 12:02:00 - 120s = 12:00:00!
    );
    server.clear_requests();
    let series: Vec<CalendarSeries> = (0..150)
        .map(|i| CalendarSeries {
            content_id: format!("tt{i}"),
            content_type: "series".into(),
            name: format!("S{i}"),
            poster: None,
            background: None,
            logo: None,
            episodes: vec![],
            fetched_at: 1,
            next_refresh_at: 2,
        })
        .collect();
    assert_eq!(cal.push_series(1, &series).await.unwrap(), 150);
    let cal_pushes: Vec<Value> = server
        .requests()
        .into_iter()
        .filter(|r| r.target.ends_with("/rpc/sync_push_calendar_series"))
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect();
    assert_eq!(cal_pushes.len(), 2);
    assert_eq!(cal_pushes[0]["p_series"].as_array().unwrap().len(), 100);
    assert_eq!(cal_pushes[1]["p_series"].as_array().unwrap().len(), 50);

    // MediaServerSync: RefusedServerTypes 24h backoff persisted in local_caches + token only in vault!
    let ms = MediaServerSync::new(client, auth_repo, profile_repo, storage.clone());
    let servers = vec![
        SyncedServer {
            id: "conn-jf".into(),
            provider_id: "jellyfin".into(),
            name: "JF".into(),
            address: "https://jf.example".into(),
            remote_server_id: "r1".into(),
            remote_user_id: "u1".into(),
            user_name: "alice".into(),
            token: "SECRET_JF_TOKEN_XYZ".into(),
            libraries: vec![],
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: Some(true),
        },
        SyncedServer {
            id: "conn-silo".into(),
            provider_id: "silo".into(),
            name: "Silo".into(),
            address: "https://silo.example".into(),
            remote_server_id: "r2".into(),
            remote_user_id: "u2".into(),
            user_name: "alice".into(),
            token: "SECRET_SILO_TOKEN_XYZ".into(),
            libraries: vec![],
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: Some(false),
        },
    ];
    ms.save_local_servers(1, &servers, true).await.unwrap();
    let db_bytes = fs::read(storage.paths().db_path()).unwrap();
    assert!(!db_bytes.windows(15).any(|w| w == b"SECRET_JF_TOKEN"));
    let t0 = 1_000_000_000_i64;
    let uploaded = ms.push_current(1, t0).await.unwrap();
    assert_eq!(uploaded.len(), 1);
    assert_eq!(uploaded[0].provider_id, "jellyfin");
    assert!(ms.refused_types().is_refused("silo", t0 + 1_000).await.unwrap());
    // Subsequent upload within 24h skips silo immediately without triggering backend refusal!
    let prev_refusals = refused_once.load(Ordering::SeqCst);
    ms.push_current(1, t0 + 60_000).await.unwrap();
    assert_eq!(refused_once.load(Ordering::SeqCst), prev_refusals);
    // After 24h, backoff entry expires cleanly.
    assert!(!ms.refused_types().is_refused("silo", t0 + REFUSED_SERVER_RETRY_AFTER_MS).await.unwrap());

    // merge_synced_servers unit check: local-only kept when not in synced_keys, dropped when deleted remotely.
    let mut synced_keys = HashSet::new();
    synced_keys.insert(server_key("jellyfin", "r-del", "u1"));
    let merged_srv = merge_synced_servers(
        &[SyncedServer {
            remote_server_id: "r-del".into(),
            ..servers[0].clone()
        }],
        &[],
        Some(&synced_keys),
    );
    assert!(merged_srv.is_empty());
}

// ============================================================================
// 5. SyncManager ordering + ProfileSyncRequestGate coalescing + epoch guard
// ============================================================================

#[tokio::test]
async fn sync_manager_exact_phase_ordering_and_gate_coalescing() {
    // 1. ProfileSyncRequestGate state machine checks.
    let gate = ProfileSyncRequestGate::new();
    let (r1, tok1) = gate.acquire(1, ProfileSyncRequestKind::Activity);
    assert_eq!(r1, ProfileSyncRequestResult::Started);
    let t1 = tok1.unwrap().1;
    // Activity + Activity same profile -> coalesce.
    assert_eq!(gate.acquire(1, ProfileSyncRequestKind::Activity).0, ProfileSyncRequestResult::Coalesced);
    // Activity -> Full same profile -> preempts!
    let (r2, tok2) = gate.acquire(1, ProfileSyncRequestKind::Full);
    assert_eq!(r2, ProfileSyncRequestResult::Replaced);
    assert!(t1.is_cancelled());
    let t2 = tok2.unwrap().1;
    // Full + Activity / Full same profile -> coalesce.
    assert_eq!(gate.acquire(1, ProfileSyncRequestKind::Activity).0, ProfileSyncRequestResult::Coalesced);
    assert_eq!(gate.acquire(1, ProfileSyncRequestKind::Full).0, ProfileSyncRequestResult::Coalesced);
    // Different profile -> cancels active & replaces!
    let (r3, _tok3) = gate.acquire(2, ProfileSyncRequestKind::Activity);
    assert_eq!(r3, ProfileSyncRequestResult::Replaced);
    assert!(t2.is_cancelled());
}

#[tokio::test]
async fn sync_manager_live_ordering_status_broadcast_and_epoch_abort() {
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let order_clone = order.clone();
    let server = MockHttpServer::start(move |req| {
        order_clone.lock().unwrap().push(req.target.clone());
        if req.target.contains("/rpc/sync_get_") {
            MockResp::json(200, json!(1))
        } else {
            MockResp::json(200, json!([]))
        }
    })
    .await;

    let tmp = TestDir::new("sync_mgr_live");
    let storage = tmp.open_storage(MemKeyProvider::new());
    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "user-1").await;
    let mgr = SyncManager::new(
        auth_repo.clone(),
        profile_repo.clone(),
        build_services(&client, &auth_repo, &profile_repo, &storage),
    );
    let mut rx = mgr.subscribe_status();
    let (decision, handle) = mgr.pull_all_for_profile(1);
    assert_eq!(decision, ProfileSyncRequestResult::Started);
    let res = handle.unwrap().await.unwrap().unwrap();
    assert!(res.succeeded());

    let ev_start = rx.recv().await.unwrap();
    let ev_end = rx.recv().await.unwrap();
    assert!(ev_start.refreshing);
    assert!(!ev_end.refreshing);
    assert!(ev_end.last_ok);

    let seq = order.lock().unwrap().clone();
    let idx = |needle: &str| seq.iter().position(|s| s.contains(needle)).unwrap();
    let i_settings = idx("sync_pull_profile_settings_blob");
    let i_creds = idx("sync_pull_provider_credentials");
    let i_addons = idx("/rest/v1/addons");
    let i_plugins = idx("/rest/v1/plugins");
    assert!(i_settings < i_creds, "settings before creds: {seq:?}");
    assert!(i_creds < i_addons, "creds before addons: {seq:?}");
    assert!(i_addons < i_plugins, "addons before plugins: {seq:?}");
    for phase2 in [
        "sync_get_library_delta_cursor",
        "sync_get_watch_progress_delta_cursor",
        "sync_get_watched_items_delta_cursor",
        "sync_pull_collections",
        "sync_pull_home_catalog_settings",
        "sync_pull_media_servers",
    ] {
        assert!(i_plugins < idx(phase2), "plugins before {phase2}: {seq:?}");
    }

    // Epoch guard blocks stale commit after profile switch mid-flight!
    let delay_server = MockHttpServer::start(|req| {
        std::thread::sleep(Duration::from_millis(80));
        if req.target.ends_with("/rpc/sync_pull_profile_settings_blob") {
            MockResp::json(
                200,
                json!([{
                    "profile_id": 1,
                    "settings_json": {
                        "version": 4,
                        "features": { "custom_poster_url_pattern": "STALE_WRITE_SHOULD_NOT_LAND" }
                    }
                }]),
            )
        } else {
            MockResp::json(200, json!([]))
        }
    })
    .await;
    let tmp2 = TestDir::new("epoch_abort");
    let storage2 = tmp2.open_storage(MemKeyProvider::new());
    let (client2, auth2, profile2) =
        make_signed_in_env(&delay_server.base_url, storage2.clone(), "user-1").await;
    let settings2 = ProfileSettingsSync::new(client2, auth2, profile2.clone(), storage2.clone());
    let cancel = CancellationToken::new();
    let s_clone = settings2.clone();
    let c_clone = cancel.clone();
    let pull_task = tokio::spawn(async move { s_clone.pull_guarded(1, Some(&c_clone)).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    profile2.switch_to_profile(2).await.unwrap();
    cancel.cancel();
    assert!(!pull_task.await.unwrap().unwrap());
    let blob_after = settings2.export_local_blob(1).await.unwrap();
    assert_eq!(blob_after.features.custom_poster_url_pattern, "");
}

#[tokio::test]
async fn settings_v4_isolation_flat_projection_skip_clear_and_cred_crash_guard() {
    let remote_blob: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let remote_blob_s = remote_blob.clone();
    let remote_creds: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let remote_creds_s = remote_creds.clone();
    let server = MockHttpServer::start(move |req| {
        if req.target.ends_with("/rpc/sync_push_profile_settings_blob") {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            *remote_blob_s.lock().unwrap() = Some(body["p_settings_json"].clone());
            MockResp::empty(204)
        } else if req.target.ends_with("/rpc/sync_pull_profile_settings_blob") {
            match remote_blob_s.lock().unwrap().clone() {
                Some(v) => MockResp::json(200, json!([{"profile_id":1,"settings_json":v}])),
                None => MockResp::json(200, json!([])),
            }
        } else if req.target.ends_with("/rpc/sync_pull_provider_credentials") {
            MockResp::json(200, Value::Array(remote_creds_s.lock().unwrap().clone()))
        } else {
            MockResp::json(200, json!([]))
        }
    })
    .await;

    let tmp = TestDir::new("settings_flat_and_crash");
    let storage = tmp.open_storage(MemKeyProvider::new());
    // Seed existing flat rows with non-synced local fields.
    storage
        .set_profile_setting(1, FLAT_TMDB_SETTINGS_NAMESPACE, r#"{"enabled":false,"local_only_tmdb":42}"#)
        .unwrap();
    storage
        .set_profile_setting(
            1,
            FLAT_MDBLIST_SETTINGS_NAMESPACE,
            r#"{"enabled":false,"rating_order":["trakt","imdb"],"local_only_mdb":true}"#,
        )
        .unwrap();
    storage
        .set_profile_setting(
            1,
            FLAT_THEME_SETTINGS_NAMESPACE,
            r##"{"theme_id":"ocean","amoled":false,"custom_gradient":["#111111","#222222","#333333"],"local_only_theme":"keep"}"##,
        )
        .unwrap();

    let (client, auth, profile) = make_signed_in_env(&server.base_url, storage.clone(), "u1").await;
    let settings = ProfileSettingsSync::new(client.clone(), auth.clone(), profile.clone(), storage.clone());

    let mut blob = MobileProfileSettingsBlob::default();
    blob.features.tmdb_settings.insert("enabled".into(), encode_sync_boolean(true));
    blob.features.tmdb_settings.insert("language".into(), encode_sync_string("ar"));
    blob.features.mdblist_settings.insert("enabled".into(), encode_sync_boolean(true));
    blob.features.mdblist_settings.insert("watched_threshold_percent".into(), encode_sync_int(85));
    blob.features.mdblist_settings.insert("rating_order".into(), encode_sync_string("imdb,tomatoes"));
    blob.features.theme_settings.insert("theme_id".into(), encode_sync_string("gold"));
    blob.features.theme_settings.insert("amoled".into(), encode_sync_boolean(true));
    settings.save_local_blob(1, &blob).await.unwrap();

    // Flat namespaces stay flat JSON (NO {"type":...,"value":...} envelopes) and retain local fields!
    let tmdb_flat: Value = serde_json::from_str(&storage.get_profile_setting(1, FLAT_TMDB_SETTINGS_NAMESPACE).unwrap().unwrap()).unwrap();
    assert_eq!(tmdb_flat["enabled"], json!(true));
    assert_eq!(tmdb_flat["language"], json!("ar"));
    assert_eq!(tmdb_flat["local_only_tmdb"], json!(42));

    let mdb_flat: Value = serde_json::from_str(&storage.get_profile_setting(1, FLAT_MDBLIST_SETTINGS_NAMESPACE).unwrap().unwrap()).unwrap();
    assert_eq!(mdb_flat["enabled"], json!(true));
    assert_eq!(mdb_flat["watched_threshold_percent"], json!(85));
    assert_eq!(mdb_flat["rating_order"], json!(["imdb", "tomatoes"]));
    assert_eq!(mdb_flat["local_only_mdb"], json!(true));

    let theme_flat: Value = serde_json::from_str(&storage.get_profile_setting(1, FLAT_THEME_SETTINGS_NAMESPACE).unwrap().unwrap()).unwrap();
    assert_eq!(theme_flat["theme_id"], json!("gold"));
    assert_eq!(theme_flat["amoled"], json!(true));
    assert_eq!(theme_flat["custom_gradient"], json!(["#111111", "#222222", "#333333"]));
    assert_eq!(theme_flat["local_only_theme"], json!("keep"));

    // v4 envelopes stored strictly in sync_v4:<feature>.
    let v4_tmdb: Value = serde_json::from_str(&storage.get_profile_setting(1, &sync_v4_namespace(TMDB_SETTINGS_FEATURE)).unwrap().unwrap()).unwrap();
    assert_eq!(v4_tmdb["enabled"], json!({"type":"boolean","value":true}));

    // Flat edit overlays cleanly into load_local_blob and pushes!
    storage
        .set_profile_setting(1, FLAT_TMDB_SETTINGS_NAMESPACE, r#"{"enabled":false,"language":"fr","local_only_tmdb":42}"#)
        .unwrap();
    assert!(settings.push_current(1).await.unwrap());
    let pushed = remote_blob.lock().unwrap().clone().unwrap();
    assert_eq!(pushed["features"]["tmdb_settings"]["language"], json!({"type":"string","value":"fr"}));

    // A -> B -> A edit after pull must NOT swallow B -> A because skip_next_push_signature clears unconditionally!
    remote_blob.lock().unwrap().as_mut().unwrap()["features"]["theme_settings"]["theme_id"] = encode_sync_string("emerald");
    assert!(settings.pull(1).await.unwrap());
    assert!(settings.skip_next_push_signature().is_some());
    // Change A (emerald) -> B (rose)
    let mut b_blob = settings.export_local_blob(1).await.unwrap();
    b_blob.features.theme_settings.insert("theme_id".into(), encode_sync_string("rose"));
    settings.save_local_blob(1, &b_blob).await.unwrap();
    assert!(settings.push_current(1).await.unwrap());
    assert!(settings.skip_next_push_signature().is_none());
    // Change B (rose) -> A (emerald) -> must push!
    let mut a2_blob = settings.export_local_blob(1).await.unwrap();
    a2_blob.features.theme_settings.insert("theme_id".into(), encode_sync_string("emerald"));
    settings.save_local_blob(1, &a2_blob).await.unwrap();
    assert!(settings.push_current(1).await.unwrap());

    // Crash-durability check in ProviderCredentialSync: vault edit diverging from baseline.last_synced_sha256
    // is treated as local_dirty even when baseline.local_dirty == false!
    let creds = ProviderCredentialSync::new(client.clone(), auth.clone(), profile.clone(), storage.clone());
    *remote_creds.lock().unwrap() = vec![json!({"provider":"tmdb","credential_json":{"api_key":"SYNCED_V1"}})];
    assert!(creds.sync_from_remote(1).await.unwrap());
    // Simulate direct vault write followed by crash before baseline.local_dirty persisted.
    storage.vault().set_secret("p1:provider:tmdb_api_key", "UNPUSHED_CRASH_KEY").unwrap();
    *remote_creds.lock().unwrap() = vec![json!({"provider":"tmdb","credential_json":{"api_key":""}})];
    assert!(!creds.sync_from_remote(1).await.unwrap());
    assert_eq!(creds.get_local_credential(1, PROVIDER_TMDB).await.unwrap().as_deref(), Some("UNPUSHED_CRASH_KEY"));
}

#[tokio::test]
async fn sync_manager_emits_refreshing_false_when_cancelled() {
    let delay_server = MockHttpServer::start(|_| {
        std::thread::sleep(Duration::from_millis(80));
        MockResp::json(200, json!([]))
    })
    .await;
    let tmp = TestDir::new("sync_cancel_status");
    let storage = tmp.open_storage(MemKeyProvider::new());
    let (client, auth, profile) = make_signed_in_env(&delay_server.base_url, storage.clone(), "u1").await;
    let mgr = SyncManager::new(
        auth.clone(),
        profile.clone(),
        build_services(&client, &auth, &profile, &storage),
    );
    let mut rx = mgr.subscribe_status();
    let (_decision, handle) = mgr.pull_all_for_profile(1);
    tokio::time::sleep(Duration::from_millis(15)).await;
    mgr.gate().cancel();
    assert!(handle.unwrap().await.unwrap().is_none());
    let ev1 = rx.recv().await.unwrap();
    let ev2 = rx.recv().await.unwrap();
    assert!(ev1.refreshing);
    assert!(!ev2.refreshing);
    assert!(!ev2.last_ok);

    // Activity sync also emits refreshing: false on cancel.
    let (_decision2, handle2) = mgr.request_activity_pull(1, true, true);
    tokio::time::sleep(Duration::from_millis(15)).await;
    mgr.gate().cancel();
    assert!(handle2.unwrap().await.unwrap().is_none());
    let ev3 = rx.recv().await.unwrap();
    let ev4 = rx.recv().await.unwrap();
    assert!(ev3.refreshing);
    assert!(!ev4.refreshing);
    assert!(!ev4.last_ok);
}

#[tokio::test]
async fn addons_sync_pull_preserves_manifest_json_and_name() {
    let server = MockHttpServer::start(|req| {
        if req.target.starts_with("/rest/v1/addons") {
            MockResp::json(
                200,
                json!([
                    {
                        "url": "https://exact.example/manifest.json",
                        "name": "",
                        "enabled": false,
                        "sort_order": 1
                    },
                    {
                        "url": "https://canon.example/manifest.json",
                        "name": null,
                        "enabled": true,
                        "sort_order": 0
                    },
                    {
                        "url": "https://dup.example/manifest.json",
                        "name": "",
                        "enabled": true,
                        "sort_order": 3
                    },
                    {
                        "url": "https://new.example/manifest.json",
                        "name": "Remote New",
                        "enabled": true,
                        "sort_order": 2
                    }
                ]),
            )
        } else {
            MockResp::json(200, json!([]))
        }
    })
    .await;

    let tmp = TestDir::new("addons_preserve_manifest");
    let storage = tmp.open_storage(MemKeyProvider::new());
    storage
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                 VALUES (1, 'https://exact.example/manifest.json', 'Exact Cached', 1, 0, '{\"id\":\"exact\"}', 111)",
                [],
            )?;
            conn.execute(
                "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                 VALUES (1, 'stremio://CANON.EXAMPLE/', 'Canon Cached', 1, 1, '{\"id\":\"canon\"}', 222)",
                [],
            )?;
            conn.execute(
                "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                 VALUES (1, 'https://DUP.EXAMPLE/', '', 1, 2, NULL, 999)",
                [],
            )?;
            conn.execute(
                "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                 VALUES (1, 'https://dup.example/manifest.json', 'Dup Populated', 1, 3, '{\"id\":\"dup\"}', 444)",
                [],
            )?;
            conn.execute(
                "INSERT INTO addons (profile_index, manifest_url, name, enabled, sort_order, manifest_json, refreshed_at)
                 VALUES (1, 'https://removed.example/manifest.json', 'Removed', 1, 4, '{\"id\":\"removed\"}', 333)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "user-1").await;
    let addons_sync = AddonsSync::new(client, auth_repo, profile_repo, storage.clone());
    let pulled = addons_sync.pull(1).await.unwrap();
    assert_eq!(pulled.len(), 4);

    let rows: Vec<(String, String, i64, i64, Option<String>, Option<i64>)> = storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT manifest_url, name, enabled, sort_order, manifest_json, refreshed_at
                 FROM addons WHERE profile_index = 1 ORDER BY sort_order ASC",
            )?;
            let mapped = stmt.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
        })
        .unwrap();

    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].0, "https://canon.example/manifest.json");
    assert_eq!(rows[0].1, "Canon Cached");
    assert_eq!(rows[0].2, 1);
    assert_eq!(rows[0].3, 0);
    assert_eq!(rows[0].4.as_deref(), Some("{\"id\":\"canon\"}"));
    assert_eq!(rows[0].5, Some(222));

    assert_eq!(rows[1].0, "https://exact.example/manifest.json");
    assert_eq!(rows[1].1, "Exact Cached");
    assert_eq!(rows[1].2, 0);
    assert_eq!(rows[1].3, 1);
    assert_eq!(rows[1].4.as_deref(), Some("{\"id\":\"exact\"}"));
    assert_eq!(rows[1].5, Some(111));

    assert_eq!(rows[2].0, "https://new.example/manifest.json");
    assert_eq!(rows[2].1, "Remote New");
    assert_eq!(rows[2].2, 1);
    assert_eq!(rows[2].3, 2);
    assert_eq!(rows[2].4, None);
    assert!(rows[2].5.unwrap_or(0) > 333);

    assert_eq!(rows[3].0, "https://dup.example/manifest.json");
    assert_eq!(rows[3].1, "Dup Populated");
    assert_eq!(rows[3].4.as_deref(), Some("{\"id\":\"dup\"}"));
    assert_eq!(rows[3].5, Some(444));
}

#[tokio::test]
async fn library_and_watched_pending_deletes_drain_before_pull_and_clear_on_confirm() {
    let fail_deletes = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let fail_srv = Arc::clone(&fail_deletes);
    let lib_deleted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let lib_del_srv = Arc::clone(&lib_deleted);
    let watched_deleted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watched_del_srv = Arc::clone(&watched_deleted);

    let server = MockHttpServer::start(move |req| {
        if req.target.ends_with("/rpc/sync_delete_library_items") {
            if fail_srv.load(Ordering::SeqCst) {
                return MockResp::json(503, json!({ "message": "offline" }));
            }
            lib_del_srv.store(true, Ordering::SeqCst);
            return MockResp::empty(200);
        }
        if req.target.ends_with("/rpc/sync_get_library_delta_cursor") {
            return MockResp::json(200, json!(1));
        }
        if req.target.ends_with("/rpc/sync_pull_library") {
            let items = if lib_del_srv.load(Ordering::SeqCst) {
                json!([{
                    "content_id": "tt_keep",
                    "content_type": "movie",
                    "name": "Keep",
                    "poster_shape": "POSTER",
                    "added_at": 100
                }])
            } else {
                json!([
                    {
                        "content_id": "tt_offline_del",
                        "content_type": "movie",
                        "name": "Deleted Offline",
                        "poster_shape": "POSTER",
                        "added_at": 100
                    },
                    {
                        "content_id": "tt_keep",
                        "content_type": "movie",
                        "name": "Keep",
                        "poster_shape": "POSTER",
                        "added_at": 100
                    }
                ])
            };
            return MockResp::json(200, items);
        }
        if req.target.ends_with("/rpc/sync_delete_watched_items") {
            if fail_srv.load(Ordering::SeqCst) {
                return MockResp::json(503, json!({ "message": "offline" }));
            }
            watched_del_srv.store(true, Ordering::SeqCst);
            return MockResp::empty(200);
        }
        if req.target.ends_with("/rpc/sync_get_watched_items_delta_cursor") {
            return MockResp::json(200, json!(1));
        }
        if req.target.ends_with("/rpc/sync_pull_watched_items") {
            let items = if watched_del_srv.load(Ordering::SeqCst) {
                json!([{
                    "content_id": "tt_show",
                    "content_type": "series",
                    "title": "Ep 2",
                    "season": 1,
                    "episode": 2,
                    "watched_at": 200
                }])
            } else {
                json!([
                    {
                        "content_id": "tt_show",
                        "content_type": "series",
                        "title": "Ep 1",
                        "season": 1,
                        "episode": 1,
                        "watched_at": 200
                    },
                    {
                        "content_id": "tt_show",
                        "content_type": "series",
                        "title": "Ep 2",
                        "season": 1,
                        "episode": 2,
                        "watched_at": 200
                    }
                ])
            };
            return MockResp::json(200, items);
        }
        MockResp::json(200, json!([]))
    })
    .await;

    let tmp = TestDir::new("pending_deletes_sync");
    let storage = tmp.open_storage(MemKeyProvider::new());
    storage
        .set_profile_setting(
            1,
            nuvio_cloud::sync::entities::LIBRARY_PENDING_DELETES_NAMESPACE,
            r#"[{"content_id":"tt_offline_del","content_type":"Movie"}]"#,
        )
        .unwrap();
    storage
        .set_profile_setting(
            1,
            nuvio_cloud::sync::entities::WATCHED_PENDING_DELETES_NAMESPACE,
            r#"[{"content_id":"tt_show","season":1,"episode":1}]"#,
        )
        .unwrap();

    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "user-1").await;
    let lib = LibrarySync::new(
        client.clone(),
        auth_repo.clone(),
        profile_repo.clone(),
        storage.clone(),
    );
    let watched = WatchedSync::new(client, auth_repo, profile_repo, storage.clone());

    // Offline: pull fails before merging so tombstoned items are not resurrected or cleared.
    assert!(lib.pull(1).await.is_err());
    assert!(watched.pull(1).await.is_err());
    assert_eq!(
        nuvio_cloud::sync::entities::load_library_pending_deletes_sync(&storage, 1)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        nuvio_cloud::sync::entities::load_watched_pending_deletes_sync(&storage, 1)
            .unwrap()
            .len(),
        1
    );

    // Online: pull drains tombstones first, clears queues, and merges only surviving remote rows.
    fail_deletes.store(false, Ordering::SeqCst);
    assert!(lib.pull(1).await.unwrap());
    assert!(watched.pull(1).await.unwrap());
    assert!(
        nuvio_cloud::sync::entities::load_library_pending_deletes_sync(&storage, 1)
            .unwrap()
            .is_empty()
    );
    assert!(
        nuvio_cloud::sync::entities::load_watched_pending_deletes_sync(&storage, 1)
            .unwrap()
            .is_empty()
    );
    assert!(lib_deleted.load(Ordering::SeqCst));
    assert!(watched_deleted.load(Ordering::SeqCst));

    let lib_ids: Vec<String> = storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT content_id FROM library_items ORDER BY content_id")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
        })
        .unwrap();
    assert_eq!(lib_ids, vec!["tt_keep".to_owned()]);

    let watched_keys: Vec<String> = storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT watch_key FROM watched_items ORDER BY watch_key")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
        })
        .unwrap();
    assert_eq!(watched_keys, vec!["series:tt_show:s1e2".to_owned()]);
}

#[tokio::test]
async fn schedule_dirty_push_drains_library_and_watched_pending_deletes() {
    let server = MockHttpServer::start(|req| {
        if req.target.ends_with("/rpc/sync_delete_library_items")
            || req.target.ends_with("/rpc/sync_delete_watched_items")
            || req.target.ends_with("/rpc/sync_push_library_items")
            || req.target.ends_with("/rpc/sync_push_watched_items")
        {
            return MockResp::empty(200);
        }
        MockResp::json(200, json!([]))
    })
    .await;

    let tmp = TestDir::new("schedule_dirty_deletes");
    let storage = tmp.open_storage(MemKeyProvider::new());
    storage
        .set_profile_setting(
            1,
            nuvio_cloud::sync::entities::LIBRARY_PENDING_DELETES_NAMESPACE,
            r#"[{"content_id":"tt_lib_del","content_type":"movie"}]"#,
        )
        .unwrap();
    storage
        .set_profile_setting(
            1,
            nuvio_cloud::sync::entities::WATCHED_PENDING_DELETES_NAMESPACE,
            r#"[{"content_id":"tt_w_del","season":1,"episode":3}]"#,
        )
        .unwrap();

    let (client, auth_repo, profile_repo) =
        make_signed_in_env(&server.base_url, storage.clone(), "user-1").await;
    let lib = Arc::new(
        Arc::try_unwrap(LibrarySync::new(
            client.clone(),
            auth_repo.clone(),
            profile_repo.clone(),
            storage.clone(),
        ))
        .ok()
        .unwrap()
        .with_debounce(Duration::from_millis(5)),
    );
    let watched = Arc::new(
        Arc::try_unwrap(WatchedSync::new(
            client,
            auth_repo,
            profile_repo,
            storage.clone(),
        ))
        .ok()
        .unwrap()
        .with_debounce(Duration::from_millis(5)),
    );
    let lib_task = lib.schedule_dirty_push(1).await.unwrap();
    let watched_task = watched.schedule_dirty_push(1).await.unwrap();
    let lib_count = lib_task.await.unwrap();
    let watched_count = watched_task.await.unwrap();
    assert_eq!(lib_count, 1);
    assert_eq!(watched_count, 1);
    assert!(
        nuvio_cloud::sync::entities::load_library_pending_deletes_sync(&storage, 1)
            .unwrap()
            .is_empty()
    );
    assert!(
        nuvio_cloud::sync::entities::load_watched_pending_deletes_sync(&storage, 1)
            .unwrap()
            .is_empty()
    );
}
