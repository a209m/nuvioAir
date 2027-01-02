//! Golden offline HTTP/1.1 + WebSocket integration tests for `nuvio-cloud`.
//! Uses in-process `tokio::net::TcpListener` and `tokio-tungstenite` mock servers (zero live network).

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use nuvio_cloud::*;
use nuvio_core::{AppError, AppPaths, AppStorage, MasterKeyProvider, RuntimeConfig};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

struct MemKeyProvider(Mutex<Option<[u8; 32]>>);

impl MemKeyProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(None)))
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
            "nuvio_cloud_golden_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn open_storage(&self) -> Arc<AppStorage> {
        let paths = AppPaths::from_roots(self.0.join("data"), self.0.join("cache"), None);
        Arc::new(AppStorage::open_with_key_provider(paths, MemKeyProvider::new()).unwrap())
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
struct CapturedReq {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Debug, Clone)]
struct MockResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockResp {
    fn json(status: u16, value: Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: serde_json::to_vec(&value).unwrap(),
        }
    }

    fn text(status: u16, content_type: &str, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), content_type.to_owned())],
            body: body.as_bytes().to_vec(),
        }
    }

    fn with_header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.to_owned(), v.to_owned()));
        self
    }

    fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

struct MockHttpServer {
    base_url: String,
    captured: Arc<Mutex<Vec<CapturedReq>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl MockHttpServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(CapturedReq) -> MockResp + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://127.0.0.1:{}", addr.port());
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
                    let _ = handle_http_conn(stream, captured, handler).await;
                });
            }
        });

        Self {
            base_url,
            captured,
            handle,
        }
    }

    fn requests(&self) -> Vec<CapturedReq> {
        self.captured.lock().unwrap().clone()
    }
}

async fn handle_http_conn<F>(
    mut stream: TcpStream,
    captured: Arc<Mutex<Vec<CapturedReq>>>,
    handler: Arc<F>,
) -> std::io::Result<()>
where
    F: Fn(CapturedReq) -> MockResp + Send + Sync + 'static,
{
    loop {
        let mut buf = Vec::with_capacity(2048);
        let mut tmp = [0u8; 4096];
        let header_end;
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let header_text = String::from_utf8_lossy(&buf[..header_end]);
        let mut lines = header_text.split("\r\n");
        let req_line = lines.next().unwrap_or("");
        let mut req_parts = req_line.split_whitespace();
        let method = req_parts.next().unwrap_or("").to_owned();
        let target = req_parts.next().unwrap_or("").to_owned();
        let mut headers = HashMap::new();
        let mut content_length = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                let vl = v.trim().to_owned();
                if kl == "content-length" {
                    content_length = vl.parse().unwrap_or(0);
                }
                headers.insert(kl, vl);
            }
        }

        let mut body_bytes = buf[header_end..].to_vec();
        while body_bytes.len() < content_length {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            body_bytes.extend_from_slice(&tmp[..n]);
        }
        body_bytes.truncate(content_length);

        let req = CapturedReq {
            method,
            target,
            headers,
            body: String::from_utf8_lossy(&body_bytes).into_owned(),
        };
        captured.lock().unwrap().push(req.clone());
        let resp = handler(req);

        let mut out = format!(
            "HTTP/1.1 {} OK\r\nContent-Length: {}\r\nConnection: close\r\n",
            resp.status,
            resp.body.len()
        );
        for (k, v) in resp.headers {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        out.push_str("\r\n");
        stream.write_all(out.as_bytes()).await?;
        if !resp.body.is_empty() {
            stream.write_all(&resp.body).await?;
        }
        stream.flush().await?;
        return Ok(());
    }
}

fn sample_party_identity(profile_index: Option<i32>) -> PartyIdentity {
    PartyIdentity {
        device_id: "nuvio-mobile-0123456789abcdef0123456789abcdef".to_owned(),
        display_name: "Tester".to_owned(),
        avatar_url: None,
        avatar_color: Some("#1E88E5".to_owned()),
        profile_index,
    }
}

fn sample_party_media() -> PartyMedia {
    PartyMedia {
        media_type: "movie".to_owned(),
        meta_id: "tt1234567".to_owned(),
        meta_type: "movie".to_owned(),
        video_id: None,
        season: None,
        episode: None,
        title: "Sample".to_owned(),
        episode_title: None,
        description: None,
        poster: None,
        background: None,
        logo: None,
        source: None,
    }
}

fn sample_session(access: &str, refresh: &str, user_id: &str) -> AuthSession {
    AuthSession {
        access_token: access.to_owned(),
        refresh_token: refresh.to_owned(),
        token_type: "bearer".to_owned(),
        expires_in: 3600,
        expires_at: None,
        user: AuthUser {
            id: user_id.to_owned(),
            email: Some("test@example.com".to_owned()),
            role: None,
        },
    }
}

// =========================================================================
// 1. All 59 RPCs + PGRST202 fallbacks + wire constants + storage & selects
// =========================================================================

