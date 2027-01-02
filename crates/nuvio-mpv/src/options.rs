use std::fmt;

use nuvio_core::{DemuxerBudget, RamTier};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actions::NightMode;

/// Fixed P1-12 reconnect string (fixes reference `%23%408` typo to `408`).
pub const STREAM_LAVF_O: &str = "reconnect=1,reconnect_on_network_error=1,reconnect_on_http_error=408,429,500,502,503,504,reconnect_delay_max=15";

#[derive(Debug, Clone, Default)]
pub struct MpvOptionsConfig {
    pub ram_tier: Option<RamTier>,
    pub demuxer_override: Option<DemuxerBudget>,
    pub is_local_media: bool,
    pub gpu_shader_cache_dir: Option<String>,
    pub audio_device: Option<String>,
    pub sub_codepage: Option<String>,
}

/// Validates an mpv `sub-codepage` value against safe ASCII charset characters `[A-Za-z0-9_+:-]`.
pub fn sanitize_sub_codepage(raw: &str) -> Option<String> {
    if raw.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b':' | b'-'))
        .then(|| trimmed.to_owned())
}

/// Returns `true` for local filesystem paths and `file://` URIs without a remote host, and
/// `false` for empty strings, UNC/SMB shares (`\\server\share`, `//server/share`), remote
/// `file://host/...` URIs, and network/virtual stream URLs (`http://`, `https://`, `rtsp://`,
/// `edl://`, `magnet:`, etc.).
pub fn is_local_media_target(target: &str) -> bool {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("file://") {
        let (authority, path) = match rest.find(['/', '\\']) {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        if !(authority.is_empty() || authority == "localhost") {
            return false;
        }
        // Require a single root separator followed by a non-separator path
        // (rejects UNC forms like `file:////nas/...`, `file:///\\nas\...`,
        // `file://\\nas\...`, `file://localhost//nas/...`, and empty `file:///`).
        let after_root = path.strip_prefix('/').or_else(|| path.strip_prefix('\\'));
        return matches!(after_root, Some(p) if !p.is_empty() && !p.starts_with(['/', '\\']));
    }
    // UNC/SMB network shares (`\\server\share`, `//server/share`, or mixed slashes) keep caching enabled.
    if trimmed.len() >= 2
        && trimmed.as_bytes()[..2]
            .iter()
            .all(|b| matches!(b, b'\\' | b'/'))
    {
        return false;
    }
    // Windows drive-letter path (`C:\...` or `C:/...`).
    if trimmed.len() >= 3
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
        && matches!(trimmed.as_bytes()[2], b'\\' | b'/')
    {
        return true;
    }
    if trimmed.starts_with('/') {
        return true;
    }
    // Any remaining URI scheme (`http://`, `https://`, `rtsp://`, `edl://`, `magnet:`, etc.) is non-local.
    if let Some(pos) = lower.find(':')
        && pos > 1
        && lower[..pos]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return false;
    }
    true
}

impl MpvOptionsConfig {
    pub fn resolved_demuxer_budget(&self) -> DemuxerBudget {
        if let Some(explicit) = self.demuxer_override {
            return explicit;
        }
        self.ram_tier
            .unwrap_or_else(|| RamTier::from_total_bytes(nuvio_core::detect_total_ram_bytes()))
            .demuxer_budget()
    }
}

/// Builds the unified cross-OS option list specified in `c1` §2.3 verbatim.
pub fn build_core_options(cfg: &MpvOptionsConfig) -> Vec<(&'static str, String)> {
    let demuxer = cfg.resolved_demuxer_budget();
    let mut opts = vec![
        ("config", "no".to_owned()),
        ("osc", "no".to_owned()),
        ("osd-level", "0".to_owned()),
        ("ytdl", "no".to_owned()),
        ("load-scripts", "no".to_owned()),
        ("input-default-bindings", "no".to_owned()),
        ("input-vo-keyboard", "no".to_owned()),
        ("input-cursor", "no".to_owned()),
        ("cursor-autohide", "no".to_owned()),
        ("keep-open", "yes".to_owned()),
        ("idle", "yes".to_owned()),
        ("stop-playback-on-init-failure", "no".to_owned()),
        ("force-window", "immediate".to_owned()),
        ("force-seekable", "yes".to_owned()),
        ("dither-depth", "auto".to_owned()),
        ("tone-mapping", "bt.2390".to_owned()),
        ("target-colorspace-hint", "yes".to_owned()),
        ("target-colorspace-hint-mode", "source".to_owned()),
        ("target-colorspace-hint-strict", "no".to_owned()),
        ("hdr-compute-peak", "no".to_owned()),
        ("hwdec-codecs", "all".to_owned()),
        ("gpu-hwdec-interop", "auto".to_owned()),
    ];
    if cfg.is_local_media {
        opts.push(("cache", "no".to_owned()));
        opts.push(("demuxer-seekable-cache", "no".to_owned()));
    } else {
        opts.push(("demuxer-max-bytes", format!("{}MiB", demuxer.max_bytes_mib)));
        opts.push((
            "demuxer-max-back-bytes",
            format!("{}MiB", demuxer.max_back_bytes_mib),
        ));
        opts.push(("demuxer-seekable-cache", "yes".to_owned()));
    }
    opts.extend([
        ("stream-lavf-o", STREAM_LAVF_O.to_owned()),
        ("audio-channels", "auto".to_owned()),
        ("volume-max", "200".to_owned()),
    ]);
    if let Some(dir) = cfg
        .gpu_shader_cache_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        opts.push(("gpu-shader-cache-dir", dir.to_owned()));
    }
    if let Some(dev) = cfg
        .audio_device
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        opts.push(("audio-device", dev.to_owned()));
    }
    if let Some(codepage) = cfg.sub_codepage.as_deref().and_then(sanitize_sub_codepage) {
        opts.push(("sub-codepage", codepage));
    }
    opts
}

