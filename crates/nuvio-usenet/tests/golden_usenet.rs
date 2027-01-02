//! Golden test suite for Phase 6 Track 6B (`crates/nuvio-usenet`).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nuvio_core::{AppPaths, AppStorage, MasterKeyProvider};
use nuvio_usenet::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TestKeyProvider([u8; 32]);

impl MasterKeyProvider for TestKeyProvider {
    fn get_key(&self) -> Result<Option<[u8; 32]>, nuvio_core::AppError> {
        Ok(Some(self.0))
    }

    fn set_key(&self, _key: &[u8; 32]) -> Result<(), nuvio_core::AppError> {
        Ok(())
    }

    fn delete_key(&self) -> Result<(), nuvio_core::AppError> {
        Ok(())
    }
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nuvio-usenet-test-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Clone)]
struct MockHttpResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    chunked_no_len: bool,
}

impl MockHttpResp {
    fn xml(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/xml".to_owned())],
            body: body.as_bytes().to_vec(),
            chunked_no_len: false,
        }
    }

    fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: body.as_bytes().to_vec(),
            chunked_no_len: false,
        }
    }
}

#[derive(Debug, Clone)]
struct RecordedHttpReq {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: String,
}

async fn spawn_http_mock<F>(handler: F) -> (u16, Arc<Mutex<Vec<RecordedHttpReq>>>)
where
    F: Fn(&RecordedHttpReq) -> MockHttpResp + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_bg = Arc::clone(&recorded);
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let recorded_conn = Arc::clone(&recorded_bg);
            let handler_conn = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let header_end = loop {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                let mut lines = head.split("\r\n");
                let req_line = lines.next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let target = parts.next().unwrap_or("").to_owned();
                let mut headers = HashMap::new();
                let mut content_len = 0usize;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        let lk = k.trim().to_ascii_lowercase();
                        let val = v.trim().to_owned();
                        if lk == "content-length" {
                            content_len = val.parse::<usize>().unwrap_or(0);
                        }
                        headers.insert(lk, val);
                    }
                }
                let mut body_bytes = buf[header_end..].to_vec();
                while body_bytes.len() < content_len {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    body_bytes.extend_from_slice(&tmp[..n]);
                }
                let req = RecordedHttpReq {
                    method,
                    target,
                    headers,
                    body: String::from_utf8_lossy(&body_bytes[..body_bytes.len().min(content_len)])
                        .into_owned(),
                };
                recorded_conn.lock().unwrap().push(req.clone());
                let resp = handler_conn(&req);
                let reason = match resp.status {
                    200 => "OK",
                    401 => "Unauthorized",
                    403 => "Forbidden",
                    429 => "Too Many Requests",
                    500 => "Internal Server Error",
                    503 => "Service Unavailable",
                    _ => "Response",
                };
                let mut out = format!("HTTP/1.1 {} {reason}\r\n", resp.status);
                for (k, v) in &resp.headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                if resp.chunked_no_len {
                    out.push_str("Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
                    let _ = stream.write_all(out.as_bytes()).await;
                    let chunk_head = format!("{:x}\r\n", resp.body.len());
                    let _ = stream.write_all(chunk_head.as_bytes()).await;
                    let _ = stream.write_all(&resp.body).await;
                    let _ = stream.write_all(b"\r\n0\r\n\r\n").await;
                } else {
                    out.push_str(&format!(
                        "Content-Length: {}\r\nConnection: close\r\n\r\n",
                        resp.body.len()
                    ));
                    let _ = stream.write_all(out.as_bytes()).await;
                    let _ = stream.write_all(&resp.body).await;
                }
                let _ = stream.flush().await;
            });
        }
    });
    (port, recorded)
}

fn test_indexer(port: u16, id: &str, api_key: &str) -> UsenetIndexer {
    UsenetIndexer {
        id: id.to_owned(),
        name: format!("Idx-{id}"),
        api_url: format!("http://127.0.0.1:{port}"),
        api_key: api_key.to_owned(),
        enabled: true,
        priority: 1,
        api_path: "/api".to_owned(),
        fetch_results_limit: None,
    }
}

fn sample_stream(url: &str, title: &str, servers: &[&str], size: i64, posted: i64) -> UsenetStreamItem {
    UsenetStreamItem {
        name: "Usenet".to_owned(),
        title: Some(title.to_owned()),
        nzb_url: Some(url.to_owned()),
        nzb_servers: servers.iter().map(|s| (*s).to_owned()).collect(),
        video_size: Some(size),
        published_at: Some(posted),
        ..UsenetStreamItem::default()
    }
}

// ---------- 1. Anti-XXE & 4 MiB Cap (`P0-13`) ----------

#[test]
fn anti_xxe_rejects_doctype_entity_billion_laughs_and_oversize_xml() {
    let xxe = br#"<?xml version="1.0"?>
<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<rss><channel><item><title>&xxe;</title></item></channel></rss>"#;
    assert!(matches!(
        parse_xml_anti_xxe(xxe),
        Err(NewznabError::ForbiddenXml(_))
    ));

    let standalone_entity = br#"<!ENTITY lol "lol"><rss><channel/></rss>"#;
    assert!(matches!(
        parse_xml_anti_xxe(standalone_entity),
        Err(NewznabError::ForbiddenXml(_))
    ));

    let undefined_ent = br#"<rss><channel><item><title>&secret;</title></item></channel></rss>"#;
    assert!(matches!(
        parse_xml_anti_xxe(undefined_ent),
        Err(NewznabError::ForbiddenXml(_))
    ));

    let billion_laughs = br#"<!DOCTYPE lolz [
<!ENTITY lol "lol">
<!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
]>
<rss><channel><item><title>&lol2;</title></item></channel></rss>"#;
    assert!(matches!(
        parse_xml_anti_xxe(billion_laughs),
        Err(NewznabError::ForbiddenXml(_))
    ));

    let oversized = vec![b'a'; MAX_XML_BYTES + 1];
    assert_eq!(
        parse_xml_anti_xxe(&oversized).unwrap_err(),
        NewznabError::PayloadTooLarge(MAX_XML_BYTES)
    );

    // Legitimate predefined & numeric XML entities still decode cleanly.
    let valid = br#"<rss><channel><item><title>A &amp; B &lt;4K&gt; &#39;C&#39; &#x21;</title></item></channel></rss>"#;
    let doc = parse_xml_anti_xxe(valid).unwrap();
    assert_eq!(doc.elements_named("title")[0].text, "A & B <4K> 'C' !");
}