#[tokio::test]
async fn all_59_rpcs_and_pgrst202_fallbacks_match_wire_contract() {
    let plugin_attempts = Arc::new(AtomicUsize::new(0));
    let party_attempts = Arc::new(AtomicUsize::new(0));
    let plugin_attempts_srv = plugin_attempts.clone();
    let party_attempts_srv = party_attempts.clone();

    let server = MockHttpServer::start(move |req| {
        let path = req.target.split('?').next().unwrap_or("");
        match path {
            // Direct PostgREST selects & Storage
            "/rest/v1/addons" => MockResp::json(200, json!([{"url":"https://a.test/manifest.json","name":"A","enabled":true,"sort_order":0}])),
            "/rest/v1/plugins" => MockResp::json(200, json!([{"url":"https://p.test/manifest.json","name":"P","enabled":true,"sort_order":0}])),
            "/storage/v1/object/authenticated/membership-profile-avatars/av-v1.png" => MockResp {
                status: 200,
                headers: vec![("Content-Type".to_owned(), "image/png".to_owned())],
                body: b"PNGDATA".to_vec(),
            },
            "/storage/v1/object/sign/membership-profile-avatars/av-v1.png" => {
                MockResp::json(200, json!({"signedURL":"/object/sign/membership-profile-avatars/av-v1.png?token=sig123"}))
            }
            // Auth / Device (3)
            "/rest/v1/rpc/start_device_login_session" => MockResp::json(200, json!([{
                "device_code":"dc1","user_code":"AB12CD","verification_uri_complete":"https://nuvio.tv/link?c=AB12CD","poll_interval_seconds":3
            }])),
            "/rest/v1/rpc/poll_tv_login_session" => MockResp::json(200, json!([{"status":"pending"}])),
            "/rest/v1/rpc/register_current_device" => MockResp::empty(204),
            // Profiles & PIN (8)
            "/rest/v1/rpc/sync_pull_profiles" => MockResp::json(200, json!([{
                "id":"p1","user_id":"u1","profile_index":1,"name":"Main","avatar_color_hex":"#1E88E5",
                "uses_primary_addons":false,"uses_primary_plugins":false,"pin_enabled":false,"created_at":"","updated_at":"t1"
            }])),
            "/rest/v1/rpc/sync_push_profiles" | "/rest/v1/rpc/sync_delete_profile_data"
            | "/rest/v1/rpc/set_profile_pin" | "/rest/v1/rpc/clear_profile_pin"
            | "/rest/v1/rpc/clear_profile_pin_with_account_password" => MockResp::empty(204),
            "/rest/v1/rpc/verify_profile_pin" => MockResp::json(200, json!({"unlocked":true,"retry_after_seconds":0})),
            "/rest/v1/rpc/sync_pull_profile_locks" => MockResp::json(200, json!([{"profile_index":1,"pin_enabled":true,"pin_locked_until":"2026-12-25T15:00:00Z"}])),
            // Avatars & Membership (5)
            "/rest/v1/rpc/get_avatar_catalog" => MockResp::json(200, json!([{"id":"a1","display_name":"A1","storage_path":"a1.png","category":"cat","sort_order":0,"is_active":true}])),
            "/rest/v1/rpc/get_member_profile_avatar_catalog" => MockResp::json(200, json!([{"id":"ma1","display_name":"MA1","storage_path":"av-v1.png","category":"vip","sort_order":0,"asset_version":1}])),
            "/rest/v1/rpc/get_member_profile_background_catalog" => MockResp::json(200, json!([{"id":"bg1","display_name":"BG1","storage_path":"bg1-v1.png","portrait_storage_path":"bg1-portrait-v1.png","asset_version":1}])),
            "/rest/v1/rpc/get_my_member_access" => MockResp::json(200, json!([{"tier":"SUPPORTER_PLUS","entitlements":["GOLD_THEME","PROFILE_AVATARS","PROFILE_BACKGROUNDS"]}])),
            "/rest/v1/rpc/get_my_membership_overview" => MockResp::json(200, json!([{
                "status":"active","tier":"SUPPORTER","provider_connected":true,"has_subscription":true,
                "subscription_access_active":true,"monthly_amount_cents":500,"currency_code":"USD",
                "has_active_grant":true,"grant_is_lifetime":true,"has_lifetime_grant":true,"lifetime_grant_tier":"SUPPORTER_PLUS"
            }])),
            // Settings / Creds (4)
            "/rest/v1/rpc/sync_pull_profile_settings_blob" => MockResp::json(200, json!([{"profile_id":1,"settings_json":{"version":4,"features":{}}}])),
            "/rest/v1/rpc/sync_push_profile_settings_blob" | "/rest/v1/rpc/sync_push_provider_credentials" => MockResp::empty(204),
            "/rest/v1/rpc/sync_pull_provider_credentials" => MockResp::json(200, json!([{"provider":"tmdb","credential_json":{"api_key":"k"}}])),
            // Addons / Plugins / Servers (4)
            "/rest/v1/rpc/sync_push_addons" | "/rest/v1/rpc/sync_push_media_servers" => MockResp::empty(204),
            "/rest/v1/rpc/sync_push_plugins" => {
                let n = plugin_attempts_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    MockResp::json(404, json!({"code":"PGRST202","message":"Could not find function"}))
                } else {
                    MockResp::empty(204)
                }
            }
            "/rest/v1/rpc/sync_pull_media_servers" => MockResp::json(200, json!([{"servers_json":[]}])),
            // Library (5)
            "/rest/v1/rpc/sync_pull_library" | "/rest/v1/rpc/sync_pull_library_delta" => MockResp::json(200, json!([])),
            "/rest/v1/rpc/sync_get_library_delta_cursor" => MockResp::json(200, json!(42)),
            "/rest/v1/rpc/sync_push_library_items" | "/rest/v1/rpc/sync_delete_library_items" => MockResp::empty(204),
            // Watch Progress (5)
            "/rest/v1/rpc/sync_get_watch_progress_delta_cursor" => MockResp::json(200, json!(17)),
            "/rest/v1/rpc/sync_pull_watch_progress_delta" | "/rest/v1/rpc/sync_pull_watch_progress" => MockResp::json(200, json!([])),
            "/rest/v1/rpc/sync_push_watch_progress" | "/rest/v1/rpc/sync_delete_watch_progress" => MockResp::empty(204),
            // Watched (5)
            "/rest/v1/rpc/sync_get_watched_items_delta_cursor" => MockResp::json(200, json!(9)),
            "/rest/v1/rpc/sync_pull_watched_items_delta" | "/rest/v1/rpc/sync_pull_watched_items" => MockResp::json(200, json!([])),
            "/rest/v1/rpc/sync_push_watched_items" | "/rest/v1/rpc/sync_delete_watched_items" => MockResp::empty(204),
            // Collections / Home / Calendar (6)
            "/rest/v1/rpc/sync_pull_collections" => MockResp::json(200, json!([{"collections_json":[]}])),
            "/rest/v1/rpc/sync_pull_home_catalog_settings" => MockResp::json(200, json!([{"profile_id":1,"settings_json":{"items":[]}}])),
            "/rest/v1/rpc/sync_pull_calendar_series" => MockResp::json(200, json!([])),
            "/rest/v1/rpc/sync_push_collections" | "/rest/v1/rpc/sync_push_home_catalog_settings"
            | "/rest/v1/rpc/sync_push_calendar_series" => MockResp::empty(204),
            // Watch Party (14)
            "/rest/v1/rpc/watch_party_create" => {
                let n = party_attempts_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    MockResp::json(404, json!({"code":"PGRST202","message":"no p_profile_index"}))
                } else {
                    MockResp::json(200, json!({"ok":true,"members":[]}))
                }
            }
            "/rest/v1/rpc/watch_party_join" | "/rest/v1/rpc/watch_party_link_profile"
            | "/rest/v1/rpc/watch_party_heartbeat" | "/rest/v1/rpc/watch_party_update"
            | "/rest/v1/rpc/watch_party_leave" | "/rest/v1/rpc/watch_party_end"
            | "/rest/v1/rpc/watch_party_set_host_only" | "/rest/v1/rpc/watch_party_remove_member" => {
                MockResp::json(200, json!({"ok":true,"members":[]}))
            }
            "/rest/v1/rpc/watch_party_preview" => MockResp::json(200, json!({"members":1,"max_members":3})),
            "/rest/v1/rpc/watch_party_send_message" => MockResp::json(200, json!({"message":{"id":1,"member_id":"m1","body":"hi"}})),
            "/rest/v1/rpc/watch_party_list_messages" => MockResp::json(200, json!({"messages":[]})),
            "/rest/v1/rpc/watch_party_clock" => MockResp::text(200, "application/json", "1700000000123"),
            "/rest/v1/rpc/watch_party_enabled" => MockResp::text(200, "application/json", "true"),
            other => panic!("unexpected mock path: {other}"),
        }
    })
    .await;

    let tmp = TestDir::new("all_59");
    let storage = tmp.open_storage();
    let cfg = ServerConfiguration::custom_for_test(&server.base_url, "anon-key-123");
    let client = SupabaseClient::new(cfg, storage, Arc::new(BackendRateLimitCoordinator::new())).unwrap();
    client.set_access_token(Some("tok-1".to_owned())).await;

    let origin_id = client.origin_client_id().await.unwrap();
    assert!(origin_id.starts_with("nuvio-mobile-"));
    assert_eq!(origin_id.len(), 45);
    assert_eq!(client.origin_client_id().await.unwrap(), origin_id);

    // Direct selects + Storage
    assert_eq!(client.select_addons(1).await.unwrap().len(), 1);
    assert_eq!(client.select_plugins(1).await.unwrap().len(), 1);
    assert_eq!(
        client
            .storage_download_authenticated(StorageBucket::MemberProfileAvatars, "av-v1.png")
            .await
            .unwrap(),
        b"PNGDATA"
    );
    let signed = client
        .storage_create_signed_url(StorageBucket::MemberProfileAvatars, "av-v1.png", SIGNED_URL_EXPIRES_IN_SECONDS)
        .await
        .unwrap();
    assert!(signed.contains("/storage/v1/object/sign/membership-profile-avatars/av-v1.png?token=sig123"));

    // 1. Auth / Device (3)
    client.rpc_start_device_login_session("n1", "https://nuvio.tv/link", "Box").await.unwrap();
    client.rpc_poll_tv_login_session("dc1", "n1").await.unwrap();
    client.rpc_register_current_device(&origin_id, "Nuvio Desktop", "0.1.45-beta", "Windows 11", "Box").await.unwrap();

    // 2. Profiles & PIN (8)
    client.rpc_sync_pull_profiles().await.unwrap();
    client.rpc_sync_push_profiles(&[], &origin_id).await.unwrap();
    client.rpc_sync_delete_profile_data(2, &origin_id).await.unwrap();
    client.rpc_verify_profile_pin(1, "1234").await.unwrap();
    client.rpc_set_profile_pin(1, "1234", None).await.unwrap();
    client.rpc_clear_profile_pin(1, Some("1234")).await.unwrap();
    client.rpc_clear_profile_pin_with_account_password(1, "secretpw").await.unwrap();
    client.rpc_sync_pull_profile_locks().await.unwrap();

    // 3. Avatars & Membership (5)
    client.rpc_get_avatar_catalog().await.unwrap();
    client.rpc_get_member_profile_avatar_catalog().await.unwrap();
    client.rpc_get_member_profile_background_catalog().await.unwrap();
    client.rpc_get_my_member_access().await.unwrap();
    client.rpc_get_my_membership_overview().await.unwrap();

    // 4. Settings & Provider Creds (4)
    client.rpc_sync_pull_profile_settings_blob(1).await.unwrap();
    client.rpc_sync_push_profile_settings_blob(1, &json!({"version":4,"features":{}}), &origin_id).await.unwrap();
    client.rpc_sync_pull_provider_credentials(1).await.unwrap();
    client.rpc_sync_push_provider_credentials(1, &[], &origin_id).await.unwrap();

    // 5. Addons / Plugins (PGRST202 fallback + cache) / Servers (4)
    client.rpc_sync_push_addons(1, &[], &origin_id).await.unwrap();
    assert!(client.supports_plugins_origin_client_id());
    client.rpc_sync_push_plugins(1, &[], &origin_id).await.unwrap();
    assert!(!client.supports_plugins_origin_client_id());
    client.rpc_sync_push_plugins(1, &[], &origin_id).await.unwrap();
    assert_eq!(plugin_attempts.load(Ordering::SeqCst), 3); // 1st w/ origin -> 404 PGRST202, 2nd w/o -> ok, 3rd cached w/o!
    client.rpc_sync_pull_media_servers(1).await.unwrap();
    client.rpc_sync_push_media_servers(1, &[], &origin_id).await.unwrap();

    // 6. Library (5)
    client.rpc_sync_pull_library(1, 500, 0).await.unwrap();
    assert_eq!(client.rpc_sync_get_library_delta_cursor(1).await.unwrap(), 42);
    client.rpc_sync_pull_library_delta(1, 0, 500).await.unwrap();
    client.rpc_sync_push_library_items(1, &[], &origin_id).await.unwrap();
    client.rpc_sync_delete_library_items(1, &[], &origin_id).await.unwrap();

    // 7. Watch Progress (5)
    assert_eq!(client.rpc_sync_get_watch_progress_delta_cursor(1).await.unwrap(), 17);
    client.rpc_sync_pull_watch_progress_delta(1, 0, 900).await.unwrap();
    client.rpc_sync_pull_watch_progress(1, Some(100), Some(900)).await.unwrap();
    client.rpc_sync_push_watch_progress(1, &[], &origin_id).await.unwrap();
    client.rpc_sync_delete_watch_progress(1, &[], &origin_id).await.unwrap();

    // 8. Watched (5)
    assert_eq!(client.rpc_sync_get_watched_items_delta_cursor(1).await.unwrap(), 9);
    client.rpc_sync_pull_watched_items_delta(1, 0, 900).await.unwrap();
    client.rpc_sync_pull_watched_items(1, 1, 900).await.unwrap();
    client.rpc_sync_push_watched_items(1, &[], &origin_id).await.unwrap();
    client.rpc_sync_delete_watched_items(1, &[], &origin_id).await.unwrap();

    // 9. Collections / Home / Calendar (6)
    client.rpc_sync_pull_collections(1).await.unwrap();
    client.rpc_sync_push_collections(1, &json!([]), &origin_id).await.unwrap();
    client.rpc_sync_pull_home_catalog_settings(1).await.unwrap();
    client.rpc_sync_push_home_catalog_settings(1, &json!({"items":[]}), &origin_id).await.unwrap();
    client.rpc_sync_pull_calendar_series(1, Some("2026-01-01T00:00:00Z")).await.unwrap();
    client.rpc_sync_push_calendar_series(1, &[]).await.unwrap();

    // 10. Watch Party (14, with PGRST202 fallback omitting p_profile_index)
    let id = sample_party_identity(Some(2));
    let media = sample_party_media();
    client.rpc_watch_party_create(&id, &media, None).await.unwrap();
    assert_eq!(party_attempts.load(Ordering::SeqCst), 2);
    client.rpc_watch_party_join("ABCDEF", &sample_party_identity(None)).await.unwrap();
    client.rpc_watch_party_link_profile(&origin_id, 1, Some("m1")).await.unwrap();
    client.rpc_watch_party_preview("ABCDEF").await.unwrap();
    client.rpc_watch_party_heartbeat("p1", &origin_id).await.unwrap();
    client.rpc_watch_party_update("p1", &origin_id, Some(&media), None).await.unwrap();
    client.rpc_watch_party_leave("p1", &origin_id).await.unwrap();
    client.rpc_watch_party_end("p1", &origin_id).await.unwrap();
    client.rpc_watch_party_set_host_only("p1", &origin_id, true).await.unwrap();
    client.rpc_watch_party_remove_member("p1", &origin_id, "m2").await.unwrap();
    client.rpc_watch_party_send_message("p1", &origin_id, "hi", "cid1").await.unwrap();
    client.rpc_watch_party_list_messages("p1", &origin_id, Some(0)).await.unwrap();
    assert_eq!(client.rpc_watch_party_clock().await.unwrap(), 1_700_000_000_123);
    assert!(client.rpc_watch_party_enabled().await.unwrap());

    // Assert exact wire literals (P1-19 + exact rpc count)
    let reqs = server.requests();
    let distinct_rpcs: std::collections::BTreeSet<&str> = reqs
        .iter()
        .filter_map(|r| r.target.split('?').next()?.strip_prefix("/rest/v1/rpc/"))
        .collect();
    assert_eq!(distinct_rpcs.len(), 59, "expected all 59 distinct RPCs");

    let start_req = reqs.iter().find(|r| r.target == "/rest/v1/rpc/start_device_login_session").unwrap();
    assert_eq!(start_req.method, "POST");
    assert_eq!(start_req.headers.get("apikey").map(String::as_str), Some("anon-key-123"));
    assert_eq!(start_req.headers.get("authorization").map(String::as_str), Some("Bearer tok-1"));
    assert_eq!(serde_json::from_str::<Value>(&start_req.body).unwrap()["p_device_type"], "mobile");

    let addons_req = reqs.iter().find(|r| r.target.starts_with("/rest/v1/addons?")).unwrap();
    assert_eq!(addons_req.method, "GET");
    assert_eq!(addons_req.headers.get("apikey").map(String::as_str), Some("anon-key-123"));

    let reg_req = reqs.iter().find(|r| r.target == "/rest/v1/rpc/register_current_device").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&reg_req.body).unwrap()["p_client_name"], "Nuvio Desktop");

    let settings_req = reqs.iter().find(|r| r.target == "/rest/v1/rpc/sync_pull_profile_settings_blob").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&settings_req.body).unwrap()["p_platform"], "desktop");

    let home_req = reqs.iter().find(|r| r.target == "/rest/v1/rpc/sync_pull_home_catalog_settings").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&home_req.body).unwrap()["p_platform"], "home_catalog_shared");

    let plugin_reqs: Vec<&CapturedReq> = reqs.iter().filter(|r| r.target == "/rest/v1/rpc/sync_push_plugins").collect();
    assert!(serde_json::from_str::<Value>(&plugin_reqs[0].body).unwrap().get("p_origin_client_id").is_some());
    assert!(serde_json::from_str::<Value>(&plugin_reqs[1].body).unwrap().get("p_origin_client_id").is_none());
    assert!(serde_json::from_str::<Value>(&plugin_reqs[2].body).unwrap().get("p_origin_client_id").is_none());

    let party_reqs: Vec<&CapturedReq> = reqs.iter().filter(|r| r.target == "/rest/v1/rpc/watch_party_create").collect();
    assert_eq!(serde_json::from_str::<Value>(&party_reqs[0].body).unwrap()["p_profile_index"], 2);
    assert!(serde_json::from_str::<Value>(&party_reqs[1].body).unwrap().get("p_profile_index").is_none());

    let push_prof = reqs.iter().find(|r| r.target == "/rest/v1/rpc/sync_push_profiles").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&push_prof.body).unwrap()["p_client_max_profiles"], 6);
}

