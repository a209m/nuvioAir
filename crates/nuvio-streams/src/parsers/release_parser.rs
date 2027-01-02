//! Built-in Usenet / media-server release parser (`StreamRankingEngine.kt` + `ReleaseNameValues.kt`).
//! Uses binary **GiB** (`1_073_741_824.0` bytes) and strips trailing repost tags (`[TGx]`, `-xpost`, etc.).
//! Kept intentionally distinct from `DebridStreamMetadata` (which uses decimal GB `1e9`).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::preferences::{
    DebridStreamAudioChannel, DebridStreamAudioTag, DebridStreamQuality, DebridStreamVisualTag,
};

/// Binary GiB constant (`2^30 = 1_073_741_824.0` bytes) used exclusively by `StreamReleaseParser`.
pub const BINARY_GIB_BYTES: f64 = 1_073_741_824.0;
pub const MAX_RELEASE_NAME_CHARS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamReleaseQuality {
    Remux,
    BluRay,
    WebDl,
    WebRip,
    Hdtv,
    Dvd,
    Cam,
    Unknown,
}

impl StreamReleaseQuality {
    pub fn as_debrid_label(self) -> Option<&'static str> {
        match self {
            Self::Remux => Some(DebridStreamQuality::BluRayRemux.label()),
            Self::BluRay => Some(DebridStreamQuality::BluRay.label()),
            Self::WebDl => Some(DebridStreamQuality::WebDl.label()),
            Self::WebRip => Some(DebridStreamQuality::WebRip.label()),
            Self::Hdtv => Some(DebridStreamQuality::Hdtv.label()),
            Self::Dvd => Some(DebridStreamQuality::DvdRip.label()),
            Self::Cam => Some(DebridStreamQuality::Cam.label()),
            Self::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamReleaseFacts {
    pub raw_title: String,
    pub parsed_title: Option<String>,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub resolution: u32,
    pub quality: StreamReleaseQuality,
    pub codec: &'static str,
    pub visual: BTreeSet<&'static str>,
    pub audio: BTreeSet<&'static str>,
    pub audio_tags_ordered: Vec<&'static str>,
    pub audio_channels: Vec<&'static str>,
    pub languages: BTreeSet<&'static str>,
    pub release_group: Option<String>,
    pub editions: Vec<&'static str>,
    pub network: Option<&'static str>,
}

impl StreamReleaseFacts {
    /// Converts byte count to binary **GiB** (`2^30`), matching `StreamRankingEngine.GIB`.
    pub fn bytes_to_gib(bytes: u64) -> f64 {
        bytes as f64 / BINARY_GIB_BYTES
    }

    /// Rounded hundredths of a GiB, matching `StreamRankingEngine.sizeAsShown`.
    pub fn size_as_shown_hundredths_gib(bytes: u64) -> i64 {
        (bytes as f64 / (BINARY_GIB_BYTES / 100.0)).round() as i64
    }
}

pub struct StreamReleaseParser;

fn tok_re(value: &str) -> Regex {
    Regex::new(&format!(r"(?i)(?:^|[^a-z0-9])(?:{value})(?:$|[^a-z0-9])")).unwrap()
}

fn bounded_re(value: &str) -> Regex {
    Regex::new(&format!(r"(?i)(?:^|[^0-9a-z])(?:{value})(?:$|[^0-9a-z])")).unwrap()
}

static RESOLUTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^0-9])(2160|1440|1080|720|576|480|360)p?(?:$|[^0-9])").unwrap()
});
static UHD_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("4k|uhd"));
static REMUX_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("remux"));
static BLURAY_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"blu[ ._-]?ray|b[dr]rip|bdremux|b[dr]mv"));
static WEB_DL_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"web[ ._-]?dl|webdl"));
static WEB_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("web"));
static WEBRIP_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"web[ ._-]?rip"));
static HDTV_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("hdtv"));
static DVD_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("dvd|dvdrip|dvdremux"));
static CAM_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("cam|hdcam|telesync|telecine|hdts|ts|tc|scr|dvdscr"));
static HEVC_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"hevc|[xh][ ._-]?265|h265"));
static AVC_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"avc|[xh][ ._-]?264|h264"));
static AV1_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("av1"));