#[tokio::test]
async fn newznab_http_rejects_oversize_chunked_and_xxe_payloads_and_redacts_key() {
    let secret_key = "SUPER_SECRET_INDEXER_KEY_99999";
    let (port, _) = spawn_http_mock(|req| {
        if req.target.contains("t=caps") {
            let mut huge = b"<caps>".to_vec();
            huge.resize(MAX_XML_BYTES + 128, b'x');
            MockHttpResp {
                status: 200,
                headers: vec![("Content-Type".to_owned(), "application/xml".to_owned())],
                body: huge,
                chunked_no_len: true,
            }
        } else {
            MockHttpResp::xml(
                200,
                r#"<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><rss/>"#,
            )
        }
    })
    .await;

    let idx = test_indexer(port, "idx-xxe", secret_key);
    let client = NewznabClient::new(
        Arc::new(MemoryNewznabStateStore::new()),
        true,
        Arc::new(|| "NuvioTest/1.0".to_owned()),
    )
    .unwrap();

    let err = client.capabilities(&idx, true).await.unwrap_err();
    assert_eq!(err, NewznabError::PayloadTooLarge(MAX_XML_BYTES));
    assert!(!err.to_string().contains(secret_key));

    let err_verify = client.verify(&idx).await.unwrap_err();
    assert!(!err_verify.to_string().contains(secret_key));

    // Also confirm explicit key scrubbing produces `{indexer-key:<id>}`.
    let scrubbed = idx.scrub_api_key(&format!("GET /api?apikey={secret_key}&t=caps"));
    assert_eq!(scrubbed, "GET /api?apikey={indexer-key:idx-xxe}&t=caps");
}

// ---------- 2. Newznab Caps 7d Cache, Pagination, Parallel Ep+Season 2h Cache, 429/Quota ----------

