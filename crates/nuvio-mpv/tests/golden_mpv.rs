use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use nuvio_core::redact_sensitive;
use nuvio_mpv::{
    ActionLane, ClearKeyLavfOptions, DEFAULT_INSET_PX, DEFAULT_PIP_WIDTH, DeinterlaceMode,
    DiscoveredPlayer, EXTERNAL_SAVE_INTERVAL_MS, ExternalLaunchRequest, ExternalPlaybackTracker,
    ExternalPlayerKind, INNERTUBE_CLIENTS, LetterboxDetector, LetterboxTracker, MIN_PIP_HEIGHT,
    MIN_PIP_WIDTH, MinPipSize, NightMode, PipAspectLock, PipBounds, PipResizeEdge, PipState,
    PlayerAction, ResizeMode, ScreenshotMode, SubtitleStyle, TRAILER_IDLE_REAP_TIMEOUT,
    TrailerBackend, TrailerEngine, TrailerMode, WorkArea, aspect_locked_resize,
    build_audio_filter_chain, build_edl_separate_audio, build_launch_plan,
    build_mn_alternate_urls, choose_trailer_mode, clamp_audio_amp_db, clamp_audio_delay_secs,
    clamp_pan, clamp_pip_bounds, clamp_speed, clamp_zoom, codec_display_name, default_pip_bounds,
    evaluate_linux_pip_capability, extract_youtube_video_id, monitor_mpv_ipc, monitor_vlc_telnet,
    parse_desktop_exec_program, pip_hit_test,
};