// =========================================================================
// 2. Rate-limit cooldown suppresses fallback rewrite; 502 rewrites; writes never retry
// =========================================================================

#[tokio::test]
async fn rate_limit_suppresses_fallback_and_safe_reads_retry_once() {
    let fallback_server = MockHttpServer::start(|_req| MockResp::json(200, json!([]))).await;
    let mode = Arc::new(Mutex::new("429"));
    let mode_srv = mode.clone();
    let primary_server = MockHttpServer::start(move |_req| {
        let m = *mode_srv.lock().unwrap();
        match m {
            "429" => MockResp::json(429, json!({"error":"too many"})).with_header("Retry-After", "0"),
            "503_ra" => MockResp::json(503, json!({"error":"busy"})).with_header("Retry-After", "0"),
            "502" => MockResp::json(502, json!({"error":"bad gateway"})),
            _ => MockResp::empty(204),
        }
    })
    .await;

    let tmp = TestDir::new("ratelimit");
    let storage = tmp.open_storage();
    let mut cfg = ServerConfiguration::custom_for_test(&primary_server.base_url, "k");
    cfg.fallback_backend_url = Some(fallback_server.base_url.clone());
    let rl = Arc::new(BackendRateLimitCoordinator::new());
    let client = SupabaseClient::new(cfg, storage, rl.clone()).unwrap();

    // 429 triggers cooldown and suppresses fallback rewrite.
    assert!(client.rpc_sync_pull_profiles().await.is_err());
    assert_eq!(fallback_server.requests().len(), 0);
    rl.clear();

    // 503 + Retry-After triggers cooldown and suppresses fallback rewrite.
    *mode.lock().unwrap() = "503_ra";
    assert!(client.rpc_sync_pull_profiles().await.is_err());
    assert_eq!(fallback_server.requests().len(), 0);
    rl.clear();

    // 502 on safe-read sync_pull_* rewrites to fallback URL and succeeds.
    *mode.lock().unwrap() = "502";
    assert!(client.rpc_sync_pull_profiles().await.unwrap().is_empty());
    assert_eq!(fallback_server.requests().len(), 1);

    // Non-read push/delete NEVER retries even on 502 or 429.
    let before_primary = primary_server.requests().len();
    let before_fallback = fallback_server.requests().len();
    assert!(client.rpc_sync_push_library_items(1, &[], "nuvio-mobile-0123456789abcdef0123456789abcdef").await.is_err());
    assert_eq!(primary_server.requests().len(), before_primary + 1);
    assert_eq!(fallback_server.requests().len(), before_fallback);

    *mode.lock().unwrap() = "429";
    let before_primary = primary_server.requests().len();
    assert!(client.rpc_sync_delete_profile_data(2, "nuvio-mobile-0123456789abcdef0123456789abcdef").await.is_err());
    assert_eq!(primary_server.requests().len(), before_primary + 1);

    // NetworkStatusService probe checks Stage 1 & Stage 2 against local mock servers.
    let probe_ok = MockHttpServer::start(|_| MockResp::empty(204)).await;
    let ns = NetworkStatusService::new(NetworkProbeConfig {
        primary_internet_url: format!("{}/generate_204", probe_ok.base_url),
        fallback_internet_url: format!("{}/trace", probe_ok.base_url),
        request_timeout: Duration::from_secs(2),
        confirm_failure_delay: Duration::from_millis(10),
    })
    .unwrap();
    let ep = SupabaseEndpointConfig::new(&probe_ok.base_url, None);
    assert_eq!(ns.refresh(&ep, "anon", false).await, NetworkCondition::Online);
    let dead_ep = SupabaseEndpointConfig::new("http://127.0.0.1:9", None);
    assert_eq!(ns.refresh(&dead_ep, "anon", false).await, NetworkCondition::ServersUnreachable);
}

