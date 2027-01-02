//! AudioSync Layer 1: `DialogueSpotPlanner`, headless `libmpv` PCM spot reader,
//! quantized `SpeechTimeline`, `SubtitleSpeechTrack`, `rustfft` `f32` masked Pearson aligner
//! across all 7 FPS ratios (`DETECTOR_BIAS_MS = 200.0`), and `AudioSyncTracker`.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nuvio_streams::subtitles::strip_sdh;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::retimer::SubtitleTimeMapping;
use crate::silero_vad::{CHUNK_DURATION_US, SAMPLE_RATE, SileroVad};
use crate::types::{AutoSyncError, CueInterval};

pub const FRAME_DURATION_US: i64 = CHUNK_DURATION_US; // 32_000 us
pub const FRAME_DURATION_MS: f64 = FRAME_DURATION_US as f64 / 1_000.0; // 32.0 ms
pub const DETECTOR_BIAS_MS: f64 = 200.0;
pub const EDGE_MARGIN_MS: f64 = 1_500.0;
pub const PROMINENCE_EXCLUSION_MS: f64 = 2_500.0;
pub const RETIMER_TICK_MS: u64 = 250;
pub const UNMATCHED_REPORT_MS: u64 = 5 * 60_000;
pub const SPOT_MS: i64 = 30_000;
pub const MIN_SPOT_AUDIO_MS: i64 = 8_000;
pub const MIN_SAMPLED_FILM_MS: i64 = 20 * 60_000;
pub const MAX_SEEK_MISS_MS: i64 = 30_000;

/// Exact 7 candidate frame-rate ratios matching `SubtitleAudioAligner.kt` (`1.0` first).
pub const CANDIDATE_FPS_SCALES: [f64; 7] = [
    1.0,
    24_000.0 / 23_976.0,
    23_976.0 / 24_000.0,
    25.0 / 23.976,
    23.976 / 25.0,
    25.0 / 24.0,
    24.0 / 25.0,
];

const LOBE_TOLERANCE: f64 = 0.02;
const SCALE_PREFERENCE_MARGIN: f64 = 0.01;
const SKIP_START_MS: i64 = 3 * 60_000;
const SKIP_END_MS: i64 = 6 * 60_000;
const TIMING_SLACK_MS: i64 = 10_000;
const STEP_MS: i64 = 5_000;
const OPENING_MS: i64 = 8_000;
const OPENING_SLACK_MS: i64 = 20_000;
const START_HALF_WIDTH_MS: i64 = 80;
const MAX_CUE_DURATION_MS: i64 = 20_000;
pub(crate) const MAX_TIMELINE_FRAMES: usize = (6 * 3_600_000_000i64 / FRAME_DURATION_US) as usize;
const MAX_ESTIMATE_FFT_SIZE: usize = 1 << 21;
const DEFAULT_JOIN_GAP_FRAMES: usize = (120_000.0 / FRAME_DURATION_MS) as usize;

/// Desktop sampling modes (`Off` is hidden; AudioSync itself is off via `fallback_enabled = false`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioSyncSamplingMode {
    #[default]
    Low,
    High,
}

impl AudioSyncSamplingMode {
    pub fn spot_budget(self) -> (usize, u64, u64) {
        match self {
            Self::Low => (3, 75_000_000, 75_000_000),
            Self::High => (4, 150_000_000, 400_000_000),
        }
    }
}

/// AudioSync runtime settings (off by default matching `AudioSyncSettings.kt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSyncConfig {
    pub fallback_enabled: bool,
    pub sampling_mode: AudioSyncSamplingMode,
}

impl Default for AudioSyncConfig {
    fn default() -> Self {
        Self {
            fallback_enabled: false,
            sampling_mode: AudioSyncSamplingMode::Low,
        }
    }
}

/// Pre-filtered dialogue intervals of a subtitle file for speech alignment.
#[derive(Debug, Clone)]
pub struct SubtitleSpeechTrack {
    pub starts_ms: Vec<i64>,
    pub ends_ms: Vec<i64>,
}

impl SubtitleSpeechTrack {
    pub fn from_cues(cues: &[CueInterval]) -> Self {
        let mut kept: Vec<(i64, i64)> = cues
            .iter()
            .filter(|c| c.start_ms >= 0 && c.end_ms > c.start_ms && c.duration_ms() < MAX_CUE_DURATION_MS)
            .filter(|c| is_dialogue_text(&c.text))
            .map(|c| (c.start_ms, c.end_ms))
            .collect();
        kept.sort_by_key(|p| p.0);
        let starts_ms = kept.iter().map(|p| p.0).collect();
        let ends_ms = kept.iter().map(|p| p.1).collect();
        Self { starts_ms, ends_ms }
    }

    pub fn len(&self) -> usize {
        self.starts_ms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.starts_ms.is_empty()
    }

    /// Narrow onset intervals (`±80ms` around each cue start) for sharp start-agreement checks.
    pub fn starts_track(&self) -> Self {
        Self {
            starts_ms: self
                .starts_ms
                .iter()
                .map(|&s| s.saturating_sub(START_HALF_WIDTH_MS))
                .collect(),
            ends_ms: self
                .starts_ms
                .iter()
                .map(|&s| s.saturating_add(START_HALF_WIDTH_MS))
                .collect(),
        }
    }

    /// Renders fractional on-screen coverage per 32 ms frame into `out` starting at `from_frame`.
    pub fn render_into_f32(&self, out: &mut [f32], from_frame: i32, scale: f64) {
        out.fill(0.0);
        if out.is_empty() {
            return;
        }
        let n = out.len() as f64;
        for (&s, &e) in self.starts_ms.iter().zip(self.ends_ms.iter()) {
            let a = (s as f64) * scale / FRAME_DURATION_MS - f64::from(from_frame);
            let b = (e as f64) * scale / FRAME_DURATION_MS - f64::from(from_frame);
            if b <= 0.0 || a >= n {
                continue;
            }
            let start = a.max(0.0);
            let end = b.min(n);
            let first = start as usize;
            let last = end as usize;
            if first == last {
                if first < out.len() {
                    out[first] += (end - start) as f32;
                }
            } else {
                if first < out.len() {
                    out[first] += (first as f64 + 1.0 - start) as f32;
                }
                let out_len = out.len();
                if let Some(slice) = out.get_mut(first.saturating_add(1)..last.min(out_len)) {
                    for slot in slice {
                        *slot += 1.0;
                    }
                }
                if last < out.len() {
                    out[last] += (end - last as f64) as f32;
                }
            }
        }
        for v in out {
            if *v > 1.0 {
                *v = 1.0;
            }
        }
    }

    pub fn count_cues_in(&self, from_ms: f64, to_ms: f64, scale: f64, shift_ms: f64) -> usize {
        self.starts_ms
            .iter()
            .zip(self.ends_ms.iter())
            .filter(|&(&s, &e)| {
                let a = s as f64 * scale + shift_ms;
                let b = e as f64 * scale + shift_ms;
                b > from_ms && a < to_ms
            })
            .count()
    }
}

