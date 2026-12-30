//! Golden integration tests for Track 8B OS integrations inside `nuvio-os`.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Cursor};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signer, SigningKey};
use nuvio_core::AppError;
use nuvio_os::{
    DISCORD_ACTIVITY_TYPE_WATCHING, DISCORD_DEFAULT_ENABLED, DISCORD_IO_TIMEOUT,
    DISCORD_MAX_FRAME_BYTES, DISCORD_MAX_TEXT_LEN, DISCORD_OPCODE_FRAME, DISCORD_OPCODE_HANDSHAKE,
    DiscordConfig, DiscordIpcClient, DiscordTransport, KeepAwakeBackend, KeepAwakeManager,
    LogLevel, LogRingBuffer, MPRIS_DESKTOP_ENTRY, MPRIS_TRACK_ID, MacOsNowPlayingAdapter,
    MacOsRemoteEvent, MediaControlCommand, MediaMetadata, MediaPlaybackStatus, MprisMetadataValue,
    MprisState, OsMediaControls, OsMediaControlsBackend, ParsedDsn, PresenceSnapshot, SentryConfig,
    SentryEvent, SetActivityResult, UpdateArtifactSpec, build_sentry_envelope,
    decode_discord_frame, encode_discord_frame, format_discord_episode_label, is_flatpak_with,
    sanitize_sentry_event, scrub_sensitive_text, send_sentry_event, send_ssrf_get_manual_redirects,
    snapshot_to_discord_activity, to_discord_activity_image, to_discord_activity_text,
    validate_update_filename, verify_and_install_update_atomic,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("nuvio-os-{label}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

// =============================================================================
// 1. Discord Rich Presence Golden Tests
// =============================================================================

struct ScriptedTransport {
    sent_frames: Arc<Mutex<Vec<(u32, String)>>>,
    reply_mode: Arc<Mutex<VecDeque<&'static str>>>,
    pending_read: Cursor<Vec<u8>>,
}

impl ScriptedTransport {
    fn new(
        sent_frames: Arc<Mutex<Vec<(u32, String)>>>,
        reply_mode: Arc<Mutex<VecDeque<&'static str>>>,
    ) -> Self {
        Self {
            sent_frames,
            reply_mode,
            pending_read: Cursor::new(Vec::new()),
        }
    }
}

impl DiscordTransport for ScriptedTransport {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut cursor = Cursor::new(bytes);
        let (opcode, payload) = decode_discord_frame(&mut cursor)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        self.sent_frames.lock().unwrap().push((opcode, payload.clone()));

        let reply_json = if opcode == DISCORD_OPCODE_HANDSHAKE {
            json!({ "cmd": "DISPATCH", "evt": "READY", "data": {} }).to_string()
        } else {
            let parsed: Value = serde_json::from_str(&payload).unwrap();
            let nonce = parsed.get("nonce").and_then(Value::as_str).unwrap_or("");
            let mode = self.reply_mode.lock().unwrap().pop_front().unwrap_or("OK");
            if mode == "ERROR" {
                json!({
                    "cmd": "SET_ACTIVITY",
                    "evt": "ERROR",
                    "nonce": nonce,
                    "data": { "message": "asset rejected" }
                })
                .to_string()
            } else {
                json!({
                    "cmd": "SET_ACTIVITY",
                    "nonce": nonce,
                    "data": {}
                })
                .to_string()
            }
        };
        let encoded = encode_discord_frame(DISCORD_OPCODE_FRAME, &reply_json).unwrap();
        self.pending_read = Cursor::new(encoded);
        Ok(())
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        io::Read::read_exact(&mut self.pending_read, buf)
    }
}

#[test]
fn discord_rpc_framing_truncation_mapping_and_retry() {
    // Opt-in default is false.
    assert!(!DISCORD_DEFAULT_ENABLED);
    assert!(!DiscordConfig::default().enabled);

    // 8-byte LE framing encode/decode & >1 MiB rejection.
    let payload = r#"{"hello":"world"}"#;
    let frame = encode_discord_frame(DISCORD_OPCODE_FRAME, payload).unwrap();
    assert_eq!(&frame[0..4], &DISCORD_OPCODE_FRAME.to_le_bytes());
    assert_eq!(&frame[4..8], &(payload.len() as u32).to_le_bytes());
    let (op, decoded) = decode_discord_frame(&mut Cursor::new(&frame)).unwrap();
    assert_eq!(op, DISCORD_OPCODE_FRAME);
    assert_eq!(decoded, payload);

    let mut oversized_hdr = Vec::new();
    oversized_hdr.extend_from_slice(&DISCORD_OPCODE_FRAME.to_le_bytes());
    oversized_hdr.extend_from_slice(&((DISCORD_MAX_FRAME_BYTES as u32) + 1).to_le_bytes());
    assert!(decode_discord_frame(&mut Cursor::new(oversized_hdr)).is_err());

    // 1-char padding & 128-code-point UTF-8 boundary truncation (emoji, Arabic, CJK).
    assert_eq!(to_discord_activity_text(Some("A"), 128).as_deref(), Some("A "));
    assert_eq!(to_discord_activity_text(Some("   "), 128), None);
    for sample in [
        "🎬".repeat(140),
        "مرحبا".repeat(40),
        "映画タイトル".repeat(40),
    ] {
        let out = to_discord_activity_text(Some(&sample), DISCORD_MAX_TEXT_LEN).unwrap();
        assert!(out.chars().count() <= DISCORD_MAX_TEXT_LEN);
        assert!(out.ends_with('…'));
    }

    // <=300 char http/https artwork URL guard.
    assert!(to_discord_activity_image(Some("ftp://example.com/p.jpg")).is_none());
    assert!(to_discord_activity_image(Some("https://example.com/p.jpg")).is_some());
    let url_300 = format!("https://x.io/{}", "a".repeat(300 - "https://x.io/".len()));
    let url_301 = format!("https://x.io/{}", "a".repeat(301 - "https://x.io/".len()));
    assert_eq!(url_300.len(), 300);
    assert!(to_discord_activity_image(Some(&url_300)).is_some());
    assert!(to_discord_activity_image(Some(&url_301)).is_none());

    // Episode formatting & paused timestamp clearing.
    assert_eq!(format_discord_episode_label("S01E04 - Pilot"), "S01, E04: Pilot");
    assert_eq!(format_discord_episode_label("S02E10"), "S02, E10");

    let playing = snapshot_to_discord_activity(
        &PresenceSnapshot::Player {
            title: "Severance".to_owned(),
            episode_label: Some("S01E04 - The You You Are".to_owned()),
            poster_url: Some("https://cdn.example.com/poster.jpg".to_owned()),
            position_ms: 120_000,
            duration_ms: 3_000_000,
            is_playing: true,
        },
        1_700_000_000,
    );
    assert_eq!(playing.kind, DISCORD_ACTIVITY_TYPE_WATCHING);
    assert_eq!(playing.state.as_deref(), Some("S01, E04: The You You Are"));
    let ts = playing.timestamps.as_ref().unwrap();
    assert_eq!(ts.start, Some(1_700_000_000 - 120));
    assert_eq!(ts.end, Some(1_700_000_000 - 120 + 3_000));
    assert!(playing.assets.is_some());

    let paused = snapshot_to_discord_activity(
        &PresenceSnapshot::Player {
            title: "Severance".to_owned(),
            episode_label: Some("S01E04 - The You You Are".to_owned()),
            poster_url: Some("https://cdn.example.com/poster.jpg".to_owned()),
            position_ms: 120_000,
            duration_ms: 3_000_000,
            is_playing: false,
        },
        1_700_000_000,
    );
    assert_eq!(paused.kind, DISCORD_ACTIVITY_TYPE_WATCHING);
    assert_eq!(
        paused.state.as_deref(),
        Some("S01, E04: The You You Are • Paused")
    );
    assert!(paused.timestamps.is_none());

    // Single plain-text retry on ERROR response strips artwork assets & name.
    let sent = Arc::new(Mutex::new(Vec::new()));
    let replies = Arc::new(Mutex::new(VecDeque::from(["ERROR", "OK"])));
    let sent_ref = Arc::clone(&sent);
    let replies_ref = Arc::clone(&replies);
    let mut client = DiscordIpcClient::with_transport_factory(
        "test-client",
        Box::new(move || {
            Some(Box::new(ScriptedTransport::new(
                Arc::clone(&sent_ref),
                Arc::clone(&replies_ref),
            )))
        }),
    );
    assert!(client.connect().unwrap());
    assert_eq!(client.publish_activity(&playing), SetActivityResult::Applied);

    let frames = sent.lock().unwrap();
    // handshake + initial activity + 1 plain-text retry
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0].0, DISCORD_OPCODE_HANDSHAKE);
    let retry_json: Value = serde_json::from_str(&frames[2].1).unwrap();
    let retry_act = &retry_json["args"]["activity"];
    assert!(retry_act["assets"].is_null());
    assert!(retry_act["name"].is_null());
    assert_eq!(retry_act["type"], 3);
    assert_eq!(retry_act["details"], "Severance");
    drop(frames);

    // Bounded IO timeout and non-sleeping clear_and_disconnect.
    assert!(
        (std::time::Duration::from_millis(500)..=std::time::Duration::from_millis(1000))
            .contains(&DISCORD_IO_TIMEOUT)
    );
    let clear_start = std::time::Instant::now();
    client.clear_and_disconnect();
    assert!(clear_start.elapsed() < std::time::Duration::from_millis(150));
}