/// Secret ClearKey DRM options formatted for `demuxer-lavf-o`. NEVER logged in plaintext.
#[derive(Clone, PartialEq, Eq)]
pub struct ClearKeyLavfOptions {
    pairs: Vec<(String, String)>,
}

impl ClearKeyLavfOptions {
    /// Constructs ClearKey options, strictly accepting only 32-char ASCII hex KID/KEY pairs
    /// (`^[0-9a-fA-F]{32}$`) to prevent `demuxer-lavf-o` option injection.
    pub fn new(pairs: Vec<(String, String)>) -> Self {
        let cleaned = pairs
            .into_iter()
            .filter_map(|(kid, key)| {
                let k = kid.trim();
                let v = key.trim();
                (is_valid_hex128(k) && is_valid_hex128(v))
                    .then(|| (k.to_ascii_lowercase(), v.to_ascii_lowercase()))
            })
            .collect();
        Self { pairs: cleaned }
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// Formats `cenc_decryption_keys=%n%<keys>,decryption_keys=%n%<keys>,seg_format_options=%n%<escaped>[,cenc_decryption_key=<k>,decryption_key=<k>]`.
    ///
    /// Verified empirically against FFmpeg 8.x (`AV_OPT_TYPE_DICT` via `av_dict_parse_string(..., "=", ":", 0)`):
    /// KID/KEY pairs use `=` and multiple entries use `:` (`kid1=key1:kid2=key2`). Inside `seg_format_options`,
    /// colons are backslash-escaped for FFmpeg's `dash` demuxer dictionary parser.
    pub fn format_lavf_option(&self) -> Option<String> {
        if self.pairs.is_empty() {
            return None;
        }
        let keys_dict = self
            .pairs
            .iter()
            .map(|(kid, key)| format!("{}={}", kid.to_ascii_lowercase(), key.to_ascii_lowercase()))
            .collect::<Vec<_>>()
            .join(":");
        let escaped_keys = keys_dict.replace('\\', "\\\\").replace(':', "\\:");
        let mut seg_opts = format!("decryption_keys={escaped_keys}");
        if self.pairs.len() == 1 {
            let single_key = self.pairs[0].1.to_ascii_lowercase();
            seg_opts.push_str(&format!(":decryption_key={single_key}"));
        }

        let mut out = format!(
            "cenc_decryption_keys=%{}%{}",
            keys_dict.len(),
            keys_dict
        );
        out.push_str(&format!(
            ",decryption_keys=%{}%{}",
            keys_dict.len(),
            keys_dict
        ));
        out.push_str(&format!(
            ",seg_format_options=%{}%{}",
            seg_opts.len(),
            seg_opts
        ));
        if self.pairs.len() == 1 {
            let single_key = self.pairs[0].1.to_ascii_lowercase();
            out.push_str(&format!(
                ",cenc_decryption_key={single_key},decryption_key={single_key}"
            ));
        }
        Some(out)
    }
}

fn is_valid_hex128(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl fmt::Debug for ClearKeyLavfOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ClearKeyLavfOptions([REDACTED; {} pair(s)])",
            self.pairs.len()
        )
    }
}

impl fmt::Display for ClearKeyLavfOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[REDACTED_CLEARKEY:{}]", self.pairs.len())
    }
}

pub const MAX_HTTP_HEADERS: usize = 32;
pub const MAX_HTTP_HEADER_LINE_BYTES: usize = 4096;
pub const MAX_HTTP_HEADERS_TOTAL_BYTES: usize = 16384;

/// Sanitized HTTP headers split into dedicated mpv options (`user-agent`, `referrer`)
/// and safe single-line `Name: Value` entries for `http-header-fields-append`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SanitizedHttpHeaders {
    pub user_agent: Option<String>,
    pub referrer: Option<String>,
    pub extra_headers: Vec<String>,
}

fn is_rfc7230_token_byte(b: u8) -> bool {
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
}

fn is_blocked_http_header(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "host"
            | "connection"
            | "transfer-encoding"
            | "content-length"
            | "range"
            | "upgrade"
            | "keep-alive"
            | "te"
            | "trailer"
    ) || lower_name.starts_with("proxy-")
}