#[test]
fn all_player_actions_serde_roundtrip_and_lane_routing() {
    let actions = vec![
        PlayerAction::ControlsReady,
        PlayerAction::CursorActivity,
        PlayerAction::KeepChromeVisible,
        PlayerAction::HideChrome,
        PlayerAction::ToggleChrome,
        PlayerAction::ParentalGuideComplete,
        PlayerAction::ToggleFullscreen { from_escape: true },
        PlayerAction::PictureInPicture,
        PlayerAction::DragWindow,
        PlayerAction::ResizeWindow { hit_test: 17 },
        PlayerAction::SetPipLocked { locked: true },
        PlayerAction::SetPlaybackState { playing: true },
        PlayerAction::SetPlaybackStateQuiet { playing: false },
        PlayerAction::Back,
        PlayerAction::SeekBack,
        PlayerAction::SeekForward,
        PlayerAction::SeekRelative { delta_secs: -5.0 },
        PlayerAction::KeyboardToggle,
        PlayerAction::KeyboardSeekBack,
        PlayerAction::KeyboardSeekForward,
        PlayerAction::ScrubChange { position_ms: 1234.0 },
        PlayerAction::ScrubFinish { position_ms: 5678.0 },
        PlayerAction::SetPlaybackSpeed { speed: 1.5 },
        PlayerAction::HoldSpeed {
            active: true,
            speed: 2.0,
        },
        PlayerAction::VolumeChange { level: 1.2 },
        PlayerAction::VolumeChangeTemporary { level: 0.0 },
        PlayerAction::SetMute { muted: true },
        PlayerAction::ToggleMute,
        PlayerAction::Resize,
        PlayerAction::SetResizeMode {
            mode: ResizeMode::Zoom,
        },
        PlayerAction::Sources,
        PlayerAction::ReloadSources,
        PlayerAction::SelectSource { index: 2 },
        PlayerAction::Episodes,
        PlayerAction::SelectEpisode { index: 4 },
        PlayerAction::BackToEpisodes,
        PlayerAction::ReloadEpisodeStreams,
        PlayerAction::SelectEpisodeStream { index: 1 },
        PlayerAction::SelectChapter { index: 3 },
        PlayerAction::StreamInfo,
        PlayerAction::External,
        PlayerAction::VideoSettings,
        PlayerAction::SkipInterval,
        PlayerAction::PlayNextEpisode,
        PlayerAction::DismissNextEpisode,
        PlayerAction::ExitStillWatching,
        PlayerAction::SubmitIntro,
        PlayerAction::SubmitIntroSegment { segment: 1 },
        PlayerAction::SubmitIntroStart { seconds: 10.0 },
        PlayerAction::SubmitIntroEnd { seconds: 90.0 },
        PlayerAction::SubmitIntroCommit,
        PlayerAction::EnableP2pForPlayerControls,
        PlayerAction::CancelP2pForPlayerControls,
        PlayerAction::SelectAudioTrack { id: 2 },
        PlayerAction::SetAudioDelayMs { delay_ms: -250 },
        PlayerAction::SetAudioAmplificationDb { db: 6.0 },
        PlayerAction::SetNightMode {
            mode: NightMode::Heavy,
        },
        PlayerAction::SetCenterMix { enabled: true },
        PlayerAction::SetDeinterlace {
            mode: DeinterlaceMode::Auto,
        },
        PlayerAction::SetZoom { zoom: 0.5 },
        PlayerAction::SetPan { x: 0.2, y: -0.1 },
        PlayerAction::Screenshot {
            mode: ScreenshotMode::Subtitles,
            path: Some("shot.png".to_owned()),
        },
        PlayerAction::FrameStep,
        PlayerAction::FrameBackStep,
        PlayerAction::ToggleStatsOverlay,
        PlayerAction::SetRtxVsr { enabled: true },
        PlayerAction::SetRtxHdr { enabled: true },
        PlayerAction::SelectBuiltInSubtitleTrack { index: 0 },
        PlayerAction::SelectSubtitleTrack { id: 1 },
        PlayerAction::SelectSecondarySubtitleTrack { id: Some(2) },
        PlayerAction::SelectAddonSubtitle { index: 3 },
        PlayerAction::AddExternalSubtitle {
            path_or_url: "https://subs.example.com/en.srt".to_owned(),
            select: true,
            title: None,
            lang: None,
        },
        PlayerAction::ClearExternalSubtitles,
        PlayerAction::SubtitleVisibility { visible: true },
        PlayerAction::SubtitleDelayDelta { delta_ms: 100 },
        PlayerAction::SubtitleDelayReset,
        PlayerAction::SubtitleCustomStyleToggle,
        PlayerAction::SubtitleFontSizeDelta { delta: 2 },
        PlayerAction::SubtitleOutlineToggle,
        PlayerAction::SubtitleBoldToggle,
        PlayerAction::SubtitleShadowToggle,
        PlayerAction::SubtitleBottomOffsetDelta { delta: 5 },
        PlayerAction::SubtitleTextOpacity { opacity: 80 },
        PlayerAction::SubtitleBackgroundOpacity { opacity: 40 },
        PlayerAction::SubtitleShadowOpacityDelta { delta: 5 },
        PlayerAction::SubtitleShadowSizeDelta { delta: 1 },
        PlayerAction::SubtitleTextColor { swatch_index: 1 },
        PlayerAction::SubtitleOutlineColor { swatch_index: 0 },
        PlayerAction::SubtitleBackgroundColor { swatch_index: 2 },
        PlayerAction::SubtitleFont { index: 0 },
        PlayerAction::SubtitleFontRemove { index: 0 },
        PlayerAction::SubtitleFontImport,
        PlayerAction::SubtitleStyleReset,
        PlayerAction::SetSubtitleStyle {
            style: SubtitleStyle::default(),
        },
        PlayerAction::SubtitleAutoSyncReload,
        PlayerAction::SubtitleAutoSyncCapture,
        PlayerAction::SubtitleAutoSyncCue { index: 4 },
        PlayerAction::PartyStart,
        PlayerAction::PartyCopyInvite,
        PlayerAction::PartyWatch,
        PlayerAction::PartySwitch,
        PlayerAction::PartyCatchUp,
        PlayerAction::PartyLeave,
        PlayerAction::PartyEnd,
        PlayerAction::PartyHostOnly { enabled: true },
        PlayerAction::PartySharing { enabled: false },
        PlayerAction::PartyChatVisible { visible: true },
        PlayerAction::PartyRemoveMember {
            member_id: "mem-1".to_owned(),
        },
        PlayerAction::PartyChatSend {
            text: "Hello watch party!".to_owned(),
        },
        PlayerAction::PartyChatRetry {
            client_key: "key-123".to_owned(),
        },
    ];

    // Confirm zero duplicates and exact serde round-trip on every action.
    let mut seen = std::collections::HashSet::new();
    for action in &actions {
        assert!(
            seen.insert(action.action_name()),
            "duplicate action {}",
            action.action_name()
        );
        assert!(action.validate().is_ok(), "unexpected validation failure for {action:?}");
        let json = serde_json::to_string(action).expect("serialize action");
        assert!(!json.contains("partyChatSend:"), "base64-in-type hack forbidden");
        let parsed: PlayerAction = serde_json::from_str(&json).expect("deserialize action");
        assert_eq!(&parsed, action);
        assert_eq!(parsed.action_name(), action.action_name());
    }

    assert_eq!(PlayerAction::SeekForward.lane(), ActionLane::MpvCore);
    assert_eq!(PlayerAction::SetNightMode { mode: NightMode::Light }.lane(), ActionLane::MpvCore);
    assert_eq!(PlayerAction::PictureInPicture.lane(), ActionLane::SurfacePip);
    assert_eq!(PlayerAction::ResizeWindow { hit_test: 17 }.lane(), ActionLane::SurfacePip);
    assert_eq!(PlayerAction::PartyStart.lane(), ActionLane::AppHost);
    assert_eq!(
        PlayerAction::PartyChatSend {
            text: "a".repeat(501)
        }
        .validate(),
        Err("party chat message exceeds 500 characters")
    );
    assert_eq!(clamp_speed(0.05), 0.25);
    assert_eq!(clamp_speed(9.99), 4.0);
    assert_eq!(clamp_audio_delay_secs(90_000), 60.0);
    assert_eq!(clamp_audio_amp_db(40.0), 24.0);
    assert_eq!(clamp_zoom(10.0), 4.0);
    assert_eq!(clamp_pan(-5.0), -1.0);
}