fn is_dialogue_text(text: &str) -> bool {
    if text.trim().is_empty() {
        return true; // Bitmap or styled cues without text still represent dialogue timing.
    }
    let stripped = strip_html_tags(text);
    let Some(cleaned) = strip_sdh(&stripped) else {
        return false;
    };
    let lines: Vec<&str> = cleaned
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return false;
    }
    if (lines[0].starts_with('♪') || lines[0].starts_with('♫'))
        && (lines.last().unwrap().ends_with('♪') || lines.last().unwrap().ends_with('♫'))
    {
        return false;
    }
    lines.iter().any(|line| {
        if line.starts_with('♪') || line.starts_with('♫') || line.starts_with('#') {
            return false;
        }
        if line.ends_with('♪') || line.ends_with('♫') {
            return false;
        }
        line.chars().any(char::is_alphanumeric)
    })
}

fn strip_html_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Chooses dialogue-dense, irregular-rhythm spots skipping opening `3m` and closing `6m`.
pub struct DialogueSpotPlanner;

impl DialogueSpotPlanner {
    pub fn plan(
        tracks: &[SubtitleSpeechTrack],
        duration_ms: i64,
        count: usize,
        spot_ms: i64,
        not_before_ms: i64,
    ) -> Vec<i64> {
        const MAX_PLANNER_DURATION_MS: i64 = 24 * 60 * 60 * 1000;
        let duration_ms = duration_ms.min(MAX_PLANNER_DURATION_MS);
        let from = SKIP_START_MS.max(not_before_ms);
        let to = duration_ms.saturating_sub(SKIP_END_MS).saturating_sub(spot_ms);
        if count == 0 || spot_ms <= 0 || to <= from {
            return Vec::new();
        }
        let span = to.saturating_sub(from);
        let two_spot = spot_ms.saturating_mul(2).max(1);
        let sections = count
            .min((span / two_spot).max(1) as usize)
            .max(1);
        let section_ms = span / sections as i64;
        let usable: Vec<&SubtitleSpeechTrack> = tracks.iter().filter(|t| !t.is_empty()).collect();

        let mut spots = Vec::with_capacity(sections);
        for idx in 0..sections {
            let sec_start = from.saturating_add((idx as i64).saturating_mul(section_ms));
            let sec_end = sec_start.saturating_add(section_ms);
            if usable.is_empty() {
                spots.push(sec_start.saturating_add(section_ms / 2));
            } else {
                let mut best = sec_start.saturating_add(section_ms / 2);
                let mut best_score = 0.0f64;
                let mut start = sec_start;
                while start <= sec_end {
                    let score: f64 = usable
                        .iter()
                        .map(|t| {
                            score_spot(t, start, start.saturating_add(spot_ms))
                                * (0.5 + opening_share(t, start))
                        })
                        .sum::<f64>()
                        / usable.len() as f64;
                    if score > best_score {
                        best_score = score;
                        best = start;
                    }
                    let Some(next) = start.checked_add(STEP_MS) else {
                        break;
                    };
                    start = next;
                }
                spots.push(best);
            }
        }
        spread_order(&spots)
    }
}

fn score_spot(track: &SubtitleSpeechTrack, from_ms: i64, to_ms: i64) -> f64 {
    let outer_from = from_ms.saturating_sub(TIMING_SLACK_MS);
    let outer_to = to_ms.saturating_add(TIMING_SLACK_MS);
    let mut idx = track.starts_ms.partition_point(|&s| s < outer_from);
    while idx > 0 && track.ends_ms[idx - 1] > outer_from {
        idx -= 1;
    }
    let mut covered = 0.0;
    let mut lines = 0usize;
    let mut sum = 0.0;
    let mut squares = 0.0;
    let mut prev_start: Option<i64> = None;
    while idx < track.starts_ms.len() && track.starts_ms[idx] < outer_to {
        let a = track.starts_ms[idx];
        let b = track.ends_ms[idx];
        let inner = overlap_ms(a, b, from_ms, to_ms);
        let outer = overlap_ms(a, b, outer_from, outer_to);
        covered += inner + 0.5 * (outer - inner);
        if let Some(prev) = prev_start {
            let gap = (i128::from(a) - i128::from(prev)) as f64;
            sum += gap;
            squares += gap * gap;
        }
        prev_start = Some(a);
        lines += 1;
        idx += 1;
    }
    if lines < 3 {
        return covered;
    }
    let mean = sum / (lines - 1) as f64;
    let cv = if mean > 0.0 {
        ((squares / (lines - 1) as f64 - mean * mean).max(0.0)).sqrt() / mean
    } else {
        0.0
    };
    covered * (1.0 + cv.min(1.0))
}

fn opening_share(track: &SubtitleSpeechTrack, start_ms: i64) -> f64 {
    let from = start_ms.saturating_sub(OPENING_SLACK_MS);
    let to = start_ms
        .saturating_add(OPENING_MS)
        .saturating_add(OPENING_SLACK_MS);
    let mut idx = track.starts_ms.partition_point(|&s| s < from);
    while idx > 0 && track.ends_ms[idx - 1] > from {
        idx -= 1;
    }
    let mut covered = 0.0;
    while idx < track.starts_ms.len() && track.starts_ms[idx] < to {
        covered += overlap_ms(track.starts_ms[idx], track.ends_ms[idx], from, to);
        idx += 1;
    }
    let denom = (i128::from(to) - i128::from(from)).max(1) as f64;
    (covered / denom).min(1.0)
}

fn overlap_ms(a: i64, b: i64, from: i64, to: i64) -> f64 {
    (i128::from(b.min(to)) - i128::from(a.max(from))).max(0) as f64
}

fn spread_order(spots: &[i64]) -> Vec<i64> {
    if spots.is_empty() {
        return Vec::new();
    }
    let mut remaining = spots.to_vec();
    let mut ordered = Vec::with_capacity(spots.len());
    ordered.push(remaining.remove(remaining.len() / 2));
    while !remaining.is_empty() {
        let (idx, _) = remaining
            .iter()
            .enumerate()
            .max_by_key(|&(_, &cand)| {
                ordered
                    .iter()
                    .map(|&o| o.abs_diff(cand))
                    .min()
                    .unwrap_or(0)
            })
            .unwrap();
        ordered.push(remaining.remove(idx));
    }
    ordered
}

/// Request parameters for reading mono 16 kHz float32 PCM spots.
#[derive(Clone)]
pub struct AudioSyncSpotRequest {
    pub url: String,
    pub headers: HashMap<String, String>,
    pub spots_ms: Vec<i64>,
    pub spot_ms: i64,
    pub target_bytes: u64,
    pub max_bytes: u64,
    pub min_spot_ms: i64,
    pub audio_language: Option<String>,
    pub allow_private_network: bool,
}

impl std::fmt::Debug for AudioSyncSpotRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted_headers: Vec<(&str, &str)> = self
            .headers
            .keys()
            .map(|k| (k.as_str(), "[REDACTED]"))
            .collect();
        f.debug_struct("AudioSyncSpotRequest")
            .field("url", &self.url)
            .field("headers", &redacted_headers)
            .field("spots_ms", &self.spots_ms)
            .field("spot_ms", &self.spot_ms)
            .field("target_bytes", &self.target_bytes)
            .field("max_bytes", &self.max_bytes)
            .field("min_spot_ms", &self.min_spot_ms)
            .field("audio_language", &self.audio_language)
            .field("allow_private_network", &self.allow_private_network)
            .finish()
    }
}

/// One decoded 16 kHz mono f32 PCM chunk.
#[derive(Debug, Clone)]
pub struct PcmChunk {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub start_time_us: i64,
}

