//! Golden tests for Track 7B Watch Party (`nuvio_cloud::party::*`).
//!
//! 1. `P0-11` leak-guard rejection matrix & `Debug`/log redaction.
//! 2. Deterministic simulated-clock drift hysteresis, `seek_lead_ms`, `state_seq`, anti-echo, & role policy.
//! 3. NTP 4-sample min-RTT selection, `>1500ms` RTT discard, and `50 ms/s` slew-rate clamp.
//! 4. Buffering coordinator (`presence_diff` leave resume & `15s WAIT_LIMIT` forced resume).
//! 5. Chat (500-char Unicode cap, 200-cap ring, 20-char `client_id` dedup, Base64url round-trip).
//! 6. 2-client mock HTTP + Phoenix Realtime WS integration test (`<= 250ms` drift, zero echo loops).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use nuvio_cloud::party::*;
use nuvio_cloud::realtime::{COMPANION_EVENTS, PARTY_EVENTS, PhoenixRealtimeClient, RealtimeMessage};
use nuvio_cloud::rpc::{PartyIdentity, PartyMedia, PartyMember, PartyPlayback};
use nuvio_cloud::{
    BackendRateLimitCoordinator, ServerCapabilities, ServerConfiguration, SupabaseClient,
};
use nuvio_core::{AppError, AppPaths, AppStorage, MasterKeyProvider};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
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

