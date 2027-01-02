use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nuvio_core::{AppError, AppPaths, AppStorage, MasterKeyProvider};
use nuvio_streams::downloads::*;
use nuvio_streams::models::{StreamBehaviorHints, StreamItem, StreamSubtitle};
use nuvio_streams::servers::models::{is_same_origin, scrub_url_tokens};
use nuvio_streams::servers::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ---------------------------------------------------------------------------
// Minimal in-process HTTP/1.1 mock server & test fixtures
// ---------------------------------------------------------------------------

struct MemoryKeyProvider(Mutex<Option<[u8; 32]>>);

impl MemoryKeyProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(None)))
    }
}

impl MasterKeyProvider for MemoryKeyProvider {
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

struct TempWorkspace(PathBuf);

impl TempWorkspace {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "nuvio_streams_p6c_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn open_storage(&self) -> Arc<AppStorage> {
        let paths = AppPaths::from_roots(self.0.join("data"), self.0.join("cache"), None);
        Arc::new(AppStorage::open_with_key_provider(paths, MemoryKeyProvider::new()).unwrap())
    }

    fn downloads_root(&self) -> PathBuf {
        self.0.join("downloads")
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
struct RecordedReq {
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
    /// If set, writes `Content-Length: total` but cuts connection after `body.len()` bytes.
    advertise_content_length: Option<usize>,
    delay: Option<Duration>,
}

impl MockResp {
    fn json(status: u16, val: serde_json::Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: val.to_string().into_bytes(),
            advertise_content_length: None,
            delay: None,
        }
    }

    fn bytes(status: u16, data: Vec<u8>, extra_headers: Vec<(&str, String)>) -> Self {
        Self {
            status,
            headers: extra_headers
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
            body: data,
            advertise_content_length: None,
            delay: None,
        }
    }

    fn text(status: u16, content_type: &str, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), content_type.to_owned())],
            body: body.as_bytes().to_vec(),
            advertise_content_length: None,
            delay: None,
        }
    }
}

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedReq>>>,
    _task: tokio::task::JoinHandle<()>,
}

impl MockServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(RecordedReq) -> MockResp + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let handler = Arc::new(handler);

        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let log = Arc::clone(&log);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let Some(req) = read_http_request(&mut stream).await else {
                        return;
                    };
                    log.lock().unwrap().push(req.clone());
                    let resp = handler(req);
                    if let Some(d) = resp.delay {
                        tokio::time::sleep(d).await;
                    }
                    let advertised_len = resp.advertise_content_length.unwrap_or(resp.body.len());
                    let reason = match resp.status {
                        200 => "OK",
                        206 => "Partial Content",
                        302 => "Found",
                        400 => "Bad Request",
                        401 => "Unauthorized",
                        403 => "Forbidden",
                        404 => "Not Found",
                        416 => "Range Not Satisfiable",
                        422 => "Unprocessable Entity",
                        500 => "Internal Server Error",
                        _ => "Status",
                    };
                    let mut head = format!(
                        "HTTP/1.1 {} {reason}\r\nContent-Length: {advertised_len}\r\nConnection: close\r\n",
                        resp.status
                    );
                    for (k, v) in resp.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&resp.body).await;
                    let _ = stream.flush().await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        Self {
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            requests,
            _task: task,
        }
    }

    fn recorded(&self) -> Vec<RecordedReq> {
        self.requests.lock().unwrap().clone()
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<RecordedReq> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_str.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }
    let mut body_bytes = buf[header_end..].to_vec();
    while body_bytes.len() < content_length {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        body_bytes.extend_from_slice(&tmp[..n]);
    }
    body_bytes.truncate(content_length);
    Some(RecordedReq {
        method,
        target,
        headers,
        body: String::from_utf8_lossy(&body_bytes).into_owned(),
    })
}

fn assert_db_contains_no_secret(ws: &TempWorkspace, secret: &str) {
    let paths = AppPaths::from_roots(ws.0.join("data"), ws.0.join("cache"), None);
    for p in [
        paths.db_path(),
        paths.db_path().with_file_name("nuvio.db-wal"),
        paths.db_path().with_file_name("nuvio.db-shm"),
    ] {
        if p.exists() {
            let bytes = fs::read(&p).unwrap();
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "secret leaked in plaintext SQLite file {}",
                p.display()
            );
        }
    }
}

fn count_subtitle_dirs(dir: &Path) -> usize {
    if !dir.exists() {
        return 0;
    }
    let mut count = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == SUBTITLES_DIR_NAME) {
                count += 1;
            }
            count += count_subtitle_dirs(&p);
        }
    }
    count
}

fn base_stream(url: &str) -> StreamItem {
    let mut s = StreamItem::minimal("TestAddon", "addon-1");
    s.name = Some("Test Movie 1080p".to_owned());
    s.url = Some(url.to_owned());
    s
}