// =========================================================================
// 3. /.well-known/nuvio discovery validation & SSRF/size/redirect guards
// =========================================================================

#[tokio::test]
async fn server_discovery_accepts_valid_and_rejects_invalid_documents() {
    let url_holder = Arc::new(Mutex::new(String::new()));
    let url_holder_srv = url_holder.clone();
    let server = MockHttpServer::start(move |req| {
        let base = url_holder_srv.lock().unwrap().clone();
        match req.target.as_str() {
            "/ok/.well-known/nuvio" => MockResp::json(200, json!({
                "version": 1, "service": "nuvio", "self_hosted": true,
                "backend_url": base, "publishable_key": "pk_live_123",
                "capabilities": {"email_password_auth": true, "tv_login": true, "watch_party": false}
            })),
            "/redirect/.well-known/nuvio" => MockResp::empty(302).with_header("Location", "http://127.0.0.1:1/secret"),
            "/large/.well-known/nuvio" => MockResp::text(200, "application/json", &"x".repeat(DISCOVERY_MAX_BYTES + 1)),
            "/v2/.well-known/nuvio" => MockResp::json(200, json!({
                "version": 2, "service": "nuvio", "self_hosted": true,
                "backend_url": base, "publishable_key": "pk", "capabilities": {"email_password_auth": true}
            })),
            "/noauth/.well-known/nuvio" => MockResp::json(200, json!({
                "version": 1, "service": "nuvio", "self_hosted": true,
                "backend_url": base, "publishable_key": "pk", "capabilities": {"email_password_auth": false}
            })),
            "/official-backend/.well-known/nuvio" => MockResp::json(200, json!({
                "version": 1, "service": "nuvio", "self_hosted": true,
                "backend_url": "https://api.nuvio.tv.:443", "publishable_key": "pk",
                "capabilities": {"email_password_auth": true}
            })),
            _ => MockResp::empty(404),
        }
    })
    .await;
    *url_holder.lock().unwrap() = server.base_url.clone();

    let svc = ServerDiscoveryService::new("https://my-official.supabase.co")
        .with_allow_private_network(true);
    let ok = svc.discover(&format!("{}/ok", server.base_url)).await.unwrap();
    assert!(ok.is_custom);
    assert_eq!(ok.backend_url, server.base_url);
    assert_eq!(ok.publishable_key, "pk_live_123");
    assert!(ok.capabilities.tv_login);
    assert!(!ok.capabilities.watch_party);

    assert_eq!(svc.discover(&format!("{}/redirect", server.base_url)).await.unwrap_err().failure, ServerDiscoveryFailure::HttpError);
    assert_eq!(svc.discover(&format!("{}/large", server.base_url)).await.unwrap_err().failure, ServerDiscoveryFailure::ResponseTooLarge);
    assert_eq!(svc.discover(&format!("{}/v2", server.base_url)).await.unwrap_err().failure, ServerDiscoveryFailure::UnsupportedVersion);
    assert_eq!(svc.discover(&format!("{}/noauth", server.base_url)).await.unwrap_err().failure, ServerDiscoveryFailure::UnsupportedAuthentication);
    assert_eq!(svc.discover(&format!("{}/official-backend", server.base_url)).await.unwrap_err().failure, ServerDiscoveryFailure::OfficialServer);
    assert_eq!(svc.discover("https://api.nuvio.tv.").await.unwrap_err().failure, ServerDiscoveryFailure::OfficialServer);
    assert_eq!(svc.discover("https://api.nuvio.tv:443").await.unwrap_err().failure, ServerDiscoveryFailure::OfficialServer);
    assert_eq!(svc.discover("https://user:pass@self.example.com").await.unwrap_err().failure, ServerDiscoveryFailure::InvalidUrl);
    assert_eq!(svc.discover("https://self.example.com?a=1").await.unwrap_err().failure, ServerDiscoveryFailure::InvalidUrl);
    assert_eq!(svc.discover("https://self.example.com#x").await.unwrap_err().failure, ServerDiscoveryFailure::InvalidUrl);
}