/// Outcome of reading spots from a stream.
#[derive(Debug, Clone)]
pub struct AudioSyncSpotResult {
    pub chunks: Vec<PcmChunk>,
    pub sampled: usize,
    pub bytes: u64,
    pub failure: Option<String>,
}

/// Injectable async PCM spot reader (implemented by `HeadlessMpvPcmReader` and test mocks).
pub trait PcmSpotReader: Send + Sync {
    fn read_spots(
        &self,
        request: &AudioSyncSpotRequest,
    ) -> impl Future<Output = Result<AudioSyncSpotResult, AutoSyncError>> + Send;
}

/// Returns `true` if `url` points at an HLS or DASH playlist refused by spot reading.
pub fn is_playlist_url(raw_url: &str) -> bool {
    let after_scheme = raw_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(raw_url);
    let path_with_query = match after_scheme.find('/') {
        Some(idx) => match after_scheme.get(idx..) {
            Some(s) => s,
            None => return false,
        },
        None => return false,
    };
    let path = path_with_query
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    path.ends_with(".m3u8") || path.ends_with(".mpd")
}

/// Validates that headless seek landed within `MAX_SEEK_MISS_MS` (30 s) of target.
pub fn validate_spot_seek(expected_ms: i64, actual_ms: i64) -> Result<(), AutoSyncError> {
    let miss_ms = actual_ms.abs_diff(expected_ms);
    if miss_ms > MAX_SEEK_MISS_MS as u64 {
        return Err(AutoSyncError::UnseekableStream(format!(
            "seek miss {miss_ms}ms exceeded {MAX_SEEK_MISS_MS}ms limit"
        )));
    }
    Ok(())
}

/// Headless `mpv --no-video --ao=pcm` 16 kHz mono f32 spot reader.
/// Refuses playlists and unseekable `>30s` streams; spawns with `kill_on_drop(true)`
/// and `CREATE_NO_WINDOW` on Windows.
#[derive(Debug, Clone)]
pub struct HeadlessMpvPcmReader {
    mpv_binary: PathBuf,
    temp_dir: PathBuf,
    timeout: Duration,
}

impl HeadlessMpvPcmReader {
    pub fn new(mpv_binary: impl Into<PathBuf>, temp_dir: impl Into<PathBuf>) -> Self {
        Self {
            mpv_binary: mpv_binary.into(),
            temp_dir: temp_dir.into(),
            timeout: Duration::from_secs(25),
        }
    }

    pub fn build_mpv_args(
        &self,
        request: &AudioSyncSpotRequest,
        spot_ms: i64,
        pcm_path: &std::path::Path,
    ) -> Vec<String> {
        self.build_mpv_args_inner(request, spot_ms, pcm_path, None, &request.url)
    }

    fn build_mpv_args_inner(
        &self,
        request: &AudioSyncSpotRequest,
        spot_ms: i64,
        pcm_path: &std::path::Path,
        header_conf_path: Option<&std::path::Path>,
        target: &str,
    ) -> Vec<String> {
        let mut args = vec![
            "--no-config".to_owned(),
            "--no-terminal".to_owned(),
            "--idle=no".to_owned(),
            "--vid=no".to_owned(),
            "--sid=no".to_owned(),
            "--ytdl=no".to_owned(),
            "--load-scripts=no".to_owned(),
            "--audio-display=no".to_owned(),
            "--input-default-bindings=no".to_owned(),
            "--cache=no".to_owned(),
            "--demuxer-readahead-secs=2".to_owned(),
            "--network-timeout=20".to_owned(),
            "--hr-seek=yes".to_owned(),
            "--ao=pcm".to_owned(),
            format!("--ao-pcm-file={}", pcm_path.display()),
            "--ao-pcm-waveheader=no".to_owned(),
            "--audio-format=float".to_owned(),
            format!("--audio-samplerate={SAMPLE_RATE}"),
            "--audio-channels=mono".to_owned(),
            format!("--start={:.3}", spot_ms as f64 / 1_000.0),
            format!("--end={:.3}", spot_ms.saturating_add(request.spot_ms) as f64 / 1_000.0),
        ];
        if let Some(lang) = request
            .audio_language
            .as_deref()
            .and_then(sanitize_audio_language)
        {
            args.push(format!("--alang={lang}"));
        }
        // Headers are never placed on argv; they are passed via a private 0600 --include file.
        if let Some(conf_path) = header_conf_path {
            args.push(format!("--include={}", conf_path.display()));
        }
        args.push("--".to_owned());
        args.push(target.to_owned());
        args
    }
}

struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn has_control_chars(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || c == '\0' || c == '\r' || c == '\n')
}

fn sanitize_audio_language(raw: &str) -> Option<String> {
    if has_control_chars(raw) {
        return None;
    }
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ','))
        .collect();
    let trimmed = cleaned.trim_start_matches('-');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn is_valid_rfc7230_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn is_hop_by_hop_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("proxy-")
        || matches!(
            lower.as_str(),
            "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "range"
                | "upgrade"
                | "keep-alive"
                | "te"
                | "trailer"
        )
}

fn mpv_conf_quote(value: &str) -> String {
    format!("%{}%{value}", value.len())
}

fn format_validated_mpv_header_config(
    headers: &HashMap<String, String>,
) -> Result<String, AutoSyncError> {
    let mut entries: Vec<(&str, &str)> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    entries.sort_unstable_by_key(|(k, _)| *k);

    let mut out = String::new();
    for (raw_name, raw_value) in entries {
        if has_control_chars(raw_name) || has_control_chars(raw_value) {
            return Err(AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(
                "AudioSync header contains forbidden control characters".to_owned(),
            )));
        }
        let name = raw_name.trim();
        let value = raw_value.trim();
        if !is_valid_rfc7230_header_name(name) {
            return Err(AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(
                "AudioSync header name is not a valid RFC 7230 token".to_owned(),
            )));
        }
        if is_hop_by_hop_header(name) {
            return Err(AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(format!(
                "AudioSync refuses hop-by-hop header '{name}'"
            ))));
        }
        if name.eq_ignore_ascii_case("user-agent") {
            out.push_str(&format!("user-agent={}\n", mpv_conf_quote(value)));
        } else if name.eq_ignore_ascii_case("referer") || name.eq_ignore_ascii_case("referrer") {
            out.push_str(&format!("referrer={}\n", mpv_conf_quote(value)));
        } else {
            let field = format!("{name}: {value}");
            out.push_str(&format!(
                "http-header-fields-append={}\n",
                mpv_conf_quote(&field)
            ));
        }
    }
    Ok(out)
}

fn is_windows_drive_path(trimmed: &str, scheme: &str) -> bool {
    cfg!(target_os = "windows")
        && scheme.len() == 1
        && scheme.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes().get(1) == Some(&b':')
}