// =============================================================================
// 2. Diagnostics Redactor & Log Ring Buffer Golden Tests
// =============================================================================

#[test]
fn diagnostics_scrubs_all_secrets_evicts_ring_and_exports_safely() {
    let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    let raw = format!(
        concat!(
            "Authorization: Bearer bearer_secret_123\n",
            "Authorization: Basic YWRtaW46c2VjcmV0\n",
            "Authorization: Token tok_secret_456\n",
            "X-Plex-Token: plex_secret_789\n",
            "X-Emby-Token: emby_secret_012\n",
            "X-MediaBrowser-Token: mb_secret_345\n",
            "X-Api-Key: xapi_secret_678\n",
            "apikey: hdr_apikey_901\n",
            "url=https://user_name:url_pass_234@media.example.com/play?token=qt_1&api_key=qa_2&apikey=qa_3&auth=qau_4&sig=qs_5&key=qk_6&password=qp_7&secret=qsc_8&ok=yes\n",
            "jwt={}\n",
            r#"{{"clear_keys":{{"deadbeef01":"cafebabe02"}},"clearKey":"ck_val_3","kid":"kid_val_4","k":"k_val_5","password":"jpw_6","pass":"jps_7"}}"#,
            "\nAUTHINFO USER nntp_user_8\nAUTHINFO PASS nntp_pass_9\n"
        ),
        jwt
    );
    let cleaned = scrub_sensitive_text(&raw);
    for secret in [
        "bearer_secret_123",
        "YWRtaW46c2VjcmV0",
        "tok_secret_456",
        "plex_secret_789",
        "emby_secret_012",
        "mb_secret_345",
        "xapi_secret_678",
        "hdr_apikey_901",
        "user_name",
        "url_pass_234",
        "qt_1",
        "qa_2",
        "qa_3",
        "qau_4",
        "qs_5",
        "qk_6",
        "qp_7",
        "qsc_8",
        jwt,
        "deadbeef01",
        "cafebabe02",
        "ck_val_3",
        "kid_val_4",
        "k_val_5",
        "jpw_6",
        "jps_7",
        "nntp_user_8",
        "nntp_pass_9",
    ] {
        assert!(!cleaned.contains(secret), "secret leaked: {secret}\nin:\n{cleaned}");
    }
    assert!(cleaned.contains("ok=yes"));

    // Ring buffer capacity eviction & atomic file export + traversal rejection.
    let ring = LogRingBuffer::new(3);
    ring.info("t", "one");
    ring.push(LogLevel::Debug, "t", "two Bearer secret_two");
    ring.warn("t", "three");
    ring.error("t", "four");
    assert_eq!(ring.len(), 3);
    let entries = ring.entries();
    assert_eq!(entries[0].message, "two Bearer secret_two".replace("secret_two", "[REDACTED]"));
    assert_eq!(entries[2].message, "four");

    let dir = unique_temp_dir("diag");
    assert!(ring.export_to_file(&dir.join("../escape.log")).is_err());
    let export_path = dir.join("nuvio.log");
    let written = ring.export_to_file(&export_path).unwrap();
    assert!(written > 0);
    let file_text = fs::read_to_string(&export_path).unwrap();
    assert!(!file_text.contains("secret_two"));
    assert!(file_text.contains("four"));
    let _ = fs::remove_dir_all(&dir);
}