// =========================================================================
// 4. PhoenixRealtimeClient replays unanswered heartbeat ref="42" on reconnect
// =========================================================================

#[tokio::test]
async fn phoenix_realtime_replays_unanswered_heartbeat_on_reconnect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = mpsc::channel::<String>(8);

    let ws_srv = tokio::spawn(async move {
        // Connection 1: receive heartbeat ref="42" and drop without replying.
        let (tcp1, _) = listener.accept().await.unwrap();
        let mut ws1 = accept_async(tcp1).await.unwrap();
        if let Some(Ok(Message::Text(text))) = ws1.next().await {
            tx.send(text.to_string()).await.unwrap();
        }
        drop(ws1);

        // Connection 2: receive replayed heartbeat ref="42", then reply so tracker clears.
        let (tcp2, _) = listener.accept().await.unwrap();
        let mut ws2 = accept_async(tcp2).await.unwrap();
        if let Some(Ok(Message::Text(text))) = ws2.next().await {
            tx.send(text.to_string()).await.unwrap();
            let reply = json!({"topic":"phoenix","event":"phx_reply","payload":{"status":"ok"},"ref":"42"});
            ws2.send(Message::Text(reply.to_string().into())).await.unwrap();
        }
    });

    let client = PhoenixRealtimeClient::with_url(
        format!("ws://127.0.0.1:{}/realtime/v1?nuvio_realtime=1", addr.port()),
        Duration::from_millis(10),
    );
    client.connect().await.unwrap();
    client.send_heartbeat("42").await.unwrap();
    assert_eq!(client.unanswered_heartbeat_ref().await.as_deref(), Some("42"));
    assert!(matches!(client.recv().await, Ok(None) | Err(_))); // server dropped abruptly without Close frame

    client.reconnect().await.unwrap();
    let first = serde_json::from_str::<Value>(&rx.recv().await.unwrap()).unwrap();
    let second = serde_json::from_str::<Value>(&rx.recv().await.unwrap()).unwrap();
    assert_eq!(first, json!({"topic":"phoenix","event":"heartbeat","payload":{},"ref":"42"}));
    assert_eq!(second, first);

    let reply = client.recv().await.unwrap().unwrap();
    assert_eq!(reply.ref_id.as_deref(), Some("42"));
    assert_eq!(client.unanswered_heartbeat_ref().await, None);
    ws_srv.await.unwrap();
}

// =========================================================================
// 5. AuthRepository: login, refresh dedup, 401 wipe vs 503/HTML keep,
//    anonymous mode, device-link + QR + exchange + expiry, server switch
// =========================================================================

