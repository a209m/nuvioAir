use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nuvio_core::{AppError, AppPaths, AppStorage, MasterKeyProvider, SecretVault};
use nuvio_streams::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ---------------------------------------------------------------------------
// Minimal in-process HTTP/1.1 mock server (zero extra dependencies).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Debug, Clone)]
struct MockResponse {
    status: u16,
    content_type: &'static str,
    body: String,
}

impl MockResponse {
    fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.into(),
        }
    }
}

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    _task: tokio::task::JoinHandle<()>,
}

impl MockServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(RecordedRequest) -> MockResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock server");
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let req_log = Arc::clone(&requests);
        let handler = Arc::new(handler);

        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let req_log = Arc::clone(&req_log);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    if let Some(req) = read_http_request(&mut stream).await {
                        req_log.lock().unwrap().push(req.clone());
                        let resp = handler(req);
                        let raw = format!(
                            "HTTP/1.1 {} OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp.status,
                            resp.content_type,
                            resp.body.len(),
                            resp.body
                        );
                        let _ = stream.write_all(raw.as_bytes()).await;
                        let _ = stream.flush().await;
                    }
                });
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            requests,
            _task: task,
        }
    }

    fn recorded(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 2 * 1024 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end - 4]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = HashMap::new();
    let mut content_len = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim().to_owned();
            if kl == "content-length" {
                content_len = vt.parse().unwrap_or(0);
            }
            headers.insert(kl, vt);
        }
    }
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_end = (header_end + content_len).min(buf.len());
    let body = String::from_utf8_lossy(&buf[header_end..body_end]).into_owned();
    Some(RecordedRequest {
        method,
        target,
        headers,
        body,
    })
}

struct MemoryKeyProvider(Mutex<Option<[u8; 32]>>);

impl MemoryKeyProvider {
    fn new() -> Self {
        Self(Mutex::new(None))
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

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("nuvio_streams_{label}_{}_{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn plain_http() -> reqwest::Client {
    nuvio_core::ensure_rustls_ring_provider();
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

// ---------------------------------------------------------------------------
// 1. Stremio Addon Protocol, Manifest, URLs, Tracking Consent, ClearKeys, Repo
// ---------------------------------------------------------------------------

#[test]
fn stremio_manifest_normalization_query_forwarding_and_rfc3986() {
    let normalized = normalize_manifest_url("stremio://addon.example.com/cfg=1%202/?token=abc&v=2#frag").unwrap();
    assert_eq!(normalized, "https://addon.example.com/cfg=1%202/manifest.json?token=abc&v=2");
    assert_eq!(to_configure_url(&normalized), "https://addon.example.com/cfg=1%202/configure");

    let payload = json!({
        "id": "org.test.addon",
        "name": "Test Addon",
        "version": "1.2.3",
        "logo": "assets/logo.png",
        "background": "/img/bg.jpg",
        "types": ["movie", "series"],
        "idPrefixes": ["tt"],
        "resources": [
            "stream",
            {"name": "subtitle", "types": []},
            {"name": "player", "types": ["movie", "series"]}
        ],
        "catalogs": [
            {
                "type": "movie",
                "id": "top",
                "name": "Top Movies",
                "showInHome": true,
                "extra": [{"name": "genre", "isRequired": true, "default": "Action", "options": ["Action", "Drama"]}],
                "extraRequired": ["search"]
            }
        ],
        "behaviorHints": {"configurable": true, "p2p": true}
    })
    .to_string();

    let manifest = parse_manifest(&normalized, &payload).unwrap();
    assert_eq!(
        manifest.logo_url.as_deref(),
        Some("https://addon.example.com/cfg=1%202/assets/logo.png")
    );
    assert_eq!(
        manifest.background_url.as_deref(),
        Some("https://addon.example.com/img/bg.jpg")
    );
    assert!(manifest.is_tracking_addon());
    assert!(manifest.supports_resource("stream", "movie", "tt1234567"));
    assert!(!manifest.supports_resource("stream", "movie", "kitsu:1"));
    assert!(manifest.supports_subtitle_resource("tv", "tt1234567"));
    assert!(manifest.supports_subtitle_resource("series", "tt1234567"));
    assert_eq!(
        manifest.configure_url().as_deref(),
        Some("https://addon.example.com/cfg=1%202/configure")
    );
    assert!(manifest.catalogs[0].is_search_only());
    assert_eq!(manifest.catalogs[0].required_genre_default(), Some("Action"));

    // RFC-3986 path encoding + verbatim ?query forwarding.
    let res_url = build_addon_resource_url(&normalized, "stream", "series", "tt0944947:1:2", None);
    assert_eq!(
        res_url,
        "https://addon.example.com/cfg=1%202/stream/series/tt0944947%3A1%3A2.json?token=abc&v=2"
    );
    let cat_url = build_catalog_url(&normalized, "movie", "top", Some("dune part 2"), Some("Sci-Fi"), 0);
    assert_eq!(
        cat_url,
        "https://addon.example.com/cfg=1%202/catalog/movie/top/search=dune%20part%202&genre=Sci-Fi.json?token=abc&v=2"
    );
}

#[test]
fn tracking_addon_consent_chunking_100_and_srv1_skip() {
    let manifest = parse_manifest(
        "https://tracker.example.com/manifest.json?key=k1",
        &json!({
            "id": "org.tracker",
            "name": "Tracker",
            "version": "1.0.0",
            "types": ["series"],
            "resources": ["player", "library"]
        })
        .to_string(),
    )
    .unwrap();

    let consent = TrackingAddonConsent::new();
    assert!(consent.requires_consent(1, &manifest));

    let ids: Vec<String> = (1..=250).map(|i| format!("tt0944947:1:{i}")).collect();
    // Duplicate ID should be deduped.
    let mut ids_with_dup = ids.clone();
    ids_with_dup.push("tt0944947:1:1".to_owned());
    let chunks = library_video_id_chunks(&ids_with_dup);
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0].len(), 100);
    assert_eq!(chunks[1].len(), 100);
    assert_eq!(chunks[2].len(), 50);

    // Without consent -> zero URLs emitted.
    assert!(plan_library_video_event_urls(
        1,
        &[manifest.clone()],
        &consent,
        "series",
        "tt0944947",
        AddonLibraryAction::Watched,
        &ids_with_dup,
    )
    .is_empty());

    consent.grant_consent(1, &manifest.transport_url);
    assert!(!consent.requires_consent(1, &manifest));

    // srv1:* media server IDs MUST be skipped completely.
    assert!(plan_player_event_urls(
        1,
        &[manifest.clone()],
        &consent,
        "series",
        "srv1:conn1:item42",
        AddonPlayerAction::Start,
        0,
        120_000,
    )
    .is_empty());

    let urls = plan_library_video_event_urls(
        1,
        &[manifest],
        &consent,
        "series",
        "tt0944947",
        AddonLibraryAction::Watched,
        &ids_with_dup,
    );
    assert_eq!(urls.len(), 3);
    assert!(urls[0].contains("action=watched&videoId="));
    assert!(urls[0].ends_with("?key=k1"));
}

#[test]
fn stream_parser_proxy_headers_forces_not_web_ready_and_redacts_clearkeys() {
    let payload = json!({
        "streams": [
            {
                "name": "4K Stream",
                "url": "https://cdn.example.com/movie.mpd?token=TOP_SECRET_TOK",
                "behaviorHints": {
                    "notWebReady": false,
                    "bingeGroup": "bg-4k",
                    "filename": "Movie.2024.2160p.mkv",
                    "videoSize": 5000000000u64,
                    "countryWhitelist": ["US", "GB"],
                    "proxyHeaders": {
                        "request": {"Authorization": "Bearer SUPER_SECRET_JWT"}
                    },
                    "clearKeys": [
                        {"kid": "00112233-4455-6677-8899-AABBCCDDEEFF", "k": "0123456789abcdef0123456789abcdef"}
                    ]
                }
            },
            {
                "name": "Trailer",
                "ytId": "dQw4w9WgXcQ"
            },
            {
                "name": "Empty Entry"
            },
            {
                "name": "Obj ClearKeys",
                "url": "https://cdn.example.com/b.mpd",
                "behaviorHints": {
                    "drm": {
                        "clearKeys": {
                            "AAECAwQFBgcICQoLDA0ODw": "EBESExQVFhcYGRobHB0eHw=="
                        }
                    }
                }
            }
        ]
    })
    .to_string();

    let streams = StreamParser::parse(&payload, "Test", "addon:test", None).unwrap();
    assert_eq!(streams.len(), 3); // empty entry dropped

    let s0 = &streams[0];
    assert!(s0.behavior_hints.not_web_ready, "proxyHeaders must force notWebReady=true");
    assert_eq!(s0.behavior_hints.country_whitelist, vec!["US", "GB"]);
    assert_eq!(
        s0.behavior_hints.clear_keys.as_deref(),
        Some("00112233445566778899aabbccddeeff:0123456789abcdef0123456789abcdef")
    );

    // Ensure ClearKeys AND auth header secrets NEVER appear in Debug or redacted_for_logs.
    let dbg_output = format!("{s0:?}");
    let log_output = s0.redacted_for_logs();
    for leak in [
        "00112233445566778899aabbccddeeff",
        "0123456789abcdef0123456789abcdef",
        "SUPER_SECRET_JWT",
        "TOP_SECRET_TOK",
    ] {
        assert!(!dbg_output.contains(leak), "leaked {leak} in Debug: {dbg_output}");
        assert!(!log_output.contains(leak), "leaked {leak} in log: {log_output}");
    }

    assert_eq!(
        streams[1].action_kind(),
        StreamActionKind::YouTubeTrailer {
            yt_id: "dQw4w9WgXcQ".to_owned()
        }
    );
    assert_eq!(
        streams[2].behavior_hints.clear_keys.as_deref(),
        Some("000102030405060708090a0b0c0d0e0f:101112131415161718191a1b1c1d1e1f")
    );
}

#[tokio::test]
async fn addon_repository_secondary_profile_guard_single_flight_and_client_bridges() {
    let manifest_hits = Arc::new(AtomicUsize::new(0));
    let mh = Arc::clone(&manifest_hits);
    let server = MockServer::start(move |req| {
        if req.target.starts_with("/manifest.json") {
            mh.fetch_add(1, Ordering::SeqCst);
            return MockResponse::json(
                200,
                json!({
                    "id": "org.mock",
                    "name": "Mock Addon",
                    "version": "1.0.0",
                    "types": ["movie", "series"],
                    "resources": ["catalog", "meta", "stream", "subtitles"],
                    "catalogs": [{"type": "movie", "id": "pop"}]
                })
                .to_string(),
            );
        }
        if req.target.starts_with("/catalog/movie/pop") {
            return MockResponse::json(200, json!({"metas": [{"id": "tt1"}]}).to_string());
        }
        if req.target.starts_with("/meta/movie/tt1.json") {
            return MockResponse::json(200, json!({"meta": {"id": "tt1", "name": "Mock"}}).to_string());
        }
        if req.target.starts_with("/subtitles/series/tt1%3A1%3A1") {
            return MockResponse::json(
                200,
                json!({"subtitles": [{"url": "https://s/en.srt", "lang": "eng", "label": "English"}]}).to_string(),
            );
        }
        if req.target.starts_with("/stream/movie/tt1.json") {
            return MockResponse::json(
                200,
                json!({"streams": [{"name": "Direct", "url": "https://cdn/m.mp4"}]}).to_string(),
            );
        }
        MockResponse::json(404, "{}")
    })
    .await;

    let tmp = TempDir::new("addon_repo");
    let storage = Arc::new(
        AppStorage::open_with_key_provider(
            AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None),
            Arc::new(MemoryKeyProvider::new()),
        )
        .unwrap(),
    );
    storage.ensure_profile_exists(2).unwrap();
    storage
        .with_conn(|c| {
            c.execute("UPDATE profiles SET uses_primary_addons = 1 WHERE profile_index = 2", [])?;
            Ok(())
        })
        .unwrap();