#[tokio::test]
async fn newznab_caps_cache_parallel_season_pack_pagination_and_cooldowns() {
    let caps_hits = Arc::new(AtomicUsize::new(0));
    let ep_hits = Arc::new(AtomicUsize::new(0));
    let season_hits = Arc::new(AtomicUsize::new(0));
    let caps_hits_s = Arc::clone(&caps_hits);
    let ep_hits_s = Arc::clone(&ep_hits);
    let season_hits_s = Arc::clone(&season_hits);
    let mode = Arc::new(Mutex::new("ok"));
    let mode_s = Arc::clone(&mode);

    let (port, _) = spawn_http_mock(move |req| {
        let current_mode = *mode_s.lock().unwrap();
        if current_mode == "429" {
            return MockHttpResp {
                status: 429,
                headers: vec![("Retry-After".to_owned(), "120".to_owned())],
                body: Vec::new(),
                chunked_no_len: false,
            };
        }
        if current_mode == "quota_hdr" {
            return MockHttpResp {
                status: 200,
                headers: vec![
                    ("Content-Type".to_owned(), "application/xml".to_owned()),
                    ("X-RateLimit-Daily-Remaining".to_owned(), "0".to_owned()),
                ],
                body: br#"<caps><limits max="2"/><search available="yes"/><searching><movie-search available="yes" supportedParams="imdbid,q"/><tv-search available="yes" supportedParams="imdbid,tvdbid,season,ep"/></searching></caps>"#.to_vec(),
                chunked_no_len: false,
            };
        }
        if req.target.contains("t=caps") {
            caps_hits_s.fetch_add(1, Ordering::SeqCst);
            return MockHttpResp::xml(
                200,
                r#"<caps><limits max="2"/><search available="yes"/><searching><movie-search available="yes" supportedParams="imdbid,q"/><tv-search available="yes" supportedParams="imdbid,tvdbid,season,ep"/></searching></caps>"#,
            );
        }
        if req.target.contains("t=tvsearch") && req.target.contains("ep=2") {
            ep_hits_s.fetch_add(1, Ordering::SeqCst);
            if req.target.contains("offset=0") {
                return MockHttpResp::xml(
                    200,
                    r#"<rss><channel>
                        <newznab:response offset="0" total="3"/>
                        <item>
                            <title>Example.Show.S01E02.1080p.WEB-DL-FLUX</title>
                            <enclosure url="/get?id=101" length="1500000000" type="application/x-nzb"/>
                            <pubDate>Fri, 25 Dec 2026 12:00:00 GMT</pubDate>
                            <newznab:attr name="size" value="1500000000"/>
                        </item>
                        <item>
                            <title>Example.Show.S01E02.2160p.WEB-DL-NTb</title>
                            <enclosure url="/get?id=102" length="3500000000" type="application/x-nzb"/>
                            <newznab:attr name="size" value="3500000000"/>
                        </item>
                    </channel></rss>"#,
                );
            }
            return MockHttpResp::xml(
                200,
                r#"<rss><channel>
                    <newznab:response offset="2" total="3"/>
                    <item>
                        <title>Example.Show.S01E02.720p.HDTV-LOL</title>
                        <enclosure url="/get?id=103" length="800000000" type="application/x-nzb"/>
                    </item>
                </channel></rss>"#,
            );
        }
        if req.target.contains("t=tvsearch") && !req.target.contains("ep=") {
            season_hits_s.fetch_add(1, Ordering::SeqCst);
            return MockHttpResp::xml(
                200,
                r#"<rss><channel>
                    <newznab:response offset="0" total="2"/>
                    <item>
                        <title>Example.Show.S01.1080p.BluRay.x265-NTb</title>
                        <enclosure url="/get?id=pack1" length="20000000000" type="application/x-nzb"/>
                    </item>
                    <item>
                        <title>Example.Show.S02.1080p.BluRay.x265-NTb</title>
                        <enclosure url="/get?id=pack2" length="20000000000" type="application/x-nzb"/>
                    </item>
                </channel></rss>"#,
            );
        }
        MockHttpResp::xml(200, r#"<rss><channel/></rss>"#)
    })
    .await;

    let clock_ms = Arc::new(Mutex::new(1_766_664_000_000i64));
    let clock_c = Arc::clone(&clock_ms);
    let client = NewznabClient::with_clock(
        Arc::new(MemoryNewznabStateStore::new()),
        true,
        Arc::new(|| "NuvioTest/1.0".to_owned()),
        Arc::new(move || *clock_c.lock().unwrap()),
    )
    .unwrap();
    let idx = test_indexer(port, "idx1", "api-key-12345");

    // 7d caps cache hit.
    let caps1 = client.capabilities(&idx, false).await.unwrap();
    let caps2 = client.capabilities(&idx, false).await.unwrap();
    assert_eq!(caps1, caps2);
    assert_eq!(caps_hits.load(Ordering::SeqCst), 1);

    // Advance past 7d -> refreshes caps.
    *clock_ms.lock().unwrap() += CAPS_TTL_MS + 1;
    let _ = client.capabilities(&idx, false).await.unwrap();
    assert_eq!(caps_hits.load(Ordering::SeqCst), 2);

    // Parallel episode + season-pack search with pagination.
    let req = UsenetSearchRequest {
        imdb_id: Some("tt1234567".to_owned()),
        title: Some("Example Show".to_owned()),
        season: Some(1),
        episode: Some(2),
        series: true,
        ..UsenetSearchRequest::default()
    };
    let merged = client.search(&idx, &req, &caps1, 10).await.unwrap();
    assert_eq!(merged.len(), 4); // 3 episode pages + 1 matching S01 pack (S02 filtered out)
    assert_eq!(season_hits.load(Ordering::SeqCst), 1);
    assert!(merged.iter().any(|r| r.nzb_url.ends_with("/get?id=pack1")));
    assert!(!merged.iter().any(|r| r.nzb_url.ends_with("/get?id=pack2")));

    // Second search within 2h reuses season cache without re-fetching season pack.
    let _ = client.search(&idx, &req, &caps1, 10).await.unwrap();
    assert_eq!(season_hits.load(Ordering::SeqCst), 1);
    assert_eq!(ep_hits.load(Ordering::SeqCst), 4); // 2 pages x 2 searches

    // Advance past 2h -> season cache expires.
    *clock_ms.lock().unwrap() += SEASON_TTL_MS + 1;
    let _ = client.search(&idx, &req, &caps1, 10).await.unwrap();
    assert_eq!(season_hits.load(Ordering::SeqCst), 2);

    // HTTP 429 with Retry-After=120 opens cooldown.
    *mode.lock().unwrap() = "429";
    let err = client.capabilities(&idx, true).await.unwrap_err();
    assert!(matches!(err, NewznabError::Cooldown { .. }));
    let status = client.status(&idx);
    let now = *clock_ms.lock().unwrap();
    assert_eq!(status.blocked_until, now + 120_000);

    // Subsequent non-live request skips network while cooldown active; verify ignores cooldown.
    let caps_before = caps_hits.load(Ordering::SeqCst);
    *mode.lock().unwrap() = "ok";
    *clock_ms.lock().unwrap() = now + 10_000;
    let cooldown_err = client
        .search(
            &idx,
            &UsenetSearchRequest {
                imdb_id: Some("tt9999999".to_owned()),
                title: Some("Blocked Show".to_owned()),
                season: Some(1),
                episode: Some(1),
                series: true,
                ..Default::default()
            },
            &caps1,
            10,
        )
        .await
        .unwrap_err();
    assert!(matches!(cooldown_err, NewznabError::Cooldown { .. }));
    assert_eq!(caps_hits.load(Ordering::SeqCst), caps_before);
    let err2 = client.verify(&idx).await;
    assert!(err2.is_ok()); // verify ignores cooldown
    assert_eq!(caps_hits.load(Ordering::SeqCst), caps_before + 1);

    // X-RateLimit-Daily-Remaining: 0 opens 15m cooldown.
    let idx2 = test_indexer(port, "idx2", "api-key-67890");
    *mode.lock().unwrap() = "quota_hdr";
    let _ = client.capabilities(&idx2, true).await.unwrap();
    assert_eq!(client.status(&idx2).api_hits_left, Some(0));
    assert!(client.status(&idx2).blocked_until >= *clock_ms.lock().unwrap() + EXHAUSTED_MS);
}

// ---------- 3. Linear-Time Regex Ranker (256-char cap, 80 rules, 6 presets, ReDoS safety) ----------

#[test]
fn ranker_enforces_pattern_and_rule_caps_and_linear_time_safety() {
    assert!(!is_valid_ranking_pattern(""));
    assert!(!is_valid_ranking_pattern(&"a".repeat(MAX_PATTERN_LEN + 1)));
    assert!(is_valid_ranking_pattern(&"a".repeat(MAX_PATTERN_LEN)));
    // Lookaround and backreferences rejected by Rust linear-time regex crate.
    assert!(!is_valid_ranking_pattern("(?=foo)bar"));
    assert!(!is_valid_ranking_pattern(r"(foo)\1"));

    // Classic catastrophic backtracking regex finishes linearly (< 100ms).
    let start = Instant::now();
    let engine = StreamRankingEngine::compile(StreamRankingProfile {
        version: 1,
        name: "ReDoS".to_owned(),
        tiers: Vec::new(),
        sort: vec![StreamRankingSort {
            key: StreamRankingKey::Score,
            descending: true,
        }],
        preferred_languages: Vec::new(),
        preferred_movie_size_gb: 0.0,
        preferred_episode_size_gb: 0.0,
        top_per_bucket: 0,
        rules: vec![StreamRankingRule {
            name: "Evil".to_owned(),
            enabled: true,
            action: StreamRankingAction::Boost,
            score: 10,
            match_any: false,
            conditions: vec![StreamRankingCondition {
                field: StreamRankingField::Title,
                operator: StreamRankingOperator::Matches,
                value: "^(a+)+$".to_owned(),
            }],
            minimum_remaining: 0,
        }],
    })
    .unwrap();
    let evil_title = format!("{}!", "a".repeat(200));
    let _ = engine.rank(
        vec![StreamRankingCandidate {
            value: 1,
            facts: StreamRankingFacts::parse(&evil_title),
            key: "k".to_owned(),
            reliability: 1,
            indexer_order: 0,
        }],
        0,
    );
    assert!(start.elapsed() < Duration::from_millis(250));

    // Enforces 80-rule cap.
    let rule = StreamRankingRule {
        name: "r".to_owned(),
        enabled: true,
        action: StreamRankingAction::Boost,
        score: 1,
        match_any: false,
        conditions: vec![StreamRankingCondition {
            field: StreamRankingField::Title,
            operator: StreamRankingOperator::Contains,
            value: "1080p".to_owned(),
        }],
        minimum_remaining: 0,
    };
    let mut profile = StreamRankingPresets::profile(StreamRankingPreset::Balanced);
    profile.rules = vec![rule; MAX_RULES + 1];
    assert!(StreamRankingEngine::compile(profile.clone()).is_err());
    profile.rules.pop();
    assert!(StreamRankingEngine::compile(profile).is_ok());
}

#[test]
fn ranker_all_six_presets_rank_realistic_releases() {
    let make = |id: &'static str, title: &str, gb: f64| StreamRankingCandidate {
        value: id,
        facts: {
            let mut f = StreamRankingFacts::parse(title);
            f.size_bytes = Some((gb * GIB) as i64);
            f.media_type = "movie".to_owned();
            f
        },
        key: id.to_owned(),
        reliability: 1,
        indexer_order: 0,
    };

    let candidates = vec![
        make("remux4k", "Dune.2024.2160p.UHD.BluRay.REMUX.DV.HDR.TrueHD.Atmos-FraMeSToR", 65.0),
        make("web1080", "Dune.2024.1080p.WEB-DL.DDP5.1.H.264-FLUX", 6.0),
        make("web4k", "Dune.2024.2160p.WEB-DL.DV.HDR10.HEVC-NTb", 18.0),
        make("yts", "Dune.2024.1080p.BluRay.x264-YTS", 1.8),
        make("upscale", "Dune.2024.2160p.AI.Upscale.BluRay.HEVC-NoName", 15.0),
        make("hdr1080", "Dune.2024.1080p.WEB-DL.HDR.HEVC-CMRG", 9.0),
        make("br1080", "Dune.2024.1080p.BluRay.x264.AAC-CtrlHD", 10.0),
    ];

    // Original returns None (no ranking profile).
    assert!(StreamRankingSettings {
        preset: StreamRankingPreset::Original,
        ..Default::default()
    }
    .profile()
    .is_none());

    // BestQuality puts 4K remux leading group first and drops compressed/upscale (5 remain >= minimumRemaining=5).
    let best = StreamRankingEngine::compile(StreamRankingPresets::profile(StreamRankingPreset::BestQuality)).unwrap();
    let best_out = best.rank(candidates.clone(), 0);
    assert_eq!(best_out[0].candidate.value, "remux4k");
    assert!(!best_out.iter().any(|r| r.candidate.value == "yts"));
    assert!(!best_out.iter().any(|r| r.candidate.value == "upscale"));

    // Balanced prefers <= 30 GB over 65 GB remux.
    let balanced = StreamRankingEngine::compile(StreamRankingPresets::profile(StreamRankingPreset::Balanced)).unwrap();
    let bal_out = balanced.rank(candidates.clone(), 0);
    assert_eq!(bal_out[0].candidate.value, "web4k");

    // SmallerFiles prefers <= 12 GB 1080p WEB-DL and boosts HEVC (+30) over AVC.
    let smaller = StreamRankingEngine::compile(StreamRankingPresets::profile(StreamRankingPreset::SmallerFiles)).unwrap();
    let sm_out = smaller.rank(candidates.clone(), 0);
    assert_eq!(sm_out[0].candidate.value, "hdr1080");
    assert_eq!(sm_out[1].candidate.value, "web1080");

    // HdSdr boosts 1080p SDR/NO_HDR_LABEL + AVC + AAC/DDP over HDR 1080p and 4K.
    let hdsdr = StreamRankingEngine::compile(StreamRankingPresets::profile(StreamRankingPreset::HdSdr)).unwrap();
    let hd_out = hdsdr.rank(candidates.clone(), 0);
    assert!(matches!(hd_out[0].candidate.value, "web1080" | "br1080"));
    assert!(
        hd_out.iter().position(|r| r.candidate.value == "web1080").unwrap()
            < hd_out.iter().position(|r| r.candidate.value == "hdr1080").unwrap()
    );

    // Custom requires profile; fails validation when null.
    assert!(StreamRankingSettings {
        preset: StreamRankingPreset::Custom,
        custom: None,
        preferred_language: String::new(),
    }
    .validate()
    .is_err());
    let custom = StreamRankingProfile {
        version: 1,
        name: "Prefer NTb".to_owned(),
        tiers: Vec::new(),
        sort: vec![StreamRankingSort {
            key: StreamRankingKey::Score,
            descending: true,
        }],
        preferred_languages: Vec::new(),
        preferred_movie_size_gb: 0.0,
        preferred_episode_size_gb: 0.0,
        top_per_bucket: 0,
        rules: vec![StreamRankingRule {
            name: "NTb".to_owned(),
            enabled: true,
            action: StreamRankingAction::Boost,
            score: 500,
            match_any: false,
            conditions: vec![StreamRankingCondition {
                field: StreamRankingField::Group,
                operator: StreamRankingOperator::Is,
                value: "NTb".to_owned(),
            }],
            minimum_remaining: 0,
        }],
    };
    let custom_settings = StreamRankingSettings {
        preset: StreamRankingPreset::Custom,
        custom: Some(custom),
        preferred_language: String::new(),
    };
    custom_settings.validate().unwrap();
    let custom_out = StreamRankingEngine::compile(custom_settings.profile().unwrap())
        .unwrap()
        .rank(candidates, 0);
    assert_eq!(custom_out[0].candidate.value, "web4k");
}

