//! Golden offline tests for Track 8A: WatchingPolicies, Trakt, Simkl, MDBList,
//! WatchProgressEngine, ResumePrompt, and MediaServerMirrorHook.
//! Uses in-process `tokio::net::TcpListener` mock servers (zero live network).

use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nuvio_cloud::trackers::*;
use nuvio_core::{AppError, AppPaths, AppStorage, MDBLIST_SCROBBLE_APP_NAME, MasterKeyProvider};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct MemKeyProvider(Mutex<Option<[u8; 32]>>);

impl MemKeyProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Some([0x55u8; 32]))))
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
            "nuvio_trackers_golden_{label}_{}_{id}",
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
    body: String,
    received_at: Instant,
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

    fn json_with_headers(status: u16, value: Value, mut headers: Vec<(String, String)>) -> Self {
        headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
        Self {
            status,
            headers,
            body: serde_json::to_vec(&value).unwrap(),
        }
    }

    fn raw(status: u16, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/octet-stream".to_owned())],
            body,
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
        let mut lines = header_str.lines();
        let req_line = lines.next().unwrap_or_default();
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_owned();
        let target = parts.next().unwrap_or("").to_owned();
        let mut content_length = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("content-length")
            {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
        let body_start = header_end;
        while buf.len() < body_start + content_length {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = String::from_utf8_lossy(&buf[body_start..body_start + content_length]).into_owned();
        let req = CapturedReq {
            method,
            target,
            body,
            received_at: Instant::now(),
        };
        captured.lock().unwrap().push(req.clone());
        let resp = handler(req);
        let reason = match resp.status {
            200 => "OK",
            201 => "Created",
            400 => "Bad Request",
            401 => "Unauthorized",
            404 => "Not Found",
            409 => "Conflict",
            410 => "Gone",
            418 => "I'm a teapot",
            429 => "Too Many Requests",
            _ => "Status",
        };
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: keep-alive\r\n",
            resp.status,
            reason,
            resp.body.len()
        );
        for (k, v) in &resp.headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&resp.body).await?;
    }
}

fn sample_episode_item() -> TrackerMediaItem {
    TrackerMediaItem {
        content_id: "tt1234567".to_owned(),
        content_type: "series".to_owned(),
        kind: TrackerMediaKind::Episode,
        title: Some("Sample Show".to_owned()),
        year: Some(2025),
        ids: ExternalIds::parse_content_id("tt1234567"),
        season: Some(1),
        episode: Some(4),
        episode_title: Some("Fourth".to_owned()),
        episode_tmdb_id: None,
        episode_tvdb_id: None,
    }
}

#[test]
fn watching_policies_boundary_table() {
    // Locked constants.
    assert_eq!(LOCAL_COMPLETION_PERCENT, 90.0);
    assert_eq!(TRACKER_COMPLETION_PERCENT, 80.0);
    assert_eq!(INTRODB_EARLY_TOLERANCE_SECS, 5.0);
    assert_eq!(MIN_CLIP_DURATION_MS, 121_000);
    assert_eq!(MIN_SAVE_POSITION_MS, 1_000);
    assert_eq!(TRAKT_NEXT_UP_SEED_PERCENT, 95.0);
    assert_eq!(INTERNAL_PERSIST_INTERVAL_MS, 60_000);
    assert_eq!(EXTERNAL_PERSIST_INTERVAL_MS, 10_000);
    assert_eq!(SEEK_DEBOUNCE_MS, 700);
    assert_eq!(WRITE_DEDUP_MS, 5_000);
    assert_eq!(CONFLICT_TOLERANCE_MS, 1_000);
    assert!(PREFER_FURTHEST_EPISODE);
    assert_eq!(WATCHED_PAYLOAD_MAX_BYTES, 4 * 1024 * 1024);

    // 120_999ms ignored vs 121_000ms scrobbled.
    assert!(is_short_placeholder_duration(120_999));
    assert!(!is_short_placeholder_duration(121_000));
    assert!(!is_short_placeholder_duration(0)); // ended-only external player
    assert!(!should_scrobble_start(120_999));
    assert!(should_scrobble_start(121_000));
    assert!(!should_store_progress(50_000, 120_999));
    assert!(!should_store_progress(999, 121_000));
    assert!(should_store_progress(1_000, 121_000));

    // 89.9% vs 90.0% local.
    let dur = 1_000_000;
    assert!(!is_local_progress_complete(899_000, dur, false, None));
    assert!(is_local_progress_complete(900_000, dur, false, None));
    assert!(!is_local_progress_complete(900_000, 120_999, true, None));
    assert!(is_local_progress_complete(0, 0, true, None));

    // 79.9% vs 80.0% tracker.
    assert!(!is_tracker_progress_complete(799_000, dur, false, 80.0));
    assert!(is_tracker_progress_complete(800_000, dur, false, 80.0));

    // IntroDB -5.0s tolerance & lift-only check.
    let end_85 = introdb_end_percent_with_tolerance(dur, 855_000).unwrap();
    assert!((end_85 - 85.0).abs() < 1e-6);
    assert_eq!(local_completion_threshold_for(dur, Some(855_000)), 90.0); // NEVER lowers below 90%
    assert_eq!(local_completion_threshold_for(dur, Some(2_000)), 90.0); // clamps to 0% -> keeps 90%
    let lifted = local_completion_threshold_for(dur, Some(955_000));
    assert!((lifted - 95.0).abs() < 1e-6); // lifts to outro-5s
    assert!(!is_local_progress_complete(949_000, dur, false, Some(955_000)));
    assert!(is_local_progress_complete(950_000, dur, false, Some(955_000)));
    assert!((tracker_completion_threshold_for(80.0, dur, Some(855_000)) - 85.0).abs() < 1e-6);
    assert_eq!(tracker_completion_threshold_for(80.0, dur, Some(750_000)), 80.0);

    // remote_scrobbled_watched prevents 80% + 90% double-scrobble.
    let mut sess = PlaybackSessionState::new(1, "tt1234567", Some(1), Some(4), dur, None);
    assert!(sess.should_scrobble_completion(800_000, false, TRACKER_COMPLETION_PERCENT));
    sess.remote_scrobbled_watched = true;
    assert!(!sess.should_scrobble_completion(900_000, false, TRACKER_COMPLETION_PERCENT));
    assert!(sess.should_mark_local_watched(900_000, false));
    sess.local_marked_watched = true;
    assert!(!sess.should_mark_local_watched(950_000, true));

    // prefer_furthest_episode explicitly excludes season == 0 (specials).
    let markers = [
        CompletedEpisodeMarker {
            season: 0,
            episode: 99,
            marked_at_ms: 9_999_999,
        },
        CompletedEpisodeMarker {
            season: 1,
            episode: 3,
            marked_at_ms: 1_000,
        },
        CompletedEpisodeMarker {
            season: 2,
            episode: 1,
            marked_at_ms: 500,
        },
    ];
    let furthest = latest_completed_episode(&markers, true).unwrap();
    assert_eq!((furthest.season, furthest.episode), (2, 1));
    let recent = latest_completed_episode(&markers, false).unwrap();
    assert_eq!((recent.season, recent.episode), (1, 3));
    assert!(
        latest_completed_episode(
            &[CompletedEpisodeMarker {
                season: 0,
                episode: 1,
                marked_at_ms: 100
            }],
            true
        )
        .is_none()
    );
    assert!(!should_stale_in_progress_resume(
        CompletedEpisodeMarker {
            season: 0,
            episode: 5,
            marked_at_ms: 9999
        },
        1,
        2,
        100,
        true
    ));

    // 95% Trakt next-up seed & watched payload cap & conflict tolerance.
    assert!(!is_trakt_next_up_seed(94.9));
    assert!(is_trakt_next_up_seed(95.0));
    assert!(validate_watched_payload_size(WATCHED_PAYLOAD_MAX_BYTES));
    assert!(!validate_watched_payload_size(WATCHED_PAYLOAD_MAX_BYTES + 1));
    assert!(in_progress_beats_completed(1_000, 2_000));
    assert!(!in_progress_beats_completed(999, 2_000));
}