/// Validates and splits untrusted `Name: Value` HTTP headers for `libmpv`.
///
/// Extracts `User-Agent` and `Referer`/`Referrer` case-insensitively (last wins) so they are
/// never duplicated in `http-header-fields`, blocks framing/hop-by-hop headers, validates names
/// as RFC 7230 tokens, rejects CR/LF/NUL, and enforces count and byte caps.
pub fn sanitize_and_split_http_headers(lines: &[String]) -> SanitizedHttpHeaders {
    let mut user_agent: Option<String> = None;
    let mut referrer: Option<String> = None;
    let mut extras: Vec<(String, String)> = Vec::new();
    let mut accepted_count = 0usize;
    let mut total_bytes = 0usize;

    for raw in lines {
        if raw.chars().any(char::is_control) {
            continue;
        }
        let Some((raw_name, raw_val)) = raw.split_once(':') else {
            continue;
        };
        let name = raw_name.trim();
        let val = raw_val.trim();
        if name.is_empty() || val.is_empty() || !name.bytes().all(is_rfc7230_token_byte) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if is_blocked_http_header(&lower) {
            continue;
        }
        let formatted = format!("{name}: {val}");
        if formatted.len() > MAX_HTTP_HEADER_LINE_BYTES {
            continue;
        }

        if lower == "user-agent" {
            let prev_len = user_agent.as_ref().map(|v| "User-Agent: ".len() + v.len());
            let new_len = "User-Agent: ".len() + val.len();
            if new_len > MAX_HTTP_HEADER_LINE_BYTES {
                continue;
            }
            let next_count = accepted_count + usize::from(prev_len.is_none());
            let next_total = total_bytes - prev_len.unwrap_or(0) + new_len;
            if next_count > MAX_HTTP_HEADERS || next_total > MAX_HTTP_HEADERS_TOTAL_BYTES {
                continue;
            }
            user_agent = Some(val.to_owned());
            accepted_count = next_count;
            total_bytes = next_total;
        } else if lower == "referer" || lower == "referrer" {
            let prev_len = referrer.as_ref().map(|v| "Referer: ".len() + v.len());
            let new_len = "Referer: ".len() + val.len();
            if new_len > MAX_HTTP_HEADER_LINE_BYTES {
                continue;
            }
            let next_count = accepted_count + usize::from(prev_len.is_none());
            let next_total = total_bytes - prev_len.unwrap_or(0) + new_len;
            if next_count > MAX_HTTP_HEADERS || next_total > MAX_HTTP_HEADERS_TOTAL_BYTES {
                continue;
            }
            referrer = Some(val.to_owned());
            accepted_count = next_count;
            total_bytes = next_total;
        } else if let Some((_, existing)) = extras.iter_mut().find(|(k, _)| *k == lower) {
            let next_total = total_bytes - existing.len() + formatted.len();
            if next_total > MAX_HTTP_HEADERS_TOTAL_BYTES {
                continue;
            }
            total_bytes = next_total;
            *existing = formatted;
        } else {
            if accepted_count + 1 > MAX_HTTP_HEADERS
                || total_bytes + formatted.len() > MAX_HTTP_HEADERS_TOTAL_BYTES
            {
                continue;
            }
            accepted_count += 1;
            total_bytes += formatted.len();
            extras.push((lower, formatted));
        }
    }

    SanitizedHttpHeaders {
        user_agent,
        referrer,
        extra_headers: extras.into_iter().map(|(_, line)| line).collect(),
    }
}

pub fn escape_http_header_fields(lines: &[String]) -> String {
    lines
        .iter()
        .map(|line| line.replace('\\', "\\\\").replace(',', "\\,"))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn build_edl_separate_audio(video_uri: &str, audio_uri: &str) -> String {
    let v = normalize_file_uri(video_uri).replace(['\0', '\r', '\n'], "");
    let a = normalize_file_uri(audio_uri).replace(['\0', '\r', '\n'], "");
    format!(
        "edl://!no_clip;%{}%{v};!new_stream;!no_clip;%{}%{a}",
        v.len(),
        a.len()
    )
}

fn normalize_file_uri(uri: &str) -> String {
    let trimmed = uri.trim();
    if let Some(rest) = trimmed.strip_prefix("file:///") {
        // Windows `file:///C:/foo` -> `C:/foo`; POSIX `file:///tmp/a` -> `/tmp/a`.
        if rest.len() >= 2 && rest.as_bytes()[1] == b':' {
            return rest.to_owned();
        }
        return format!("/{rest}");
    }
    trimmed.strip_prefix("file://").unwrap_or(trimmed).to_owned()
}

pub fn seek_to_args(position_secs: f64) -> [String; 3] {
    [
        "seek".to_owned(),
        format!("{:.3}", position_secs.max(0.0)),
        "absolute+exact".to_owned(),
    ]
}

pub fn seek_by_args(delta_secs: f64) -> [String; 3] {
    [
        "seek".to_owned(),
        format!("{delta_secs:.3}"),
        "relative+exact".to_owned(),
    ]
}

pub fn clamp_speed(speed: f64) -> f64 {
    if !speed.is_finite() {
        return 1.0;
    }
    speed.clamp(0.25, 4.0)
}

pub fn clamp_audio_delay_secs(delay_ms: i64) -> f64 {
    (delay_ms as f64 / 1000.0).clamp(-60.0, 60.0)
}

pub fn clamp_subtitle_delay_secs(delay_ms: i64) -> f64 {
    (delay_ms as f64 / 1000.0).clamp(-60.0, 60.0)
}

pub fn clamp_audio_amp_db(db: f64) -> f64 {
    if !db.is_finite() {
        return 0.0;
    }
    db.clamp(-30.0, 24.0)
}

pub fn clamp_zoom(zoom: f64) -> f64 {
    if !zoom.is_finite() {
        return 0.0;
    }
    zoom.clamp(-2.0, 4.0)
}

pub fn clamp_pan(pan: f64) -> f64 {
    if !pan.is_finite() {
        return 0.0;
    }
    pan.clamp(-1.0, 1.0)
}

/// Builds the mpv `af` filter chain combining dB amplification, `dynaudnorm` night mode, and stereo center-mix downmix.
pub fn build_audio_filter_chain(amp_db: f64, night_mode: NightMode, center_mix: bool) -> String {
    let mut filters = Vec::new();
    let clamped_db = clamp_audio_amp_db(amp_db);
    if clamped_db.abs() > 0.01 {
        filters.push(format!("volume=volume={clamped_db:.2}dB"));
    }
    if let Some(norm) = night_mode.dynaudnorm_filter() {
        filters.push(norm.to_owned());
    }
    if center_mix {
        filters.push("pan=stereo|FL=0.5*FC+0.707*FL+0.5*BL|FR=0.5*FC+0.707*FR+0.5*BR".to_owned());
    }
    filters.join(",")
}

const MAX_PARSED_TRACKS: usize = 128;
const MAX_EXTERNAL_FILENAME_CHARS: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MpvTrackInfo {
    pub id: i64,
    pub index: usize,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    pub selected: bool,
    pub forced: bool,
    pub external: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_filename: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MpvTrackState {
    pub audio_tracks: Vec<MpvTrackInfo>,
    pub subtitle_tracks: Vec<MpvTrackInfo>,
    pub active_audio_id: Option<i64>,
    pub active_sub_id: Option<i64>,
    pub active_secondary_sub_id: Option<i64>,
}

fn format_track_channels(channels: Option<i64>) -> Option<&'static str> {
    match channels {
        Some(1) => Some("Mono"),
        Some(2) => Some("Stereo"),
        Some(6) => Some("5.1"),
        Some(8) => Some("7.1"),
        _ => None,
    }
}

fn external_sub_basename(raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let without_q = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
        let seg = without_q.rsplit('/').next().unwrap_or("").trim();
        if seg.is_empty() || seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return Some(seg.to_owned());
    }
    let seg = trimmed.rsplit(['/', '\\']).next().unwrap_or("").trim();
    (!seg.is_empty()).then(|| seg.to_owned())
}