#[tokio::test]
async fn auth_lifecycle_refresh_dedup_device_link_and_server_switch() {
    let refresh_hits = Arc::new(AtomicUsize::new(0));
    let poll_hits = Arc::new(AtomicUsize::new(0));
    let refresh_mode = Arc::new(Mutex::new("ok"));
    let poll_mode = Arc::new(Mutex::new("approve"));

    let refresh_hits_s = refresh_hits.clone();
    let poll_hits_s = poll_hits.clone();
    let refresh_mode_s = refresh_mode.clone();
    let poll_mode_s = poll_mode.clone();

    let server = MockHttpServer::start(move |req| {
        if req.target == "/auth/v1/token?grant_type=password" {
            return MockResp::json(200, json!({
                "access_token":"acc-1","refresh_token":"ref-1","token_type":"bearer","expires_in":3600,
                "user":{"id":"user-1","email":"u@example.com"}
            }));
        }
        if req.target == "/auth/v1/token?grant_type=refresh_token" {
            refresh_hits_s.fetch_add(1, Ordering::SeqCst);
            let mode = *refresh_mode_s.lock().unwrap();
            return match mode {
                "ok" => {
                    std::thread::sleep(Duration::from_millis(40));
                    MockResp::json(200, json!({
                        "access_token":"acc-2","refresh_token":"ref-2","token_type":"bearer","expires_in":3600,
                        "user":{"id":"user-1","email":"u@example.com"}
                    }))
                }
                "html_503" => MockResp::text(503, "text/html", "<html>Cloudflare</html>"),
                "invalid_400" => MockResp::json(400, json!({"error":"invalid_grant","error_description":"Invalid Refresh Token"})),
                _ => MockResp::empty(500),
            };
        }
        if req.target == "/auth/v1/user" {
            return MockResp::json(200, json!({"id":"user-tv","email":"tv@example.com"}));
        }
        if req.target == "/rest/v1/rpc/start_device_login_session" {
            return MockResp::json(200, json!([{
                "device_code":"devcode-1","user_code":"XY98ZQ",
                "verification_uri_complete":"https://nuvio.tv/link?code=XY98ZQ","poll_interval_seconds":2
            }]));
        }
        if req.target == "/rest/v1/rpc/poll_tv_login_session" {
            let n = poll_hits_s.fetch_add(1, Ordering::SeqCst);
            let mode = *poll_mode_s.lock().unwrap();
            return if mode == "expired" {
                MockResp::json(200, json!([{"status":"expired"}]))
            } else if n == 0 {
                MockResp::json(200, json!([{"status":"pending"}]))
            } else {
                MockResp::json(200, json!([{"status":"approved"}]))
            };
        }
        if req.target == "/functions/v1/tv-logins-exchange" {
            return MockResp::json(200, json!({
                "access_token":"tv-acc","refresh_token":"tv-ref","expires_in":3600
            }));
        }
        MockResp::empty(404)
    })
    .await;

    let tmp = TestDir::new("auth");
    let storage = tmp.open_storage();
    let runtime = RuntimeConfig {
        supabase_url: "https://official.example.test".to_owned(),
        supabase_anon_key: "off-key".to_owned(),
        ..Default::default()
    };
    let server_store = Arc::new(ServerConfigurationStore::new(storage.clone(), &runtime));
    let cfg = ServerConfiguration::custom_for_test(&server.base_url, "anon");
    let client = SupabaseClient::new(cfg.clone(), storage.clone(), Arc::new(BackendRateLimitCoordinator::new())).unwrap();
    let auth = AuthRepository::new(client.clone(), storage.clone(), server_store);
    let mut events = auth.subscribe_events();

    // Email login stores session EXCLUSIVELY in vault, zero plaintext in SQLite.
    let session = auth.sign_in_with_email("u@example.com", "pw123456").await.unwrap();
    assert_eq!(session.access_token, "acc-1");
    let db_bytes = fs::read(storage.paths().db_path()).unwrap();
    assert!(!db_bytes.windows(5).any(|w| w == b"acc-1" || w == b"ref-1"));

    // Concurrent refresh dedup: 4 waiters call refresh("acc-1") -> ONLY 1 HTTP call!
    let mut handles = Vec::new();
    for _ in 0..4 {
        let a = auth.clone();
        handles.push(tokio::spawn(async move { a.refresh_session("acc-1").await.unwrap() }));
    }
    for h in handles {
        assert_eq!(h.await.unwrap().access_token, "acc-2");
    }
    assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);

    // 503 HTML Cloudflare page keeps stored session!
    *refresh_mode.lock().unwrap() = "html_503";
    assert!(auth.refresh_session("acc-2").await.is_err());
    assert!(auth.load_stored_session().await.unwrap().is_some());

    // Terminal invalid_grant wipes vault session and emits AuthInvalidated.
    *refresh_mode.lock().unwrap() = "invalid_400";
    assert!(auth.refresh_session("acc-2").await.is_err());
    assert!(auth.load_stored_session().await.unwrap().is_none());
    assert_eq!(auth.state(), AuthState::Unauthenticated);
    assert!(matches!(events.try_recv().unwrap(), AuthEvent::AuthInvalidated { .. }));

    // Anonymous guest skips cloud RPCs.
    let reqs_before_anon = server.requests().len();
    let anon = auth.sign_in_anonymously().await.unwrap();
    assert!(anon.is_anonymous());
    let profiles = ProfileRepository::new(client.clone(), auth.clone(), storage.clone());
    let _ = profiles.pull_profiles().await.unwrap();
    assert_eq!(server.requests().len(), reqs_before_anon);

    // Device-link start -> QR SVG -> pending -> approved -> tv-logins-exchange (fetches /auth/v1/user!).
    let device_link = DeviceLinkAuth::new(client.clone(), auth.clone())
        .with_poll_options(Duration::from_millis(5), 5);
    let dl_session = device_link.run_flow("Test PC").await.unwrap();
    assert_eq!(dl_session.access_token, "tv-acc");
    assert_eq!(dl_session.user.id, "user-tv");

    // Device-link expired status.
    *poll_mode.lock().unwrap() = "expired";
    assert_eq!(
        device_link.run_flow("Test PC").await.unwrap_err(),
        DeviceLinkAuthFailure::Expired
    );

    // Server switch clears vault session & resets client state.
    assert!(auth.load_stored_session().await.unwrap().is_some());
    auth.switch_server(Some(ServerConfiguration::custom_for_test("http://127.0.0.1:9999", "k2"))).await.unwrap();
    assert!(client.access_token().await.is_none());
    assert!(client.supports_plugins_origin_client_id());
    assert_eq!(auth.state(), AuthState::Unauthenticated);
}

// =========================================================================
// 6. ProfileRepository: 6-cap, pull-before-create, uses_primary_*,
//    vault-only PIN digest parity, invalidation, lockout, RememberedStartup
// =========================================================================