// =============================================================================
// 3. Sentry Crash-Only Sanitizer & Mock Envelope Server Golden Test
// =============================================================================

#[tokio::test]
async fn sentry_sanitizes_drops_noisy_and_posts_valid_envelope() {
    let defaults = SentryConfig::default();
    assert!(defaults.enabled);
    assert_eq!(defaults.traces_sample_rate, 0.0);
    assert!(!defaults.send_default_pii);

    // Drops ignored noisy events.
    let mut noisy1 = SentryEvent::crash("Warning", "Large HTTP payload detected");
    noisy1.server_name = Some("host-a".to_owned());
    assert!(sanitize_sentry_event(noisy1).is_none());

    let mut noisy2 = SentryEvent::crash("StrictMode", "File IO on Main Thread");
    noisy2.logger = Some("io".to_owned());
    assert!(sanitize_sentry_event(noisy2).is_none());

    // Start local mock HTTP server capturing raw envelope request.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]);
                let content_len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + content_len {
                    break;
                }
            }
        }
        let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
        stream.write_all(resp.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    });

    let cfg = SentryConfig {
        dsn: format!("http://pub123@{addr}/42"),
        allow_private_network: true,
        ..SentryConfig::default()
    };

    let mut event = SentryEvent::crash("Panic", "boom Authorization: Bearer super_secret_tok");
    event.server_name = Some("secret-hostname".to_owned());
    event.user = Some(json!({"email": "user@example.com"}));
    event.request = Some(json!({"url": "https://example.com/?token=req_tok"}));
    event.tags.insert("header".to_owned(), "X-Plex-Token: plex_tag_secret".to_owned());

    let sent = send_sentry_event(&cfg, event).await.unwrap();
    assert!(sent);

    let raw_req = server.await.unwrap();
    assert!(raw_req.starts_with("POST /api/42/envelope/ HTTP/1.1"));
    assert!(raw_req.to_ascii_lowercase().contains("application/x-sentry-envelope"));
    for leak in ["super_secret_tok", "secret-hostname", "user@example.com", "req_tok", "plex_tag_secret"] {
        assert!(!raw_req.contains(leak), "sentry leaked {leak}:\n{raw_req}");
    }
    let body = raw_req.split_once("\r\n\r\n").unwrap().1;
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines.len(), 3);
    let env_hdr: Value = serde_json::from_str(lines[0]).unwrap();
    let item_hdr: Value = serde_json::from_str(lines[1]).unwrap();
    let payload: Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(env_hdr["dsn"], cfg.dsn);
    assert_eq!(item_hdr["type"], "event");
    assert!(payload.get("server_name").is_none());
    assert!(payload.get("user").is_none());
    assert!(payload.get("request").is_none());

    // Legacy DSN password must never leak into the envelope header.
    let legacy = ParsedDsn::parse("https://pub_only:LEGACY_DSN_SECRET@sentry.example.com:8443/sub/42")
        .unwrap();
    let legacy_env = build_sentry_envelope(&legacy, &SentryEvent::crash("Panic", "boom")).unwrap();
    let legacy_text = String::from_utf8(legacy_env).unwrap();
    assert!(!legacy_text.contains("LEGACY_DSN_SECRET"));
    let legacy_hdr: Value = serde_json::from_str(legacy_text.lines().next().unwrap()).unwrap();
    assert_eq!(legacy_hdr["dsn"], "https://pub_only@sentry.example.com:8443/sub/42");
}