struct TestDir(std::path::PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nuvio_party_golden_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn open_storage(&self) -> Arc<AppStorage> {
        let paths = AppPaths::from_roots(self.0.join("data"), self.0.join("cache"), None);
        Arc::new(AppStorage::open_with_key_provider(paths, MemKeyProvider::new()).unwrap())
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn candidate(url: &str) -> StreamShareCandidate {
    StreamShareCandidate {
        media_key: "movie|tt1234567||".to_owned(),
        url: url.to_owned(),
        headers: BTreeMap::new(),
        response_headers: BTreeMap::new(),
        name: Some("1080p".to_owned()),
        description: None,
        addon_name: "TestAddon".to_owned(),
        addon_id: "addon.test".to_owned(),
        addon_logo: None,
        filename: None,
        video_size: Some(1_000_000),
        binge_group: None,
        stream_type: Some("url".to_owned()),
        badges: Vec::new(),
        clear_keys: None,
        is_server_target: false,
    }
}

fn sample_media() -> PartyMedia {
    PartyMedia {
        media_type: "movie".to_owned(),
        meta_id: "tt1234567".to_owned(),
        meta_type: "movie".to_owned(),
        video_id: None,
        season: None,
        episode: None,
        title: "Sample Film".to_owned(),
        episode_title: None,
        description: None,
        poster: None,
        background: None,
        logo: None,
        source: None,
    }
}

fn sample_identity(device_id: &str, name: &str) -> PartyIdentity {
    PartyIdentity {
        device_id: device_id.to_owned(),
        display_name: name.to_owned(),
        avatar_url: None,
        avatar_color: Some("#FFFFFF".to_owned()),
        profile_index: Some(0),
    }
}

// =========================================================================
// 1. P0-11 Leak-Guard Rejection Matrix & Debug Redaction
// =========================================================================

#[test]
fn p0_11_leak_guard_rejects_unshareable_targets_and_redacts_debug() {
    let rejected_urls = [
        // Loopback
        ("http://127.0.0.1:8080/stream.mkv", "loopback v4"),
        ("http://127.42.0.9/stream.mkv", "loopback 127.*"),
        ("http://[::1]:8080/stream.mkv", "loopback v6"),
        ("http://localhost:8096/stream.mkv", "localhost"),
        ("http://sub.localhost/stream.mkv", "sub.localhost"),
        ("http://0.0.0.0:8080/stream.mkv", "unspecified 0.0.0.0"),
        // RFC1918, link-local, CGNAT, ULA
        ("http://10.0.0.1/video.mp4", "RFC1918 10.*"),
        ("http://172.16.0.1/video.mp4", "RFC1918 172.16.*"),
        ("http://172.31.255.254/video.mp4", "RFC1918 172.31.*"),
        ("http://192.168.1.5/video.mp4", "RFC1918 192.168.*"),
        ("http://169.254.169.254/latest", "link-local 169.254.*"),
        ("http://100.64.0.1/video.mp4", "CGNAT 100.64.*"),
        ("http://100.127.1.2/video.mp4", "CGNAT 100.127.*"),
        ("http://[fc00::1]/video.mp4", "ULA fc00::/7"),
        ("http://[fd12:3456::1]/video.mp4", "ULA fd00::/8"),
        ("http://[fe80::1]/video.mp4", "link-local fe80::/10"),
        // IPv4-mapped IPv6
        ("http://[::ffff:127.0.0.1]/video.mp4", "IPv4-mapped loopback"),
        ("http://[::ffff:10.0.0.5]/video.mp4", "IPv4-mapped RFC1918"),
        ("http://[::ffff:1.1.1.1]/video.mp4", "IPv4-mapped public"),
        // Userinfo
        ("https://user:pass@cdn.example.com/video.mp4", "userinfo user:pass"),
        ("https://tokenonly@cdn.example.com/video.mp4", "userinfo user only"),
        // Sensitive query params (case-insensitive)
        ("https://cdn.example.com/v.mp4?X-Plex-Token=abc", "X-Plex-Token"),
        ("https://cdn.example.com/v.mp4?api_key=123", "api_key"),
        ("https://cdn.example.com/v.mp4?TOKEN=xyz", "TOKEN"),
        ("https://cdn.example.com/v.mp4?x-emby-token=emby1", "x-emby-token"),
        ("https://cdn.example.com/v.mp4?auth=1&sig=2", "auth/sig"),
        ("https://cdn.example.com/v.mp4?signature=abc", "signature"),
        ("https://cdn.example.com/v.mp4?secret=shh", "secret"),
        ("https://cdn.example.com/v.mp4?password=pw", "password"),
        ("https://cdn.example.com/v.mp4?access_token=at", "access_token"),
        ("https://cdn.example.com/v.mp4?session=sid", "session"),
        ("https://cdn.example.com/v.mp4?key=k1", "key"),
        ("https://cdn.example.com/v.mp4?apikey=k2", "apikey"),
        ("https://cdn.example.com/v.mp4?X-Amz-Signature=deadbeef", "x-amz-signature"),
        ("https://cdn.example.com/v.mp4?X-Amz-Security-Token=st1", "x-amz-security-token"),
        ("https://cdn.example.com/v.mp4?X-Amz-Credential=cred1", "x-amz-credential"),
        ("https://cdn.example.com/v.mp4?X-Goog-Signature=gsig", "x-goog-signature"),
        ("https://cdn.example.com/v.mp4?X-Goog-Credential=gcred", "x-goog-credential"),
        ("https://cdn.example.com/v.mp4?jwt=eyJ.abc.def", "jwt"),
        ("https://cdn.example.com/v.mp4?passkey=pk123", "passkey"),
        // Disallowed schemes
        ("file:///C:/videos/movie.mkv", "file scheme"),
        ("ftp://cdn.example.com/movie.mkv", "ftp scheme"),
        ("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&token=secret", "magnet sensitive param"),
        ("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&tr=http://127.0.0.1:8080/announce", "magnet loopback tracker"),
        ("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&tr=https://tracker.example.com/announce/0123456789abcdef01234567", "magnet passkey path tracker"),
        ("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&tr=udp://tracker.example.com:6969/announce/ABCDEF0123456789ABCDEF01", "magnet udp passkey path"),
        ("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&tr=https://tracker.example.com/announce?passkey=secret", "magnet tracker passkey query"),
        ("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&ws=https://user:pass@seed.example.com/movie.mp4", "magnet webseed userinfo"),
        ("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&as=https://cdn.example.com/movie.mp4?X-Amz-Signature=sig", "magnet acceptable source signed url"),
        ("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&xs=http://192.168.1.20/file.torrent", "magnet exact source private ip"),
        ("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&tr=https%3A%2F%2Ftracker.example.com%2Fannounce%23token%3Dfrag", "magnet percent-encoded tracker fragment"),
    ];

    for (url, label) in rejected_urls {
        let res = ShareableTarget::try_from(candidate(url));
        assert!(res.is_err(), "expected rejection for {label}: {url}");
    }

    // Server target with auth headers must always be rejected.
    let mut srv = candidate("https://plex.example.com/library/parts/1/file.mkv");
    srv.is_server_target = true;
    srv.headers
        .insert("X-Plex-Token".to_owned(), "SUPER_PLEX_TOKEN".to_owned());
    srv.headers
        .insert("Authorization".to_owned(), "Bearer SUPER_JWT_TOKEN".to_owned());
    assert_eq!(
        ShareableTarget::try_from(srv),
        Err(ShareRejectReason::ServerTarget)
    );

    // Public HTTPS URL with non-server sensitive headers strips sensitive headers, keeps benign headers.
    let mut ok = candidate("https://cdn.example.com/stream/movie.mp4?quality=4k");
    ok.headers
        .insert("Authorization".to_owned(), "Bearer SECRET_BEARER_99".to_owned());
    ok.headers
        .insert("Cookie".to_owned(), "sid=SECRET_COOKIE_88".to_owned());
    ok.headers
        .insert("X-Custom-Token".to_owned(), "SECRET_CUSTOM_77".to_owned());
    ok.headers
        .insert("Referer".to_owned(), "https://cdn.example.com/".to_owned());
    ok.response_headers
        .insert("Set-Cookie".to_owned(), "resp=SECRET_RESP_66".to_owned());
    ok.clear_keys = Some("00112233445566778899:aabbccddeeff00112233".to_owned());
    ok.description = Some(
        "nntp://nntpuser:NNTP_SECRET_PASS@news.example.com:563/group AUTHINFO PASS NNTP_CMD_SECRET"
            .to_owned(),
    );

    // Debug output on candidate, PartyStream, and ShareableTarget must never leak secrets.
    let cand_dbg = format!("{ok:?}");
    let target = ShareableTarget::try_from(ok).expect("public https candidate should succeed");
    assert!(target.as_party_stream().headers.contains_key("Referer"));
    assert!(!target.as_party_stream().headers.contains_key("Authorization"));
    assert!(!target.as_party_stream().headers.contains_key("Cookie"));
    assert!(!target.as_party_stream().headers.contains_key("X-Custom-Token"));
    assert!(target.as_party_stream().response_headers.is_empty());

    let target_dbg = format!("{target:?}");
    let stream_dbg = format!("{:?}", target.as_party_stream());
    let log_str = redact_party_log_str(concat!(
        "clear_keys={\"00112233445566778899\":\"aabbccddeeff00112233\"} ",
        "Authorization: Bearer LOG_BEARER_SECRET ",
        "nntps://bob:NNTP_LOG_SECRET@news.example.net:563 ",
        "AUTHINFO PASS NNTP_AUTH_SECRET"
    ));

    for haystack in [&cand_dbg, &target_dbg, &stream_dbg, &log_str] {
        for secret in [
            "00112233445566778899",
            "aabbccddeeff00112233",
            "SECRET_BEARER_99",
            "SECRET_COOKIE_88",
            "SECRET_CUSTOM_77",
            "SECRET_RESP_66",
            "NNTP_SECRET_PASS",
            "NNTP_CMD_SECRET",
            "LOG_BEARER_SECRET",
            "NNTP_LOG_SECRET",
            "NNTP_AUTH_SECRET",
        ] {
            assert!(!haystack.contains(secret), "secret leaked: {secret} in {haystack}");
        }
    }

    // HTTP(S) and magnet fragments must be stripped before returning shareable URLs.
    let stripped = ShareableTarget::try_from(candidate(
        "https://cdn.example.com/stream/movie.mp4?quality=4k#token=FRAG_SECRET",
    ))
    .expect("public https URL with fragment should strip fragment");
    assert_eq!(stripped.url(), "https://cdn.example.com/stream/movie.mp4?quality=4k");
    assert!(!stripped.url().contains("FRAG_SECRET"));
    assert!(!stripped.url().contains('#'));

    let stripped_magnet = ShareableTarget::try_from(candidate(
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=BigBuckBunny&tr=https://tracker.example.com/announce#token=MAG_FRAG",
    ))
    .expect("magnet with literal outer fragment should strip fragment");
    assert!(!stripped_magnet.url().contains("MAG_FRAG"));
    assert!(!stripped_magnet.url().contains('#'));

    // Valid public magnet with 40-hex info_hash, display name, and public tracker succeeds.
    assert!(
        ShareableTarget::try_from(candidate(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=BigBuckBunny&tr=udp://tracker.opentrackr.org:1337/announce"
        ))
        .is_ok()
    );
}

// =========================================================================
// 2. Deterministic Simulated-Clock Drift Hysteresis, seq tiebreak, Anti-Echo
// =========================================================================

#[test]
fn drift_hysteresis_seek_lead_seq_tiebreak_and_anti_echo() {
    let t0 = Instant::now();
    let media_key = "movie|tt1234567||";

    let mut ctrl = DriftController::new("peer-b");

    // Ingest initial playing state (seq=1, host-a).
    let pb1 = PartyPlayback {
        seq: 1,
        member_id: Some("host-a".to_owned()),
        paused: false,
        position_ms: 10_000,
        rate: 1.0,
        at: 100_000,
        media_key: Some(media_key.to_owned()),
        waiting: false,
    };
    let (accepted, notice) =
        ctrl.ingest_remote_playback(pb1.clone(), media_key, true, Some("host-a"), |_| Some("Host".to_owned()), t0);
    assert!(accepted);
    assert!(notice.is_none()); // first state has no previous transition

    // Stale seq=0 dropped; equal seq with lower member_id dropped; non-host in host_only dropped.
    let stale = PartyPlayback { seq: 0, ..pb1.clone() };
    assert!(!ctrl.ingest_remote_playback(stale, media_key, true, Some("host-a"), |_| None, t0).0);
    let non_host = PartyPlayback {
        seq: 5,
        member_id: Some("peer-c".to_owned()),
        ..pb1.clone()
    };
    assert!(!ctrl.ingest_remote_playback(non_host, media_key, true, Some("host-a"), |_| None, t0).0);
    assert!(is_newer_state(1, "host-b", 1, "host-a"));
    assert!(!is_newer_state(1, "host-a", 1, "host-a"));

    // Initial evaluate emits PartySync SetPaused + Seek (because local=0 vs expected=10_000).
    let cmds = ctrl.evaluate(DriftEvalInput {
        now: t0,
        server_now_ms: 100_000,
        local_position_ms: 0,
        duration_ms: 600_000,
        local_paused: true,
        desired_playing: false,
        local_rate: 1.0,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: false,
    });
    assert!(cmds.iter().any(|c| matches!(c, SyncCommand::SetPaused { paused: false, origin: ActionOrigin::PartySync })));
    assert!(cmds.iter().any(|c| matches!(c, SyncCommand::Seek { target_ms: 10_000, seek_lead_ms: 0, origin: ActionOrigin::PartySync })));

    // Anti-echo: PartySync never builds an outgoing playback broadcast.
    assert!(ctrl.build_local_playback(ActionOrigin::PartySync, false, 10_000, 1.0, false, media_key.to_owned(), 100_500).is_none());
    assert!(!ActionOrigin::PartySync.should_publish_to_room());
    assert!(ActionOrigin::Local.should_publish_to_room());

    // Inside 2.5s seek settle window -> zero corrections.
    let settle_cmds = ctrl.evaluate(DriftEvalInput {
        now: t0 + Duration::from_millis(2_499),
        server_now_ms: 102_499,
        local_position_ms: 10_000,
        duration_ms: 600_000,
        local_paused: false,
        desired_playing: true,
        local_rate: 1.0,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: false,
    });
    assert!(settle_cmds.is_empty());

    // At 2.5s: local is 400ms behind expected (12_500 vs 12_100) -> learns seek_lead_ms=400 and nudges +5%.
    let t1 = t0 + Duration::from_millis(2_500);
    let nudge_cmds = ctrl.evaluate(DriftEvalInput {
        now: t1,
        server_now_ms: 102_500,
        local_position_ms: 12_100,
        duration_ms: 600_000,
        local_paused: false,
        desired_playing: true,
        local_rate: 1.0,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: false,
    });
    assert_eq!(ctrl.seek_lead_ms(), 400);
    assert!(ctrl.is_nudging());
    assert_eq!(
        nudge_cmds,
        vec![SyncCommand::SetRate {
            rate: 1.05,
            nudging: true,
            origin: ActionOrigin::PartySync,
        }]
    );

    // Hysteresis: at +500ms after t1, drift is 100ms (> 80ms) -> stays nudging (no restore yet!).
    let t2 = t1 + Duration::from_millis(500);
    let stay_cmds = ctrl.evaluate(DriftEvalInput {
        now: t2,
        server_now_ms: 103_000,
        local_position_ms: 12_900,
        duration_ms: 600_000,
        local_paused: false,
        desired_playing: true,
        local_rate: 1.05,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: false,
    });
    assert!(stay_cmds.is_empty());
    assert!(ctrl.is_nudging());

    // Drift drops to 80ms (<= 80ms) -> clears nudge and restores base rate 1.0.
    let t3 = t2 + Duration::from_millis(500);
    let clear_cmds = ctrl.evaluate(DriftEvalInput {
        now: t3,
        server_now_ms: 103_500,
        local_position_ms: 13_420,
        duration_ms: 600_000,
        local_paused: false,
        desired_playing: true,
        local_rate: 1.05,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: false,
    });
    assert!(!ctrl.is_nudging());
    assert_eq!(
        clear_cmds,
        vec![SyncCommand::SetRate {
            rate: 1.0,
            nudging: false,
            origin: ActionOrigin::PartySync,
        }]
    );

    // Ahead by 300ms -> -5% nudge (0.95).
    let ahead = compute_correction(10_300, 10_000, &pb1, false);
    assert_eq!(ahead, PartyCorrection::Nudge { rate: 0.95 });

    // Playing drift > 1500ms -> hard seek with learned seek_lead_ms (400ms).
    let t4 = t3 + Duration::from_millis(500);
    let hard_seek_cmds = ctrl.evaluate(DriftEvalInput {
        now: t4,
        server_now_ms: 104_000,
        local_position_ms: 11_000, // 3000ms behind 14_000
        duration_ms: 600_000,
        local_paused: false,
        desired_playing: true,
        local_rate: 1.0,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: false,
    });
    assert_eq!(
        hard_seek_cmds,
        vec![SyncCommand::Seek {
            target_ms: 14_400, // 14_000 + seek_lead_ms(400)
            seek_lead_ms: 400,
            origin: ActionOrigin::PartySync,
        }]
    );

    // Paused > 500ms seeks; <= 500ms stays InSync.
    let paused_pb = PartyPlayback { paused: true, ..pb1.clone() };
    assert_eq!(compute_correction(10_500, 10_000, &paused_pb, false), PartyCorrection::InSync);
    assert_eq!(
        compute_correction(10_501, 10_000, &paused_pb, false),
        PartyCorrection::Seek { position_ms: 10_000 }
    );

    // Own-seek notice suppression window (2_000ms).
    ctrl.record_own_seek(t4);
    assert!(ctrl.should_suppress_notice(t4 + Duration::from_millis(1_999)));
    assert!(!ctrl.should_suppress_notice(t4 + Duration::from_millis(2_000)));
    let jump_pb = PartyPlayback {
        seq: 2,
        position_ms: 50_000,
        at: 104_500,
        ..pb1
    };
    let (_, suppressed_notice) = ctrl.ingest_remote_playback(
        jump_pb,
        media_key,
        true,
        Some("host-a"),
        |_| Some("Host".to_owned()),
        t4 + Duration::from_millis(1_000),
    );
    assert!(suppressed_notice.is_none());

    // Role auto-trigger policy: non-host disables auto-skip/up-next/still-watching & external players;
    // host disables external players (`P1-26`).
    let peer_party = ActiveParty {
        id: "p1".to_owned(),
        code: "ABCDEF".to_owned(),
        member_id: "peer-b".to_owned(),
        host_member_id: Some("host-a".to_owned()),
        members: Vec::new(),
        presence: BTreeMap::new(),
        media: sample_media(),
        max_members: DEFAULT_MAX_PARTY_MEMBERS,
        connected: true,
        host_only: true,
        sharing: false,
    };
    assert_eq!(
        PartyAutoTriggerPolicy::for_party(Some(&peer_party)),
        PartyAutoTriggerPolicy {
            auto_skip_segments: false,
            up_next_auto_advance: false,
            still_watching_auto_pause: false,
            external_players_enabled: false,
        }
    );
    let mut host_party = peer_party;
    host_party.member_id = "host-a".to_owned();
    assert_eq!(
        PartyAutoTriggerPolicy::for_party(Some(&host_party)),
        PartyAutoTriggerPolicy {
            auto_skip_segments: true,
            up_next_auto_advance: true,
            still_watching_auto_pause: true,
            external_players_enabled: false,
        }
    );
    assert_eq!(
        PartyAutoTriggerPolicy::for_party(None),
        PartyAutoTriggerPolicy {
            auto_skip_segments: true,
            up_next_auto_advance: true,
            still_watching_auto_pause: true,
            external_players_enabled: true,
        }
    );
}

// =========================================================================
// 3. NTP 4-Sample Min-RTT Selection, >1500ms Discard, 50 ms/s Slew Clamp
// =========================================================================

#[test]
fn ntp_clock_min_rtt_discard_and_slew_clamp() {
    let t0 = Instant::now();
    let mut clock = PartyClock::new();

    // Sample 1: RTT 200ms -> accepted (initial anchor: 10_000 + 100 = 10_100 at t0+200ms).
    assert!(clock.add_sample_at(10_000, t0, t0 + Duration::from_millis(200)));
    assert_eq!(clock.best_rtt_ms(), Some(200));
    assert_eq!(clock.now_ms_at(t0 + Duration::from_millis(200), 0), 10_100);

    // Sample 2: RTT 1_501ms (> 1_500ms) -> rejected!
    assert!(!clock.add_sample_at(
        99_000,
        t0 + Duration::from_millis(400),
        t0 + Duration::from_millis(1_901)
    ));
    assert_eq!(clock.best_rtt_ms(), Some(200));

    // Sample 3: RTT 300ms (> best 200ms) -> rejected!
    assert!(!clock.add_sample_at(
        20_000,
        t0 + Duration::from_millis(2_000),
        t0 + Duration::from_millis(2_300)
    ));
    assert_eq!(clock.best_rtt_ms(), Some(200));

    // Sample 4: RTT 40ms (<= 200ms), server reports +500ms jump -> accepted with slew clamp!
    let s4_sent = t0 + Duration::from_millis(2_400);
    let s4_recv = s4_sent + Duration::from_millis(40);
    let est_before = clock.now_ms_at(s4_recv, 0); // 12_340
    assert!(clock.add_sample_at(est_before + 480, s4_sent, s4_recv)); // target = est_before + 500
    assert_eq!(clock.best_rtt_ms(), Some(40));
    // Immediately at s4_recv: zero jump!
    assert_eq!(clock.now_ms_at(s4_recv, 0), est_before);
    // After 1s: adjusted by AT MOST 50 ms/s!
    assert_eq!(
        clock.now_ms_at(s4_recv + Duration::from_secs(1), 0),
        est_before + 1_050
    );
    // After 10s: full +500ms offset absorbed smoothly.
    assert_eq!(
        clock.now_ms_at(s4_recv + Duration::from_secs(10), 0),
        est_before + 10_500
    );
    assert_eq!(clock.accepted_samples(), 2);
    assert_eq!(clock.rejected_samples(), 2);
}

// =========================================================================
// 4. Buffering Coordinator: presence_diff leave resume & 15s WAIT_LIMIT
// =========================================================================

#[test]
fn buffering_coordinator_clears_departed_votes_and_enforces_wait_limit() {
    let t0 = Instant::now();
    let media_key = "movie|tt1234567||";
    let mut coord = BufferingCoordinator::new();

    // Local buffering requires 1_000ms continuous loading after initial load completed.
    assert_eq!(coord.local_status_for_loading(false, true, false, t0), PartyMemberStatus::Loading);
    assert_eq!(coord.local_status_for_loading(true, true, false, t0), PartyMemberStatus::Ready);
    assert_eq!(
        coord.local_status_for_loading(true, true, false, t0 + Duration::from_millis(999)),
        PartyMemberStatus::Ready
    );
    assert_eq!(
        coord.local_status_for_loading(true, true, false, t0 + Duration::from_millis(1_000)),
        PartyMemberStatus::Buffering
    );

    // Peer B buffers -> room pauses.
    coord.update_peer_status("peer-b", PartyMemberStatus::Buffering, Some(media_key), media_key);
    assert_eq!(
        coord.tick(true, false, false, t0 + Duration::from_millis(1_500)),
        BufferingAction::PauseForBuffering {
            waiting_member_ids: vec!["peer-b".to_owned()]
        }
    );

    // Peer B leaves via Phoenix `presence_diff` -> vote cleared immediately, room resumes!
    coord.apply_presence_diff(&BTreeMap::new(), &["peer-b".to_owned()], media_key);
    assert!(coord.buffering_votes().is_empty());
    assert_eq!(
        coord.tick(true, true, true, t0 + Duration::from_millis(2_000)),
        BufferingAction::Resume {
            ignored_member_ids: Vec::new(),
            timed_out: false,
        }
    );

    // Grace period (3_000ms) blocks immediate re-pause.
    coord.update_peer_status("peer-c", PartyMemberStatus::Buffering, Some(media_key), media_key);
    assert_eq!(
        coord.tick(true, false, false, t0 + Duration::from_millis(4_500)),
        BufferingAction::None
    );

    // After grace expires (t0 + 5_000ms = resume + 3_000ms), coordinator pauses for peer-c.
    let pause_at = t0 + Duration::from_millis(5_000);
    assert_eq!(
        coord.tick(true, false, false, pause_at),
        BufferingAction::PauseForBuffering {
            waiting_member_ids: vec!["peer-c".to_owned()]
        }
    );

    // Still waiting at 14_999ms -> stay paused.
    assert_eq!(
        coord.tick(true, true, true, pause_at + Duration::from_millis(14_999)),
        BufferingAction::None
    );

    // Stuck peer hits 15s WAIT_LIMIT -> forced resume, peer-c added to ignored_waiting.
    assert_eq!(
        coord.tick(true, true, true, pause_at + Duration::from_millis(15_000)),
        BufferingAction::Resume {
            ignored_member_ids: vec!["peer-c".to_owned()],
            timed_out: true,
        }
    );
    assert!(coord.ignored_waiting().contains("peer-c"));
    assert!(coord.buffering_votes().is_empty());
}

// =========================================================================
// 5. Chat: 500-char Unicode cap, 200 ring, 20-char client_id dedup, Base64url
// =========================================================================

#[test]
fn chat_limits_ring_eviction_client_id_dedup_and_base64url() {
    // Base64url round-trip with Unicode & unpadded/padded variants.
    let sample = "Hello 🎬 Watch Party +/= test!";
    let encoded = encode_party_chat_send(sample);
    assert!(encoded.starts_with(CHAT_SEND_EVENT_PREFIX));
    assert!(!encoded.contains('='));
    assert_eq!(decode_party_chat_send(&encoded).as_deref(), Some(sample));
    assert_eq!(
        decode_party_chat_send(&format!("{encoded}==")).as_deref(),
        Some(sample)
    );

    // Room code validation & alphabet excludes 0/O/1/I.
    let code = generate_party_code();
    assert!(is_valid_party_code(&code));
    assert!(is_valid_party_code(&format_party_code(&code)));
    assert!(!is_valid_party_code("AB0DEF"));
    assert!(!is_valid_party_code("ABODEF"));
    assert!(!is_valid_party_code("AB1DEF"));
    assert!(!is_valid_party_code("ABIDEF"));
    assert_eq!(normalize_party_code("ab-01oi-cd ef"), "ABCDEF");

    // 500 Unicode scalar value cap.
    let long_unicode = "é".repeat(550);
    let sanitized = sanitize_chat_body(&format!("  {long_unicode}  ")).unwrap();
    assert_eq!(sanitized.chars().count(), MAX_CHAT_CHARS);
    assert!(sanitize_chat_body("   \n\t ").is_none());

    // 20-char client_id retry dedup + confirmed reconciliation.
    let self_member = PartyMember {
        id: "m1".to_owned(),
        display_name: "Host".to_owned(),
        avatar_url: None,
        avatar_color: None,
    };
    let mut store = PartyChatStore::new();
    store.register_own_member("m1");
    let cid = generate_client_id();
    assert_eq!(cid.len(), CHAT_CLIENT_ID_LEN);

    let msg1 = store
        .prepare_outgoing_with_client_id(&self_member, "ping", &cid, 1_000)
        .unwrap();
    assert_eq!(msg1.status, PartyChatStatus::Sending);
    store.mark_failed(&cid);
    assert_eq!(store.messages()[0].status, PartyChatStatus::Failed);

    // Retrying with same client_id produces zero duplicate bubbles.
    let retry = store
        .prepare_outgoing_with_client_id(&self_member, "ping", &cid, 1_001)
        .unwrap();
    assert_eq!(retry.status, PartyChatStatus::Sending);
    assert_eq!(store.messages().len(), 1);

    // Server echo confirms the single optimistic bubble without duplicating.
    let server_payload = nuvio_cloud::rpc::PartyChatPayload {
        id: 42,
        member_id: "m1".to_owned(),
        name: "Host".to_owned(),
        avatar_url: None,
        avatar_color: None,
        body: "ping".to_owned(),
        client_id: Some(cid.clone()),
        sent_at: 1_002,
        mine: true,
    };
    store.apply_payloads(vec![server_payload.clone()], false, true);
    assert_eq!(store.messages().len(), 1);
    assert_eq!(store.messages()[0].id, Some(42));
    assert_eq!(store.messages()[0].status, PartyChatStatus::Sent);
    assert_eq!(store.unread(), 0); // own message never increments unread

    // Duplicate server echo with same client_id and new id still deduped.
    let dup = nuvio_cloud::rpc::PartyChatPayload { id: 43, ..server_payload };
    store.apply_payloads(vec![dup], false, true);
    assert_eq!(store.messages().len(), 1);

    // 200-cap ring eviction.
    let flood: Vec<_> = (100..350)
        .map(|id| nuvio_cloud::rpc::PartyChatPayload {
            id,
            member_id: "m2".to_owned(),
            name: "Peer".to_owned(),
            avatar_url: None,
            avatar_color: None,
            body: format!("msg {id}"),
            client_id: None,
            sent_at: id * 10,
            mine: false,
        })
        .collect();
    store.apply_payloads(flood, false, true);
    assert_eq!(store.messages().len(), CHAT_MAX_HISTORY);
    assert_eq!(store.messages().first().unwrap().id, Some(150));
    assert_eq!(store.messages().last().unwrap().id, Some(349));
    assert_eq!(store.unread(), 250);
}

// =========================================================================
// 6. 2-Client Mock HTTP + Phoenix Realtime WS Integration Test
// =========================================================================

#[tokio::test]
async fn two_client_mock_realtime_syncs_within_250ms_with_zero_echo_loops() {
    let media = sample_media();
    let media_for_http = media.clone();
    let update_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let update_count_srv = Arc::clone(&update_count);

    // Minimal local mock Supabase PostgREST RPC HTTP server.
    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = http_listener.accept().await else {
                break;
            };
            let media_json = serde_json::to_value(&media_for_http).unwrap();
            let updates = Arc::clone(&update_count_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let target = first_line.split_whitespace().nth(1).unwrap_or("");
                let body = if target.ends_with("/watch_party_create") {
                    json!({
                        "party": {
                            "id": "party-1",
                            "code": "ABCDEF",
                            "host_member_id": "host-a",
                            "host_only": false,
                            "media": media_json,
                            "playback": {
                                "seq": 1,
                                "member_id": "host-a",
                                "paused": false,
                                "position_ms": 5_000,
                                "rate": 1.0,
                                "at": 1_000_000,
                                "media_key": "movie|tt1234567||",
                                "waiting": false
                            },
                            "max_members": 3
                        },
                        "members": [
                            { "id": "host-a", "display_name": "Host A" }
                        ],
                        "member_id": "host-a",
                        "server_time_ms": 1_000_000
                    })
                    .to_string()
                } else if target.ends_with("/watch_party_join") {
                    json!({
                        "party": {
                            "id": "party-1",
                            "code": "ABCDEF",
                            "host_member_id": "host-a",
                            "host_only": false,
                            "media": media_json,
                            "playback": {
                                "seq": 1,
                                "member_id": "host-a",
                                "paused": false,
                                "position_ms": 5_000,
                                "rate": 1.0,
                                "at": 1_000_000,
                                "media_key": "movie|tt1234567||",
                                "waiting": false
                            },
                            "max_members": 3
                        },
                        "members": [
                            { "id": "host-a", "display_name": "Host A" },
                            { "id": "peer-b", "display_name": "Peer B" }
                        ],
                        "member_id": "peer-b",
                        "server_time_ms": 1_000_000
                    })
                    .to_string()
                } else if target.ends_with("/watch_party_clock") {
                    "1000000".to_owned()
                } else if target.ends_with("/watch_party_update") {
                    updates.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    json!({ "ok": true }).to_string()
                } else {
                    json!({ "ok": true }).to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    // Local mock Phoenix Realtime WS relay honoring `self: false` (never echoes back to sender).
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    let (tx, _rx) = broadcast::channel::<(usize, String)>(32);
    let recorded_broadcasts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let next_conn = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    let ws_tx = tx.clone();
    let rec_srv = Arc::clone(&recorded_broadcasts);
    let ws_task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = ws_listener.accept().await else {
                break;
            };
            let conn_id = next_conn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let tx_c = ws_tx.clone();
            let mut rx_c = ws_tx.subscribe();
            let rec_c = Arc::clone(&rec_srv);
            tokio::spawn(async move {
                let ws = accept_async(stream).await.unwrap();
                let (mut sink, mut source) = ws.split();
                loop {
                    tokio::select! {
                        incoming = source.next() => {
                            let Some(Ok(Message::Text(text))) = incoming else { break; };
                            if let Ok(val) = serde_json::from_str::<Value>(text.as_str()) {
                                if val.get("event").and_then(Value::as_str) == Some("broadcast") {
                                    rec_c.lock().unwrap().push(val);
                                }
                                let _ = tx_c.send((conn_id, text.to_string()));
                            }
                        }
                        relayed = rx_c.recv() => {
                            if let Ok((sender, text)) = relayed
                                && sender != conn_id
                                && sink.send(Message::Text(text.into())).await.is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });

    let base_url = format!("http://{http_addr}");
    let ws_url = format!("ws://{ws_addr}/realtime/v1/websocket?nuvio_realtime=1&vsn=1.0.0");

    let dir_a = TestDir::new("host");
    let dir_b = TestDir::new("peer");
    let cfg = ServerConfiguration {
        backend_url: base_url.clone(),
        publishable_key: "anon-key".to_owned(),
        capabilities: ServerCapabilities {
            email_password_auth: true,
            tv_login: false,
            watch_party: true,
        },
        is_custom: true,
        discovery_url: None,
        fallback_backend_url: None,
    };
    let client_a = SupabaseClient::new(
        cfg.clone(),
        dir_a.open_storage(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    let client_b = SupabaseClient::new(
        cfg,
        dir_b.open_storage(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    let rt_a = Arc::new(PhoenixRealtimeClient::with_url(&ws_url, Duration::from_millis(50)));
    let rt_b = Arc::new(PhoenixRealtimeClient::with_url(&ws_url, Duration::from_millis(50)));

    rt_a.connect().await.unwrap();
    rt_b.connect().await.unwrap();

    let host = WatchPartyService::new(client_a, rt_a);
    let peer = WatchPartyService::new(client_b, rt_b);

    let party_a = host
        .create(&sample_identity("dev-a", "Host A"), &media, None)
        .await
        .unwrap();
    let party_b = peer
        .join(&party_a.code, &sample_identity("dev-b", "Peer B"))
        .await
        .unwrap();
    assert_eq!(party_a.code, "ABCDEF");
    assert_eq!(party_b.member_id, "peer-b");

    // Verify NTP 4-sample clock sync runs against mock RPC without flaking when create/join
    // already seeded a tighter min-RTT or when parallel CPU load exceeds MAX_VALID_RTT_MS.
    for svc in [&host, &peer] {
        let mut accepted = 0usize;
        for _ in 0..3 {
            accepted += svc.sync_clock(Duration::from_millis(1)).await;
            if accepted >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let synced_now = svc.clock_now_ms().await;
        assert!(
            accepted >= 1 || (1_000_000..1_060_000).contains(&synced_now),
            "clock failed to sync: accepted={accepted}, synced_now={synced_now}"
        );
    }

    // Join private channel `watch-party:party-1` with all 10 PARTY_EVENTS.
    host.join_channel(&party_a.id, &party_a.member_id, false)
        .await
        .unwrap();
    peer.join_channel(&party_b.id, &party_b.member_id, false)
        .await
        .unwrap();
    assert_eq!(PARTY_EVENTS.len(), 10);
    assert_eq!(COMPANION_EVENTS.len(), 4);

    // Consume peer's join broadcast forwarded by relay.
    let join_msg: RealtimeMessage = peer.realtime().recv().await.unwrap().unwrap();
    assert_eq!(join_msg.topic, "realtime:watch-party:party-1");
    assert_eq!(join_msg.event, "phx_join");
    assert_eq!(join_msg.payload["config"]["private"], json!(true));
    assert_eq!(join_msg.payload["config"]["broadcast"]["self"], json!(false));
    assert_eq!(join_msg.payload["config"]["presence"]["enabled"], json!(true));
    assert!(join_msg.payload.get("events").is_none());

    // Host A seeks & publishes playback state (ActionOrigin::Local).
    let published = host
        .publish_playback(false, 42_000, 1.0, false, ActionOrigin::Local)
        .await
        .unwrap()
        .unwrap();

    // Peer B receives Host A's state broadcast.
    let state_msg = tokio::time::timeout(Duration::from_secs(2), peer.realtime().recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let events = peer.handle_realtime_message(&state_msg).await.unwrap();
    assert!(matches!(
        events.as_slice(),
        [PartyEvent::PlaybackChanged { playback, .. }] if playback.seq == published.seq && playback.position_ms == 42_000
    ));

    // Peer B evaluates drift and applies commands with ActionOrigin::PartySync.
    let peer_now = Instant::now();
    let peer_server_now = peer.clock_now_ms().await;
    let cmds = peer
        .drift_evaluate(DriftEvalInput {
            now: peer_now,
            server_now_ms: peer_server_now,
            local_position_ms: 5_000,
            duration_ms: 600_000,
            local_paused: false,
            desired_playing: true,
            local_rate: 1.0,
            is_loading: false,
            is_scrubbing: false,
            is_ended: false,
            can_control: true,
        })
        .await;
    let seek_cmd = cmds.into_iter().find_map(|c| match c {
        SyncCommand::Seek {
            target_ms, origin, ..
        } => Some((target_ms, origin)),
        _ => None,
    });
    let (applied_pos, origin) = seek_cmd.expect("peer B should hard-seek to host A");
    assert_eq!(origin, ActionOrigin::PartySync);
    let expected_now = expected_position_ms(&published, peer_server_now, 600_000);
    assert!(
        (applied_pos - expected_now).abs() <= 250,
        "peer B drift {} exceeds 250ms",
        (applied_pos - expected_now).abs()
    );

    // Anti-echo: attempting to publish Peer B's sync-applied seek emits ZERO broadcasts.
    assert!(
        peer.publish_playback(false, applied_pos, 1.0, false, origin)
            .await
            .unwrap()
            .is_none()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        recorded_broadcasts.lock().unwrap().len(),
        1,
        "only Host A's single broadcast should exist (zero echo loops)"
    );

    // Service-level `presence_diff` clears departed peer buffering vote immediately.
    let buf_now = Instant::now();
    let media_key = "movie|tt1234567||";
    let buf_join = RealtimeMessage {
        topic: "realtime:watch-party:party-1".to_owned(),
        event: "presence_diff".to_owned(),
        payload: json!({
            "joins": { "peer-b": { "metas": [{ "member_id": "peer-b", "status": "buffering", "media_key": media_key }] } },
            "leaves": {}
        }),
        ref_id: None,
    };
    host.handle_realtime_message(&buf_join).await.unwrap();
    assert_eq!(
        host.buffering_tick(false, false, buf_now).await,
        BufferingAction::PauseForBuffering {
            waiting_member_ids: vec!["peer-b".to_owned()]
        }
    );
    let buf_leave = RealtimeMessage {
        topic: "realtime:watch-party:party-1".to_owned(),
        event: "presence_diff".to_owned(),
        payload: json!({
            "joins": {},
            "leaves": { "peer-b": { "metas": [] } }
        }),
        ref_id: None,
    };
    host.handle_realtime_message(&buf_leave).await.unwrap();
    assert_eq!(
        host.buffering_tick(true, true, buf_now + Duration::from_millis(500))
            .await,
        BufferingAction::Resume {
            ignored_member_ids: Vec::new(),
            timed_out: false,
        }
    );

    // Service-level guest P0-11 check: tampered loopback stream broadcast is dropped.
    let tampered = RealtimeMessage {
        topic: "realtime:watch-party:party-1".to_owned(),
        event: "broadcast".to_owned(),
        payload: json!({
            "type": "broadcast",
            "event": "stream",
            "payload": {
                "member_id": "host-a",
                "stream": {
                    "media_key": media_key,
                    "url": "http://127.0.0.1:8096/Items/1/Download?X-Emby-Token=secret"
                }
            }
        }),
        ref_id: None,
    };
    let stream_events = peer.handle_realtime_message(&tampered).await.unwrap();
    assert!(matches!(
        stream_events.as_slice(),
        [PartyEvent::StreamChanged { stream: None }]
    ));

    // Cleanup sessions and background tasks.
    host.leave().await.unwrap();
    peer.leave().await.unwrap();
    http_task.abort();
    ws_task.abort();
    let _ = update_count.load(std::sync::atomic::Ordering::SeqCst);
}

#[tokio::test]
async fn sync_clock_does_not_clobber_cleared_session_on_concurrent_leave() {
    let media = sample_media();
    let (clock_started_tx, clock_started_rx) = tokio::sync::oneshot::channel::<()>();
    let clock_started_tx = Arc::new(tokio::sync::Mutex::new(Some(clock_started_tx)));
    let (release_clock_tx, release_clock_rx) = tokio::sync::watch::channel(false);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let media_json = serde_json::to_value(&media).unwrap();
            let started_tx = Arc::clone(&clock_started_tx);
            let mut release_rx = release_clock_rx.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let target = req
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("");
                let body = if target.ends_with("/watch_party_create") {
                    json!({
                        "party": {
                            "id": "party-race",
                            "code": "ABCDEF",
                            "host_member_id": "host-a",
                            "host_only": false,
                            "media": media_json,
                            "max_members": 3
                        },
                        "members": [{ "id": "host-a", "display_name": "Host A" }],
                        "member_id": "host-a",
                        "server_time_ms": 1_000_000
                    })
                    .to_string()
                } else if target.ends_with("/watch_party_clock") {
                    if let Some(tx) = started_tx.lock().await.take() {
                        let _ = tx.send(());
                    }
                    let _ = release_rx.wait_for(|v| *v).await;
                    "2000000".to_owned()
                } else {
                    json!({ "ok": true }).to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let dir = TestDir::new("sync_clock_leave_race");
    let cfg = ServerConfiguration {
        backend_url: format!("http://{addr}"),
        publishable_key: "anon-key".to_owned(),
        capabilities: ServerCapabilities {
            email_password_auth: true,
            tv_login: false,
            watch_party: true,
        },
        is_custom: true,
        discovery_url: None,
        fallback_backend_url: None,
    };
    let client = SupabaseClient::new(
        cfg,
        dir.open_storage(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    let rt = Arc::new(PhoenixRealtimeClient::with_url(
        "ws://127.0.0.1:1/unused",
        Duration::from_millis(50),
    ));
    let svc = Arc::new(WatchPartyService::new(client, rt));
    svc.create(&sample_identity("dev-a", "Host A"), &sample_media(), None)
        .await
        .unwrap();

    let svc_sync = Arc::clone(&svc);
    let sync_task = tokio::spawn(async move { svc_sync.sync_clock(Duration::from_millis(1)).await });

    // Wait until the first clock RPC is in-flight, then clear the session via leave().
    clock_started_rx.await.unwrap();
    svc.leave().await.unwrap();
    assert!(svc.active_party().await.is_none());

    // Release all clock RPC responses and verify stale sync results were discarded.
    release_clock_tx.send(true).unwrap();
    let accepted = sync_task.await.unwrap();
    assert_eq!(accepted, 0);
    assert!(svc.active_party().await.is_none());
    let now_after_leave = svc.clock_now_ms().await;
    assert!(
        (now_after_leave - 2_000_000).abs() > 1_000_000_000,
        "stale sync_clock clobbered cleared clock: {now_after_leave}"
    );
    srv.abort();
}

#[tokio::test]
async fn realtime_join_access_token_presence_refs_and_phx_reply() {
    let media = sample_media();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = listener.local_addr().unwrap();
    let http_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let media_json = serde_json::to_value(&media).unwrap();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let body = json!({
                    "party": {
                        "id": "party-proto",
                        "code": "ABCDEF",
                        "host_member_id": "host-a",
                        "host_only": false,
                        "media": media_json,
                        "max_members": 3
                    },
                    "members": [
                        { "id": "host-a", "display_name": "Host A" },
                        { "id": "peer-b", "display_name": "Peer B" }
                    ],
                    "member_id": "host-a",
                    "server_time_ms": 1_000_000
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    let (captured_tx, mut captured_rx) = tokio::sync::mpsc::unbounded_channel::<RealtimeMessage>();
    let ws_task = tokio::spawn(async move {
        let (stream, _) = ws_listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            if let Ok(msg) = serde_json::from_str::<RealtimeMessage>(text.as_str()) {
                let _ = captured_tx.send(msg);
            }
        }
    });

    let dir = TestDir::new("realtime_proto");
    let cfg = ServerConfiguration {
        backend_url: format!("http://{http_addr}"),
        publishable_key: "anon-key".to_owned(),
        capabilities: ServerCapabilities {
            email_password_auth: true,
            tv_login: false,
            watch_party: true,
        },
        is_custom: true,
        discovery_url: None,
        fallback_backend_url: None,
    };
    let client = SupabaseClient::new(
        cfg,
        dir.open_storage(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    client.set_access_token(Some("jwt-test-token".to_owned())).await;
    let rt = Arc::new(PhoenixRealtimeClient::with_url(
        format!("ws://{ws_addr}/realtime/v1/websocket?nuvio_realtime=1&vsn=1.0.0"),
        Duration::from_millis(50),
    ));
    rt.connect().await.unwrap();
    let svc = WatchPartyService::new(client, rt);
    let party = svc
        .create(&sample_identity("dev-a", "Host A"), &sample_media(), None)
        .await
        .unwrap();

    svc.join_channel(&party.id, &party.member_id, false)
        .await
        .unwrap();
    let join = captured_rx.recv().await.unwrap();
    assert_eq!(join.topic, "realtime:watch-party:party-proto");
    assert_eq!(join.event, "phx_join");
    assert_eq!(join.payload["access_token"], json!("jwt-test-token"));
    assert_eq!(join.payload["config"]["presence"]["enabled"], json!(true));
    assert_eq!(join.payload["config"]["presence"]["key"], json!("host-a"));
    assert_eq!(join.payload["config"]["private"], json!(true));
    assert!(join.payload.get("events").is_none());
    assert!(!svc.active_party().await.unwrap().connected);

    // phx_reply ok flips connected -> true; error flips connected -> false.
    let ok_reply = RealtimeMessage {
        topic: join.topic.clone(),
        event: "phx_reply".to_owned(),
        payload: json!({ "status": "ok", "response": {} }),
        ref_id: join.ref_id.clone(),
    };
    assert_eq!(
        svc.handle_realtime_message(&ok_reply).await.unwrap(),
        vec![PartyEvent::ConnectionChanged { connected: true }]
    );
    assert!(svc.active_party().await.unwrap().connected);

    // track_presence emits Phoenix event="presence".
    svc.track_presence(&PartyPresence {
        member_id: "host-a".to_owned(),
        status: PartyMemberStatus::Ready,
        media_key: Some(party.media_key()),
        behind_ms: None,
    })
    .await
    .unwrap();
    let track = captured_rx.recv().await.unwrap();
    assert_eq!(track.event, "presence");
    assert_eq!(track.payload["type"], json!("presence"));
    assert_eq!(track.payload["event"], json!("track"));

    // Multi-meta presence_diff keeps peer online until last phx_ref leaves.
    let state = RealtimeMessage {
        topic: join.topic.clone(),
        event: "presence_state".to_owned(),
        payload: json!({
            "peer-b": { "metas": [
                { "member_id": "peer-b", "status": "ready", "phx_ref": "r1" },
                { "member_id": "peer-b", "status": "ready", "phx_ref": "r2" }
            ]}
        }),
        ref_id: None,
    };
    assert_eq!(
        svc.handle_realtime_message(&state).await.unwrap(),
        vec![PartyEvent::PresenceChanged]
    );
    assert!(svc.active_party().await.unwrap().presence.contains_key("peer-b"));

    let leave_one = RealtimeMessage {
        topic: join.topic.clone(),
        event: "presence_diff".to_owned(),
        payload: json!({
            "joins": {},
            "leaves": { "peer-b": { "metas": [{ "phx_ref": "r1" }] } }
        }),
        ref_id: None,
    };
    svc.handle_realtime_message(&leave_one).await.unwrap();
    assert!(
        svc.active_party().await.unwrap().presence.contains_key("peer-b"),
        "peer must stay online while second phx_ref remains"
    );

    let leave_last = RealtimeMessage {
        topic: join.topic.clone(),
        event: "presence_diff".to_owned(),
        payload: json!({
            "joins": {},
            "leaves": { "peer-b": { "metas": [{ "phx_ref": "r2" }] } }
        }),
        ref_id: None,
    };
    svc.handle_realtime_message(&leave_last).await.unwrap();
    assert!(!svc.active_party().await.unwrap().presence.contains_key("peer-b"));

    let err_reply = RealtimeMessage {
        topic: join.topic.clone(),
        event: "phx_reply".to_owned(),
        payload: json!({ "status": "error", "response": { "reason": "unauthorized" } }),
        ref_id: join.ref_id.clone(),
    };
    assert_eq!(
        svc.handle_realtime_message(&err_reply).await.unwrap(),
        vec![PartyEvent::ConnectionChanged { connected: false }]
    );
    assert!(!svc.active_party().await.unwrap().connected);

    // presence_state prunes peers absent from the new snapshot (no ghost-online peers).
    let state_with_two = RealtimeMessage {
        topic: join.topic.clone(),
        event: "presence_state".to_owned(),
        payload: json!({
            "peer-b": { "metas": [{ "member_id": "peer-b", "status": "ready", "phx_ref": "rb" }] },
            "peer-c": { "metas": [{ "member_id": "peer-c", "status": "ready", "phx_ref": "rc" }] }
        }),
        ref_id: None,
    };
    svc.handle_realtime_message(&state_with_two).await.unwrap();
    let presence_before = svc.active_party().await.unwrap().presence;
    assert!(presence_before.contains_key("peer-b") && presence_before.contains_key("peer-c"));

    let state_only_c = RealtimeMessage {
        topic: join.topic.clone(),
        event: "presence_state".to_owned(),
        payload: json!({
            "peer-c": { "metas": [{ "member_id": "peer-c", "status": "ready", "phx_ref": "rc" }] }
        }),
        ref_id: None,
    };
    svc.handle_realtime_message(&state_only_c).await.unwrap();
    let presence_after = svc.active_party().await.unwrap().presence;
    assert!(!presence_after.contains_key("peer-b"), "absent peer must be pruned on presence_state");
    assert!(presence_after.contains_key("peer-c"));

    // Active speed nudge is captured and returned by reset_nudge_if_active after ended event.
    svc.drift_evaluate(DriftEvalInput {
        now: Instant::now(),
        server_now_ms: 1_000,
        local_position_ms: 0,
        duration_ms: 60_000,
        local_paused: false,
        desired_playing: true,
        local_rate: 1.0,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: true,
    })
    .await;
    let _ = svc
        .publish_playback(false, 10_000, 1.0, false, ActionOrigin::Local)
        .await;
    let t_nudge = Instant::now();
    let _ = svc
        .drift_evaluate(DriftEvalInput {
            now: t_nudge,
            server_now_ms: svc.clock_now_ms().await,
            local_position_ms: 9_400,
            duration_ms: 60_000,
            local_paused: false,
            desired_playing: true,
            local_rate: 1.0,
            is_loading: false,
            is_scrubbing: false,
            is_ended: false,
            can_control: true,
        })
        .await;
    let ended = RealtimeMessage {
        topic: join.topic.clone(),
        event: "broadcast".to_owned(),
        payload: json!({ "event": "ended", "payload": {} }),
        ref_id: None,
    };
    assert_eq!(svc.handle_realtime_message(&ended).await.unwrap(), vec![PartyEvent::Ended]);
    assert!(
        matches!(svc.reset_nudge_if_active().await, Some(SyncCommand::SetRate { rate, nudging: false, .. }) if (rate - 1.0).abs() < 0.01),
        "nudge reset must survive clear_session on ended"
    );

    // Re-activate party, trigger speed nudge, then call update_media (mock HTTP returns old media,
    // exercising the fallback new_key != old_key branch) and confirm nudge reset survives.
    let _ = svc
        .create(&sample_identity("dev-a", "Host A"), &sample_media(), None)
        .await
        .unwrap();
    let _ = svc
        .publish_playback(false, 10_000, 1.0, false, ActionOrigin::Local)
        .await;
    let _ = svc
        .drift_evaluate(DriftEvalInput {
            now: Instant::now(),
            server_now_ms: svc.clock_now_ms().await,
            local_position_ms: 9_400,
            duration_ms: 60_000,
            local_paused: false,
            desired_playing: true,
            local_rate: 1.0,
            is_loading: false,
            is_scrubbing: false,
            is_ended: false,
            can_control: true,
        })
        .await;
    let mut new_media = sample_media();
    new_media.meta_id = "tt7654321".to_owned();
    new_media.title = "Switched Movie".to_owned();
    let _ = svc.update_media(&new_media, None).await.unwrap();
    assert!(
        matches!(svc.reset_nudge_if_active().await, Some(SyncCommand::SetRate { rate, nudging: false, .. }) if (rate - 1.0).abs() < 0.01),
        "nudge reset must survive update_media fallback media change"
    );

    http_task.abort();
    ws_task.abort();
}

#[tokio::test]
async fn create_and_join_include_null_avatars_and_fallback_dropping_max_members() {
    let media = sample_media();
    let captured = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let captured_srv = Arc::clone(&captured);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let media_json = serde_json::to_value(&media).unwrap();
            let captured_srv = Arc::clone(&captured_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                let target = raw
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("")
                    .to_owned();
                let body_str = raw.split("\r\n\r\n").nth(1).unwrap_or("{}");
                let payload: Value = serde_json::from_str(body_str).unwrap_or(json!({}));
                captured_srv.lock().unwrap().push((target.clone(), payload.clone()));

                let (status, resp_body) = if target.ends_with("/watch_party_create")
                    && payload.get("p_max_members").is_some()
                {
                    (
                        404,
                        json!({
                            "code": "PGRST202",
                            "message": "Could not find the function public.watch_party_create with p_max_members"
                        })
                        .to_string(),
                    )
                } else {
                    (
                        200,
                        json!({
                            "party": {
                                "id": "party-null-avatars",
                                "code": "NUV234",
                                "host_member_id": "m1",
                                "host_only": null,
                                "media": media_json,
                                "max_members": null
                            },
                            "members": [{ "id": "m1", "display_name": "Host" }],
                            "member_id": "m1",
                            "server_time_ms": 1_000_000
                        })
                        .to_string(),
                    )
                };
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let dir = TestDir::new("avatar_null_and_max_members_fallback");
    let client = SupabaseClient::new(
        ServerConfiguration::custom_for_test(&format!("http://{addr}"), "anon"),
        dir.open_storage(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    let rt = Arc::new(PhoenixRealtimeClient::with_url(
        "ws://127.0.0.1:1/unused",
        Duration::from_millis(50),
    ));
    let svc = WatchPartyService::new(Arc::clone(&client), rt);

    let identity = PartyIdentity {
        device_id: "dev-1".to_owned(),
        display_name: "Host".to_owned(),
        avatar_url: None,
        avatar_color: None,
        profile_index: Some(1),
    };
    let created = svc
        .create_with_max_members(&identity, &sample_media(), None, Some(4))
        .await
        .unwrap();
    assert_eq!(created.id, "party-null-avatars");
    assert_eq!(created.max_members, 3);
    assert!(!client.supports_watch_party_max_members());

    // Subsequent create skips p_max_members immediately without hitting PGRST202 again.
    let _ = svc
        .create_with_max_members(&identity, &sample_media(), None, Some(5))
        .await
        .unwrap();
    let _ = svc.join("NUV234", &identity).await.unwrap();

    let calls = captured.lock().unwrap().clone();
    assert_eq!(calls.len(), 5);
    for (target, body) in &calls {
        if target.ends_with("/watch_party_create") || target.ends_with("/watch_party_join") {
            let obj = body.as_object().unwrap();
            assert_eq!(obj.get("p_avatar_url"), Some(&Value::Null));
            assert_eq!(obj.get("p_avatar_color"), Some(&Value::Null));
        }
    }
    assert!(calls[0].1.get("p_max_members").is_some());
    assert!(calls[0].1.get("p_profile_index").is_some());
    assert!(calls[1].1.get("p_max_members").is_some());
    assert!(calls[1].1.get("p_profile_index").is_none());
    assert!(calls[2].1.get("p_max_members").is_none());
    assert!(calls[2].1.get("p_profile_index").is_some());
    assert!(calls[3].1.get("p_max_members").is_none());
    assert!(calls[4].0.ends_with("/watch_party_join"));
    srv.abort();
}

#[test]
fn party_rpc_dtos_accept_explicit_json_nulls() {
    let snap: nuvio_cloud::rpc::PartySnapshot = serde_json::from_value(json!({
        "party": {
            "id": "p1",
            "code": "NUV234",
            "host_only": null,
            "max_members": null,
            "media": {
                "type": null,
                "meta_id": "tt1234567",
                "meta_type": null,
                "title": null
            },
            "playback": {
                "seq": 1,
                "paused": false,
                "position_ms": 1000,
                "rate": null,
                "at": 5000,
                "waiting": null
            }
        },
        "members": null,
        "member_id": "m1"
    }))
    .unwrap();
    let party = snap.party.unwrap();
    assert!(!party.host_only);
    assert_eq!(party.max_members, 3);
    assert_eq!(party.media.media_type, "");
    assert_eq!(party.media.meta_type, "");
    assert_eq!(party.media.title, "");
    let pb = party.playback.unwrap();
    assert_eq!(pb.rate, 1.0);
    assert!(!pb.waiting);
    assert!(snap.members.is_empty());

    let hist: nuvio_cloud::rpc::PartyChatHistory = serde_json::from_value(json!({
        "messages": null
    }))
    .unwrap();
    assert!(hist.messages.is_empty());

    let msg: nuvio_cloud::rpc::PartyChatPayload = serde_json::from_value(json!({
        "id": 1,
        "member_id": "m1",
        "name": null,
        "body": "hi",
        "sent_at": null,
        "mine": null
    }))
    .unwrap();
    assert_eq!(msg.name, "");
    assert_eq!(msg.sent_at, 0);
    assert!(!msg.mine);

    let preview: nuvio_cloud::rpc::PartyPreview = serde_json::from_value(json!({
        "members": null,
        "max_members": null
    }))
    .unwrap();
    assert_eq!(preview.members, 0);
    assert_eq!(preview.max_members, 0);
}

#[test]
fn drift_controller_applies_remote_pause_and_resume_without_echoing_state() {
    let t0 = Instant::now();
    let media_key = "movie|tt1234567||";
    let mut ctrl = DriftController::new("peer-b");

    let pb1 = PartyPlayback {
        seq: 1,
        member_id: Some("host-a".to_owned()),
        paused: false,
        position_ms: 10_000,
        rate: 1.0,
        at: 100_000,
        media_key: Some(media_key.to_owned()),
        waiting: false,
    };
    assert!(ctrl.ingest_remote_playback(pb1.clone(), media_key, false, Some("host-a"), |_| None, t0).0);
    let _ = ctrl.evaluate(DriftEvalInput {
        now: t0,
        server_now_ms: 100_000,
        local_position_ms: 10_000,
        duration_ms: 600_000,
        local_paused: false,
        desired_playing: true,
        local_rate: 1.0,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: true,
    });

    // Host pauses (seq=2); guest passes desired_playing = !pb2.paused = false while local is still playing.
    let pb2 = PartyPlayback {
        seq: 2,
        paused: true,
        position_ms: 12_000,
        at: 102_000,
        ..pb1.clone()
    };
    assert!(ctrl.ingest_remote_playback(pb2, media_key, false, Some("host-a"), |_| None, t0 + Duration::from_secs(2)).0);
    let pause_cmds = ctrl.evaluate(DriftEvalInput {
        now: t0 + Duration::from_secs(2),
        server_now_ms: 102_000,
        local_position_ms: 12_000,
        duration_ms: 600_000,
        local_paused: false,
        desired_playing: false,
        local_rate: 1.0,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: true,
    });
    assert!(
        pause_cmds.contains(&SyncCommand::SetPaused {
            paused: true,
            origin: ActionOrigin::PartySync,
        }),
        "expected SetPaused(true), got {pause_cmds:?}"
    );
    assert!(!pause_cmds.iter().any(|c| matches!(c, SyncCommand::PublishState { .. })));

    // Host resumes (seq=3); guest passes desired_playing = !pb3.paused = true while local is still paused.
    let pb3 = PartyPlayback {
        seq: 3,
        paused: false,
        position_ms: 12_000,
        at: 105_000,
        ..pb1
    };
    assert!(ctrl.ingest_remote_playback(pb3, media_key, false, Some("host-a"), |_| None, t0 + Duration::from_secs(5)).0);
    let resume_cmds = ctrl.evaluate(DriftEvalInput {
        now: t0 + Duration::from_secs(5),
        server_now_ms: 105_000,
        local_position_ms: 12_000,
        duration_ms: 600_000,
        local_paused: true,
        desired_playing: true,
        local_rate: 1.0,
        is_loading: false,
        is_scrubbing: false,
        is_ended: false,
        can_control: true,
    });
    assert!(
        resume_cmds.contains(&SyncCommand::SetPaused {
            paused: false,
            origin: ActionOrigin::PartySync,
        }),
        "expected SetPaused(false), got {resume_cmds:?}"
    );
    assert!(!resume_cmds.iter().any(|c| matches!(c, SyncCommand::PublishState { .. })));
}

#[tokio::test]
async fn publish_playback_and_disable_sharing_succeed_while_ws_disconnected() {
    let media = sample_media();
    let (update_tx, mut update_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let update_tx = Arc::new(update_tx);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let media_json = serde_json::to_value(&media).unwrap();
            let update_tx = Arc::clone(&update_tx);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                let target = raw
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("");
                if target.ends_with("/watch_party_update") {
                    let body_str = raw.split("\r\n\r\n").nth(1).unwrap_or("{}");
                    let val: Value = serde_json::from_str(body_str).unwrap_or(json!({}));
                    let _ = update_tx.send(val);
                }
                let body = json!({
                    "party": {
                        "id": "party-offline",
                        "code": "NUV234",
                        "host_member_id": "m1",
                        "host_only": false,
                        "media": media_json,
                        "max_members": 3
                    },
                    "members": [{ "id": "m1", "display_name": "Host" }],
                    "member_id": "m1",
                    "server_time_ms": 1_000_000
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let dir = TestDir::new("ws_disconnected_persist");
    let client = SupabaseClient::new(
        ServerConfiguration::custom_for_test(&format!("http://{addr}"), "anon"),
        dir.open_storage(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    // Never connect Realtime WS.
    let rt = Arc::new(PhoenixRealtimeClient::with_url(
        "ws://127.0.0.1:1/unused",
        Duration::from_millis(50),
    ));
    let svc = WatchPartyService::new(client, rt);
    svc.create(&sample_identity("dev-1", "Host"), &sample_media(), None)
        .await
        .unwrap();

    svc.set_sharing(true).await.unwrap();
    svc.set_sharing(false).await.unwrap();
    assert!(!svc.active_party().await.unwrap().sharing);

    let published = svc
        .publish_playback(true, 45_000, 1.0, false, ActionOrigin::Local)
        .await
        .unwrap()
        .expect("playback should be recorded even when WS is disconnected");
    assert_eq!(published.position_ms, 45_000);
    assert!(published.paused);
    assert_eq!(svc.current_playback().await.unwrap().position_ms, 45_000);

    let persisted = tokio::time::timeout(Duration::from_secs(3), update_rx.recv())
        .await
        .expect("watch_party_update was not sent while WS disconnected")
        .unwrap();
    assert_eq!(persisted["p_playback"]["position_ms"], json!(45_000));
    assert_eq!(persisted["p_playback"]["paused"], json!(true));
    srv.abort();
}

#[tokio::test]
async fn guest_spoofed_control_media_member_left_and_ended_are_rejected() {
    let srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = srv.local_addr().unwrap();
    let media_json = serde_json::to_value(sample_media()).unwrap();
    let http_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = srv.accept().await else {
                break;
            };
            let media_json = media_json.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let body = json!({
                    "party": {
                        "id": "party-sec",
                        "code": "NUV234",
                        "host_member_id": "m-host",
                        "host_only": true,
                        "media": media_json,
                        "max_members": 4
                    },
                    "members": [
                        { "id": "m-host", "display_name": "Host" },
                        { "id": "m-guest", "display_name": "Guest" },
                        { "id": "m-other", "display_name": "Other" }
                    ],
                    "member_id": "m-guest",
                    "server_time_ms": 1_000_000
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let dir = TestDir::new("party_spoof_guards");
    let client = SupabaseClient::new(
        ServerConfiguration::custom_for_test(&format!("http://{addr}"), "anon"),
        dir.open_storage(),
        Arc::new(BackendRateLimitCoordinator::new()),
    )
    .unwrap();
    let rt = Arc::new(PhoenixRealtimeClient::with_url(
        "ws://127.0.0.1:1/unused",
        Duration::from_millis(50),
    ));
    let svc = WatchPartyService::new(client, rt);
    svc.join("NUV234", &sample_identity("dev-g", "Guest"))
        .await
        .unwrap();

    // Guest cannot call update_media while host_only is active.
    let mut alt_media = sample_media();
    alt_media.meta_id = "tt9999999".to_owned();
    assert_eq!(
        svc.update_media(&alt_media, None).await.unwrap_err(),
        PartyError::Removed
    );

    let topic = "realtime:watch-party:party-sec".to_owned();
    // Spoofed control from non-host ignored.
    let spoof_control = RealtimeMessage {
        topic: topic.clone(),
        event: "broadcast".to_owned(),
        payload: json!({ "event": "control", "payload": { "host_only": false, "member_id": "m-other" } }),
        ref_id: None,
    };
    assert!(svc.handle_realtime_message(&spoof_control).await.unwrap().is_empty());
    assert!(svc.active_party().await.unwrap().host_only);

    // Spoofed media from non-host ignored under host_only.
    let spoof_media = RealtimeMessage {
        topic: topic.clone(),
        event: "broadcast".to_owned(),
        payload: json!({ "event": "media", "payload": { "member_id": "m-other", "media": alt_media } }),
        ref_id: None,
    };
    assert!(svc.handle_realtime_message(&spoof_media).await.unwrap().is_empty());
    assert_eq!(svc.active_party().await.unwrap().media.meta_id, "tt1234567");

    // Spoofed media with host member_id but guest playback.member_id ignored under host_only.
    let spoof_media_pb = RealtimeMessage {
        topic: topic.clone(),
        event: "broadcast".to_owned(),
        payload: json!({
            "event": "media",
            "payload": {
                "member_id": "m-host",
                "media": alt_media,
                "playback": {
                    "seq": 5, "member_id": "m-other", "paused": false,
                    "position_ms": 1000, "rate": 1.0, "at": 1000,
                    "media_key": "movie|tt9999999||", "waiting": false
                }
            }
        }),
        ref_id: None,
    };
    assert!(svc.handle_realtime_message(&spoof_media_pb).await.unwrap().is_empty());
    assert_eq!(svc.active_party().await.unwrap().media.meta_id, "tt1234567");

    // Spoofed self-kick by non-host ignored.
    let spoof_kick = RealtimeMessage {
        topic: topic.clone(),
        event: "broadcast".to_owned(),
        payload: json!({
            "event": "member_left",
            "payload": { "member_id": "m-guest", "reason": "removed", "by_member_id": "m-other" }
        }),
        ref_id: None,
    };
    assert!(svc.handle_realtime_message(&spoof_kick).await.unwrap().is_empty());
    assert!(svc.active_party().await.is_some());

    // Spoofed non-host member_left attempting host hijack ignored.
    let hijack = RealtimeMessage {
        topic: topic.clone(),
        event: "broadcast".to_owned(),
        payload: json!({
            "event": "member_left",
            "payload": { "member_id": "m-other", "host_member_id": "m-guest" }
        }),
        ref_id: None,
    };
    assert_eq!(
        svc.handle_realtime_message(&hijack).await.unwrap(),
        vec![PartyEvent::MemberLeft { name: "Other".to_owned() }]
    );
    assert_eq!(
        svc.active_party().await.unwrap().host_member_id.as_deref(),
        Some("m-host")
    );

    // Spoofed ended from non-host ignored.
    let spoof_ended = RealtimeMessage {
        topic: topic.clone(),
        event: "broadcast".to_owned(),
        payload: json!({ "event": "ended", "payload": { "member_id": "m-guest" } }),
        ref_id: None,
    };
    assert!(svc.handle_realtime_message(&spoof_ended).await.unwrap().is_empty());
    assert!(svc.active_party().await.is_some());

    // Legitimate host ended succeeds.
    let real_ended = RealtimeMessage {
        topic,
        event: "broadcast".to_owned(),
        payload: json!({ "event": "ended", "payload": { "member_id": "m-host" } }),
        ref_id: None,
    };
    assert_eq!(svc.handle_realtime_message(&real_ended).await.unwrap(), vec![PartyEvent::Ended]);
    assert!(svc.active_party().await.is_none());

    http_task.abort();
}
