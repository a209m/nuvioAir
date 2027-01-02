use serde::{Deserialize, Serialize};

pub const DEBRID_PREPARE_INSTANT_PLAYBACK_DEFAULT_LIMIT: usize = 2;
pub const DEBRID_PREPARE_INSTANT_PLAYBACK_MAX_LIMIT: usize = 5;

/// Decimal GB constant (`1_000_000_000` bytes) used exclusively by `DebridStreamMetadata` / `DebridStreamPreferences`.
pub const DECIMAL_GB_BYTES: u64 = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DebridStreamSortMode {
    #[default]
    Default,
    QualityDesc,
    SizeDesc,
    SizeAsc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DebridStreamMinimumQuality {
    #[default]
    Any,
    P720,
    P1080,
    P2160,
}

impl DebridStreamMinimumQuality {
    pub fn min_resolution(self) -> u32 {
        match self {
            Self::Any => 0,
            Self::P720 => 720,
            Self::P1080 => 1080,
            Self::P2160 => 2160,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DebridStreamFeatureFilter {
    #[default]
    Any,
    Exclude,
    Only,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DebridStreamCodecFilter {
    #[default]
    Any,
    H264,
    Hevc,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DebridStreamResolution {
    P2160,
    P1440,
    P1080,
    P720,
    P576,
    P480,
    P360,
    Unknown,
}

impl DebridStreamResolution {
    pub const DEFAULT_ORDER: &'static [Self] = &[
        Self::P2160,
        Self::P1440,
        Self::P1080,
        Self::P720,
        Self::P576,
        Self::P480,
        Self::P360,
        Self::Unknown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::P2160 => "2160p",
            Self::P1440 => "1440p",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::P576 => "576p",
            Self::P480 => "480p",
            Self::P360 => "360p",
            Self::Unknown => "Unknown",
        }
    }

    pub fn value(self) -> u32 {
        match self {
            Self::P2160 => 2160,
            Self::P1440 => 1440,
            Self::P1080 => 1080,
            Self::P720 => 720,
            Self::P576 => 576,
            Self::P480 => 480,
            Self::P360 => 360,
            Self::Unknown => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DebridStreamQuality {
    BluRayRemux,
    BluRay,
    WebDl,
    WebRip,
    HdRip,
    HcHdRip,
    DvdRip,
    Hdtv,
    Cam,
    Ts,
    Tc,
    Scr,
    Unknown,
}

impl DebridStreamQuality {
    pub const DEFAULT_ORDER: &'static [Self] = &[
        Self::BluRayRemux,
        Self::BluRay,
        Self::WebDl,
        Self::WebRip,
        Self::HdRip,
        Self::HcHdRip,
        Self::DvdRip,
        Self::Hdtv,
        Self::Cam,
        Self::Ts,
        Self::Tc,
        Self::Scr,
        Self::Unknown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::BluRayRemux => "BluRay REMUX",
            Self::BluRay => "BluRay",
            Self::WebDl => "WEB-DL",
            Self::WebRip => "WEBRip",
            Self::HdRip => "HDRip",
            Self::HcHdRip => "HC HD-Rip",
            Self::DvdRip => "DVDRip",
            Self::Hdtv => "HDTV",
            Self::Cam => "CAM",
            Self::Ts => "TS",
            Self::Tc => "TC",
            Self::Scr => "SCR",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DebridStreamVisualTag {
    HdrDv,
    DvOnly,
    HdrOnly,
    Hdr10Plus,
    Hdr10,
    Dv,
    Hdr,
    Hlg,
    TenBit,
    ThreeD,
    Imax,
    Ai,
    Sdr,
    HOu,
    HSbs,
    Unknown,
}

impl DebridStreamVisualTag {
    pub const DEFAULT_ORDER: &'static [Self] = &[
        Self::HdrDv,
        Self::DvOnly,
        Self::HdrOnly,
        Self::Hdr10Plus,
        Self::Hdr10,
        Self::Dv,
        Self::Hdr,
        Self::Hlg,
        Self::TenBit,
        Self::Imax,
        Self::Sdr,
        Self::ThreeD,
        Self::Ai,
        Self::HOu,
        Self::HSbs,
        Self::Unknown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::HdrDv => "HDR+DV",
            Self::DvOnly => "DV Only",
            Self::HdrOnly => "HDR Only",
            Self::Hdr10Plus => "HDR10+",
            Self::Hdr10 => "HDR10",
            Self::Dv => "DV",
            Self::Hdr => "HDR",
            Self::Hlg => "HLG",
            Self::TenBit => "10bit",
            Self::ThreeD => "3D",
            Self::Imax => "IMAX",
            Self::Ai => "AI",
            Self::Sdr => "SDR",
            Self::HOu => "H-OU",
            Self::HSbs => "H-SBS",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DebridStreamAudioTag {
    Atmos,
    DdPlus,
    Dd,
    DtsX,
    DtsHdMa,
    DtsHd,
    DtsEs,
    Dts,
    TrueHd,
    Opus,
    Flac,
    Aac,
    Unknown,
}

impl DebridStreamAudioTag {
    pub const DEFAULT_ORDER: &'static [Self] = &[
        Self::Atmos,
        Self::DdPlus,
        Self::Dd,
        Self::DtsX,
        Self::DtsHdMa,
        Self::DtsHd,
        Self::DtsEs,
        Self::Dts,
        Self::TrueHd,
        Self::Opus,
        Self::Flac,
        Self::Aac,
        Self::Unknown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Atmos => "Atmos",
            Self::DdPlus => "DD+",
            Self::Dd => "DD",
            Self::DtsX => "DTS:X",
            Self::DtsHdMa => "DTS-HD MA",
            Self::DtsHd => "DTS-HD",
            Self::DtsEs => "DTS-ES",
            Self::Dts => "DTS",
            Self::TrueHd => "TrueHD",
            Self::Opus => "OPUS",
            Self::Flac => "FLAC",
            Self::Aac => "AAC",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DebridStreamAudioChannel {
    Ch20,
    Ch51,
    Ch61,
    Ch71,
    Unknown,
}

impl DebridStreamAudioChannel {
    pub const DEFAULT_ORDER: &'static [Self] = &[
        Self::Ch71,
        Self::Ch61,
        Self::Ch51,
        Self::Ch20,
        Self::Unknown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ch20 => "2.0",
            Self::Ch51 => "5.1",
            Self::Ch61 => "6.1",
            Self::Ch71 => "7.1",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DebridStreamEncode {
    Av1,
    Hevc,
    Avc,
    Xvid,
    Divx,
    Unknown,
}

impl DebridStreamEncode {
    pub const DEFAULT_ORDER: &'static [Self] = &[
        Self::Av1,
        Self::Hevc,
        Self::Avc,
        Self::Xvid,
        Self::Divx,
        Self::Unknown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Av1 => "AV1",
            Self::Hevc => "HEVC",
            Self::Avc => "AVC",
            Self::Xvid => "XviD",
            Self::Divx => "DivX",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DebridStreamLanguage {
    En,
    Hi,
    It,
    Es,
    Fr,
    De,
    Pt,
    Pl,
    Cs,
    La,
    Ja,
    Ko,
    Zh,
    Multi,
    Unknown,
}

impl DebridStreamLanguage {
    pub const ALL: &'static [Self] = &[
        Self::En,
        Self::Hi,
        Self::It,
        Self::Es,
        Self::Fr,
        Self::De,
        Self::Pt,
        Self::Pl,
        Self::Cs,
        Self::La,
        Self::Ja,
        Self::Ko,
        Self::Zh,
        Self::Multi,
        Self::Unknown,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Hi => "hi",
            Self::It => "it",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::De => "de",
            Self::Pt => "pt",
            Self::Pl => "pl",
            Self::Cs => "cs",
            Self::La => "la",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::Zh => "zh",
            Self::Multi => "multi",
            Self::Unknown => "unknown",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Hi => "Hindi",
            Self::It => "Italian",
            Self::Es => "Spanish",
            Self::Fr => "French",
            Self::De => "German",
            Self::Pt => "Portuguese",
            Self::Pl => "Polish",
            Self::Cs => "Czech",
            Self::La => "Latino",
            Self::Ja => "Japanese",
            Self::Ko => "Korean",
            Self::Zh => "Chinese",
            Self::Multi => "Multi",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DebridStreamSortKey {
    #[default]
    Resolution,
    Quality,
    VisualTag,
    AudioTag,
    AudioChannel,
    Encode,
    Size,
    Language,
    ReleaseGroup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DebridStreamSortDirection {
    Asc,
    #[default]
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DebridStreamSortCriterion {
    pub key: DebridStreamSortKey,
    pub direction: DebridStreamSortDirection,
}

impl DebridStreamSortCriterion {
    pub fn default_order() -> Vec<Self> {
        vec![
            Self { key: DebridStreamSortKey::Resolution, direction: DebridStreamSortDirection::Desc },
            Self { key: DebridStreamSortKey::Quality, direction: DebridStreamSortDirection::Desc },
            Self { key: DebridStreamSortKey::VisualTag, direction: DebridStreamSortDirection::Desc },
            Self { key: DebridStreamSortKey::AudioTag, direction: DebridStreamSortDirection::Desc },
            Self { key: DebridStreamSortKey::AudioChannel, direction: DebridStreamSortDirection::Desc },
            Self { key: DebridStreamSortKey::Encode, direction: DebridStreamSortDirection::Desc },
            Self { key: DebridStreamSortKey::Size, direction: DebridStreamSortDirection::Desc },
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebridStreamPreferences {
    pub max_results: usize,
    pub max_per_resolution: usize,
    pub max_per_quality: usize,
    pub size_min_gb: u64,
    pub size_max_gb: u64,
    pub cached_only: bool,
    pub preferred_resolutions: Vec<DebridStreamResolution>,
    pub required_resolutions: Vec<DebridStreamResolution>,
    pub excluded_resolutions: Vec<DebridStreamResolution>,
    pub preferred_qualities: Vec<DebridStreamQuality>,
    pub required_qualities: Vec<DebridStreamQuality>,
    pub excluded_qualities: Vec<DebridStreamQuality>,
    pub preferred_visual_tags: Vec<DebridStreamVisualTag>,
    pub required_visual_tags: Vec<DebridStreamVisualTag>,
    pub excluded_visual_tags: Vec<DebridStreamVisualTag>,
    pub preferred_audio_tags: Vec<DebridStreamAudioTag>,
    pub required_audio_tags: Vec<DebridStreamAudioTag>,
    pub excluded_audio_tags: Vec<DebridStreamAudioTag>,
    pub preferred_audio_channels: Vec<DebridStreamAudioChannel>,
    pub required_audio_channels: Vec<DebridStreamAudioChannel>,
    pub excluded_audio_channels: Vec<DebridStreamAudioChannel>,
    pub preferred_encodes: Vec<DebridStreamEncode>,
    pub required_encodes: Vec<DebridStreamEncode>,
    pub excluded_encodes: Vec<DebridStreamEncode>,
    pub preferred_languages: Vec<DebridStreamLanguage>,
    pub required_languages: Vec<DebridStreamLanguage>,
    pub excluded_languages: Vec<DebridStreamLanguage>,
    pub required_keywords: Vec<String>,
    pub excluded_keywords: Vec<String>,
    pub preferred_keywords: Vec<String>,
    pub required_release_groups: Vec<String>,
    pub excluded_release_groups: Vec<String>,
    pub sort_criteria: Vec<DebridStreamSortCriterion>,
}

impl Default for DebridStreamPreferences {
    fn default() -> Self {
        Self {
            max_results: 0,
            max_per_resolution: 0,
            max_per_quality: 0,
            size_min_gb: 0,
            size_max_gb: 0,
            cached_only: true,
            preferred_resolutions: DebridStreamResolution::DEFAULT_ORDER.to_vec(),
            required_resolutions: Vec::new(),
            excluded_resolutions: Vec::new(),
            preferred_qualities: DebridStreamQuality::DEFAULT_ORDER.to_vec(),
            required_qualities: Vec::new(),
            excluded_qualities: Vec::new(),
            preferred_visual_tags: DebridStreamVisualTag::DEFAULT_ORDER.to_vec(),
            required_visual_tags: Vec::new(),
            excluded_visual_tags: Vec::new(),
            preferred_audio_tags: DebridStreamAudioTag::DEFAULT_ORDER.to_vec(),
            required_audio_tags: Vec::new(),
            excluded_audio_tags: Vec::new(),
            preferred_audio_channels: DebridStreamAudioChannel::DEFAULT_ORDER.to_vec(),
            required_audio_channels: Vec::new(),
            excluded_audio_channels: Vec::new(),
            preferred_encodes: DebridStreamEncode::DEFAULT_ORDER.to_vec(),
            required_encodes: Vec::new(),
            excluded_encodes: Vec::new(),
            preferred_languages: Vec::new(),
            required_languages: Vec::new(),
            excluded_languages: Vec::new(),
            required_keywords: Vec::new(),
            excluded_keywords: Vec::new(),
            preferred_keywords: Vec::new(),
            required_release_groups: Vec::new(),
            excluded_release_groups: Vec::new(),
            sort_criteria: Vec::new(),
        }
    }
}

impl DebridStreamPreferences {
    pub fn normalized(&self) -> Self {
        let mut out = self.clone();
        out.max_results = normalize_debrid_stream_max_results(out.max_results);
        out.max_per_resolution = out.max_per_resolution.min(100);
        out.max_per_quality = out.max_per_quality.min(100);
        out.size_min_gb = out.size_min_gb.min(100);
        out.size_max_gb = out.size_max_gb.min(100);
        if out.preferred_resolutions.is_empty() {
            out.preferred_resolutions = DebridStreamResolution::DEFAULT_ORDER.to_vec();
        }
        if out.preferred_qualities.is_empty() {
            out.preferred_qualities = DebridStreamQuality::DEFAULT_ORDER.to_vec();
        }
        if out.preferred_visual_tags.is_empty() {
            out.preferred_visual_tags = DebridStreamVisualTag::DEFAULT_ORDER.to_vec();
        }
        if out.preferred_audio_tags.is_empty() {
            out.preferred_audio_tags = DebridStreamAudioTag::DEFAULT_ORDER.to_vec();
        }
        if out.preferred_audio_channels.is_empty() {
            out.preferred_audio_channels = DebridStreamAudioChannel::DEFAULT_ORDER.to_vec();
        }
        if out.preferred_encodes.is_empty() {
            out.preferred_encodes = DebridStreamEncode::DEFAULT_ORDER.to_vec();
        }
        out.required_release_groups = clean_distinct(&out.required_release_groups);
        out.excluded_release_groups = clean_distinct(&out.excluded_release_groups);
        out.required_keywords = clean_distinct(&out.required_keywords);
        out.excluded_keywords = clean_distinct(&out.excluded_keywords);
        out.preferred_keywords = clean_distinct(&out.preferred_keywords);
        out
    }

    pub fn effective_from_legacy(
        max_results: usize,
        sort_mode: DebridStreamSortMode,
        min_quality: DebridStreamMinimumQuality,
        dv_filter: DebridStreamFeatureFilter,
        hdr_filter: DebridStreamFeatureFilter,
        codec_filter: DebridStreamCodecFilter,
    ) -> Self {
        let mut prefs = Self::default();
        prefs.max_results = max_results;
        prefs.sort_criteria = match sort_mode {
            DebridStreamSortMode::Default => Vec::new(),
            DebridStreamSortMode::QualityDesc => vec![
                DebridStreamSortCriterion {
                    key: DebridStreamSortKey::Resolution,
                    direction: DebridStreamSortDirection::Desc,
                },
                DebridStreamSortCriterion {
                    key: DebridStreamSortKey::Quality,
                    direction: DebridStreamSortDirection::Desc,
                },
                DebridStreamSortCriterion {
                    key: DebridStreamSortKey::Size,
                    direction: DebridStreamSortDirection::Desc,
                },
            ],
            DebridStreamSortMode::SizeDesc => vec![DebridStreamSortCriterion {
                key: DebridStreamSortKey::Size,
                direction: DebridStreamSortDirection::Desc,
            }],
            DebridStreamSortMode::SizeAsc => vec![DebridStreamSortCriterion {
                key: DebridStreamSortKey::Size,
                direction: DebridStreamSortDirection::Asc,
            }],
        };
        if min_quality != DebridStreamMinimumQuality::Any {
            prefs.required_resolutions = DebridStreamResolution::DEFAULT_ORDER
                .iter()
                .copied()
                .filter(|r| {
                    r.value() >= min_quality.min_resolution() && *r != DebridStreamResolution::Unknown
                })
                .collect();
        }
        let dv_tags = [
            DebridStreamVisualTag::Dv,
            DebridStreamVisualTag::DvOnly,
            DebridStreamVisualTag::HdrDv,
        ];
        match dv_filter {
            DebridStreamFeatureFilter::Any => {}
            DebridStreamFeatureFilter::Exclude => prefs.excluded_visual_tags.extend(dv_tags),
            DebridStreamFeatureFilter::Only => prefs.required_visual_tags.extend(dv_tags),
        }
        let hdr_tags = [
            DebridStreamVisualTag::Hdr,
            DebridStreamVisualTag::Hdr10,
            DebridStreamVisualTag::Hdr10Plus,
            DebridStreamVisualTag::Hlg,
            DebridStreamVisualTag::HdrOnly,
            DebridStreamVisualTag::HdrDv,
        ];
        match hdr_filter {
            DebridStreamFeatureFilter::Any => {}
            DebridStreamFeatureFilter::Exclude => prefs.excluded_visual_tags.extend(hdr_tags),
            DebridStreamFeatureFilter::Only => prefs.required_visual_tags.extend(hdr_tags),
        }
        match codec_filter {
            DebridStreamCodecFilter::Any => {}
            DebridStreamCodecFilter::H264 => prefs.required_encodes = vec![DebridStreamEncode::Avc],
            DebridStreamCodecFilter::Hevc => prefs.required_encodes = vec![DebridStreamEncode::Hevc],
            DebridStreamCodecFilter::Av1 => prefs.required_encodes = vec![DebridStreamEncode::Av1],
        }
        prefs.normalized()
    }
}

pub fn normalize_debrid_instant_playback_preparation_limit(value: usize) -> usize {
    value.min(DEBRID_PREPARE_INSTANT_PLAYBACK_MAX_LIMIT)
}

pub fn normalize_debrid_stream_max_results(value: usize) -> usize {
    value.min(100)
}

fn clean_distinct(items: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !out.iter().any(|e: &String| e.eq_ignore_ascii_case(trimmed)) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

/// Applies `DebridStreamPreferences` filtering, multi-key sorting, and per-resolution/quality/max caps
/// to a slice of managed debrid streams.
pub fn filter_and_sort_debrid_streams(
    streams: &[crate::models::StreamItem],
    preferences: &DebridStreamPreferences,
) -> Vec<(crate::models::StreamItem, crate::parsers::debrid_metadata::DebridStreamFacts)> {
    use crate::models::StreamDebridCacheState;
    use crate::parsers::debrid_metadata::DebridStreamMetadata;

    let prefs = preferences.normalized();
    let mut matched: Vec<_> = streams
        .iter()
        .filter(|s| {
            if prefs.cached_only {
                if s.client_resolve.is_some() {
                    let is_cached = s
                        .debrid_cache_status
                        .as_ref()
                        .is_some_and(|st| st.state == StreamDebridCacheState::Cached);
                    if !is_cached {
                        return false;
                    }
                } else if s
                    .debrid_cache_status
                    .as_ref()
                    .is_some_and(|st| st.state == StreamDebridCacheState::NotCached)
                {
                    return false;
                }
            }
            true
        })
        .map(|s| (s.clone(), DebridStreamMetadata::facts(s, &prefs)))
        .filter(|(s, facts)| matches_filters(s, facts, &prefs))
        .collect();

    if !prefs.sort_criteria.is_empty() {
        matched.sort_by(|(_, left), (_, right)| compare_facts(left, right, &prefs.sort_criteria));
    }

    let mut res_counts = std::collections::HashMap::new();
    let mut qual_counts = std::collections::HashMap::new();
    let mut out = Vec::new();
    for entry in matched {
        if prefs.max_results > 0 && out.len() >= prefs.max_results {
            break;
        }
        if prefs.max_per_resolution > 0 {
            let count = res_counts.get(&entry.1.resolution).copied().unwrap_or(0);
            if count >= prefs.max_per_resolution {
                continue;
            }
        }
        if prefs.max_per_quality > 0 {
            let count = qual_counts.get(&entry.1.quality).copied().unwrap_or(0);
            if count >= prefs.max_per_quality {
                continue;
            }
        }
        *res_counts.entry(entry.1.resolution).or_insert(0) += 1;
        *qual_counts.entry(entry.1.quality).or_insert(0) += 1;
        out.push(entry);
    }
    out
}

fn matches_filters(
    stream: &crate::models::StreamItem,
    facts: &crate::parsers::debrid_metadata::DebridStreamFacts,
    prefs: &DebridStreamPreferences,
) -> bool {
    if !prefs.required_resolutions.is_empty() && !prefs.required_resolutions.contains(&facts.resolution) {
        return false;
    }
    if prefs.excluded_resolutions.contains(&facts.resolution) {
        return false;
    }
    if !prefs.required_qualities.is_empty() && !prefs.required_qualities.contains(&facts.quality) {
        return false;
    }
    if prefs.excluded_qualities.contains(&facts.quality) {
        return false;
    }
    if !prefs.required_visual_tags.is_empty()
        && !facts.visual_tags.iter().any(|t| prefs.required_visual_tags.contains(t))
    {
        return false;
    }
    if facts.visual_tags.iter().any(|t| prefs.excluded_visual_tags.contains(t)) {
        return false;
    }
    if !prefs.required_audio_tags.is_empty()
        && !facts.audio_tags.iter().any(|t| prefs.required_audio_tags.contains(t))
    {
        return false;
    }
    if facts.audio_tags.iter().any(|t| prefs.excluded_audio_tags.contains(t)) {
        return false;
    }
    if !prefs.required_audio_channels.is_empty()
        && !facts.audio_channels.iter().any(|t| prefs.required_audio_channels.contains(t))
    {
        return false;
    }
    if facts.audio_channels.iter().any(|t| prefs.excluded_audio_channels.contains(t)) {
        return false;
    }
    if !prefs.required_encodes.is_empty() && !prefs.required_encodes.contains(&facts.encode) {
        return false;
    }
    if prefs.excluded_encodes.contains(&facts.encode) {
        return false;
    }
    if !prefs.required_languages.is_empty()
        && !facts.languages.iter().any(|l| prefs.required_languages.contains(l))
    {
        return false;
    }
    if !facts.languages.is_empty()
        && facts.languages.iter().all(|l| prefs.excluded_languages.contains(l))
    {
        return false;
    }
    if !prefs.required_release_groups.is_empty()
        && !prefs
            .required_release_groups
            .iter()
            .any(|g| facts.release_group.eq_ignore_ascii_case(g))
    {
        return false;
    }
    if prefs
        .excluded_release_groups
        .iter()
        .any(|g| facts.release_group.eq_ignore_ascii_case(g))
    {
        return false;
    }
    if !prefs.required_keywords.is_empty() || !prefs.excluded_keywords.is_empty() {
        let lower = format!(
            "{} {} {} {}",
            stream.name.as_deref().unwrap_or(""),
            stream.title.as_deref().unwrap_or(""),
            stream.description.as_deref().unwrap_or(""),
            stream.behavior_hints.filename.as_deref().unwrap_or(""),
        )
        .to_ascii_lowercase();
        if !prefs.required_keywords.is_empty()
            && !prefs
                .required_keywords
                .iter()
                .all(|k| lower.contains(&k.to_ascii_lowercase()))
        {
            return false;
        }
        if prefs
            .excluded_keywords
            .iter()
            .any(|k| lower.contains(&k.to_ascii_lowercase()))
        {
            return false;
        }
    }
    if prefs.size_min_gb > 0
        && let Some(size) = facts.size
        && size < prefs.size_min_gb.saturating_mul(DECIMAL_GB_BYTES)
    {
        return false;
    }
    if prefs.size_max_gb > 0
        && let Some(size) = facts.size
        && size > prefs.size_max_gb.saturating_mul(DECIMAL_GB_BYTES)
    {
        return false;
    }
    true
}

fn compare_facts(
    left: &crate::parsers::debrid_metadata::DebridStreamFacts,
    right: &crate::parsers::debrid_metadata::DebridStreamFacts,
    criteria: &[DebridStreamSortCriterion],
) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    for criterion in criteria {
        let dir = matches!(criterion.direction, DebridStreamSortDirection::Asc);
        let ord = match criterion.key {
            DebridStreamSortKey::Resolution => {
                // Lower rank index is better; DESC puts better (smaller rank) first.
                let base = left.resolution_rank.cmp(&right.resolution_rank);
                if dir { base.reverse() } else { base }
            }
            DebridStreamSortKey::Quality => {
                let base = left.quality_rank.cmp(&right.quality_rank);
                if dir { base.reverse() } else { base }
            }
            DebridStreamSortKey::VisualTag => {
                let base = left.visual_rank.cmp(&right.visual_rank);
                if dir { base.reverse() } else { base }
            }
            DebridStreamSortKey::AudioTag => {
                let base = left.audio_rank.cmp(&right.audio_rank);
                if dir { base.reverse() } else { base }
            }
            DebridStreamSortKey::AudioChannel => {
                let base = left.channel_rank.cmp(&right.channel_rank);
                if dir { base.reverse() } else { base }
            }
            DebridStreamSortKey::Encode => {
                let base = left.encode_rank.cmp(&right.encode_rank);
                if dir { base.reverse() } else { base }
            }
            DebridStreamSortKey::Size => {
                let base = left.size.unwrap_or(0).cmp(&right.size.unwrap_or(0));
                if dir { base } else { base.reverse() }
            }
            DebridStreamSortKey::Language => {
                let base = left.language_rank.cmp(&right.language_rank);
                if dir { base.reverse() } else { base }
            }
            DebridStreamSortKey::ReleaseGroup => {
                let base = left
                    .release_group
                    .to_ascii_lowercase()
                    .cmp(&right.release_group.to_ascii_lowercase());
                if dir { base } else { base.reverse() }
            }
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{StreamClientResolve, StreamDebridCacheState, StreamDebridCacheStatus, StreamItem};

    fn make_stream(
        label: &str,
        client_resolve: Option<StreamClientResolve>,
        cache_state: Option<StreamDebridCacheState>,
    ) -> StreamItem {
        let mut s = StreamItem::minimal("Addon", "addon:a");
        s.name = Some(label.to_owned());
        s.client_resolve = client_resolve;
        s.debrid_cache_status = cache_state.map(|state| StreamDebridCacheStatus {
            provider_id: "torbox".to_owned(),
            provider_name: "TorBox".to_owned(),
            state,
            cached_name: None,
            cached_size: None,
        });
        s
    }

    #[test]
    fn default_cached_only_keeps_direct_http_unless_explicitly_not_cached() {
        let direct_unknown = make_stream("direct-unknown.1080p.mkv", None, None);
        let direct_cached = make_stream(
            "direct-cached.1080p.mkv",
            None,
            Some(StreamDebridCacheState::Cached),
        );
        let direct_not_cached = make_stream(
            "direct-not-cached.1080p.mkv",
            None,
            Some(StreamDebridCacheState::NotCached),
        );
        let debrid_unknown = make_stream(
            "debrid-unknown.1080p.mkv",
            Some(StreamClientResolve::default()),
            None,
        );
        let debrid_not_cached = make_stream(
            "debrid-not-cached.1080p.mkv",
            Some(StreamClientResolve::default()),
            Some(StreamDebridCacheState::NotCached),
        );
        let debrid_cached = make_stream(
            "debrid-cached.1080p.mkv",
            Some(StreamClientResolve::default()),
            Some(StreamDebridCacheState::Cached),
        );

        let prefs = DebridStreamPreferences::default();
        assert!(prefs.cached_only);
        let filtered = filter_and_sort_debrid_streams(
            &[
                direct_unknown,
                direct_cached,
                direct_not_cached,
                debrid_unknown,
                debrid_not_cached,
                debrid_cached,
            ],
            &prefs,
        );
        let names: Vec<&str> = filtered
            .iter()
            .filter_map(|(s, _)| s.name.as_deref())
            .collect();
        assert_eq!(
            names,
            vec![
                "direct-unknown.1080p.mkv",
                "direct-cached.1080p.mkv",
                "debrid-cached.1080p.mkv",
            ]
        );
    }
}