// =============================================================================
// 4. Ed25519 + SHA-256 Verified Auto-Updater Golden Tests (P0-03, P1-17)
// =============================================================================

async fn spawn_static_server(routes: Vec<(String, u16, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..16 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut req = [0u8; 4096];
                let n = stream.read(&mut req).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&req[..n]);
                let path = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, body) = routes
                    .iter()
                    .find(|(p, _, _)| p == path)
                    .map(|(_, s, b)| (*s, b.as_slice()))
                    .unwrap_or((404, b"not found"));
                let resp = format!(
                    "HTTP/1.1 {status} Resp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(body).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn updater_verifies_ed25519_sha256_and_fails_closed_on_tamper() {
    // Flatpak detection disables self-update cleanly.
    assert!(is_flatpak_with(Some("com.nuvio.media.desktop"), false));
    assert!(is_flatpak_with(None, true));
    assert!(!is_flatpak_with(Some(""), false));

    let dir = unique_temp_dir("updater");
    let target = dir.join("Nuvio.AppImage");
    fs::write(&target, b"OLD_BINARY").unwrap();

    let payload = b"NEW_VERIFIED_APPIMAGE_BYTES_v2".to_vec();
    let mut flipped = payload.clone();
    flipped[5] ^= 0x01;

    let sha_hex = hex::encode(Sha256::digest(&payload));
    let manifest = format!("{sha_hex}  Nuvio-x64.AppImage\n").into_bytes();

    let signing = SigningKey::from_bytes(&[42u8; 32]);
    let pk_hex = hex::encode(signing.verifying_key().to_bytes());
    let valid_sig_hex = hex::encode(signing.sign(&manifest).to_bytes());

    let wrong_signing = SigningKey::from_bytes(&[99u8; 32]);
    let wrong_sig_hex = hex::encode(wrong_signing.sign(&manifest).to_bytes());

    let base = spawn_static_server(vec![
        ("/SHA256SUMS.txt".to_owned(), 200, manifest),
        ("/SHA256SUMS.txt.sig".to_owned(), 200, valid_sig_hex.into_bytes()),
        ("/wrong.sig".to_owned(), 200, wrong_sig_hex.into_bytes()),
        ("/good.AppImage".to_owned(), 200, payload.clone()),
        ("/flipped.AppImage".to_owned(), 200, flipped),
    ])
    .await;

    let good_spec = UpdateArtifactSpec {
        filename: "Nuvio-x64.AppImage".to_owned(),
        download_url: format!("{base}/good.AppImage"),
        checksums_url: format!("{base}/SHA256SUMS.txt"),
        signature_url: format!("{base}/SHA256SUMS.txt.sig"),
        verifying_key_hex: pk_hex.clone(),
        max_bytes: 1024,
        allow_private_network: true,
    };

    // 1. Flipped 1 byte must fail closed and leave OLD_BINARY intact.
    let flipped_spec = UpdateArtifactSpec {
        download_url: format!("{base}/flipped.AppImage"),
        ..good_spec.clone()
    };
    assert!(verify_and_install_update_atomic(&flipped_spec, &target).await.is_err());
    assert_eq!(fs::read(&target).unwrap(), b"OLD_BINARY");

    // 2. Wrong Ed25519 signature must fail closed.
    let wrong_sig_spec = UpdateArtifactSpec {
        signature_url: format!("{base}/wrong.sig"),
        ..good_spec.clone()
    };
    assert!(verify_and_install_update_atomic(&wrong_sig_spec, &target).await.is_err());
    assert_eq!(fs::read(&target).unwrap(), b"OLD_BINARY");

    // 3. Missing .sig (404) must fail closed.
    let missing_sig_spec = UpdateArtifactSpec {
        signature_url: format!("{base}/missing.sig"),
        ..good_spec.clone()
    };
    assert!(verify_and_install_update_atomic(&missing_sig_spec, &target).await.is_err());
    assert_eq!(fs::read(&target).unwrap(), b"OLD_BINARY");

    // 4. Path traversal and URL-delimiter filenames must fail closed.
    for bad_name in ["../evil.exe", "a?b.AppImage", "a#b.AppImage", "a%2fb.AppImage"] {
        assert!(validate_update_filename(bad_name).is_err(), "expected reject: {bad_name}");
        let bad_spec = UpdateArtifactSpec {
            filename: bad_name.to_owned(),
            ..good_spec.clone()
        };
        assert!(verify_and_install_update_atomic(&bad_spec, &target).await.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"OLD_BINARY");
    }

    // Re-exported `send_ssrf_get_manual_redirects` rejects non-2xx final response.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    assert!(
        send_ssrf_get_manual_redirects(&client, &format!("{base}/missing.sig"), true)
            .await
            .is_err()
    );

    // 5. Oversized artifact (> max_bytes) must fail closed.
    let oversized_spec = UpdateArtifactSpec {
        max_bytes: 8,
        ..good_spec.clone()
    };
    assert!(verify_and_install_update_atomic(&oversized_spec, &target).await.is_err());
    assert_eq!(fs::read(&target).unwrap(), b"OLD_BINARY");

    // 6. Valid Ed25519 + SHA-256 succeeds and atomically swaps target.
    let installed = verify_and_install_update_atomic(&good_spec, &target).await.unwrap();
    assert_eq!(installed.sha256_hex, sha_hex);
    assert_eq!(installed.size_bytes, payload.len() as u64);
    assert_eq!(fs::read(&target).unwrap(), payload);

    // Zero leftover temp files.
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