#[tokio::test]
async fn profiles_cap_pin_vault_isolation_and_remembered_startup() {
    let remote_profiles = Arc::new(Mutex::new(vec![json!({
        "id":"p1","user_id":"u1","profile_index":1,"name":"Primary","avatar_color_hex":"#1E88E5",
        "uses_primary_addons":false,"uses_primary_plugins":false,"pin_enabled":true,
        "pin_locked_until":"2099-12-25T16:00:00Z","created_at":"","updated_at":"v1"
    })]));
    let pull_count = Arc::new(AtomicUsize::new(0));
    let remote_s = remote_profiles.clone();
    let pull_s = pull_count.clone();

    let server = MockHttpServer::start(move |req| match req.target.as_str() {
        "/rest/v1/rpc/sync_pull_profiles" => {
            pull_s.fetch_add(1, Ordering::SeqCst);
            MockResp::json(200, Value::Array(remote_s.lock().unwrap().clone()))
        }
        "/rest/v1/rpc/sync_push_profiles" => {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            let incoming = body["p_profiles"].as_array().unwrap().clone();
            let existing_map: HashMap<i64, Value> = remote_s
                .lock()
                .unwrap()
                .iter()
                .filter_map(|row| row["profile_index"].as_i64().map(|idx| (idx, row.clone())))
                .collect();
            let updated: Vec<Value> = incoming
                .into_iter()
                .map(|mut p| {
                    let p_idx = p["profile_index"].as_i64().unwrap_or(1);
                    let prev_pin_enabled = existing_map
                        .get(&p_idx)
                        .and_then(|r| r["pin_enabled"].as_bool())
                        .unwrap_or(false);
                    let prev_locked_until = existing_map
                        .get(&p_idx)
                        .and_then(|r| r.get("pin_locked_until").cloned())
                        .unwrap_or(Value::Null);
                    let obj = p.as_object_mut().unwrap();
                    obj.insert("id".to_owned(), json!(format!("p{p_idx}")));
                    obj.insert("pin_enabled".to_owned(), json!(prev_pin_enabled));
                    obj.insert("pin_locked_until".to_owned(), prev_locked_until);
                    obj.insert("updated_at".to_owned(), json!("v1"));
                    p
                })
                .collect();
            *remote_s.lock().unwrap() = updated;
            MockResp::empty(204)
        }
        "/rest/v1/rpc/verify_profile_pin" => {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            if body["p_pin"] == "1234" {
                MockResp::json(200, json!({"unlocked":true,"retry_after_seconds":0}))
            } else {
                MockResp::json(200, json!({"unlocked":false,"retry_after_seconds":30,"message":"Locked"}))
            }
        }
        "/rest/v1/rpc/sync_delete_profile_data" => MockResp::empty(204),
        _ => MockResp::empty(404),
    })
    .await;

    let tmp = TestDir::new("profiles");
    let storage = tmp.open_storage();
    let runtime = RuntimeConfig::default();
    let store = Arc::new(ServerConfigurationStore::new(storage.clone(), &runtime));
    let client = SupabaseClient::new(
        ServerConfiguration::custom_for_test(&server.base_url, "anon"),
        storage.clone(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    let auth = AuthRepository::new(client.clone(), storage.clone(), store);
    auth.import_session(sample_session("acc", "ref", "u1")).await.unwrap();

    let profiles = ProfileRepository::new(client, auth, storage.clone());
    // Create profiles 2..=6 -> Created; 7th -> LimitReached.
    for idx in 2..=6 {
        let res = profiles
            .create_profile(&format!("P{idx}"), PROFILE_COLORS[idx % PROFILE_COLORS.len()], None, None, idx == 2, idx == 2)
            .await;
        assert_eq!(res, ProfileCreationResult::Created);
    }
    assert!(pull_count.load(Ordering::SeqCst) >= 5);
    assert_eq!(
        profiles.create_profile("TooMany", "#000000", None, None, false, false).await,
        ProfileCreationResult::LimitReached
    );

    // Secondary profile with uses_primary_addons/plugins resolves to 1.
    assert_eq!(profiles.effective_addon_profile_id(2).await, 1);
    assert_eq!(profiles.effective_plugin_profile_id(2).await, 1);
    assert_eq!(profiles.effective_addon_profile_id(3).await, 3);

    // Lockout propagation on wrong online PIN.
    let locked = profiles.verify_pin(1, "0000").await;
    assert!(!locked.unlocked);
    assert_eq!(locked.retry_after_seconds, 30);

    // Successful online PIN caches exact ref SHA-256 digest in SecretVault ONLY (zero plaintext in SQLite).
    let pin_key = pin_cache_vault_key(&server_hash_for_url(&server.base_url), "u1", 1);
    assert!(profiles.verify_pin(1, "1234").await.unlocked);
    let vault_raw = storage.vault().get_secret(&pin_key).unwrap().unwrap();
    let cached_json: Value = serde_json::from_str(&vault_raw).unwrap();
    let salt = cached_json["salt"].as_str().unwrap();
    let expected_digest = hex::encode(Sha256::digest(format!("profile:1:{salt}:1234").as_bytes()));
    assert_eq!(cached_json["digest"].as_str().unwrap(), expected_digest);
    let db_bytes = fs::read(storage.paths().db_path()).unwrap();
    assert!(!db_bytes.windows(expected_digest.len()).any(|w| w == expected_digest.as_bytes()));

    // Verify SQLite pin_cache_* columns remain NULL.
    let null_count: i64 = storage
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM profiles WHERE pin_cache_salt IS NOT NULL OR pin_cache_digest IS NOT NULL",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(null_count, 0);

    // Offline verify respects future pin_locked_until!
    let locked_offline = profiles.verify_pin_locally(1, "1234").await;
    assert!(!locked_offline.unlocked);
    assert!(locked_offline.retry_after_seconds > 0);

    // Clear lockout -> offline verify succeeds, then invalidates on updated_at change.
    remote_profiles.lock().unwrap()[0].as_object_mut().unwrap().insert("pin_locked_until".to_owned(), Value::Null);
    profiles.pull_profiles().await.unwrap();
    assert!(profiles.verify_pin_locally(1, "1234").await.unlocked);
    // updated_at change invalidates cache.
    remote_profiles.lock().unwrap()[0].as_object_mut().unwrap().insert("updated_at".to_owned(), json!("v2"));
    profiles.pull_profiles().await.unwrap();
    assert!(!profiles.verify_pin_locally(1, "1234").await.unlocked);
    assert!(storage.vault().get_secret(&pin_key).unwrap().is_none());

    // Ghost rows purged when remote deletes profile 6; missing profile fails closed; update_profile rejects missing profile.
    remote_profiles.lock().unwrap().retain(|p| p["profile_index"] != 6);
    profiles.pull_profiles().await.unwrap();
    assert!(!profiles.verify_pin_locally(6, "1234").await.unlocked);
    let sql_count: i64 = storage
        .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM profiles WHERE profile_index = 6", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(sql_count, 0);
    assert!(
        profiles
            .update_profile(ProfilePushPayload {
                profile_index: 6,
                name: "Ghost".to_owned(),
                avatar_color_hex: "#000000".to_owned(),
                uses_primary_addons: false,
                uses_primary_plugins: false,
                avatar_id: None,
                avatar_url: None,
                profile_background_id: None,
                profile_background_url: None,
            })
            .await
            .is_err()
    );

    // RememberedStartup routing.
    let list = profiles.state().await.profiles;
    assert_eq!(remembered_startup(&list, false, true, 1), RememberedStartup::ChooseProfile);
    assert_eq!(remembered_startup(&list, true, false, 1), RememberedStartup::ChooseProfile);
    assert!(matches!(remembered_startup(&list, true, true, 1), RememberedStartup::Unlock(_)));
    assert!(matches!(remembered_startup(&list, true, true, 2), RememberedStartup::Enter(_)));

    // Switch updates monotonic epoch.
    let e1 = profiles.switch_to_profile(2).await.unwrap();
    let e2 = profiles.switch_to_profile(3).await.unwrap();
    assert!(e2 > e1);
    assert_eq!(profiles.active_profile_index(), 3);
}

#[tokio::test]
async fn phoenix_realtime_concurrent_recv_send_heartbeat_disconnect_no_deadlock() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (seen_tx, mut seen_rx) = mpsc::channel::<String>(8);

    let ws_srv = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(tcp).await.unwrap();
        while let Some(Ok(msg)) = ws.next().await {
            match msg {
                Message::Text(text) => {
                    let _ = seen_tx.send(text.to_string()).await;
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    });

    let client = Arc::new(PhoenixRealtimeClient::with_url(
        format!("ws://127.0.0.1:{}/realtime/v1?nuvio_realtime=1", addr.port()),
        Duration::from_millis(10),
    ));
    client.connect().await.unwrap();

    let start = std::time::Instant::now();
    let recv_client = client.clone();
    let recv_task = tokio::spawn(async move { recv_client.recv().await });

    // Give recv_task a moment to park inside ws_stream.next().await.
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Concurrent send + send_heartbeat must NOT deadlock behind recv().
    client
        .send(&RealtimeMessage {
            topic: watch_party_topic("room-1"),
            event: "chat".to_owned(),
            payload: json!({"body":"hello"}),
            ref_id: Some("10".to_owned()),
        })
        .await
        .unwrap();
    client.send_heartbeat("77").await.unwrap();
    assert!(seen_rx.recv().await.unwrap().contains("room-1"));
    assert!(seen_rx.recv().await.unwrap().contains("\"ref\":\"77\""));

    // disconnect() must unblock parked recv() promptly.
    client.disconnect().await;
    let recv_res = tokio::time::timeout(Duration::from_millis(500), recv_task)
        .await
        .expect("recv did not unblock on disconnect")
        .unwrap();
    assert!(matches!(recv_res, Ok(None)));
    assert!(start.elapsed() < Duration::from_millis(500));
    let _ = ws_srv.await;
}

#[tokio::test]
async fn client_auto_refreshes_expired_jwt_and_pin_rejects_http_errors() {
    let profile_calls = Arc::new(AtomicUsize::new(0));
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let profile_calls_s = profile_calls.clone();
    let refresh_calls_s = refresh_calls.clone();

    let server = MockHttpServer::start(move |req| {
        if req.target == "/rest/v1/rpc/sync_pull_profiles" {
            let n = profile_calls_s.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return MockResp::json(
                    401,
                    json!({"message":"invalid JWT: unable to parse or verify signature, token is expired"}),
                );
            }
            assert_eq!(req.headers.get("authorization").map(String::as_str), Some("Bearer fresh-tok"));
            return MockResp::json(200, json!([]));
        }
        if req.target == "/auth/v1/token?grant_type=refresh_token" {
            let n = refresh_calls_s.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return MockResp::json(200, json!({
                    "access_token":"fresh-tok","refresh_token":"fresh-ref","token_type":"bearer","expires_in":3600,
                    "user":{"id":"u1","email":"u@example.com"}
                }));
            }
            std::thread::sleep(Duration::from_millis(30));
            return MockResp::json(400, json!({"error":"invalid_grant","error_description":"Invalid Refresh Token"}));
        }
        if req.target == "/rest/v1/rpc/verify_profile_pin" {
            return MockResp::json(403, json!({"message":"forbidden"}));
        }
        MockResp::empty(404)
    })
    .await;

    let tmp = TestDir::new("auto_refresh_pin");
    let storage = tmp.open_storage();
    let runtime = RuntimeConfig::default();
    let store = Arc::new(ServerConfigurationStore::new(storage.clone(), &runtime));
    let client = SupabaseClient::new(
        ServerConfiguration::custom_for_test(&server.base_url, "anon"),
        storage.clone(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    let auth = AuthRepository::new(client.clone(), storage.clone(), store);
    auth.import_session(sample_session("expired-tok", "ref-1", "u1")).await.unwrap();

    // Auto-refresh retries once on GoTrue expired-JWT 401 and succeeds!
    assert!(client.rpc_sync_pull_profiles().await.unwrap().is_empty());
    assert_eq!(profile_calls.load(Ordering::SeqCst), 2);
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);

    // Concurrent terminal invalid_grant fires ONLY 1 refresh call and emits 1 AuthInvalidated.
    let mut events = auth.subscribe_events();
    let mut handles = Vec::new();
    for _ in 0..4 {
        let a = auth.clone();
        handles.push(tokio::spawn(async move { a.refresh_session("fresh-tok").await }));
    }
    for h in handles {
        assert!(h.await.unwrap().is_err());
    }
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 2);
    assert!(matches!(events.try_recv().unwrap(), AuthEvent::AuthInvalidated { .. }));
    assert!(events.try_recv().is_err());

    // HTTP 403 on verify_pin must NOT fall back to offline PIN cache.
    auth.import_session(sample_session("tok-2", "ref-2", "u1")).await.unwrap();
    let profiles = ProfileRepository::new(client.clone(), auth.clone(), storage.clone());
    storage
        .with_conn(|c| {
            c.execute(
                "UPDATE profiles SET user_id = 'u1', pin_enabled = 1, updated_at = 'v1' WHERE profile_index = 1",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    storage
        .set_kv(
            PROFILE_META_KV_KEY,
            r#"{"user_id":"u1","active_profile_index":1,"has_ever_selected_profile":true,"remember_last_profile_enabled":false,"remember_last_profile_explicit":true}"#,
        )
        .unwrap();
    assert!(profiles.load_cached().await.unwrap());
    profiles.remember_verified_pin(1, "1234").await.unwrap();
    assert!(profiles.verify_pin_locally(1, "1234").await.unlocked);
    assert!(!profiles.verify_pin(1, "1234").await.unlocked);

    // Server switch clears PIN cache & cached origin_client_id.
    let pin_key = pin_cache_vault_key(&server_hash_for_url(&server.base_url), "u1", 1);
    assert!(storage.vault().get_secret(&pin_key).unwrap().is_some());
    let _ = client.origin_client_id().await.unwrap();
    auth.switch_server(Some(ServerConfiguration::custom_for_test("http://127.0.0.1:9998", "k2"))).await.unwrap();
    assert!(storage.vault().get_secret(&pin_key).unwrap().is_none());
}

// =========================================================================
// H-01: Default-strict SSRF rejection on ServerDiscoveryService
// =========================================================================

#[tokio::test]
async fn server_discovery_blocks_ssrf_targets_by_default() {
    let server = MockHttpServer::start(|_| {
        MockResp::json(
            200,
            json!({
                "version": 1,
                "service": "nuvio",
                "self_hosted": true,
                "backend_url": "http://127.0.0.1:8000",
                "publishable_key": "pk_priv",
                "capabilities": {"email_password_auth": true}
            }),
        )
    })
    .await;

    let svc = ServerDiscoveryService::new("https://my-official.supabase.co");
    for bad in [
        format!("{}/ok", server.base_url),
        "http://127.0.0.1:54321".to_owned(),
        "http://localhost:54321".to_owned(),
        "http://169.254.169.254/latest/meta-data".to_owned(),
        "http://[::1]:54321".to_owned(),
        "ftp://1.1.1.1".to_owned(),
        "https://user:pass@1.1.1.1".to_owned(),
    ] {
        let err = svc.discover(&bad).await.expect_err(&format!("expected SSRF block for {bad}"));
        assert_eq!(err.failure, ServerDiscoveryFailure::InvalidUrl, "url={bad}, err={err:?}");
    }

    let doc = r#"{"version":1,"service":"nuvio","self_hosted":true,"backend_url":"http://127.0.0.1:8000","publishable_key":"pk","capabilities":{"email_password_auth":true}}"#;
    let err = svc
        .parse_document("https://1.1.1.1/.well-known/nuvio", false, doc)
        .expect_err("expected private backend_url rejection");
    assert_eq!(err.failure, ServerDiscoveryFailure::InvalidUrl);
}

// =========================================================================
// L-15: validate_session caches validated_user_id after expired-JWT refresh
// =========================================================================

#[tokio::test]
async fn validate_session_caches_user_id_after_expired_jwt_refresh() {
    let user_calls = Arc::new(AtomicUsize::new(0));
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let u_calls = user_calls.clone();
    let r_calls = refresh_calls.clone();

    let server = MockHttpServer::start(move |req| {
        if req.target == "/auth/v1/user" {
            u_calls.fetch_add(1, Ordering::SeqCst);
            return MockResp::json(401, json!({"message": "JWT expired"}));
        }
        if req.target == "/auth/v1/token?grant_type=refresh_token" {
            r_calls.fetch_add(1, Ordering::SeqCst);
            return MockResp::json(
                200,
                json!({
                    "access_token": "refreshed-tok",
                    "refresh_token": "ref-2",
                    "token_type": "bearer",
                    "expires_in": 3600,
                    "user": {"id": "u1", "email": "u@example.com"}
                }),
            );
        }
        MockResp::empty(404)
    })
    .await;

    let tmp = TestDir::new("validate_cache");
    let storage = tmp.open_storage();
    let runtime = RuntimeConfig::default();
    let store = Arc::new(ServerConfigurationStore::new(storage.clone(), &runtime));
    let client = SupabaseClient::new(
        ServerConfiguration::custom_for_test(&server.base_url, "anon"),
        storage.clone(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    let auth = AuthRepository::new(client, storage.clone(), store);

    // Write session directly into vault so validated_user_id starts empty.
    let session = sample_session("expired-tok", "ref-1", "u1");
    let key = session_vault_key(&server.base_url);
    storage
        .vault()
        .set_secret(&key, &serde_json::to_string(&session).unwrap())
        .unwrap();
    assert!(auth.validate_session().await);
    assert_eq!(user_calls.load(Ordering::SeqCst), 1);
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);

    // Second validate_session() must hit cached validated_user_id without calling /auth/v1/user.
    assert!(auth.validate_session().await);
    assert_eq!(user_calls.load(Ordering::SeqCst), 1);
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
}