async fn validate_spot_target(
    raw_url: &str,
    allow_private_network: bool,
) -> Result<String, AutoSyncError> {
    if has_control_chars(raw_url) {
        return Err(AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(
            "AudioSync target contains forbidden control characters".to_owned(),
        )));
    }
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(
            "AudioSync target is empty or starts with '-'".to_owned(),
        )));
    }
    if let Ok(parsed) = url::Url::parse(trimmed)
        && !is_windows_drive_path(trimmed, parsed.scheme())
    {
        let validated = nuvio_core::validate_url_for_ssrf(trimmed, allow_private_network)
            .map_err(AutoSyncError::Core)?;
        if is_playlist_url(validated.as_str()) || is_playlist_url(trimmed) {
            return Err(AutoSyncError::UnseekableStream(
                "playlist streams (.m3u8/.mpd) are refused by AudioSync spot reader".to_owned(),
            ));
        }
        if !allow_private_network {
            let host = validated
                .host_str()
                .ok_or_else(|| {
                    AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(
                        "AudioSync URL is missing host".to_owned(),
                    ))
                })?
                .trim_matches(|c| c == '[' || c == ']');
            let port = validated.port_or_known_default().unwrap_or(80);
            let addrs: Vec<std::net::SocketAddr> = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::net::lookup_host((host, port)),
            )
            .await
            .map_err(|_| AutoSyncError::Timeout(Duration::from_secs(5)))?
            .map_err(|e| {
                AutoSyncError::Core(nuvio_core::AppError::Network(format!(
                    "AudioSync DNS lookup failed: {e}"
                )))
            })?
            .collect();
            if addrs.is_empty() {
                return Err(AutoSyncError::Core(nuvio_core::AppError::Network(
                    "AudioSync DNS returned no addresses".to_owned(),
                )));
            }
            for addr in addrs {
                if nuvio_core::is_blocked_ip(addr.ip()) {
                    return Err(AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(
                        format!("SSRF blocked resolved IP {} for AudioSync target", addr.ip()),
                    )));
                }
            }
        }
        return Ok(trimmed.to_owned());
    }

    let path = std::path::Path::new(trimmed);
    let ext_lower = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if matches!(ext_lower.as_deref(), Some("m3u8" | "mpd")) || is_playlist_url(trimmed) {
        return Err(AutoSyncError::UnseekableStream(
            "playlist streams (.m3u8/.mpd) are refused by AudioSync spot reader".to_owned(),
        ));
    }
    let canonical = std::fs::canonicalize(path).map_err(|e| {
        AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(format!(
            "AudioSync local target is not an existing file: {e}"
        )))
    })?;
    let meta = std::fs::metadata(&canonical).map_err(|e| {
        AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(format!(
            "failed to stat AudioSync local target: {e}"
        )))
    })?;
    if !meta.is_file() {
        return Err(AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(
            "AudioSync local target must be a regular file".to_owned(),
        )));
    }
    let rendered = canonical.to_string_lossy().into_owned();
    #[cfg(windows)]
    let rendered = match rendered.strip_prefix(r"\\?\") {
        Some(stripped) if stripped.as_bytes().get(1) == Some(&b':') => stripped.to_owned(),
        _ => rendered,
    };
    if rendered.is_empty() || rendered.starts_with('-') || has_control_chars(&rendered) {
        return Err(AutoSyncError::Core(nuvio_core::AppError::InvalidArgument(
            "canonical local AudioSync target is unsafe".to_owned(),
        )));
    }
    Ok(rendered)
}

fn create_unique_private_file(
    temp_dir: &std::path::Path,
    prefix: &str,
    suffix: &str,
) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let candidate = temp_dir.join(format!("{prefix}_{pid}_{nanos}_{seq}_{suffix}"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to allocate unique temp file",
    ))
}

fn allocate_unique_pcm_temp(temp_dir: &std::path::Path, idx: usize) -> std::io::Result<PathBuf> {
    let (path, file) = create_unique_private_file(temp_dir, "nuvio_spot", &format!("{idx}.pcm"))?;
    drop(file);
    Ok(path)
}

fn write_header_config_temp(
    temp_dir: &std::path::Path,
    content: &str,
) -> std::io::Result<TempFileGuard> {
    use std::io::Write;

    let (path, mut file) = create_unique_private_file(temp_dir, "nuvio_spot_hdr", "mpv.conf")?;
    if let Err(err) = file.write_all(content.as_bytes()).and_then(|()| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(err);
    }
    Ok(TempFileGuard(path))
}

impl PcmSpotReader for HeadlessMpvPcmReader {
    async fn read_spots(
        &self,
        request: &AudioSyncSpotRequest,
    ) -> Result<AudioSyncSpotResult, AutoSyncError> {
        let validated_target =
            validate_spot_target(&request.url, request.allow_private_network).await?;
        let header_conf_content = format_validated_mpv_header_config(&request.headers)?;
        tokio::fs::create_dir_all(&self.temp_dir).await?;
        let header_conf_guard = if header_conf_content.is_empty() {
            None
        } else {
            Some(write_header_config_temp(&self.temp_dir, &header_conf_content)?)
        };
        let mut chunks = Vec::new();
        let mut sampled = 0usize;
        let mut total_bytes = 0u64;

        for (idx, &spot_ms) in request.spots_ms.iter().enumerate() {
            if total_bytes >= request.max_bytes {
                break;
            }
            let pcm_path = allocate_unique_pcm_temp(&self.temp_dir, idx)?;
            let _guard = TempFileGuard(pcm_path.clone());
            let mut cmd = Command::new(&self.mpv_binary);
            cmd.args(self.build_mpv_args_inner(
                request,
                spot_ms,
                &pcm_path,
                header_conf_guard.as_ref().map(|g| g.0.as_path()),
                &validated_target,
            ))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true);
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }

            let status = tokio::time::timeout(self.timeout, cmd.status())
                .await
                .map_err(|_| AutoSyncError::Timeout(self.timeout))?
                .map_err(|e| AutoSyncError::UnseekableStream(format!("failed to spawn mpv: {e}")))?;
            if !status.success() {
                return Ok(AudioSyncSpotResult {
                    chunks,
                    sampled,
                    bytes: total_bytes,
                    failure: Some(format!("mpv exited with {status}")),
                });
            }
            let remaining = request.max_bytes.saturating_sub(total_bytes);
            let meta = tokio::fs::metadata(&pcm_path).await?;
            if meta.len() > remaining {
                break;
            }
            let raw = tokio::fs::read(&pcm_path).await?;
            let sample_count = raw.len() / 4;
            if sample_count == 0 {
                continue;
            }
            let decoded_ms = ((sample_count as i128).saturating_mul(1_000)
                / (SAMPLE_RATE as i128))
            .min(i128::from(i64::MAX)) as i64;
            if decoded_ms < request.min_spot_ms {
                continue;
            }
            total_bytes = total_bytes.saturating_add(raw.len() as u64);
            let samples: Vec<f32> = raw
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            chunks.push(PcmChunk {
                samples,
                sample_rate: SAMPLE_RATE as u32,
                start_time_us: spot_ms.saturating_mul(1_000),
            });
            sampled += 1;
        }
        Ok(AudioSyncSpotResult {
            chunks,
            sampled,
            bytes: total_bytes,
            failure: None,
        })
    }
}

