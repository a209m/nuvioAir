use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lru::LruCache;
use nuvio_core::{AppError, build_http_client, read_bounded_bytes, read_bounded_text};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use url::Url;

pub const TRAILER_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
pub const TRAILER_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
pub const TRAILER_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
pub const TRAILER_CACHE_CAPACITY: usize = 64;
pub const TRAILER_IDLE_REAP_TIMEOUT: Duration = Duration::from_secs(20);
pub const MN_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
pub const MAX_TRAILER_WATCH_HTML_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_TRAILER_PLAYER_JSON_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_YOUTUBE_BASE_URL: &str = "https://www.youtube.com";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnerTubeClient {
    pub key: &'static str,
    pub id: &'static str,
    pub version: &'static str,
    pub user_agent: &'static str,
    pub client_name: &'static str,
    pub device_make: Option<&'static str>,
    pub device_model: &'static str,
    pub os_name: &'static str,
    pub os_version: &'static str,
    pub priority: u8,
}

/// Exact 3-client priority order matching `InAppYouTubeExtractor.kt`: `visionos` -> `android` -> `ios`.
pub const INNERTUBE_CLIENTS: [InnerTubeClient; 3] = [
    InnerTubeClient {
        key: "visionos",
        id: "101",
        version: "1.02",
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
        client_name: "VISIONOS",
        device_make: Some("Apple"),
        device_model: "RealityDevice17,1",
        os_name: "visionOS",
        os_version: "26.5.23O471",
        priority: 0,
    },
    InnerTubeClient {
        key: "android",
        id: "3",
        version: "20.10.35",
        user_agent: "com.google.android.youtube/20.10.35 (Linux; U; Android 14; en_US) gzip",
        client_name: "ANDROID",
        device_make: None,
        device_model: "Android",
        os_name: "Android",
        os_version: "14",
        priority: 1,
    },
    InnerTubeClient {
        key: "ios",
        id: "5",
        version: "20.10.1",
        user_agent: "com.google.ios.youtube/20.10.1 (iPhone16,2; U; CPU iOS 17_4 like Mac OS X)",
        client_name: "IOS",
        device_make: None,
        device_model: "iPhone16,2",
        os_name: "iPhone",
        os_version: "17.4.0.21E219",
        priority: 2,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrailerMode {
    /// Muxed H.264/MP4 or HLS without custom headers -> HTML5 `<video muted playsinline>`.
    Html5Direct,
    /// Requires custom headers or Range proxy -> local HTML5 proxy stream.
    Html5Proxy,
    /// VP9/AV1 or separate adaptive video+audio -> warm headless `libmpv` software frame stream.
    MpvHeadlessFrames,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrailerSource {
    pub video_url: String,
    pub audio_url: Option<String>,
    pub mime_type: String,
    pub is_hls: bool,
    pub headers: HashMap<String, String>,
    pub mode: TrailerMode,
}

/// Decides hybrid trailer playback route.
pub fn choose_trailer_mode(
    mime_type: &str,
    is_hls: bool,
    has_separate_audio: bool,
    has_custom_headers: bool,
) -> TrailerMode {
    let lower = mime_type.to_ascii_lowercase();
    let is_vp9_or_av1 = lower.contains("vp9")
        || lower.contains("vp09")
        || lower.contains("av01")
        || lower.contains("av1")
        || lower.contains("webm");
    if has_separate_audio || is_vp9_or_av1 {
        return TrailerMode::MpvHeadlessFrames;
    }
    if has_custom_headers {
        return TrailerMode::Html5Proxy;
    }
    if is_hls || lower.contains("mp4") || lower.contains("avc1") || lower.contains("h264") {
        TrailerMode::Html5Direct
    } else {
        TrailerMode::MpvHeadlessFrames
    }
}

/// Extracts an 11-character YouTube video ID from IDs, `watch?v=`, `youtu.be/`, `embed/`, `shorts/`, or `live/`.
pub fn extract_youtube_video_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if is_valid_video_id(trimmed) {
        return Some(trimmed.to_owned());
    }
    let url = Url::parse(trimmed).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    if host == "youtu.be" || host.ends_with(".youtu.be") {
        let id = url.path_segments()?.next()?;
        return is_valid_video_id(id).then(|| id.to_owned());
    }
    if let Some((_, v)) = url.query_pairs().find(|(k, _)| k == "v") {
        if is_valid_video_id(&v) {
            return Some(v.into_owned());
        }
    }
    let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segs.len() >= 2 && matches!(segs[0], "embed" | "shorts" | "live") && is_valid_video_id(segs[1])
    {
        return Some(segs[1].to_owned());
    }
    None
}

fn is_valid_video_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

const MAX_MN_ALTERNATES: usize = 8;

fn is_valid_dns_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

fn has_valid_dns_labels(host: &str) -> bool {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    !trimmed.is_empty() && trimmed.split('.').all(is_valid_dns_label)
}

fn is_googlevideo_host(host: &str, allow_apex: bool) -> bool {
    if !has_valid_dns_labels(host) {
        return false;
    }
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower.ends_with(".googlevideo.com") || (allow_apex && lower == "googlevideo.com")
}

/// Builds alternate `googlevideo.com` CDN host URLs using the `mn` query parameter, matching
/// `TrailerExtractionPlatform.desktop.kt`.
pub fn build_mn_alternate_urls(raw_url: &str) -> Vec<String> {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return Vec::new();
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Vec::new();
    }
    let Some(host) = parsed.host_str().map(str::to_owned) else {
        return Vec::new();
    };
    if !is_googlevideo_host(&host, true) {
        return vec![raw_url.trim().to_owned()];
    }
    let servers: Vec<String> = parsed
        .query_pairs()
        .find(|(k, _)| k == "mn")
        .map(|(_, v)| {
            v.split(',')
                .map(str::trim)
                .filter(|s| is_valid_dns_label(s))
                .take(MAX_MN_ALTERNATES)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut out = vec![parsed.to_string()];
    for (idx, server) in servers.iter().enumerate() {
        let mut alt = replace_rr_prefix(&host, idx + 1);
        alt = replace_sn_segment(&alt, server);
        if alt != host && is_googlevideo_host(&alt, false) {
            let mut cloned = parsed.clone();
            if cloned.set_host(Some(&alt)).is_ok() {
                let s = cloned.to_string();
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    out
}

fn replace_rr_prefix(host: &str, idx_one_based: usize) -> String {
    if let Some(rest) = host.strip_prefix("rr") {
        if let Some(pos) = rest.find("---") {
            if pos > 0 && rest[..pos].bytes().all(|b| b.is_ascii_digit()) {
                return format!("rr{idx_one_based}{}", &rest[pos..]);
            }
        }
    }
    host.to_owned()
}

fn replace_sn_segment(host: &str, server: &str) -> String {
    let Some(start) = host.find("sn-") else {
        return host.to_owned();
    };
    let tail = &host[start + 3..];
    let Some(dash1) = tail.find('-') else {
        return host.to_owned();
    };
    let after1 = &tail[dash1 + 1..];
    let seg2_len = after1
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric())
        .count();
    if dash1 == 0 || seg2_len == 0 {
        return host.to_owned();
    }
    let end = start + 3 + dash1 + 1 + seg2_len;
    format!("{}{}{}", &host[..start], server, &host[end..])
}

/// Races parallel `Range: bytes=0-0` probes across alternate `mn` URLs with cancellation support.
pub async fn probe_best_stream_url(
    client: &reqwest::Client,
    raw_url: &str,
    cancel: CancellationToken,
) -> Option<String> {
    let candidates = build_mn_alternate_urls(raw_url);
    if candidates.is_empty() {
        return None;
    }
    if candidates.len() == 1 {
        let single = candidates[0].clone();
        return tokio::select! {
            _ = cancel.cancelled() => None,
            ok = probe_single_range_url(client, &single) => ok.then_some(single),
        };
    }

    let mut set = JoinSet::new();
    for url in candidates {
        let c = client.clone();
        let tok = cancel.child_token();
        set.spawn(async move {
            tokio::select! {
                _ = tok.cancelled() => None,
                ok = probe_single_range_url(&c, &url) => ok.then_some(url),
            }
        });
    }

    let result = tokio::time::timeout(MN_PROBE_TIMEOUT, async {
        while let Some(joined) = set.join_next().await {
            if let Ok(Some(winner)) = joined {
                set.abort_all();
                return Some(winner);
            }
        }
        None
    })
    .await
    .ok()
    .flatten();

    if result.is_none() {
        set.abort_all();
    }
    result
}

async fn probe_single_range_url(client: &reqwest::Client, url: &str) -> bool {
    let Ok(resp) = client
        .get(url)
        .header("Range", "bytes=0-0")
        .timeout(Duration::from_secs(2))
        .send()
        .await
    else {
        return false;
    };
    let code = resp.status().as_u16();
    code == 206 || (200..300).contains(&code)
}

#[derive(Debug, Clone)]
struct CachedTrailer {
    source: TrailerSource,
    expires_at: Instant,
}

/// Bounded 10-minute TTL LRU cache for resolved InnerTube trailer sources.
pub struct TrailerExtractor {
    client: reqwest::Client,
    cache: Mutex<LruCache<String, CachedTrailer>>,
    ttl: Duration,
    base_url: String,
    max_watch_html_bytes: usize,
    max_player_json_bytes: usize,
}

impl TrailerExtractor {
    pub fn new() -> Result<Self, AppError> {
        let client = build_http_client(true, TRAILER_REQUEST_TIMEOUT)?;
        Ok(Self::with_http_client(client))
    }

    pub fn with_http_client(client: reqwest::Client) -> Self {
        Self::with_http_client_and_base_url(client, DEFAULT_YOUTUBE_BASE_URL)
    }

    pub fn with_http_client_and_base_url(
        client: reqwest::Client,
        base_url: impl Into<String>,
    ) -> Self {
        Self::with_http_client_config(
            client,
            base_url,
            MAX_TRAILER_WATCH_HTML_BYTES,
            MAX_TRAILER_PLAYER_JSON_BYTES,
        )
    }

    fn with_http_client_config(
        client: reqwest::Client,
        base_url: impl Into<String>,
        max_watch_html_bytes: usize,
        max_player_json_bytes: usize,
    ) -> Self {
        let cap = NonZeroUsize::new(TRAILER_CACHE_CAPACITY).unwrap();
        Self {
            client,
            cache: Mutex::new(LruCache::new(cap)),
            ttl: TRAILER_CACHE_TTL,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            max_watch_html_bytes,
            max_player_json_bytes,
        }
    }

    pub fn get_cached(&self, key: &str, now: Instant) -> Option<TrailerSource> {
        let mut cache = self.cache.lock().unwrap();
        if let Some(entry) = cache.get(key) {
            if now < entry.expires_at {
                return Some(entry.source.clone());
            }
        }
        cache.pop(key);
        None
    }

    pub fn put_cached(&self, key: String, source: TrailerSource, now: Instant) {
        let mut cache = self.cache.lock().unwrap();
        cache.put(
            key,
            CachedTrailer {
                source,
                expires_at: now + self.ttl,
            },
        );
    }

    pub async fn extract(
        &self,
        youtube_url: &str,
        cancel: CancellationToken,
    ) -> Result<TrailerSource, AppError> {
        let video_id = extract_youtube_video_id(youtube_url)
            .ok_or_else(|| AppError::InvalidArgument("invalid YouTube URL or video ID".to_owned()))?;
        if let Some(hit) = self.get_cached(&video_id, Instant::now()) {
            return Ok(hit);
        }

        let work = async {
            let watch_url = format!("{}/watch?v={video_id}&hl=en", self.base_url);
            let resp = self
                .client
                .get(&watch_url)
                .timeout(TRAILER_REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| AppError::Network(format!("watch page failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(AppError::Network(format!("watch page HTTP {}", resp.status())));
            }
            let html = read_bounded_text(resp, self.max_watch_html_bytes).await?;

            let (api_key, visitor_data) = parse_watch_config(&html)
                .ok_or_else(|| AppError::NotFound("INNERTUBE_API_KEY not found".to_owned()))?;

            let mut best_video: Option<((i64, i64), String, String)> = None;
            let mut best_audio: Option<((bool, i64), String)> = None;
            let mut best_prog: Option<((i64, i64), String, String)> = None;
            let mut best_hls: Option<String> = None;
            let mut last_err: Option<AppError> = None;

            for client in &INNERTUBE_CLIENTS {
                if cancel.is_cancelled() {
                    return Err(AppError::Network("trailer extraction cancelled".to_owned()));
                }
                let json = match self
                    .fetch_player_response(&api_key, &video_id, client, visitor_data.as_deref())
                    .await
                {
                    Ok(v) => v,
                    Err(err) => {
                        last_err = Some(err);
                        continue;
                    }
                };
                let Some(sd) = json.get("streamingData") else {
                    continue;
                };
                if best_hls.is_none() {
                    if let Some(hls) = sd.get("hlsManifestUrl").and_then(|v| v.as_str()) {
                        if !hls.is_empty() {
                            best_hls = Some(hls.to_owned());
                        }
                    }
                }
                if let Some(formats) = sd.get("formats").and_then(|v| v.as_array()) {
                    for f in formats {
                        if let (Some(url), mime) = (
                            f.get("url").and_then(|v| v.as_str()),
                            f.get("mimeType").and_then(|v| v.as_str()).unwrap_or(""),
                        ) {
                            let score = video_format_score(f);
                            if best_prog.as_ref().is_none_or(|(s, _, _)| score > *s) {
                                best_prog = Some((score, url.to_owned(), mime.to_owned()));
                            }
                        }
                    }
                }
                if let Some(adaptive) = sd.get("adaptiveFormats").and_then(|v| v.as_array()) {
                    for f in adaptive {
                        let Some(url) = f.get("url").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        let mime = f.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
                        if mime.contains("video/") {
                            let score = video_format_score(f);
                            if best_video.as_ref().is_none_or(|(s, _, _)| score > *s) {
                                best_video = Some((score, url.to_owned(), mime.to_owned()));
                            }
                        } else if mime.contains("audio/") {
                            let score = audio_format_score(f);
                            if best_audio.as_ref().is_none_or(|(s, _)| score > *s) {
                                best_audio = Some((score, url.to_owned()));
                            }
                        }
                    }
                }
            }

            let source = if let (Some((_, v_url, mime)), Some((_, a_url))) = (best_video, best_audio)
            {
                let v_best = probe_best_stream_url(&self.client, &v_url, cancel.clone())
                    .await
                    .unwrap_or(v_url);
                let a_best = probe_best_stream_url(&self.client, &a_url, cancel.clone())
                    .await
                    .unwrap_or(a_url);
                let mode = choose_trailer_mode(&mime, false, true, false);
                TrailerSource {
                    video_url: v_best,
                    audio_url: Some(a_best),
                    mime_type: mime,
                    is_hls: false,
                    headers: HashMap::new(),
                    mode,
                }
            } else if let Some(hls) = best_hls {
                TrailerSource {
                    video_url: hls,
                    audio_url: None,
                    mime_type: "application/vnd.apple.mpegurl".to_owned(),
                    is_hls: true,
                    headers: HashMap::new(),
                    mode: TrailerMode::Html5Direct,
                }
            } else if let Some((_, p_url, mime)) = best_prog {
                let v_best = probe_best_stream_url(&self.client, &p_url, cancel.clone())
                    .await
                    .unwrap_or(p_url);
                let mode = choose_trailer_mode(&mime, false, false, false);
                TrailerSource {
                    video_url: v_best,
                    audio_url: None,
                    mime_type: mime,
                    is_hls: false,
                    headers: HashMap::new(),
                    mode,
                }
            } else if let Some(err) = last_err {
                return Err(err);
            } else {
                return Err(AppError::NotFound("no playable trailer streams found".to_owned()));
            };

            self.put_cached(video_id, source.clone(), Instant::now());
            Ok(source)
        };

        tokio::select! {
            _ = cancel.cancelled() => Err(AppError::Network("trailer extraction cancelled".to_owned())),
            res = tokio::time::timeout(TRAILER_TOTAL_TIMEOUT, work) => {
                res.map_err(|_| AppError::Network("trailer extraction timed out".to_owned()))?
            }
        }
    }

    async fn fetch_player_response(
        &self,
        api_key: &str,
        video_id: &str,
        client: &InnerTubeClient,
        visitor_data: Option<&str>,
    ) -> Result<serde_json::Value, AppError> {
        let mut endpoint = Url::parse(&format!("{}/youtubei/v1/player", self.base_url))
            .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        endpoint.query_pairs_mut().append_pair("key", api_key);

        let mut ctx = serde_json::json!({
            "clientName": client.client_name,
            "clientVersion": client.version,
            "deviceModel": client.device_model,
            "osName": client.os_name,
            "osVersion": client.os_version,
            "hl": "en",
            "gl": "US",
        });
        if let Some(make) = client.device_make {
            ctx["deviceMake"] = serde_json::Value::String(make.to_owned());
        }

        let body = serde_json::json!({
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "context": { "client": ctx },
            "playbackContext": {
                "contentPlaybackContext": { "html5Preference": "HTML5_PREF_WANTS" }
            }
        });

        let mut req = self
            .client
            .post(endpoint)
            .timeout(TRAILER_REQUEST_TIMEOUT)
            .header("origin", DEFAULT_YOUTUBE_BASE_URL)
            .header("x-youtube-client-name", client.id)
            .header("x-youtube-client-version", client.version)
            .header("user-agent", client.user_agent)
            .json(&body);
        if let Some(vd) = visitor_data {
            req = req.header("x-goog-visitor-id", vd);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::Network(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(AppError::Network(format!(
                "player response HTTP {}",
                resp.status()
            )));
        }
        let raw = read_bounded_bytes(resp, self.max_player_json_bytes).await?;
        serde_json::from_slice(&raw).map_err(|e| AppError::Network(e.to_string()))
    }
}

fn parse_watch_config(html: &str) -> Option<(String, Option<String>)> {
    let api_key = extract_json_str_field(html, "\"INNERTUBE_API_KEY\":\"")?;
    let visitor = extract_json_str_field(html, "\"VISITOR_DATA\":\"");
    Some((api_key, visitor))
}

fn extract_json_str_field(haystack: &str, needle: &str) -> Option<String> {
    let start = haystack.find(needle)? + needle.len();
    let end = haystack[start..].find('"')?;
    let val = &haystack[start..start + end];
    (!val.is_empty()).then(|| val.to_owned())
}

/// Pure-Rust `64x120` luma letterbox/pillarbox detector matching `LetterboxDetector.kt`.
pub struct LetterboxDetector;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LetterboxBars {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
    /// Recommended zoom ratio (`1.0` for full-frame or unconfirmed bars).
    pub zoom_ratio: f32,
}

impl LetterboxDetector {
    pub const SAMPLE_INTERVAL_MS: u64 = 400;
    pub const SAMPLE_WINDOW_FRACTION: f32 = 0.2;
    pub const SAMPLE_WIDTH: usize = 64;
    pub const SAMPLE_HEIGHT: usize = 120;

    const DARK_LUMA: u32 = 40;
    const BRIGHT_PIXEL_TOLERANCE: f32 = 0.03;
    const MIN_BAR_FRACTION: f32 = 0.03;
    const MAX_BAR_FRACTION: f32 = 0.20;
    const EDGE_PADDING: f32 = 0.01;

    /// Matches Kotlin `detectBar(pixels, width, height)` (vertical top/bottom symmetric padded bar).
    pub fn detect_bar(pixels_argb: &[u32], width: usize, height: usize) -> Option<f32> {
        if width == 0 || height == 0 || pixels_argb.len() < width.checked_mul(height)? {
            return None;
        }
        let top = (0..height).find(|&row| !is_dark_row(pixels_argb, width, row))?;
        let bottom = (0..height).rev().find(|&row| !is_dark_row(pixels_argb, width, row))?;
        let bar = top.min(height - 1 - bottom) as f32 / height as f32;
        if bar > Self::MAX_BAR_FRACTION {
            None
        } else if bar < Self::MIN_BAR_FRACTION {
            Some(0.0)
        } else {
            Some(bar + Self::EDGE_PADDING)
        }
    }

    /// Scans all 4 sides (top/bottom/left/right) and returns exact raw fractions plus recommended crop zoom.
    /// Returns `None` when the entire frame is dark (dark scene guard).
    pub fn detect_bars(pixels_argb: &[u32], width: usize, height: usize) -> Option<LetterboxBars> {
        if width == 0 || height == 0 || pixels_argb.len() < width.checked_mul(height)? {
            return None;
        }
        let top_row = (0..height).find(|&r| !is_dark_row(pixels_argb, width, r))?;
        let bot_row = (0..height).rev().find(|&r| !is_dark_row(pixels_argb, width, r))?;
        let left_col = (0..width).find(|&c| !is_dark_col(pixels_argb, width, height, c))?;
        let right_col = (0..width).rev().find(|&c| !is_dark_col(pixels_argb, width, height, c))?;

        let top = top_row as f32 / height as f32;
        let bottom = (height - 1 - bot_row) as f32 / height as f32;
        let left = left_col as f32 / width as f32;
        let right = (width - 1 - right_col) as f32 / width as f32;

        let sym_v = top.min(bottom);
        let sym_h = left.min(right);
        let zoom_ratio = if sym_v >= Self::MIN_BAR_FRACTION && sym_v <= Self::MAX_BAR_FRACTION {
            Self::zoom_for(sym_v)
        } else if sym_h >= Self::MIN_BAR_FRACTION && sym_h <= Self::MAX_BAR_FRACTION {
            Self::zoom_for(sym_h)
        } else {
            1.0
        };

        Some(LetterboxBars {
            top,
            bottom,
            left,
            right,
            zoom_ratio,
        })
    }

    pub fn is_sample_window_over(position_ms: u64, duration_ms: u64) -> bool {
        duration_ms > 0 && position_ms as f32 >= duration_ms as f32 * Self::SAMPLE_WINDOW_FRACTION
    }

    pub fn zoom_for(bar: f32) -> f32 {
        if bar <= 0.0 || bar >= 0.49 {
            1.0
        } else {
            1.0 / (1.0 - 2.0 * bar)
        }
    }

    /// Runs `detect_bars` on Tokio's blocking worker pool so detection never stalls the render callback.
    pub async fn detect_bars_background(
        pixels_argb: Vec<u32>,
        width: usize,
        height: usize,
    ) -> Option<LetterboxBars> {
        tokio::task::spawn_blocking(move || Self::detect_bars(&pixels_argb, width, height))
            .await
            .ok()
            .flatten()
    }
}

fn is_dark_row(pixels: &[u32], width: usize, row: usize) -> bool {
    let offset = row * width;
    let allowed_bright = (width as f32 * LetterboxDetector::BRIGHT_PIXEL_TOLERANCE) as usize;
    let mut bright = 0usize;
    for &px in &pixels[offset..offset + width] {
        if luma(px) > LetterboxDetector::DARK_LUMA {
            bright += 1;
            if bright > allowed_bright {
                return false;
            }
        }
    }
    true
}

fn is_dark_col(pixels: &[u32], width: usize, height: usize, col: usize) -> bool {
    let allowed_bright = (height as f32 * LetterboxDetector::BRIGHT_PIXEL_TOLERANCE) as usize;
    let mut bright = 0usize;
    for row in 0..height {
        if luma(pixels[row * width + col]) > LetterboxDetector::DARK_LUMA {
            bright += 1;
            if bright > allowed_bright {
                return false;
            }
        }
    }
    true
}

fn luma(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xff;
    let g = (argb >> 8) & 0xff;
    let b = argb & 0xff;
    (r * 299 + g * 587 + b * 114) / 1000
}

#[derive(Debug, Default)]
pub struct LetterboxTracker {
    streak_bar: Option<f32>,
    streak: usize,
}

impl LetterboxTracker {
    const STABLE_SAMPLES: usize = 4;
    const STABLE_TOLERANCE: f32 = 0.015;

    pub fn on_sample(&mut self, bar: f32) -> Option<f32> {
        let stable_bar = match self.streak_bar {
            Some(cur) if (bar - cur).abs() <= Self::STABLE_TOLERANCE => {
                self.streak += 1;
                cur.min(bar)
            }
            _ => {
                self.streak = 1;
                bar
            }
        };
        self.streak_bar = Some(stable_bar);
        if self.streak < Self::STABLE_SAMPLES || stable_bar <= 0.0 {
            return None;
        }
        Some(LetterboxDetector::zoom_for(stable_bar))
    }
}

/// Abstract backend slot for the warm reusable headless trailer player (real `libmpv` or mock in tests).
pub trait TrailerBackend: Send {
    fn open(&mut self, video_url: &str, audio_url: Option<&str>);
    fn park_idle(&mut self);
    fn shutdown(&mut self);
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrailerEngineStats {
    pub active_instances: usize,
    pub max_concurrent_instances: usize,
    pub total_created: u64,
    pub total_reused: u64,
    pub total_reaped: u64,
    pub dropped_stale_frames: u64,
}

struct WarmSlot {
    backend: Box<dyn TrailerBackend>,
    generation: u64,
    idle_since: Option<Instant>,
}

/// Warm reusable headless trailer manager: strictly max `1` warm instance, monotonic `u64`
/// generation token dropping stale frames on rapid card hover, and idle auto-reaper (`20s` default).
pub struct TrailerEngine {
    slot: Option<WarmSlot>,
    next_gen: Arc<AtomicU64>,
    idle_timeout: Duration,
    stats: TrailerEngineStats,
}

impl TrailerEngine {
    pub fn new(idle_timeout: Duration) -> Self {
        Self {
            slot: None,
            next_gen: Arc::new(AtomicU64::new(1)),
            idle_timeout,
            stats: TrailerEngineStats::default(),
        }
    }

    pub fn current_generation(&self) -> u64 {
        self.slot.as_ref().map_or(0, |s| s.generation)
    }

    pub fn stats(&self) -> TrailerEngineStats {
        self.stats.clone()
    }

    /// Acquires or reuses the single warm headless trailer instance and returns its monotonic generation token.
    pub fn acquire_or_reuse(
        &mut self,
        video_url: &str,
        audio_url: Option<&str>,
        factory: impl FnOnce() -> Box<dyn TrailerBackend>,
    ) -> u64 {
        let generation = self.next_gen.fetch_add(1, Ordering::AcqRel);
        if let Some(slot) = self.slot.as_mut() {
            slot.generation = generation;
            slot.idle_since = None;
            slot.backend.open(video_url, audio_url);
            self.stats.total_reused += 1;
        } else {
            let mut backend = factory();
            backend.open(video_url, audio_url);
            self.slot = Some(WarmSlot {
                backend,
                generation,
                idle_since: None,
            });
            self.stats.active_instances = 1;
            self.stats.max_concurrent_instances = self.stats.max_concurrent_instances.max(1);
            self.stats.total_created += 1;
        }
        generation
    }

    /// Accepts a frame ONLY if its generation matches the active session; stale frames are silently dropped.
    pub fn accept_frame(&mut self, generation: u64) -> bool {
        if self.slot.as_ref().is_some_and(|s| s.generation == generation && s.idle_since.is_none()) {
            true
        } else {
            self.stats.dropped_stale_frames += 1;
            false
        }
    }

    /// Hover-out: parks the warm instance idle without blocking synchronously on `mpv_terminate_destroy`.
    pub fn release(&mut self, generation: u64, now: Instant) {
        if let Some(slot) = self.slot.as_mut() {
            if slot.generation == generation {
                slot.idle_since = Some(now);
                slot.backend.park_idle();
                // Advance generation so any in-flight frame from this released hover is rejected.
                slot.generation = self.next_gen.fetch_add(1, Ordering::AcqRel);
            }
        }
    }

    /// Auto-reaps the warm instance once idle duration exceeds `idle_timeout`.
    pub fn reap_if_idle(&mut self, now: Instant) -> bool {
        let should_reap = self
            .slot
            .as_ref()
            .and_then(|s| s.idle_since)
            .is_some_and(|idle_at| now.saturating_duration_since(idle_at) >= self.idle_timeout);
        if should_reap {
            self.force_shutdown();
            return true;
        }
        false
    }

    pub fn force_shutdown(&mut self) {
        if let Some(mut slot) = self.slot.take() {
            slot.backend.shutdown();
            self.stats.active_instances = 0;
            self.stats.total_reaped += 1;
        }
    }
}

impl Default for TrailerEngine {
    fn default() -> Self {
        Self::new(TRAILER_IDLE_REAP_TIMEOUT)
    }
}

impl Drop for TrailerEngine {
    fn drop(&mut self) {
        self.force_shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[derive(Clone)]
    enum MockBody {
        Fixed { status: u16, content_type: &'static str, body: Vec<u8> },
        ChunkedStream {
            content_type: &'static str,
            chunk_size: usize,
            chunk_count: usize,
            chunk_delay: Duration,
            bytes_sent: Arc<AtomicUsize>,
        },
    }

    async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::with_capacity(4096);
        let mut tmp = [0u8; 1024];
        loop {
            let Ok(n) = socket.read(&mut tmp).await else {
                break;
            };
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let header_text = String::from_utf8_lossy(&buf[..pos]);
                let content_len = header_text
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let needed = pos + 4 + content_len;
                while buf.len() < needed {
                    let Ok(m) = socket.read(&mut tmp).await else {
                        break;
                    };
                    if m == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..m]);
                }
                break;
            }
            if buf.len() >= 16 * 1024 {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    async fn spawn_mock_youtube_server<F>(route: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(&str) -> MockBody + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let port = listener.local_addr().expect("local_addr").port();
        let route = Arc::new(route);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let route = Arc::clone(&route);
                tokio::spawn(async move {
                    let req = read_http_request(&mut socket).await;
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    match route(path) {
                        MockBody::Fixed {
                            status,
                            content_type,
                            body,
                        } => {
                            let head = format!(
                                "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = socket.write_all(head.as_bytes()).await;
                            let _ = socket.write_all(&body).await;
                        }
                        MockBody::ChunkedStream {
                            content_type,
                            chunk_size,
                            chunk_count,
                            chunk_delay,
                            bytes_sent,
                        } => {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                            );
                            if socket.write_all(head.as_bytes()).await.is_err() {
                                return;
                            }
                            let payload = vec![b'A'; chunk_size];
                            let frame_head = format!("{chunk_size:x}\r\n");
                            for _ in 0..chunk_count {
                                if socket.write_all(frame_head.as_bytes()).await.is_err()
                                    || socket.write_all(&payload).await.is_err()
                                    || socket.write_all(b"\r\n").await.is_err()
                                {
                                    return;
                                }
                                bytes_sent.fetch_add(chunk_size, Ordering::SeqCst);
                                if !chunk_delay.is_zero() {
                                    tokio::time::sleep(chunk_delay).await;
                                }
                            }
                            let _ = socket.write_all(b"0\r\n\r\n").await;
                        }
                    }
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    fn test_client() -> reqwest::Client {
        build_http_client(true, Duration::from_secs(5)).expect("build test client")
    }

    #[tokio::test]
    async fn watch_html_content_length_over_limit_rejected() {
        let limit = 256usize;
        let oversized = vec![b'x'; limit + 1024];
        let body_clone = oversized.clone();
        let (base_url, server) = spawn_mock_youtube_server(move |_| MockBody::Fixed {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: body_clone.clone(),
        })
        .await;

        let extractor =
            TrailerExtractor::with_http_client_config(test_client(), base_url, limit, 4096);
        let err = extractor
            .extract("dQw4w9WgXcQ", CancellationToken::new())
            .await
            .expect_err("oversized Content-Length watch HTML must fail");
        match err {
            AppError::Network(msg) => assert!(
                msg.contains(&limit.to_string()),
                "expected limit in error message, got: {msg}"
            ),
            other => panic!("expected AppError::Network, got {other:?}"),
        }
        server.abort();
    }

    #[tokio::test]
    async fn watch_html_chunked_stream_over_limit_aborts_promptly() {
        let limit = 1024usize;
        let chunk_size = 16 * 1024;
        let chunk_count = 256usize; // 4 MiB total
        let bytes_sent = Arc::new(AtomicUsize::new(0));
        let sent_srv = Arc::clone(&bytes_sent);

        let (base_url, server) = spawn_mock_youtube_server(move |_| MockBody::ChunkedStream {
            content_type: "text/html; charset=utf-8",
            chunk_size,
            chunk_count,
            chunk_delay: Duration::from_millis(2),
            bytes_sent: Arc::clone(&sent_srv),
        })
        .await;

        let extractor =
            TrailerExtractor::with_http_client_config(test_client(), base_url, limit, 4096);
        let start = Instant::now();
        let err = extractor
            .extract("dQw4w9WgXcQ", CancellationToken::new())
            .await
            .expect_err("oversized chunked watch HTML must fail");
        let elapsed = start.elapsed();

        match err {
            AppError::Network(msg) => assert!(
                msg.contains(&limit.to_string()),
                "expected limit in error message, got: {msg}"
            ),
            other => panic!("expected AppError::Network, got {other:?}"),
        }
        assert!(elapsed < Duration::from_secs(2), "stream abort took {elapsed:?}");
        let sent = bytes_sent.load(Ordering::SeqCst);
        let total = chunk_size * chunk_count;
        assert!(
            sent < total / 4,
            "expected prompt stream abort well before full body: sent {sent} of {total}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn player_json_over_limit_rejected_for_content_length_and_chunked() {
        let json_limit = 256usize;
        let watch_html = br#"<html><script>var cfg={"INNERTUBE_API_KEY":"TEST_KEY","VISITOR_DATA":"VD"};</script></html>"#.to_vec();
        let oversized_json = format!(r#"{{"pad":"{}"}}"#, "z".repeat(json_limit + 512)).into_bytes();

        // 1. Fixed Content-Length > limit
        let w1 = watch_html.clone();
        let j1 = oversized_json.clone();
        let (base_url_fixed, server_fixed) = spawn_mock_youtube_server(move |path| {
            if path.starts_with("/watch") {
                MockBody::Fixed {
                    status: 200,
                    content_type: "text/html",
                    body: w1.clone(),
                }
            } else {
                MockBody::Fixed {
                    status: 200,
                    content_type: "application/json",
                    body: j1.clone(),
                }
            }
        })
        .await;

        let extractor_fixed =
            TrailerExtractor::with_http_client_config(test_client(), base_url_fixed, 4096, json_limit);
        let err_fixed = extractor_fixed
            .fetch_player_response("TEST_KEY", "dQw4w9WgXcQ", &INNERTUBE_CLIENTS[0], Some("VD"))
            .await
            .expect_err("oversized Content-Length player JSON must fail");
        match err_fixed {
            AppError::Network(msg) => assert!(
                msg.contains(&json_limit.to_string()),
                "expected limit in error message, got: {msg}"
            ),
            other => panic!("expected AppError::Network, got {other:?}"),
        }
        let extract_err_fixed = extractor_fixed
            .extract("dQw4w9WgXcQ", CancellationToken::new())
            .await
            .expect_err("extract must fail cleanly when all player responses exceed limit");
        match extract_err_fixed {
            AppError::Network(msg) => assert!(
                msg.contains(&json_limit.to_string()),
                "expected limit in extract error message, got: {msg}"
            ),
            other => panic!("expected AppError::Network from extract, got {other:?}"),
        }
        server_fixed.abort();

        // 2. Chunked stream without Content-Length
        let chunk_size = 16 * 1024;
        let chunk_count = 256usize; // 4 MiB total
        let bytes_sent = Arc::new(AtomicUsize::new(0));
        let sent_srv = Arc::clone(&bytes_sent);
        let w2 = watch_html;
        let (base_url_chunked, server_chunked) = spawn_mock_youtube_server(move |path| {
            if path.starts_with("/watch") {
                MockBody::Fixed {
                    status: 200,
                    content_type: "text/html",
                    body: w2.clone(),
                }
            } else {
                MockBody::ChunkedStream {
                    content_type: "application/json",
                    chunk_size,
                    chunk_count,
                    chunk_delay: Duration::from_millis(2),
                    bytes_sent: Arc::clone(&sent_srv),
                }
            }
        })
        .await;

        let extractor_chunked = TrailerExtractor::with_http_client_config(
            test_client(),
            base_url_chunked,
            4096,
            json_limit,
        );
        let err_chunked = extractor_chunked
            .fetch_player_response("TEST_KEY", "dQw4w9WgXcQ", &INNERTUBE_CLIENTS[0], Some("VD"))
            .await
            .expect_err("oversized chunked player JSON must fail");
        match err_chunked {
            AppError::Network(msg) => assert!(
                msg.contains(&json_limit.to_string()),
                "expected limit in error message, got: {msg}"
            ),
            other => panic!("expected AppError::Network, got {other:?}"),
        }
        let sent = bytes_sent.load(Ordering::SeqCst);
        let total = chunk_size * chunk_count;
        assert!(
            sent < total / 4,
            "expected prompt chunked JSON abort: sent {sent} of {total}"
        );
        let extract_err_chunked = extractor_chunked
            .extract("dQw4w9WgXcQ", CancellationToken::new())
            .await
            .expect_err("extract must fail cleanly on oversized chunked player JSON");
        match extract_err_chunked {
            AppError::Network(msg) => assert!(
                msg.contains(&json_limit.to_string()),
                "expected limit in extract chunked error message, got: {msg}"
            ),
            other => panic!("expected AppError::Network from extract, got {other:?}"),
        }
        server_chunked.abort();
    }

    #[tokio::test]
    async fn valid_within_limit_watch_and_player_json_extracts_trailer_source() {
        let watch_html = br#"<html><script>var cfg={"INNERTUBE_API_KEY":"TEST_KEY","VISITOR_DATA":"VD"};</script></html>"#.to_vec();
        let player_json = serde_json::json!({
            "streamingData": {
                "hlsManifestUrl": "https://cdn.example.test/trailer.m3u8"
            }
        })
        .to_string()
        .into_bytes();

        let (base_url, server) = spawn_mock_youtube_server(move |path| {
            if path.starts_with("/watch") {
                MockBody::Fixed {
                    status: 200,
                    content_type: "text/html; charset=utf-8",
                    body: watch_html.clone(),
                }
            } else {
                MockBody::Fixed {
                    status: 200,
                    content_type: "application/json",
                    body: player_json.clone(),
                }
            }
        })
        .await;

        let extractor =
            TrailerExtractor::with_http_client_and_base_url(test_client(), format!("{base_url}/"));
        let source = extractor
            .extract("https://www.youtube.com/watch?v=dQw4w9WgXcQ", CancellationToken::new())
            .await
            .expect("valid within-limit extraction must succeed");
        assert_eq!(source.video_url, "https://cdn.example.test/trailer.m3u8");
        assert!(source.is_hls);
        assert_eq!(source.mode, TrailerMode::Html5Direct);
        server.abort();
    }

    #[tokio::test]
    async fn watch_html_multi_chunk_crossing_limit_exact_limit_and_http_error_status() {
        let watch_html = br#"<html><script>var cfg={"INNERTUBE_API_KEY":"TEST_KEY"};</script></html>"#.to_vec();
        let exact_limit = watch_html.len();
        let w_exact = watch_html.clone();
        let (base_exact, srv_exact) = spawn_mock_youtube_server(move |path| {
            if path.starts_with("/watch") {
                MockBody::Fixed {
                    status: 200,
                    content_type: "text/html",
                    body: w_exact.clone(),
                }
            } else {
                MockBody::Fixed {
                    status: 200,
                    content_type: "application/json",
                    body: br#"{"streamingData":{"hlsManifestUrl":"https://cdn.example.test/exact.m3u8"}}"#.to_vec(),
                }
            }
        })
        .await;
        let ext_exact =
            TrailerExtractor::with_http_client_config(test_client(), base_exact, exact_limit, 4096);
        let ok = ext_exact
            .extract("dQw4w9WgXcQ", CancellationToken::new())
            .await
            .expect("exact-limit watch HTML must succeed");
        assert_eq!(ok.video_url, "https://cdn.example.test/exact.m3u8");
        srv_exact.abort();

        let bytes_sent = Arc::new(AtomicUsize::new(0));
        let sent_srv = Arc::clone(&bytes_sent);
        let (base_multi, srv_multi) = spawn_mock_youtube_server(move |_| MockBody::ChunkedStream {
            content_type: "text/html",
            chunk_size: 64,
            chunk_count: 16,
            chunk_delay: Duration::from_millis(1),
            bytes_sent: Arc::clone(&sent_srv),
        })
        .await;
        let ext_multi =
            TrailerExtractor::with_http_client_config(test_client(), base_multi, 256, 4096);
        let err_multi = ext_multi
            .extract("dQw4w9WgXcQ", CancellationToken::new())
            .await
            .expect_err("multi-chunk stream crossing limit must fail");
        match err_multi {
            AppError::Network(msg) => assert!(msg.contains("256"), "unexpected msg: {msg}"),
            other => panic!("expected AppError::Network, got {other:?}"),
        }
        assert!(bytes_sent.load(Ordering::SeqCst) < 1024);
        srv_multi.abort();

        let (base_status, srv_status) = spawn_mock_youtube_server(move |path| {
            if path.starts_with("/watch") {
                MockBody::Fixed {
                    status: 429,
                    content_type: "text/html",
                    body: b"rate limited".to_vec(),
                }
            } else {
                MockBody::Fixed {
                    status: 503,
                    content_type: "application/json",
                    body: b"{}".to_vec(),
                }
            }
        })
        .await;
        let ext_status =
            TrailerExtractor::with_http_client_config(test_client(), base_status, 4096, 4096);
        let err_watch = ext_status
            .extract("dQw4w9WgXcQ", CancellationToken::new())
            .await
            .expect_err("non-2xx watch status must fail");
        match err_watch {
            AppError::Network(msg) => assert!(msg.contains("429"), "unexpected msg: {msg}"),
            other => panic!("expected AppError::Network, got {other:?}"),
        }
        let err_player = ext_status
            .fetch_player_response("TEST_KEY", "dQw4w9WgXcQ", &INNERTUBE_CLIENTS[0], None)
            .await
            .expect_err("non-2xx player status must fail");
        match err_player {
            AppError::Network(msg) => assert!(msg.contains("503"), "unexpected msg: {msg}"),
            other => panic!("expected AppError::Network, got {other:?}"),
        }
        srv_status.abort();
    }
}

fn video_format_score(f: &serde_json::Value) -> (i64, i64) {
    let h = f.get("height").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
    let br = f.get("bitrate").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
    (h, br)
}

fn audio_format_score(f: &serde_json::Value) -> (bool, i64) {
    let is_default = f
        .get("audioTrack")
        .and_then(|t| t.get("audioIsDefault"))
        .and_then(|b| b.as_bool())
        .unwrap_or(true);
    let br = f.get("bitrate").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
    (is_default, br)
}

#[cfg(test)]
mod trailer_tests_guard {
    use super::*;

    #[test]
    fn build_mn_alternate_urls_rejects_spoofed_hosts_schemes_and_caps_alternates() {
        // Non-http(s) rejected.
        assert!(build_mn_alternate_urls("ftp://rr1---sn-a-b.googlevideo.com/v?mn=sn-c-d").is_empty());

        // Spoofed hosts are not mutated with alternate URLs.
        let spoof1 = "https://googlevideo.com.evil.example/v?mn=sn-c-d";
        assert_eq!(build_mn_alternate_urls(spoof1), vec![spoof1.to_owned()]);
        let spoof2 = "https://rr1---sn-a-b.evil-googlevideo.com/v?mn=sn-c-d";
        assert_eq!(build_mn_alternate_urls(spoof2), vec![spoof2.to_owned()]);

        // Invalid DNS label (>63 chars or leading '-') does not trigger mutation.
        let long_label = format!("https://rr1---sn-{}-b.googlevideo.com/v?mn=sn-c-d", "a".repeat(64));
        assert_eq!(build_mn_alternate_urls(&long_label), vec![long_label]);
        let bad_dash = "https://rr1---sn-a-b.googlevideo.com/v?mn=-sn-c-d";
        assert_eq!(build_mn_alternate_urls(bad_dash), vec![bad_dash.to_owned()]);

        // Valid googlevideo URL caps mn alternates to 8 (original + up to 8 = 9 max).
        let many_mn = (1..=12).map(|i| format!("sn-alt{i}-ab")).collect::<Vec<_>>().join(",");
        let valid = format!("https://rr1---sn-orig-xy.googlevideo.com/videoplayback?mn={many_mn}");
        let alts = build_mn_alternate_urls(&valid);
        assert_eq!(alts.len(), 1 + MAX_MN_ALTERNATES);
        for url in &alts {
            let parsed = Url::parse(url).unwrap();
            assert!(parsed.host_str().unwrap().ends_with(".googlevideo.com"));
        }
    }

    #[test]
    fn format_scores_handle_i64_max_without_overflow() {
        let v_hi = serde_json::json!({"height": i64::MAX, "bitrate": i64::MAX});
        let v_lo = serde_json::json!({"height": 2160, "bitrate": i64::MAX});
        assert!(video_format_score(&v_hi) > video_format_score(&v_lo));

        let v_neg = serde_json::json!({"height": -1080, "bitrate": -500});
        assert_eq!(video_format_score(&v_neg), (0, 0));

        let a_default = serde_json::json!({"audioTrack": {"audioIsDefault": true}, "bitrate": 128_000});
        let a_other = serde_json::json!({"audioTrack": {"audioIsDefault": false}, "bitrate": i64::MAX});
        assert!(audio_format_score(&a_default) > audio_format_score(&a_other));
    }
}