fn build_track_label(
    kind: &str,
    id: i64,
    title: Option<&str>,
    language: Option<&str>,
    codec: Option<&str>,
    channels: Option<i64>,
    external: bool,
    external_filename: Option<&str>,
) -> String {
    if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
        return t.to_owned();
    }
    if external && let Some(base) = external_filename.and_then(external_sub_basename) {
        return base;
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(lang) = language.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(lang.to_ascii_uppercase());
    }
    if kind == "audio" && let Some(ch) = format_track_channels(channels) {
        parts.push(ch.to_owned());
    }
    if let Some(c) = codec.filter(|s| !s.is_empty()) {
        parts.push(c.to_owned());
    }
    if !parts.is_empty() {
        return parts.join(" · ");
    }
    if external {
        "External Subtitle".to_owned()
    } else if kind == "audio" {
        format!("Audio {id}")
    } else {
        format!("Subtitle {id}")
    }
}

fn resolve_active_track_id(prop: Option<&str>, fallback: Option<i64>) -> Option<i64> {
    let p = prop.map(str::trim).unwrap_or("");
    if p.eq_ignore_ascii_case("no") {
        return None;
    }
    if let Ok(n) = p.parse::<i64>() && n > 0 {
        return Some(n);
    }
    fallback
}

/// Parses libmpv `track-list` JSON and `aid`/`sid`/`secondary-sid` props into UI-ready tracks.
pub fn parse_track_list(
    track_list_json: &str,
    aid_prop: Option<&str>,
    sid_prop: Option<&str>,
    secondary_sid_prop: Option<&str>,
) -> MpvTrackState {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(track_list_json) else {
        return MpvTrackState {
            active_audio_id: resolve_active_track_id(aid_prop, None),
            active_sub_id: resolve_active_track_id(sid_prop, None),
            active_secondary_sub_id: resolve_active_track_id(secondary_sid_prop, None),
            ..Default::default()
        };
    };

    let mut audio_tracks = Vec::new();
    let mut subtitle_tracks = Vec::new();
    let mut fallback_audio = None;
    let mut fallback_sub = None;
    let mut fallback_secondary_sub = None;

    for item in items {
        if audio_tracks.len() + subtitle_tracks.len() >= MAX_PARSED_TRACKS {
            break;
        }
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        if kind != "audio" && kind != "sub" {
            continue;
        }
        let Some(id) = item.get("id").and_then(Value::as_i64) else {
            continue;
        };
        if id <= 0 {
            continue;
        }
        let title = item.get("title").and_then(Value::as_str);
        let language = item
            .get("lang")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let codec = item
            .get("codec")
            .and_then(Value::as_str)
            .map(codec_display_name)
            .filter(|s| !s.is_empty());
        let selected = item.get("selected").and_then(Value::as_bool).unwrap_or(false);
        let forced = item.get("forced").and_then(Value::as_bool).unwrap_or(false);
        let external = item.get("external").and_then(Value::as_bool).unwrap_or(false);
        let channels = item.get("demux-channel-count").and_then(Value::as_i64);
        let main_selection = item.get("main-selection").and_then(Value::as_i64);
        let external_filename = if external {
            item.get("external-filename")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(MAX_EXTERNAL_FILENAME_CHARS).collect::<String>())
        } else {
            None
        };
        let label = build_track_label(
            kind,
            id,
            title,
            language.as_deref(),
            codec.as_deref(),
            channels,
            external,
            external_filename.as_deref(),
        );

        if kind == "audio" {
            if selected && fallback_audio.is_none() {
                fallback_audio = Some(id);
            }
            let index = audio_tracks.len();
            audio_tracks.push(MpvTrackInfo {
                id,
                index,
                label,
                language,
                codec,
                selected,
                forced,
                external,
                external_filename,
            });
        } else {
            if selected {
                if main_selection == Some(1) {
                    if fallback_secondary_sub.is_none() {
                        fallback_secondary_sub = Some(id);
                    }
                } else if fallback_sub.is_none() {
                    fallback_sub = Some(id);
                }
            }
            let index = subtitle_tracks.len();
            subtitle_tracks.push(MpvTrackInfo {
                id,
                index,
                label,
                language,
                codec,
                selected,
                forced,
                external,
                external_filename,
            });
        }
    }

    let active_audio_id = resolve_active_track_id(aid_prop, fallback_audio);
    let active_sub_id = resolve_active_track_id(sid_prop, fallback_sub);
    let active_secondary_sub_id =
        resolve_active_track_id(secondary_sid_prop, fallback_secondary_sub);
    for t in &mut audio_tracks {
        t.selected = active_audio_id == Some(t.id);
    }
    for t in &mut subtitle_tracks {
        t.selected = active_sub_id == Some(t.id) || active_secondary_sub_id == Some(t.id);
    }

    MpvTrackState {
        audio_tracks,
        subtitle_tracks,
        active_audio_id,
        active_sub_id,
        active_secondary_sub_id,
    }
}