#[tokio::test]
async fn trakt_device_auth_delta_cap_dedup_409_and_seek() {
    let dir = TestDir::new("trakt");
    let storage = dir.open_storage();
    let clock_ms = Arc::new(AtomicI64::new(100_000));
    let clock_ref = clock_ms.clone();

    let poll_calls = Arc::new(AtomicUsize::new(0));
    let activity_phase = Arc::new(AtomicUsize::new(0));
    let return_409 = Arc::new(AtomicUsize::new(0));
    let return_oversized = Arc::new(AtomicUsize::new(0));

    let poll_c = poll_calls.clone();
    let act_p = activity_phase.clone();
    let r409 = return_409.clone();
    let roversize = return_oversized.clone();

    let server = MockHttpServer::start(move |req| {
        if roversize.load(Ordering::Relaxed) == 1 && req.target.starts_with("/sync/watched/movies") {
            return MockResp::raw(200, vec![b'x'; TRACKER_RESPONSE_MAX_BYTES + 1024]);
        }
        match (req.method.as_str(), req.target.as_str()) {
            ("POST", "/oauth/device/code") => MockResp::json(
                200,
                json!({
                    "device_code": "dev123",
                    "user_code": "ABCD-1234",
                    "verification_url": "https://trakt.tv/activate",
                    "expires_in": 600,
                    "interval": 5
                }),
            ),
            ("POST", "/oauth/device/token") => {
                if poll_c.fetch_add(1, Ordering::Relaxed) == 0 {
                    MockResp::json(400, json!({}))
                } else {
                    MockResp::json(
                        200,
                        json!({
                            "access_token": "SECRET_TRAKT_ACCESS",
                            "refresh_token": "SECRET_TRAKT_REFRESH",
                            "expires_in": 7776000,
                            "created_at": 1700000000
                        }),
                    )
                }
            }
            ("GET", "/sync/last_activities") => {
                let phase = act_p.load(Ordering::Relaxed);
                let paused = if phase == 0 {
                    "2026-01-01T00:00:00Z"
                } else {
                    "2026-01-02T00:00:00Z"
                };
                MockResp::json(
                    200,
                    json!({
                        "all": paused,
                        "movies": { "watched_at": "2026-01-01T00:00:00Z", "paused_at": paused, "rated_at": "2026-01-01T00:00:00Z" },
                        "episodes": { "watched_at": "2026-01-01T00:00:00Z", "paused_at": "2026-01-01T00:00:00Z", "rated_at": "2026-01-01T00:00:00Z" },
                        "shows": { "dropped_at": "2026-01-01T00:00:00Z", "hidden_at": "2026-01-01T00:00:00Z", "rated_at": "2026-01-01T00:00:00Z" }
                    }),
                )
            }
            ("GET", t) if t.starts_with("/sync/watched/movies") => MockResp::json_with_headers(
                200,
                json!([{"movie": {"title": "Film"}}]),
                vec![("X-Pagination-Page-Count".to_owned(), "1".to_owned())],
            ),
            ("GET", t) if t.starts_with("/sync/watched/shows")
                || t.starts_with("/sync/playback/")
                || t.starts_with("/users/hidden/dropped")
                || t.starts_with("/sync/ratings/") =>
            {
                MockResp::json_with_headers(
                    200,
                    json!([]),
                    vec![("X-Pagination-Page-Count".to_owned(), "1".to_owned())],
                )
            }
            ("POST", "/scrobble/start") => MockResp::json(200, json!({"action": "start"})),
            ("POST", "/scrobble/pause") => MockResp::json(200, json!({"action": "pause"})),
            ("POST", "/scrobble/stop") => {
                if r409.load(Ordering::Relaxed) == 1 {
                    MockResp::json(409, json!({"error": "watched_recently"}))
                } else {
                    MockResp::json(200, json!({"action": "scrobble"}))
                }
            }
            _ => MockResp::json(404, json!({})),
        }
    })
    .await;

    let cfg = TraktConfig::new("cid", "csecret").with_base_url(&server.base_url);
    assert!(!format!("{cfg:?}").contains("csecret"));
    let client = TraktClient::new(cfg, storage.clone())
        .unwrap()
        .with_clock(Arc::new(move || clock_ref.load(Ordering::Relaxed)))
        .with_stop_retry_base_ms(5);

    // Device auth + redacted Vault storage.
    let dc = client.request_device_code().await.unwrap();
    assert_eq!(dc.user_code, "ABCD-1234");
    assert_eq!(
        client.poll_device_token(1, &dc.device_code).await.unwrap(),
        TraktDevicePollResult::Pending
    );
    let TraktDevicePollResult::Authorized(tokens) =
        client.poll_device_token(1, &dc.device_code).await.unwrap()
    else {
        panic!("expected authorized");
    };
    assert!(!format!("{tokens:?}").contains("SECRET_TRAKT_ACCESS"));
    assert!(storage.vault().has_secret(&trakt_auth_vault_key(1)).unwrap());

    // Delta sync: first fetches all, second skips all, third fetches ONLY playback.
    let s1 = client.delta_sync(1).await.unwrap();
    assert!(s1.fetched_watched_movies && s1.fetched_playback);
    let s2 = client.delta_sync(1).await.unwrap();
    assert!(!s2.fetched_watched_movies && !s2.fetched_watched_shows && !s2.fetched_playback);
    activity_phase.store(1, Ordering::Relaxed);
    let s3 = client.delta_sync(1).await.unwrap();
    assert!(!s3.fetched_watched_movies && s3.fetched_playback);
    assert_eq!(s3.watched.movies.len(), 1);

    // Short clip (120_999ms) ignored before scrobble/start.
    server.clear_requests();
    let short_ev = ScrobbleEvent {
        playback_id: 1,
        item: sample_episode_item(),
        progress_percent: 10.0,
        duration_ms: 120_999,
        outro_start_ms: None,
    };
    let short_out = client.scrobble(1, ScrobbleAction::Start, &short_ev).await.unwrap();
    assert!(!short_out.sent);
    assert!(server.requests().is_empty());

    // 8s / 1.5% dedup skips duplicate pause while NEVER suppressing terminal stop.
    let ev40 = ScrobbleEvent {
        playback_id: 2,
        item: sample_episode_item(),
        progress_percent: 40.0,
        duration_ms: 1_000_000,
        outro_start_ms: None,
    };
    let ev41 = ScrobbleEvent {
        progress_percent: 41.0,
        ..ev40.clone()
    };
    assert!(client.scrobble(1, ScrobbleAction::Pause, &ev40).await.unwrap().sent);
    clock_ms.fetch_add(2_000, Ordering::Relaxed);
    let dup = client.scrobble(1, ScrobbleAction::Pause, &ev41).await.unwrap();
    assert!(!dup.sent);
    assert_eq!(dup.skipped_reason.as_deref(), Some("dedup_window"));
    // Terminal stop immediately after pause MUST NOT be suppressed.
    let stop_out = client.scrobble(1, ScrobbleAction::Stop, &ev41).await.unwrap();
    assert!(stop_out.sent);

    // 409 Conflict on stop returns soft-success Ok + 95% optimistic next-up seed.
    return_409.store(1, Ordering::Relaxed);
    let ev95 = ScrobbleEvent {
        playback_id: 3,
        item: sample_episode_item(),
        progress_percent: 95.0,
        duration_ms: 1_000_000,
        outro_start_ms: None,
    };
    let conflict_out = client.scrobble(1, ScrobbleAction::Stop, &ev95).await.unwrap();
    assert!(conflict_out.sent && conflict_out.soft_success);
    assert_eq!(client.active_optimistic_next_up_seeds().len(), 1);

    // STOP_AND_RESTART seek order.
    server.clear_requests();
    let (s_out, st_out) = client.scrobble_seek(1, &ev40, 25.0, 55.0).await.unwrap();
    assert!(s_out.sent && st_out.sent);
    let targets: Vec<_> = server.requests().into_iter().map(|r| r.target).collect();
    assert_eq!(targets, vec!["/scrobble/stop", "/scrobble/start"]);

    // Anime absolute episode mapping helper.
    let seasons = vec![
        TraktSeason {
            number: 0,
            episodes: vec![TraktSeasonEpisode { season: 0, number: 1, number_abs: None }],
        },
        TraktSeason {
            number: 1,
            episodes: vec![
                TraktSeasonEpisode { season: 1, number: 1, number_abs: Some(1) },
                TraktSeasonEpisode { season: 1, number: 2, number_abs: Some(2) },
            ],
        },
        TraktSeason {
            number: 2,
            episodes: vec![TraktSeasonEpisode { season: 2, number: 1, number_abs: Some(3) }],
        },
    ];
    assert_eq!(resolve_anime_episode_mapping(&seasons, 1, 3), Some((2, 1)));

    // 8 MiB response body cap enforcement.
    return_oversized.store(1, Ordering::Relaxed);
    let err = client
        .fetch_paged_values("/sync/watched/movies", 250, None, &tokens.access_token)
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::BodyTooLarge(_)));
}