/// Runs Silero VAD v5 across a decoded PCM chunk and records results into `SpeechTimeline`.
pub fn analyze_pcm_into_timeline(
    vad: &mut SileroVad,
    chunk: &PcmChunk,
    timeline: &SpeechTimeline,
) -> Result<usize, AutoSyncError> {
    if chunk.sample_rate != SAMPLE_RATE as u32 {
        return Err(AutoSyncError::InvalidAudio(format!(
            "expected {SAMPLE_RATE} Hz PCM, got {} Hz",
            chunk.sample_rate
        )));
    }
    vad.reset();
    let mut recorded = 0usize;
    let frame_step = crate::silero_vad::CHUNK_SAMPLES;
    for (idx, window) in chunk.samples.chunks_exact(frame_step).enumerate() {
        let prob = vad.process(window)?;
        let time_us = chunk
            .start_time_us
            .saturating_add((idx as i64).saturating_mul(FRAME_DURATION_US));
        let frame = time_us.div_euclid(FRAME_DURATION_US);
        if frame >= 0 {
            timeline.record(frame as usize, prob);
            recorded += 1;
        }
    }
    Ok(recorded)
}

/// Thread-safe quantized speech probability timeline (1 byte per 32 ms frame on sqrt scale).
#[derive(Debug, Clone)]
pub struct SpeechTimeline {
    inner: Arc<Mutex<TimelineInner>>,
}

#[derive(Debug)]
struct TimelineInner {
    values: Vec<u8>,
    known_frames: usize,
    known_end: usize,
    version: u64,
}

impl Default for SpeechTimeline {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechTimeline {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(TimelineInner {
                values: vec![0u8; 1 << 15],
                known_frames: 0,
                known_end: 0,
                version: 0,
            })),
        }
    }

    pub fn record(&self, frame: usize, probability: f32) {
        if frame >= MAX_TIMELINE_FRAMES {
            return;
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if frame >= g.values.len() {
            let mut next = g.values.len().max(1);
            while next <= frame {
                next = next.saturating_mul(2);
            }
            g.values.resize(next.min(MAX_TIMELINE_FRAMES), 0);
        }
        let q = 1u8 + (probability.clamp(0.0, 1.0).sqrt() * 254.0 + 0.5) as u8;
        if g.values[frame] == 0 {
            g.known_frames += 1;
        }
        g.values[frame] = q;
        if frame >= g.known_end {
            g.known_end = frame + 1;
        }
        g.version += 1;
    }

    pub fn clear(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.values.fill(0);
        g.known_frames = 0;
        g.known_end = 0;
        g.version += 1;
    }

    pub fn known_frame_count(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).known_frames
    }

    pub fn version(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).version
    }

    pub fn segments(&self, join_gap_frames: Option<usize>) -> Vec<SpeechSegment> {
        let gap = join_gap_frames.unwrap_or(DEFAULT_JOIN_GAP_FRAMES);
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.known_frames == 0 {
            return Vec::new();
        }
        let raw = g.values.get(..g.known_end.min(g.values.len())).unwrap_or(&[]);
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut run_start: Option<usize> = None;
        let mut last_known = 0usize;
        for (idx, &v) in raw.iter().enumerate() {
            if v == 0 {
                continue;
            }
            if let Some(rs) = run_start
                && idx.saturating_sub(last_known + 1) >= gap
            {
                runs.push((rs, last_known));
                run_start = None;
            }
            if run_start.is_none() {
                run_start = Some(idx);
            }
            last_known = idx;
        }
        if let Some(rs) = run_start {
            runs.push((rs, last_known));
        }
        runs.into_iter()
            .map(|(s, e)| {
                let probs: Vec<f32> = raw
                    .get(s..=e)
                    .unwrap_or(&[])
                    .iter()
                    .map(|&v| {
                        if v == 0 {
                            f32::NAN
                        } else {
                            let r = (f32::from(v) - 1.0) / 254.0;
                            r * r
                        }
                    })
                    .collect();
                SpeechSegment {
                    from_frame: s as i32,
                    probabilities: probs,
                }
            })
            .collect()
    }
}

/// Contiguous stretch of speech probabilities starting at `from_frame` (`NaN` = unknown).
#[derive(Debug, Clone)]
pub struct SpeechSegment {
    pub from_frame: i32,
    pub probabilities: Vec<f32>,
}

impl SpeechSegment {
    pub fn known_frames(&self) -> usize {
        self.probabilities.iter().filter(|p| !p.is_nan()).count()
    }
}

/// Best correlation match returned by Layer 1 masked Pearson aligner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioAlignEstimate {
    pub scale: f64,
    pub shift_ms: f64,
    pub peak: f64,
    pub prominence: f64,
    pub separation: f64,
    pub analysed_seconds: f64,
    pub speech_seconds: f64,
    pub cue_count: usize,
    pub at_search_edge: bool,
}

/// Layer 1 masked Pearson cross-correlation using strictly `rustfft::FftPlanner::<f32>`.
pub struct SubtitleAudioAligner;

