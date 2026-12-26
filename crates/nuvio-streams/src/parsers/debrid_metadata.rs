//! Debrid release metadata parser (`DebridStreamMetadata.kt` / `DebridStreamPresentation.kt`).
//! Uses decimal **GB** (`1_000_000_000` bytes) and title-stripping language detection.
//! Kept intentionally distinct from `StreamReleaseParser` (which uses binary GiB `1_073_741_824`).

use std::sync::LazyLock;

use regex::Regex;

use crate::models::StreamItem;
use crate::preferences::{
    DECIMAL_GB_BYTES, DebridStreamAudioChannel, DebridStreamAudioTag, DebridStreamEncode,
    DebridStreamLanguage, DebridStreamPreferences, DebridStreamQuality, DebridStreamResolution,
    DebridStreamVisualTag,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebridStreamFacts {
    pub resolution: DebridStreamResolution,
    pub quality: DebridStreamQuality,
    pub visual_tags: Vec<DebridStreamVisualTag>,
    pub audio_tags: Vec<DebridStreamAudioTag>,
    pub audio_channels: Vec<DebridStreamAudioChannel>,
    pub encode: DebridStreamEncode,
    pub languages: Vec<DebridStreamLanguage>,
    pub release_group: String,
    pub seeders: Option<u32>,
    pub size: Option<u64>,
    pub resolution_rank: usize,
    pub quality_rank: usize,
    pub visual_rank: usize,
    pub audio_rank: usize,
    pub channel_rank: usize,
    pub encode_rank: usize,
    pub language_rank: usize,
}

impl DebridStreamFacts {
    /// Size expressed in decimal **GB** (`1e9` bytes), matching `DebridStreamPresentation.kt`.
    pub fn size_decimal_gb(&self) -> Option<f64> {
        self.size.map(|b| b as f64 / DECIMAL_GB_BYTES as f64)
    }
}

static DOLBY_VISION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^a-z0-9])(dv|dovi|dolby[ ._-]?vision)(?:[^a-z0-9]|$)").unwrap());
static HDR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^a-z0-9])(hdr|hdr10|hdr10plus|hdr10\+|hlg)(?:[^a-z0-9]|$)").unwrap());
static RELEASE_GROUP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)-([a-z0-9][a-z0-9._]{1,24})(?:$|\.)").unwrap());
static NON_ALNUM_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]").unwrap());
static NON_ALNUM_PLUS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9+]").unwrap());
static NON_ALNUM_RUN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());
static SEEDERS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:👤|seed(?:er)?s?[:\s]+)([0-9]{1,6})").unwrap());

static RESOLUTION_TOKENS: LazyLock<Vec<(Regex, DebridStreamResolution)>> = LazyLock::new(|| {
    vec![
        (res_regex(&["2160p?", "4k", "uhd"]), DebridStreamResolution::P2160),
        (res_regex(&["1440p?", "2k"]), DebridStreamResolution::P1440),
        (res_regex(&["1080p?", "fhd"]), DebridStreamResolution::P1080),
        (res_regex(&["720p?", "hd"]), DebridStreamResolution::P720),
        (res_regex(&["576p?"]), DebridStreamResolution::P576),
        (res_regex(&["480p?", "sd"]), DebridStreamResolution::P480),
        (res_regex(&["360p?"]), DebridStreamResolution::P360),
    ]
});

/// Words release names use for each language besides its code.
/// Short words common in titles (`"por"`, `"chi"`, `"fra"`) are intentionally omitted.
fn language_aliases(lang: DebridStreamLanguage) -> &'static [&'static str] {
    match lang {
        DebridStreamLanguage::En => &["eng", "english"],
        DebridStreamLanguage::Hi => &["hin", "hindi"],
        DebridStreamLanguage::It => &["ita", "italian", "italiano"],
        DebridStreamLanguage::Es => &["spa", "esp", "spanish", "espanol", "castellano"],
        DebridStreamLanguage::Fr => &["fre", "french", "truefrench"],
        DebridStreamLanguage::De => &["ger", "deu", "german", "deutsch"],
        DebridStreamLanguage::Pt => &["portuguese", "portugues"],
        DebridStreamLanguage::Pl => &["pol", "polish"],
        DebridStreamLanguage::Cs => &["cze", "czech"],
        DebridStreamLanguage::La => &["latino"],
        DebridStreamLanguage::Ja => &["jpn", "japanese"],
        DebridStreamLanguage::Ko => &["kor", "korean"],
        DebridStreamLanguage::Zh => &["chinese"],
        DebridStreamLanguage::Multi => &[],
        DebridStreamLanguage::Unknown => &[],
    }
}