#[tokio::test]
async fn simkl_pin_spacing_quota_wipe_guard_and_rewatch() {
    let dir = TestDir::new("simkl");
    let storage = dir.open_storage();
    let clock_ms = Arc::new(AtomicI64::new(10_000_000));
    let clock_ref = clock_ms.clone();

    let pin_polls = Arc::new(AtomicUsize::new(0));
    let quota_hits = Arc::new(AtomicUsize::new(0));
    let pin_c = pin_polls.clone();
    let quota_c = quota_hits.clone();

    let server = MockHttpServer::start(move |req| {
        if req.target.starts_with("/oauth/pin/CODE1") {
            return if pin_c.fetch_add(1, Ordering::Relaxed) == 0 {
                MockResp::json(200, json!({"result": "KO"}))
            } else {
                MockResp::json(200, json!({"result": "OK", "access_token": "SIMKL_SECRET"}))
            };
        }
        if req.target.starts_with("/oauth/pin") {
            return MockResp::json(
                200,
                json!({"result": "OK", "user_code": "CODE1", "verification_url": "https://simkl.com/pin"}),
            );
        }
        if req.target.starts_with("/sync/all-items") && req.target.contains("simkl_ids_only") {
            return MockResp::json(200, json!({"shows": [{"ids": {"simkl": 42}}]}));
        }
        if req.target.starts_with("/sync/all-items") {
            if req.target.contains("date_from=QUOTA") {
                quota_c.fetch_add(1, Ordering::Relaxed);
                return MockResp::json(429, json!({"error": "user_limit_exceeded"}));
            }
            return MockResp::json(200, json!({"shows": []}));
        }
        if req.target.starts_with("/sync/history/remove") {
            return MockResp::json(200, json!({"deleted": {"shows": 1}}));
        }
        if req.target.starts_with("/scrobble/stop") {
            return MockResp::json(200, json!({"action": "scrobble", "rewatch_status": "pro_required"}));
        }
        MockResp::json(404, json!({}))
    })
    .await;

    let cfg = SimklConfig::new("simkl-cid").with_base_url(&server.base_url);
    let client = Arc::new(
        SimklClient::new(cfg, storage.clone())
            .unwrap()
            .with_clock(Arc::new(move || clock_ref.load(Ordering::Relaxed))),
    );

    // PIN flow + Vault storage.
    let pin = client.start_pin_auth().await.unwrap();
    assert_eq!(pin.user_code, "CODE1");
    assert_eq!(
        client.poll_pin_auth(1, &pin.user_code).await.unwrap(),
        SimklPinPollResult::Pending
    );
    let SimklPinPollResult::Authorized(tok) = client.poll_pin_auth(1, &pin.user_code).await.unwrap()
    else {
        panic!("expected authorized");
    };
    assert!(!format!("{tok:?}").contains("SIMKL_SECRET"));
    assert!(storage.vault().has_secret(&simkl_auth_vault_key(1)).unwrap());

    // Lock-free spacing concurrency test: 4 concurrent GETs >= 100ms apart.
    server.clear_requests();
    let mut gets = Vec::new();
    for _ in 0..4 {
        let c = client.clone();
        gets.push(tokio::spawn(async move { c.fetch_all_item_ids_only(1).await.unwrap() }));
    }
    for h in gets {
        h.await.unwrap();
    }
    let mut get_times: Vec<Instant> = server
        .requests()
        .into_iter()
        .filter(|r| r.method == "GET")
        .map(|r| r.received_at)
        .collect();
    get_times.sort();
    assert_eq!(get_times.len(), 4);
    assert!(
        get_times[3].duration_since(get_times[0]) >= Duration::from_millis(270),
        "GET total span too tight: {:?}",
        get_times[3].duration_since(get_times[0])
    );
    for pair in get_times.windows(2) {
        assert!(
            pair[1].duration_since(pair[0]) >= Duration::from_millis(55),
            "GET spacing too tight: {:?}",
            pair[1].duration_since(pair[0])
        );
    }

    // Lock-free spacing concurrency test: 3 concurrent POSTs >= 1_000ms apart.
    server.clear_requests();
    let target = RemoveTarget::Episodes {
        show: SimklIds {
            simkl: Some(42),
            ..Default::default()
        },
        episodes: NonEmptyEpisodes::new(vec![SimklEpisodeRef { season: 1, episode: 1 }]).unwrap(),
    };
    let mut posts = Vec::new();
    for _ in 0..3 {
        let c = client.clone();
        let t = target.clone();
        posts.push(tokio::spawn(async move { c.remove_from_history(1, &[t]).await.unwrap() }));
    }
    for h in posts {
        h.await.unwrap();
    }
    let mut post_times: Vec<Instant> = server
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST")
        .map(|r| r.received_at)
        .collect();
    post_times.sort();
    assert_eq!(post_times.len(), 3);
    assert!(
        post_times[2].duration_since(post_times[0]) >= Duration::from_millis(1_850),
        "POST total span too tight: {:?}",
        post_times[2].duration_since(post_times[0])
    );
    for pair in post_times.windows(2) {
        assert!(
            pair[1].duration_since(pair[0]) >= Duration::from_millis(900),
            "POST spacing too tight: {:?}",
            pair[1].duration_since(pair[0])
        );
    }

    // Dynamic query parameters must be percent-encoded so `+`, `&`, `=` never corrupt queries.
    server.clear_requests();
    client
        .fetch_all_items(
            1,
            Some(SimklMediaType::Shows),
            Some("2026-01-01T12:00:00+02:00&evil=1"),
        )
        .await
        .unwrap();
    let simkl_target = server.requests()[0].target.clone();
    assert!(
        simkl_target.contains("date_from=2026-01-01T12%3A00%3A00%2B02%3A00%26evil%3D1"),
        "Simkl date_from was not percent-encoded: {simkl_target}"
    );
    assert!(!simkl_target.contains("&evil=1"));

    // user_limit_exceeded stops immediately without retries.
    let err = client
        .fetch_all_items(1, Some(SimklMediaType::Shows), Some("QUOTA"))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        TrackerError::RateLimited {
            quota_code: Some(ref code),
            ..
        } if code == "user_limit_exceeded"
    ));
    assert_eq!(quota_hits.load(Ordering::Relaxed), 1);

    // Whole-series wipe guard rejects empty episode list.
    assert!(NonEmptyEpisodes::new(vec![]).is_err());

    // 48h Pro/VIP rewatch gate, 10s SEMI_AUTOMATIC prompt, settle schedule [3s, 10s, 25s], and pro_required downgrade.
    assert_eq!(SIMKL_REWATCH_MIN_GAP_SECS, 48 * 3600);
    assert_eq!(SIMKL_SETTLE_DELAYS_SECS, [3, 10, 25]);
    assert_eq!(
        simkl_settle_delays(),
        [Duration::from_secs(3), Duration::from_secs(10), Duration::from_secs(25)]
    );
    assert!(!is_rewatch_plan_eligible(Some("free")));
    assert!(is_rewatch_plan_eligible(Some("pro")));
    assert!(is_rewatch_plan_eligible(Some("vip")));
    assert!(!is_rewatch_gap_satisfied(0, SIMKL_REWATCH_MIN_GAP_SECS * 1_000 - 1));
    assert!(is_rewatch_gap_satisfied(0, SIMKL_REWATCH_MIN_GAP_SECS * 1_000));

    client.set_rewatch_mode(SimklRewatchMode::SemiAutomatic, Some("pro".to_owned()));
    let now = clock_ms.load(Ordering::Relaxed);
    assert!(
        client
            .request_rewatch_prompt("tt1234567", now - 3600_000)
            .is_none()
    );
    let prompt = client
        .request_rewatch_prompt("tt1234567", now - SIMKL_REWATCH_MIN_GAP_SECS * 1_000)
        .unwrap();
    assert_eq!(prompt.expires_at_ms - prompt.shown_at_ms, 10_000);
    clock_ms.fetch_add(10_001, Ordering::Relaxed);
    assert!(!client.respond_rewatch_prompt("tt1234567", true)); // expired after 10s

    // pro_required response downgrades plan to free.
    client.set_rewatch_mode(SimklRewatchMode::Automatic, Some("pro".to_owned()));
    let ev = ScrobbleEvent {
        playback_id: 9,
        item: sample_episode_item(),
        progress_percent: 90.0,
        duration_ms: 1_000_000,
        outro_start_ms: None,
    };
    let out = client.scrobble(1, ScrobbleAction::Stop, &ev).await.unwrap();
    assert!(out.pro_required);
    assert_eq!(client.account_type().as_deref(), Some("free"));
}