#[test]
fn codec_names_audio_filters_edl_and_clearkey_redaction() {
    assert_eq!(codec_display_name("hevc"), "HEVC");
    assert_eq!(codec_display_name("h264"), "H.264");
    assert_eq!(codec_display_name("av1"), "AV1");
    assert_eq!(codec_display_name("eac3"), "E-AC-3");
    assert_eq!(codec_display_name("eac3 atmos"), "E-AC-3-JOC");
    assert_eq!(codec_display_name("ac3"), "AC-3");
    assert_eq!(codec_display_name("dts"), "DTS");
    assert_eq!(codec_display_name("dts-hd"), "DTS-HD");
    assert_eq!(codec_display_name("truehd"), "TrueHD");
    assert_eq!(codec_display_name("opus"), "Opus");

    let af = build_audio_filter_chain(6.0, NightMode::Medium, true);
    assert!(af.contains("volume=volume=6.00dB"));
    assert!(af.contains("dynaudnorm=f=300:g=11:p=0.92:m=10"));
    assert!(af.contains("pan=stereo|"));
    assert_eq!(build_audio_filter_chain(0.0, NightMode::Off, false), "");

    let edl = build_edl_separate_audio("file:///C:/Movies/v;1.mp4", "https://cdn.example.com/a,1.m4a");
    let v_str = "C:/Movies/v;1.mp4";
    let a_str = "https://cdn.example.com/a,1.m4a";
    assert_eq!(
        edl,
        format!("edl://!no_clip;%{}%{v_str};!new_stream;!no_clip;%{}%{a_str}", v_str.len(), a_str.len())
    );

    let kid = "aabbccddeeff00112233445566778899";
    let key = "11223344556677889900aabbccddeeff";
    let ck = ClearKeyLavfOptions::new(vec![(kid.to_owned(), key.to_owned())]);
    assert!(!format!("{ck:?}").contains(key));
    assert!(!format!("{ck}").contains(kid));
    let formatted = ck.format_lavf_option().unwrap();
    let scrubbed = redact_sensitive(&formatted);
    assert!(!scrubbed.contains(kid));
    assert!(!scrubbed.contains(key));

    let ass_scaled = SubtitleStyle {
        is_ass_track: true,
        use_libass: true,
        font_size_sp: 24.0,
        ..Default::default()
    }
    .to_mpv_properties();
    assert!(ass_scaled.iter().any(|(k, v)| *k == "sub-ass-override" && v == "scale"));
    assert!(ass_scaled.iter().any(|(k, v)| *k == "sub-pos" && v == "100.0"));

    // Resetting to defaults must explicitly clear sticky sub-font, sub-scale, and sub-ass-style-overrides.
    let reset_props = SubtitleStyle::default().to_mpv_properties();
    assert!(reset_props.iter().any(|(k, v)| *k == "sub-font" && v.is_empty()));
    assert!(reset_props.iter().any(|(k, v)| *k == "sub-scale" && v == "1.0"));
    assert!(reset_props.iter().any(|(k, v)| *k == "sub-ass-style-overrides" && v.is_empty()));
}