// =============================================================================
// 5. OS Media Controls (MPRIS2, OsMediaControls, macOS) & Keep-Awake Tests
// =============================================================================

struct RecordingMediaBackend {
    events: Arc<Mutex<Vec<String>>>,
}

impl OsMediaControlsBackend for RecordingMediaBackend {
    fn attach_hwnd(&mut self, hwnd: isize) -> Result<(), AppError> {
        self.events.lock().unwrap().push(format!("attach:{hwnd}"));
        Ok(())
    }
    fn update_metadata(&mut self, metadata: &MediaMetadata) -> Result<(), AppError> {
        self.events.lock().unwrap().push(format!("meta:{}", metadata.title));
        Ok(())
    }
    fn set_status(&mut self, status: MediaPlaybackStatus) -> Result<(), AppError> {
        self.events.lock().unwrap().push(format!("status:{}", status.as_mpris_str()));
        Ok(())
    }
    fn clear(&mut self) -> Result<(), AppError> {
        self.events.lock().unwrap().push("clear".to_owned());
        Ok(())
    }
}

struct MockKeepAwakeBackend {
    acquires: Arc<Mutex<usize>>,
    releases: Arc<Mutex<usize>>,
}

impl KeepAwakeBackend for MockKeepAwakeBackend {
    fn acquire(&mut self) -> Result<(), AppError> {
        *self.acquires.lock().unwrap() += 1;
        Ok(())
    }
    fn release(&mut self) -> Result<(), AppError> {
        *self.releases.lock().unwrap() += 1;
        Ok(())
    }
}