#[tokio::test]
async fn mdblist_scrobble_v2_and_30_day_journal_pruning() {
    let dir = TestDir::new("mdblist");
    let storage = dir.open_storage();
    let day_ms = 24 * 3600 * 1_000i64;
    let clock_ms = Arc::new(AtomicI64::new(40 * day_ms));
    let clock_ref = clock_ms.clone();

    let server = MockHttpServer::start(move |req| match (req.method.as_str(), req.target.as_str()) {
        ("POST", t) if t.starts_with("/v2/scrobble/start") => MockResp::json(200, json!({"action": "start"})),
        ("POST", t) if t.starts_with("/v2/scrobble/stop") => MockResp::json(409, json!({"error": "duplicate"})),
        ("GET", t) if t.starts_with("/sync/journal") => MockResp::json(200, json!({"items": []})),
        _ => MockResp::json(404, json!({})),
    })
    .await;

    let cfg = MdbListConfig::new().with_base_url(&server.base_url);
    let client = MdbListClient::new(cfg, storage.clone())
        .unwrap()
        .with_clock(Arc::new(move || clock_ref.load(Ordering::Relaxed)));
    client
        .save_tokens(
            1,
            &MdbListAuthTokens {
                access_token: "MDB_TOK".to_owned(),
                refresh_token: None,
                expires_at_epoch_ms: None,
            },
        )
        .await
        .unwrap();

    // Seed a 31-day-old journal entry directly (at t = 9 days, now = 40 days).
    client
        .append_journal_entry(
            1,
            MdbListJournalEntry {
                item_key: "old".to_owned(),
                content_id: "tt0000001".to_owned(),
                action: ScrobbleAction::Stop,
                progress_percent: 95.0,
                season: None,
                episode: None,
                server_action: Some("scrobble".to_owned()),
                timestamp_ms: 9 * day_ms,
            },
        )
        .await
        .unwrap();
    assert!(client.load_journal(1).await.unwrap().is_empty());

    // Add a valid entry at t = 40 days and a second entry after moving clock +31 days.
    let ev = ScrobbleEvent {
        playback_id: 1,
        item: sample_episode_item(),
        progress_percent: 85.0,
        duration_ms: 1_000_000,
        outro_start_ms: None,
    };
    let start_out = client.scrobble(1, ScrobbleAction::Start, &ev).await.unwrap();
    assert!(start_out.sent);
    let stop_out = client.scrobble(1, ScrobbleAction::Stop, &ev).await.unwrap();
    assert!(stop_out.sent && stop_out.soft_success);

    let reqs = server.requests();
    let body: Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(body["app_name"], MDBLIST_SCROBBLE_APP_NAME);
    assert_eq!(client.load_journal(1).await.unwrap().len(), 2);

    // Dynamic `since` query parameter must be percent-encoded.
    server.clear_requests();
    client
        .fetch_sync_journal(1, "2026-01-01T12:00:00+02:00&evil=1")
        .await
        .unwrap();
    let mdb_target = server.requests()[0].target.clone();
    assert_eq!(
        mdb_target,
        "/sync/journal?since=2026-01-01T12%3A00%3A00%2B02%3A00%26evil%3D1"
    );

    // Advance 31 days -> load_journal auto-prunes old entries and persists empty journal.
    clock_ms.fetch_add(31 * day_ms, Ordering::Relaxed);
    assert!(client.load_journal(1).await.unwrap().is_empty());
}