impl SubtitleAudioAligner {
    /// Estimates the best `(scale, shift_ms)` alignment across `scales` (default: all 7 FPS ratios)
    /// using `DETECTOR_BIAS_MS = 200.0`.
    pub fn estimate(
        segments: &[SpeechSegment],
        track: &SubtitleSpeechTrack,
        scales: &[f64],
        min_shift_ms: f64,
        max_shift_ms: f64,
        detector_bias_ms: f64,
    ) -> Option<AudioAlignEstimate> {
        if track.is_empty() || scales.is_empty() || segments.is_empty() {
            return None;
        }
        if !min_shift_ms.is_finite() || !max_shift_ms.is_finite() || !detector_bias_ms.is_finite() {
            return None;
        }
        let min_lag_f = (min_shift_ms + detector_bias_ms).round() / FRAME_DURATION_MS;
        let max_lag_f = (max_shift_ms + detector_bias_ms).round() / FRAME_DURATION_MS;
        if !min_lag_f.is_finite()
            || !max_lag_f.is_finite()
            || min_lag_f < i32::MIN as f64
            || max_lag_f > (i32::MAX - 1) as f64
        {
            return None;
        }
        let min_lag = min_lag_f.floor() as i32;
        let max_lag = (max_lag_f.floor() as i32) + 1;
        if min_lag > max_lag {
            return None;
        }
        let lag_count_i64 = i64::from(max_lag) - i64::from(min_lag) + 1;
        if lag_count_i64 <= 0 || lag_count_i64 > MAX_TIMELINE_FRAMES as i64 {
            return None;
        }
        let lag_count = lag_count_i64 as usize;
        let mut total_prob_frames = 0usize;
        for seg in segments {
            total_prob_frames = total_prob_frames.checked_add(seg.probabilities.len())?;
            if total_prob_frames > MAX_TIMELINE_FRAMES {
                return None;
            }
            let g_len = seg.probabilities.len().checked_add(lag_count.saturating_sub(1))?;
            let fft_size = g_len.checked_next_power_of_two()?;
            if fft_size > MAX_ESTIMATE_FFT_SIZE {
                return None;
            }
        }

        let mut total_known = 0usize;
        let mut total_sum = 0.0f64;
        for seg in segments {
            for &p in &seg.probabilities {
                if !p.is_nan() {
                    total_known += 1;
                    total_sum += f64::from(p);
                }
            }
        }
        if total_known < 2 {
            return None;
        }
        let mean = total_sum / total_known as f64;
        let mut energy = 0.0f64;
        let mut speech_seconds = 0.0f64;
        for seg in segments {
            for &p in &seg.probabilities {
                if !p.is_nan() {
                    let c = f64::from(p) - mean;
                    energy += c * c;
                    speech_seconds += f64::from(p) * FRAME_DURATION_MS / 1_000.0;
                }
            }
        }
        if energy <= 1e-9 {
            return None;
        }
        let norm = energy.sqrt();
        let analysed_seconds = total_known as f64 * FRAME_DURATION_MS / 1_000.0;

        // Strictly f32-only rustfft planner.
        let mut planner = FftPlanner::<f32>::new();
        let mut best: Option<AudioAlignEstimate> = None;
        let mut unit_est: Option<AudioAlignEstimate> = None;

        for &scale in scales {
            if !scale.is_finite() || scale <= 0.0 {
                continue;
            }
            let mut c1 = vec![0.0f64; lag_count];
            let mut cm = vec![0.0f64; lag_count];
            let mut cm2 = vec![0.0f64; lag_count];

            for seg in segments {
                let n = seg.probabilities.len();
                if n == 0 {
                    continue;
                }
                let g_len = n + lag_count - 1;
                let fft_size = g_len.next_power_of_two().max(2);
                let fwd = planner.plan_fft_forward(fft_size);
                let inv = planner.plan_fft_inverse(fft_size);

                let mut x_buf = vec![Complex::<f32>::new(0.0, 0.0); fft_size];
                let mut m_buf = vec![Complex::<f32>::new(0.0, 0.0); fft_size];
                for (i, &p) in seg.probabilities.iter().enumerate() {
                    if !p.is_nan() {
                        x_buf[i].re = (f64::from(p) - mean) as f32;
                        m_buf[i].re = 1.0;
                    }
                }
                fwd.process(&mut x_buf);
                fwd.process(&mut m_buf);

                let mut g_vals = vec![0.0f32; g_len];
                track.render_into_f32(&mut g_vals, seg.from_frame - max_lag, scale);
                let mut g_buf = vec![Complex::<f32>::new(0.0, 0.0); fft_size];
                let mut g2_buf = vec![Complex::<f32>::new(0.0, 0.0); fft_size];
                for (i, &gv) in g_vals.iter().enumerate() {
                    g_buf[i].re = gv;
                    g2_buf[i].re = gv * gv;
                }
                fwd.process(&mut g_buf);
                fwd.process(&mut g2_buf);

                let mut p_c1 = vec![Complex::<f32>::new(0.0, 0.0); fft_size];
                let mut p_cm = vec![Complex::<f32>::new(0.0, 0.0); fft_size];
                let mut p_cm2 = vec![Complex::<f32>::new(0.0, 0.0); fft_size];
                for k in 0..fft_size {
                    p_c1[k] = x_buf[k].conj() * g_buf[k];
                    p_cm[k] = m_buf[k].conj() * g_buf[k];
                    p_cm2[k] = m_buf[k].conj() * g2_buf[k];
                }
                inv.process(&mut p_c1);
                inv.process(&mut p_cm);
                inv.process(&mut p_cm2);

                let inv_n = 1.0 / fft_size as f64;
                for k in 0..lag_count {
                    c1[k] += f64::from(p_c1[k].re) * inv_n;
                    cm[k] += f64::from(p_cm[k].re) * inv_n;
                    cm2[k] += f64::from(p_cm2[k].re) * inv_n;
                }
            }

            let mut corr = vec![f64::NAN; lag_count];
            for k in 0..lag_count {
                let var = cm2[k] - cm[k] * cm[k] / total_known as f64;
                if var > 1e-6 * total_known as f64 && cm[k] > 0.5 {
                    corr[k] = c1[k] / (norm * var.sqrt());
                }
            }

            if let Some(mut est) = correlation_peak(&corr, max_lag, scale, detector_bias_ms) {
                est.analysed_seconds = analysed_seconds;
                est.speech_seconds = speech_seconds;
                est.cue_count = segments
                    .iter()
                    .map(|seg| {
                        track.count_cues_in(
                            f64::from(seg.from_frame) * FRAME_DURATION_MS,
                            (f64::from(seg.from_frame) + seg.probabilities.len() as f64)
                                * FRAME_DURATION_MS,
                            scale,
                            est.shift_ms,
                        )
                    })
                    .sum();
                if (scale - 1.0).abs() < 1e-12 {
                    unit_est = Some(est);
                }
                if best.is_none_or(|b| est.peak > b.peak) {
                    best = Some(est);
                }
            }
        }

        if let (Some(u), Some(b)) = (unit_est, best)
            && (b.scale - 1.0).abs() >= 1e-12
            && (b.scale - 1.0).abs() < 0.002
            && u.peak >= b.peak - SCALE_PREFERENCE_MARGIN
        {
            return Some(u);
        }
        best
    }
}

fn correlation_peak(
    corr: &[f64],
    max_lag: i32,
    scale: f64,
    detector_bias_ms: f64,
) -> Option<AudioAlignEstimate> {
    let lag_count = corr.len();
    let mut peak_idx: Option<usize> = None;
    for (k, &v) in corr.iter().enumerate() {
        if !v.is_nan() && peak_idx.is_none_or(|pi| v > corr[pi]) {
            peak_idx = Some(k);
        }
    }
    let pk = peak_idx?;
    let peak = corr[pk];
    let excl = (PROMINENCE_EXCLUSION_MS / FRAME_DURATION_MS) as usize;
    let mut runner_up = f64::NEG_INFINITY;
    for (k, &v) in corr.iter().enumerate() {
        if !v.is_nan() && k.abs_diff(pk) > excl && v > runner_up {
            runner_up = v;
        }
    }
    let mut lobe_lo = pk;
    let mut low = peak;
    while lobe_lo > 0 {
        let v = corr[lobe_lo - 1];
        if v.is_nan() || v > low + LOBE_TOLERANCE {
            break;
        }
        if v < low {
            low = v;
        }
        lobe_lo -= 1;
    }
    let mut lobe_hi = pk;
    low = peak;
    while lobe_hi + 1 < lag_count {
        let v = corr[lobe_hi + 1];
        if v.is_nan() || v > low + LOBE_TOLERANCE {
            break;
        }
        if v < low {
            low = v;
        }
        lobe_hi += 1;
    }
    lobe_lo = lobe_lo.min(pk.saturating_sub(excl));
    lobe_hi = lobe_hi.max((pk + excl).min(lag_count - 1));
    let mut competitor = f64::NEG_INFINITY;
    for (k, &v) in corr.iter().enumerate() {
        if !v.is_nan() && (k < lobe_lo || k > lobe_hi) && v > competitor {
            competitor = v;
        }
    }

    let mut refined = pk as f64;
    if pk > 0 && pk + 1 < lag_count {
        let left = corr[pk - 1];
        let right = corr[pk + 1];
        let curv = left - 2.0 * peak + right;
        if !left.is_nan() && !right.is_nan() && curv < 0.0 {
            refined += (0.5 * (left - right) / curv).clamp(-0.5, 0.5);
        }
    }
    let lag_frames = f64::from(max_lag) - refined;
    let edge_frames = (EDGE_MARGIN_MS / FRAME_DURATION_MS) as usize;
    Some(AudioAlignEstimate {
        scale,
        shift_ms: lag_frames * FRAME_DURATION_MS - detector_bias_ms,
        peak,
        prominence: if runner_up.is_finite() {
            peak - runner_up
        } else {
            peak
        },
        separation: if competitor.is_finite() {
            peak - competitor
        } else {
            peak
        },
        analysed_seconds: 0.0,
        speech_seconds: 0.0,
        cue_count: 0,
        at_search_edge: pk < edge_frames || pk >= lag_count.saturating_sub(edge_frames),
    })
}

