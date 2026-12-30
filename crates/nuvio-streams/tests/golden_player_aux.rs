use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use encoding_rs::{KOI8_R, MACINTOSH, SHIFT_JIS, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252, WINDOWS_1255, WINDOWS_1256};
use nuvio_streams::addons::AddonClient;
use nuvio_streams::skip::*;
use nuvio_streams::subtitles::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ---------------------------------------------------------------------------
// Minimal in-process HTTP/1.1 mock server (supports binary bodies, HEAD, Range)
// ---------------------------------------------------------------------------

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
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockResp {
    fn json(status: u16, body: impl Into<String>) -> Self {
        let bytes = body.into().into_bytes();
        Self {
            status,
            reason: "OK",
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: bytes,
        }
    }

    fn head(status: u16, headers: Vec<(&str, String)>) -> Self {
        Self {
            status,
            reason: "OK",
            headers: headers.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
            body: Vec::new(),
        }
    }

    fn partial(bytes: Vec<u8>, total: u64, start: u64, end: u64) -> Self {
        Self {
            status: 206,
            reason: "Partial Content",
            headers: vec![
                ("Content-Type".to_owned(), "application/octet-stream".to_owned()),
                ("Accept-Ranges".to_owned(), "bytes".to_owned()),
                ("Content-Range".to_owned(), format!("bytes {start}-{end}/{total}")),
            ],
            body: bytes,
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
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("local addr");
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
                    if let Some(req) = read_request(&mut stream).await {
                        let is_head = req.method == "HEAD";
                        req_log.lock().unwrap().push(req.clone());
                        let resp = handler(req);
                        let mut header_block = format!("HTTP/1.1 {} {}\r\n", resp.status, resp.reason);
                        let mut has_cl = false;
                        for (k, v) in &resp.headers {
                            if k.eq_ignore_ascii_case("content-length") {
                                has_cl = true;
                            }
                            header_block.push_str(&format!("{k}: {v}\r\n"));
                        }
                        if !has_cl {
                            header_block.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
                        }
                        header_block.push_str("Connection: close\r\n\r\n");
                        let _ = stream.write_all(header_block.as_bytes()).await;
                        if !is_head && !resp.body.is_empty() {
                            let _ = stream.write_all(&resp.body).await;
                        }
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

    fn recorded(&self) -> Vec<RecordedReq> {
        self.requests.lock().unwrap().clone()
    }
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<RecordedReq> {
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
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let end = (header_end + content_len).min(buf.len());
    let body = String::from_utf8_lossy(&buf[header_end..end]).into_owned();
    Some(RecordedReq {
        method,
        target,
        headers,
        body,
    })
}

// ---------------------------------------------------------------------------
// 1. Chapters, regex classifiers & duration sanity guards
// ---------------------------------------------------------------------------

#[test]
fn chapter_skip_intervals_classify_and_guard_durations() {
    let chapters = vec![
        MpvChapter::from_mpv_seconds(0.0, "Previously on Nuvio").unwrap(),
        MpvChapter::from_mpv_seconds(60.0, "Intro").unwrap(),
        MpvChapter::from_mpv_seconds(90.0, "OP 1 - Cruel Angel").unwrap(),
        MpvChapter::from_mpv_seconds(180.0, "The Opening").unwrap(),
        MpvChapter::from_mpv_seconds(1200.0, "Alternate Ending").unwrap(),
        MpvChapter::from_mpv_seconds(1300.0, "ED Theme - Fly Me").unwrap(),
        MpvChapter::from_mpv_seconds(1390.0, "Next Episode Preview").unwrap(),
        MpvChapter::from_mpv_seconds(1415.0, "Post-Credits Scene").unwrap(),
    ];
    let intervals = ChapterSkipIntervals::from_chapters(&chapters, 1_440_000);
    let types: Vec<&str> = intervals.iter().map(|i| i.interval_type.as_str()).collect();
    assert_eq!(types, vec!["recap", "intro", "outro", "preview", "post-credits"]);
    assert_eq!(intervals[1].start_time, 90.0); // "Intro" suppressed because explicit OP exists
    assert_eq!(intervals[1].end_time, 180.0);
    assert_eq!(intervals[3].start_time, 1390.0);
    assert_eq!(intervals[4].start_time, 1415.0);

    // Without explicit OP, "Intro" promotes to opening/intro.
    let intro_only = vec![
        MpvChapter::new(0, "Intro"),
        MpvChapter::new(45_000, "Act 1"),
        MpvChapter::new(1_200_000, "End Credits"),
    ];
    let promoted = ChapterSkipIntervals::from_chapters(&intro_only, 1_800_000);
    assert_eq!(promoted.len(), 2);
    assert_eq!(promoted[0].interval_type, "intro");
    assert_eq!(promoted[1].interval_type, "outro");
    assert_eq!(promoted[1].end_time - promoted[1].start_time, 600.0); // credits allow up to 900s

    // Single-chapter movie must never be marked as intro/outro.
    assert!(ChapterSkipIntervals::from_chapters(&[MpvChapter::new(0, "Intro")], 7_200_000).is_empty());

    // Duration sanity guards: < 5s and > 240s (OP/recap) and > 900s (credits) rejected.
    let bad_durations = vec![
        MpvChapter::new(0, "Opening"),       // 3s -> too short
        MpvChapter::new(3_000, "Recap"),     // 300s -> exceeds 240s
        MpvChapter::new(303_000, "Credits"), // 1000s -> exceeds 900s
        MpvChapter::new(1_303_000, "Done"),
    ];
    assert!(ChapterSkipIntervals::from_chapters(&bad_durations, 1_400_000).is_empty());
}

// ---------------------------------------------------------------------------
// 2. Skip providers (IntroDB, AniSkip v2, Anime-Skip GraphQL, Simkl)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn skip_providers_mock_http_and_submit_validation() {
    let server = MockServer::start(|req| {
        if req.method == "GET" && req.target.starts_with("/segments?imdb_id=tt1234567&season=1&episode=2") {
            MockResp::json(
                200,
                json!({
                    "imdb_id": "tt1234567",
                    "intro": { "start_sec": 30.0, "end_sec": 120.0 },
                    "outro": { "start_ms": 1_200_000, "end_ms": 1_290_000 }
                })
                .to_string(),
            )
        } else if req.method == "GET" && req.target.starts_with("/segments?imdb_id=tt9999999&is_movie=true") {
            MockResp::json(
                200,
                json!({
                    "imdb_id": "tt9999999",
                    "outro": { "start_sec": 6000.0, "end_sec": 6500.0 },
                    "post_credits": { "start_sec": 6400.0, "end_sec": 6480.0 }
                })
                .to_string(),
            )
        } else if req.method == "POST" && req.target == "/submit" {
            let auth = req.headers.get("authorization").map(String::as_str).unwrap_or("");
            if auth != "Bearer secret-key-123" {
                MockResp::json(401, "{}")
            } else if req.body == "{}" {
                MockResp::json(400, r#"{"error":"empty"}"#)
            } else {
                MockResp::json(201, r#"{"ok":true}"#)
            }
        } else if req.method == "GET" && req.target.starts_with("/skip-times/5114/1?") {
            MockResp::json(
                200,
                json!({
                    "found": true,
                    "results": [
                        { "skipType": "op", "interval": { "startTime": 85.0, "endTime": 175.0 } },
                        { "skipType": "ed", "interval": { "startTime": 1320.0, "endTime": 1410.0 } }
                    ]
                })
                .to_string(),
            )
        } else if req.method == "POST" && req.target == "/graphql" {
            assert_eq!(req.headers.get("x-client-id").map(String::as_str), Some("ask-client"));
            if req.body.contains("findShowsByExternalId") {
                MockResp::json(
                    200,
                    json!({
                        "data": { "findShowsByExternalId": [{ "id": "show-42" }] }
                    })
                    .to_string(),
                )
            } else {
                MockResp::json(
                    200,
                    json!({
                        "data": {
                            "findEpisodesByShowId": [
                                {
                                    "season": "1",
                                    "number": "1",
                                    "baseDuration": 1440.0,
                                    "timestamps": [
                                        { "at": 100.0, "type": { "name": "Intro" } }
                                    ]
                                },
                                {
                                    "season": "1",
                                    "number": "1",
                                    "baseDuration": 1440.0,
                                    "timestamps": [
                                        { "at": 90.0, "type": { "name": "Intro" } },
                                        { "at": 180.0, "type": { "name": "Canon" } },
                                        { "at": 1300.0, "type": { "name": "Credits" } }
                                    ]
                                }
                            ]
                        }
                    })
                    .to_string(),
                )
            }
        } else if req.method == "GET" && req.target.starts_with("/search/id?imdb=tt0409591") {
            MockResp::json(
                200,
                json!([{ "type": "anime", "ids": { "simkl": 40001 } }]).to_string(),
            )
        } else if req.method == "GET" && req.target.starts_with("/anime/40001?extended=full&") {
            MockResp::json(
                200,
                json!({
                    "season": 1,
                    "ids": { "mal": "20", "anilist": "20", "imdb": "tt0409591" }
                })
                .to_string(),
            )
        } else {
            MockResp::json(404, "{}")
        }
    })
    .await;

    let client = SkipProviderClient::new(Some(server.base_url.clone()), Some("simkl-id".to_owned()))
        .unwrap()
        .with_aniskip_base_url(&server.base_url)
        .with_animeskip_base_url(&server.base_url)
        .with_simkl_base_url(&server.base_url);

    // IntroDB series + movie post-credits trimming
    let ep_segs = client.fetch_introdb_segments("tt1234567", 1, 2).await.unwrap();
    assert_eq!(ep_segs.len(), 2);
    assert_eq!(ep_segs[0].interval_type, "intro");
    assert_eq!(ep_segs[1].start_time, 1200.0);

    let movie_segs = client.fetch_introdb_movie_segments("tt9999999").await.unwrap();
    assert_eq!(movie_segs.len(), 2);
    assert_eq!(movie_segs[0].interval_type, "movie-credits");
    assert_eq!(movie_segs[0].end_time, 6400.0); // trimmed before post-credits!
    assert_eq!(movie_segs[1].interval_type, "post-credits");

    // IntroDB submit validation (offline rejections before HTTP)
    let bad_req = SubmitIntroRequest::new("tt1234567", 1, 2, 120.0, 90.0, "intro");
    assert!(validate_submit_intro(&bad_req, Some(1400.0)).is_err());
    let too_short = SubmitIntroRequest::new("tt1234567", 1, 2, 10.0, 12.0, "intro");
    assert!(validate_submit_intro(&too_short, Some(1400.0)).is_err());
    let past_end = SubmitIntroRequest::new("tt1234567", 1, 2, 100.0, 150.0, "intro");
    assert!(validate_submit_intro(&past_end, Some(120.0)).is_err());
    let good_req = SubmitIntroRequest::new("tt1234567", 1, 2, 30.0, 115.0, "intro");
    assert!(client.submit_intro("secret-key-123", &good_req, Some(1440.0)).await.unwrap());
    assert!(client.verify_introdb_api_key("secret-key-123").await.unwrap());
    assert!(!client.verify_introdb_api_key("wrong").await.unwrap());

    // AniSkip v2
    let aniskip = client.fetch_aniskip_times("5114", 1, 1440.0).await.unwrap();
    assert_eq!(aniskip.len(), 2);
    assert_eq!(aniskip[0].provider, "aniskip");

    // Anime-Skip GraphQL (open-ended intro dropped, best entry picked, second-half ending kept)
    let animeskip = client
        .fetch_animeskip_times("ask-client", "20", 1, Some(1))
        .await
        .unwrap();
    assert_eq!(animeskip.len(), 2);
    assert_eq!(animeskip[0].interval_type, "op");
    assert_eq!(animeskip[0].end_time, 180.0);
    assert_eq!(animeskip[1].interval_type, "ed");
    assert_eq!(animeskip[1].end_time, f64::MAX);

    // Simkl -> MAL ID resolver
    let mal_id = client.resolve_mal_id("imdb", "tt0409591", Some("anime")).await.unwrap();
    assert_eq!(mal_id.as_deref(), Some("20"));

    // Confirm Anime-Skip query included episodeLength on AniSkip request
    let recorded = server.recorded();
    assert!(recorded.iter().any(|r| r.target.contains("types=op&types=ed&types=recap") && r.target.contains("episodeLength=1440")));
    let show_lookups = recorded
        .iter()
        .filter(|r| r.body.contains("findShowsByExternalId"))
        .count();
    assert_eq!(show_lookups, 1);
}

// ---------------------------------------------------------------------------
// 3. Merge priority, post-credits protection & 10s skip prompt state machine
// ---------------------------------------------------------------------------

#[test]
fn merge_priority_post_credits_protection_and_prompt_autohide() {
    let chapter_op = SkipInterval::new(10.0, 95.0, "intro", "chapters");
    let api_op = SkipInterval::new(12.0, 98.0, "op", "aniskip");
    let api_recap = SkipInterval::new(0.0, 10.0, "recap", "introdb");
    let api_credits = SkipInterval::new(1200.0, 1380.0, "movie-credits", "introdb");
    let api_post_credits = SkipInterval::new(1320.0, 1370.0, "post-credits", "introdb");

    // Series: chapters win per category, API fills gaps, overlapping credits trimmed before post-credits.
    let series_merged = merge_skip_intervals(
        &[api_op.clone(), api_recap.clone(), api_credits.clone(), api_post_credits.clone()],
        std::slice::from_ref(&chapter_op),
        false,
    );
    let intro = series_merged.iter().find(|i| i.interval_type == "intro").unwrap();
    assert_eq!(intro.provider, "chapters");
    assert!(series_merged.iter().any(|i| i.interval_type == "recap" && i.provider == "introdb"));
    let trimmed_credits = series_merged.iter().find(|i| i.interval_type == "movie-credits").unwrap();
    assert_eq!(trimmed_credits.end_time, 1320.0);

    // Movie: API takes full priority over chapters.
    let movie_merged = merge_skip_intervals(
        &[api_credits.clone(), api_post_credits.clone()],
        &[SkipInterval::new(1190.0, 1400.0, "outro", "chapters")],
        true,
    );
    assert_eq!(movie_merged.len(), 2);
    assert_eq!(movie_merged[0].provider, "introdb");
    assert_eq!(movie_merged[0].end_time, 1320.0);

    // Outro skip action stops at post-credits scene start instead of jumping past it.
    let outro = SkipInterval::new(1200.0, 1400.0, "outro", "introdb");
    let post = SkipInterval::new(1300.0, 1350.0, "post-credits", "chapters");
    let action = internal_skip_action(&outro, &[outro.clone(), post], 1_400_000).unwrap();
    assert_eq!(action.target_ms, 1_300_000);
    assert!(action.skips_to_post_credits);

    // SkipPromptState: 10s auto-hide pauses when controls visible, provider swap preserves state.
    let mut prompt = SkipPromptState::new();
    prompt.update(Some(&chapter_op), false, 1_440_000);
    assert!(prompt.is_visible());
    assert!(prompt.is_emphasized());
    prompt.tick(6_000);
    assert!(prompt.is_visible());
    assert!((prompt.progress() - 0.6).abs() < 0.01);

    // Controls visible pauses auto-hide progression.
    prompt.update(Some(&api_op), true, 1_440_000);
    prompt.tick(10_000);
    assert!(!prompt.is_auto_hidden());

    // Hidden again -> remaining 4s completes auto-hide.
    prompt.update(Some(&api_op), false, 1_440_000);
    prompt.tick(4_000);
    assert!(prompt.is_auto_hidden());
    assert!(!prompt.is_visible());

    // Switching category resets auto-hide.
    prompt.update(Some(&api_recap), false, 1_440_000);
    assert!(!prompt.is_auto_hidden());
    assert!(prompt.is_visible());
    assert_eq!(prompt.progress(), 0.0);
}

// ---------------------------------------------------------------------------
// 4. PlayerNextEpisodeRules & PlayerStillWatching
// ---------------------------------------------------------------------------

#[test]
fn next_episode_rules_and_still_watching_state_machine() {
    let duration_ms = 1_200_000; // 20 min

    // Short placeholder (< 121s) never triggers next-episode card.
    assert!(!PlayerNextEpisodeRules::should_show_next_episode_card(
        100_000,
        100_000,
        &[],
        NextEpisodeThresholdMode::Percentage,
        97.0,
        0.0,
    ));

    // Percentage clamped to 97..=100% (90% input clamps to 97% = 1_164_000ms).
    assert!(!PlayerNextEpisodeRules::should_show_next_episode_card(
        1_150_000,
        duration_ms,
        &[],
        NextEpisodeThresholdMode::Percentage,
        90.0,
        0.0,
    ));
    assert!(PlayerNextEpisodeRules::should_show_next_episode_card(
        1_164_000,
        duration_ms,
        &[],
        NextEpisodeThresholdMode::Percentage,
        90.0,
        0.0,
    ));

    // Minutes before end clamped to 0..=3.5 min (10 min clamps to 3.5 min = 210_000ms remaining).
    assert!(!PlayerNextEpisodeRules::should_show_next_episode_card(
        989_000,
        duration_ms,
        &[],
        NextEpisodeThresholdMode::MinutesBeforeEnd,
        99.0,
        10.0,
    ));
    assert!(PlayerNextEpisodeRules::should_show_next_episode_card(
        990_000,
        duration_ms,
        &[],
        NextEpisodeThresholdMode::MinutesBeforeEnd,
        99.0,
        10.0,
    ));

    // Outro ending near file end fires at outro start.
    let outro = SkipInterval::new(1100.0, 1198.0, "outro", "introdb");
    assert!(PlayerNextEpisodeRules::should_show_next_episode_card(
        1_100_000,
        duration_ms,
        std::slice::from_ref(&outro),
        NextEpisodeThresholdMode::Percentage,
        98.0,
        0.0,
    ));

    // Post-credits scene delays card until after post-credits scene ends.
    let outro_pc = SkipInterval::new(1050.0, 1120.0, "outro", "introdb");
    let pc = SkipInterval::new(1120.0, 1185.0, "post-credits", "chapters");
    assert!(!PlayerNextEpisodeRules::should_show_next_episode_card(
        1_150_000,
        duration_ms,
        &[outro_pc.clone(), pc.clone()],
        NextEpisodeThresholdMode::Percentage,
        97.0,
        0.0,
    ));
    assert!(PlayerNextEpisodeRules::should_show_next_episode_card(
        1_186_000,
        duration_ms,
        &[outro_pc, pc],
        NextEpisodeThresholdMode::Percentage,
        97.0,
        0.0,
    ));

    // Swipe-right dismiss > 8px.
    assert!(!should_dismiss_next_episode_swipe(8.0));
    assert!(should_dismiss_next_episode_swipe(8.1));

    // Episode resolution sorts by (season, episode).
    let eps = vec![
        NextEpisodeInfo {
            video_id: "e2".to_owned(),
            season: Some(1),
            episode: Some(2),
            title: "Two".to_owned(),
            thumbnail: None,
            overview: None,
            released: Some("2026-01-02".to_owned()),
            has_aired: true,
            is_watched: false,
            unaired_message: None,
        },
        NextEpisodeInfo {
            video_id: "e1".to_owned(),
            season: Some(1),
            episode: Some(1),
            title: "One".to_owned(),
            thumbnail: None,
            overview: None,
            released: Some("2026-01-01".to_owned()),
            has_aired: true,
            is_watched: true,
            unaired_message: None,
        },
    ];
    assert_eq!(
        PlayerNextEpisodeRules::resolve_next_episode(&eps, Some(1), Some(1)).unwrap().video_id,
        "e2"
    );
    assert!(PlayerNextEpisodeRules::has_episode_aired(Some("2026-12-25"), (2026, 12, 25)));
    assert!(!PlayerNextEpisodeRules::has_episode_aired(Some("2026-12-26"), (2026, 12, 25)));
    // Multi-byte UTF-8 regression tests (must never panic on byte-index slicing).
    for utf8_sample in ["éé", "🎉🎉🎉", "日本語", "2026-é1-01", "日本語🎉🎉"] {
        assert!(PlayerNextEpisodeRules::has_episode_aired(Some(utf8_sample), (2026, 12, 25)));
    }

    // PlayerStillWatching: clamped 2..=6, default 3, 60s countdown, manual reset.
    let mut sw = PlayerStillWatching::default();
    assert_eq!(sw.threshold(), 3);
    sw.set_threshold(99);
    assert_eq!(sw.threshold(), 6);
    sw.set_threshold(1);
    assert_eq!(sw.threshold(), 2);

    sw.record_episode_switch(true);
    assert!(!sw.should_enter(true, true));
    sw.record_episode_switch(true);
    assert!(sw.should_enter(true, true));
    assert!(sw.enter_prompt());
    assert_eq!(sw.countdown_remaining_sec(), Some(60));
    assert!(!sw.tick_seconds(59));
    assert_eq!(sw.countdown_remaining_sec(), Some(1));
    assert!(sw.tick_seconds(1));
    assert!(sw.should_exit());

    // Manual resume after pause answers prompt and resets counter.
    sw.record_episode_switch(true);
    sw.record_episode_switch(true);
    assert!(sw.enter_prompt());
    assert!(!sw.on_playback_changed(false));
    assert!(sw.on_playback_changed(true));
    assert_eq!(sw.consecutive_auto_play_count(), 0);
    assert_eq!(sw.countdown_remaining_sec(), None);
}

// ---------------------------------------------------------------------------
// 5. Parental guide client (api.tiffara.com 5 categories + bounded cache)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn parental_guide_maps_five_categories_and_caches() {
    let server = MockServer::start(|req| {
        assert_eq!(req.target, "/titles/tt0133093/parentsGuide");
        MockResp::json(
            200,
            json!({
                "parentsGuide": [
                    { "category": "SEXUAL_CONTENT", "severityBreakdowns": [{ "severityLevel": "none", "voteCount": 50 }, { "severityLevel": "mild", "voteCount": 20 }] },
                    { "category": "VIOLENCE", "severityBreakdowns": [{ "severityLevel": "none", "voteCount": 5 }, { "severityLevel": "severe", "voteCount": 120 }] },
                    { "category": "PROFANITY", "severityBreakdowns": [{ "severityLevel": "none", "voteCount": 10 }, { "severityLevel": "mild", "voteCount": 40 }] },
                    { "category": "ALCOHOL_DRUGS", "severityBreakdowns": [{ "severityLevel": "none", "voteCount": 30 }, { "severityLevel": "mild", "voteCount": 30 }] },
                    { "category": "FRIGHTENING_INTENSE_SCENES", "severityBreakdowns": [{ "severityLevel": "none", "voteCount": 2 }, { "severityLevel": "moderate", "voteCount": 80 }] }
                ]
            })
            .to_string(),
        )
    })
    .await;

    let http = nuvio_core::build_http_client(true, PARENTAL_GUIDE_TIMEOUT).unwrap();
    let client = ParentalGuideClient::with_http_client(http, &server.base_url);
    let guide = client.get_parental_guide("tt0133093:1:1").await.unwrap().unwrap();
    assert_eq!(guide.nudity, None); // none wins (50 > 20)
    assert_eq!(guide.alcohol, None); // tie does not exceed none (30 == 30)
    assert_eq!(guide.violence.as_deref(), Some("severe"));
    assert_eq!(guide.frightening.as_deref(), Some("moderate"));
    assert_eq!(guide.profanity.as_deref(), Some("mild"));

    let warnings = build_parental_warnings(&guide, &ParentalGuideLabels::default());
    assert_eq!(warnings.len(), 3);
    assert_eq!(warnings[0].severity, "Severe");
    assert_eq!(warnings[1].severity, "Moderate");
    assert_eq!(warnings[2].severity, "Mild");

    // Second fetch hits cache.
    let _ = client.get_parental_guide("tt0133093").await.unwrap();
    assert_eq!(server.recorded().len(), 1);
}

// ---------------------------------------------------------------------------
// 6. Subtitle styling & ASS/SSA override matrix
// ---------------------------------------------------------------------------

#[test]
fn ass_override_matrix_and_mpv_properties() {
    let base = SubtitleStyleSettings::default();
    assert_eq!(base.to_mpv_properties("srt").sub_ass_override, AssOverrideMode::No);
    assert_eq!(base.to_mpv_properties("ass").sub_ass_override, AssOverrideMode::No);

    // ASS + use_libass=true + fontSize != 54 -> "scale", sub-pos=100
    let scaled = SubtitleStyleSettings {
        font_size_sp: 27, // 27 * 3 = 81 -> 81/54 = 1.5
        ..base.clone()
    };
    let p_scale = scaled.to_mpv_properties("ass");
    assert_eq!(p_scale.sub_ass_override, AssOverrideMode::Scale);
    assert!((p_scale.sub_scale - 1.5).abs() < 0.0001);
    assert_eq!(p_scale.sub_pos, 100);
    assert_eq!(p_scale.sub_ass_style_overrides, None);

    // ASS + use_libass=false -> "force" + Bold=1/0
    let forced = SubtitleStyleSettings {
        use_libass: false,
        bold: true,
        sdh_enabled: true,
        shadow_enabled: true,
        shadow_opacity: 100,
        shadow_size: 4,
        ..base.clone()
    };
    let p_force = forced.to_mpv_properties("ssa");
    assert_eq!(p_force.sub_ass_override, AssOverrideMode::Force);
    assert_eq!(p_force.sub_ass_style_overrides, Some("Bold=1"));
    assert_eq!(p_force.sub_filter_sdh, "yes");
    assert_eq!(p_force.sub_filter_sdh_harder, "yes");
    assert_eq!(p_force.sub_border_style, "outline-and-shadow");
    assert_eq!(p_force.sub_shadow_color, "#78000000"); // round(255 * 0.47) = 120 = 0x78
    assert_eq!(p_force.sub_blur, 3.0); // clamp(4 * 0.5 + 1.0, 1.5, 4.0)

    // Explicit presets: yes / no / strip / force / scale
    for (preset, expected) in [
        (AssOverrideMode::Force, "force"),
        (AssOverrideMode::Scale, "scale"),
        (AssOverrideMode::Yes, "yes"),
        (AssOverrideMode::No, "no"),
        (AssOverrideMode::Strip, "strip"),
    ] {
        let s = SubtitleStyleSettings {
            ass_override: Some(preset),
            ..base.clone()
        };
        let props = s.to_mpv_properties("ass");
        assert_eq!(props.sub_ass_override, preset);
        let pairs = props.as_pairs();
        assert!(pairs.iter().any(|(k, v)| *k == "sub-ass-override" && v == expected));
    }

    // Shadow with outline disabled triggers glyph guard (outline_size=1, transparent outline color).
    let glyph_guard = SubtitleStyleSettings {
        outline_enabled: false,
        shadow_enabled: true,
        background_color: SubtitleColor::TRANSPARENT,
        ..base
    };
    let p_guard = glyph_guard.to_mpv_properties("srt");
    assert_eq!(p_guard.sub_border_color, "#00000000");
    assert_eq!(p_guard.sub_border_size, 1.0);

    // Multi-byte UTF-8 regression tests for hex parser (must never panic).
    for bad in ["éé", "🎉🎉🎉", "日本語", "#ééé", "#🎉🎉", "#日本語", "éééééé"] {
        assert_eq!(SubtitleColor::parse_hex(bad), None, "input={bad}");
    }
    assert_eq!(SubtitleColor::parse_hex("#112233"), Some(SubtitleColor::new(0xFF, 0x11, 0x22, 0x33)));
    assert_eq!(SubtitleColor::parse_hex("#AA112233"), Some(SubtitleColor::new(0xAA, 0x11, 0x22, 0x33)));
}

// ---------------------------------------------------------------------------
// 7. Synthetic OpenType / TrueType `name` table parser
// ---------------------------------------------------------------------------

fn build_synthetic_sfnt(sig: [u8; 4], records: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
    let mut string_storage = Vec::new();
    let mut encoded_records = Vec::new();
    for (platform_id, name_id, bytes) in records {
        let offset = string_storage.len() as u16;
        let len = bytes.len() as u16;
        string_storage.extend_from_slice(bytes);
        encoded_records.push((*platform_id, *name_id, len, offset));
    }
    let name_header_len = 6 + encoded_records.len() * 12;
    let mut name_table = Vec::with_capacity(name_header_len + string_storage.len());
    name_table.extend_from_slice(&0u16.to_be_bytes()); // format
    name_table.extend_from_slice(&(encoded_records.len() as u16).to_be_bytes());
    name_table.extend_from_slice(&(name_header_len as u16).to_be_bytes());
    for (platform_id, name_id, len, offset) in encoded_records {
        name_table.extend_from_slice(&platform_id.to_be_bytes());
        name_table.extend_from_slice(&1u16.to_be_bytes()); // encodingID
        name_table.extend_from_slice(&0x0409u16.to_be_bytes()); // languageID
        name_table.extend_from_slice(&name_id.to_be_bytes());
        name_table.extend_from_slice(&len.to_be_bytes());
        name_table.extend_from_slice(&offset.to_be_bytes());
    }
    name_table.extend_from_slice(&string_storage);

    let table_offset = 12 + 16;
    let mut sfnt = Vec::with_capacity(table_offset + name_table.len());
    sfnt.extend_from_slice(&sig);
    sfnt.extend_from_slice(&1u16.to_be_bytes()); // numTables
    sfnt.extend_from_slice(&0u16.to_be_bytes());
    sfnt.extend_from_slice(&0u16.to_be_bytes());
    sfnt.extend_from_slice(&0u16.to_be_bytes());
    sfnt.extend_from_slice(b"name");
    sfnt.extend_from_slice(&0u32.to_be_bytes()); // checksum
    sfnt.extend_from_slice(&(table_offset as u32).to_be_bytes());
    sfnt.extend_from_slice(&(name_table.len() as u32).to_be_bytes());
    sfnt.extend_from_slice(&name_table);
    sfnt
}

fn utf16be_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

#[test]
fn opentype_font_parser_prefers_name_id_16_and_handles_truncation() {
    let ttf = build_synthetic_sfnt(
        [0, 1, 0, 0],
        &[
            (3, 1, utf16be_bytes("JetBrains Sans Medium")),
            (3, 16, utf16be_bytes("JetBrains Sans")),
            (1, 16, b"Fallback Mac".to_vec()),
        ],
    );
    assert_eq!(parse_opentype_family_name(&ttf).unwrap(), "JetBrains Sans");

    // Fallback to nameID 1 when nameID 16 absent.
    let (mac_bytes, _, _) = MACINTOSH.encode("Café Sans");
    let otf = build_synthetic_sfnt(*b"OTTO", &[(1, 1, mac_bytes.into_owned())]);
    assert_eq!(parse_opentype_family_name(&otf).unwrap(), "Café Sans");

    // Truncated at every prefix must return Err without panicking.
    for len in 0..ttf.len() {
        assert!(parse_opentype_family_name(&ttf[..len]).is_err());
    }
    assert!(parse_opentype_family_name(b"NOTAFONT12345678").is_err());
}

// ---------------------------------------------------------------------------
// 8. OpenSubtitles 64-bit hash (slices + HTTP HEAD + 2x Range 206 mock)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn opensubtitles_hash_exact_vector_and_http_range_mock() {
    let mut head = vec![0u8; OPENSUBTITLES_HASH_CHUNK_SIZE];
    let mut tail = vec![0u8; OPENSUBTITLES_HASH_CHUNK_SIZE];
    // Write known u64 words that intentionally wrap around u64::MAX.
    head[0..8].copy_from_slice(&u64::MAX.to_le_bytes());
    head[8..16].copy_from_slice(&5u64.to_le_bytes()); // sum = 4
    tail[0..8].copy_from_slice(&10u64.to_le_bytes());
    let file_size: u64 = 1_000_000;
    let expected = format!("{:016x}", file_size.wrapping_add(4).wrapping_add(10));
    assert_eq!(
        compute_opensubtitles_hash_from_slices(file_size, &head, &tail).unwrap(),
        expected
    );

    // Reject too-small file.
    assert!(compute_opensubtitles_hash_from_slices(100, &head, &tail).is_err());

    let head_clone = head.clone();
    let tail_clone = tail.clone();
    let expected_for_server = expected.clone();
    let server = MockServer::start(move |req| {
        if req.method == "HEAD" && req.target == "/movie.mkv" {
            MockResp::head(
                200,
                vec![
                    ("Accept-Ranges", "bytes".to_owned()),
                    ("Content-Length", file_size.to_string()),
                ],
            )
        } else if req.method == "HEAD" && req.target == "/no-range.mkv" {
            MockResp::head(
                200,
                vec![
                    ("Accept-Ranges", "none".to_owned()),
                    ("Content-Length", file_size.to_string()),
                ],
            )
        } else if req.method == "GET" && req.target == "/movie.mkv" {
            let range = req.headers.get("range").cloned().unwrap_or_default();
            if range == "bytes=0-65535" {
                MockResp::partial(head_clone.clone(), file_size, 0, 65_535)
            } else if range == format!("bytes={}-{}", file_size - 65_536, file_size - 1) {
                MockResp::partial(tail_clone.clone(), file_size, file_size - 65_536, file_size - 1)
            } else {
                MockResp::json(416, "")
            }
        } else if req.method == "GET" && req.target.starts_with("/subtitles/") {
            if req.target.contains("tt0000000") {
                assert!(
                    !req.target.contains("videoHash="),
                    "default public SSRF policy must not hash loopback 127.0.0.1"
                );
                return MockResp::json(200, json!({ "subtitles": [] }).to_string());
            }
            assert!(req.target.contains(&format!("videoHash={expected_for_server}")));
            assert!(req.target.contains(&format!("videoSize={file_size}")));
            MockResp::json(
                200,
                json!({
                    "subtitles": [{ "url": "https://subs.test/en.srt", "lang": "eng", "label": "English" }]
                })
                .to_string(),
            )
        } else {
            MockResp::json(404, "{}")
        }
    })
    .await;

    let addon_client = AddonClient::new().unwrap();
    // Default public SSRF policy blocks loopback 127.0.0.1 URLs.
    assert_eq!(
        compute_opensubtitles_hash_http(
            addon_client.http_client(),
            &format!("{}/movie.mkv", server.base_url),
            &[],
        )
        .await
        .unwrap(),
        None
    );
    let (_, default_extras) = fetch_online_subtitles(
        &addon_client,
        &format!("{}/manifest.json", server.base_url),
        "movie",
        "tt0000000",
        Some(&format!("{}/movie.mkv", server.base_url)),
        &[],
        SubtitleLookupExtras::default(),
    )
    .await
    .unwrap();
    assert_eq!(default_extras.video_hash, None);

    let got = compute_opensubtitles_hash_http_with_policy(
        addon_client.http_client(),
        &format!("{}/movie.mkv", server.base_url),
        &[],
        true,
    )
    .await
    .unwrap();
    assert_eq!(got, Some((expected.clone(), file_size)));

    let no_range = compute_opensubtitles_hash_http_with_policy(
        addon_client.http_client(),
        &format!("{}/no-range.mkv", server.base_url),
        &[],
        true,
    )
    .await
    .unwrap();
    assert_eq!(no_range, None);

    let movie_url = format!("{}/movie.mkv", server.base_url);
    let (subs, extras) = fetch_online_subtitles_with_policy(
        &addon_client,
        &format!("{}/manifest.json", server.base_url),
        "movie",
        "tt0133093",
        Some((movie_url.as_str(), &[])),
        SubtitleLookupExtras::default(),
        true,
    )
    .await
    .unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(extras.video_hash.as_deref(), Some(expected.as_str()));
    assert_eq!(extras.video_size, Some(file_size));
}

// ---------------------------------------------------------------------------
// 9. SubtitleCharsetDetector, Ktuvit Hebrew repair, SDH & Delay
// ---------------------------------------------------------------------------

#[test]
fn charset_detector_ktuvit_hebrew_sdh_and_delay() {
    let polish = "1\n00:00:01,000 --> 00:00:03,000\nZażółć gęślą jaźń, proszę.\nŁódź i Kraków są piękne.\n";
    let mut with_bom = vec![0xEF, 0xBB, 0xBF];
    with_bom.extend_from_slice(polish.as_bytes());
    assert_eq!(SubtitleCharsetDetector::decode(&with_bom, None), polish);

    let mut utf16be_bom = vec![0xFE, 0xFF];
    utf16be_bom.extend("Привет, мир!".encode_utf16().flat_map(u16::to_be_bytes));
    assert_eq!(SubtitleCharsetDetector::decode(&utf16be_bom, None), "Привет, мир!");

    let mut utf16le_bom = vec![0xFF, 0xFE];
    utf16le_bom.extend("Привет, мир!".encode_utf16().flat_map(u16::to_le_bytes));
    assert_eq!(SubtitleCharsetDetector::decode(&utf16le_bom, None), "Привет, мир!");

    // Windows-1256 Arabic
    let arabic = "1\n00:00:01,000 --> 00:00:04,000\nمرحبا، كيف حالك اليوم؟\nهذه فكرة جيدة جدا.\n";
    let (ar_bytes, _, _) = WINDOWS_1256.encode(arabic);
    assert_eq!(SubtitleCharsetDetector::decode(&ar_bytes, Some("ar")), arabic);
    assert_eq!(SubtitleCharsetDetector::decode(&ar_bytes, None), arabic);

    // Windows-1251 & KOI8-R Cyrillic
    let russian = "1\n00:00:01,000 --> 00:00:04,000\nПривет, как дела сегодня?\nЭто очень хорошая новость.\nМы поедем завтра утром.\n";
    let (ru_1251, _, _) = WINDOWS_1251.encode(russian);
    let (ru_koi8, _, _) = KOI8_R.encode(russian);
    assert_eq!(SubtitleCharsetDetector::decode(&ru_1251, Some("ru")), russian);
    assert_eq!(SubtitleCharsetDetector::decode(&ru_1251, None), russian);
    assert_eq!(SubtitleCharsetDetector::decode(&ru_koi8, Some("rus")), russian);

    // Shift-JIS Japanese
    let japanese = "1\n00:00:01,000 --> 00:00:04,000\nこんにちは、元気ですか？\nそれはとてもいい考えですね。\n";
    let (jp_bytes, _, _) = SHIFT_JIS.encode(japanese);
    assert_eq!(SubtitleCharsetDetector::decode(&jp_bytes, Some("ja")), japanese);
    assert_eq!(SubtitleCharsetDetector::decode(&jp_bytes, None), japanese);

    // Windows-1250 Polish
    let (pl_bytes, _, _) = WINDOWS_1250.encode(polish);
    assert_eq!(SubtitleCharsetDetector::decode(&pl_bytes, Some("pol")), polish);

    // Ktuvit Hebrew double-encoding #1: Windows-1255 bytes interpreted as Windows-1252, saved as UTF-8.
    let hebrew = "1\n00:00:01,000 --> 00:00:03,000\nשלום, מה שלומך היום?\nזה רעיון טוב מאוד.\nנלך מחר בבוקר לים.\n";
    let (he_win1255, _, _) = WINDOWS_1255.encode(hebrew);
    let (mojibake_win1252, _) = WINDOWS_1252.decode_without_bom_handling(&he_win1255);
    assert_ne!(mojibake_win1252.as_ref(), hebrew);
    assert_eq!(
        SubtitleCharsetDetector::decode(mojibake_win1252.as_bytes(), Some("heb")),
        hebrew
    );
    // Must not rewrite when explicit non-Hebrew hint is passed.
    assert_eq!(
        SubtitleCharsetDetector::decode(mojibake_win1252.as_bytes(), Some("es")),
        mojibake_win1252.as_ref()
    );

    // Ktuvit Hebrew double-encoding #2: UTF-8 Hebrew bytes interpreted as Windows-1252, saved as UTF-8.
    let (mojibake_utf8_as_latin1, _) = WINDOWS_1252.decode_without_bom_handling(hebrew.as_bytes());
    assert_ne!(mojibake_utf8_as_latin1.as_ref(), hebrew);
    assert_eq!(
        repair_ktuvit_hebrew_if_needed(&mojibake_utf8_as_latin1, Some("he")),
        hebrew
    );

    // SDH filter strips [music], (sighs), （laughs）, ♪...♪, speaker labels; preserves (1999).
    let sdh_input = "[music]\nJOHN: Hello (sighs) ♪ la la ♪\n(1999) (laughs)\n- JANE: Hi!\n-";
    assert_eq!(strip_sdh(sdh_input).as_deref(), Some("Hello\n(1999)\n- Hi!"));
    assert_eq!(strip_sdh("[applause]\n♪ ♪"), None);

    // Delay controller: ±100ms, clamped [-60_000, +60_000], cancels_autosync = true.
    let mut delay = SubtitleDelayController::new(0);
    let fwd = delay.step_forward();
    assert_eq!(fwd.delay_ms, 100);
    assert!(fwd.cancels_autosync);
    assert!((fwd.mpv_sub_delay_secs() - 0.1).abs() < 1e-9);
    let bwd = delay.step_backward();
    assert_eq!(bwd.delay_ms, 0);
    assert!(bwd.cancels_autosync);
    assert_eq!(delay.adjust_by(100_000).delay_ms, 60_000);
    assert_eq!(delay.adjust_by(-200_000).delay_ms, -60_000);
    let cap = capture_cue_offset(10_000, 12_500); // 12500 - 10000 - 300 = 2200ms
    assert_eq!(cap.delay_ms, 2_200);
    assert!(cap.cancels_autosync);
}