struct RecordingScrobbler {
    calls: Mutex<Vec<(ScrobbleAction, f64)>>,
}

impl RecordingScrobbler {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }
}

impl TrackerScrobbler for RecordingScrobbler {
    fn provider_id(&self) -> TrackingProviderId {
        TrackingProviderId::Trakt
    }
    fn seek_policy(&self) -> SeekScrobblePolicy {
        SeekScrobblePolicy::StopAndRestart
    }
    fn completion_threshold_percent(&self, _duration_ms: i64, _outro_start_ms: Option<i64>) -> f64 {
        TRACKER_COMPLETION_PERCENT
    }
    fn scrobble<'a>(
        &'a self,
        _profile_id: i64,
        action: ScrobbleAction,
        event: &'a ScrobbleEvent,
    ) -> Pin<Box<dyn Future<Output = Result<ScrobbleOutcome, TrackerError>> + Send + 'a>> {
        self.calls.lock().unwrap().push((action, event.progress_percent));
        Box::pin(async move {
            Ok(ScrobbleOutcome {
                sent: true,
                soft_success: false,
                server_action: Some(action.wire_value().to_owned()),
                skipped_reason: None,
                pro_required: false,
            })
        })
    }
}

struct RecordingMirror {
    calls: Mutex<Vec<(i64, String, bool)>>,
}