static DV_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"dv|dovi|dolby[ ._-]?vision"));
static HDR10_PLUS_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"hdr10(?:\+|plus|p)"));
static HDR10_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("hdr10"));
static HDR_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"hdr|hdr10|hdr10plus|hdr10\+|hlg"));
static HDR_SIMPLE_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("hdr"));
static HLG_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("hlg"));
static TEN_BIT_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"10[ ._-]?bit"));
static IMAX_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("imax"));
static THREE_D_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("3d"));
static SDR_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("sdr"));

static ATMOS_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("atmos"));
static TRUEHD_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"true[ ._-]?hd"));
static DTS_HD_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"dts[ ._-]?(?:hd|x)"));
static DDP_RE: LazyLock<Regex> = LazyLock::new(|| tok_re(r"ddp|e[ ._-]?ac3|dd\+"));
static AAC_RE: LazyLock<Regex> = LazyLock::new(|| tok_re("aac"));

static EXTENSION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(?:mkv|mp4|m2ts|ts|nzb)$").unwrap());
static ANIME_GROUP_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[[^\]]{1,40}\][ ._]*").unwrap());
static ANIME_GROUP_NAME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\[([a-z][a-z0-9 _-]{1,30})\]").unwrap());
static TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    bounded_re(r"[0-9]{3,4}p|4k|uhd|remux|blu[ ._-]?ray|bdrip|brrip|web[ ._-]?dl|web[ ._-]?rip|hdtv|dvdrip|hdrip")
});
static YEAR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:^|[^0-9a-z])((?:19|20)[0-9]{2})(?:$|[^0-9a-z])").unwrap());
static EPISODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^0-9a-z])s([0-9]{1,2})[ ._-]?e([0-9]{1,3})((?:[ ._-]?e[0-9]{1,3})*)(?:$|[^0-9])").unwrap()
});
static SEASON_RE: LazyLock<Regex> = LazyLock::new(|| bounded_re(r"s[0-9]{1,2}|season[ ._-]?[0-9]{1,2}"));
static SEPARATORS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[._]+").unwrap());
static NUMBER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+").unwrap());

static REPOST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:-(?:xpost|repost|postbot|xsp|obfuscated|scrambled|asrequested|alternativetorequested|rakuv[a-z0-9]*|buymore|4p|4planet|chamele0n|whiterev)|\[[^\]]{1,20}\])$",
    )
    .unwrap()
});
static GROUP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)-((?:D-Z0N3)|[a-z0-9][a-z0-9._]{1,31})$").unwrap());
static CHANNELS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^0-9])([7652])[ ._]([01])(?:$|[^0-9])").unwrap());

static LANGUAGE_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("en", tok_re("english|eng|en")),
        ("ja", tok_re("japanese|jpn|ja")),
        ("de", tok_re("german|ger|deu|de")),
        ("fr", tok_re("french|fre|fra|vff|vfq|truefrench|fr")),
        ("nl", tok_re("dutch|nld|nederlands|nl")),
        ("es", tok_re("spanish|spa|castellano|es")),
        ("it", tok_re("italian|ita|it")),
        ("pt", tok_re("portuguese|por|ptbr|pt")),
        ("ko", tok_re("korean|kor|ko")),
        ("zh", tok_re("chinese|chi|zho|mandarin|zh")),
        ("hi", tok_re("hindi|hin|hi")),
        ("ru", tok_re("russian|rus|ru")),
        ("uk", tok_re("ukrainian|ukr")),
        ("ar", tok_re("arabic|ara")),
        ("pl", tok_re("polish|pol")),
        ("tr", tok_re("turkish|tur")),
        ("multi", tok_re(r"multi|multi[ ._-]?audio")),
        ("dual", tok_re(r"dual|dual[ ._-]?audio")),
    ]
});

