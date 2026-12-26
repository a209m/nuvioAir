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
    pub gpu_shader_cache_dir: Option<String>,
    pub audio_device: Option<String>,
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
        ("demuxer-max-bytes", format!("{}MiB", demuxer.max_bytes_mib)),
        (
            "demuxer-max-back-bytes",
            format!("{}MiB", demuxer.max_back_bytes_mib),
        ),
        ("demuxer-seekable-cache", "yes".to_owned()),
        ("stream-lavf-o", STREAM_LAVF_O.to_owned()),
        ("audio-channels", "auto".to_owned()),
        ("volume-max", "200".to_owned()),
    ];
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
        assert_eq!(find("force-window"), Some("immediate"));
        assert_eq!(find("tone-mapping"), Some("bt.2390"));
        assert_eq!(find("volume-max"), Some("200"));
        assert_eq!(find("demuxer-max-bytes"), Some("64MiB"));
        assert_eq!(find("demuxer-max-back-bytes"), Some("32MiB"));
        let lavf = find("stream-lavf-o").unwrap();
        assert!(lavf.contains("reconnect_on_http_error=408,429,500,502,503,504"));
        assert!(!lavf.contains("%23%408"));

        let high_opts = build_core_options(&MpvOptionsConfig {
            ram_tier: Some(RamTier::High),
            ..Default::default()
        });
        assert_eq!(
            high_opts
                .iter()
                .find(|(k, _)| *k == "demuxer-max-bytes")
                .map(|(_, v)| v.as_str()),
            Some("150MiB")
        );
        assert_eq!(
            high_opts
                .iter()
                .find(|(k, _)| *k == "demuxer-max-back-bytes")
                .map(|(_, v)| v.as_str()),
            Some("50MiB")
        );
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
}