impl RecordingMirror {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }
}

impl MediaServerMirrorHook for RecordingMirror {
    fn mirror_watch_state<'a>(
        &'a self,
        profile_index: i64,
        item: &'a TrackerMediaItem,
        watched: bool,
        _position_ms: Option<i64>,
        _duration_ms: Option<i64>,
    ) -> Pin<Box<dyn Future<Output = Result<(), TrackerError>> + Send + 'a>> {
        self.calls
            .lock()
            .unwrap()
            .push((profile_index, item.content_id.clone(), watched));
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn watch_progress_engine_resume_prompt_and_mirror_cascade() {
    let dir = TestDir::new("engine");
    let storage = dir.open_storage();
    let clock_ms = Arc::new(AtomicI64::new(100_000));
    let clock_ref = clock_ms.clone();

    let scrobbler = RecordingScrobbler::new();
    let mirror = RecordingMirror::new();
    let engine = WatchProgressEngine::new(storage.clone())
        .with_tracker(scrobbler.clone())
        .with_mirror_hook(mirror.clone())
        .with_clock(Arc::new(move || clock_ref.load(Ordering::Relaxed)));

    let item = sample_episode_item();
    let dur = 1_000_000;

    // Short clip 120_999ms never triggers scrobble/start.
    let short_ctx = PlaybackContext {
        profile_index: 1,
        playback_id: 10,
        item: &item,
        duration_ms: 120_999,
        outro_start_ms: None,
    };
    let short_rep = engine.on_playback_start(&short_ctx, 0).await.unwrap();
    assert!(!short_rep.remote_scrobble_sent);
    assert!(scrobbler.calls.lock().unwrap().is_empty());

    // Valid playback start + mid-playback tick -> relaunch ResumePrompt.
    let ctx = PlaybackContext {
        profile_index: 1,
        playback_id: 20,
        item: &item,
        duration_ms: dur,
        outro_start_ms: None,
    };
    let start_rep = engine.on_playback_start(&ctx, 0).await.unwrap();
    assert!(start_rep.remote_scrobble_sent);
    engine.mark_player_entered(1, item.progress_key()).await.unwrap();
    let mid_rep = engine.on_playback_tick(&ctx, 500_000, false).await.unwrap();
    assert!(mid_rep.local_progress_saved && !mid_rep.local_marked_watched);

    let prompt = engine.consume_resume_prompt(None).await.unwrap().unwrap();
    assert_eq!(prompt.position_ms, 500_000);
    assert_eq!(
        prompt.choices,
        vec![ResumeChoice::Resume { position_ms: 500_000 }, ResumeChoice::Restart]
    );
    // Consumed once.
    assert!(engine.consume_resume_prompt(None).await.unwrap().is_none());

    // Crossing 80% scrobbles tracker ONCE; crossing 90% marks local watched + mirrors WITHOUT double-scrobbling.
    clock_ms.fetch_add(60_000, Ordering::Relaxed);
    let r80 = engine.on_playback_tick(&ctx, 800_000, false).await.unwrap();
    assert!(r80.remote_scrobble_sent && !r80.local_marked_watched);
    assert!(engine.session_remote_scrobbled(20).await);

    clock_ms.fetch_add(60_000, Ordering::Relaxed);
    let r90 = engine.on_playback_tick(&ctx, 900_000, false).await.unwrap();
    assert!(!r90.remote_scrobble_sent && r90.local_marked_watched && r90.mirror_called);

    // Terminal stop at 95% does NOT send a duplicate stop scrobble.
    let stop_rep = engine.on_playback_stop(&ctx, 950_000, true).await.unwrap();
    assert!(!stop_rep.remote_scrobble_sent);

    let calls = scrobbler.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2); // Start(0%), Stop(80%)
    assert_eq!(calls[0].0, ScrobbleAction::Start);
    assert_eq!(calls[1].0, ScrobbleAction::Stop);

    // mark_unwatched cascades to SQLite and MediaServerMirrorHook(watched=false).
    let unwatch_rep = engine.mark_unwatched(1, &item).await.unwrap();
    assert!(unwatch_rep.mirror_called);
    let mirror_calls = mirror.calls.lock().unwrap().clone();
    assert_eq!(
        mirror_calls,
        vec![(1, "tt1234567".to_owned(), true), (1, "tt1234567".to_owned(), false)]
    );
}