static AUDIO_TAG_PATTERNS: LazyLock<Vec<(DebridStreamAudioTag, Regex)>> = LazyLock::new(|| {
    let ch = r"(?:[1-9][ ._]?[0-2])?";
    vec![
        (DebridStreamAudioTag::DtsX, tok_re(&format!(r"dts[ ._:-]?x{ch}"))),
        (DebridStreamAudioTag::DtsHdMa, tok_re(&format!(r"dts[ ._-]?hd[ ._-]?ma{ch}"))),
        (DebridStreamAudioTag::DtsHd, tok_re(&format!(r"dts[ ._-]?hd(?:[ ._-]?hra?)?{ch}"))),
        (DebridStreamAudioTag::DtsEs, tok_re(&format!(r"dts[ ._-]?es{ch}"))),
        (DebridStreamAudioTag::Dts, tok_re(&format!(r"dts{ch}"))),
        (DebridStreamAudioTag::TrueHd, tok_re(&format!(r"true[ ._-]?hd{ch}"))),
        (DebridStreamAudioTag::DdPlus, tok_re(&format!(r"ddp{ch}|dd\+{ch}|e[ ._-]?ac[ ._-]?3{ch}"))),
        (DebridStreamAudioTag::Dd, tok_re(&format!(r"dd{ch}|ac[ ._-]?3{ch}"))),
        (DebridStreamAudioTag::Flac, tok_re(&format!(r"flac{ch}"))),
        (DebridStreamAudioTag::Opus, tok_re(&format!(r"opus{ch}"))),
        (DebridStreamAudioTag::Aac, tok_re(&format!(r"aac{ch}"))),
        (DebridStreamAudioTag::Atmos, tok_re("atmos")),
    ]
});

static EDITION_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("Extended", tok_re("extended")),
        ("Theatrical", tok_re("theatrical")),
        ("Director's Cut", tok_re(r"director'?s?[ ._-]?cut")),
        ("Remastered", tok_re("remastered")),
        ("Unrated", tok_re("unrated")),
        ("Uncut", tok_re("uncut")),
        ("Criterion", tok_re("criterion")),
    ]
});

static NETWORK_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("Amazon", bounded_re("amzn")),
        ("Netflix", bounded_re("nf")),
        ("Disney+", bounded_re("dsnp")),
        ("Apple TV+", bounded_re("atvp")),
        ("HBO Max", bounded_re("hmax")),
        ("Max", bounded_re("max")),
        ("Hulu", bounded_re("hulu")),
        ("Peacock", bounded_re("pcok")),
        ("Paramount+", bounded_re("pmtp")),
        ("Stan", bounded_re("stan")),
        ("Crave", bounded_re("crav")),
    ]
});

impl StreamReleaseParser {
    pub const BYTES_PER_GIB: f64 = BINARY_GIB_BYTES;

    pub fn parse(title: &str) -> StreamReleaseFacts {
        let bounded: String = title.chars().take(MAX_RELEASE_NAME_CHARS).collect();
        let text = EXTENSION_RE.replace(&bounded, "").into_owned();

        let resolution = RESOLUTION_RE
            .captures(&text)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u32>().ok())
            .unwrap_or_else(|| if UHD_RE.is_match(&text) { 2160 } else { 0 });

