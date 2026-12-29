pub mod app_icon;
pub mod diagnostics;
pub mod discord_rpc;
pub mod input_gamepad;
pub mod keep_awake;
pub mod media_controls;
pub mod mouse;
pub mod palette;
pub mod sentry_crash;
pub mod sfx;
pub mod updater;
pub mod window_bounds;

pub use app_icon::{
    AppIconMetadata, AppIconOption, IconApplyResult, decode_rgba_icon, effective_icon,
    is_valid_icns_big_endian, rewrite_desktop_icon_entry,
};
pub use diagnostics::{DEFAULT_LOG_RING_CAPACITY, LogEntry, LogLevel, LogRingBuffer, scrub_sensitive_text};
pub use discord_rpc::{
    DISCORD_ACTIVITY_TYPE_WATCHING, DISCORD_CLEAR_TIMEOUT, DISCORD_DEFAULT_CLIENT_ID,
    DISCORD_DEFAULT_ENABLED, DISCORD_IO_TIMEOUT, DISCORD_MAX_FRAME_BYTES,
    DISCORD_MAX_IMAGE_URL_LEN, DISCORD_MAX_TEXT_LEN, DISCORD_MIN_TEXT_LEN, DISCORD_OPCODE_FRAME,
    DISCORD_OPCODE_HANDSHAKE, DISCORD_PAUSED_SUFFIX, DISCORD_RECONNECT_BACKOFF, DiscordActivity,
    DiscordActivityAssets, DiscordActivityTimestamps, DiscordConfig, DiscordIpcClient,
    DiscordTransport, DiscordTransportFactory, PresenceSnapshot, SetActivityResult,
    decode_discord_frame, encode_discord_frame, format_discord_episode_label,
    snapshot_to_discord_activity, to_discord_activity_image, to_discord_activity_text,
};
pub use input_gamepad::{
    GamepadButton, GamepadEvent, GamepadPoller, GamepadStateMachine, NavDirection,
};
pub use keep_awake::{KeepAwakeBackend, KeepAwakeGuard, KeepAwakeManager};
pub use media_controls::{
    MACOS_REMOTE_SEEK_MS, MPRIS_BUS_NAME, MPRIS_DESKTOP_ENTRY, MPRIS_IDENTITY, MPRIS_OBJECT_PATH,
    MPRIS_PLAYER_INTERFACE, MPRIS_ROOT_INTERFACE, MPRIS_TRACK_ID, MacOsNowPlayingAdapter,
    MacOsNowPlayingInfo, MacOsRemoteEvent, MediaControlCommand, MediaMetadata, MediaPlaybackStatus,
    MprisMetadataValue, MprisState, OsMediaControls, OsMediaControlsBackend,
};
#[cfg(target_os = "windows")]
pub use media_controls::{SMTC_SEEK_STEP_MS, WindowsSmtcBackend};
pub use mouse::{
    AUTOSCROLL_DEAD_ZONE, AUTOSCROLL_EXPONENT, AUTOSCROLL_GAIN, X11MouseAction,
    autoscroll_velocity, autoscroll_velocity_2d, remap_x11_button,
};
pub use palette::{
    MAX_PALETTE_PIXELS, PALETTE_CACHE_CAPACITY, PaletteCache, downscale_image_for_width,
    extract_dominant_rgb, sniff_safe_image_mime,
};
pub use sentry_crash::{
    ParsedDsn, SENTRY_IGNORED_ISSUES, SENTRY_MAX_BREADCRUMBS, SENTRY_TIMEOUT, SentryBreadcrumb,
    SentryConfig, SentryEvent, SentryException, build_sentry_envelope, install_crash_hook,
    is_sentry_runtime_enabled, sanitize_sentry_event, send_sentry_event, sync_crash_hook,
};
pub use sfx::{
    NAVIGATE_DEBOUNCE, SFX_GAIN_DB, SFX_GAIN_LINEAR, SYNTH_SAMPLE_RATE, SfxDebouncer, SfxKind,
    SfxPlayer, apply_gain_i16, load_sfx_pcm, parse_wav_pcm_mono_i16, synthesize_chirp_pcm,
};
pub use updater::{
    DEFAULT_MAX_UPDATE_BYTES, MAX_MANIFEST_BYTES, MAX_REDIRECT_HOPS, MAX_SIG_BYTES,
    SelectedUpdateArtifact, UpdateArtifactSpec, UpdateInstallerKind, VerifiedUpdate,
    check_self_update_allowed, decode_signature_bytes, download_verified_artifact_atomic,
    extract_github_release_download_base, extract_version_from_filename, is_flatpak_environment,
    is_flatpak_with, lookup_sha256_entry, parse_semver_info, parse_sha256sums,
    parse_verifying_keys_hex, select_best_update_artifact, send_ssrf_get_manual_redirects,
    send_ssrf_get_manual_redirects_tracked, validate_update_filename,
    verify_and_install_update_atomic, verify_checksums_signature,
};
pub use window_bounds::{
    DEFAULT_HEIGHT, DEFAULT_WIDTH, MIN_HEIGHT, MIN_USABLE_SIZE, MIN_WIDTH, MonitorWorkArea,
    WindowBounds, maximized_bounds_for_monitor, should_persist_bounds, validate_restore_bounds,
};