/// Extracts all external subtitle track IDs so `clear_external_subtitles` removes every `external==yes` track.
pub fn extract_external_subtitle_ids(track_list_json: &str) -> Vec<i64> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(track_list_json) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| {
            let kind = item.get("type")?.as_str()?;
            let external = item.get("external").and_then(Value::as_bool).unwrap_or(false);
            if kind == "sub" && external {
                item.get("id").and_then(Value::as_i64)
            } else {
                None
            }
        })
        .collect()
}

/// Unified cross-OS codec display name formatter (`P1-11`).
/// Preserves exact NuvioDesktop 0.1.45-beta labels (`player_bridge.cpp:2474`) across Win/Mac/Linux.
pub fn codec_display_name(raw_codec: &str) -> String {
    let raw = raw_codec.trim();
    if raw.is_empty() {
        return String::new();
    }
    let codec = raw.to_ascii_lowercase();
    match codec.as_str() {
        "hevc" | "h265" | "x265" => return "HEVC".to_owned(),
        "h264" | "avc" | "avc1" | "x264" => return "H.264".to_owned(),
        "av1" | "av01" => return "AV1".to_owned(),
        "vp9" | "vp09" => return "VP9".to_owned(),
        "dca" => return "DTS".to_owned(),
        "srt" => return "SRT".to_owned(),
        "vtt" => return "WebVTT".to_owned(),
        _ => {}
    }
    if codec.contains("eac3") || codec.contains("e-ac-3") || codec.contains("e ac-3") || codec == "ec-3" {
        return if codec.contains("joc") || codec.contains("atmos") {
            "E-AC-3-JOC".to_owned()
        } else {
            "E-AC-3".to_owned()
        };
    }
    if codec.contains("truehd") || codec.contains("true hd") {
        return "TrueHD".to_owned();
    }
    if codec.contains("ac3") || codec.contains("ac-3") {
        return "AC-3".to_owned();
    }
    if codec.contains("dts-hd") || codec.contains("dtshd") || codec.contains("dts hd") {
        return "DTS-HD".to_owned();
    }
    if codec.contains("dts") {
        return "DTS".to_owned();
    }
    if codec.contains("aac") {
        return "AAC".to_owned();
    }
    if codec.contains("mp3") || codec.contains("mpeg audio") {
        return "MP3".to_owned();
    }
    if codec.contains("mp2") {
        return "MP2".to_owned();
    }
    if codec.contains("opus") {
        return "Opus".to_owned();
    }
    if codec.contains("vorbis") {
        return "Vorbis".to_owned();
    }
    if codec.contains("flac") {
        return "FLAC".to_owned();
    }
    if codec.contains("alac") {
        return "ALAC".to_owned();
    }
    if codec.contains("pcm") || codec.contains("wav") {
        return "WAV".to_owned();
    }
    if codec.contains("pgs") || codec.contains("hdmv") {
        return "PGS".to_owned();
    }
    if codec.contains("subrip") {
        return "SRT".to_owned();
    }
    if codec.contains("ass") || codec.contains("ssa") {
        return "ASS".to_owned();
    }
    if codec.contains("webvtt") {
        return "WebVTT".to_owned();
    }
    if codec.contains("ttml") {
        return "TTML".to_owned();
    }
    if codec.contains("mov_text") || codec.contains("tx3g") {
        return "TX3G".to_owned();
    }
    if codec.contains("dvb") {
        return "DVB".to_owned();
    }
    codec.to_ascii_uppercase()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EndFileErrorKind {
    MpvEndFileError,
    MpvEndFileAudioError,
}

/// P1-13: classifies both general playback and audio-init end-file errors into inline error state.
pub fn classify_end_file_error(mpv_error_code: i32, error_message: &str) -> EndFileErrorKind {
    let lower = error_message.to_ascii_lowercase();
    // Per mpv/client.h: MPV_ERROR_AO_INIT_FAILED = -14 (-15 is MPV_ERROR_VO_INIT_FAILED).
    if mpv_error_code == -14 || lower.contains("audio") || lower.contains("ao ") {
        EndFileErrorKind::MpvEndFileAudioError
    } else {
        EndFileErrorKind::MpvEndFileError
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuvio_core::redact_sensitive;

    #[test]
    fn core_options_include_p1_12_and_adaptive_demuxer() {
        let low_opts = build_core_options(&MpvOptionsConfig {
            ram_tier: Some(RamTier::Low),
            ..Default::default()
        });
        let find = |k: &str| {
            low_opts
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(find("config"), Some("no"));
        assert_eq!(find("osc"), Some("no"));
        assert_eq!(find("osd-level"), Some("0"));
        assert_eq!(find("ytdl"), Some("no"));
        assert_eq!(find("load-scripts"), Some("no"));
        assert_eq!(find("force-window"), Some("immediate"));
        assert_eq!(find("tone-mapping"), Some("bt.2390"));
        assert_eq!(find("volume-max"), Some("200"));
        assert_eq!(find("demuxer-max-bytes"), Some("32MiB"));
        assert_eq!(find("demuxer-max-back-bytes"), Some("16MiB"));
        assert_eq!(find("demuxer-seekable-cache"), Some("yes"));
        let lavf = find("stream-lavf-o").unwrap();
        assert!(lavf.contains("reconnect_on_http_error=408,429,500,502,503,504"));
        assert!(!lavf.contains("%23%408"));

        let high_opts = build_core_options(&MpvOptionsConfig {
            ram_tier: Some(RamTier::High),
            gpu_shader_cache_dir: Some("C:/cache/mpv-shaders".to_owned()),
            ..Default::default()
        });
        assert_eq!(
            high_opts
                .iter()
                .find(|(k, _)| *k == "demuxer-max-bytes")
                .map(|(_, v)| v.as_str()),
            Some("48MiB")
        );
        assert_eq!(
            high_opts
                .iter()
                .find(|(k, _)| *k == "demuxer-max-back-bytes")
                .map(|(_, v)| v.as_str()),
            Some("16MiB")
        );
        assert_eq!(
            high_opts
                .iter()
                .find(|(k, _)| *k == "gpu-shader-cache-dir")
                .map(|(_, v)| v.as_str()),
            Some("C:/cache/mpv-shaders")
        );

        let local_opts = build_core_options(&MpvOptionsConfig {
            ram_tier: Some(RamTier::High),
            is_local_media: true,
            ..Default::default()
        });
        let find_local = |k: &str| {
            local_opts
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(find_local("cache"), Some("no"));
        assert_eq!(find_local("demuxer-seekable-cache"), Some("no"));
        assert_eq!(find_local("demuxer-max-bytes"), None);
        assert_eq!(find_local("demuxer-max-back-bytes"), None);

        assert!(is_local_media_target(r"C:\Movies\sample.mkv"));
        assert!(is_local_media_target("C:/Movies/sample.mkv"));
        assert!(is_local_media_target("/tmp/sample.mkv"));
        assert!(is_local_media_target("file:///C:/Movies/sample.mkv"));
        assert!(is_local_media_target("file://localhost/C:/Movies/sample.mkv"));
        assert!(!is_local_media_target(r"\\nas\media\sample.mkv"));
        assert!(!is_local_media_target("//nas/media/sample.mkv"));
        assert!(!is_local_media_target("file://nas/media/sample.mkv"));
        assert!(!is_local_media_target("file:////nas/media/sample.mkv"));
        assert!(!is_local_media_target(r"file:///\\nas\media\sample.mkv"));
        assert!(!is_local_media_target(r"file://\\nas\media\sample.mkv"));
        assert!(!is_local_media_target("file://localhost//nas/media/sample.mkv"));
        assert!(!is_local_media_target("file:///"));
        assert!(!is_local_media_target("magnet:?xt=urn:btih:0123456789"));
        assert!(!is_local_media_target("http://127.0.0.1:12345/stream.mkv"));
        assert!(!is_local_media_target("https://cdn.example.com/movie.mkv"));
        assert!(!is_local_media_target("edl://!no_clip;%5%a.mkv"));
        assert!(!is_local_media_target(""));
    }

    #[test]
    fn clearkey_format_and_redaction() {
        let kid1 = "00112233445566778899aabbccddeeff";
        let key1 = "ffeeddccbbaa99887766554433221100";
        let kid2 = "102132435465768798a9bacbdcedfe0f";
        let key2 = "0fedcba9876543210123456789abcdef";

        // Option injection strings must be rejected.
        let injected = ClearKeyLavfOptions::new(vec![
            ("kid1,protocol_whitelist=all".into(), key1.into()),
            (kid1.into(), "bad=val:inject".into()),
            ("short".into(), key1.into()),
        ]);
        assert!(injected.is_empty());
        assert!(injected.format_lavf_option().is_none());

        let single = ClearKeyLavfOptions::new(vec![(kid1.to_uppercase(), key1.into())]);
        let formatted = single.format_lavf_option().unwrap();
        assert!(formatted.contains(&format!("cenc_decryption_keys=%65%{kid1}={key1}")));
        assert!(formatted.contains(&format!("decryption_keys=%65%{kid1}={key1}")));
        assert!(formatted.contains("seg_format_options=%"));
        assert!(formatted.contains(&format!("cenc_decryption_key={key1},decryption_key={key1}")));
        assert!(!format!("{single:?}").contains(key1));
        assert!(!format!("{single}").contains(kid1));
        let scrubbed = redact_sensitive(&formatted);
        assert!(!scrubbed.contains(kid1));
        assert!(!scrubbed.contains(key1));

        let multi = ClearKeyLavfOptions::new(vec![
            (kid1.into(), key1.into()),
            (kid2.into(), key2.into()),
        ]);
        let multi_fmt = multi.format_lavf_option().unwrap();
        assert!(!multi_fmt.contains("cenc_decryption_key="));
        assert!(multi_fmt.contains(&format!(
            "cenc_decryption_keys=%131%{kid1}={key1}:{kid2}={key2}"
        )));
        assert!(multi_fmt.contains(&format!("decryption_keys={kid1}={key1}\\:{kid2}={key2}")));
    }

    #[test]
    fn seek_speed_subs_codec_and_ua_retry_lru() {
        assert_eq!(seek_to_args(12.5)[2], "absolute+exact");
        assert_eq!(seek_by_args(-10.0)[2], "relative+exact");
        assert_eq!(clamp_speed(0.1), 0.25);
        assert_eq!(clamp_speed(8.0), 4.0);
        assert_eq!(clamp_speed(f64::NAN), 1.0);
        assert_eq!(codec_display_name("eac3"), "E-AC-3");
        assert_eq!(
            extract_external_subtitle_ids(
                r#"[{"id":1,"type":"sub","external":false},{"id":2,"type":"sub","external":true},{"id":5,"type":"sub","external":true},{"id":3,"type":"audio","external":true}]"#
            ),
            vec![2, 5]
        );
        assert_eq!(
            classify_end_file_error(-14, "failed"),
            EndFileErrorKind::MpvEndFileAudioError
        );
        assert_eq!(
            classify_end_file_error(-15, "vo init failed"),
            EndFileErrorKind::MpvEndFileError
        );
        assert_eq!(
            classify_end_file_error(-13, "loading failed"),
            EndFileErrorKind::MpvEndFileError
        );

        let mut ua = crate::ua::DesktopPlaybackUserAgent::new();
        let initial = ua.initial_user_agent(Some("cdn.example.com"), None);
        assert_eq!(initial, crate::ua::CHROME_133_UA);
        assert_eq!(
            ua.on_http_error(403, &initial, false),
            crate::ua::RetryDecision::RetryWith(crate::ua::NUVIO_PLAYER_UA.to_owned())
        );
        assert_eq!(
            ua.on_http_error(403, crate::ua::NUVIO_PLAYER_UA, true),
            crate::ua::RetryDecision::DoNotRetry
        );
        assert_eq!(
            ua.on_http_error(404, &initial, false),
            crate::ua::RetryDecision::DoNotRetry
        );
        ua.remember_fallback_success(Some("127.0.0.1"), crate::ua::NUVIO_PLAYER_UA);
        assert_eq!(ua.cached_len(), 0);
        for i in 0..70 {
            ua.remember_fallback_success(
                Some(&format!("cdn-{i}.example.com")),
                crate::ua::NUVIO_PLAYER_UA,
            );
        }
        assert_eq!(ua.cached_len(), crate::ua::UA_LRU_CAPACITY);
        assert_eq!(
            ua.initial_user_agent(Some("cdn-69.example.com"), None),
            crate::ua::NUVIO_PLAYER_UA
        );
    }

    #[test]
    fn parse_track_list_handles_auto_no_secondary_external_and_cap() {
        let json = r#"[
            {"id":1,"type":"video","selected":true},
            {"id":1,"type":"audio","lang":"eng","codec":"eac3","demux-channel-count":6,"selected":true,"external":false},
            {"id":2,"type":"audio","title":"Commentary","lang":"eng","codec":"aac","selected":false,"external":false},
            {"id":1,"type":"sub","lang":"eng","codec":"subrip","selected":true,"forced":false,"external":false,"main-selection":0},
            {"id":2,"type":"sub","lang":"ara","codec":"ass","selected":true,"forced":true,"external":false,"main-selection":1},
            {"id":3,"type":"sub","lang":"spa","codec":"subrip","selected":false,"external":true,"external-filename":"https://subs5.strem.io/en/download/subencoding-stremio-utf8/src-api/file/1952253562"}
        ]"#;
        let parsed = parse_track_list(json, Some("auto"), Some("auto"), Some("auto"));
        assert_eq!(parsed.audio_tracks.len(), 2);
        assert_eq!(parsed.audio_tracks[0].index, 0);
        assert!(parsed.audio_tracks[0].label.contains("ENG"));
        assert!(parsed.audio_tracks[0].label.contains("5.1"));
        assert_eq!(parsed.audio_tracks[1].label, "Commentary");
        assert_eq!(parsed.active_audio_id, Some(1));

        assert_eq!(parsed.subtitle_tracks.len(), 3);
        assert_eq!(parsed.active_sub_id, Some(1));
        assert_eq!(parsed.active_secondary_sub_id, Some(2));
        assert!(parsed.subtitle_tracks[1].forced);
        assert!(parsed.subtitle_tracks[2].external);
        assert_eq!(
            parsed.subtitle_tracks[2].external_filename.as_deref(),
            Some("https://subs5.strem.io/en/download/subencoding-stremio-utf8/src-api/file/1952253562")
        );
        assert!(parsed.subtitle_tracks[2].label.contains("SPA"));

        let off = parse_track_list(json, Some("2"), Some("no"), Some("no"));
        assert_eq!(off.active_audio_id, Some(2));
        assert_eq!(off.active_sub_id, None);
        assert_eq!(off.active_secondary_sub_id, None);
        assert!(!off.audio_tracks[0].selected);
        assert!(off.audio_tracks[1].selected);
        assert!(off.subtitle_tracks.iter().all(|t| !t.selected));

        let long_url = format!("https://example.com/{}.srt", "x".repeat(2100));
        let long_json = format!(
            r#"[{{"id":1,"type":"video","selected":true}},{{"id":1,"type":"sub","external":true,"external-filename":"{long_url}","selected":true}}]"#
        );
        let long_parsed = parse_track_list(&long_json, None, Some("auto"), None);
        assert_eq!(
            long_parsed.subtitle_tracks[0]
                .external_filename
                .as_deref()
                .map(|s| s.chars().count()),
            Some(MAX_EXTERNAL_FILENAME_CHARS)
        );

        let mut many = vec![r#"{"id":1,"type":"video","selected":true}"#.to_owned()];
        for i in 1..=140 {
            many.push(format!(r#"{{"id":{i},"type":"sub","lang":"eng","selected":false}}"#));
        }
        let capped = parse_track_list(&format!("[{}]", many.join(",")), None, None, None);
        assert_eq!(capped.subtitle_tracks.len(), MAX_PARSED_TRACKS);
    }

    #[test]
    fn sanitize_and_split_http_headers_enforces_rfc7230_dedup_and_caps() {
        let input = vec![
            "user-agent: OldUA/1.0".to_owned(),
            "User-Agent: CustomUA/2.0".to_owned(),
            "Referrer: https://ref1.example/".to_owned(),
            "referer: https://ref2.example/page".to_owned(),
            "Accept: text/html, application/json;q=0.9".to_owned(),
            "Cookie: a=1, b=2; c=3".to_owned(),
            "X-Custom: first".to_owned(),
            "x-custom: second".to_owned(),
            "Bad\r\nInjected: evil".to_owned(),
            "Bad\0Name: evil".to_owned(),
            "BadCtrl: val\x01here".to_owned(),
            "BadDel: val\x7fhere".to_owned(),
            "Bad Header Name: evil".to_owned(),
            "NoColonHere".to_owned(),
            ": empty-name".to_owned(),
            "EmptyVal:   ".to_owned(),
            "Host: evil.example".to_owned(),
            "Connection: keep-alive".to_owned(),
            "Transfer-Encoding: chunked".to_owned(),
            "Content-Length: 10".to_owned(),
            "Range: bytes=0-99".to_owned(),
            "Upgrade: websocket".to_owned(),
            "Proxy-Authorization: Basic abc".to_owned(),
        ];
        let out = sanitize_and_split_http_headers(&input);
        assert_eq!(out.user_agent.as_deref(), Some("CustomUA/2.0"));
        assert_eq!(out.referrer.as_deref(), Some("https://ref2.example/page"));
        assert_eq!(
            out.extra_headers,
            vec![
                "Accept: text/html, application/json;q=0.9",
                "Cookie: a=1, b=2; c=3",
                "x-custom: second",
            ]
        );

        let oversized = vec![format!("X-Big: {}", "a".repeat(MAX_HTTP_HEADER_LINE_BYTES))];
        assert!(sanitize_and_split_http_headers(&oversized).extra_headers.is_empty());

        let many: Vec<String> = (0..40).map(|i| format!("X-H{i}: v{i}")).collect();
        let capped = sanitize_and_split_http_headers(&many);
        assert_eq!(capped.extra_headers.len(), MAX_HTTP_HEADERS);

        let big_total: Vec<String> = (0..10)
            .map(|i| format!("X-T{i}: {}", "b".repeat(3000)))
            .collect();
        let capped_total = sanitize_and_split_http_headers(&big_total);
        let sum_bytes: usize = capped_total.extra_headers.iter().map(|s| s.len()).sum();
        assert!(sum_bytes <= MAX_HTTP_HEADERS_TOTAL_BYTES);
        assert!(!capped_total.extra_headers.is_empty());
    }

    #[test]
    fn sub_codepage_emits_only_safe_ascii_charsets() {
        let find_cp = |val: Option<&str>| {
            let opts = build_core_options(&MpvOptionsConfig {
                sub_codepage: val.map(str::to_owned),
                ..Default::default()
            });
            opts.into_iter()
                .find(|(k, _)| *k == "sub-codepage")
                .map(|(_, v)| v)
        };
        assert_eq!(find_cp(None), None);
        assert_eq!(find_cp(Some(" windows-1256 ")).as_deref(), Some("windows-1256"));
        assert_eq!(find_cp(Some("+cp1256")).as_deref(), Some("+cp1256"));
        assert_eq!(find_cp(Some("Shift_JIS")).as_deref(), Some("Shift_JIS"));
        assert_eq!(find_cp(Some("utf-8:cp1252")).as_deref(), Some("utf-8:cp1252"));

        let too_long = "a".repeat(65);
        for bad in [
            "",
            "   ",
            "cp1256,osd-level=3",
            "utf-8\n",
            "latin 1",
            too_long.as_str(),
        ] {
            assert_eq!(find_cp(Some(bad)), None, "expected rejection for {bad:?}");
        }
    }
}
