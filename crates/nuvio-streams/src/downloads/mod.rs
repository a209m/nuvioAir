//! Phase 6D Resumable Downloads (`P1-08`, `P1-20`):
//! - Configurable concurrency cap (default `3`, `1..=6`)
//! - Opaque UUID/hex storage layout (`<root>/<hex>/media.<ext>[.part]` + `manifest.json`)
//! - Resumable HTTP Range with `416`/mismatched-`206` restart cap (`2`) & truncated transfer reject
//! - SSRF redirect guard (LAN allowed only on explicit media-server `/Download` URLs)
//! - Desktop `.subtitles/manifest.json` bundling on completion & safe symlink-free cleanup

pub mod engine;
pub mod models;
pub mod store;
pub mod subtitles;

pub use engine::{
    ContentRange, DownloadEngine, DownloadEngineConfig, P2pDownloadHook, P2pDownloadStream,
    parse_content_range,
};
pub use models::{
    DEFAULT_DOWNLOAD_CONCURRENCY, DEFAULT_DOWNLOAD_REQUEST_TIMEOUT, DEFAULT_RETRY_BASE_DELAY,
    DownloadEnqueueOutcome, DownloadEnqueueRequest, DownloadItem, DownloadProgressEvent,
    DownloadSourceMeta, DownloadSpeedTracker, DownloadStatus, DownloadTorrentSource,
    MAX_DOWNLOAD_ATTEMPTS, MAX_DOWNLOAD_CONCURRENCY, MAX_RANGE_RESTARTS, MAX_RETRY_DELAY,
    MAX_TRANSIENT_RETRIES, MIN_DOWNLOAD_CONCURRENCY, PROGRESS_THROTTLE_INTERVAL,
    build_logical_key, canonicalize_info_hash, clamp_concurrency, generate_opaque_id,
    is_media_server_download_url, is_safe_opaque_id, is_sensitive_header_name,
    is_supported_download_url, safe_media_extension, sanitize_request_headers,
    split_request_headers, validate_download_stream,
};
pub use store::DownloadStore;
pub use subtitles::{
    DownloadSubtitles, DownloadedSubtitle, SUBTITLES_DIR_NAME, SUBTITLES_MANIFEST_NAME,
    SubtitleManifest, safe_subtitle_extension,
};