#[test]
fn pip_geometry_all_8_edges_clamp_lock_and_atomic_aspect() {
    let work = WorkArea {
        x: 0,
        y: 0,
        width: 1920,
        height: 1040,
    };
    let aspect = Arc::new(PipAspectLock::default());
    aspect.store(16.0 / 9.0);
    assert!((aspect.load() - 16.0 / 9.0).abs() < 1e-4);
    aspect.store(f32::NAN);
    assert!((aspect.load() - 16.0 / 9.0).abs() < 1e-4);

    let def = default_pip_bounds(work, aspect.load());
    assert_eq!(def.width, DEFAULT_PIP_WIDTH);
    assert_eq!(def.x, work.right() - def.width - DEFAULT_INSET_PX);
    assert_eq!(def.y, work.bottom() - def.height - DEFAULT_INSET_PX);

    let ratio = 16.0 / 9.0_f32;
    let min = MinPipSize::default();
    let edges = [
        PipResizeEdge::Left,
        PipResizeEdge::Right,
        PipResizeEdge::Top,
        PipResizeEdge::Bottom,
        PipResizeEdge::TopLeft,
        PipResizeEdge::TopRight,
        PipResizeEdge::BottomLeft,
        PipResizeEdge::BottomRight,
    ];
    for edge in edges {
        let shrunk = aspect_locked_resize(
            edge,
            PipBounds {
                x: 500,
                y: 400,
                width: 100,
                height: 80,
            },
            ratio,
            min,
        );
        assert!(shrunk.width >= MIN_PIP_WIDTH);
        assert!(shrunk.height >= MIN_PIP_HEIGHT);
        let actual_ratio = shrunk.width as f32 / shrunk.height as f32;
        assert!(
            (actual_ratio - ratio).abs() < 0.03,
            "edge {edge:?} ratio drift: {actual_ratio} vs {ratio}"
        );

        let grown = aspect_locked_resize(
            edge,
            PipBounds {
                x: 500,
                y: 400,
                width: 800,
                height: 600,
            },
            ratio,
            min,
        );
        let grown_ratio = grown.width as f32 / grown.height as f32;
        assert!((grown_ratio - ratio).abs() < 0.02);
    }

    // Anchor verification on Left / Top / TopLeft / BottomRight.
    let base = PipBounds {
        x: 400,
        y: 300,
        width: 640,
        height: 400,
    };
    let tl = aspect_locked_resize(PipResizeEdge::TopLeft, base, ratio, min);
    assert_eq!(tl.x + tl.width, base.x + base.width);
    assert_eq!(tl.y + tl.height, base.y + base.height);
    // Left and Right share the same vertical anchor (top edge).
    let left_r = aspect_locked_resize(PipResizeEdge::Left, base, ratio, min);
    let right_r = aspect_locked_resize(PipResizeEdge::Right, base, ratio, min);
    assert_eq!(left_r.y, base.y);
    assert_eq!(right_r.y, base.y);
    assert_eq!(left_r.x + left_r.width, base.x + base.width);
    assert_eq!(right_r.x, base.x);
    // Portrait aspect on short work area scales default bounds uniformly without distortion.
    let short_work = WorkArea {
        x: 0,
        y: 0,
        width: 1280,
        height: 400,
    };
    let portrait = default_pip_bounds(short_work, 0.5);
    assert!(portrait.height <= short_work.height);
    assert!(((portrait.width as f32 / portrait.height as f32) - 0.5).abs() < 0.05);

    let clamped = clamp_pip_bounds(
        PipBounds {
            x: 2500,
            y: -100,
            width: 480,
            height: 270,
        },
        work,
        min,
    );
    assert_eq!(clamped.x, work.right() - 480);
    assert_eq!(clamped.y, 0);

    // Hit test corners/borders/client.
    let box_r = PipBounds {
        x: 100,
        y: 100,
        width: 400,
        height: 225,
    };
    assert_eq!(pip_hit_test(box_r, 102, 102, 8), 13); // TopLeft
    assert_eq!(pip_hit_test(box_r, 498, 323, 8), 17); // BottomRight
    assert_eq!(pip_hit_test(box_r, 250, 200, 8), 1); // Client

    // Locked state ignores drag/resize.
    let mut state = PipState::new(Arc::clone(&aspect), evaluate_linux_pip_capability(false, true));
    let entered = state
        .enter(
            PipBounds {
                x: 0,
                y: 0,
                width: 1280,
                height: 820,
            },
            work,
        )
        .unwrap();
    assert_eq!(entered, def);
    state.set_locked(true);
    assert!(state.drag_by(-50, -50, work).is_none());
    assert!(state.resize(PipResizeEdge::TopLeft, entered, work).is_none());
    assert!(!evaluate_linux_pip_capability(true, false).is_supported());
    assert!(evaluate_linux_pip_capability(true, true).is_supported());
}