        let quality = if REMUX_RE.is_match(&text) {
            StreamReleaseQuality::Remux
        } else if BLURAY_RE.is_match(&text) {
            StreamReleaseQuality::BluRay
        } else if WEB_DL_RE.is_match(&text) {
            StreamReleaseQuality::WebDl
        } else if WEBRIP_RE.is_match(&text) {
            StreamReleaseQuality::WebRip
        } else if HDTV_RE.is_match(&text) {
            StreamReleaseQuality::Hdtv
        } else if DVD_RE.is_match(&text) {
            StreamReleaseQuality::Dvd
        } else if WEB_RE.is_match(&text) {
            StreamReleaseQuality::WebDl
        } else if CAM_RE.is_match(&text) {
            StreamReleaseQuality::Cam
        } else {
            StreamReleaseQuality::Unknown
        };

        let has_dv = DV_RE.is_match(&text);
        let has_hdr = HDR_RE.is_match(&text);
        let mut visual = BTreeSet::new();
        if has_dv {
            visual.insert(if has_hdr { "HDR_DV" } else { "DV_ONLY" });
            visual.insert("DV");
        }
        if has_hdr {
            visual.insert("HDR");
        }
        if HDR10_PLUS_RE.is_match(&text) {
            visual.insert("HDR10_PLUS");
        }
        if SDR_RE.is_match(&text) {
            visual.insert("SDR");
        }
        if !has_dv && !has_hdr {
            visual.insert("NO_HDR_LABEL");
        }

        let mut audio = BTreeSet::new();
        if ATMOS_RE.is_match(&text) {
            audio.insert("ATMOS");
        }
        if TRUEHD_RE.is_match(&text) {
            audio.insert("TRUEHD");
        }
        if DTS_HD_RE.is_match(&text) {
            audio.insert("DTS_HD");
        }
        if DDP_RE.is_match(&text) {
            audio.insert("DDP");
        }
        if AAC_RE.is_match(&text) {
            audio.insert("AAC");
        }

        let codec = if HEVC_RE.is_match(&text) {
            "HEVC"
        } else if AV1_RE.is_match(&text) {
            "AV1"
        } else if AVC_RE.is_match(&text) {
            "AVC"
        } else {
            "UNKNOWN"
        };

        let (parsed_title, year, season, episodes, rest) = split_title_and_tags(&text);
        let languages = if rest.is_empty() {
            BTreeSet::new()
        } else {
            Self::languages(&rest)
        };
        let audio_tags_ordered = parse_audio_tags_ordered(&rest);
        let audio_channels = parse_audio_channels(&rest);
        let editions = EDITION_PATTERNS
            .iter()
            .filter(|(_, re)| re.is_match(&rest))
            .map(|(label, _)| *label)
            .collect();
        let network = NETWORK_PATTERNS
            .iter()
            .find(|(_, re)| re.is_match(&rest))
            .map(|(label, _)| *label);