/// Piecewise audio sync segment (`media_time = subtitle_time * scale + shift_ms`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SubtitleSyncSegment {
    pub from_media_ms: i64,
    pub scale: f64,
    pub shift_ms: f64,
}

/// Confirmed or provisional piecewise timing model produced by AudioSync or ASR bridge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubtitleSyncModel {
    pub segments: Vec<SubtitleSyncSegment>,
}

impl SubtitleSyncModel {
    pub fn single(scale: f64, shift_ms: f64) -> Self {
        Self {
            segments: vec![SubtitleSyncSegment {
                from_media_ms: 0,
                scale,
                shift_ms,
            }],
        }
    }

    pub fn segment_at(&self, position_ms: i64) -> Option<&SubtitleSyncSegment> {
        self.segments
            .iter()
            .rev()
            .find(|s| s.from_media_ms <= position_ms)
            .or_else(|| self.segments.first())
    }

    pub fn delay_us_at(&self, position_us: i64) -> i64 {
        let Some(seg) = self.segment_at(position_us / 1_000) else {
            return 0;
        };
        if !seg.scale.is_finite() || seg.scale == 0.0 || !seg.shift_ms.is_finite() {
            return 0;
        }
        let sub_us = (position_us as f64 - seg.shift_ms * 1_000.0) / seg.scale;
        let delay = position_us as f64 - sub_us;
        if !delay.is_finite() {
            return 0;
        }
        delay.round().clamp(i64::MIN as f64, i64::MAX as f64) as i64
    }

    pub fn media_time_us(&self, subtitle_us: i64) -> Option<i64> {
        for (idx, seg) in self.segments.iter().enumerate() {
            if !seg.scale.is_finite() || !seg.shift_ms.is_finite() {
                continue;
            }
            let raw = subtitle_us as f64 * seg.scale + seg.shift_ms * 1_000.0;
            if !raw.is_finite() {
                continue;
            }
            let media_us = raw.round().clamp(i64::MIN as f64, i64::MAX as f64) as i64;
            let from_us = if idx == 0 {
                i64::MIN
            } else {
                seg.from_media_ms.saturating_mul(1_000)
            };
            let until_us = self
                .segments
                .get(idx + 1)
                .map(|n| n.from_media_ms.saturating_mul(1_000))
                .unwrap_or(i64::MAX);
            if media_us >= from_us && media_us < until_us {
                return Some(media_us);
            }
        }
        None
    }
}

impl SubtitleTimeMapping for SubtitleSyncModel {
    fn map_start_ms(&self, original_ms: i64) -> i64 {
        self.media_time_us(original_ms.saturating_mul(1_000))
            .map(|u| (u / 1_000).max(0))
            .unwrap_or(0)
    }

    fn map_end_ms(&self, original_ms: i64) -> i64 {
        self.media_time_us(original_ms.saturating_mul(1_000))
            .map(|u| (u / 1_000).max(1))
            .unwrap_or(1)
    }
}

/// Provisional and confirmed lock policy matching `AudioSyncTracker.kt`.
#[derive(Debug, Clone, Copy)]
pub struct ProvisionalPolicy {
    pub enabled: bool,
    pub min_known_seconds: f64,
    pub min_cues: usize,
    pub min_speech_seconds: f64,
    pub min_prominence: f64,
    pub agreement_ms: f64,
    pub required_repeats: usize,
    pub min_evidence_growth_seconds: f64,
    pub near_range_ms: f64,
    pub near_min_cues: usize,
    pub near_min_prominence: f64,
    pub near_required_repeats: usize,
    pub near_min_evidence_growth_seconds: f64,
    pub rate_veto_margin: f64,
}

impl Default for ProvisionalPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            min_known_seconds: 20.0,
            min_cues: 8,
            min_speech_seconds: 5.0,
            min_prominence: 0.15,
            agreement_ms: 300.0,
            required_repeats: 3,
            min_evidence_growth_seconds: 20.0,
            near_range_ms: 8_000.0,
            near_min_cues: 5,
            near_min_prominence: 0.08,
            near_required_repeats: 2,
            near_min_evidence_growth_seconds: 10.0,
            rate_veto_margin: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TrackerOutcome {
    NotEnoughEvidence,
    Searching(Option<AudioAlignEstimate>),
    Provisional(SubtitleSyncModel, AudioAlignEstimate),
    Locked(SubtitleSyncModel, AudioAlignEstimate),
    TimedOutFailed,
}

/// Tracks provisional/confirmed AudioSync lock state plus `250ms` tick / `5m` unmatched timer.
#[derive(Debug)]
pub struct AudioSyncTracker {
    policy: ProvisionalPolicy,
    pub model: Option<SubtitleSyncModel>,
    pub provisional_model: Option<SubtitleSyncModel>,
    prev_candidate: Option<AudioAlignEstimate>,
    agreeing_runs: usize,
    streak_start_sec: f64,
    active_played_ms: u64,
    unmatched_reported: bool,
}

impl AudioSyncTracker {
    pub fn new(policy: ProvisionalPolicy) -> Self {
        Self {
            policy,
            model: None,
            provisional_model: None,
            prev_candidate: None,
            agreeing_runs: 0,
            streak_start_sec: 0.0,
            active_played_ms: 0,
            unmatched_reported: false,
        }
    }

    pub fn is_confirmed(&self) -> bool {
        self.model.is_some()
    }

    pub fn adopt(&mut self, adopted: SubtitleSyncModel) {
        self.model = Some(adopted);
        self.provisional_model = None;
        self.agreeing_runs = 0;
    }

    /// Advances the `250ms` retimer tick; returns `Some(TrackerOutcome::TimedOutFailed)` once
    /// after `5m` of active playback without a confirmed match (continues searching silently).
    pub fn tick_playback(&mut self, is_playing: bool) -> Option<TrackerOutcome> {
        if self.model.is_some() || self.unmatched_reported {
            return None;
        }
        if is_playing {
            self.active_played_ms = self.active_played_ms.saturating_add(RETIMER_TICK_MS);
            if self.active_played_ms >= UNMATCHED_REPORT_MS {
                self.unmatched_reported = true;
                return Some(TrackerOutcome::TimedOutFailed);
            }
        }
        None
    }