#[test]
fn mpris_state_os_media_controls_and_keep_awake_round_trip() {
    // Full MPRIS2 state machine round-trip.
    assert_eq!(MPRIS_DESKTOP_ENTRY, "com.nuvio.media.desktop");
    let mut mpris = MprisState::new();
    let meta = MediaMetadata {
        title: "Andor".to_owned(),
        subtitle: Some("S01E06 - The Eye".to_owned()),
        artist: Some("Tony Gilroy".to_owned()),
        album: None,
        artwork_url: Some("https://cdn.example.com/andor.jpg".to_owned()),
        duration_ms: Some(3_000_000),
        position_ms: 60_000,
        playback_rate: 1.25,
        volume: 0.75,
    };
    mpris.update_metadata(&meta);
    mpris.set_status(MediaPlaybackStatus::Playing);

    assert_eq!(mpris.playback_status(), "Playing");
    assert_eq!(mpris.position_us(), 60_000_000);
    assert_eq!(mpris.volume(), 0.75);
    assert_eq!(mpris.set_volume(1.5), Some(MediaControlCommand::SetVolume(1.0)));
    assert_eq!(mpris.rate(), 1.25);
    assert_eq!(mpris.set_rate(10.0), mpris.maximum_rate());
    assert_eq!(
        mpris.set_rate_command(1.5),
        Some(MediaControlCommand::SetRate(1.5))
    );
    assert_eq!(mpris.set_rate_command(f64::NAN), None);
    assert_eq!(mpris.seek(500), None);
    assert_eq!(mpris.seek(0), None);
    assert_eq!(mpris.seek(10_000_000), Some(MediaControlCommand::SeekRelativeMs(10_000)));
    assert_eq!(mpris.position_us(), 70_000_000);
    assert_eq!(
        mpris.set_position(MPRIS_TRACK_ID, 120_000_000),
        Some(MediaControlCommand::SetPositionMs(120_000))
    );
    assert_eq!(mpris.set_position("/wrong/track", 1_000), None);
    assert_eq!(mpris.set_position(MPRIS_TRACK_ID, -1), None);
    assert_eq!(mpris.next(), Some(MediaControlCommand::Next));
    assert_eq!(mpris.previous(), Some(MediaControlCommand::Previous));
    assert_eq!(mpris.raise(), Some(MediaControlCommand::Raise));
    assert_eq!(mpris.quit(), Some(MediaControlCommand::Quit));
    let map = mpris.metadata_map();
    assert_eq!(map.get("xesam:title"), Some(&MprisMetadataValue::String("Andor".to_owned())));
    assert_eq!(map.get("mpris:length"), Some(&MprisMetadataValue::Int64(3_000_000_000)));

    // OsMediaControls metadata/status/clear lifecycle & command broadcast.
    let events = Arc::new(Mutex::new(Vec::new()));
    let controls = OsMediaControls::with_backend(Box::new(RecordingMediaBackend {
        events: Arc::clone(&events),
    }));
    let mut rx = controls.subscribe_commands();
    controls.attach_hwnd(0x1234).unwrap();
    controls.update_metadata(&meta).unwrap();
    controls.set_status(MediaPlaybackStatus::Playing).unwrap();
    assert_eq!(controls.current_status(), MediaPlaybackStatus::Playing);
    controls.emit_command(MediaControlCommand::Pause);
    assert_eq!(rx.try_recv().unwrap(), MediaControlCommand::Pause);
    controls.clear().unwrap();
    assert_eq!(controls.current_status(), MediaPlaybackStatus::Stopped);
    assert_eq!(
        *events.lock().unwrap(),
        vec!["attach:4660", "meta:Andor", "status:Playing", "clear"]
    );

    // macOS NowPlaying adapter mirrors metadata and maps remote next/prev to +/-10s.
    let (tx, mut mac_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut mac = MacOsNowPlayingAdapter::new(tx);
    mac.update_metadata(&meta).unwrap();
    mac.set_status(MediaPlaybackStatus::Paused).unwrap();
    assert_eq!(mac.last_published().unwrap().playback_rate, 0.0);
    assert!(mac.dispatch_remote_event(MacOsRemoteEvent::NextTrack));
    assert_eq!(mac_rx.try_recv().unwrap(), MediaControlCommand::SeekRelativeMs(10_000));
    assert!(mac.dispatch_remote_event(MacOsRemoteEvent::PreviousTrack));
    assert_eq!(mac_rx.try_recv().unwrap(), MediaControlCommand::SeekRelativeMs(-10_000));

    // KeepAwakeManager refcount acquire/drop lifecycle.
    let acq = Arc::new(Mutex::new(0));
    let rel = Arc::new(Mutex::new(0));
    let mgr = KeepAwakeManager::with_backend(Box::new(MockKeepAwakeBackend {
        acquires: Arc::clone(&acq),
        releases: Arc::clone(&rel),
    }));
    assert!(!mgr.is_active());
    let g1 = mgr.acquire().unwrap();
    let g2 = mgr.acquire().unwrap();
    assert!(mgr.is_active());
    assert_eq!(mgr.ref_count(), 2);
    assert_eq!(*acq.lock().unwrap(), 1);
    assert_eq!(*rel.lock().unwrap(), 0);
    drop(g1);
    assert!(mgr.is_active());
    assert_eq!(mgr.ref_count(), 1);
    assert_eq!(*rel.lock().unwrap(), 0);
    drop(g2);
    assert!(!mgr.is_active());
    assert_eq!(mgr.ref_count(), 0);
    assert_eq!(*rel.lock().unwrap(), 1);
}