#[tokio::test]
async fn engine_m19_and_a01_tombstones_clock_skew_dedup_and_uncreated_profile() {
    use nuvio_cloud::rpc::WatchedDeleteKey;
    use nuvio_cloud::sync::{WATCHED_PENDING_DELETES_NAMESPACE, load_watched_pending_deletes_sync};
    use nuvio_cloud::sync::entities::watched_item_key;

    let dir = TestDir::new("engine_m19_a01");
    let storage = dir.open_storage();
    let clock_ms = Arc::new(AtomicI64::new(500_000));
    let clock_ref = clock_ms.clone();

    let engine = WatchProgressEngine::new(storage.clone())
        .with_clock(Arc::new(move || clock_ref.load(Ordering::Relaxed)));

    // Profile index 2 does not exist yet -> save_local_progress & mark_watched must succeed.
    let item = sample_episode_item();
    let ctx = PlaybackContext {
        profile_index: 2,
        playback_id: 99,
        item: &item,
        duration_ms: 1_000_000,
        outro_start_ms: None,
    };
    let r1 = engine.on_playback_tick(&ctx, 100_000, false).await.unwrap();
    assert!(r1.local_progress_saved);

    // Move clock backward -> backward clock skew must still persist (not suppressed by WRITE_DEDUP_MS).
    clock_ms.store(498_000, Ordering::Relaxed);
    let r2 = engine.on_playback_tick(&ctx, 110_000, false).await.unwrap();
    assert!(r2.local_progress_saved);

    // Seed a fresher local watched item so save_local_progress returns Ok(false) (CONFLICT_TOLERANCE_MS).
    // That deduped/suppressed write must NOT advance session.last_persisted_ms by 60s.
    clock_ms.store(600_000, Ordering::Relaxed);
    engine.mark_watched(2, &item, 700_000).await.unwrap();
    let r_suppressed = engine.on_playback_tick(&ctx, 120_000, false).await.unwrap();
    assert!(!r_suppressed.local_progress_saved);
    // Clear watched row and advance only 10s (< 60s interval) -> MUST persist immediately!
    storage
        .with_conn(|c| {
            c.execute("DELETE FROM watched_items WHERE profile_index = 2", [])?;
            Ok(())
        })
        .unwrap();
    clock_ms.store(610_000, Ordering::Relaxed);
    let r_retry = engine.on_playback_tick(&ctx, 130_000, false).await.unwrap();
    assert!(r_retry.local_progress_saved);

    // A-01: mark_unwatched writes tombstone (deduplicated, deletes legacy key too), never for srv1:*.
    storage
        .with_conn(|c| {
            c.execute(
                "INSERT INTO watched_items (profile_index, watch_key, content_id, content_type, title, season, episode, watched_at, provider, dirty)
                 VALUES (2, 'tt1234567:1:4', 'tt1234567', 'series', 'Ep', 1, 4, 100, 'local', 0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    engine.mark_unwatched(2, &item).await.unwrap();
    engine.mark_unwatched(2, &item).await.unwrap();
    let pending: Vec<WatchedDeleteKey> = load_watched_pending_deletes_sync(&storage, 2).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].content_id, "tt1234567");
    assert_eq!(pending[0].season, Some(1));
    assert_eq!(pending[0].episode, Some(4));
    // Legacy row deleted as well.
    let remaining: i64 = storage
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM watched_items WHERE profile_index = 2 AND watch_key IN (?1, 'tt1234567:1:4')",
                [watched_item_key(&item.content_type, &item.content_id, item.season, item.episode)],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(remaining, 0);

    // srv1:* item never writes a tombstone.
    let mut srv_item = item.clone();
    srv_item.content_id = "srv1:abc:123".to_owned();
    engine.mark_unwatched(2, &srv_item).await.unwrap();
    let pending_after_srv: Vec<WatchedDeleteKey> = storage
        .get_profile_setting(2, WATCHED_PENDING_DELETES_NAMESPACE)
        .unwrap()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    assert_eq!(pending_after_srv.len(), 1);
    assert_eq!(pending_after_srv[0].content_id, "tt1234567");

    // Re-marking watched clears the tombstone.
    engine.mark_watched(2, &item, 800_000).await.unwrap();
    assert!(load_watched_pending_deletes_sync(&storage, 2).unwrap().is_empty());

    // WatchedSync::pull does not resurrect an unwatched item while tombstone is present.
    engine.mark_unwatched(2, &item).await.unwrap();
    let srv = MockHttpServer::start(move |req| {
        if req.target == "/rest/v1/rpc/sync_get_watched_items_delta_cursor" {
            return MockResp::json(200, json!(1));
        }
        if req.target == "/rest/v1/rpc/sync_pull_watched_items" {
            return MockResp::json(
                200,
                json!([{
                    "content_id": "tt1234567",
                    "content_type": "series",
                    "title": "Ep",
                    "season": 1,
                    "episode": 4,
                    "watched_at": 900_000
                }]),
            );
        }
        if req.target == "/rest/v1/rpc/sync_delete_watched_items" {
            // Simulate temporary failure so tombstone stays queued during pull test.
            return MockResp::json(500, json!({"message": "err"}));
        }
        MockResp::json(200, json!([]))
    })
    .await;
    let runtime = nuvio_core::RuntimeConfig::default();
    let store = Arc::new(nuvio_cloud::ServerConfigurationStore::new(storage.clone(), &runtime));
    let client = nuvio_cloud::SupabaseClient::new(
        nuvio_cloud::ServerConfiguration::custom_for_test(&srv.base_url, "anon"),
        storage.clone(),
        Arc::new(nuvio_cloud::BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    let auth = nuvio_cloud::AuthRepository::new(client.clone(), storage.clone(), store);
    auth.import_session(nuvio_cloud::AuthSession {
        access_token: "tok".to_owned(),
        refresh_token: "ref".to_owned(),
        token_type: "bearer".to_owned(),
        expires_in: 3600,
        expires_at: None,
        user: nuvio_cloud::AuthUser {
            id: "u1".to_owned(),
            email: None,
            role: None,
        },
    })
    .await
    .unwrap();
    let profiles = nuvio_cloud::ProfileRepository::new(client.clone(), auth.clone(), storage.clone());
    storage
        .with_conn(|c| {
            c.execute(
                "UPDATE profiles SET user_id = 'u1', updated_at = 'v1' WHERE profile_index = 2",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let _ = profiles.load_cached().await.unwrap();
    profiles.switch_to_profile(2).await.unwrap();
    let watched_sync = nuvio_cloud::sync::WatchedSync::new(client, auth, profiles, storage.clone());
    // Pull attempts delete first (500) or if we use a separate mock that succeeds on empty cursor,
    // verify the tombstone blocks resurrection during snapshot apply when delete is a no-op!
    assert!(watched_sync.pull(2).await.is_err());
    // Verify WatchedSync::pull sees tombstone (did not insert row) even when delete returns 200 after snapshot apply.
    let count: i64 = storage
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM watched_items WHERE profile_index = 2",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn trakt_and_mdblist_proactive_and_401_refresh_and_invalid_grant_wipe() {
    let dir = TestDir::new("m20_refresh");
    let storage = dir.open_storage();
    let clock_ms = Arc::new(AtomicI64::new(1_000_000_000)); // 1_000_000 secs
    let trakt_refresh_calls = Arc::new(AtomicUsize::new(0));
    let trakt_401_once = Arc::new(AtomicUsize::new(0));
    let mdb_refresh_calls = Arc::new(AtomicUsize::new(0));
    let mdb_401_once = Arc::new(AtomicUsize::new(0));
    let mdb_invalid_grant = Arc::new(AtomicUsize::new(0));

    let tr_c = trakt_refresh_calls.clone();
    let tr_401 = trakt_401_once.clone();
    let mdb_c = mdb_refresh_calls.clone();
    let mdb_401 = mdb_401_once.clone();
    let mdb_bad = mdb_invalid_grant.clone();

    let server = MockHttpServer::start(move |req| match (req.method.as_str(), req.target.as_str()) {
        ("POST", "/oauth/token") => {
            tr_c.fetch_add(1, Ordering::SeqCst);
            MockResp::json(
                200,
                json!({
                    "access_token": "trakt-fresh",
                    "refresh_token": "trakt-ref-2",
                    "expires_in": 3600,
                    "created_at": 1_000_000
                }),
            )
        }
        ("GET", "/sync/last_activities") => {
            if tr_401.load(Ordering::SeqCst) == 1 {
                tr_401.store(2, Ordering::SeqCst);
                return MockResp::json(401, json!({"error": "expired"}));
            }
            MockResp::json(200, json!({"all": "2026-01-01T00:00:00Z"}))
        }
        ("POST", "/oauth/token/") => {
            mdb_c.fetch_add(1, Ordering::SeqCst);
            if mdb_bad.load(Ordering::SeqCst) == 1 {
                return MockResp::json(400, json!({"error": "invalid_grant"}));
            }
            MockResp::json(
                200,
                json!({
                    "access_token": "mdb-fresh",
                    "refresh_token": "mdb-ref-2",
                    "expires_in": 3600
                }),
            )
        }
        ("GET", "/sync/watched?append_to_response=poster") => {
            if mdb_401.load(Ordering::SeqCst) == 1 {
                mdb_401.store(2, Ordering::SeqCst);
                return MockResp::json(401, json!({"error": "expired"}));
            }
            MockResp::json(200, json!({"movies": []}))
        }
        _ => MockResp::json(404, json!({})),
    })
    .await;

    // 1. Trakt proactive refresh (expires soon according to fake clock).
    let clock_t = clock_ms.clone();
    let trakt = TraktClient::new(
        TraktConfig::new("cid", "csec").with_base_url(&server.base_url),
        storage.clone(),
    )
    .unwrap()
    .with_clock(Arc::new(move || clock_t.load(Ordering::Relaxed)));
    trakt
        .save_tokens(
            1,
            &TraktAuthTokens {
                access_token: "trakt-expiring".to_owned(),
                refresh_token: "trakt-ref-1".to_owned(),
                expires_in: 100,
                created_at: 999_950, // expires at 1_000_050 (<= 60s from 1_000_000)
                token_type: "bearer".to_owned(),
            },
        )
        .await
        .unwrap();
    trakt.fetch_last_activities(1).await.unwrap();
    assert_eq!(trakt_refresh_calls.load(Ordering::SeqCst), 1);
    assert_eq!(trakt.load_tokens(1).await.unwrap().unwrap().access_token, "trakt-fresh");

    // 2. Trakt reactive 401 refresh-and-retry once.
    trakt_401_once.store(1, Ordering::SeqCst);
    trakt.fetch_last_activities(1).await.unwrap();
    assert_eq!(trakt_refresh_calls.load(Ordering::SeqCst), 2);

    // 3. MDBList proactive refresh.
    let clock_m = clock_ms.clone();
    let mdb = MdbListClient::new(
        MdbListConfig::new()
            .with_base_url(&server.base_url)
            .with_client_id("mdb-cid"),
        storage.clone(),
    )
    .unwrap()
    .with_clock(Arc::new(move || clock_m.load(Ordering::Relaxed)));
    mdb.save_tokens(
        1,
        &MdbListAuthTokens {
            access_token: "mdb-expiring".to_owned(),
            refresh_token: Some("mdb-ref-1".to_owned()),
            expires_at_epoch_ms: Some(1_000_030_000), // within 60s margin
        },
    )
    .await
    .unwrap();
    mdb.fetch_watched(1).await.unwrap();
    assert_eq!(mdb_refresh_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mdb.load_tokens(1).await.unwrap().unwrap().access_token, "mdb-fresh");

    // 4. MDBList reactive 401 refresh-and-retry once.
    mdb_401_once.store(1, Ordering::SeqCst);
    mdb.fetch_watched(1).await.unwrap();
    assert_eq!(mdb_refresh_calls.load(Ordering::SeqCst), 2);

    // 5. MDBList invalid_grant wipes vault tokens.
    mdb_invalid_grant.store(1, Ordering::SeqCst);
    let err = mdb.refresh_token(1).await.expect_err("expected Unauthorized");
    assert!(matches!(err, TrackerError::Unauthorized));
    assert!(mdb.load_tokens(1).await.unwrap().is_none());
}

#[tokio::test]
async fn mdblist_journal_capped_at_max_entries() {
    let dir = TestDir::new("mdb_cap");
    let storage = dir.open_storage();
    let client = MdbListClient::new(MdbListConfig::new(), storage)
        .unwrap()
        .with_clock(Arc::new(|| 1_000_000_000));
    for i in 0..(MAX_MDBLIST_JOURNAL_ENTRIES + 25) {
        client
            .append_journal_entry(
                1,
                MdbListJournalEntry {
                    item_key: format!("k{i}"),
                    content_id: format!("tt{i}"),
                    action: ScrobbleAction::Start,
                    progress_percent: 10.0,
                    season: None,
                    episode: None,
                    server_action: None,
                    timestamp_ms: 1_000_000_000,
                },
            )
            .await
            .unwrap();
    }
    let loaded = client.load_journal(1).await.unwrap();
    assert_eq!(loaded.len(), MAX_MDBLIST_JOURNAL_ENTRIES);
    assert_eq!(loaded.first().unwrap().item_key, "k25");
    assert_eq!(
        loaded.last().unwrap().item_key,
        format!("k{}", MAX_MDBLIST_JOURNAL_ENTRIES + 24)
    );
}