        let release_group = Self::release_group(&bounded).or_else(|| {
            ANIME_GROUP_NAME_RE
                .captures(&text)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_owned())
        });

        StreamReleaseFacts {
            raw_title: bounded,
            parsed_title,
            year,
            season,
            episodes,
            resolution,
            quality,
            codec,
            visual,
            audio,
            audio_tags_ordered,
            audio_channels,
            languages,
            release_group,
            editions,
            network,
        }
    }

    pub fn languages(text: &str) -> BTreeSet<&'static str> {
        LANGUAGE_PATTERNS
            .iter()
            .filter(|(_, re)| re.is_match(text))
            .map(|(code, _)| *code)
            .collect()
    }

    /// Extracts release group after stripping video extension and trailing repost tags
    /// (`-xpost`, `-repost`, `-obfuscated`, `[TGx]`, etc.); excludes trailing `WEB-DL`.
    pub fn release_group(name: &str) -> Option<String> {
        let bounded: String = name.chars().take(MAX_RELEASE_NAME_CHARS).collect();
        let mut text = EXTENSION_RE
            .replace(bounded.trim(), "")
            .trim_end_matches(['-', ' '])
            .to_owned();
        loop {
            let shorter = REPOST_RE
                .replace(&text, "")
                .trim_end_matches(['-', ' '])
                .to_owned();
            if shorter == text {
                break;
            }
            text = shorter;
        }
        if ends_with_ignore_ascii_case(&text, "WEB-DL") {
            return None;
        }
        GROUP_RE
            .captures(&text)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned())
    }

    /// Ordered visual tag labels matching `ReleaseNameValues.visualTags`:
    /// `HDR10+` suppresses `HDR10` and `HDR`; `HDR10` suppresses `HDR`.
    pub fn visual_tag_labels(tags: &str) -> Vec<&'static str> {
        let plus = HDR10_PLUS_RE.is_match(tags);
        let hdr10 = !plus && HDR10_RE.is_match(tags);
        let mut out = Vec::new();
        if DV_RE.is_match(tags) {
            out.push(DebridStreamVisualTag::Dv.label());
        }
        if plus {
            out.push(DebridStreamVisualTag::Hdr10Plus.label());
        }
        if hdr10 {
            out.push(DebridStreamVisualTag::Hdr10.label());
        }
        if !plus && !hdr10 && HDR_SIMPLE_RE.is_match(tags) {
            out.push(DebridStreamVisualTag::Hdr.label());
        }
        if HLG_RE.is_match(tags) {
            out.push(DebridStreamVisualTag::Hlg.label());
        }
        if TEN_BIT_RE.is_match(tags) {
            out.push(DebridStreamVisualTag::TenBit.label());
        }
        if IMAX_RE.is_match(tags) {
            out.push(DebridStreamVisualTag::Imax.label());
        }
        if THREE_D_RE.is_match(tags) {
            out.push(DebridStreamVisualTag::ThreeD.label());
        }
        if SDR_RE.is_match(tags) {
            out.push(DebridStreamVisualTag::Sdr.label());
        }
        out
    }
}

fn split_title_and_tags(text: &str) -> (Option<String>, Option<i32>, Option<i32>, Vec<i32>, String) {
    let start = ANIME_GROUP_PREFIX_RE.find(text).map(|m| m.end()).unwrap_or(0);
    let slice = &text[start..];
    let tag_pos = TAG_RE.find(slice).map(|m| start + m.start()).unwrap_or(text.len());

    // Capture start of the year digits themselves (skipping leading non-alnum boundary).
    let year_match = YEAR_RE
        .captures_iter(slice)
        .filter_map(|cap| {
            let group = cap.get(1)?;
            let abs_start = start + group.start();
            if abs_start > start && abs_start < tag_pos {
                Some((abs_start, group.as_str().parse::<i32>().ok()?))
            } else {
                None
            }
        })
        .last();

    let ep_match = EPISODE_RE.captures(slice).and_then(|cap| {
        let g1 = cap.get(1)?;
        // Back up 1 byte for `'s'`/`'S'`.
        let abs_start = start + g1.start().saturating_sub(1);
        if abs_start <= start {
            return None;
        }
        let season = g1.as_str().parse::<i32>().ok()?;
        let first_ep = cap.get(2)?.as_str().parse::<i32>().ok()?;
        let mut eps = vec![first_ep];
        if let Some(extra) = cap.get(3) {
            for m in NUMBER_RE.find_iter(extra.as_str()) {
                if let Ok(n) = m.as_str().parse::<i32>() {
                    eps.push(n);
                }
            }
        }
        Some((abs_start, season, eps))
    });

    let season_pos = SEASON_RE.find(slice).and_then(|m| {
        let leading = m
            .as_str()
            .find(|c: char| c.is_ascii_alphanumeric())
            .unwrap_or(0);
        let abs = start + m.start() + leading;
        (abs > start).then_some(abs)
    });

    let mut cut = tag_pos;
    if let Some((y_pos, _)) = year_match {
        cut = cut.min(y_pos);
    }
    if let Some((e_pos, _, _)) = &ep_match {
        cut = cut.min(*e_pos);
    }
    if let Some(s_pos) = season_pos {
        cut = cut.min(s_pos);
    }

    if cut >= text.len() {
        return (None, None, None, Vec::new(), text.to_owned());
    }

    let raw_title = SEPARATORS_RE.replace_all(&text[start..cut], " ");
    let title = raw_title
        .trim_matches(|c: char| matches!(c, ' ' | '-' | '(' | '['))
        .to_owned();
    let parsed_title = (!title.is_empty()).then_some(title);
    let year = year_match.map(|(_, y)| y);
    let (season, episodes) = ep_match
        .map(|(_, s, eps)| (Some(s), eps))
        .unwrap_or((None, Vec::new()));
    (parsed_title, year, season, episodes, text[cut..].to_owned())
}