    let client = AddonClient::with_http_client(plain_http());
    let consent = Arc::new(TrackingAddonConsent::new());
    let repo = AddonRepository::new(storage, client.clone(), consent);

    let url = format!("{}/manifest.json?cfg=abc", server.base_url);
    assert!(matches!(repo.add(1, &url).await.unwrap(), AddAddonResult::Success(_)));
    // Secondary profile using primary addons rejects mutation, reads Profile 1.
    assert!(repo.add(2, &format!("{}/other/manifest.json", server.base_url)).await.is_err());
    assert_eq!(repo.list(2).unwrap().len(), 1);

    // Bridge methods forward ?cfg=abc verbatim.
    let cat = client.fetch_catalog(&url, "movie", "pop", None, None, 0, false).await.unwrap();
    assert_eq!(cat["metas"][0]["id"], "tt1");
    let meta = client.fetch_meta(&url, "movie", "tt1", false).await.unwrap();
    assert_eq!(meta["meta"]["name"], "Mock");
    let subs = client.fetch_subtitles(&url, "tv", "tt1:1:1", Some("abcd"), Some(1024), Some("ep.mkv"), false).await.unwrap();
    assert_eq!(subs[0].language, "eng");

    let recorded = server.recorded();
    assert!(recorded.iter().any(|r| r.target.contains("?cfg=abc") && r.target.contains("/catalog/")));
    assert!(recorded.iter().any(|r| r.target.contains("?cfg=abc") && r.target.contains("/meta/")));
    assert!(recorded.iter().any(|r| r.target.contains("?cfg=abc") && r.target.contains("/subtitles/series/")));

    // AddonRefreshJobs single-flight deduplication runs work once across concurrent callers.
    let jobs = AddonRefreshJobs::new();
    let count = Arc::new(AtomicUsize::new(0));
    let manifest_template = repo.list(1).unwrap()[0].manifest.clone().unwrap();
    let (r1, r2) = tokio::join!(
        jobs.run_single_flight("k", {
            let c = Arc::clone(&count);
            let m = manifest_template.clone();
            move || async move {
                c.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok(m)
            }
        }),
        jobs.run_single_flight("k", {
            let c = Arc::clone(&count);
            let m = manifest_template;
            move || async move {
                c.fetch_add(1, Ordering::SeqCst);
                Ok(m)
            }
        })
    );
    assert!(r1.is_ok() && r2.is_ok());
    assert_eq!(count.load(Ordering::SeqCst), 1);

    // refresh_all sends Cache-Control: no-cache.
    let _ = repo.refresh_all(1).await.unwrap();
    assert!(
        server
            .recorded()
            .iter()
            .any(|r| r.headers.get("cache-control").map(String::as_str) == Some("no-cache"))
    );
}

// ---------------------------------------------------------------------------
// 2. 100+ Tricky Release Name Corpus — Dual GB (1e9) vs GiB (2^30) Parity
// ---------------------------------------------------------------------------