async fn wait_for_status(engine: &DownloadEngine, id: &str, timeout: Duration) -> DownloadItem {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(item) = engine.store().get(id).unwrap()
            && matches!(
                item.status,
                DownloadStatus::Completed | DownloadStatus::Failed | DownloadStatus::Cancelled
            )
        {
            return item;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for download {id}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

// ---------------------------------------------------------------------------
// 1. Registered providers, srv1: IDs, and Desktop Platform P1-07
// ---------------------------------------------------------------------------

#[test]
fn registered_providers_strict_parity_and_srv1_roundtrip() {
    assert_eq!(REGISTERED_SERVER_PROVIDERS, ["jellyfin", "emby", "plex", "silo"]);
    for forbidden in ["webdav", "smb", "local", "dlna", "ftp"] {
        assert!(!REGISTERED_SERVER_PROVIDERS.contains(&forbidden));
    }

    let os = desktop_client_platform();
    assert!(matches!(os, "Windows" | "macOS" | "Linux"));
    assert_ne!(os, "Android");
    assert!(!desktop_silo_platform().eq_ignore_ascii_case("android"));
    assert!(desktop_default_capabilities().direct_play_all);

    let encoded = encode_server_id("conn-1", "a:b%c:d%3A");
    assert!(is_server_id(&encoded));
    assert_eq!(encoded, "srv1:conn-1:a%3Ab%25c%3Ad%253A");
    let decoded = decode_server_id(&encoded).unwrap();
    assert_eq!(decoded.connection_id, "conn-1");
    assert_eq!(decoded.item_id, "a:b%c:d%3A");

    assert!(!is_server_id("tt0133093"));
    assert!(decode_server_id("srv1:conn:raw:colon").is_none());
    assert!(decode_server_id("srv1::item").is_none());
    assert!(decode_server_id("srv1:conn:").is_none());
}

// ---------------------------------------------------------------------------
// 2. Jellyfin (>= 10.9) & Emby (>= 4.7) golden tests + vault-only storage
// ---------------------------------------------------------------------------

#[tokio::test]
async fn jellyfin_auth_catalog_direct_play_fallback_report_and_vault_only() {
    let ws = TempWorkspace::new("jellyfin");
    let storage = ws.open_storage();
    let store = ServerStore::new(Arc::clone(&storage));
    let secret_token = "JF_SECRET_ACCESS_TOKEN_987654";

    let server = MockServer::start(move |req| {
        if req.target.starts_with("/System/Info/Public") {
            return MockResp::json(
                200,
                json!({ "ServerName": "Home JF", "Version": "10.9.11", "Id": "jf-srv-1" }),
            );
        }
        if req.target == "/Users/AuthenticateByName" {
            return MockResp::json(
                200,
                json!({
                    "AccessToken": secret_token,
                    "ServerId": "jf-srv-1",
                    "User": { "Id": "u-1", "Name": "alice" }
                }),
            );
        }
        if req.target.starts_with("/UserViews") {
            return MockResp::json(
                200,
                json!({ "Items": [{ "Id": "lib-movies", "Name": "Movies", "CollectionType": "movies" }] }),
            );
        }
        if req.target.starts_with("/Items/mov-1/PlaybackInfo") {
            let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
            let enable_dp = body["EnableDirectPlay"].as_bool().unwrap();
            let dp_profiles = body["DeviceProfile"]["DirectPlayProfiles"].as_array().unwrap();
            if enable_dp {
                assert!(dp_profiles[0].get("Container").is_none(), "directPlayAll must send wildcard profile");
            }
            return MockResp::json(
                200,
                json!({
                    "PlaySessionId": "ps-1",
                    "MediaSources": [{
                        "Id": "ms-1",
                        "SupportsDirectPlay": enable_dp,
                        "SupportsDirectStream": false,
                        "TranscodingUrl": "/Videos/mov-1/master.m3u8?TranscodeReasons=ContainerNotSupported&SubtitleStreamIndex=2",
                        "ETag": "etag1",
                        "MediaStreams": [
                            { "Type": "Audio", "Index": 1, "Language": "eng", "DisplayTitle": "English" },
                            { "Type": "Subtitle", "Index": 2, "Language": "eng", "DeliveryMethod": "Encode", "DisplayTitle": "Burn PGS" }
                        ]
                    }]
                }),
            );
        }
        if req.target.starts_with("/Sessions/Playing")
            || req.target.starts_with("/UserPlayedItems/")
        {
            return MockResp::json(200, json!({}));
        }
        MockResp::json(404, json!({}))
    })
    .await;

    let jf = JellyfinProvider::jellyfin("dev-jf-1").unwrap();
    let sign_in = jf.sign_in(&server.base_url, "alice", "pw").await.unwrap();
    assert!(!format!("{sign_in:?}").contains(secret_token));

    let conn = ServerConnection {
        id: "jf1".to_owned(),
        provider_id: JELLYFIN_ID.to_owned(),
        name: sign_in.server_name.clone(),
        address: sign_in.address.clone(),
        remote_server_id: sign_in.server_id.clone(),
        remote_user_id: sign_in.user_id.clone(),
        user_name: sign_in.user_name.clone(),
        credential_ref: String::new(),
        libraries: Vec::new(),
        enabled: true,
        use_catalog_metadata: true,
        import_watch_state: false,
    };
    store.save(1, &conn, &sign_in.token, None).unwrap();
    assert_eq!(
        storage.vault().get_secret("p1:server:jf1:token").unwrap().as_deref(),
        Some(secret_token)
    );
    assert_db_contains_no_secret(&ws, secret_token);

    let session = store.load_session(1, "jf1").unwrap().unwrap();
    assert!(!format!("{session:?}").contains(secret_token));

    let libs = jf.libraries(&session).await.unwrap();
    assert_eq!(libs.len(), 1);
    assert_eq!(libs[0].kind, ServerMediaKind::Movie);

    let target = ServerPlaybackTarget {
        item: ServerItemRef {
            connection_id: "jf1".to_owned(),
            item_id: "mov-1".to_owned(),
        },
        media_source_id: Some("ms-1".to_owned()),
    };
    let dp_session = jf
        .prepare_playback(
            &session,
            &ServerPlaybackRequest {
                target: target.clone(),
                capabilities: desktop_default_capabilities(),
                audio_stream_index: None,
                subtitle_stream_index: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(dp_session.play_method, ServerPlayMethod::DirectPlay);
    assert!(dp_session.url.contains("/Videos/mov-1/stream"));
    assert!(dp_session.url.contains("static=true"));
    assert!(!format!("{dp_session:?}").contains(secret_token));

    // Playback fallback: DIRECT_PLAY -> Transcode
    let playback = ServerPlayback::new();
    playback.register(dp_session.clone());
    let jf_ref = &jf;
    let sess_ref = &session;
    let fallback = playback
        .fallback(&dp_session.url, |prev, allow_dp| async move {
            assert!(!allow_dp);
            jf_ref
                .prepare_playback(
                    sess_ref,
                    &ServerPlaybackRequest {
                        target: prev.target,
                        capabilities: ServerPlayerCapabilities {
                            direct_play_all: true,
                            allow_direct_play: allow_dp,
                        },
                        audio_stream_index: None,
                        subtitle_stream_index: Some(2),
                    },
                )
                .await
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fallback.play_method, ServerPlayMethod::Transcode);
    assert_eq!(fallback.burn_in_subtitles.len(), 1);
    assert_eq!(fallback.transcode_reasons, vec!["ContainerNotSupported"]);

    jf.report(
        &session,
        &fallback,
        &ServerPlaybackEvent {
            event_type: ServerPlaybackEventType::Progress,
            position_ms: 42_000,
            is_paused: false,
        },
    )
    .await
    .unwrap();
    jf.set_played(&session, "mov-1", true).await.unwrap();

    let dl = jf.download_for_target(&session, &target).unwrap();
    assert!(dl.url.ends_with("/Items/ms-1/Download"));
    assert!(!format!("{dl:?}").contains(secret_token));

    let reqs = server.recorded();
    let auth_hdr = &reqs[0].headers["authorization"];
    assert!(auth_hdr.contains("Client=\"Nuvio Desktop\""));
    assert!(auth_hdr.contains(&format!("Device=\"{}\"", desktop_client_platform())));
    assert!(!auth_hdr.contains("Android"));

    let prog_req = reqs.iter().find(|r| r.target == "/Sessions/Playing/Progress").unwrap();
    let prog_body: serde_json::Value = serde_json::from_str(&prog_req.body).unwrap();
    assert_eq!(prog_body["PositionTicks"], 42_000 * TICKS_PER_MS);
    assert_eq!(prog_body["EventName"], "TimeUpdate");

    assert!(!is_supported_version(Some("10.8.13"), JELLYFIN_MIN_VERSION));
    assert!(is_supported_version(Some("10.9.0"), JELLYFIN_MIN_VERSION));
}

#[tokio::test]
async fn emby_uses_x_emby_auth_rejects_jellyfin_and_stores_tokens_in_vault() {
    let ws = TempWorkspace::new("emby");
    let storage = ws.open_storage();
    let store = ServerStore::new(Arc::clone(&storage));
    let secret = "EMBY_TOKEN_XYZ_112233";

    let server = MockServer::start(move |req| {
        if req.target == "/emby/System/Info/Public" {
            return MockResp::json(
                200,
                json!({
                    "ServerName": "Home Emby",
                    "ProductName": "Emby Server",
                    "Version": "4.8.8",
                    "Id": "emby-1"
                }),
            );
        }
        if req.target == "/emby/Users/AuthenticateByName" {
            return MockResp::json(
                200,
                json!({
                    "AccessToken": secret,
                    "ServerId": "emby-1",
                    "User": { "Id": "eu-1", "Name": "bob" }
                }),
            );
        }
        if req.target == "/emby/Users/eu-1/Views" {
            return MockResp::json(
                200,
                json!({ "Items": [{ "Id": "ev-1", "Name": "Shows", "CollectionType": "tvshows" }] }),
            );
        }
        MockResp::json(404, json!({}))
    })
    .await;

    let emby = EmbyProvider::emby("dev-emby-1").unwrap();
    assert!(!emby.is_supported(&PublicInfo {
        server_name: Some("JF".to_owned()),
        version: Some("10.9.0".to_owned()),
        product_name: Some("Jellyfin Server".to_owned()),
        id: Some("1".to_owned()),
    }));

    let sign_in = emby.sign_in(&server.base_url, "bob", "pw").await.unwrap();
    let conn = ServerConnection {
        id: "emby1".to_owned(),
        provider_id: EMBY_ID.to_owned(),
        name: sign_in.server_name,
        address: sign_in.address,
        remote_server_id: sign_in.server_id,
        remote_user_id: sign_in.user_id,
        user_name: sign_in.user_name,
        credential_ref: String::new(),
        libraries: Vec::new(),
        enabled: true,
        use_catalog_metadata: false,
        import_watch_state: false,
    };
    store.save(1, &conn, &sign_in.token, None).unwrap();
    assert_db_contains_no_secret(&ws, secret);

    let session = store.load_session(1, "emby1").unwrap().unwrap();
    let libs = emby.libraries(&session).await.unwrap();
    assert_eq!(libs[0].kind, ServerMediaKind::Series);

    let target = ServerPlaybackTarget {
        item: ServerItemRef {
            connection_id: "emby1".to_owned(),
            item_id: "ep-9".to_owned(),
        },
        media_source_id: Some("ms-9".to_owned()),
    };
    let dl = emby.download_for_target(&session, &target).unwrap();
    assert!(dl.url.ends_with("/emby/Items/ep-9/Download"));

    let reqs = server.recorded();
    let hdr = &reqs[0].headers["x-emby-authorization"];
    assert!(hdr.contains(&format!("Device=\"{}\"", desktop_client_platform())));
    assert!(!hdr.contains("Android"));
}

// ---------------------------------------------------------------------------
// 3. Plex v2 PIN + resources + Home PIN + real OS header + directPlayAll
// ---------------------------------------------------------------------------

#[tokio::test]
async fn plex_v2_pin_resources_real_os_header_and_direct_play_fallback() {
    let ws = TempWorkspace::new("plex");
    let storage = ws.open_storage();
    let store = ServerStore::new(Arc::clone(&storage));
    let pin_polls = Arc::new(AtomicUsize::new(0));
    let pin_polls_c = Arc::clone(&pin_polls);
    let server_token = "PLEX_SERVER_SECRET_TOKEN_777";

    let server = MockServer::start(move |req| {
        if req.method == "POST" && req.target.starts_with("/api/v2/pins") {
            return MockResp::json(
                201,
                json!({ "id": 99, "code": "ABCD", "expiresIn": 300, "authToken": null }),
            );
        }
        if req.method == "GET" && req.target == "/api/v2/pins/99" {
            let n = pin_polls_c.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return MockResp::json(404, json!({}));
            }
            return MockResp::json(
                200,
                json!({ "id": 99, "code": "ABCD", "expiresIn": 300, "authToken": "PLEX_ACCT_TOK" }),
            );
        }
        if req.target == "/api/v2/user" {
            return MockResp::json(
                200,
                json!({ "id": 7, "uuid": "u-plex", "username": "carol", "title": "Carol" }),
            );
        }
        if req.method == "GET" && req.target == "/api/v2/home/users" {
            return MockResp::json(
                200,
                json!({
                    "users": [
                        { "id": 7, "uuid": "u-plex", "title": "Carol", "protected": true, "admin": true, "restricted": false },
                        { "id": 8, "uuid": "u-kid", "title": "Kid", "protected": false, "admin": false, "restricted": true }
                    ]
                }),
            );
        }
        if req.method == "POST" && req.target.starts_with("/api/v2/home/users/u-plex/switch") {
            if req.target.contains("pin=1234") {
                return MockResp::json(
                    200,
                    json!({ "id": 7, "uuid": "u-plex", "title": "Carol", "authToken": "PLEX_HOME_TOK" }),
                );
            }
            return MockResp::json(403, json!({}));
        }
        if req.target.starts_with("/api/v2/resources") {
            return MockResp::json(
                200,
                json!([{
                    "name": "Living Room",
                    "clientIdentifier": "machine-1",
                    "provides": "server",
                    "owned": true,
                    "accessToken": server_token,
                    "connections": [{
                        "uri": "https://192-168-1-10.abc.plex.direct:32400",
                        "address": "192.168.1.10",
                        "port": 32400,
                        "local": true,
                        "relay": false,
                        "IPv6": false
                    }]
                }]),
            );
        }
        if req.target == "/library/sections" {
            return MockResp::json(
                200,
                json!({ "MediaContainer": { "Directory": [{ "key": "1", "title": "Movies", "type": "movie" }] } }),
            );
        }
        if req.target.starts_with("/library/metadata/55") {
            return MockResp::json(
                200,
                json!({
                    "MediaContainer": {
                        "Metadata": [{
                            "ratingKey": "55",
                            "key": "/library/metadata/55",
                            "type": "movie",
                            "title": "Dune",
                            "duration": 9000000,
                            "Media": [{
                                "container": "mkv",
                                "videoCodec": "hevc",
                                "audioCodec": "truehd",
                                "Part": [{
                                    "id": 1001,
                                    "key": "/library/parts/1001/file.mkv",
                                    "Stream": [
                                        { "id": 10, "streamType": 2, "codec": "truehd", "languageCode": "eng", "displayTitle": "TrueHD", "selected": true },
                                        { "id": 20, "streamType": 3, "codec": "srt", "key": "/library/streams/20", "languageCode": "eng", "displayTitle": "English SRT" }
                                    ]
                                }]
                            }]
                        }]
                    }
                }),
            );
        }
        if req.method == "PUT" && req.target.starts_with("/library/parts/1001") {
            return MockResp::json(200, json!({}));
        }
        if req.target == "/library/parts/1001/file.mkv" {
            return MockResp::bytes(206, vec![0], vec![("Content-Range", "bytes 0-0/100".to_owned())]);
        }
        if req.target.starts_with("/video/:/transcode/universal/decision") {
            return MockResp::json(
                200,
                json!({ "MediaContainer": { "transcodeDecisionText": "Transcode HEVC", "Metadata": [] } }),
            );
        }
        if req.target.starts_with("/:/timeline") || req.target.starts_with("/:/scrobble") {
            return MockResp::json(200, json!({}));
        }
        MockResp::json(404, json!({}))
    })
    .await;

    let client = PlexClient::new("plex-cid-1").unwrap();
    let plex = PlexProvider::with_bases(client, &server.base_url, &server.base_url);

    let pin = plex.start_pin(true).await.unwrap();
    assert_eq!(pin.code, "ABCD");
    assert_eq!(plex.check_pin(&pin).await.unwrap(), PlexPinStatus::Waiting);
    assert_eq!(
        plex.check_pin(&pin).await.unwrap(),
        PlexPinStatus::Linked {
            auth_token: "PLEX_ACCT_TOK".to_owned()
        }
    );

    let acct = plex.account("PLEX_ACCT_TOK").await.unwrap();
    let home = plex.home_users(&acct).await.unwrap();
    assert_eq!(home.len(), 2);
    assert!(plex.switch_user(&acct, &home[0], Some("0000")).await.unwrap().is_none());
    assert_eq!(
        plex.switch_user(&acct, &home[0], Some("1234")).await.unwrap().unwrap().token,
        "PLEX_HOME_TOK"
    );
    let servers = plex.resources(&acct.token).await.unwrap();
    assert_eq!(servers.len(), 1);
    assert!(
        servers[0]
            .addresses
            .iter()
            .any(|a| a.uri == "http://192.168.1.10:32400"),
        "must include plain IP local fallback for *.plex.direct"
    );

    let mut srv = servers[0].clone();
    srv.address = Some(server.base_url.clone());
    let sign_in = PlexProvider::build_sign_in(&srv, &acct).unwrap();
    let conn = ServerConnection {
        id: "plex1".to_owned(),
        provider_id: PLEX_ID.to_owned(),
        name: sign_in.server_name,
        address: sign_in.address,
        remote_server_id: sign_in.server_id,
        remote_user_id: sign_in.user_id,
        user_name: sign_in.user_name,
        credential_ref: String::new(),
        libraries: Vec::new(),
        enabled: true,
        use_catalog_metadata: false,
        import_watch_state: false,
    };
    store.save(1, &conn, &sign_in.token, None).unwrap();
    assert_db_contains_no_secret(&ws, server_token);

    let session = store.load_session(1, "plex1").unwrap().unwrap();
    let libs = plex.libraries(&session).await.unwrap();
    assert_eq!(libs[0].name, "Movies");

    // MKV + HEVC + TrueHD direct-plays on desktop because direct_play_all == true!
    let target = ServerPlaybackTarget {
        item: ServerItemRef {
            connection_id: "plex1".to_owned(),
            item_id: "55".to_owned(),
        },
        media_source_id: Some("1001".to_owned()),
    };
    let dp = plex
        .prepare_playback(
            &session,
            &ServerPlaybackRequest {
                target: target.clone(),
                capabilities: desktop_default_capabilities(),
                audio_stream_index: None,
                subtitle_stream_index: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(dp.play_method, ServerPlayMethod::DirectPlay);
    assert_eq!(dp.subtitles.len(), 1);

    let tc = plex
        .prepare_playback(
            &session,
            &ServerPlaybackRequest {
                target: target.clone(),
                capabilities: ServerPlayerCapabilities {
                    direct_play_all: true,
                    allow_direct_play: false,
                },
                audio_stream_index: None,
                subtitle_stream_index: Some(20),
            },
        )
        .await
        .unwrap();
    assert_eq!(tc.play_method, ServerPlayMethod::Transcode);
    assert!(tc.url.contains("/video/:/transcode/universal/start.m3u8"));
    assert_eq!(tc.burn_in_subtitles.len(), 1);

    plex.report(
        &session,
        &dp,
        &ServerPlaybackEvent {
            event_type: ServerPlaybackEventType::Progress,
            position_ms: 15_000,
            is_paused: false,
        },
    )
    .await
    .unwrap();
    plex.set_played(&session, "55", true).await.unwrap();

    let dl = plex.download_for_target(&session, &target).await.unwrap();
    assert!(dl.url.contains("download=1"));

    let recorded = server.recorded();
    assert!(
        recorded.iter().any(|req| {
            req.method == "PUT"
                && req.target.starts_with("/library/parts/1001")
                && req.target.contains("allParts=1")
                && req.target.contains("subtitleStreamID=20")
        }),
        "expected PUT /library/parts/1001 with subtitleStreamID=20 before transcode decide"
    );
    for req in recorded {
        assert_eq!(
            req.headers.get("x-plex-platform").map(String::as_str),
            Some(desktop_client_platform())
        );
        assert_ne!(req.headers.get("x-plex-platform").map(String::as_str), Some("Android"));
    }
}

// ---------------------------------------------------------------------------
// 4. Silo v2 + single-flight 50% proactive refresh + refresh-token-only sync
// ---------------------------------------------------------------------------

#[tokio::test]
async fn silo_v2_single_flight_50pct_refresh_real_os_and_refresh_only_sync() {
    let ws = TempWorkspace::new("silo");
    let storage = ws.open_storage();
    let store = ServerStore::new(Arc::clone(&storage));
    let refresh_count = Arc::new(AtomicUsize::new(0));
    let refresh_count_c = Arc::clone(&refresh_count);
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let clock_fn = {
        let c = Arc::clone(&clock);
        Arc::new(move || c.load(Ordering::SeqCst))
    };

    let server = MockServer::start(move |req| {
        if req.target == "/api/v2/auth/login" {
            return MockResp::json(
                200,
                json!({
                    "access_token": "SILO_ACCESS_INITIAL",
                    "refresh_token": "SILO_REFRESH_INITIAL",
                    "expires_in": 3600,
                    "user": { "id": "su-1", "username": "dave", "password_change_required": false }
                }),
            );
        }
        if req.target == "/api/v2/auth/refresh" {
            refresh_count_c.fetch_add(1, Ordering::SeqCst);
            let mut resp = MockResp::json(
                200,
                json!({
                    "access_token": "SILO_ACCESS_REFRESHED_2",
                    "refresh_token": "SILO_REFRESH_ROTATED_2",
                    "expires_in": 3600,
                    "user": { "id": "su-1", "username": "dave", "password_change_required": false }
                }),
            );
            resp.delay = Some(Duration::from_millis(60));
            return resp;
        }
        if req.target == "/api/v2/playback/capabilities" {
            return MockResp::json(
                200,
                json!({
                    "installation_id": "inst-1",
                    "state": "available",
                    "allowed": true,
                    "protocol_versions": [3],
                    "features": ["sequenced_progress_v1"]
                }),
            );
        }
        if req.target == "/api/v2/watch/item-1" {
            return MockResp::json(
                200,
                json!({
                    "versions": [{
                        "file_id": "file-1",
                        "resolution": "4k",
                        "codec_video": "hevc",
                        "container": "mkv",
                        "file_name": "movie.mkv"
                    }]
                }),
            );
        }
        if req.target == "/api/v2/playback/start" {
            let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
            let plat = body["client_playback_context"]["device"]["platform"].as_str().unwrap();
            assert!(!plat.eq_ignore_ascii_case("android"));
            assert_eq!(plat, desktop_silo_platform());
            assert_eq!(body["client_playback_context"]["deliveries"]["original_http"]["enabled"], true);
            return MockResp::json(
                200,
                json!({
                    "outcome": "playable",
                    "session_id": "silo-sid-1",
                    "playback_plan": {
                        "plan_id": "p1",
                        "plan_attempt_key": "k1",
                        "delivery": "original_http",
                        "stream": { "url": "/stream/file-1" },
                        "timeline": { "timeline_offset_seconds": 0.0, "can_seek_anywhere": true },
                        "subtitle": { "inventory": [] }
                    }
                }),
            );
        }
        MockResp::json(200, json!({}))
    })
    .await;

    let silo = Arc::new(SiloProvider::with_client_and_clock(
        SiloClient::new("dev-silo-1").unwrap(),
        clock_fn,
    ));
    let tokens = silo
        .password_sign_in(&server.base_url, "dave", "pw")
        .await
        .unwrap();
    let profile = SiloProfile {
        id: "prof-1".to_owned(),
        name: "Main".to_owned(),
        has_pin: false,
        is_child: false,
        is_primary: true,
    };
    let sign_in = SiloProvider::build_sign_in(
        &server.base_url,
        "Home Silo",
        "silo-srv-1",
        &tokens,
        &profile,
        None,
    )
    .unwrap();
    let conn = ServerConnection {
        id: "silo1".to_owned(),
        provider_id: SILO_ID.to_owned(),
        name: sign_in.server_name,
        address: sign_in.address,
        remote_server_id: sign_in.server_id,
        remote_user_id: sign_in.user_id,
        user_name: sign_in.user_name,
        credential_ref: String::new(),
        libraries: Vec::new(),
        enabled: true,
        use_catalog_metadata: false,
        import_watch_state: false,
    };
    store
        .save(1, &conn, &sign_in.token, sign_in.refresh_token.as_deref())
        .unwrap();

    // Assert vault-only token & refresh_token keys, zero plaintext in SQLite.
    assert!(
        storage
            .vault()
            .get_secret("p1:server:silo1:token")
            .unwrap()
            .unwrap()
            .contains("SILO_ACCESS_INITIAL")
    );
    assert_eq!(
        storage
            .vault()
            .get_secret("p1:server:silo1:refresh_token")
            .unwrap()
            .as_deref(),
        Some("SILO_REFRESH_INITIAL")
    );
    assert_db_contains_no_secret(&ws, "SILO_ACCESS_INITIAL");
    assert_db_contains_no_secret(&ws, "SILO_REFRESH_INITIAL");

    // Advance to 49% lifetime -> no refresh yet.
    let session = store.load_session(1, "silo1").unwrap().unwrap();
    clock.store(1_000_000 + 1_799_999, Ordering::SeqCst);
    let unchanged = silo.ensure_fresh_session(&store, 1, &session).await.unwrap();
    assert_eq!(refresh_count.load(Ordering::SeqCst), 0);
    assert!(unchanged.token.contains("SILO_ACCESS_INITIAL"));

    // Advance to exactly 50% lifetime -> 8 concurrent callers trigger EXACTLY ONE refresh!
    clock.store(1_000_000 + 1_800_000, Ordering::SeqCst);
    let store_arc = Arc::new(store);
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let silo_c = Arc::clone(&silo);
        let store_c = Arc::clone(&store_arc);
        let sess_c = session.clone();
        tasks.push(tokio::spawn(async move {
            silo_c.ensure_fresh_session(&store_c, 1, &sess_c).await.unwrap()
        }));
    }
    let mut refreshed_session = None;
    for t in tasks {
        let s = t.await.unwrap();
        assert!(s.token.contains("SILO_ACCESS_REFRESHED_2"));
        assert_eq!(s.refresh_token.as_deref(), Some("SILO_REFRESH_ROTATED_2"));
        refreshed_session = Some(s);
    }
    assert_eq!(refresh_count.load(Ordering::SeqCst), 1, "must single-flight refresh");
    assert_db_contains_no_secret(&ws, "SILO_ACCESS_REFRESHED_2");
    assert_db_contains_no_secret(&ws, "SILO_REFRESH_ROTATED_2");

    // Refresh-token-only cloud sync metadata strips access token completely.
    let refreshed = refreshed_session.unwrap();
    let sync_json = token_for_account(&refreshed.token, refreshed.refresh_token.as_deref().unwrap()).unwrap();
    assert!(!sync_json.contains("SILO_ACCESS_REFRESHED_2"));
    assert!(sync_json.contains("SILO_REFRESH_ROTATED_2"));

    let playback = silo
        .prepare_playback(
            &refreshed,
            &ServerPlaybackRequest {
                target: ServerPlaybackTarget {
                    item: ServerItemRef {
                        connection_id: "silo1".to_owned(),
                        item_id: "item-1".to_owned(),
                    },
                    media_source_id: None,
                },
                capabilities: desktop_default_capabilities(),
                audio_stream_index: None,
                subtitle_stream_index: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(playback.play_method, ServerPlayMethod::DirectPlay);

    let dl = silo
        .download_for_target(
            &refreshed,
            &ServerPlaybackTarget {
                item: ServerItemRef {
                    connection_id: "silo1".to_owned(),
                    item_id: "item-1".to_owned(),
                },
                media_source_id: Some("file-1".to_owned()),
            },
        )
        .await
        .unwrap();
    assert!(dl.url.contains("/api/v2/direct-download?file_id=file-1"));

    for req in server.recorded() {
        let ua = req.headers.get("user-agent").unwrap();
        assert!(ua.contains(desktop_client_platform()));
        assert!(!ua.to_ascii_lowercase().contains("android"));
    }
}

// ---------------------------------------------------------------------------
// 5. ServerMatcher (±2d drift, timeouts), Playback queue, Watched batch 6, RefusedServerTypes 24h
// ---------------------------------------------------------------------------

#[tokio::test]
async fn matcher_playback_queue_watched_batch_and_refused_types_backoff() {
    assert!(dates_compatible(Some("2025-05-10"), Some("2025-05-12")));
    assert!(dates_compatible(Some("2025-05-10"), Some("2025-05-08")));
    assert!(!dates_compatible(Some("2025-05-10"), Some("2025-05-13")));
    assert!(!dates_compatible(Some("2025-05-10"), Some("2025-05-07")));
    assert_eq!(SERVER_LOOKUP_TIMEOUT, Duration::from_secs(6));
    assert_eq!(SERVER_INDEX_TIMEOUT, Duration::from_secs(12));

    let query = ServerTitleQuery {
        ids: ExternalIds {
            imdb: Some("tt0133093".to_owned()),
            tmdb: Some(603),
            ..ExternalIds::default()
        },
        name: Some("The Matrix".to_owned()),
        year: Some(1999),
        original_name: None,
    };
    let matcher = ServerMatcher::new(Duration::from_millis(80), Duration::from_millis(120));
    let matched = matcher
        .match_title(
            &query,
            || async { Ok(None) },
            || async {
                Ok(vec![ServerIndexEntry {
                    item_id: "m-603".to_owned(),
                    ids: ExternalIds {
                        tmdb: Some(603),
                        ..ExternalIds::default()
                    },
                    year: Some(1999),
                }])
            },
        )
        .await
        .unwrap();
    assert_eq!(matched, vec!["m-603"]);

    let timeout_err = matcher
        .match_title(
            &query,
            || async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                Ok(None)
            },
            || async { Ok(Vec::new()) },
        )
        .await
        .unwrap_err();
    assert_eq!(timeout_err.failure, ServerFailure::Incomplete);

    // DROP_OLDEST bounded progress queue (cap 8) + control event preservation + stale progress filter.
    let q = PlaybackEventQueue::new(PROGRESS_EVENT_BUFFER);
    for i in 0..15 {
        q.enqueue(ServerPlaybackEvent {
            event_type: ServerPlaybackEventType::Progress,
            position_ms: i * 1_000,
            is_paused: false,
        });
    }
    assert_eq!(q.pending_progress_len(), 8);
    assert_eq!(q.dropped_progress_count(), 7);
    q.enqueue(ServerPlaybackEvent {
        event_type: ServerPlaybackEventType::Pause,
        position_ms: 20_000,
        is_paused: true,
    });
    let drained = q.drain_ready();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].event.event_type, ServerPlaybackEventType::Pause);

    // Watched batch size 6: failing item in batch 1 skips launching batch 2.
    assert_eq!(SERVER_WATCHED_BATCH_SIZE, 6);
    let calls = Arc::new(AtomicUsize::new(0));
    let targets: Vec<ServerItemRef> = (0..10)
        .map(|i| ServerItemRef {
            connection_id: "jf1".to_owned(),
            item_id: format!("ep-{i}"),
        })
        .collect();
    let failed = ServerWatched::write_batched(targets, true, |item, _| {
        let c = Arc::clone(&calls);
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            item.item_id != "ep-2"
        }
    })
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 6, "only first batch of 6 should execute");
    assert_eq!(failed.len(), 5, "ep-2 + entire skipped batch 2 (4 items) fail");

    // RefusedServerTypes 24h backoff keeps healthy servers syncing.
    let now = Arc::new(AtomicI64::new(10_000));
    let refused = RefusedServerTypes::new({
        let n = Arc::clone(&now);
        Arc::new(move || n.load(Ordering::SeqCst))
    });
    let snap = ServerSyncSnapshot {
        profile_index: 1,
        version: 1,
        servers: vec![
            SyncedServer {
                id: "1".to_owned(),
                provider_id: "jellyfin".to_owned(),
                name: "JF".to_owned(),
                address: "http://jf".to_owned(),
                remote_server_id: "r1".to_owned(),
                remote_user_id: "u1".to_owned(),
                user_name: "a".to_owned(),
                token: "t1".to_owned(),
                libraries: Vec::new(),
                enabled: true,
                use_catalog_metadata: false,
                import_watch_state: Some(false),
            },
            SyncedServer {
                id: "2".to_owned(),
                provider_id: "silo".to_owned(),
                name: "Silo".to_owned(),
                address: "http://silo".to_owned(),
                remote_server_id: "r2".to_owned(),
                remote_user_id: "u2".to_owned(),
                user_name: "b".to_owned(),
                token: "t2".to_owned(),
                libraries: Vec::new(),
                enabled: true,
                use_catalog_metadata: false,
                import_watch_state: Some(false),
            },
        ],
        pending_push: true,
        synced_keys: None,
    };
    let uploaded = refused
        .upload(&snap, |attempt| async move {
            if attempt.servers.iter().any(|s| s.provider_id == "silo") {
                Err(ServerError::new(
                    ServerFailure::Failed,
                    "Unsupported media server provider: silo",
                ))
            } else {
                Ok(())
            }
        })
        .await
        .unwrap();
    assert_eq!(uploaded.servers.len(), 1);
    assert_eq!(uploaded.servers[0].provider_id, "jellyfin");
    assert!(refused.is_refused("silo"));
    now.store(10_000 + REFUSED_PROVIDER_BACKOFF_MS - 1, Ordering::SeqCst);
    assert!(refused.is_refused("silo"));
    now.store(10_000 + REFUSED_PROVIDER_BACKOFF_MS, Ordering::SeqCst);
    assert!(!refused.is_refused("silo"));
}

// ---------------------------------------------------------------------------
// 6. Resumable Downloads: Range resume, 416 restart cap, truncation, formats, SSRF,
//    concurrency=3, restart->Paused, subtitles bundling, opaque UUID paths, 0 orphan .subtitles/
// ---------------------------------------------------------------------------

#[tokio::test]
async fn download_range_resume_truncated_reject_and_subtitle_cleanup() {
    let ws = TempWorkspace::new("dl_resume");
    let storage = ws.open_storage();
    let store = Arc::new(DownloadStore::new(storage, ws.downloads_root()).unwrap());
    let payload: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
    let payload_c = payload.clone();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hits);

    let server = MockServer::start(move |req| {
        if req.target == "/subs/en.srt" {
            return MockResp::text(
                200,
                "text/plain",
                "1\n00:00:01,000 --> 00:00:03,000\nHello offline!\n",
            );
        }
        if req.target == "/Items/m1/Download" {
            let n = hits_c.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Mid-stream disconnect after 400 of 1024 bytes.
                let mut r = MockResp::bytes(200, payload_c[..400].to_vec(), vec![]);
                r.advertise_content_length = Some(payload_c.len());
                return r;
            }
            if n == 1 {
                let range = req.headers.get("range").cloned().unwrap_or_default();
                assert_eq!(range, "bytes=400-");
                return MockResp::bytes(
                    206,
                    payload_c[400..].to_vec(),
                    vec![("Content-Range", format!("bytes 400-{}/{}", payload_c.len() - 1, payload_c.len()))],
                );
            }
            return MockResp::bytes(200, payload_c.clone(), vec![]);
        }
        MockResp::json(404, json!({}))
    })
    .await;

    let engine = Arc::new(DownloadEngine::new(
        Arc::clone(&store),
        DownloadEngineConfig {
            retry_base_delay: Duration::from_millis(10),
            progress_interval: Duration::from_millis(10),
            ..Default::default()
        },
        None,
    ));

    let mut stream = base_stream(&format!("{}/Items/m1/Download", server.base_url));
    // Hostile filename/title/video_id to verify opaque UUID path safety!
    stream.behavior_hints.filename = Some("../../evil:CON.exe".to_owned());
    stream.external_subtitles = vec![StreamSubtitle {
        url: format!("{}/subs/en.srt", server.base_url),
        language: "eng".to_owned(),
        name: Some("English".to_owned()),
        headers: None,
    }];

    let outcome = engine
        .enqueue(DownloadEnqueueRequest {
            profile_index: 1,
            content_type: "movie".to_owned(),
            parent_meta_id: "tt0133093".to_owned(),
            parent_meta_type: "movie".to_owned(),
            video_id: "srv1:conn:../../etc/passwd".to_owned(),
            title: "../../evil:CON<>\"|?*".to_owned(),
            season_number: None,
            episode_number: None,
            episode_title: None,
            stream,
            is_media_server_download: true,
            p2p_enabled: false,
        })
        .await
        .unwrap();

    assert!(is_safe_opaque_id(&outcome.id));
    assert_eq!(outcome.id.len(), 32);
    assert!(!outcome.local_path.contains("evil"));
    assert!(!outcome.local_path.contains("CON"));
    assert!(outcome.local_path.ends_with("media.mp4"));

    let completed = wait_for_status(&engine, &outcome.id, Duration::from_secs(5)).await;
    assert_eq!(completed.status, DownloadStatus::Completed);
    assert_eq!(fs::read(&completed.local_path).unwrap(), payload);
    assert!(hits.load(Ordering::SeqCst) >= 2, "must resume after disconnect");

    // Verify metadata manifest preserves original title safely.
    let item_dir = store.item_dir(&outcome.id).unwrap();
    let item_manifest: DownloadSourceMeta =
        serde_json::from_slice(&fs::read(item_dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(item_manifest.title, "../../evil:CON<>\"|?*");

    // P1-08: subtitle bundling manifest exists and resolves offline.
    let subs_manifest_path = item_dir.join(SUBTITLES_DIR_NAME).join(SUBTITLES_MANIFEST_NAME);
    assert!(subs_manifest_path.is_file());
    let manifest: SubtitleManifest =
        serde_json::from_slice(&fs::read(&subs_manifest_path).unwrap()).unwrap();
    assert!(manifest.complete);
    assert_eq!(manifest.tracks.len(), 1);
    assert_eq!(manifest.tracks[0].file_name, "0.srt");
    let local_subs = engine.local_subtitles(&outcome.id).unwrap();
    assert_eq!(local_subs.len(), 1);
    assert!(
        engine
            .find_playable(1, "tt0133093", None, None, None)
            .unwrap()
            .is_some()
    );

    // P1-08: duplicate replace leaves 0 orphan .subtitles/ directories!
    let replace_outcome = engine
        .enqueue(DownloadEnqueueRequest {
            profile_index: 1,
            content_type: "movie".to_owned(),
            parent_meta_id: "tt0133093".to_owned(),
            parent_meta_type: "movie".to_owned(),
            video_id: "srv1:conn:new".to_owned(),
            title: "Replacement".to_owned(),
            season_number: None,
            episode_number: None,
            episode_title: None,
            stream: base_stream(&format!("{}/Items/m1/Download", server.base_url)),
            is_media_server_download: true,
            p2p_enabled: false,
        })
        .await
        .unwrap();
    assert!(replace_outcome.replaced);
    assert!(!item_dir.exists());
    let _ = wait_for_status(&engine, &replace_outcome.id, Duration::from_secs(5)).await;
    engine.remove(&replace_outcome.id).await.unwrap();
    assert_eq!(count_subtitle_dirs(&ws.downloads_root()), 0);
}

#[tokio::test]
async fn download_416_restart_and_max_2_restart_cap() {
    let ws = TempWorkspace::new("dl_416");
    let storage = ws.open_storage();
    let store = Arc::new(DownloadStore::new(storage, ws.downloads_root()).unwrap());

    // Case A: single 416 restarts from byte 0 and succeeds.
    let body_a = b"fresh-full-payload-bytes".to_vec();
    let body_ac = body_a.clone();
    let saw_416 = Arc::new(AtomicUsize::new(0));
    let saw_416_c = Arc::clone(&saw_416);
    let server_a = MockServer::start(move |req| {
        if req.headers.contains_key("range") {
            saw_416_c.fetch_add(1, Ordering::SeqCst);
            return MockResp::bytes(416, Vec::new(), vec![]);
        }
        MockResp::bytes(200, body_ac.clone(), vec![])
    })
    .await;

    let engine = Arc::new(DownloadEngine::new(
        Arc::clone(&store),
        DownloadEngineConfig {
            retry_base_delay: Duration::from_millis(5),
            ..Default::default()
        },
        None,
    ));

    // Seed a stale .part file to force a Range header and trigger 416.
    let stale_id = generate_opaque_id();
    let part_file = store.part_path(&stale_id, "mp4").unwrap();
    fs::create_dir_all(part_file.parent().unwrap()).unwrap();
    fs::write(&part_file, b"stale-bytes-older-than-file").unwrap();
    let item = DownloadItem {
        id: stale_id.clone(),
        profile_index: 1,
        logical_key: "tt1|movie".to_owned(),
        local_path: store.media_path(&stale_id, "mp4").unwrap().to_string_lossy().into_owned(),
        status: DownloadStatus::Paused,
        meta: DownloadSourceMeta {
            content_type: "movie".to_owned(),
            parent_meta_id: "tt1".to_owned(),
            parent_meta_type: "movie".to_owned(),
            video_id: "tt1".to_owned(),
            title: "Test".to_owned(),
            season_number: None,
            episode_number: None,
            episode_title: None,
            stream_title: "s".to_owned(),
            provider_name: "p".to_owned(),
            source_url: format!("{}/Items/a/Download", server_a.base_url),
            source_headers: BTreeMap::new(),
            is_media_server_download: true,
            extension: "mp4".to_owned(),
            torrent_source: None,
            source_subtitles: Vec::new(),
            error_message: None,
        },
        downloaded_bytes: 27,
        total_bytes: None,
        created_at: 1,
        updated_at: 1,
    };
    store.upsert(&item).unwrap();
    engine.resume(&stale_id).await.unwrap();
    let done = wait_for_status(&engine, &stale_id, Duration::from_secs(5)).await;
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(saw_416.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(&done.local_path).unwrap(), body_a);

    // Case B: persistent truncated 200 + 416 hits max-2 restart cap and fails cleanly.
    let restarts = Arc::new(AtomicUsize::new(0));
    let restarts_c = Arc::clone(&restarts);
    let server_b = MockServer::start(move |req| {
        if req.headers.contains_key("range") {
            restarts_c.fetch_add(1, Ordering::SeqCst);
            return MockResp::bytes(416, Vec::new(), vec![]);
        }
        let mut r = MockResp::bytes(200, b"1234".to_vec(), vec![]);
        r.advertise_content_length = Some(100);
        r
    })
    .await;

    let out_b = engine
        .enqueue(DownloadEnqueueRequest {
            profile_index: 1,
            content_type: "movie".to_owned(),
            parent_meta_id: "tt2".to_owned(),
            parent_meta_type: "movie".to_owned(),
            video_id: "tt2".to_owned(),
            title: "Cap".to_owned(),
            season_number: None,
            episode_number: None,
            episode_title: None,
            stream: base_stream(&format!("{}/Items/b/Download", server_b.base_url)),
            is_media_server_download: true,
            p2p_enabled: false,
        })
        .await
        .unwrap();
    let failed_b = wait_for_status(&engine, &out_b.id, Duration::from_secs(5)).await;
    assert_eq!(failed_b.status, DownloadStatus::Failed);
    assert!(
        failed_b
            .meta
            .error_message
            .as_deref()
            .is_some_and(|m| m.contains("maximum range restart attempts (2)")),
        "unexpected error: {:?}",
        failed_b.meta.error_message
    );
    assert_eq!(restarts.load(Ordering::SeqCst), 3, "2 restarts allowed, 3rd 416 aborts");
}

#[tokio::test]
async fn download_rejections_ssrf_concurrency_3_restart_normalization_and_ema() {
    let ws = TempWorkspace::new("dl_misc");
    let storage = ws.open_storage();
    let store = Arc::new(DownloadStore::new(storage, ws.downloads_root()).unwrap());

    let engine = Arc::new(DownloadEngine::new(
        Arc::clone(&store),
        DownloadEngineConfig::default(),
        None,
    ));
    assert_eq!(engine.concurrency(), DEFAULT_DOWNLOAD_CONCURRENCY);
    assert_eq!(engine.concurrency(), 3);

    // Reject .m3u8, .mpd, ClearKey, untrusted loopback SSRF, and spoofed media-server path.
    for bad_url in [
        "https://cdn.example.com/master.m3u8",
        "https://cdn.example.com/master.m3u8?token=1",
        "https://cdn.example.com/manifest.mpd",
        "https://cdn.example.com/file.torrent",
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        "http://127.0.0.1:8080/video.mp4",
    ] {
        let err = engine
            .enqueue(DownloadEnqueueRequest {
                profile_index: 1,
                content_type: "movie".to_owned(),
                parent_meta_id: "tt3".to_owned(),
                parent_meta_type: "movie".to_owned(),
                video_id: "tt3".to_owned(),
                title: "Bad".to_owned(),
                season_number: None,
                episode_number: None,
                episode_title: None,
                stream: base_stream(bad_url),
                is_media_server_download: false,
                p2p_enabled: false,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::InvalidArgument(_)), "expected InvalidArgument for {bad_url}");
    }

    // Even if caller sets is_media_server_download=true, non-/Download path stays SSRF-blocked!
    let spoofed = engine
        .enqueue(DownloadEnqueueRequest {
            profile_index: 1,
            content_type: "movie".to_owned(),
            parent_meta_id: "tt4".to_owned(),
            parent_meta_type: "movie".to_owned(),
            video_id: "tt4".to_owned(),
            title: "Spoof".to_owned(),
            season_number: None,
            episode_number: None,
            episode_title: None,
            stream: base_stream("http://127.0.0.1:8080/not-a-download-endpoint.mp4"),
            is_media_server_download: true,
            p2p_enabled: false,
        })
        .await
        .unwrap_err();
    assert!(matches!(spoofed, AppError::InvalidArgument(_)));

    // ClearKey rejection.
    let mut ck_stream = base_stream("https://cdn.example.com/movie.mp4");
    ck_stream.behavior_hints = StreamBehaviorHints {
        clear_keys: Some("00112233445566778899aabbccddeeff:ffeeddccbbaa99887766554433221100".to_owned()),
        ..Default::default()
    };
    assert!(matches!(
        engine
            .enqueue(DownloadEnqueueRequest {
                profile_index: 1,
                content_type: "movie".to_owned(),
                parent_meta_id: "tt5".to_owned(),
                parent_meta_type: "movie".to_owned(),
                video_id: "tt5".to_owned(),
                title: "DRM".to_owned(),
                season_number: None,
                episode_number: None,
                episode_title: None,
                stream: ck_stream,
                is_media_server_download: false,
                p2p_enabled: false,
            })
            .await
            .unwrap_err(),
        AppError::InvalidArgument(_)
    ));

    // Restart normalization: Downloading -> Paused.
    let rid = generate_opaque_id();
    store
        .upsert(&DownloadItem {
            id: rid.clone(),
            profile_index: 1,
            logical_key: "tt9|movie".to_owned(),
            local_path: store.media_path(&rid, "mp4").unwrap().to_string_lossy().into_owned(),
            status: DownloadStatus::Downloading,
            meta: DownloadSourceMeta {
                content_type: "movie".to_owned(),
                parent_meta_id: "tt9".to_owned(),
                parent_meta_type: "movie".to_owned(),
                video_id: "tt9".to_owned(),
                title: "Restart".to_owned(),
                season_number: None,
                episode_number: None,
                episode_title: None,
                stream_title: "s".to_owned(),
                provider_name: "p".to_owned(),
                source_url: "https://example.com/v.mp4".to_owned(),
                source_headers: BTreeMap::new(),
                is_media_server_download: false,
                extension: "mp4".to_owned(),
                torrent_source: None,
                source_subtitles: Vec::new(),
                error_message: None,
            },
            downloaded_bytes: 50,
            total_bytes: Some(100),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
    assert_eq!(engine.normalize_on_restart(1).unwrap(), 1);
    assert_eq!(store.get(&rid).unwrap().unwrap().status, DownloadStatus::Paused);

    // Concurrency cap 3 enforcement (P1-20).
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let active_c = Arc::clone(&active);
    let peak_c = Arc::clone(&peak);
    let _srv = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let a = Arc::clone(&active_c);
            let p = Arc::clone(&peak_c);
            tokio::spawn(async move {
                let _ = read_http_request(&mut stream).await;
                let cur = a.fetch_add(1, Ordering::SeqCst) + 1;
                p.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(120)).await;
                a.fetch_sub(1, Ordering::SeqCst);
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nokay")
                    .await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let mut ids = Vec::new();
    for i in 0..6 {
        let out = engine
            .enqueue(DownloadEnqueueRequest {
                profile_index: 1,
                content_type: "movie".to_owned(),
                parent_meta_id: format!("conc-{i}"),
                parent_meta_type: "movie".to_owned(),
                video_id: format!("conc-{i}"),
                title: format!("Conc {i}"),
                season_number: None,
                episode_number: None,
                episode_title: None,
                stream: base_stream(&format!("http://127.0.0.1:{port}/Items/{i}/Download")),
                is_media_server_download: true,
                p2p_enabled: false,
            })
            .await
            .unwrap();
        ids.push(out.id);
    }
    for id in &ids {
        let done = wait_for_status(&engine, id, Duration::from_secs(5)).await;
        assert_eq!(done.status, DownloadStatus::Completed);
        engine.cancel(id).await.unwrap();
    }
    assert!(peak.load(Ordering::SeqCst) <= 3, "exceeded concurrency cap 3!");
    assert_eq!(peak.load(Ordering::SeqCst), 3, "should saturate concurrency cap 3");
    assert_eq!(count_subtitle_dirs(&ws.downloads_root()), 0);

    // EMA speed calculation: (700 * 7 + 1000 * 3) / 10 == 790.
    let mut tracker = DownloadSpeedTracker::new();
    assert_eq!(tracker.update("x", 0, 1_000), None);
    assert_eq!(tracker.update("x", 700, 2_000), Some(700));
    assert_eq!(tracker.update("x", 1_700, 3_000), Some(790));

    // Base32 -> 40-hex canonical infoHash (P1-24).
    let b32 = "AAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBA";
    let hex_hash = canonicalize_info_hash(b32).unwrap();
    assert_eq!(hex_hash.len(), 40);
    assert!(hex_hash.bytes().all(|b| b.is_ascii_hexdigit()));
}

#[tokio::test]
async fn download_mismatched_206_restart_and_p2p_info_hash_lock_dedup() {
    use std::future::Future;
    use std::pin::Pin;

    let ws = TempWorkspace::new("dl_206_p2p");
    let storage = ws.open_storage();
    let store = Arc::new(DownloadStore::new(storage, ws.downloads_root()).unwrap());

    // Mismatched 206 Content-Range (start 5 instead of 10) must restart cleanly from byte 0.
    let expected = b"restarted-after-mismatch".to_vec();
    let expected_c = expected.clone();
    let bad_206_seen = Arc::new(AtomicUsize::new(0));
    let bad_206_c = Arc::clone(&bad_206_seen);
    let server = MockServer::start(move |req| {
        if req.target == "/Items/m206/Download" && req.headers.contains_key("range") {
            bad_206_c.fetch_add(1, Ordering::SeqCst);
            return MockResp::bytes(
                206,
                b"wrong".to_vec(),
                vec![("Content-Range", "bytes 5-9/100".to_owned())],
            );
        }
        MockResp::bytes(200, expected_c.clone(), vec![])
    })
    .await;

    struct SerialTrackingHook {
        stream_url: String,
        active: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
    }

    impl P2pDownloadHook for SerialTrackingHook {
        fn open_download_stream<'a>(
            &'a self,
            _source: &'a DownloadTorrentSource,
        ) -> Pin<Box<dyn Future<Output = Result<P2pDownloadStream, AppError>> + Send + 'a>> {
            let url = self.stream_url.clone();
            let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(cur, Ordering::SeqCst);
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                Ok(P2pDownloadStream {
                    id: "p2p-1".to_owned(),
                    url,
                })
            })
        }

        fn close_download_stream<'a>(
            &'a self,
            _stream_id: &'a str,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            self.active.fetch_sub(1, Ordering::SeqCst);
            Box::pin(async {})
        }
    }

    let p2p_active = Arc::new(AtomicUsize::new(0));
    let p2p_peak = Arc::new(AtomicUsize::new(0));
    let hook = Arc::new(SerialTrackingHook {
        stream_url: format!("{}/Items/p2p/Download", server.base_url),
        active: Arc::clone(&p2p_active),
        peak: Arc::clone(&p2p_peak),
    });

    let engine = Arc::new(DownloadEngine::new(
        Arc::clone(&store),
        DownloadEngineConfig {
            retry_base_delay: Duration::from_millis(5),
            ..Default::default()
        },
        Some(hook),
    ));

    // Seed stale .part to force Range header and trigger mismatched 206 restart.
    let mid = generate_opaque_id();
    let part = store.part_path(&mid, "mp4").unwrap();
    fs::create_dir_all(part.parent().unwrap()).unwrap();
    fs::write(&part, b"0123456789").unwrap();
    store
        .upsert(&DownloadItem {
            id: mid.clone(),
            profile_index: 1,
            logical_key: "m206|movie".to_owned(),
            local_path: store.media_path(&mid, "mp4").unwrap().to_string_lossy().into_owned(),
            status: DownloadStatus::Paused,
            meta: DownloadSourceMeta {
                content_type: "movie".to_owned(),
                parent_meta_id: "m206".to_owned(),
                parent_meta_type: "movie".to_owned(),
                video_id: "m206".to_owned(),
                title: "Mismatch".to_owned(),
                season_number: None,
                episode_number: None,
                episode_title: None,
                stream_title: "s".to_owned(),
                provider_name: "p".to_owned(),
                source_url: format!("{}/Items/m206/Download", server.base_url),
                source_headers: BTreeMap::new(),
                is_media_server_download: true,
                extension: "mp4".to_owned(),
                torrent_source: None,
                source_subtitles: Vec::new(),
                error_message: None,
            },
            downloaded_bytes: 10,
            total_bytes: None,
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
    engine.resume(&mid).await.unwrap();
    let done = wait_for_status(&engine, &mid, Duration::from_secs(5)).await;
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(bad_206_seen.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(&done.local_path).unwrap(), expected);

    // Concurrent P2P downloads sharing the same info_hash must serialize (peak == 1).
    let shared_hash = "0123456789abcdef0123456789abcdef01234567";
    let mut ids = Vec::new();
    for idx in 0..2 {
        let mut s = StreamItem::minimal("P2P", "p2p");
        s.info_hash = Some(shared_hash.to_owned());
        let out = engine
            .enqueue(DownloadEnqueueRequest {
                profile_index: 1,
                content_type: "movie".to_owned(),
                parent_meta_id: format!("p2p-meta-{idx}"),
                parent_meta_type: "movie".to_owned(),
                video_id: format!("p2p-vid-{idx}"),
                title: format!("P2P {idx}"),
                season_number: None,
                episode_number: None,
                episode_title: None,
                stream: s,
                is_media_server_download: false,
                p2p_enabled: true,
            })
            .await
            .unwrap();
        ids.push(out.id);
    }
    for id in &ids {
        let d = wait_for_status(&engine, id, Duration::from_secs(5)).await;
        assert_eq!(d.status, DownloadStatus::Completed);
    }
    assert_eq!(p2p_peak.load(Ordering::SeqCst), 1, "same info_hash must serialize");
}

#[tokio::test]
async fn download_subtitles_block_ssrf_file_uri_and_traversal_manifest() {
    let ws = TempWorkspace::new("sub_sec");
    let root = ws.downloads_root();
    let item_dir = root.join("0123456789abcdef0123456789abcdef");
    fs::create_dir_all(&item_dir).unwrap();

    // Local secret file that MUST NEVER be read via stream-supplied file:// subtitle URL.
    let secret_file = ws.0.join("secret.srt");
    fs::write(&secret_file, "SECRET_LOCAL_FILE_CONTENT").unwrap();
    let secret_file_url = url::Url::from_file_path(&secret_file).unwrap().to_string();

    let server = MockServer::start(|_| {
        MockResp::text(200, "text/plain", "1\n00:00:01,000 --> 00:00:02,000\nLAN\n")
    })
    .await;

    let tracks = vec![
        StreamSubtitle {
            url: secret_file_url,
            language: "eng".to_owned(),
            name: Some("file-evil".to_owned()),
            headers: None,
        },
        StreamSubtitle {
            url: format!("{}/Items/1/Download", server.base_url),
            language: "eng".to_owned(),
            name: Some("ssrf-download".to_owned()),
            headers: None,
        },
        StreamSubtitle {
            url: format!("{}/subs/en.srt?download=1", server.base_url),
            language: "eng".to_owned(),
            name: Some("ssrf-query".to_owned()),
            headers: None,
        },
    ];

    // Public stream (allow_media_server_lan = false) MUST reject ALL three.
    let m = DownloadSubtitles::prepare(&root, &item_dir, &tracks, false)
        .await
        .unwrap();
    assert!(m.complete);
    assert!(m.tracks.is_empty());
    assert!(server.recorded().is_empty());

    // Media-server download pinned to a DIFFERENT port MUST also block server.base_url.
    let other_origin = "http://127.0.0.1:1/Items/x/Download";
    let m2 = DownloadSubtitles::prepare_for_source(
        &root,
        &item_dir,
        &tracks,
        true,
        Some(other_origin),
    )
    .await
    .unwrap();
    assert!(m2.tracks.is_empty());
    assert!(server.recorded().is_empty());

    // Malicious manifest containing traversal filenames must be ignored by local_subtitles.
    let subs_dir = DownloadSubtitles::subtitles_dir(&item_dir);
    fs::create_dir_all(&subs_dir).unwrap();
    let evil_manifest = json!({
        "complete": true,
        "tracks": [
            { "sourceUrl": "https://x/1.srt", "fileName": "../../secret.srt", "language": "eng" },
            { "sourceUrl": "https://x/2.srt", "fileName": "sub/0.srt", "language": "eng" }
        ]
    });
    fs::write(subs_dir.join(SUBTITLES_MANIFEST_NAME), evil_manifest.to_string()).unwrap();
    assert!(DownloadSubtitles::local_subtitles(&item_dir).is_empty());
    assert!(DownloadSubtitles::safe_remove_download_dir(&root, "0123456789abcdef0123456789abcdef").unwrap());
    assert!(secret_file.is_file(), "outside file must never be deleted");
}

#[tokio::test]
async fn download_vault_headers_cross_origin_redirect_strip_200_truncate_and_dynamic_resize() {
    let ws = TempWorkspace::new("dl_vault_redir");
    let storage = ws.open_storage();
    let store = Arc::new(DownloadStore::new(Arc::clone(&storage), ws.downloads_root()).unwrap());

    assert!(is_sensitive_header_name("Authorization"));
    assert!(is_sensitive_header_name("proxy-authorization"));
    assert!(is_sensitive_header_name("Cookie"));
    assert!(is_sensitive_header_name("Set-Cookie"));
    assert!(is_sensitive_header_name("X-Emby-Token"));
    assert!(is_sensitive_header_name("X-Emby-Authorization"));
    assert!(is_sensitive_header_name("X-MediaBrowser-Token"));
    assert!(is_sensitive_header_name("X-Plex-Token"));
    assert!(is_sensitive_header_name("X-Api-Key"));
    assert!(is_sensitive_header_name("X-Custom-Token"));
    assert!(is_sensitive_header_name("X-My-Secret"));
    assert!(is_sensitive_header_name("X-Auth-Mode"));
    assert!(!is_sensitive_header_name("User-Agent"));
    assert!(!is_media_server_download_url("file:///tmp/Download"));
    assert!(!is_media_server_download_url("http://user:pass@127.0.0.1/Items/1/Download"));

    // Target server on second loopback port (cross-origin from origin server!).
    let target_server = MockServer::start(|_| {
        MockResp::bytes(200, b"redirected-ok".to_vec(), vec![])
    })
    .await;
    let target_url = format!("{}/final.mp4", target_server.base_url);

    let origin_server = MockServer::start(move |req| {
        if req.target == "/Items/redir/Download" {
            return MockResp::bytes(
                302,
                Vec::new(),
                vec![("Location", target_url.clone())],
            );
        }
        if req.target == "/Items/trunc200/Download" {
            return MockResp::bytes(200, b"short".to_vec(), vec![]);
        }
        if req.target == "/Items/cross-host/Download" {
            return MockResp::bytes(
                302,
                Vec::new(),
                vec![("Location", "http://127.0.0.2:9/secret.mp4".to_owned())],
            );
        }
        MockResp::bytes(200, b"ok".to_vec(), vec![])
    })
    .await;

    let engine = Arc::new(DownloadEngine::new(
        Arc::clone(&store),
        DownloadEngineConfig {
            concurrency: 1,
            retry_base_delay: Duration::from_millis(5),
            ..Default::default()
        },
        None,
    ));

    // Attach sensitive headers and verify NONE hit SQLite, manifest.json, list(), or cross-origin hop!
    let mut req_headers = BTreeMap::new();
    req_headers.insert("Authorization".to_owned(), "Bearer AUTH_SECRET_ZZZ".to_owned());
    req_headers.insert("Cookie".to_owned(), "sid=COOKIE_SECRET_ZZZ".to_owned());
    req_headers.insert("X-Plex-Token".to_owned(), "PLEX_SECRET_ZZZ".to_owned());
    req_headers.insert("X-Api-Key".to_owned(), "APIKEY_SECRET_ZZZ".to_owned());
    req_headers.insert("X-Custom-Secret".to_owned(), "CUSTOM_SECRET_ZZZ".to_owned());
    req_headers.insert("X-Public-Header".to_owned(), "pub-val".to_owned());

    let mut stream = base_stream(&format!("{}/Items/redir/Download", origin_server.base_url));
    stream.behavior_hints.proxy_headers = Some(nuvio_streams::models::StreamProxyHeaders {
        request: Some(req_headers),
        response: None,
    });
    let out = engine
        .enqueue(DownloadEnqueueRequest {
            profile_index: 1,
            content_type: "movie".to_owned(),
            parent_meta_id: "redir-1".to_owned(),
            parent_meta_type: "movie".to_owned(),
            video_id: "redir-1".to_owned(),
            title: "Redir".to_owned(),
            season_number: None,
            episode_number: None,
            episode_title: None,
            stream,
            is_media_server_download: true,
            p2p_enabled: false,
        })
        .await
        .unwrap();

    // Immediately verify SQLite, manifest.json, and list() contain ZERO sensitive secrets.
    let listed = store.list(1).unwrap();
    let item = listed.iter().find(|i| i.id == out.id).unwrap();
    assert_eq!(item.meta.source_headers.get("X-Public-Header").map(String::as_str), Some("pub-val"));
    assert_eq!(item.meta.source_headers.len(), 1);
    let manifest_raw = fs::read_to_string(store.manifest_path(&out.id).unwrap()).unwrap();
    for secret in [
        "AUTH_SECRET_ZZZ",
        "COOKIE_SECRET_ZZZ",
        "PLEX_SECRET_ZZZ",
        "APIKEY_SECRET_ZZZ",
        "CUSTOM_SECRET_ZZZ",
    ] {
        assert!(!manifest_raw.contains(secret));
        assert_db_contains_no_secret(&ws, secret);
    }

    let completed = wait_for_status(&engine, &out.id, Duration::from_secs(5)).await;
    // Cross-port redirect (`127.0.0.1:p1` -> `127.0.0.1:p2`) changes full origin and MUST be SSRF-blocked.
    assert_eq!(completed.status, DownloadStatus::Failed);

    // Origin hop received sensitive headers; cross-origin target hop was blocked and received nothing.
    let origin_reqs = origin_server.recorded();
    assert_eq!(origin_reqs[0].headers.get("authorization").map(String::as_str), Some("Bearer AUTH_SECRET_ZZZ"));
    let target_reqs = target_server.recorded();
    assert!(target_reqs.is_empty(), "cross-port loopback redirect must be SSRF-blocked");

    // Same-origin download completes cleanly and deletes its vault key on completion.
    let mut ok_req_headers = BTreeMap::new();
    ok_req_headers.insert("Authorization".to_owned(), "Bearer AUTH_OK_ZZZ".to_owned());
    let mut ok_stream = base_stream(&format!("{}/Items/direct-ok/Download", origin_server.base_url));
    ok_stream.behavior_hints.proxy_headers = Some(nuvio_streams::models::StreamProxyHeaders {
        request: Some(ok_req_headers),
        response: None,
    });
    let ok_out = engine
        .enqueue(DownloadEnqueueRequest {
            profile_index: 1,
            content_type: "movie".to_owned(),
            parent_meta_id: "direct-ok-1".to_owned(),
            parent_meta_type: "movie".to_owned(),
            video_id: "direct-ok-1".to_owned(),
            title: "DirectOk".to_owned(),
            season_number: None,
            episode_number: None,
            episode_title: None,
            stream: ok_stream,
            is_media_server_download: true,
            p2p_enabled: false,
        })
        .await
        .unwrap();
    let ok_done = wait_for_status(&engine, &ok_out.id, Duration::from_secs(5)).await;
    assert_eq!(ok_done.status, DownloadStatus::Completed);
    assert_eq!(fs::read(&ok_done.local_path).unwrap(), b"ok");

    // Vault key MUST be deleted on completion.
    assert!(store.load_sensitive_headers(&ok_out.id).unwrap().is_empty());

    // Redirect from pinned LAN host 127.0.0.1 to different LAN host 127.0.0.2 MUST be SSRF-blocked.
    let blocked_out = engine
        .enqueue(DownloadEnqueueRequest {
            profile_index: 1,
            content_type: "movie".to_owned(),
            parent_meta_id: "cross-host".to_owned(),
            parent_meta_type: "movie".to_owned(),
            video_id: "cross-host".to_owned(),
            title: "CrossHost".to_owned(),
            season_number: None,
            episode_number: None,
            episode_title: None,
            stream: base_stream(&format!("{}/Items/cross-host/Download", origin_server.base_url)),
            is_media_server_download: true,
            p2p_enabled: false,
        })
        .await
        .unwrap();
    let blocked_done = wait_for_status(&engine, &blocked_out.id, Duration::from_secs(5)).await;
    assert_eq!(blocked_done.status, DownloadStatus::Failed);

    // Resume receiving 200 OK instead of 206 MUST truncate stale .part to 0 before writing.
    let trunc_id = generate_opaque_id();
    let trunc_part = store.part_path(&trunc_id, "mp4").unwrap();
    fs::create_dir_all(trunc_part.parent().unwrap()).unwrap();
    fs::write(&trunc_part, b"very-long-stale-partial-file-content").unwrap();
    store
        .upsert(&DownloadItem {
            id: trunc_id.clone(),
            profile_index: 1,
            logical_key: "trunc200|movie".to_owned(),
            local_path: store.media_path(&trunc_id, "mp4").unwrap().to_string_lossy().into_owned(),
            status: DownloadStatus::Paused,
            meta: DownloadSourceMeta {
                content_type: "movie".to_owned(),
                parent_meta_id: "trunc200".to_owned(),
                parent_meta_type: "movie".to_owned(),
                video_id: "trunc200".to_owned(),
                title: "Trunc".to_owned(),
                season_number: None,
                episode_number: None,
                episode_title: None,
                stream_title: "s".to_owned(),
                provider_name: "p".to_owned(),
                source_url: format!("{}/Items/trunc200/Download", origin_server.base_url),
                source_headers: BTreeMap::new(),
                is_media_server_download: true,
                extension: "mp4".to_owned(),
                torrent_source: None,
                source_subtitles: Vec::new(),
                error_message: None,
            },
            downloaded_bytes: 36,
            total_bytes: None,
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
    engine.resume(&trunc_id).await.unwrap();
    let trunc_done = wait_for_status(&engine, &trunc_id, Duration::from_secs(5)).await;
    assert_eq!(trunc_done.status, DownloadStatus::Completed);
    assert_eq!(fs::read(&trunc_done.local_path).unwrap(), b"short");

    // Dynamic concurrency resize wakes queued tasks immediately & clamps 1..=6.
    assert_eq!(engine.set_concurrency(0), 1);
    assert_eq!(engine.set_concurrency(99), 6);
    assert_eq!(engine.set_concurrency(1), 1);
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let gate = Arc::new(tokio::sync::Notify::new());
    let active_c = Arc::clone(&active);
    let peak_c = Arc::clone(&peak);
    let gate_c = Arc::clone(&gate);
    let _dyn_srv = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let a = Arc::clone(&active_c);
            let p = Arc::clone(&peak_c);
            let g = Arc::clone(&gate_c);
            tokio::spawn(async move {
                let _ = read_http_request(&mut stream).await;
                let cur = a.fetch_add(1, Ordering::SeqCst) + 1;
                p.fetch_max(cur, Ordering::SeqCst);
                g.notified().await;
                a.fetch_sub(1, Ordering::SeqCst);
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                    .await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let mut dyn_ids = Vec::new();
    for i in 0..3 {
        let out = engine
            .enqueue(DownloadEnqueueRequest {
                profile_index: 1,
                content_type: "movie".to_owned(),
                parent_meta_id: format!("dyn-{i}"),
                parent_meta_type: "movie".to_owned(),
                video_id: format!("dyn-{i}"),
                title: format!("Dyn {i}"),
                season_number: None,
                episode_number: None,
                episode_title: None,
                stream: base_stream(&format!("http://127.0.0.1:{port}/Items/{i}/Download")),
                is_media_server_download: true,
                p2p_enabled: false,
            })
            .await
            .unwrap();
        dyn_ids.push(out.id);
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(active.load(Ordering::SeqCst), 1);

    // Resize from 1 -> 3: queued tasks MUST wake immediately without replacing DownloadEngine!
    assert_eq!(engine.set_concurrency(3), 3);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while active.load(Ordering::SeqCst) < 3 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(active.load(Ordering::SeqCst), 3);
    assert_eq!(peak.load(Ordering::SeqCst), 3);

    // Concurrent pause + remove must leave zero files, DB rows, or vault secrets.
    let cancel_id = dyn_ids.pop().unwrap();
    let e_pause = Arc::clone(&engine);
    let e_rm = Arc::clone(&engine);
    let cid_p = cancel_id.clone();
    let cid_r = cancel_id.clone();
    let mut secret_map = BTreeMap::new();
    secret_map.insert("Authorization".to_owned(), "Bearer DROPME".to_owned());
    store.save_sensitive_headers(&cancel_id, &secret_map).unwrap();
    let p_task = tokio::spawn(async move { e_pause.pause(&cid_p).await });
    let r_task = tokio::spawn(async move { e_rm.remove(&cid_r).await });
    gate.notify_waiters();
    p_task.await.unwrap().unwrap();
    r_task.await.unwrap().unwrap();
    assert!(!store.item_dir(&cancel_id).unwrap().exists());
    assert!(store.get(&cancel_id).unwrap().is_none());
    assert!(store.load_sensitive_headers(&cancel_id).unwrap().is_empty());

    for id in dyn_ids {
        let _ = wait_for_status(&engine, &id, Duration::from_secs(5)).await;
        engine.remove(&id).await.unwrap();
    }
}

#[test]
fn origin_check_scrub_url_tokens_and_utf8_models_safety() {
    // Default port normalization (`https://host:443` == `https://host`, `http://host:80` == `http://host`).
    assert!(is_same_origin("https://silo.example.com", "https://silo.example.com:443/stream.mkv"));
    assert!(is_same_origin("https://silo.example.com:443", "https://silo.example.com/sub.vtt"));
    assert!(is_same_origin("http://silo.example.com:80", "http://SILO.EXAMPLE.COM/stream.mkv"));
    // Cross-host, cross-scheme, cross-port, and invalid URLs must fail closed.
    assert!(!is_same_origin("https://silo.example.com", "https://cdn.other.example/stream.mkv"));
    assert!(!is_same_origin("https://silo.example.com", "http://silo.example.com/stream.mkv"));
    assert!(!is_same_origin("https://silo.example.com", "https://silo.example.com:8443/stream.mkv"));
    assert!(!is_same_origin("https://silo.example.com", "not-a-url"));
    assert!(!is_same_origin("file:///tmp/a", "file:///tmp/b"));

    // Scrub sensitive query parameters from standalone URLs and embedded error strings.
    let scrubbed_tb = scrub_url_tokens(
        "https://api.torbox.app/v1/api/torrents/requestdl?token=TB_SECRET_99&torrent_id=42&file_id=7",
    );
    assert_eq!(
        scrubbed_tb,
        "https://api.torbox.app/v1/api/torrents/requestdl?torrent_id=42&file_id=7"
    );
    assert!(!scrubbed_tb.contains("token="));
    assert!(!scrubbed_tb.contains("TB_SECRET_99"));

    let scrubbed_jf = scrub_url_tokens(
        "https://jf.example.com/Videos/1/stream?static=true&api_key=JF_SECRET_11&ApiKey=JF_SECRET_22&tag=abc",
    );
    assert_eq!(
        scrubbed_jf,
        "https://jf.example.com/Videos/1/stream?static=true&tag=abc"
    );
    assert!(!scrubbed_jf.to_ascii_lowercase().contains("api_key="));
    assert!(!scrubbed_jf.to_ascii_lowercase().contains("apikey="));
    assert!(!scrubbed_jf.contains("JF_SECRET_11"));
    assert!(!scrubbed_jf.contains("JF_SECRET_22"));

    let scrubbed_only_secret = scrub_url_tokens("https://jf.example.com/sub.vtt?TOKEN=XYZ123");
    assert_eq!(scrubbed_only_secret, "https://jf.example.com/sub.vtt");

    let scrubbed_err = scrub_url_tokens(
        "error sending request for url (https://api.torbox.app/v1/api/torrents/requestdl?token=TB_SECRET_ERR&torrent_id=1)",
    );
    assert!(!scrubbed_err.contains("TB_SECRET_ERR"));

    // Multibyte UTF-8 / Arabic inputs must never panic in `models.rs`.
    let decoded_pct = decode_server_id("srv1:conn:%1é").unwrap();
    assert_eq!(decoded_pct.connection_id, "conn");
    assert_eq!(decoded_pct.item_id, "%1é");
    let decoded_ar = decode_server_id("srv1:conn:فيلم%3A١").unwrap();
    assert_eq!(decoded_ar.item_id, "فيلم:١");
    assert!(normalize_server_address("https://media.example.com/فيلم", "/emby").is_some());
    assert_eq!(
        normalize_server_address("https://media.example.com/أأأ/EMBY", "/emby"),
        Some("https://media.example.com/%D8%A3%D8%A3%D8%A3".to_owned())
    );
    assert_eq!(ExternalIds::parse("tt12345").imdb.as_deref(), Some("tt12345"));
    assert_eq!(ExternalIds::parse("ttأأ").imdb, None);
}

#[tokio::test]
async fn silo_strips_auth_headers_for_cross_origin_stream_and_subtitles() {
    let cases = [
        // (stream_url, sub_url, expect_stream_auth, expect_sub_auth)
        ("same_origin_default_port", true),
        ("cross_host", false),
        ("cross_scheme", false),
        ("cross_port", false),
    ];

    for (label, expect_auth) in cases {
        let server = MockServer::start(move |req| {
            if req.target == "/api/v2/playback/capabilities" {
                return MockResp::json(
                    200,
                    json!({
                        "installation_id": "inst-1",
                        "state": "available",
                        "allowed": true,
                        "protocol_versions": [3],
                        "features": ["sequenced_progress_v1"]
                    }),
                );
            }
            if req.target == "/api/v2/watch/item-1" {
                return MockResp::json(
                    200,
                    json!({
                        "versions": [{
                            "file_id": "file-1",
                            "resolution": "1080p",
                            "codec_video": "h264",
                            "container": "mp4"
                        }]
                    }),
                );
            }
            if req.target == "/api/v2/playback/start" {
                let host = req.headers.get("host").cloned().unwrap();
                let (stream_url, sub_url) = match label {
                    "same_origin_default_port" => (
                        format!("http://{host}/stream/file-1"),
                        format!("http://{host}/subs/en.vtt"),
                    ),
                    "cross_host" => (
                        "https://cdn.third-party.example/stream/file-1".to_owned(),
                        "https://subs.third-party.example/en.vtt".to_owned(),
                    ),
                    "cross_scheme" => (
                        format!("https://{host}/stream/file-1"),
                        format!("https://{host}/subs/en.vtt"),
                    ),
                    _ => (
                        "http://127.0.0.1:1/stream/file-1".to_owned(),
                        "http://127.0.0.1:1/subs/en.vtt".to_owned(),
                    ),
                };
                return MockResp::json(
                    200,
                    json!({
                        "outcome": "playable",
                        "session_id": "silo-sid-origin",
                        "playback_plan": {
                            "plan_id": "p1",
                            "plan_attempt_key": "k1",
                            "delivery": "original_http",
                            "stream": { "url": stream_url },
                            "timeline": { "timeline_offset_seconds": 0.0, "can_seek_anywhere": true },
                            "subtitle": {
                                "inventory": [{
                                    "combined_index": 0,
                                    "source": "sidecar",
                                    "language": "eng",
                                    "label": "English",
                                    "delivery": "sidecar",
                                    "url": sub_url,
                                    "unplayable": false
                                }]
                            }
                        }
                    }),
                );
            }
            MockResp::json(404, json!({}))
        })
        .await;

        let cred = SiloCredential {
            access: "SILO_ACCESS_SECRET".to_owned(),
            refresh: String::new(),
            issued_at_ms: 1_000,
            access_expires_at_ms: 3_600_000,
            profile_id: "prof-42".to_owned(),
            profile_token: Some("PROF_TOKEN_SECRET".to_owned()),
            sign_in_id: "sig-1".to_owned(),
            synced_at_ms: 1_000,
        };
        let session = ServerSession {
            connection: ServerConnection {
                id: "silo-orig".to_owned(),
                provider_id: SILO_ID.to_owned(),
                name: "Silo".to_owned(),
                address: server.base_url.clone(),
                remote_server_id: "srv-1".to_owned(),
                remote_user_id: "u1/prof-42".to_owned(),
                user_name: "dave".to_owned(),
                credential_ref: String::new(),
                libraries: Vec::new(),
                enabled: true,
                use_catalog_metadata: false,
                import_watch_state: false,
            },
            token: serde_json::to_string(&cred).unwrap(),
            refresh_token: None,
        };

        let silo = SiloProvider::new("dev-silo-origin").unwrap();
        let pb = silo
            .prepare_playback(
                &session,
                &ServerPlaybackRequest {
                    target: ServerPlaybackTarget {
                        item: ServerItemRef {
                            connection_id: "silo-orig".to_owned(),
                            item_id: "item-1".to_owned(),
                        },
                        media_source_id: None,
                    },
                    capabilities: desktop_default_capabilities(),
                    audio_stream_index: None,
                    subtitle_stream_index: None,
                },
            )
            .await
            .unwrap();

        if expect_auth {
            assert_eq!(pb.headers.get("Authorization").map(String::as_str), Some("Bearer SILO_ACCESS_SECRET"), "{label}");
            assert_eq!(pb.headers.get("X-Profile-Id").map(String::as_str), Some("prof-42"), "{label}");
            assert_eq!(pb.headers.get("X-Profile-Token").map(String::as_str), Some("PROF_TOKEN_SECRET"), "{label}");
            let sub_h = pb.subtitles[0].headers.as_ref().expect("same-origin subtitle must carry auth headers");
            assert_eq!(sub_h.get("Authorization").map(String::as_str), Some("Bearer SILO_ACCESS_SECRET"), "{label}");
            assert_eq!(sub_h.get("X-Profile-Id").map(String::as_str), Some("prof-42"), "{label}");
            assert_eq!(sub_h.get("X-Profile-Token").map(String::as_str), Some("PROF_TOKEN_SECRET"), "{label}");
        } else {
            assert!(pb.headers.is_empty(), "{label} must strip stream auth headers, got {:?}", pb.headers.keys().collect::<Vec<_>>());
            assert!(pb.subtitles[0].headers.is_none(), "{label} must strip subtitle auth headers");
        }
    }
}

#[tokio::test]
async fn jellyfin_playback_uses_header_auth_without_api_key_in_urls() {
    let secret = "JF_HEADER_ONLY_TOKEN_4455";
    let server = MockServer::start(move |req| {
        if req.target.starts_with("/Items/mov-hdr/PlaybackInfo") {
            let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
            let enable_dp = body["EnableDirectPlay"].as_bool().unwrap();
            return MockResp::json(
                200,
                json!({
                    "PlaySessionId": "ps-hdr",
                    "MediaSources": [{
                        "Id": "ms-hdr",
                        "SupportsDirectPlay": enable_dp,
                        "SupportsDirectStream": false,
                        "TranscodingUrl": "/Videos/mov-hdr/master.m3u8?TranscodeReasons=AudioCodecNotSupported",
                        "MediaStreams": [
                            {
                                "Type": "Subtitle",
                                "Index": 1,
                                "Language": "eng",
                                "DisplayTitle": "English",
                                "DeliveryMethod": "External",
                                "DeliveryUrl": "/Videos/mov-hdr/ms-hdr/Subtitles/1/Stream.srt"
                            }
                        ]
                    }]
                }),
            );
        }
        MockResp::json(404, json!({}))
    })
    .await;

    let session = ServerSession {
        connection: ServerConnection {
            id: "jf-hdr".to_owned(),
            provider_id: JELLYFIN_ID.to_owned(),
            name: "JF".to_owned(),
            address: server.base_url.clone(),
            remote_server_id: "s1".to_owned(),
            remote_user_id: "u1".to_owned(),
            user_name: "alice".to_owned(),
            credential_ref: String::new(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: false,
        },
        token: secret.to_owned(),
        refresh_token: None,
    };

    let jf = JellyfinProvider::jellyfin("dev-jf-hdr").unwrap();
    let dp = jf
        .prepare_playback(
            &session,
            &ServerPlaybackRequest {
                target: ServerPlaybackTarget {
                    item: ServerItemRef {
                        connection_id: "jf-hdr".to_owned(),
                        item_id: "mov-hdr".to_owned(),
                    },
                    media_source_id: Some("ms-hdr".to_owned()),
                },
                capabilities: desktop_default_capabilities(),
                audio_stream_index: None,
                subtitle_stream_index: None,
            },
        )
        .await
        .unwrap();
    assert!(!dp.url.to_ascii_lowercase().contains("api_key="));
    assert!(!dp.url.contains(secret));
    assert!(dp.headers.contains_key("Authorization"));
    assert!(!dp.subtitles[0].url.to_ascii_lowercase().contains("api_key="));
    assert!(dp.subtitles[0].headers.as_ref().is_some_and(|h| h.contains_key("Authorization")));

    let tx = jf
        .prepare_playback(
            &session,
            &ServerPlaybackRequest {
                target: ServerPlaybackTarget {
                    item: ServerItemRef {
                        connection_id: "jf-hdr".to_owned(),
                        item_id: "mov-hdr".to_owned(),
                    },
                    media_source_id: Some("ms-hdr".to_owned()),
                },
                capabilities: ServerPlayerCapabilities {
                    direct_play_all: true,
                    allow_direct_play: false,
                },
                audio_stream_index: None,
                subtitle_stream_index: None,
            },
        )
        .await
        .unwrap();
    assert!(!tx.url.to_ascii_lowercase().contains("api_key="));
    assert!(!tx.url.contains(secret));
    assert!(tx.headers.contains_key("Authorization"));
    assert!(!tx.subtitles[0].url.to_ascii_lowercase().contains("api_key="));
    assert!(tx.subtitles[0].headers.as_ref().is_some_and(|h| h.contains_key("Authorization")));

    // Verify Emby uses X-Emby-Authorization on same-origin and strips auth headers on cross-origin stream/subtitles.
    let emby_server = MockServer::start(move |req| {
        if req.target.starts_with("/emby/Items/em-hdr/PlaybackInfo") {
            return MockResp::json(
                200,
                json!({
                    "PlaySessionId": "ps-emby",
                    "MediaSources": [{
                        "Id": "ms-emby",
                        "SupportsDirectPlay": false,
                        "SupportsDirectStream": false,
                        "TranscodingUrl": "https://cdn.other.example/Videos/em-hdr/master.m3u8",
                        "MediaStreams": [
                            {
                                "Type": "Subtitle",
                                "Index": 1,
                                "Language": "eng",
                                "DisplayTitle": "Same Origin",
                                "DeliveryMethod": "External",
                                "DeliveryUrl": "/emby/Videos/em-hdr/ms-emby/Subtitles/1/Stream.srt"
                            },
                            {
                                "Type": "Subtitle",
                                "Index": 2,
                                "Language": "eng",
                                "DisplayTitle": "Cross Origin",
                                "DeliveryMethod": "External",
                                "DeliveryUrl": "https://subs.other.example/em-hdr.srt"
                            }
                        ]
                    }]
                }),
            );
        }
        MockResp::json(404, json!({}))
    })
    .await;
    let emby_session = ServerSession {
        connection: ServerConnection {
            id: "em-hdr".to_owned(),
            provider_id: EMBY_ID.to_owned(),
            name: "Emby".to_owned(),
            address: emby_server.base_url.clone(),
            remote_server_id: "es1".to_owned(),
            remote_user_id: "eu1".to_owned(),
            user_name: "bob".to_owned(),
            credential_ref: String::new(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: false,
        },
        token: secret.to_owned(),
        refresh_token: None,
    };
    let emby = EmbyProvider::emby("dev-emby-hdr").unwrap();
    let emby_tx = emby
        .prepare_playback(
            &emby_session,
            &ServerPlaybackRequest {
                target: ServerPlaybackTarget {
                    item: ServerItemRef {
                        connection_id: "em-hdr".to_owned(),
                        item_id: "em-hdr".to_owned(),
                    },
                    media_source_id: Some("ms-emby".to_owned()),
                },
                capabilities: ServerPlayerCapabilities {
                    direct_play_all: true,
                    allow_direct_play: false,
                },
                audio_stream_index: None,
                subtitle_stream_index: None,
            },
        )
        .await
        .unwrap();
    assert!(!emby_tx.url.to_ascii_lowercase().contains("api_key="));
    assert!(emby_tx.headers.is_empty(), "cross-origin Emby stream must not carry auth headers");
    assert!(
        emby_tx.subtitles[0]
            .headers
            .as_ref()
            .is_some_and(|h| h.contains_key("X-Emby-Authorization"))
    );
    assert!(emby_tx.subtitles[1].headers.is_none(), "cross-origin Emby subtitle must not carry auth headers");
}