// ---------- 4. UsenetFallback (60s/30s/120s) & UnplayableReleases (2000 cap, 30d, 14d, sibling) ----------

#[tokio::test]
async fn fallback_state_machine_enforces_budgets_provider_and_engine_scopes() {
    let s1 = sample_stream("http://idx/1.nzb", "Show.S01E01.1", &["nntps://a:563/10?priority=1"], 100, 1000);
    let s2 = sample_stream("http://idx/2.nzb", "Show.S01E01.2", &["nntps://a:563/10?priority=1"], 100, 1000);
    let s3 = sample_stream("http://idx/3.nzb", "Show.S01E01.3", &["nntps://b:563/10?priority=1"], 100, 1000);
    let non_usenet = UsenetStreamItem {
        name: "Direct".to_owned(),
        url: Some("https://cdn.example.com/v.mp4".to_owned()),
        ..UsenetStreamItem::default()
    };
    let list = vec![s1.clone(), non_usenet, s2.clone(), s3.clone()];

    let mut fb = UsenetFallback::new(s1.clone(), &list, 5, true, Arc::new(|_| false));
    assert_eq!(fb.current_allowance_ms(), FALLBACK_FIRST_ALLOWANCE_MS);
    assert_eq!(fb.next_candidate().unwrap().nzb_url.as_deref(), Some("http://idx/2.nzb"));
    assert_eq!(fb.current_allowance_ms(), FALLBACK_NEXT_ALLOWANCE_MS);

    // Provider failure skips s2's provider group (none left after s2 except s3 with diff server).
    let mut fb_prov = UsenetFallback::new(s1.clone(), &list, 5, true, Arc::new(|_| false));
    fb_prov.record_failure(
        &s1,
        UsenetPreparationError::from_response(503, "down", Some("provider"), None),
    );
    assert_eq!(fb_prov.next_candidate().unwrap().nzb_url.as_deref(), Some("http://idx/3.nzb"));
    assert!(fb_prov.next_candidate().is_none());

    // Engine failure (`configuration`) aborts immediately.
    let mut fb_eng = UsenetFallback::new(s1.clone(), &list, 5, true, Arc::new(|_| false));
    fb_eng.record_failure(
        &s1,
        UsenetPreparationError::from_response(500, "bad cfg", Some("configuration"), None),
    );
    assert!(!fb_eng.can_advance());
    assert!(fb_eng.next_candidate().is_none());

    // Accelerated budget timeout triggers cleanly.
    let mut fb_short = UsenetFallback::with_budgets(
        s1.clone(),
        &list,
        5,
        true,
        FallbackBudgets {
            total_ms: 80,
            first_allowance_ms: 30,
            next_allowance_ms: 30,
        },
        Arc::new(|_| false),
    );
    let err = fb_short
        .prepare_candidate(&s1, || async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok::<_, UsenetPreparationError>(())
        })
        .await
        .unwrap_err();
    assert_eq!(err.message, "Took too long to open");

    // Handoff LRU cap = 4.
    let handoff = UsenetFallbackHandoff::new();
    for i in 0..5 {
        let h_fb = UsenetFallback::new(s1.clone(), &list, 5, true, Arc::new(|_| false));
        handoff.put(&format!("http://127.0.0.1:9999/stream/{i}"), h_fb);
    }
    assert!(handoff.take("http://127.0.0.1:9999/stream/0").is_none());
    assert!(handoff.take("http://127.0.0.1:9999/stream/4").is_some());
}