    pub fn evaluate_estimate(
        &mut self,
        estimate: AudioAlignEstimate,
        unit_estimate: Option<AudioAlignEstimate>,
    ) -> TrackerOutcome {
        if self.model.is_some() {
            return TrackerOutcome::Searching(Some(estimate));
        }
        let required_sep = 0.12
            + if (estimate.scale - 1.0).abs() > 1e-6 {
                0.04
            } else {
                0.0
            }
            + if estimate.shift_ms.abs() > 8_000.0 {
                0.04
            } else {
                0.0
            };
        if estimate.analysed_seconds >= 60.0
            && estimate.cue_count >= 20
            && estimate.speech_seconds >= 12.0
            && !estimate.at_search_edge
            && estimate.separation >= required_sep
        {
            let locked = SubtitleSyncModel::single(estimate.scale, estimate.shift_ms);
            self.model = Some(locked.clone());
            self.provisional_model = None;
            return TrackerOutcome::Locked(locked, estimate);
        }

        if !self.policy.enabled {
            return TrackerOutcome::Searching(Some(estimate));
        }
        let candidate = unit_estimate.unwrap_or(estimate);
        let near = candidate.shift_ms.abs() <= self.policy.near_range_ms;
        // Rate veto: if non-unit scale beats unit scale by >= rate_veto_margin, suppress unit provisional.
        if self.policy.rate_veto_margin >= 0.0
            && (candidate.scale - 1.0).abs() < 1e-6
            && (estimate.scale - 1.0).abs() >= 1e-6
            && estimate.peak >= candidate.peak + self.policy.rate_veto_margin
        {
            self.agreeing_runs = 0;
            return TrackerOutcome::Searching(Some(estimate));
        }

        let min_cues = if near {
            self.policy.near_min_cues
        } else {
            self.policy.min_cues
        };
        let min_prom = if near {
            self.policy.near_min_prominence
        } else {
            self.policy.min_prominence
        };
        let req_repeats = if near {
            self.policy.near_required_repeats
        } else {
            self.policy.required_repeats
        };
        let min_growth = if near {
            self.policy.near_min_evidence_growth_seconds
        } else {
            self.policy.min_evidence_growth_seconds
        };

        let credible = !candidate.at_search_edge
            && candidate.analysed_seconds >= self.policy.min_known_seconds
            && candidate.cue_count >= min_cues
            && candidate.speech_seconds >= self.policy.min_speech_seconds
            && candidate.prominence >= min_prom;
        let agrees = self.prev_candidate.is_some_and(|prev| {
            (prev.scale - candidate.scale).abs() < 1e-6
                && (prev.shift_ms - candidate.shift_ms).abs() <= self.policy.agreement_ms
        });
        self.prev_candidate = Some(candidate);
        self.agreeing_runs = if !credible {
            0
        } else if agrees {
            self.agreeing_runs + 1
        } else {
            1
        };
        if self.agreeing_runs == 1 {
            self.streak_start_sec = candidate.analysed_seconds;
        }
        if self.agreeing_runs >= req_repeats
            && candidate.analysed_seconds - self.streak_start_sec >= min_growth
        {
            let prov = SubtitleSyncModel::single(candidate.scale, candidate.shift_ms);
            self.provisional_model = Some(prov.clone());
            return TrackerOutcome::Provisional(prov, candidate);
        }
        TrackerOutcome::Searching(Some(estimate))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DialogueSpotPlanner, SubtitleSyncModel, SubtitleTimeMapping, is_playlist_url,
        validate_spot_seek,
    };

    #[test]
    fn empty_segments_and_overflow_bounds_do_not_panic() {
        let empty = SubtitleSyncModel {
            segments: Vec::new(),
        };
        assert!(empty.segment_at(0).is_none());
        assert_eq!(empty.delay_us_at(10_000), 0);
        assert_eq!(empty.media_time_us(10_000), None);
        assert_eq!(empty.map_start_ms(1_000), 0);
        assert_eq!(empty.map_end_ms(1_000), 1);

        assert!(validate_spot_seek(i64::MIN, i64::MAX).is_err());
        assert!(validate_spot_seek(0, 1_000).is_ok());

        assert!(is_playlist_url("https://host.test/é/stream.m3u8?x=1"));
        assert!(!is_playlist_url("https://host.test/é"));

        let spots = DialogueSpotPlanner::plan(&[], i64::MAX, 2, 30_000, 0);
        assert_eq!(spots.len(), 2);

        let track = super::SubtitleSpeechTrack {
            starts_ms: vec![240_000, 600_000],
            ends_ms: vec![270_000, 630_000],
        };
        let bounded_spots = DialogueSpotPlanner::plan(&[track], i64::MAX, 4, 20_000, 0);
        assert_eq!(bounded_spots.len(), 4);
    }

    #[tokio::test]
    async fn spot_reader_validates_targets_redacts_debug_and_keeps_headers_off_argv() {
        use super::{
            AudioSyncSpotRequest, HeadlessMpvPcmReader, PcmSpotReader,
            format_validated_mpv_header_config, sanitize_audio_language,
        };
        use std::collections::HashMap;

        let mut headers = HashMap::new();
        headers.insert("Authorization".to_owned(), "Bearer top-secret-123".to_owned());
        headers.insert("User-Agent".to_owned(), "Nuvio/1.0".to_owned());

        let req = AudioSyncSpotRequest {
            url: "http://127.0.0.1/video.mkv".to_owned(),
            headers,
            spots_ms: vec![1_000],
            spot_ms: 5_000,
            target_bytes: 1_000_000,
            max_bytes: 1_000_000,
            min_spot_ms: 1_000,
            audio_language: Some("--eng!".to_owned()),
            allow_private_network: false,
        };
        let dbg = format!("{req:?}");
        assert!(!dbg.contains("top-secret-123"));
        assert!(dbg.contains("[REDACTED]"));

        let reader = HeadlessMpvPcmReader::new("mpv", std::env::temp_dir());
        let args = reader.build_mpv_args(&req, 1_000, std::path::Path::new("out.pcm"));
        assert!(!args.iter().any(|a| a.contains("top-secret-123")));
        assert!(!args.iter().any(|a| a.contains("http-header-fields")));
        assert!(!args.iter().any(|a| a.contains("user-agent")));
        assert!(args.iter().any(|a| a == "--alang=eng"));
        assert_eq!(sanitize_audio_language("--eng\n"), None);

        // Private loopback target rejected when allow_private_network == false.
        assert!(reader.read_spots(&req).await.is_err());

        // Leading '-', control chars, and playlists rejected.
        for bad_url in [
            "--script=evil.lua",
            "https://example.com/a\nb.mkv",
            "https://example.com/stream.m3u8",
        ] {
            let mut bad = req.clone();
            bad.url = bad_url.to_owned();
            bad.allow_private_network = true;
            assert!(reader.read_spots(&bad).await.is_err(), "accepted {bad_url}");
        }

        // Hop-by-hop, bad RFC7230 name, and CRLF headers rejected; valid headers use %<len>% quoting.
        for (k, v) in [
            ("Host", "evil.test"),
            ("Proxy-Authorization", "Bearer x"),
            ("Range", "bytes=0-1"),
            ("Bad Name", "val"),
            ("X-Ok", "a\r\nb"),
        ] {
            let mut h = HashMap::new();
            h.insert(k.to_owned(), v.to_owned());
            assert!(format_validated_mpv_header_config(&h).is_err(), "accepted {k}={v}");
        }
        let conf = format_validated_mpv_header_config(&req.headers).unwrap();
        assert!(conf.contains("http-header-fields-append=%36%Authorization: Bearer top-secret-123\n"));
        assert!(conf.contains("user-agent=%9%Nuvio/1.0\n"));

        // Oversized lag/probabilities return None cleanly.
        let track = super::SubtitleSpeechTrack {
            starts_ms: vec![0, 1000],
            ends_ms: vec![500, 1500],
        };
        let seg = super::SpeechSegment {
            from_frame: 0,
            probabilities: vec![0.5; 10],
        };
        assert!(
            super::SubtitleAudioAligner::estimate(
                &[seg],
                &track,
                &[1.0],
                -1e12,
                1e12,
                0.0
            )
            .is_none()
        );
    }
}