static LANGUAGE_REGEXES: LazyLock<Vec<(DebridStreamLanguage, Regex)>> = LazyLock::new(|| {
    DebridStreamLanguage::ALL
        .iter()
        .copied()
        .map(|lang| {
            let mut terms = vec![regex::escape(lang.code())];
            for alias in language_aliases(lang) {
                terms.push(regex::escape(alias));
            }
            let pattern = format!(r"(?:^|[^a-z0-9])(?:{})(?:[^a-z0-9]|$)", terms.join("|"));
            (lang, Regex::new(&pattern).unwrap())
        })
        .collect()
});

pub struct DebridStreamMetadata;

impl DebridStreamMetadata {
    pub const BYTES_PER_GB: u64 = DECIMAL_GB_BYTES;

    pub fn facts(stream: &StreamItem, preferences: &DebridStreamPreferences) -> DebridStreamFacts {
        let parsed = stream
            .client_resolve
            .as_ref()
            .and_then(|r| r.stream.as_ref())
            .and_then(|s| s.raw.as_ref())
            .and_then(|raw| raw.parsed.as_ref());

        let search_text = stream_search_text(stream);
        let resolution = stream_resolution(
            parsed.and_then(|p| p.resolution.as_deref()),
            parsed.and_then(|p| p.quality.as_deref()),
            &search_text,
        );
        let quality = stream_quality(parsed.and_then(|p| p.quality.as_deref()), &search_text);
        let visual_tags = stream_visual_tags(
            parsed.map(|p| p.hdr.as_slice()).unwrap_or(&[]),
            &search_text,
        );
        let audio_tags = stream_audio_tags(
            parsed.map(|p| p.audio.as_slice()).unwrap_or(&[]),
            &search_text,
        );
        let audio_channels = stream_audio_channels(
            parsed.map(|p| p.channels.as_slice()).unwrap_or(&[]),
            &search_text,
        );
        let encode = stream_encode(parsed.and_then(|p| p.codec.as_deref()), &search_text);

        let parsed_langs: Vec<DebridStreamLanguage> = parsed
            .map(|p| {
                p.languages
                    .iter()
                    .filter_map(|l| language_for(l))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let languages = if !parsed_langs.is_empty() {
            parsed_langs
        } else {
            let lang_text = language_search_text(stream);
            LANGUAGE_REGEXES
                .iter()
                .filter(|(_, re)| re.is_match(&lang_text))
                .map(|(lang, _)| *lang)
                .collect()
        };

        let release_group = parsed
            .and_then(|p| p.group.as_deref())
            .filter(|g| !g.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| release_group_from_text(&search_text));

        let seeders = SEEDERS_RE
            .captures(&search_text)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u32>().ok());

        let size = stream_size(stream);
        let language_rank = languages
            .iter()
            .map(|l| rank(*l, &preferences.preferred_languages))
            .min()
            .unwrap_or(usize::MAX);

        DebridStreamFacts {
            resolution,
            quality,
            visual_tags: visual_tags.clone(),
            audio_tags: audio_tags.clone(),
            audio_channels: audio_channels.clone(),
            encode,
            languages,
            release_group,
            seeders,
            size,
            resolution_rank: rank(resolution, &preferences.preferred_resolutions),
            quality_rank: rank(quality, &preferences.preferred_qualities),
            visual_rank: rank_any(&visual_tags, &preferences.preferred_visual_tags),
            audio_rank: rank_any(&audio_tags, &preferences.preferred_audio_tags),
            channel_rank: rank_any(&audio_channels, &preferences.preferred_audio_channels),
            encode_rank: rank(encode, &preferences.preferred_encodes),
            language_rank,
        }
    }

    /// Convenience helper stripping `title` from `raw_text` before detecting languages,
    /// avoiding false positives on titles like *"The French Dispatch"* or *"The German Lesson"*.
    pub fn detect_languages_stripping_title(
        raw_text: &str,
        media_title: Option<&str>,
    ) -> Vec<DebridStreamLanguage> {
        let mut remaining = raw_text.to_ascii_lowercase();
        if let Some(title) = media_title
            && let Some(re) = build_title_regex(title)
        {
            remaining = re.replace(&remaining, " ").into_owned();
        }
        LANGUAGE_REGEXES
            .iter()
            .filter(|(_, re)| re.is_match(&remaining))
            .map(|(lang, _)| *lang)
            .collect()
    }
}

fn res_regex(tokens: &[&str]) -> Regex {
    Regex::new(&format!(r"(?:^|[^a-z0-9])(?:{})(?:[^a-z0-9]|$)", tokens.join("|"))).unwrap()
}

fn has_token(text: &str, token: &str) -> bool {
    let bytes = text.as_bytes();
    let needle = token.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = find_bytes(&bytes[start..], needle) {
        let abs = start + pos;
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_idx = abs + needle.len();
        let right_ok = right_idx == bytes.len() || !bytes[right_idx].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn stream_resolution(
    parsed_res: Option<&str>,
    parsed_quality: Option<&str>,
    search_text: &str,
) -> DebridStreamResolution {
    for val in [parsed_res, parsed_quality, Some(search_text)].into_iter().flatten() {
        let lower = val.to_ascii_lowercase();
        if let Some((_, res)) = RESOLUTION_TOKENS.iter().find(|(re, _)| re.is_match(&lower)) {
            return *res;
        }
    }
    DebridStreamResolution::Unknown
}

fn stream_quality(parsed_quality: Option<&str>, search_text: &str) -> DebridStreamQuality {
    let text = match parsed_quality {
        Some(q) => format!("{} {search_text}", q.to_ascii_lowercase()),
        None => search_text.to_owned(),
    };
    if text.contains("remux") {
        DebridStreamQuality::BluRayRemux
    } else if text.contains("blu-ray")
        || text.contains("bluray")
        || text.contains("bdrip")
        || text.contains("brrip")
    {
        DebridStreamQuality::BluRay
    } else if text.contains("web-dl") || text.contains("webdl") {
        DebridStreamQuality::WebDl
    } else if text.contains("webrip") || text.contains("web-rip") {
        DebridStreamQuality::WebRip
    } else if text.contains("hdrip") {
        DebridStreamQuality::HdRip
    } else if text.contains("hd-rip") || text.contains("hcrip") {
        DebridStreamQuality::HcHdRip
    } else if text.contains("dvdrip") {
        DebridStreamQuality::DvdRip
    } else if text.contains("hdtv") {
        DebridStreamQuality::Hdtv
    } else if has_token(&text, "cam") {
        DebridStreamQuality::Cam
    } else if has_token(&text, "ts") {
        DebridStreamQuality::Ts
    } else if has_token(&text, "tc") {
        DebridStreamQuality::Tc
    } else if has_token(&text, "scr") {
        DebridStreamQuality::Scr
    } else {
        DebridStreamQuality::Unknown
    }
}

fn stream_visual_tags(parsed_hdr: &[String], search_text: &str) -> Vec<DebridStreamVisualTag> {
    let mut joined = parsed_hdr.join(" ").to_ascii_lowercase();
    joined.push(' ');
    joined.push_str(search_text);

    let has_dv = parsed_hdr.iter().any(|t| is_dv_token(t)) || DOLBY_VISION_RE.is_match(search_text);
    let has_hdr = parsed_hdr.iter().any(|t| is_hdr_token(t)) || HDR_RE.is_match(search_text);

    let mut tags = Vec::new();
    if has_dv && has_hdr {
        push_unique(&mut tags, DebridStreamVisualTag::HdrDv);
    }
    if has_dv && !has_hdr {
        push_unique(&mut tags, DebridStreamVisualTag::DvOnly);
    }
    if has_hdr && !has_dv {
        push_unique(&mut tags, DebridStreamVisualTag::HdrOnly);
    }
    if joined.contains("hdr10+") || joined.contains("hdr10plus") {
        push_unique(&mut tags, DebridStreamVisualTag::Hdr10Plus);
    }
    if joined.contains("hdr10") {
        push_unique(&mut tags, DebridStreamVisualTag::Hdr10);
    }
    if has_dv {
        push_unique(&mut tags, DebridStreamVisualTag::Dv);
    }
    if has_hdr {
        push_unique(&mut tags, DebridStreamVisualTag::Hdr);
    }
    if has_token(&joined, "hlg") {
        push_unique(&mut tags, DebridStreamVisualTag::Hlg);
    }
    if joined.contains("10bit") || joined.contains("10 bit") {
        push_unique(&mut tags, DebridStreamVisualTag::TenBit);
    }
    if has_token(&joined, "3d") {
        push_unique(&mut tags, DebridStreamVisualTag::ThreeD);
    }
    if has_token(&joined, "imax") {
        push_unique(&mut tags, DebridStreamVisualTag::Imax);
    }
    if has_token(&joined, "ai") {
        push_unique(&mut tags, DebridStreamVisualTag::Ai);
    }
    if has_token(&joined, "sdr") {
        push_unique(&mut tags, DebridStreamVisualTag::Sdr);
    }
    if joined.contains("h-ou") {
        push_unique(&mut tags, DebridStreamVisualTag::HOu);
    }
    if joined.contains("h-sbs") {
        push_unique(&mut tags, DebridStreamVisualTag::HSbs);
    }
    if tags.is_empty() {
        tags.push(DebridStreamVisualTag::Unknown);
    }
    tags
}

fn stream_audio_tags(parsed_audio: &[String], search_text: &str) -> Vec<DebridStreamAudioTag> {
    let mut text = parsed_audio.join(" ").to_ascii_lowercase();
    text.push(' ');
    text.push_str(search_text);

    let mut tags = Vec::new();
    if has_token(&text, "atmos") {
        push_unique(&mut tags, DebridStreamAudioTag::Atmos);
    }
    if text.contains("dd+") || text.contains("ddp") || text.contains("dolby digital plus") {
        push_unique(&mut tags, DebridStreamAudioTag::DdPlus);
    }
    if has_token(&text, "dd") || text.contains("ac3") || text.contains("dolby digital") {
        push_unique(&mut tags, DebridStreamAudioTag::Dd);
    }
    if text.contains("dts:x") || text.contains("dtsx") {
        push_unique(&mut tags, DebridStreamAudioTag::DtsX);
    }
    if text.contains("dts-hd ma") || text.contains("dtshd ma") {
        push_unique(&mut tags, DebridStreamAudioTag::DtsHdMa);
    }
    if text.contains("dts-hd") || text.contains("dtshd") {
        push_unique(&mut tags, DebridStreamAudioTag::DtsHd);
    }
    if text.contains("dts-es") || text.contains("dtses") {
        push_unique(&mut tags, DebridStreamAudioTag::DtsEs);
    }
    if has_token(&text, "dts") {
        push_unique(&mut tags, DebridStreamAudioTag::Dts);
    }
    if text.contains("truehd") || text.contains("true hd") {
        push_unique(&mut tags, DebridStreamAudioTag::TrueHd);
    }
    if has_token(&text, "opus") {
        push_unique(&mut tags, DebridStreamAudioTag::Opus);
    }
    if has_token(&text, "flac") {
        push_unique(&mut tags, DebridStreamAudioTag::Flac);
    }
    if has_token(&text, "aac") {
        push_unique(&mut tags, DebridStreamAudioTag::Aac);
    }
    if tags.is_empty() {
        tags.push(DebridStreamAudioTag::Unknown);
    }
    tags
}

fn stream_audio_channels(
    parsed_channels: &[String],
    search_text: &str,
) -> Vec<DebridStreamAudioChannel> {
    let mut text = parsed_channels.join(" ").to_ascii_lowercase();
    text.push(' ');
    text.push_str(search_text);

    let mut channels = Vec::new();
    if has_token(&text, "7.1") {
        push_unique(&mut channels, DebridStreamAudioChannel::Ch71);
    }
    if has_token(&text, "6.1") {
        push_unique(&mut channels, DebridStreamAudioChannel::Ch61);
    }
    if has_token(&text, "5.1") || has_token(&text, "6ch") {
        push_unique(&mut channels, DebridStreamAudioChannel::Ch51);
    }
    if has_token(&text, "2.0") {
        push_unique(&mut channels, DebridStreamAudioChannel::Ch20);
    }
    if channels.is_empty() {
        channels.push(DebridStreamAudioChannel::Unknown);
    }
    channels
}

fn stream_encode(parsed_codec: Option<&str>, search_text: &str) -> DebridStreamEncode {
    let text = match parsed_codec {
        Some(c) => format!("{} {search_text}", c.to_ascii_lowercase()),
        None => search_text.to_owned(),
    };
    if has_token(&text, "av1") {
        DebridStreamEncode::Av1
    } else if has_token(&text, "hevc") || has_token(&text, "h265") || has_token(&text, "x265") {
        DebridStreamEncode::Hevc
    } else if has_token(&text, "avc") || has_token(&text, "h264") || has_token(&text, "x264") {
        DebridStreamEncode::Avc
    } else if has_token(&text, "xvid") {
        DebridStreamEncode::Xvid
    } else if has_token(&text, "divx") {
        DebridStreamEncode::Divx
    } else {
        DebridStreamEncode::Unknown
    }
}

fn language_for(raw: &str) -> Option<DebridStreamLanguage> {
    let norm = raw.trim().to_ascii_lowercase();
    DebridStreamLanguage::ALL.iter().copied().find(|lang| {
        norm == lang.code()
            || norm == lang.label().to_ascii_lowercase()
            || language_aliases(*lang).contains(&norm.as_str())
    })
}

fn release_group_from_text(text: &str) -> String {
    RELEASE_GROUP_RE
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
        .unwrap_or_default()
}

fn is_dv_token(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let norm = NON_ALNUM_RE.replace_all(&lower, "");
    norm == "dv" || norm == "dovi" || norm == "dolbyvision"
}

fn is_hdr_token(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let norm = NON_ALNUM_PLUS_RE.replace_all(&lower, "");
    matches!(norm.as_ref(), "hdr" | "hdr10" | "hdr10+" | "hdr10plus" | "hlg")
}

fn stream_size(stream: &StreamItem) -> Option<u64> {
    stream
        .client_resolve
        .as_ref()
        .and_then(|r| r.stream.as_ref())
        .and_then(|s| s.raw.as_ref())
        .and_then(|raw| raw.size)
        .or(stream.behavior_hints.video_size)
        .or_else(|| stream.debrid_cache_status.as_ref().and_then(|s| s.cached_size))
}

fn stream_texts(stream: &StreamItem) -> Vec<&str> {
    let resolve = stream.client_resolve.as_ref();
    let raw = resolve
        .and_then(|r| r.stream.as_ref())
        .and_then(|s| s.raw.as_ref());
    [
        stream.name.as_deref(),
        stream.title.as_deref(),
        stream.description.as_deref(),
        stream.behavior_hints.filename.as_deref(),
        stream.debrid_cache_status.as_ref().and_then(|s| s.cached_name.as_deref()),
        resolve.and_then(|r| r.torrent_name.as_deref()),
        resolve.and_then(|r| r.filename.as_deref()),
        raw.and_then(|r| r.torrent_name.as_deref()),
        raw.and_then(|r| r.filename.as_deref()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn stream_search_text(stream: &StreamItem) -> String {
    let mut parts: Vec<String> = stream_texts(stream).into_iter().map(str::to_owned).collect();
    if let Some(parsed) = stream
        .client_resolve
        .as_ref()
        .and_then(|r| r.stream.as_ref())
        .and_then(|s| s.raw.as_ref())
        .and_then(|r| r.parsed.as_ref())
    {
        if let Some(v) = &parsed.resolution {
            parts.push(v.clone());
        }
        if let Some(v) = &parsed.quality {
            parts.push(v.clone());
        }
        if let Some(v) = &parsed.codec {
            parts.push(v.clone());
        }
        if !parsed.hdr.is_empty() {
            parts.push(parsed.hdr.join(" "));
        }
        if !parsed.audio.is_empty() {
            parts.push(parsed.audio.join(" "));
        }
    }
    parts.join(" ").to_ascii_lowercase()
}

fn language_search_text(stream: &StreamItem) -> String {
    let resolve = stream.client_resolve.as_ref();
    let parsed_title = resolve
        .and_then(|r| r.stream.as_ref())
        .and_then(|s| s.raw.as_ref())
        .and_then(|r| r.parsed.as_ref())
        .and_then(|p| p.parsed_title.as_deref());
    let resolve_title = resolve.and_then(|r| r.title.as_deref());

    let mut title_regexes: Vec<Regex> = [parsed_title, resolve_title]
        .into_iter()
        .flatten()
        .filter_map(build_title_regex)
        .collect();
    title_regexes.sort_by_key(|r| std::cmp::Reverse(r.as_str().len()));
    title_regexes.dedup_by(|a, b| a.as_str() == b.as_str());

    stream_texts(stream)
        .into_iter()
        .map(|text| {
            let mut rem = text.to_ascii_lowercase();
            for re in &title_regexes {
                rem = re.replace(&rem, " ").into_owned();
            }
            rem
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_title_regex(title: &str) -> Option<Regex> {
    let lower = title.to_ascii_lowercase();
    let words: Vec<&str> = NON_ALNUM_RUN_RE
        .split(&lower)
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return None;
    }
    let pattern = format!(
        r"(?:^|[^a-z0-9]){}(?:[^a-z0-9]|$)",
        words.iter().map(|w| regex::escape(w)).collect::<Vec<_>>().join(r"[^a-z0-9]+")
    );
    Regex::new(&pattern).ok()
}

fn rank<T: PartialEq>(value: T, preferred: &[T]) -> usize {
    preferred.iter().position(|p| p == &value).unwrap_or(usize::MAX)
}

fn rank_any<T: PartialEq + Copy>(values: &[T], preferred: &[T]) -> usize {
    values.iter().map(|&v| rank(v, preferred)).min().unwrap_or(usize::MAX)
}

fn push_unique<T: PartialEq>(vec: &mut Vec<T>, val: T) {
    if !vec.contains(&val) {
        vec.push(val);
    }
}