fn parse_audio_tags_ordered(tags: &str) -> Vec<&'static str> {
    let found: Vec<DebridStreamAudioTag> = AUDIO_TAG_PATTERNS
        .iter()
        .filter(|(_, re)| re.is_match(tags))
        .map(|(tag, _)| *tag)
        .collect();
    let is_dts = |t: DebridStreamAudioTag| {
        matches!(
            t,
            DebridStreamAudioTag::DtsX
                | DebridStreamAudioTag::DtsHdMa
                | DebridStreamAudioTag::DtsHd
                | DebridStreamAudioTag::DtsEs
                | DebridStreamAudioTag::Dts
        )
    };
    let best_dts = found.iter().copied().find(|&t| is_dts(t));
    let has_dd_plus = found.contains(&DebridStreamAudioTag::DdPlus);
    found
        .into_iter()
        .filter(|&t| {
            if is_dts(t) && Some(t) != best_dts {
                return false;
            }
            if t == DebridStreamAudioTag::Dd && has_dd_plus {
                return false;
            }
            true
        })
        .map(DebridStreamAudioTag::label)
        .collect()
}

fn parse_audio_channels(tags: &str) -> Vec<&'static str> {
    let mut found = BTreeSet::new();
    for cap in CHANNELS_RE.captures_iter(tags) {
        let code = format!("{}{}", &cap[1], &cap[2]);
        let mapped = match code.as_str() {
            "71" => Some(DebridStreamAudioChannel::Ch71),
            "61" => Some(DebridStreamAudioChannel::Ch61),
            "51" => Some(DebridStreamAudioChannel::Ch51),
            "20" => Some(DebridStreamAudioChannel::Ch20),
            _ => None,
        };
        if let Some(ch) = mapped {
            found.insert(ch.label());
        }
    }
    DebridStreamAudioChannel::DEFAULT_ORDER
        .iter()
        .map(|c| c.label())
        .filter(|label| found.contains(label))
        .collect()
}

fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    s.len()
        .checked_sub(suffix.len())
        .and_then(|start| s.as_bytes().get(start..))
        .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_precedence_checks_hdtv_dvd_web_before_cam_and_keeps_dvdscr_and_bdremux() {
        assert_eq!(
            StreamReleaseParser::parse("Show.S01E01.720p.HDTV.TS.x264-GRP.mkv").quality,
            StreamReleaseQuality::Hdtv
        );
        assert_eq!(
            StreamReleaseParser::parse("Movie.2024.DVD.SCR.x264-GRP.mkv").quality,
            StreamReleaseQuality::Dvd
        );
        assert_eq!(
            StreamReleaseParser::parse("Movie.2024.1080p.WEB.TC.x264-GRP.mkv").quality,
            StreamReleaseQuality::WebDl
        );
        assert_eq!(
            StreamReleaseParser::parse("Movie.2024.DVDSCR.x264-GRP.mkv").quality,
            StreamReleaseQuality::Cam
        );
        assert_eq!(
            StreamReleaseParser::parse("Doc.2023.1080p.BDRemux.AVC.TrueHD.7.1-TDD.m2ts").quality,
            StreamReleaseQuality::BluRay
        );
    }
}