#[test]
fn external_player_cli_hardening_rejects_smuggling_and_clearkey() {
    let mpv = DiscoveredPlayer {
        id: "mpv".to_owned(),
        name: "mpv".to_owned(),
        kind: ExternalPlayerKind::Mpv,
        executable: PathBuf::from("mpv"),
        supports_ipc: true,
    };
    let vlc = DiscoveredPlayer {
        id: "vlc".to_owned(),
        name: "VLC".to_owned(),
        kind: ExternalPlayerKind::Vlc,
        executable: PathBuf::from("vlc"),
        supports_ipc: true,
    };

    for bad_url in [
        "file:///etc/passwd",
        "edl://!no_clip;%3%abc",
        "lavfi://testsrc",
        "mf://*.png",
        "fd://0",
        "--script=/tmp/evil.lua",
        "https://cdn.example.com/v.mp4\r\n--script=/evil.lua",
        "https://cdn.example.com/v.mp4\0extra",
    ] {
        let req = ExternalLaunchRequest {
            source_url: bad_url.to_owned(),
            ..Default::default()
        };
        assert!(build_launch_plan(&mpv, &req).is_err(), "expected rejection for {bad_url}");
    }

    // ClearKey must be blocked explicitly.
    let ck_req = ExternalLaunchRequest {
        source_url: "https://cdn.example.com/drm.mpd".to_owned(),
        has_clear_key: true,
        ..Default::default()
    };
    assert!(build_launch_plan(&mpv, &ck_req).is_err());

    // Valid mpv request keeps auth header & signed URL strictly off argv and inside IPC bootstrap commands.
    let tmp_sub = std::env::temp_dir().join(format!("nuvio-mpv-sub-{}.srt", std::process::id()));
    std::fs::write(&tmp_sub, b"1\n00:00:00,000 --> 00:00:01,000\nhi\n").unwrap();
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_owned(), "Bearer TOP_SECRET_TOKEN".to_owned());
    let req = ExternalLaunchRequest {
        source_url: "https://cdn.example.com/movie.mkv?token=SIGNED_URL_SECRET".to_owned(),
        title: Some("Dune\r\n--script=bad".to_owned()),
        start_position_ms: Some(42_500),
        headers,
        subtitles: vec![
            tmp_sub.to_string_lossy().into_owned(),
            "ftp://bad.example.com/en.srt".to_owned(),
            "C:/definitely-does-not-exist/en.srt".to_owned(),
        ],
        has_clear_key: false,
        ..Default::default()
    };
    let plan = build_launch_plan(&mpv, &req).unwrap();
    let _ = std::fs::remove_file(&tmp_sub);
    let joined_argv = plan.args.join(" ");
    assert!(!joined_argv.contains("TOP_SECRET_TOKEN"));
    assert!(!joined_argv.contains("SIGNED_URL_SECRET"));
    assert!(!joined_argv.contains('\r'));
    assert!(!joined_argv.contains('\n'));
    assert!(plan.ipc_endpoint.is_some());
    assert!(plan.ipc_bootstrap_commands.iter().any(|c| c.contains("TOP_SECRET_TOKEN")));
    assert!(plan.ipc_bootstrap_commands.iter().any(|c| c.contains("loadfile")));
    let sub_cmds: Vec<_> = plan
        .ipc_bootstrap_commands
        .iter()
        .filter(|c| c.contains("sub-add"))
        .collect();
    assert_eq!(sub_cmds.len(), 1);

    // freedesktop .desktop Exec= quoting parser.
    assert_eq!(
        parse_desktop_exec_program("\"/opt/My Player/mpv\" --fs %U").as_deref(),
        Some("/opt/My Player/mpv")
    );
    assert_eq!(
        parse_desktop_exec_program("/usr/bin/my\\ player %f").as_deref(),
        Some("/usr/bin/my player")
    );
    assert_eq!(parse_desktop_exec_program("\"unterminated"), None);

    // VLC inserts `--` before positional URL, binds strictly to 127.0.0.1, and refuses secret headers.
    let vlc_secret_req = ExternalLaunchRequest {
        source_url: "https://cdn.example.com/movie.mp4".to_owned(),
        headers: req.headers.clone(),
        ..Default::default()
    };
    assert!(build_launch_plan(&vlc, &vlc_secret_req).is_err());

    let vlc_ok_req = ExternalLaunchRequest {
        source_url: "https://cdn.example.com/movie.mp4".to_owned(),
        title: Some("Test".to_owned()),
        ..Default::default()
    };
    let vlc_plan = build_launch_plan(&vlc, &vlc_ok_req).unwrap();
    let dd_pos = vlc_plan.args.iter().position(|a| a == "--").expect("must contain --");
    assert_eq!(vlc_plan.args[dd_pos + 1], "https://cdn.example.com/movie.mp4");
    assert!(vlc_plan.vlc_telnet_addr.as_deref().unwrap().starts_with("127.0.0.1:"));
    assert!(vlc_plan.vlc_telnet_password.as_deref().unwrap().len() >= 16);

    // Reject .bat / .cmd script executables on Windows.
    for script_exe in ["evil.bat", r"C:\temp\player.CMD"] {
        let bad_player = DiscoveredPlayer {
            id: "custom".to_owned(),
            name: "Bad".to_owned(),
            kind: ExternalPlayerKind::Custom,
            executable: PathBuf::from(script_exe),
            supports_ipc: false,
        };
        assert!(build_launch_plan(&bad_player, &vlc_ok_req).is_err());
    }

    // Leading '-' in metadata title is sanitized; leading '-' or dangerous scheme in subtitles dropped.
    let mut meta_headers = BTreeMap::new();
    meta_headers.insert("Referer".to_owned(), "--evil-ref".to_owned());
    let sanitized_plan = build_launch_plan(
        &vlc,
        &ExternalLaunchRequest {
            source_url: "https://cdn.example.com/movie.mp4".to_owned(),
            title: Some("--script=evil.lua".to_owned()),
            headers: meta_headers,
            subtitles: vec![
                "--sub-evil".to_owned(),
                "lavfi://testsrc".to_owned(),
                "https://cdn.example.com/en.srt".to_owned(),
            ],
            ..Default::default()
        },
    )
    .unwrap();
    assert!(sanitized_plan.args.iter().any(|a| a == "--meta-title=script=evil.lua"));
    assert!(!sanitized_plan.args.iter().any(|a| a.starts_with("--http-referrer=")));
    assert!(sanitized_plan.args.iter().any(|a| a == "--sub-file=https://cdn.example.com/en.srt"));

    // Existing canonical local file is permitted with `--` separator; non-existent path rejected.
    let tmp_media = std::env::temp_dir().join(format!("nuvio-mpv-ext-{}.mp4", std::process::id()));
    std::fs::write(&tmp_media, b"fake").unwrap();
    let local_plan = build_launch_plan(
        &vlc,
        &ExternalLaunchRequest {
            source_url: tmp_media.to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap();
    let dd_local = local_plan.args.iter().position(|a| a == "--").expect("must contain --");
    assert!(local_plan.args[dd_local + 1].ends_with(".mp4"));
    let _ = std::fs::remove_file(&tmp_media);

    // Randomized IPC endpoints must differ across calls.
    let ep1 = nuvio_mpv::generate_mpv_ipc_endpoint();
    let ep2 = nuvio_mpv::generate_mpv_ipc_endpoint();
    assert_ne!(ep1, ep2);
    assert!(ep1.contains("nuvio-mpv-"));
}

#[test]
fn mock_mpv_ipc_and_vlc_telnet_monitors_track_progress_seek_pause_eof() {
    // 1. Mock mpv JSON IPC server over loopback.
    let mpv_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mpv_addr = mpv_listener.local_addr().unwrap();
    let mpv_server = thread::spawn(move || {
        let (mut sock, _) = mpv_listener.accept().unwrap();
        let mut reader = BufReader::new(sock.try_clone().unwrap());
        let mut line = String::new();
        for _ in 0..4 {
            line.clear();
            let _ = reader.read_line(&mut line);
        }
        let events = [
            r#"{"event":"property-change","name":"duration","data":120.0}"#,
            r#"{"event":"property-change","name":"pause","data":false}"#,
            r#"{"event":"property-change","name":"time-pos","data":10.0}"#,
            r#"{"event":"property-change","name":"time-pos","data":45.0}"#, // +35s seek
            r#"{"event":"property-change","name":"pause","data":true}"#,
            r#"{"event":"property-change","name":"eof-reached","data":true}"#,
        ];
        for ev in events {
            writeln!(sock, "{ev}").unwrap();
            sock.flush().unwrap();
        }
    });

    let mpv_updates = Arc::new(Mutex::new(Vec::new()));
    let mpv_sink = Arc::clone(&mpv_updates);
    monitor_mpv_ipc(&mpv_addr.to_string(), &[], Some(120_000), move |u| {
        mpv_sink.lock().unwrap().push(u);
    })
    .unwrap();
    mpv_server.join().unwrap();
    let list = mpv_updates.lock().unwrap();
    assert!(list.iter().any(|u| u.position_ms == 10_000 && u.playing));
    assert!(list.iter().any(|u| u.position_ms == 45_000 && u.is_seek));
    assert!(list.iter().any(|u| !u.playing));
    assert!(list.iter().any(|u| u.eof));

    // 2. Mock VLC Lua CLI telnet server verifying password auth + 500ms-style polling protocol.
    let vlc_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let vlc_addr = vlc_listener.local_addr().unwrap();
    let expected_pw = "deadbeef01234567".to_owned();
    let pw_clone = expected_pw.clone();
    let vlc_server = thread::spawn(move || {
        let (mut sock, _) = vlc_listener.accept().unwrap();
        let mut reader = BufReader::new(sock.try_clone().unwrap());
        let mut auth = String::new();
        reader.read_line(&mut auth).unwrap();
        assert_eq!(auth.trim(), pw_clone);

        for resp in [
            "( state playing )\n10\n120\n",
            "( state paused )\n35\n120\n",
            "( state stopped )\n",
        ] {
            for _ in 0..3 {
                let mut cmd = String::new();
                if reader.read_line(&mut cmd).unwrap() == 0 {
                    return;
                }
            }
            sock.write_all(resp.as_bytes()).unwrap();
            sock.flush().unwrap();
        }
    });

    let vlc_updates = Arc::new(Mutex::new(Vec::new()));
    let vlc_sink = Arc::clone(&vlc_updates);
    monitor_vlc_telnet(
        &vlc_addr.to_string(),
        &expected_pw,
        Some(120_000),
        Duration::from_millis(200),
        move |u| {
            vlc_sink.lock().unwrap().push(u);
        },
    )
    .unwrap();
    vlc_server.join().unwrap();
    let v_list = vlc_updates.lock().unwrap();
    assert!(v_list.iter().any(|u| u.position_ms == 10_000 && u.playing));
    assert!(v_list.iter().any(|u| u.position_ms == 35_000 && !u.playing && u.is_seek));

    // 3. Tracker 10s save throttle check.
    let mut tracker = ExternalPlaybackTracker::new(Some(600_000));
    let t0 = Utc.with_ymd_and_hms(2026, 12, 25, 12, 0, 0).unwrap();
    let u1 = tracker.update(1_000, 600_000, true, false, t0).unwrap();
    assert!(u1.should_save_progress);
    let u2 = tracker
        .update(5_000, 600_000, true, false, t0 + chrono::Duration::milliseconds(4_000))
        .unwrap();
    assert!(!u2.should_save_progress);
    let u3 = tracker
        .update(
            11_000,
            600_000,
            true,
            false,
            t0 + chrono::Duration::milliseconds(EXTERNAL_SAVE_INTERVAL_MS),
        )
        .unwrap();
    assert!(u3.should_save_progress);
}

#[test]
fn innertube_mn_builder_letterbox_and_25_cycle_trailer_engine() {
    assert_eq!(INNERTUBE_CLIENTS[0].key, "visionos");
    assert_eq!(INNERTUBE_CLIENTS[1].key, "android");
    assert_eq!(INNERTUBE_CLIENTS[2].key, "ios");
    assert_eq!(
        extract_youtube_video_id("https://youtu.be/dQw4w9WgXcQ"),
        Some("dQw4w9WgXcQ".to_owned())
    );
    assert_eq!(
        extract_youtube_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=5s"),
        Some("dQw4w9WgXcQ".to_owned())
    );

    let alts = build_mn_alternate_urls(
        "https://rr1---sn-abc123-def4.googlevideo.com/videoplayback?mn=sn-ghi567-jkl8,sn-mno901-pqr2&itag=18",
    );
    assert_eq!(alts.len(), 3);
    assert!(alts[1].contains("rr1---sn-ghi567-jkl8.googlevideo.com"));
    assert!(alts[2].contains("rr2---sn-mno901-pqr2.googlevideo.com"));

    assert_eq!(
        choose_trailer_mode("video/mp4; codecs=\"avc1.640028\"", false, false, false),
        TrailerMode::Html5Direct
    );
    assert_eq!(
        choose_trailer_mode("video/mp4; codecs=\"avc1.640028\"", false, false, true),
        TrailerMode::Html5Proxy
    );
    assert_eq!(
        choose_trailer_mode("video/webm; codecs=\"vp9\"", false, false, false),
        TrailerMode::MpvHeadlessFrames
    );
    assert_eq!(
        choose_trailer_mode("video/mp4; codecs=\"avc1.640028\"", false, true, false),
        TrailerMode::MpvHeadlessFrames
    );

    // LetterboxDetector: 64x120 16:9 frame containing 2.39:1 picture (~12.8% top/bottom bars).
    let (w, h) = (LetterboxDetector::SAMPLE_WIDTH, LetterboxDetector::SAMPLE_HEIGHT);
    let bar_rows = 15usize; // 15 / 120 = 0.125
    let mut letterboxed = vec![0xFF101010_u32; w * h];
    for r in bar_rows..(h - bar_rows) {
        for c in 0..w {
            letterboxed[r * w + c] = 0xFFC8C8C8;
        }
    }
    let bars = LetterboxDetector::detect_bars(&letterboxed, w, h).expect("detect bars");
    assert!((bars.top - 0.125).abs() < 0.01);
    assert!((bars.bottom - 0.125).abs() < 0.01);
    let expected_zoom = 1.0 / (1.0 - 2.0 * 0.125);
    assert!((bars.zoom_ratio - expected_zoom).abs() < 0.01);

    let mut tracker = LetterboxTracker::default();
    let padded = LetterboxDetector::detect_bar(&letterboxed, w, h).unwrap();
    for _ in 0..3 {
        assert!(tracker.on_sample(padded).is_none());
    }
    assert!(tracker.on_sample(padded).unwrap() > 1.3);

    // Full-frame bright image -> zoom 1.0.
    let full = vec![0xFFD0D0D0_u32; w * h];
    let full_bars = LetterboxDetector::detect_bars(&full, w, h).unwrap();
    assert_eq!(full_bars.zoom_ratio, 1.0);

    // Dark scene guard -> None.
    let dark = vec![0xFF050505_u32; w * h];
    assert!(LetterboxDetector::detect_bars(&dark, w, h).is_none());

    // 25-cycle TrailerEngine rapid hover & reaper check -> max 1 instance, 0 leaked.
    struct MockTrailerBackend {
        live: Arc<Mutex<usize>>,
    }
    impl TrailerBackend for MockTrailerBackend {
        fn open(&mut self, _v: &str, _a: Option<&str>) {}
        fn park_idle(&mut self) {}
        fn shutdown(&mut self) {
            let mut n = self.live.lock().unwrap();
            *n = n.saturating_sub(1);
        }
    }

    let live_count = Arc::new(Mutex::new(0usize));
    let mut engine = TrailerEngine::new(TRAILER_IDLE_REAP_TIMEOUT);
    let t0 = Instant::now();
    let mut prev_gen = 0u64;
    for i in 0..25 {
        let gen_id = engine.acquire_or_reuse(&format!("https://cdn/{i}.mp4"), None, || {
            *live_count.lock().unwrap() += 1;
            Box::new(MockTrailerBackend {
                live: Arc::clone(&live_count),
            })
        });
        assert!(gen_id > prev_gen);
        if prev_gen > 0 {
            assert!(!engine.accept_frame(prev_gen), "stale frame from previous hover must drop");
        }
        assert!(engine.accept_frame(gen_id));
        prev_gen = gen_id;
        engine.release(gen_id, t0 + Duration::from_secs(i));
        assert!(!engine.accept_frame(gen_id), "post-release frame must drop");
    }
    assert_eq!(engine.stats().max_concurrent_instances, 1);
    assert_eq!(engine.stats().total_created, 1);
    assert_eq!(engine.stats().total_reused, 24);
    assert!(engine.reap_if_idle(t0 + Duration::from_secs(24) + TRAILER_IDLE_REAP_TIMEOUT));
    assert_eq!(engine.stats().active_instances, 0);
    assert_eq!(engine.stats().total_reaped, 1);
    assert_eq!(*live_count.lock().unwrap(), 0);
}