#[test]
fn unplayable_releases_enforces_cap_ttls_blank_sibling_and_sqlite_roundtrip() {
    let dir = temp_dir("unplayable");
    let paths = AppPaths::from_roots(dir.join("data"), dir.join("cache"), None);
    let storage = Arc::new(AppStorage::open_with_key_provider(
        paths,
        Arc::new(TestKeyProvider([3u8; 32])),
    )
    .unwrap());
    let now = Arc::new(Mutex::new(1_766_664_000_000i64));
    let now_c = Arc::clone(&now);
    let store = Arc::new(SqliteUnplayableStore::new(Arc::clone(&storage)));
    let cache = UnplayableReleases::with_clock(store.clone(), Arc::new(move || *now_c.lock().unwrap()));

    let base_time = *now.lock().unwrap();
    let ep1 = sample_stream(
        "http://idx/ep1.nzb",
        "My.Show.S01E01.Pilot.1080p.WEB-DL-FLUX",
        &["nntps://user:pw1@news.example.com:563/20?priority=1"],
        1_500_000_000,
        base_time,
    );
    let ep2 = sample_stream(
        "http://idx/ep2.nzb",
        "My.Show.S01E02.Second.1080p.WEB-DL-FLUX",
        &["nntps://otheruser:pw2@news.example.com:563/5?priority=3"],
        1_600_000_000,
        base_time + 7 * 24 * 3_600 * 1_000,
    );

    assert!(cache.record_stream(&ep1, UsenetFailureCode::MissingArticle).unwrap());
    assert!(cache.contains_stream(&ep1));
    // Different credentials/conns/priority on same host:port still match!
    assert!(cache.contains_stream(&UsenetStreamItem {
        nzb_servers: ep2.nzb_servers.clone(),
        ..ep1.clone()
    }));
    // Sibling ep2 sees ep1's failure within the 8d*1 + 2d window.
    let sib = cache.sibling_for_stream(&ep2).unwrap();
    assert_eq!(sib.episode, 1);
    assert!(sib.failed);
    assert!(!sib.blank);

    // Reload from SQLite confirms durability.
    let reloaded = UnplayableReleases::with_clock(store, Arc::new({
        let n = Arc::clone(&now);
        move || *n.lock().unwrap()
    }));
    assert!(reloaded.contains_stream(&ep1));

    // Expire after 30d.
    *now.lock().unwrap() = base_time + FAILURE_RETENTION_MS + 1;
    assert!(!reloaded.contains_stream(&ep1));

    // Played TTL = 14d + 24h throttle.
    assert!(reloaded.record_stream_played(&ep1).unwrap());
    assert!(reloaded.played_stream(&ep1));
    assert!(!reloaded.record_stream_played(&ep1).unwrap()); // throttled within 24h
    *now.lock().unwrap() += PLAYED_RETENTION_MS + 1;
    assert!(!reloaded.played_stream(&ep1));

    // Blank-content ignores provider mismatch.
    let mem = UnplayableReleases::in_memory();
    mem.record_stream(&ep1, UsenetFailureCode::BlankContent).unwrap();
    assert!(mem.contains(
        Some("http://idx/ep1.nzb"),
        None,
        None,
        &["nntps://different.host:563/10?priority=1".to_owned()],
        None,
    ));

    // Cap at 2000 entries.
    for i in 0..(MAX_UNPLAYABLE_ENTRIES + 50) {
        mem.record(
            Some(&format!("http://idx/item-{i}.nzb")),
            None,
            None,
            &["nntps://news.example.com:563/10?priority=1".to_owned()],
            UsenetFailureCode::InvalidArticle,
            None,
        )
        .unwrap();
    }
    assert!(mem.len() <= MAX_UNPLAYABLE_ENTRIES);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------- 5. Loopback Sidecar HTTP IPC v1 + All 8 Failure Codes + Real Child Stdin-EOF Reap ----------

#[tokio::test]
async fn sidecar_http_contract_all_eight_failure_codes_and_bearer_auth() {
    let token = generate_bearer_token();
    assert_eq!(token.len(), 64);
    let expected_auth = format!("Bearer {token}");
    let expected_auth_srv = expected_auth.clone();
    let session_id = "a".repeat(48);
    let session_id_srv = session_id.clone();
    let failure_idx = Arc::new(AtomicUsize::new(0));
    let failure_idx_srv = Arc::clone(&failure_idx);

    let (port, recorded) = spawn_http_mock(move |req| {
        let auth = req.headers.get("authorization").map(String::as_str);
        if auth != Some(expected_auth_srv.as_str()) {
            return MockHttpResp::json(401, r#"{"error":"unauthorized"}"#);
        }
        match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/health") => MockHttpResp::json(200, r#"{"ok":true,"version":"0.1.45"}"#),
            ("POST", "/sessions") if req.body.contains("fail-mode") => {
                let i = failure_idx_srv.fetch_add(1, Ordering::SeqCst);
                let code = UsenetFailureCode::ALL[i];
                MockHttpResp {
                    status: 502,
                    headers: vec![
                        ("X-Usenet-Failure".to_owned(), code.as_str().to_owned()),
                        ("X-Usenet-Providers".to_owned(), format!("prov-stats-{i}")),
                    ],
                    body: format!("simulated {}", code.as_str()).into_bytes(),
                    chunked_no_len: false,
                }
            }
            ("POST", "/sessions") => MockHttpResp {
                status: 200,
                headers: vec![
                    ("Content-Type".to_owned(), "application/json".to_owned()),
                    ("X-Usenet-Providers".to_owned(), "ok-stats".to_owned()),
                ],
                body: format!(
                    r#"{{"id":"{session_id_srv}","path":"/stream/{session_id_srv}/BDMV/STREAM/00001.m2ts","filename":"00001.m2ts","size":4294967296,"subtitles":[{{"id":"0","filename":"eng sub.srt","lang":"eng"}}],"startup":{{"nzbCache":{{"lookup":"miss"}}}}}}"#
                )
                .into_bytes(),
                chunked_no_len: false,
            },
            ("GET", target) if target == format!("/sessions/{session_id_srv}/diagnostics") => {
                MockHttpResp::json(200, r#"{"marksMs":{"open":42}}"#)
            }
            ("DELETE", target) if target == format!("/sessions/{session_id_srv}") => {
                MockHttpResp::json(200, r#"{"closed":true}"#)
            }
            _ => MockHttpResp::json(404, "{}"),
        }
    })
    .await;

    let client = SidecarHttpClient::new(port, token.clone()).unwrap();
    let health = client.health().await.unwrap();
    assert_eq!(health["ok"], true);

    // Wrong token rejected cleanly.
    let bad_client = SidecarHttpClient::new(port, "wrong-token").unwrap();
    assert!(bad_client.health().await.is_err());

    let mut headers = BTreeMap::new();
    headers.insert("User-Agent".to_owned(), "NuvioTest/1.0".to_owned());
    let req = OpenSessionRequest {
        keep_session_id: String::new(),
        cache_scope: "unscoped".to_owned(),
        legacy_cache_scope: "1".to_owned(),
        nzb_url: "https://idx.example/get?id=1".to_owned(),
        servers: vec!["nntps://u:p@news.example.com:563/10?priority=1".to_owned()],
        file_idx: Some(0),
        file_must_include: None,
        season: None,
        episode: None,
        headers,
        config: SessionEngineConfig::from(&UsenetConfiguration::default()),
    };

    let resp = client.open_session(&req).await.unwrap();
    assert_eq!(resp.id, session_id);
    assert_eq!(resp.providers_header.as_deref(), Some("ok-stats"));
    let resolved = client.resolve_stream_item(&UsenetStreamItem::default(), &resp).unwrap();
    let stream_url = resolved.url.unwrap();
    assert!(stream_url.ends_with("/BDMV/STREAM/00001.m2ts"));
    assert!(!stream_url.contains("token="));
    assert_eq!(resolved.request_headers, vec![("Authorization".to_owned(), expected_auth)]);
    assert!(resolved.external_subtitles[0].url.ends_with("/eng%20sub.srt"));

    let diag = client.session_diagnostics(&session_id).await.unwrap();
    assert_eq!(diag["marksMs"]["open"], 42);
    client.delete_session(&session_id).await.unwrap();

    // Verify all 8 `X-Usenet-Failure` codes and scopes + `X-Usenet-Providers`.
    let fail_req = OpenSessionRequest {
        nzb_url: "https://idx.example/fail-mode".to_owned(),
        ..req
    };
    for (i, expected_code) in UsenetFailureCode::ALL.into_iter().enumerate() {
        let err = client.open_session(&fail_req).await.unwrap_err();
        assert_eq!(err.failure, Some(expected_code));
        assert_eq!(err.scope, expected_code.scope());
        assert_eq!(err.providers_report.as_deref(), Some(format!("prov-stats-{i}").as_str()));
    }

    // Confirm no request ever sent `?token=` query parameter.
    for r in recorded.lock().unwrap().iter() {
        assert!(!r.target.contains("token="));
    }

    // Redaction check for stderr lines.
    let scrubbed = redact_sidecar_line(
        &format!("err token={token} nntps://alice:s3cr3tPass@news.example.com:563/20"),
        &token,
        &["s3cr3tPass".to_owned()],
    );
    assert!(!scrubbed.contains(&token));
    assert!(!scrubbed.contains("s3cr3tPass"));
}

#[tokio::test]
async fn sidecar_child_process_stdin_bootstrap_and_idle_reaper() {
    let (mock_port, _) = spawn_http_mock(|req| match (req.method.as_str(), req.target.as_str()) {
        ("GET", "/health") => MockHttpResp::json(200, r#"{"ok":true}"#),
        _ => MockHttpResp::json(200, "{}"),
    })
    .await;

    let cache_dir = temp_dir("sidecar-cache");
    let proc_cfg = if cfg!(target_os = "windows") {
        let script = format!(
            "$line = [Console]::In.ReadLine(); \
             [Console]::Error.WriteLine('leak nntps://bob:mySecretPw@news.example.com:563/10'); \
             [Console]::Out.WriteLine('{{\"protocol\":1,\"port\":{mock_port},\"version\":\"test-1\"}}'); \
             [Console]::Out.Flush(); \
             while ($null -ne [Console]::In.ReadLine()) {{ }}"
        );
        SidecarProcessConfig {
            binary_path: PathBuf::from("powershell.exe"),
            args: vec!["-NoProfile".to_owned(), "-Command".to_owned(), script],
            nzb_cache_dir: cache_dir.clone(),
            startup_timeout: Duration::from_secs(10),
        }
    } else {
        let script = format!(
            "IFS= read -r line; \
             echo 'leak nntps://bob:mySecretPw@news.example.com:563/10' >&2; \
             printf '{{\"protocol\":1,\"port\":{mock_port},\"version\":\"test-1\"}}\\n'; \
             while IFS= read -r _; do :; done"
        );
        SidecarProcessConfig {
            binary_path: PathBuf::from("/bin/sh"),
            args: vec!["-c".to_owned(), script],
            nzb_cache_dir: cache_dir.clone(),
            startup_timeout: Duration::from_secs(10),
        }
    };

    let sidecar = UsenetSidecar::with_idle_timeouts(
        proc_cfg,
        Arc::new(UsenetConfiguration::default),
        Duration::from_millis(80),
        Duration::from_millis(120),
    );
    sidecar
        .prewarm_for_sources(
            vec!["nntps://bob:mySecretPw@news.example.com:563/10?priority=1".to_owned()],
            vec!["mySecretPw".to_owned()],
        )
        .await
        .unwrap();
    assert!(sidecar.is_running().await);
    assert_eq!(sidecar.current_port().await, Some(mock_port));

    // Wait for idle auto-terminate reaper to close stdin and reap child cleanly.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!sidecar.is_running().await);

    // Verify `SidecarPackInstaller` enforces pack name and reports absent cleanly.
    let installer = SidecarPackInstaller::new(&cache_dir);
    assert!(installer.installed("0.1.0", "nuvio-usenet.exe", None).unwrap().is_none());

    // Verify Debug impls redact Bearer token.
    let secret_tok = "super_secret_bearer_token_0123456789";
    let boot = SidecarBootstrap::new(
        secret_tok.to_owned(),
        &cache_dir,
        UsenetMemoryProfile::Balanced,
        Vec::new(),
    );
    assert!(!format!("{boot:?}").contains(secret_tok));
    let client_dbg = format!("{:?}", SidecarHttpClient::new(mock_port, secret_tok).unwrap());
    assert!(!client_dbg.contains(secret_tok));

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[tokio::test]
async fn sidecar_open_session_releases_lock_during_http_and_supports_set_binary_path() {
    let session_id = "b".repeat(48);
    let session_id_srv = session_id.clone();
    let entered = Arc::new(tokio::sync::Notify::new());
    let entered_srv = Arc::clone(&entered);
    let release = Arc::new(tokio::sync::Notify::new());
    let release_srv = Arc::clone(&release);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let sid = session_id_srv.clone();
            let ent = Arc::clone(&entered_srv);
            let rel = Arc::clone(&release_srv);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                ent.notify_one();
                rel.notified().await;
                let body = format!(
                    r#"{{"id":"{sid}","path":"/stream/{sid}/movie.mkv","filename":"movie.mkv","size":1024}}"#
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.flush().await;
            });
        }
    });

    let cache_dir = temp_dir("sidecar-lease");
    let proc_cfg = if cfg!(target_os = "windows") {
        let script = format!(
            "$line = [Console]::In.ReadLine(); \
             [Console]::Out.WriteLine('{{\"protocol\":1,\"port\":{mock_port},\"version\":\"test-2\"}}'); \
             [Console]::Out.Flush(); \
             while ($null -ne [Console]::In.ReadLine()) {{ }}"
        );
        SidecarProcessConfig {
            binary_path: PathBuf::from("powershell.exe"),
            args: vec!["-NoProfile".to_owned(), "-Command".to_owned(), script],
            nzb_cache_dir: cache_dir.clone(),
            startup_timeout: Duration::from_secs(10),
        }
    } else {
        let script = format!(
            "IFS= read -r line; \
             printf '{{\"protocol\":1,\"port\":{mock_port},\"version\":\"test-2\"}}\\n'; \
             while IFS= read -r _; do :; done"
        );
        SidecarProcessConfig {
            binary_path: PathBuf::from("/bin/sh"),
            args: vec!["-c".to_owned(), script],
            nzb_cache_dir: cache_dir.clone(),
            startup_timeout: Duration::from_secs(10),
        }
    };

    let sidecar = Arc::new(UsenetSidecar::with_idle_timeouts(
        proc_cfg,
        Arc::new(UsenetConfiguration::default),
        Duration::from_millis(50),
        Duration::from_millis(50),
    ));
    let sc_open = Arc::clone(&sidecar);
    let stream = sample_stream("https://idx.example/1.nzb", "Movie", &["nntps://a:563/1"], 1024, 1);
    let open_task = tokio::spawn(async move {
        sc_open.open_session(&stream, None, None, 1, Vec::new()).await
    });

    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("open_session HTTP request did not arrive");

    // Lock must NOT be held across the slow HTTP call!
    let port = tokio::time::timeout(Duration::from_millis(300), sidecar.current_port())
        .await
        .expect("current_port blocked on state mutex during open_session HTTP");
    assert_eq!(port, Some(mock_port));
    assert!(sidecar.is_running().await);

    release.notify_one();
    let resolved = open_task.await.unwrap().unwrap();
    assert!(resolved.url.unwrap().contains(&session_id));

    // set_binary_path updates configured path cleanly without restarting.
    sidecar.set_binary_path(PathBuf::from("updated-nuvio-usenet.exe")).await;
    assert!(sidecar.is_running().await);
    sidecar.stop().await;
    let _ = std::fs::remove_dir_all(&cache_dir);
}

// ---------- 6. NNTP Tester, STARTTLS Unbuffered Read, SSRF Block, Tuner & Kept Links ----------

#[tokio::test]
async fn nntp_mock_auth_private_ip_block_and_starttls_unbuffered_read() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen_cmds = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_bg = Arc::clone(&seen_cmds);
    let quit_notify = Arc::new(tokio::sync::Notify::new());
    let quit_notify_bg = Arc::clone(&quit_notify);

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let cmds = Arc::clone(&seen_bg);
            let qn = Arc::clone(&quit_notify_bg);
            tokio::spawn(async move {
                let _ = sock.write_all(b"200 mock NNTP ready\r\n").await;
                let mut user_ok = false;
                while let Ok(Some(line)) = read_line_unbuffered(&mut sock).await {
                    cmds.lock().unwrap().push(line.clone());
                    if line.starts_with("AUTHINFO USER ") {
                        user_ok = line.ends_with("alice");
                        let _ = sock.write_all(b"381 password required\r\n").await;
                    } else if line.starts_with("AUTHINFO PASS ") {
                        if user_ok && line.ends_with("s3cr3t") {
                            let _ = sock.write_all(b"281 ok\r\n").await;
                        } else {
                            let _ = sock.write_all(b"481 auth failed s3cr3t\r\n").await;
                        }
                    } else if line == "QUIT" {
                        let _ = sock.write_all(b"205 bye\r\n").await;
                        qn.notify_one();
                        break;
                    }
                }
            });
        }
    });

    let tester = NntpTester::new();
    let mut provider = UsenetProvider {
        id: "p1".to_owned(),
        name: "LocalMock".to_owned(),
        host: "127.0.0.1".to_owned(),
        port,
        tls: false,
        username: "alice".to_owned(),
        password: "s3cr3t".to_owned(),
        connections: 8,
        enabled: true,
        priority: 1,
    };

    // Private/loopback blocked by default (SSRF protection).
    let blocked = tester.test(&provider, false, false).await;
    assert_eq!(blocked.result, NntpTestResult::PrivateNetwork);

    // Allowed when explicitly opted into LAN NNTP server.
    let ok = tester.test(&provider, true, false).await;
    assert_eq!(ok.result, NntpTestResult::Success);
    tokio::time::timeout(Duration::from_secs(2), quit_notify.notified())
        .await
        .expect("server must receive QUIT");
    assert!(seen_cmds.lock().unwrap().iter().any(|c| c == "QUIT"));

    // Wrong password returns categorized `Auth` (never leaks raw server text/password).
    provider.password = "wrong".to_owned();
    let auth_fail = tester.test(&provider, true, false).await;
    assert_eq!(auth_fail.result, NntpTestResult::Auth);

    // Debug impl redacts credentials.
    let dbg = format!("{provider:?}");
    assert!(!dbg.contains("alice"));
    assert!(!dbg.contains("wrong"));

    // Verify byte-by-byte STARTTLS read leaves immediately-following TLS bytes untouched!
    let (mut client_s, mut server_s) = tokio::io::duplex(256);
    server_s
        .write_all(b"382 continue with TLS negotiation\r\n\x16\x03\x01\x00\x05HELLO")
        .await
        .unwrap();
    let reply = read_line_unbuffered(&mut client_s).await.unwrap().unwrap();
    assert_eq!(reply, "382 continue with TLS negotiation");
    let mut tail = [0u8; 10];
    client_s.read_exact(&mut tail).await.unwrap();
    assert_eq!(&tail, b"\x16\x03\x01\x00\x05HELLO");

    // Verify buffer profile recommendation (`96`/`144`/`224 MiB`) and TunePlan helpers.
    assert_eq!(TunePlan::recommend_buffer_profile(10.0), UsenetMemoryProfile::LowMemory);
    assert_eq!(TunePlan::recommend_buffer_profile(80.0), UsenetMemoryProfile::Balanced);
    assert_eq!(TunePlan::recommend_buffer_profile(250.0), UsenetMemoryProfile::Throughput);
    assert_eq!(TunePlan::usable(Some(50), 51), 45);
    assert_eq!(TunePlan::ladder(20), vec![4, 8, 12, 16, 20]);
    assert_eq!(
        TunePlan::message_ids(r#"<segment bytes="1" number="1">&lt;abc@def&gt;</segment>"#),
        vec!["abc@def"]
    );
}