#[test]
fn dual_parsers_100_plus_release_corpus_gb_vs_gib_and_repost_cleanup() {
    // Verify exact GB (1e9) vs GiB (2^30) constants remain distinct.
    assert_eq!(DebridStreamMetadata::BYTES_PER_GB, 1_000_000_000);
    assert_eq!(DECIMAL_GB_BYTES, 1_000_000_000);
    assert_eq!(StreamReleaseParser::BYTES_PER_GIB, 1_073_741_824.0);
    assert_eq!(BINARY_GIB_BYTES, 1_073_741_824.0);

    // 10_000_000_000 bytes = 10.0 GB decimal, ~9.31 GiB binary.
    let bytes = 10_000_000_000u64;
    let mut size_item = StreamItem::minimal("A", "addon:a");
    size_item.name = Some("Dune.2021.2160p.WEB-DL.HEVC-FLUX.mkv".to_owned());
    size_item.behavior_hints.video_size = Some(bytes);
    let debrid_facts = DebridStreamMetadata::facts(&size_item, &DebridStreamPreferences::default());
    assert!((debrid_facts.size_decimal_gb().unwrap() - 10.0).abs() < 1e-9);
    assert!((StreamReleaseFacts::bytes_to_gib(bytes) - 9.313_225_746).abs() < 1e-4);

    // Decimal GB filter: max 10 GB MUST keep 10_000_000_000 bytes and reject 10_737_418_240 (10 GiB)!
    let mut gib_item = size_item.clone();
    gib_item.behavior_hints.video_size = Some(10_737_418_240);
    let prefs = DebridStreamPreferences {
        size_max_gb: 10,
        cached_only: false,
        ..Default::default()
    };
    let filtered = filter_and_sort_debrid_streams(&[size_item, gib_item], &prefs);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].1.size, Some(10_000_000_000));

    // Title-stripping language detection avoids false positives on title words.
    assert!(DebridStreamMetadata::detect_languages_stripping_title(
        "The.French.Dispatch.2021.1080p.BluRay.x264-GROUP.mkv",
        Some("The French Dispatch"),
    )
    .is_empty());
    assert!(DebridStreamMetadata::detect_languages_stripping_title(
        "The.Italian.Job.2003.1080p.BluRay.x265-GROUP.mkv",
        Some("The Italian Job"),
    )
    .is_empty());
    assert!(DebridStreamMetadata::detect_languages_stripping_title(
        "The.German.Lesson.2019.1080p.WEB-DL-GROUP.mkv",
        Some("The German Lesson"),
    )
    .is_empty());
    assert!(DebridStreamMetadata::detect_languages_stripping_title(
        "Russian.Doll.S01E01.1080p.WEB-DL-NTb.mkv",
        Some("Russian Doll"),
    )
    .is_empty());
    // Actual language token AFTER title still detected!
    assert_eq!(
        DebridStreamMetadata::detect_languages_stripping_title(
            "The.French.Dispatch.2021.FRENCH.1080p.BluRay-GRP.mkv",
            Some("The French Dispatch"),
        ),
        vec![DebridStreamLanguage::Fr]
    );

    // 108 tricky release names covering codecs, resolutions, HDR/DV, audio, channels, repost tags, anime, editions, networks.
    let corpus: Vec<(&str, u32, StreamReleaseQuality, &str, Option<&str>)> = vec![
        ("Dune.Part.Two.2024.2160p.UHD.BluRay.REMUX.DV.HDR10+.TrueHD.7.1.Atmos-FraMeSToR.mkv", 2160, StreamReleaseQuality::Remux, "UNKNOWN", Some("FraMeSToR")),
        ("Oppenheimer.2023.2160p.IMAX.BluRay.REMUX.HEVC.DTS-HD.MA.5.1-EPSiLON.mkv", 2160, StreamReleaseQuality::Remux, "HEVC", Some("EPSiLON")),
        ("Blade.Runner.2049.2017.1080p.BluRay.x264-SPARKS.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("SPARKS")),
        ("The.Matrix.1999.2160p.UHD.BluRay.x265.10bit.HDR-TERMINAL.mkv", 2160, StreamReleaseQuality::BluRay, "HEVC", Some("TERMINAL")),
        ("Severance.S02E01.2160p.ATVP.WEB-DL.DDP5.1.Atmos.DV.H.265-FLUX.mkv", 2160, StreamReleaseQuality::WebDl, "HEVC", Some("FLUX")),
        ("Shogun.2024.S01E01.1080p.DSNP.WEB-DL.DDP5.1.H.264-NTb.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("NTb")),
        ("The.Bear.S03E04.1080p.HULU.WEBRip.x265-Kitsune.mkv", 1080, StreamReleaseQuality::WebRip, "HEVC", Some("Kitsune")),
        ("Andor.S01E10.2160p.DSNP.WEB-DL.HDR10.DD+.5.1.Atmos-CMRG-xpost.nzb", 2160, StreamReleaseQuality::WebDl, "UNKNOWN", Some("CMRG")),
        ("Movie.2024.BDRip.x264-ROEN-xpost", 0, StreamReleaseQuality::BluRay, "AVC", Some("ROEN")),
        ("Movie.2024.1080p.WEB-DL.x264-GROUP[TGx]", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GROUP")),
        ("Movie.2024.1080p.WEB-DL.x264-GROUP-Obfuscated.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GROUP")),
        ("Movie.2024.1080p.BluRay.x265-D-Z0N3-AsRequested-postbot", 1080, StreamReleaseQuality::BluRay, "HEVC", Some("D-Z0N3")),
        ("Movie.2024.1080p.AMZN.WEB-DL", 1080, StreamReleaseQuality::WebDl, "UNKNOWN", None),
        ("Movie.2024.720p.BluRay.x264-DEMAND-RakuvFin.mkv", 720, StreamReleaseQuality::BluRay, "AVC", Some("DEMAND")),
        ("Movie.2024.1080p.WEB-DL.AV1-AOM[EZTV]", 1080, StreamReleaseQuality::WebDl, "AV1", Some("AOM")),
        ("Movie.2024.1080p.NF.WEB-DL.DDP5.1.H264-SMURF-Scrambled", 1080, StreamReleaseQuality::WebDl, "AVC", Some("SMURF")),
        ("Movie.2024.1080p.MAX.WEB-DL.HEVC-HONE-Buymore.mkv", 1080, StreamReleaseQuality::WebDl, "HEVC", Some("HONE")),
        ("Movie.2024.1080p.PCOK.WEB-DL.x264-CAKES-4P", 1080, StreamReleaseQuality::WebDl, "AVC", Some("CAKES")),
        ("Movie.2024.1080p.PMTP.WEB-DL.x264-KOGi-Chamele0n", 1080, StreamReleaseQuality::WebDl, "AVC", Some("KOGi")),
        ("Movie.2024.1080p.STAN.WEB-DL.x264-BTN-WhiteRev", 1080, StreamReleaseQuality::WebDl, "AVC", Some("BTN")),
        ("Movie.2024.1080p.CRAV.WEB-DL.x264-SiC-xsp", 1080, StreamReleaseQuality::WebDl, "AVC", Some("SiC")),
        ("Movie.2024.1080p.HMAX.WEB-DL.x264-TEPES-repost", 1080, StreamReleaseQuality::WebDl, "AVC", Some("TEPES")),
        ("Movie.2024.1080p.BluRay.x264-SA89-4Planet", 1080, StreamReleaseQuality::BluRay, "AVC", Some("SA89")),
        ("Movie.2024.1080p.BluRay.x264-CtrlHD-AlternativeToRequested", 1080, StreamReleaseQuality::BluRay, "AVC", Some("CtrlHD")),
        ("[SubsPlease] Frieren - 28 (1080p) [ABCDEF12].mkv", 1080, StreamReleaseQuality::Unknown, "UNKNOWN", Some("SubsPlease")),
        ("[Judas] Attack on Titan - 01 [1080p][HEVC x265 10bit].mkv", 1080, StreamReleaseQuality::Unknown, "HEVC", Some("Judas")),
        ("Breaking.Bad.S05E14.Ozymandias.1080p.BluRay.REMUX.AVC.DTS-HD.MA.5.1-TRiToN.mkv", 1080, StreamReleaseQuality::Remux, "AVC", Some("TRiToN")),
        ("Interstellar.2014.2160p.UHD.BluRay.REMUX.HDR.HEVC.DTS-HD.MA.5.1-KRaLiMaRKo.mkv", 2160, StreamReleaseQuality::Remux, "HEVC", Some("KRaLiMaRKo")),
        ("Mad.Max.Fury.Road.2015.4K.HDR.DV.TrueHD.Atmos-GRP.mkv", 2160, StreamReleaseQuality::Unknown, "UNKNOWN", Some("GRP")),
        ("Arrival.2016.1440p.WEBRip.AV1.Opus-ENC.mkv", 1440, StreamReleaseQuality::WebRip, "AV1", Some("ENC")),
        ("The.Godfather.1972.1080p.Criterion.BluRay.FLAC.1.0.x264-G.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", None),
        ("Kingdom.of.Heaven.2005.Directors.Cut.1080p.BluRay.x264-HiDt.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("HiDt")),
        ("Gladiator.2000.Extended.2160p.UHD.BluRay.HEVC.DTS-X-BHDStudio.mkv", 2160, StreamReleaseQuality::BluRay, "HEVC", Some("BHDStudio")),
        ("Apocalypse.Now.1979.Theatrical.1080p.Remastered.BluRay.x264-NTb.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("NTb")),
        ("Deadpool.2016.Unrated.1080p.BluRay.x264-SPARKS.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("SPARKS")),
        ("The.Wild.Bunch.1969.Uncut.1080p.BluRay.x264-USURY.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("USURY")),
        ("Parasite.2019.KOREAN.1080p.BluRay.x264-HANDJOB.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("HANDJOB")),
        ("Spirited.Away.2001.JAPANESE.1080p.BluRay.x265-EMBER.mkv", 1080, StreamReleaseQuality::BluRay, "HEVC", Some("EMBER")),
        ("Roma.2018.SPANISH.2160p.NF.WEB-DL.DDP5.1.Atmos.x265-KINGS.mkv", 2160, StreamReleaseQuality::WebDl, "HEVC", Some("KINGS")),
        ("Dark.S01E01.GERMAN.1080p.NF.WEB-DL.x264-TVS.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("TVS")),
        ("Amelie.2001.FRENCH.1080p.BluRay.x264-LOST.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("LOST")),
        ("Life.is.Beautiful.1997.ITALIAN.1080p.BluRay.x264-SADPANDA.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("SADPANDA")),
        ("City.of.God.2002.PORTUGUESE.1080p.BluRay.x264-PSYCHD.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("PSYCHD")),
        ("RRR.2022.HINDI.1080p.NF.WEB-DL.DDP5.1.x264-TEPES.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("TEPES")),
        ("Ida.2013.POLISH.1080p.BluRay.x264-GECKOS.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GECKOS")),
        ("Stalker.1979.RUSSIAN.1080p.BluRay.x264-CRiSC.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("CRiSC")),
        ("Some.Movie.2024.DUTCH.720p.HDTV.x264-LOL.mkv", 720, StreamReleaseQuality::Hdtv, "AVC", Some("LOL")),
        ("Some.Movie.2024.UKRAINIAN.1080p.WEB-DL.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Some.Movie.2024.ARABIC.1080p.WEB-DL.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Some.Movie.2024.TURKISH.1080p.WEB-DL.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Some.Movie.2024.MULTI.DUAL.AUDIO.1080p.BluRay.x265-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "HEVC", Some("GRP")),
        ("Old.Show.S01E02.576p.DVDRip.x264-GRP.mkv", 576, StreamReleaseQuality::Dvd, "AVC", Some("GRP")),
        ("Old.Show.S01E03.480p.DVDRip.x264-GRP.mkv", 480, StreamReleaseQuality::Dvd, "AVC", Some("GRP")),
        ("Tiny.Clip.360p.WEB-DL.AAC.2.0-GRP.mp4", 360, StreamReleaseQuality::WebDl, "UNKNOWN", Some("GRP")),
        ("New.Movie.2026.1080p.HDTS.CAM-SLOP.mp4", 1080, StreamReleaseQuality::Cam, "UNKNOWN", Some("SLOP")),
        ("New.Movie.2026.720p.HDCAM-BAD.mkv", 720, StreamReleaseQuality::Cam, "UNKNOWN", Some("BAD")),
        ("New.Movie.2026.720p.DVDSCR-SCR.mkv", 720, StreamReleaseQuality::Cam, "UNKNOWN", Some("SCR")),
        ("Show.S01E01E02.1080p.WEB-DL.DDP5.1.H264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Show.S02.COMPLETE.2160p.AMZN.WEB-DL.HEVC-GRP", 2160, StreamReleaseQuality::WebDl, "HEVC", Some("GRP")),
        ("Planet.Earth.II.S01E01.2160p.HLG.UHD.BluRay.REMUX.HEVC-GRP.mkv", 2160, StreamReleaseQuality::Remux, "HEVC", Some("GRP")),
        ("Avatar.2009.3D.1080p.BluRay.x264-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Film.2020.1080p.SDR.BluRay.HEVC-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "HEVC", Some("GRP")),
        ("Film.2020.1080p.WEB-DL.DD.5.1.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Film.2020.1080p.WEB-DL.EAC3.5.1.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Film.2020.1080p.BluRay.DTS-ES.6.1.x264-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Film.2020.1080p.BluRay.DTS-HD.HRA.7.1.x264-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Film.2020.1080p.BluRay.DTS.5.1.x264-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Film.2020.1080p.BluRay.AC3.5.1.x264-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Film.2020.1080p.BluRay.FLAC.2.0.x264-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Film.2020.1080p.BluRay.OPUS.5.1.AV1-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AV1", Some("GRP")),
        ("Film.2020.1080p.BluRay.AAC2.0.x264-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("The.French.Dispatch.2021.1080p.BluRay.x264-SPARKS.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("SPARKS")),
        ("The.Italian.Job.2003.1080p.BluRay.x264-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Russian.Doll.S02E01.1080p.NF.WEB-DL.x264-NTb.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("NTb")),
        ("The.German.Lesson.2019.1080p.WEB-DL.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("2001.A.Space.Odyssey.1968.2160p.UHD.BluRay.HEVC-GRP.mkv", 2160, StreamReleaseQuality::BluRay, "HEVC", Some("GRP")),
        ("Blade.Runner.1982.2160p.UHD.BluRay.REMUX.HEVC-GRP.mkv", 2160, StreamReleaseQuality::Remux, "HEVC", Some("GRP")),
        ("Movie.1999.2024.1080p.WEB-DL.H265-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "HEVC", Some("GRP")),
        ("Series.S01E01.720p.HDTV.x264-DIMENSION.mkv", 720, StreamReleaseQuality::Hdtv, "AVC", Some("DIMENSION")),
        ("Series.S01E02.720p.HDTV.x265-EVOLVE.mkv", 720, StreamReleaseQuality::Hdtv, "HEVC", Some("EVOLVE")),
        ("Series.S01E03.1080p.HDTV.x264-KILLERS.mkv", 1080, StreamReleaseQuality::Hdtv, "AVC", Some("KILLERS")),
        ("Doc.2023.2160p.ATVP.WEB-DL.DV.HDR10Plus.DDP5.1.Atmos-MZABI.mkv", 2160, StreamReleaseQuality::WebDl, "UNKNOWN", Some("MZABI")),
        ("Doc.2023.1080p.BDRemux.AVC.TrueHD.7.1-TDD.m2ts", 1080, StreamReleaseQuality::BluRay, "AVC", Some("TDD")),
        ("Doc.2023.1080p.BDRip.HEVC-QxR.mkv", 1080, StreamReleaseQuality::BluRay, "HEVC", Some("QxR")),
        ("Doc.2023.1080p.BRRip.x264-YTS.mp4", 1080, StreamReleaseQuality::BluRay, "AVC", Some("YTS")),
        ("Doc.2023.1080p.WEB.x264-STRiFE.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("STRiFE")),
        ("Doc.2023.1080p.WEB-Rip.AV1-R00T.mkv", 1080, StreamReleaseQuality::WebRip, "AV1", Some("R00T")),
        ("Doc.2023.1080p.Blu-Ray.x264-AMIABLE.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("AMIABLE")),
        ("Doc.2023.1080p.DVDRemux.x264-OLD.mkv", 1080, StreamReleaseQuality::Dvd, "AVC", Some("OLD")),
        ("Doc.2023.720p.DVD.x264-OLD.mkv", 720, StreamReleaseQuality::Dvd, "AVC", Some("OLD")),
        ("Doc.2023.1080p.BluRay.x264-GRP.mp4", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Doc.2023.1080p.BluRay.x264-GRP.ts", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Doc.2023.1080p.BluRay.x264-GRP.nzb", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Doc.2023.1080p.BluRay.H.265-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "HEVC", Some("GRP")),
        ("Doc.2023.1080p.BluRay.H_264-GRP.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Doc.2023.2160p.DoVi.WEB-DL.H265-GRP.mkv", 2160, StreamReleaseQuality::WebDl, "HEVC", Some("GRP")),
        ("Doc.2023.2160p.Dolby.Vision.WEB-DL.HEVC-GRP.mkv", 2160, StreamReleaseQuality::WebDl, "HEVC", Some("GRP")),
        ("Doc.2023.2160p.HDR10.WEB-DL.HEVC-GRP.mkv", 2160, StreamReleaseQuality::WebDl, "HEVC", Some("GRP")),
        ("Doc.2023.1080p.CHINESE.WEB-DL.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Doc.2023.1080p.ENGLISH.WEB-DL.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Doc.2023.1080p.JAPANESE.WEB-DL.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Doc.2023.1080p.WEBDL.x264-GRP.mkv", 1080, StreamReleaseQuality::WebDl, "AVC", Some("GRP")),
        ("Doc.2023.1080p.BluRay.x264-GRP-xpost-repost", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Doc.2023.1080p.BluRay.x264-GRP-postbot[TGx].mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP")),
        ("Doc.2023.1080p.BluRay.x264-GRP.REPOST", 1080, StreamReleaseQuality::BluRay, "AVC", Some("GRP.REPOST")),
        ("Doc.2023.1080p.AMZN.WEB-DL.DDP5.1.Atmos.x265-FLUX.mkv", 1080, StreamReleaseQuality::WebDl, "HEVC", Some("FLUX")),
        ("Doc.2023.1080p.BluRay.TrueHD.7.1.x265-W4NK3R.mkv", 1080, StreamReleaseQuality::BluRay, "HEVC", Some("W4NK3R")),
        ("Doc.2023.1080p.BluRay.DTS-HD.MA.5.1.x264-DON.mkv", 1080, StreamReleaseQuality::BluRay, "AVC", Some("DON")),
    ];
    assert!(corpus.len() >= 100, "corpus has {} items, need >= 100", corpus.len());

    for (name, exp_res, exp_qual, exp_codec, exp_group) in corpus {
        let facts = StreamReleaseParser::parse(name);
        assert_eq!(facts.resolution, exp_res, "resolution mismatch for {name}");
        assert_eq!(facts.quality, exp_qual, "quality mismatch for {name}");
        assert_eq!(facts.codec, exp_codec, "codec mismatch for {name}");
        assert_eq!(facts.release_group.as_deref(), exp_group, "group mismatch for {name}");
    }

    // DTS dedup keeps only most specific; DD+ suppresses DD; HDR10+ suppresses HDR10/HDR.
    let rich = StreamReleaseParser::parse("Movie.2024.2160p.BluRay.DV.HDR10+.DTS-HD.MA.7.1.DDP5.1.DD5.1.Atmos-GRP.mkv");
    assert!(rich.audio_tags_ordered.contains(&"DTS-HD MA"));
    assert!(!rich.audio_tags_ordered.contains(&"DTS"));
    assert!(rich.audio_tags_ordered.contains(&"DD+"));
    assert!(!rich.audio_tags_ordered.contains(&"DD"));
    assert_eq!(StreamReleaseParser::visual_tag_labels("DV HDR10+"), vec!["DV", "HDR10+"]);
}

// ---------------------------------------------------------------------------
// 3. Template DSL, Badges (3 packs, 1024-LRU, Batch-8), Binge, Sessions, AutoPlay
// ---------------------------------------------------------------------------

#[test]
fn template_dsl_matrix() {
    let engine = DebridStreamTemplateEngine::new();
    let mut vals = HashMap::new();
    vals.insert("stream.resolution".to_owned(), TemplateValue::Text("2160p".to_owned()));
    vals.insert("service.shortName".to_owned(), TemplateValue::Text("TB".to_owned()));
    vals.insert("stream.type".to_owned(), TemplateValue::Text("Debrid".to_owned()));
    vals.insert("service.cached".to_owned(), TemplateValue::Bool(true));
    vals.insert("stream.title".to_owned(), TemplateValue::Text("  dune part two  ".to_owned()));
    vals.insert("stream.size".to_owned(), TemplateValue::Bytes(2 * 1024 * 1024 * 1024));
    vals.insert("stream.duration".to_owned(), TemplateValue::Int(5430));
    vals.insert(
        "stream.audioTags".to_owned(),
        TemplateValue::List(vec!["TrueHD".to_owned(), "Atmos".to_owned()]),
    );

    assert_eq!(engine.render(DEFAULT_NAME_TEMPLATE, &vals), "2160p TB Instant");

    vals.insert("stream.type".to_owned(), TemplateValue::Text("usenet".to_owned()));
    assert_eq!(engine.render(DEFAULT_NAME_TEMPLATE, &vals), "2160p TB");
    vals.insert("stream.type".to_owned(), TemplateValue::Text("server".to_owned()));
    assert_eq!(engine.render(DEFAULT_NAME_TEMPLATE, &vals), "2160p TB");

    // ::and:: / ::or:: / transforms (upper, lower, trim, title, bytes, time, join, replace)
    assert_eq!(
        engine.render(
            r#"{stream.resolution::=2160p::and::service.cached::istrue["4K-READY"||"NO"]}"#,
            &vals,
        ),
        "4K-READY"
    );
    assert_eq!(
        engine.render(
            r#"{stream.title::trim::title}|{stream.title::trim::upper}|{stream.title::trim::lower::replace(' ','-')}"#,
            &vals,
        ),
        "Dune Part Two|DUNE PART TWO|dune-part-two"
    );
    assert_eq!(
        engine.render(r#"{stream.size::bytes}|{stream.duration::time}|{stream.audioTags::join(' + ')}"#, &vals),
        "2 GB|1h 30m|TrueHD + Atmos"
    );
    assert_eq!(
        engine.render(r#"{stream.audioTags::~=atmos["YES"||"NO"]}"#, &vals),
        "YES"
    );
}

#[tokio::test]
async fn badge_packs_1024_lru_and_deferred_batch_8() {
    let packs = builtin_badge_packs();
    assert_eq!(packs.len(), STREAM_BADGE_IMPORT_LIMIT);

    let mut rules = StreamBadgeRules::default();
    for p in packs {
        rules = rules.upsert(p, true);
    }
    // Activate quality pack (index 0).
    rules = rules.set_active_source("builtin://quality");
    assert_eq!(rules.active_import().unwrap().source_url, "builtin://quality");

    let presentation = Arc::new(StreamBadgePresentation::new());
    // Fill past 1024 LRU limit and assert bounded size == 1024.
    for i in 0..(MATCHED_CACHE_LIMIT + 50) {
        let mut s = StreamItem::minimal("Addon", "addon:a");
        s.name = Some(format!("Movie.{i}.2160p.REMUX.mkv"));
        let key = StreamBadgeMatcher::match_key(&s);
        let badges = presentation.match_and_cache(&s, &key, &rules);
        assert_eq!(badges[0].name, "REMUX");
    }
    assert_eq!(presentation.cache_len(), MATCHED_CACHE_LIMIT);

    // DeferredStreamBadges batch size == 8.
    let mut fresh_streams = Vec::new();
    for i in 0..12 {
        let mut s = StreamItem::minimal("FreshAddon", "addon:fresh");
        s.name = Some(format!("UniqueDeferred.{i}.BluRay.mkv"));
        fresh_streams.push(s);
    }
    let group = AddonStreamGroup {
        addon_name: "FreshAddon".to_owned(),
        addon_id: "addon:fresh".to_owned(),
        streams: fresh_streams,
        is_loading: false,
        error: None,
    };
    let deferred = DeferredStreamBadges::new(Arc::clone(&presentation), rules);
    let _ = deferred.present(&group, |_| false);
    assert_eq!(deferred.pending_len(), 12);

    let batch1 = deferred.flush_next_batch().await;
    assert_eq!(batch1.len(), DEFERRED_BADGE_BATCH_SIZE);
    assert_eq!(deferred.pending_len(), 4);

    let batch2 = deferred.flush_next_batch().await;
    assert_eq!(batch2.len(), 4);
    assert_eq!(deferred.pending_len(), 0);
}

#[test]
fn binge_group_cache_filename_episode_matcher_and_link_cache() {
    let cache = BingeGroupCache::new();
    cache.save("tt0944947", "bg-ntb", Some("Show.S01E02.1080p.mkv"), Some("deadbeef"));
    assert_eq!(cache.get("tt0944947").as_deref(), Some("bg-ntb"));
    assert_eq!(cache.get_filename("tt0944947").as_deref(), Some("Show.S01E02.1080p.mkv"));
    assert_eq!(cache.get_info_hash("tt0944947").as_deref(), Some("deadbeef"));

    assert_eq!(
        FilenameEpisodeMatcher::build_next_filename("Show.S01E02.1080p.mkv", Some(1), 2, Some(1), 3).as_deref(),
        Some("Show.S01E03.1080p.mkv")
    );
    assert_eq!(
        FilenameEpisodeMatcher::build_next_filename("Show.1920x1080.1x09.mkv", Some(1), 9, Some(1), 10).as_deref(),
        Some("Show.1920x1080.1x10.mkv")
    );
    assert_eq!(
        FilenameEpisodeMatcher::build_next_filename("Anime.Ep05.720p.mkv", None, 5, None, 6).as_deref(),
        Some("Anime.Ep06.720p.mkv")
    );
    assert_eq!(
        FilenameEpisodeMatcher::build_next_filename("[SubsPlease] Show - 08v2 [1080p].mkv", None, 8, None, 9).as_deref(),
        Some("[SubsPlease] Show - 09v2 [1080p].mkv")
    );

    // StreamSearchSessions 12-entry LRU & 15m TTL
    let sessions = StreamSearchSessions::new();
    let sample_group = vec![AddonStreamGroup {
        addon_name: "A".to_owned(),
        addon_id: "addon:a".to_owned(),
        streams: vec![StreamItem::minimal("A", "addon:a")],
        is_loading: false,
        error: None,
    }];
    let t0 = 1_000_000;
    for i in 0..14 {
        let key = StreamSearchKey {
            profile_index: 1,
            source_key: format!("s{i}"),
        };
        sessions.put_at(key, sample_group.clone(), t0);
    }
    assert_eq!(sessions.len(), MAX_SEARCH_SESSIONS);
    assert!(sessions.get_at(&StreamSearchKey { profile_index: 1, source_key: "s0".to_owned() }, t0).is_none());
    assert!(sessions.get_at(&StreamSearchKey { profile_index: 1, source_key: "s13".to_owned() }, t0 + SEARCH_SESSION_TTL_MS - 1).is_some());
    assert!(sessions.get_at(&StreamSearchKey { profile_index: 1, source_key: "s13".to_owned() }, t0 + SEARCH_SESSION_TTL_MS).is_none());

    // StreamLinkCache {indexer-key:<id>} placeholder & redaction
    let keys = vec![
        ("idx1".to_owned(), "SHORT".to_owned()), // < 8 chars, ignored
        ("idx2".to_owned(), "SUPERSECRETKEY999".to_owned()),
    ];
    let stripped = strip_indexer_api_keys("https://idx.example/get?apikey=SUPERSECRETKEY999&id=42", &keys);
    assert_eq!(stripped, "https://idx.example/get?apikey={indexer-key:idx2}&id=42");
    assert_eq!(
        restore_indexer_api_keys(&stripped, &keys).as_deref(),
        Some("https://idx.example/get?apikey=SUPERSECRETKEY999&id=42")
    );
    assert!(restore_indexer_api_keys(&stripped, &[]).is_none());
    assert!(has_likely_expiring_playback_credentials("https://cdn.example/v.mp4?sig=abc&expires=123"));
    assert_eq!(
        redact_playback_url_for_logs("https://cdn.example/v.mp4?token=SECRET#frag"),
        "https://cdn.example/v.mp4"
    );
}

#[test]
fn autoplay_selector_fancy_regex_negative_lookahead_quirk_and_timeout() {
    let mut s_cam = StreamItem::minimal("A", "addon:a");
    s_cam.name = Some("Movie 2160p CAM".to_owned());
    s_cam.url = Some("https://cdn/cam.mp4".to_owned());

    let mut s_good = StreamItem::minimal("A", "addon:a");
    s_good.name = Some("Movie 2160p REMUX".to_owned());
    s_good.url = Some("https://cdn/remux.mp4".to_owned());

    let empty = HashSet::new();
    let req = AutoPlayRequest {
        mode: StreamAutoPlayMode::RegexMatch,
        regex_pattern: r"^(?!.*(cam|telesync)).*2160p",
        source: StreamAutoPlaySource::AllSources,
        installed_addon_names: &empty,
        selected_addons: &empty,
        selected_plugins: &empty,
        preferred_binge_group: None,
        prefer_binge_group_in_selection: false,
        binge_group_only: false,
        debrid_enabled: true,
        active_resolver_provider_id: None,
        p2p_enabled: false,
        usenet_supported: false,
        timeout: AutoPlayTimeout::Unlimited,
        timeout_elapsed: false,
    };

    assert_eq!(AutoPlayTimeout::Unlimited.effective_duration(), Duration::from_secs(60));
    assert_eq!(AutoPlayTimeout::Seconds(99).effective_duration(), Duration::from_secs(30));
    assert!(build_negative_lookahead_exclusion_regex(req.regex_pattern).is_some());

    let picked = StreamAutoPlaySelector::select(&[s_cam.clone(), s_good.clone()], &req).unwrap();
    assert_eq!(picked.url.as_deref(), Some("https://cdn/remux.mp4"));

    // Timeout fallback picks first ready stream when regex doesn't match.
    let mut fallback_req = req.clone();
    fallback_req.regex_pattern = "IMPOSSIBLE_TOKEN";
    fallback_req.timeout_elapsed = true;
    let eval = StreamAutoPlaySelector::evaluate(&[s_cam, s_good], &fallback_req);
    assert!(eval.used_timeout_fallback);
    assert_eq!(eval.stream.unwrap().url.as_deref(), Some("https://cdn/cam.mp4"));
}

struct DummyPluginProvider;
impl PluginStreamProvider for DummyPluginProvider {
    fn provider_id(&self) -> &str { "dummy" }
    fn provider_name(&self) -> &str { "Dummy Plugin" }
    fn fetch_streams<'a>(
        &'a self,
        tmdb_id: &'a str,
        _media_type: &'a str,
        _season: Option<i32>,
        _episode: Option<i32>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<StreamItem>, AppError>> + Send + 'a>> {
        let tid = tmdb_id.to_owned();
        Box::pin(async move {
            let mut s = StreamItem::minimal("Dummy Plugin", "plugin:dummy");
            s.url = Some(format!("https://plugin.example/{tid}.mp4"));
            Ok(vec![s])
        })
    }
}

#[tokio::test]
async fn stream_aggregator_short_circuit_srv1_skip_and_plugin_bridge() {
    let agg = StreamAggregator::new(
        AddonClient::with_http_client(plain_http()),
        Arc::new(StreamSearchSessions::new()),
    );

    let mut embedded = StreamItem::minimal("Meta", "meta:e");
    embedded.url = Some("https://meta/embedded.mp4".to_owned());

    let res_embedded = agg
        .search(StreamAggregationRequest {
            profile_index: 1,
            media_type: "movie".to_owned(),
            video_id: "tt123".to_owned(),
            tmdb_id: Some("603".to_owned()),
            season: None,
            episode: None,
            addons: Vec::new(),
            plugins: vec![Arc::new(DummyPluginProvider)],
            embedded_streams: vec![embedded],
            preferred_group_ids: HashSet::new(),
            force_refresh: false,
            debrid_config_fingerprint: String::new(),
        })
        .await;
    assert_eq!(res_embedded.len(), 1);
    assert_eq!(res_embedded[0].addon_id, "embedded:meta");

    // srv1:* skips addons & plugins completely.
    let res_srv = agg
        .search(StreamAggregationRequest {
            profile_index: 1,
            media_type: "movie".to_owned(),
            video_id: "srv1:conn:99".to_owned(),
            tmdb_id: None,
            season: None,
            episode: None,
            addons: Vec::new(),
            plugins: vec![Arc::new(DummyPluginProvider)],
            embedded_streams: Vec::new(),
            preferred_group_ids: HashSet::new(),
            force_refresh: false,
            debrid_config_fingerprint: String::new(),
        })
        .await;
    assert!(res_srv.is_empty());

    // PluginStreamProvider bridge works without nuvio-plugins dependency.
    let res_plugin = agg
        .search(StreamAggregationRequest {
            profile_index: 1,
            media_type: "movie".to_owned(),
            video_id: "tmdb:603".to_owned(),
            tmdb_id: None,
            season: None,
            episode: None,
            addons: Vec::new(),
            plugins: vec![Arc::new(DummyPluginProvider)],
            embedded_streams: Vec::new(),
            preferred_group_ids: HashSet::new(),
            force_refresh: false,
            debrid_config_fingerprint: String::new(),
        })
        .await;
    assert_eq!(res_plugin.len(), 1);
    assert_eq!(res_plugin[0].streams[0].url.as_deref(), Some("https://plugin.example/603.mp4"));
}

// ---------------------------------------------------------------------------
// 4. Debrid Mock HTTP Tests: TorBox, Premiumize, Real-Debrid, Selectors, Preparer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn debrid_vault_stores_keys_exclusively_in_vault_not_sqlite() {
    let tmp = TempDir::new("debrid_vault");
    let paths = AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None);
    let storage = AppStorage::open_with_key_provider(paths.clone(), Arc::new(MemoryKeyProvider::new())).unwrap();

    assert_eq!(debrid_vault_key(1, "torbox").unwrap(), "p1:debrid:torbox_api_key");
    assert_eq!(debrid_vault_key(2, "premiumize").unwrap(), "p2:debrid:premiumize_api_key");
    assert_eq!(debrid_vault_key(1, "realdebrid").unwrap(), "p1:debrid:realdebrid_api_key");

    set_debrid_api_key(storage.vault(), 1, "torbox", "TB_SUPER_SECRET_KEY_XYZ").unwrap();
    assert_eq!(
        get_debrid_api_key(storage.vault(), 1, "torbox").unwrap().as_deref(),
        Some("TB_SUPER_SECRET_KEY_XYZ")
    );
    let db_bytes = std::fs::read(paths.db_path()).unwrap();
    assert!(!db_bytes.windows(16).any(|w| w == b"TB_SUPER_SECRET_"));
    assert!(SecretVault::has_secret(storage.vault(), "p1:debrid:torbox_api_key").unwrap());
}

#[tokio::test]
async fn torbox_alias_requery_and_16mib_limit_halving_cloud_library() {
    let server = MockServer::start(|req| {
        if req.target == "/v1/api/torrents/checkcached?format=object" {
            let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
            let hashes: Vec<&str> = body["hashes"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| v.as_str())
                .collect();
            if hashes.len() == 2 {
                // Return canonical hash (different from requested aliases!).
                return MockResponse::json(
                    200,
                    json!({"success": true, "data": {"canonical_hash": {"name": "Movie.mkv", "size": 999}}}).to_string(),
                );
            }
            if hashes == vec!["alias_a"] {
                return MockResponse::json(
                    200,
                    json!({"success": true, "data": {"canonical_hash": {"name": "Movie.mkv", "size": 999}}}).to_string(),
                );
            }
            return MockResponse::json(200, json!({"success": true, "data": {}}).to_string());
        }
        if req.target.starts_with("/v1/api/torrents/mylist?offset=0&limit=100") {
            // Simulate truncated >16 MiB page.
            return MockResponse::json(200, format!("{{\"success\":true,\"data\":[]}}\n...[truncated]"));
        }
        if req.target.starts_with("/v1/api/torrents/mylist?offset=0&limit=50") {
            return MockResponse::json(
                200,
                json!({
                    "success": true,
                    "data": [{
                        "id": 10,
                        "name": "TorPack",
                        "status": "cached",
                        "files": [{"id": 1, "short_name": "Ep1.mkv", "size": 500, "mimetype": "video/x-matroska"}]
                    }]
                })
                .to_string(),
            );
        }
        if req.target.starts_with("/v1/api/usenet/mylist") {
            return MockResponse::json(
                200,
                json!({
                    "success": true,
                    "data": [{"id": "u1", "name": "NzbItem", "files": [{"id": "uf1", "name": "nzb.mkv", "size": 200}]}]
                })
                .to_string(),
            );
        }
        if req.target.starts_with("/v1/api/webdl/mylist") {
            return MockResponse::json(
                200,
                json!({
                    "success": true,
                    "data": [{"id": "w1", "name": "WebItem", "files": [{"id": "wf1", "name": "web.mp4", "size": 300}]}]
                })
                .to_string(),
            );
        }
        MockResponse::json(404, "{}")
    })
    .await;

    let tb = TorboxClient::with_base_url(plain_http(), &server.base_url);
    assert_eq!(CLOUD_LIST_RESPONSE_MAX_BYTES, 16 * 1024 * 1024);

    let cached = tb
        .check_cached("key", &["alias_a".to_owned(), "alias_b".to_owned()])
        .await
        .unwrap()
        .unwrap();
    assert!(cached.contains_key("alias_a"));
    assert!(!cached.contains_key("alias_b"));

    // Verify 3-endpoint cloud library + limit-halving retry (100 -> 50).
    let items = tb.list_cloud_items("key").await.unwrap();
    assert_eq!(items.len(), 3);
    assert!(items.iter().any(|i| i.item_type == CloudLibraryItemType::Torrent));
    assert!(items.iter().any(|i| i.item_type == CloudLibraryItemType::Usenet));
    assert!(items.iter().any(|i| i.item_type == CloudLibraryItemType::WebDownload));
    assert!(
        server
            .recorded()
            .iter()
            .any(|r| r.target == "/v1/api/torrents/mylist?offset=0&limit=100")
    );
    assert!(
        server
            .recorded()
            .iter()
            .any(|r| r.target == "/v1/api/torrents/mylist?offset=0&limit=50")
    );

    // Also test real byte-limit halving when body exceeds max_cloud_response_bytes without marker.
    let big_server = MockServer::start(|req| {
        if req.target.contains("limit=100") {
            let pad = "a".repeat(2048);
            return MockResponse::json(200, format!(r#"{{"success":true,"data":[{{"id":"{pad}"}}]}}"#));
        }
        MockResponse::json(200, r#"{"success":true,"data":[]}"#)
    })
    .await;
    let capped_tb = TorboxClient::with_base_url(plain_http(), &big_server.base_url)
        .with_max_cloud_response_bytes(1024);
    let _ = capped_tb.list_cloud_kind("key", "torrents", CloudLibraryItemType::Torrent).await.unwrap();
    assert!(big_server.recorded().iter().any(|r| r.target.contains("limit=50")));
}

#[tokio::test]
async fn premiumize_cache_check_directdl_and_folder_cloud_library() {
    let server = MockServer::start(|req| {
        if req.target == "/api/cache/check" {
            assert!(req.body.contains("items%5B%5D=magnet%3A"));
            return MockResponse::json(
                200,
                json!({
                    "status": "success",
                    "response": [true, false],
                    "filename": ["Movie.mkv", null],
                    "filesize": [123456, null]
                })
                .to_string(),
            );
        }
        if req.target == "/api/transfer/directdl" {
            return MockResponse::json(
                200,
                json!({
                    "status": "success",
                    "content": [{"path": "Show/Show.S01E01.mkv", "size": 777, "link": "https://pm.cdn/ep1.mkv"}]
                })
                .to_string(),
            );
        }
        if req.target == "/api/folder/list" {
            return MockResponse::json(
                200,
                json!({"status": "success", "content": [{"name": "EmptyFolder", "type": "folder"}]}).to_string(),
            );
        }
        if req.target == "/api/item/listall" {
            return MockResponse::json(
                200,
                json!({
                    "status": "success",
                    "files": [
                        {"id": "f1", "name": "Ep1.mkv", "path": "MyShow/Ep1.mkv", "size": 100, "mime_type": "video/x-matroska", "link": "https://pm/ep1"},
                        {"id": "f2", "name": "Ep2.mkv", "path": "MyShow/Ep2.mkv", "size": 200, "mime_type": "video/x-matroska"},
                        {"id": "r1", "name": "Root.mp4", "path": "Root.mp4", "size": 300, "mime_type": "video/mp4"}
                    ]
                })
                .to_string(),
            );
        }
        MockResponse::json(404, "{}")
    })
    .await;

    let pm = PremiumizeClient::with_base_url(plain_http(), &server.base_url, "cid");
    let cached = pm
        .check_cache("pmkey", &["hash1".to_owned(), "hash2".to_owned()])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cached.len(), 1);
    assert_eq!(cached["hash1"].size, Some(123456));

    let mut s = StreamItem::minimal("Addon", "addon:a");
    s.client_resolve = Some(StreamClientResolve {
        resolve_type: Some("debrid".to_owned()),
        service: Some("premiumize".to_owned()),
        info_hash: Some("hash1".to_owned()),
        is_cached: Some(true),
        season: Some(1),
        episode: Some(1),
        ..Default::default()
    });
    match pm.resolve_client_stream(&s, "pmkey", Some(1), Some(1)).await {
        DebridResolveResult::Success { url, video_size, .. } => {
            assert_eq!(url, "https://pm.cdn/ep1.mkv");
            assert_eq!(video_size, Some(777));
        }
        other => panic!("unexpected resolve result: {other:?}"),
    }

    let cloud = pm.list_cloud_items("pmkey").await.unwrap();
    assert_eq!(cloud.len(), 3); // EmptyFolder, MyShow (2 files), Root.mp4
    let show = cloud.iter().find(|i| i.id == "folder:MyShow").unwrap();
    assert_eq!(show.files.len(), 2);
    assert_eq!(show.size_bytes, Some(300));
    assert!(cloud.iter().any(|i| i.id == "folder:EmptyFolder"));
    assert!(cloud.iter().any(|i| i.id == "file:r1"));
}

#[tokio::test]
async fn real_debrid_hidden_and_finally_delete_cleanup_on_error() {
    assert!(!DebridProviders::REAL_DEBRID.visible_in_ui);
    assert!(DebridProviders::visible().iter().all(|p| p.id != REAL_DEBRID_ID));

    let info_calls = Arc::new(AtomicUsize::new(0));
    let ic = Arc::clone(&info_calls);
    let server = MockServer::start(move |req| {
        if req.method == "POST" && req.target == "/torrents/addMagnet" {
            return MockResponse::json(201, json!({"id": "rd42"}).to_string());
        }
        if req.method == "GET" && req.target == "/torrents/info/rd42" {
            let n = ic.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return MockResponse::json(
                    200,
                    json!({
                        "status": "waiting_files_selection",
                        "files": [{"id": 7, "path": "/Show/Show.S01E01.mkv", "bytes": 900}]
                    })
                    .to_string(),
                );
            }
            // Return downloaded with link, then unrestrict fails -> MUST still delete rd42!
            return MockResponse::json(
                200,
                json!({"status": "downloaded", "links": ["https://rd/link1"]}).to_string(),
            );
        }
        if req.method == "POST" && req.target == "/torrents/selectFiles/rd42" {
            return MockResponse::json(202, "");
        }
        if req.method == "POST" && req.target == "/unrestrict/link" {
            return MockResponse::json(500, json!({"error": "boom"}).to_string());
        }
        if req.method == "DELETE" && req.target == "/torrents/delete/rd42" {
            return MockResponse::json(204, "");
        }
        MockResponse::json(404, "{}")
    })
    .await;

    let rd = RealDebridClient::with_base_url(plain_http(), &server.base_url);
    let mut s = StreamItem::minimal("Addon", "addon:a");
    s.client_resolve = Some(StreamClientResolve {
        resolve_type: Some("debrid".to_owned()),
        service: Some("realdebrid".to_owned()),
        info_hash: Some("abc".to_owned()),
        is_cached: Some(true),
        season: Some(1),
        episode: Some(1),
        ..Default::default()
    });

    let res = rd.resolve_client_stream(&s, "rdkey", Some(1), Some(1)).await;
    assert_eq!(res, DebridResolveResult::Stale);
    assert!(
        server
            .recorded()
            .iter()
            .any(|r| r.method == "DELETE" && r.target == "/torrents/delete/rd42"),
        "Real-Debrid MUST execute DELETE /torrents/delete/rd42 in finally cleanup on error"
    );
}

#[test]
fn debrid_file_selectors_strict_single_or_null_and_preparer_budget() {
    let sel = RealDebridFileSelector;
    let ambiguous = vec![
        RealDebridTorrentFileDto {
            id: Some(1),
            path: Some("/pack/Show.S01E02.1080p.mkv".to_owned()),
            bytes: Some(100),
            selected: None,
        },
        RealDebridTorrentFileDto {
            id: Some(2),
            path: Some("/pack/Show.S01E02.720p.mkv".to_owned()),
            bytes: Some(80),
            selected: None,
        },
    ];
    let resolve = StreamClientResolve {
        season: Some(1),
        episode: Some(2),
        ..Default::default()
    };
    // Strict singleOrNull() rejects ambiguous multi-match instead of guessing largest!
    assert!(sel.select_file(&ambiguous, &resolve, Some(1), Some(2)).is_none());

    // Named file missing -> returns None (does NOT fall back to file_idx or largest).
    let named_resolve = StreamClientResolve {
        filename: Some("NonExistent.mkv".to_owned()),
        file_idx: Some(0),
        ..Default::default()
    };
    assert!(sel.select_file(&ambiguous, &named_resolve, None, None).is_none());

    // DirectDebridStreamPreparer sliding-window rate budget: 6/min, 30/hr.
    let preparer = DirectDebridStreamPreparer::new();
    let base = 10_000_000i64;
    for i in 0..6 {
        assert!(preparer.try_consume_budget_at(base + i * 1_000), "slot {i} should succeed");
    }
    assert!(!preparer.try_consume_budget_at(base + 10_000), "7th in same minute must block");

    // Advance by 66s increments so all 6 prior timestamps exit the 60s window;
    // total 30 allowed within 1 hour, 31st blocked.
    for batch in 1..5 {
        let t = base + batch * 66_000;
        for j in 0..6 {
            assert!(preparer.try_consume_budget_at(t + j * 100));
        }
    }
    assert!(!preparer.try_consume_budget_at(base + 10 * 66_000), "31st in same hour must block");
    // After 1h + 1s from base, first slot frees up.
    assert!(preparer.try_consume_budget_at(base + BACKGROUND_PREPARES_PER_HOUR_WINDOW_MS + 1_000));
}

#[test]
fn multibyte_utf8_strings_never_panic_across_streams_and_debrid() {
    // 1. debrid/selectors.rs
    let tb_files = vec![
        TorboxTorrentFileDto {
            id: Some(1),
            name: Some("日本語.mkv".to_owned()),
            short_name: None,
            absolute_path: None,
            mime_type: Some("語".to_owned()),
            size: Some(100),
        },
        TorboxTorrentFileDto {
            id: Some(2),
            name: Some("фильм.S01E01.mkv".to_owned()),
            short_name: None,
            absolute_path: None,
            mime_type: Some("абвг".to_owned()),
            size: Some(200),
        },
    ];
    let resolve_jp = StreamClientResolve {
        filename: Some("日本語.mkv".to_owned()),
        ..Default::default()
    };
    assert_eq!(
        TorboxFileSelector
            .select_file(&tb_files, &resolve_jp, None, None)
            .and_then(|f| f.id),
        Some(1)
    );
    let resolve_ru = StreamClientResolve {
        filename: Some("фильм.S01E01".to_owned()),
        ..Default::default()
    };
    assert_eq!(
        TorboxFileSelector
            .select_file(&tb_files, &resolve_ru, Some(1), Some(1))
            .and_then(|f| f.id),
        Some(2)
    );

    // 2. parsers/release_parser.rs
    let parsed_jp = StreamReleaseParser::parse("日本語.mkv");
    assert_eq!(parsed_jp.raw_title, "日本語.mkv");
    let parsed_ru = StreamReleaseParser::parse("фильм.S01E01.mkv");
    assert_eq!(parsed_ru.season, Some(1));
    assert_eq!(parsed_ru.episodes, vec![1]);

    // 3. models.rs
    let mut s = StreamItem::minimal("Addon", "addon:utf8");
    s.url = Some("日本語://track".to_owned());
    s.external_url = Some("фильм://watch".to_owned());
    let _ = s.playable_direct_url();
    let _ = s.external_open_url();
    let _ = s.torrent_magnet_uri();
    let _ = s.torrent_scheme_uri();
    let _ = s.p2p_info_hash();
    let _ = s.p2p_file_idx();
    s.url = Some("magnet:?xt=urn:btih:日本語".to_owned());
    assert_eq!(s.p2p_info_hash().as_deref(), Some("日本語"));

    // 4. autoplay.rs (non-ASCII external_open_url + >1024-byte UTF-8 candidate + ReDoS pattern)
    let mut ext = StreamItem::minimal("Addon", "addon:ext");
    ext.external_url = Some("日本語.mkv".to_owned());
    let req_first = AutoPlayRequest {
        mode: StreamAutoPlayMode::FirstStream,
        regex_pattern: "",
        source: StreamAutoPlaySource::AllSources,
        installed_addon_names: &HashSet::new(),
        selected_addons: &HashSet::new(),
        selected_plugins: &HashSet::new(),
        preferred_binge_group: None,
        prefer_binge_group_in_selection: false,
        binge_group_only: false,
        debrid_enabled: false,
        active_resolver_provider_id: None,
        p2p_enabled: false,
        usenet_supported: false,
        timeout: AutoPlayTimeout::Seconds(3),
        timeout_elapsed: false,
    };
    let _ = StreamAutoPlaySelector::evaluate(&[ext], &req_first);

    let mut long_utf8 = StreamItem::minimal("Addon", "addon:redos");
    long_utf8.name = Some("日".repeat(600));
    long_utf8.url = Some("https://cdn.example/video.mp4".to_owned());
    let req_redos = AutoPlayRequest {
        mode: StreamAutoPlayMode::RegexMatch,
        regex_pattern: "(a+)+$",
        ..req_first
    };
    let _ = StreamAutoPlaySelector::evaluate(&[long_utf8], &req_redos);

    // 5. debrid/mod.rs (non-ASCII tracker + source prefix via DebridResolveCache & build_magnet_uri)
    let mut tracker_stream = StreamItem::minimal("Addon", "addon:tr");
    tracker_stream.client_resolve = Some(StreamClientResolve {
        info_hash: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        sources: vec![
            "日本語tracker".to_owned(),
            "tracker:udp://фильм.example:6969".to_owned(),
            "DHT:ignored".to_owned(),
        ],
        ..Default::default()
    });
    assert!(DebridResolveCache::build_key("torbox", "k", &tracker_stream, None, None).is_some());
}

#[tokio::test]
async fn addon_refresh_single_flight_cancelled_leader_does_not_deadlock() {
    let jobs = Arc::new(AddonRefreshJobs::new());
    let manifest_url = "https://addon.example/manifest.json";
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();

    let jobs_leader = Arc::clone(&jobs);
    let leader = tokio::spawn(async move {
        jobs_leader
            .run_single_flight(manifest_url, || async move {
                let _ = started_tx.send(());
                tokio::time::sleep(Duration::from_secs(30)).await;
                Err(AppError::Network("should have been aborted".to_owned()))
            })
            .await
    });

    started_rx.await.unwrap();
    assert!(jobs.is_active(manifest_url));

    let jobs_waiter = Arc::clone(&jobs);
    let waiter = tokio::spawn(async move {
        jobs_waiter
            .run_single_flight(manifest_url, || async move {
                Err(AppError::Network("waiter should not become leader".to_owned()))
            })
            .await
    });

    tokio::time::sleep(Duration::from_millis(30)).await;
    leader.abort();
    let _ = leader.await;

    let waiter_res = tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("waiter must NOT deadlock when leader is cancelled")
        .unwrap();
    assert!(waiter_res.is_err(), "waiter should receive dropped error");
    assert!(!jobs.is_active(manifest_url), "active slot must be cleared on drop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn addon_event_dispatcher_caps_queue_cardinality_per_addon_and_drains() {
    let server = MockServer::start(|_req| {
        std::thread::sleep(Duration::from_millis(15));
        MockResponse::json(200, "{}")
    })
    .await;

    let consent = Arc::new(TrackingAddonConsent::new());
    let dispatcher = AddonEventDispatcher::new(plain_http(), consent);
    let urls: Vec<String> = (0..10)
        .map(|i| {
            let resource = if i % 2 == 0 { "player" } else { "library" };
            format!(
                "{}/myaddon/{resource}/movie/tt000{i}/action=start.json?seq={i}",
                server.base_url
            )
        })
        .collect();

    dispatcher.dispatch_urls(urls).unwrap();
    let count_immediately = dispatcher.active_queue_count();
    assert!(
        count_immediately <= 1,
        "expected <= 1 queue for 10 distinct event URLs of one addon, got {count_immediately}"
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        while dispatcher.active_queue_count() > 0 || server.recorded().len() < 10 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("dispatcher must drain all 10 events and remove idle queue entry");
    assert_eq!(server.recorded().len(), 10);
    assert_eq!(dispatcher.active_queue_count(), 0);
}

#[test]
fn tracking_addon_consent_persists_in_sqlite_and_clears_in_memory() {
    let tmp = TempDir::new("tracking_consent");
    let storage = Arc::new(
        AppStorage::open_with_key_provider(
            AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None),
            Arc::new(MemoryKeyProvider::new()),
        )
        .unwrap(),
    );
    let manifest_url = "https://tracker.example/manifest.json";

    let consent1 = TrackingAddonConsent::with_storage(Arc::clone(&storage));
    assert!(!consent1.has_consent(1, manifest_url));
    consent1.grant_consent(1, manifest_url);
    assert!(consent1.has_consent(1, manifest_url));

    // Reload from a fresh instance backed by the same SQLite DB.
    let consent2 = TrackingAddonConsent::with_storage(Arc::clone(&storage));
    assert!(consent2.has_consent(1, manifest_url));

    // clear_in_memory clears cache without deleting persisted SQLite row.
    consent2.clear_in_memory();
    assert!(consent2.has_consent(1, manifest_url));

    // Verify revoke persists across reload.
    consent2.revoke_consent(1, manifest_url);
    let consent3 = TrackingAddonConsent::with_storage(Arc::clone(&storage));
    assert!(!consent3.has_consent(1, manifest_url));
    // Re-grant and check clear_in_memory on non-storage instance drops memory state.
    let mem_only = TrackingAddonConsent::new();
    mem_only.grant_consent(1, manifest_url);
    assert!(mem_only.has_consent(1, manifest_url));
    mem_only.clear_in_memory();
    assert!(!mem_only.has_consent(1, manifest_url));
}

#[tokio::test]
async fn torbox_createtorrent_sanitizes_crlf_and_uses_random_boundary() {
    let injected = "magnet:?xt=urn:btih:abc\r\n--evil\r\nContent-Disposition: form-data; name=\"seed\"\r\n\r\n9";
    let (b1, body1) = nuvio_streams::debrid::torbox::build_createtorrent_multipart(injected)
        .expect("multipart body should build");
    let (b2, _) = nuvio_streams::debrid::torbox::build_createtorrent_multipart(injected)
        .expect("second multipart body should build");
    assert_ne!(b1, b2, "boundary must use random 128-bit hex");
    assert_eq!(b1.len(), "NuvioDebrid".len() + 32);
    // The magnet field value itself must contain zero embedded CR/LF characters.
    let magnet_part = body1
        .split("name=\"magnet\"\r\n\r\n")
        .nth(1)
        .and_then(|s| s.split("\r\n--").next())
        .unwrap();
    assert!(!magnet_part.contains('\r'));
    assert!(!magnet_part.contains('\n'));

    // Verify alias re-queries execute concurrently (2 x 150ms sleeps finish well under 280ms).
    let mut initial = HashMap::new();
    initial.insert(
        "canonical".to_owned(),
        LocalDebridCachedItem {
            name: Some("Show".to_owned()),
            size: Some(1),
        },
    );
    let requested = vec!["h1".to_owned(), "h2".to_owned()];
    let t0 = std::time::Instant::now();
    let resolved = resolve_torbox_alias_matches(initial, &requested, |h| async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let mut m = HashMap::new();
        m.insert(
            h,
            LocalDebridCachedItem {
                name: Some("Hit".to_owned()),
                size: Some(2),
            },
        );
        Some(m)
    })
    .await;
    let elapsed = t0.elapsed();
    assert!(resolved.contains_key("h1") && resolved.contains_key("h2"));
    assert!(
        elapsed < Duration::from_millis(280),
        "expected concurrent TorBox alias queries, took {elapsed:?}"
    );
}

#[tokio::test]
async fn premiumize_redeem_device_auth_redacts_and_truncates_error_body() {
    let raw_secret_body = format!(
        "token=SUPERSECRETTOKEN123 {}",
        "日".repeat(300)
    );
    let server = MockServer::start(move |req| {
        if req.target == "/token" {
            return MockResponse::json(500, raw_secret_body.clone());
        }
        MockResponse::json(404, "{}")
    })
    .await;

    let pm = PremiumizeClient::with_base_url(plain_http(), &server.base_url, "cid");
    match pm.redeem_device_auth("devcode").await.unwrap() {
        DebridDeviceTokenResult::Failed(Some(msg)) => {
            assert!(!msg.contains("SUPERSECRETTOKEN123"), "raw error must be redacted: {msg}");
            assert!(msg.chars().count() <= 200, "error must be truncated to <= 200 chars, got {}", msg.chars().count());
        }
        other => panic!("expected redacted Failed(Some(...)), got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_debrid_drop_guard_spawns_delete_when_cancelled_mid_resolve() {
    let (info_started_tx, info_started_rx) = tokio::sync::oneshot::channel::<()>();
    let info_started = Arc::new(Mutex::new(Some(info_started_tx)));
    let server = MockServer::start(move |req| {
        if req.method == "POST" && req.target == "/torrents/addMagnet" {
            return MockResponse::json(201, json!({"id": "rd-cancel-9"}).to_string());
        }
        if req.method == "GET" && req.target == "/torrents/info/rd-cancel-9" {
            if let Some(tx) = info_started.lock().unwrap().take() {
                let _ = tx.send(());
            }
            std::thread::sleep(Duration::from_millis(500));
            return MockResponse::json(200, json!({"status": "waiting_files_selection", "files": []}).to_string());
        }
        if req.method == "DELETE" && req.target == "/torrents/delete/rd-cancel-9" {
            return MockResponse::json(204, "");
        }
        MockResponse::json(404, "{}")
    })
    .await;

    let rd = RealDebridClient::with_base_url(plain_http(), &server.base_url);
    let mut s = StreamItem::minimal("Addon", "addon:a");
    s.client_resolve = Some(StreamClientResolve {
        resolve_type: Some("debrid".to_owned()),
        service: Some("realdebrid".to_owned()),
        info_hash: Some("abc".to_owned()),
        is_cached: Some(true),
        ..Default::default()
    });

    let task = tokio::spawn(async move {
        let _ = rd.resolve_client_stream(&s, "rdkey", None, None).await;
    });
    info_started_rx.await.unwrap();
    task.abort();
    let _ = task.await;

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if server
                .recorded()
                .iter()
                .any(|r| r.method == "DELETE" && r.target == "/torrents/delete/rd-cancel-9")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Drop guard MUST spawn DELETE /torrents/delete/rd-cancel-9 when cancelled mid-resolve");
}

#[tokio::test]
async fn torbox_uses_bearer_auth_and_scrubs_token_from_errors() {
    let secret = "TB_ULTRA_SECRET_KEY_889900";
    let server = MockServer::start(move |req| {
        if req.target == "/v1/api/user/me" {
            return MockResponse::json(200, r#"{"success":true,"data":{}}"#);
        }
        if req.target.starts_with("/v1/api/torrents/requestdl") {
            return MockResponse::json(
                200,
                format!(
                    r#"{{"success":false,"detail":"https://api.torbox.app/v1/api/torrents/requestdl?token={secret}&torrent_id=42"}}"#
                ),
            );
        }
        MockResponse::json(404, "{}")
    })
    .await;

    let tb = TorboxClient::with_base_url(plain_http(), &server.base_url);
    assert!(tb.validate_api_key(secret).await.unwrap());
    let me_req = server
        .recorded()
        .into_iter()
        .find(|r| r.target == "/v1/api/user/me")
        .unwrap();
    assert_eq!(
        me_req.headers.get("authorization").map(String::as_str),
        Some(format!("Bearer {secret}").as_str())
    );
    assert!(!me_req.target.contains("token="));

    let item = CloudLibraryItem {
        provider_id: "torbox".to_owned(),
        provider_name: "Torbox".to_owned(),
        id: "42".to_owned(),
        item_type: CloudLibraryItemType::Torrent,
        name: "Test".to_owned(),
        status: None,
        size_bytes: Some(100),
        progress_fraction: None,
        files: Vec::new(),
    };
    let file = CloudLibraryFile {
        id: Some("1".to_owned()),
        name: "movie.mkv".to_owned(),
        size_bytes: Some(100),
        mime_type: Some("video/x-matroska".to_owned()),
        playable: true,
        playback_url: None,
    };

    // Envelope detail URL with `token=` must be scrubbed before returning.
    match tb.request_cloud_download_link(secret, &item, &file).await {
        CloudLibraryPlaybackResult::Failed(Some(msg)) => {
            assert!(!msg.contains(secret), "secret leaked in detail error: {msg}");
            assert!(!msg.contains("token="), "raw token= leaked in detail error: {msg}");
        }
        other => panic!("expected scrubbed Failed(Some(_)), got {other:?}"),
    }

    // Network/reqwest error referencing requestdl URL must never expose raw secret token.
    let dead_tb = TorboxClient::with_base_url(plain_http(), "http://127.0.0.1:1");
    match dead_tb.request_cloud_download_link(secret, &item, &file).await {
        CloudLibraryPlaybackResult::Failed(Some(msg)) => {
            assert!(!msg.contains(secret), "secret leaked in network error: {msg}");
            assert!(!msg.contains("token="), "raw token= leaked in network error: {msg}");
        }
        other => panic!("expected scrubbed network Failed(Some(_)), got {other:?}"),
    }
}