#[test]
fn kept_links_and_vault_roundtrip_never_store_plaintext_keys() {
    let dir = temp_dir("vault");
    let paths = AppPaths::from_roots(dir.join("data"), dir.join("cache"), None);
    let storage = AppStorage::open_with_key_provider(
        paths,
        Arc::new(TestKeyProvider([9u8; 32])),
    )
    .unwrap();

    let mut idx = UsenetIndexer {
        id: "nzbgeek".to_owned(),
        name: "Geek".to_owned(),
        api_url: "https://api.example.com".to_owned(),
        api_key: "SECRETKEY_ABCDEFGH".to_owned(),
        enabled: true,
        priority: 1,
        api_path: "/api".to_owned(),
        fetch_results_limit: None,
    };
    store_indexer_api_key(storage.vault(), 1, &idx).unwrap();
    assert_eq!(
        indexer_api_key_vault_key(1, "nzbgeek"),
        "p1:usenet:indexer:nzbgeek:api_key"
    );
    let cfg = UsenetSourceConfiguration {
        indexers: vec![idx.clone()],
        ..Default::default()
    };
    let stored = UsenetKeptLinks::without_api_keys(
        "https://api.example.com/api?t=get&id=1&apikey=SECRETKEY_ABCDEFGH",
        &cfg,
    );
    assert_eq!(
        stored,
        "https://api.example.com/api?t=get&id=1&apikey={indexer-key:nzbgeek}"
    );
    assert_eq!(
        UsenetKeptLinks::with_api_keys(&stored, &cfg).as_deref(),
        Some("https://api.example.com/api?t=get&id=1&apikey=SECRETKEY_ABCDEFGH")
    );
    assert_eq!(UsenetKeptLinks::indexer_of(&stored, &cfg).map(|i| i.id.as_str()), Some("nzbgeek"));

    idx.api_key.clear();
    hydrate_indexer_api_key(storage.vault(), 1, &mut idx).unwrap();
    assert_eq!(idx.api_key, "SECRETKEY_ABCDEFGH");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn release_date_parser_and_pack_seasons_parity() {
    assert_eq!(parse_newznab_date("Fri, 25 Dec 2026 12:00:00 GMT"), Some(1_798_200_000_000));
    assert_eq!(parse_newznab_date("2026-12-25T12:00:00Z"), Some(1_798_200_000_000));
    assert_eq!(parse_newznab_date("1798200000"), Some(1_798_200_000_000));
    assert_eq!(pack_seasons("Show.S01-S03.1080p.BluRay"), vec![1, 2, 3]);
    assert!(pack_seasons("Show.S01E02.1080p.WEB-DL").is_empty());
    assert_eq!(
        episode_template("Show.S01E02.Pilot.1080p.WEB-DL-FLUX"),
        Some(("Show.S1E?.1080p.WEB-DL-FLUX".to_owned(), 2))
    );
    let mut ep_counts = BTreeMap::new();
    ep_counts.insert(1, 10);
    let pack = UsenetRelease {
        title: "Show.S01.1080p.BluRay".to_owned(),
        nzb_url: "https://example.com/pack.nzb".to_owned(),
        size: 10_000_000_000,
        published_at: 0,
        indexer_id: "i1".to_owned(),
        indexer_name: "Idx".to_owned(),
        passworded: false,
    };
    assert_eq!(pack.episode_size(Some(&ep_counts)), 1_000_000_000);
}

#[tokio::test]
async fn nntp_endless_greeting_fails_fast_as_unreachable() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        if sock.write_all(b"200 ").await.is_err() {
            return;
        }
        let chunk = [b'A'; 4096];
        loop {
            if sock.write_all(&chunk).await.is_err() {
                break;
            }
        }
    });

    let tester = NntpTester::new();
    let provider = UsenetProvider {
        id: "p-endless".to_owned(),
        name: "EndlessMock".to_owned(),
        host: "127.0.0.1".to_owned(),
        port,
        tls: false,
        username: String::new(),
        password: String::new(),
        connections: 4,
        enabled: true,
        priority: 1,
    };

    let start = Instant::now();
    let report = tester.test(&provider, true, false).await;
    assert_eq!(report.result, NntpTestResult::Unreachable);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "expected fast failure, took {:?}",
        start.elapsed()
    );
}
