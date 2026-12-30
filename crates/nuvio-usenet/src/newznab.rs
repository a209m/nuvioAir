//! Anti-XXE Newznab client (`P0-13`), `7d` caps cache, parallel ep+season-pack (`2h` cache), and `429`/quota cooldowns.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use nuvio_core::{
    AppError, AppStorage, build_ssrf_http_client, parse_retry_after_ms, read_bounded_bytes,
    validate_url_for_ssrf,
};
use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use reqwest::header::{CACHE_CONTROL, HeaderMap, USER_AGENT};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::models::{
    UsenetIndexer, UsenetSort, UsenetSourceConfiguration, now_epoch_ms, redact_urls, sha256_hex,
};
use crate::ranker::{StreamRankingCandidate, StreamRankingEngineCache, StreamRankingFacts};

pub const MAX_XML_BYTES: usize = 4 * 1024 * 1024;
pub const CAPS_TTL_MS: i64 = 7 * 24 * 3_600 * 1_000;
pub const SEASON_TTL_MS: i64 = 2 * 3_600 * 1_000;
pub const MAX_SEASONS: usize = 50;
pub const MAX_PAGES: usize = 20;
pub const THROTTLE_MS: i64 = 60_000;
pub const MAX_THROTTLE_MS: i64 = 15 * 60_000;
pub const QUOTA_MS: i64 = 30 * 60_000;
pub const EXHAUSTED_MS: i64 = 15 * 60_000;
pub const LEFT_TTL_MS: i64 = 24 * 3_600 * 1_000;
const STATE_RETENTION_MS: i64 = 30 * 24 * 3_600 * 1_000;
const MAX_STATE_ENTRIES: usize = 100;
const MAX_XML_DEPTH: usize = 64;
const MAX_SEASON_SPAN: i32 = 50;
const STATE_CACHE_NAMESPACE: &str = "usenet_indexer_state";
const STATE_CACHE_KEY: &str = "states_v1";

const API_LEFT_HEADERS: [&str; 2] = ["x-ratelimit-daily-remaining", "x-api-remaining"];
const GRABS_LEFT_HEADERS: [&str; 2] = ["x-dnzblimit-daily-remaining", "x-grab-remaining"];

static NON_WORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").expect("valid non-word regex"));
static RESOLUTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^0-9])(2160|1080|720|480|360)p?(?:$|[^0-9])").expect("valid res regex")
});
static FOUR_K_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b4k\b").expect("valid 4k regex"));
static LOW_QUALITY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[ ._-])(?:cam|hdcam|telesync|telecine|hdts|ts|tc|scr|dvdscr)(?:$|[ ._-])")
        .expect("valid low quality regex")
});
static FULL_DISC_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[ ._(\[-])(?:complete[ ._-]+(?:uhd[ ._-]+)?(?:blu-?ray|bd|dvd|mpeg)|bd(?:25|50|66|100)|bdmv|dvd[59]|iso)(?:$|[ ._)\]-])")
        .expect("valid full disc regex")
});
static NOT_DISC_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[ ._-])(?:remux|[xh][ .]?26[45]|av1|re-?encode|[a-z]*rip|web-?dl)(?:$|[ ._-])")
        .expect("valid not disc regex")
});
static RELEASE_YEAR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^\p{L}\p{N}])((?:19|20)\d{2})(?:$|[^\p{L}\p{N}])")
        .expect("valid release year regex")
});
static EP_SXXEXX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)S(\d{1,3})[ ._-]*E(\d{1,3})((?:(?:[ ._]*E|[ ._]*-[ ._]*E?)\d{1,3})+(?:$|[ ._-]))?")
        .expect("valid sxxexx regex")
});
static EP_SXX_X_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^0-9])(\d{1,2})x(\d{1,3})((?:(?:[ ._]*E|[ ._]*-[ ._]*E?)\d{1,3})+(?:$|[ ._-]))?")
        .expect("valid nxn regex")
});
static NEXT_EP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)([ ._]*-[ ._]*E?|[ ._]*E)(\d{1,3})").expect("valid next ep regex")
});
static CLOCK_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[ ._-]*\d{1,2}[ ._:-]\d{2}[ ._-]*[AP]\.?M(?:$|[^A-Z])")
        .expect("valid clock name regex")
});
static SEASON_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[ ._-])(?:S|Season[ ._-]*)(\d{1,3})(?:$|[ ._-])")
        .expect("valid season regex")
});
static SEASON_RANGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[ ._-])(?:S|Season[ ._-]*)(\d{1,3})[ ._]*-[ ._]*(?:S|Season[ ._-]*)?(\d{1,3})(?:$|[ ._-])")
        .expect("valid season range regex")
});
static RELEASE_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[ ._-])(?:(?:2160|1080|720|576|480)[pi]|4k|uhd|web-?dl|web-?rip|blu-?ray|bdrip|hdtv|remux|[xh][ .]?26[45]|hevc|proper|repack)(?:$|[ ._-])")
        .expect("valid release tag regex")
});
static RFC1123_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:[a-z]{3},\s*)?(\d{1,2})\s+([a-z]{3})\s+(\d{4})\s+(\d{2}):(\d{2})(?::(\d{2}))?\s+(GMT|[+-]\d{4})$")
        .expect("valid rfc1123 regex")
});
static ISO_INSTANT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(Z|[+-]\d{2}:\d{2})$")
        .expect("valid iso instant regex")
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewznabError {
    ForbiddenXml(String),
    PayloadTooLarge(usize),
    InvalidXml(String),
    Cooldown { until_ms: i64 },
    QuotaExhausted,
    AuthFailed,
    UnsupportedSearch,
    HttpStatus(u16),
    Network(String),
    InvalidConfig(String),
}

impl std::fmt::Display for NewznabError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ForbiddenXml(msg) => write!(f, "rejected XML: {msg}"),
            Self::PayloadTooLarge(limit) => write!(f, "indexer response exceeds {limit}-byte limit"),
            Self::InvalidXml(msg) => write!(f, "invalid indexer XML: {msg}"),
            Self::Cooldown { until_ms } => write!(f, "indexer cooldown active until {until_ms}"),
            Self::QuotaExhausted => f.write_str("indexer rate limit or quota reached"),
            Self::AuthFailed => f.write_str("indexer authentication failed"),
            Self::UnsupportedSearch => f.write_str("indexer does not support this search"),
            Self::HttpStatus(code) => write!(f, "indexer HTTP {code}"),
            Self::Network(msg) => write!(f, "indexer network error: {msg}"),
            Self::InvalidConfig(msg) => write!(f, "invalid indexer config: {msg}"),
        }
    }
}

impl std::error::Error for NewznabError {}

impl NewznabError {
    pub fn is_search_rejection(&self) -> bool {
        matches!(self, Self::UnsupportedSearch)
            || matches!(self, Self::HttpStatus(code) if (400..=499).contains(code) && !matches!(code, 401 | 403 | 408 | 429))
    }
}

/// Minimal DOM node produced by the streaming anti-XXE `quick-xml` parser.
#[derive(Debug, Clone)]
pub struct XmlElement {
    pub qualified_name: String,
    pub attributes: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<XmlElement>,
}

impl XmlElement {
    pub fn local_name(&self) -> &str {
        self.qualified_name
            .rsplit_once(':')
            .map(|(_, l)| l)
            .unwrap_or(&self.qualified_name)
    }

    pub fn attribute(&self, name: &str) -> &str {
        self.attributes
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }

    pub fn elements_named(&self, name: &str) -> Vec<&XmlElement> {
        let mut out = Vec::new();
        self.collect_matching(&|e| e.qualified_name == name, &mut out);
        out
    }

    pub fn elements_locally_named(&self, name: &str) -> Vec<&XmlElement> {
        let mut out = Vec::new();
        self.collect_matching(&|e| e.local_name() == name, &mut out);
        out
    }

    fn collect_matching<'a>(&'a self, pred: &impl Fn(&XmlElement) -> bool, out: &mut Vec<&'a XmlElement>) {
        for child in &self.children {
            if pred(child) {
                out.push(child);
            }
            child.collect_matching(pred, out);
        }
    }
}

/// Streaming anti-XXE XML parser (`P0-13`).
/// Rejects `<!DOCTYPE`, `<!ENTITY`, unknown entities, and any payload exceeding `4 MiB`.
pub fn parse_xml_anti_xxe(bytes: &[u8]) -> Result<XmlElement, NewznabError> {
    if bytes.len() > MAX_XML_BYTES {
        return Err(NewznabError::PayloadTooLarge(MAX_XML_BYTES));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| NewznabError::InvalidXml("response is not valid UTF-8".to_owned()))?;
    let trimmed = text.strip_prefix('\u{FEFF}').unwrap_or(text);

    let mut reader = Reader::from_str(trimmed);
    reader.config_mut().trim_text(false);

    let mut stack: Vec<XmlElement> = Vec::new();
    let mut root: Option<XmlElement> = None;

    loop {
        match reader.read_event() {
            Ok(Event::DocType(_)) => {
                return Err(NewznabError::ForbiddenXml(
                    "DOCTYPE declarations are forbidden".to_owned(),
                ));
            }
            Ok(Event::Start(e)) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(NewznabError::InvalidXml("XML nesting too deep".to_owned()));
                }
                let el = build_element(&e)?;
                stack.push(el);
            }
            Ok(Event::Empty(e)) => {
                let el = build_element(&e)?;
                attach_element(el, &mut stack, &mut root)?;
            }
            Ok(Event::End(e)) => {
                let end_name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let Some(el) = stack.pop() else {
                    return Err(NewznabError::InvalidXml("unexpected closing tag".to_owned()));
                };
                if el.qualified_name != end_name {
                    return Err(NewznabError::InvalidXml("mismatched closing tag".to_owned()));
                }
                attach_element(el, &mut stack, &mut root)?;
            }
            Ok(Event::Text(e)) => {
                let raw = std::str::from_utf8(e.as_ref())
                    .map_err(|_| NewznabError::InvalidXml("invalid UTF-8 text node".to_owned()))?;
                let decoded = decode_xml_entities(raw)?;
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&decoded);
                } else if !decoded.trim().is_empty() {
                    return Err(NewznabError::InvalidXml("text outside root element".to_owned()));
                }
            }
            Ok(Event::CData(e)) => {
                let raw = std::str::from_utf8(e.as_ref())
                    .map_err(|_| NewznabError::InvalidXml("invalid UTF-8 CDATA".to_owned()))?;
                let Some(top) = stack.last_mut() else {
                    return Err(NewznabError::InvalidXml("CDATA outside root element".to_owned()));
                };
                top.text.push_str(raw);
            }
            Ok(Event::Decl(_)) | Ok(Event::Comment(_)) | Ok(Event::PI(_)) => {}
            Ok(Event::Eof) => break,
            Err(quick_xml::Error::Syntax(quick_xml::errors::SyntaxError::InvalidBangMarkup)) => {
                return Err(NewznabError::ForbiddenXml(
                    "ENTITY/DTD declarations are forbidden".to_owned(),
                ));
            }
            Err(err) => {
                return Err(NewznabError::InvalidXml(err.to_string()));
            }
        }
    }

    if !stack.is_empty() {
        return Err(NewznabError::InvalidXml("unclosed XML element".to_owned()));
    }
    root.ok_or_else(|| NewznabError::InvalidXml("no root element".to_owned()))
}

fn build_element(e: &quick_xml::events::BytesStart<'_>) -> Result<XmlElement, NewznabError> {
    let qualified_name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
    let mut attributes = Vec::new();
    for attr in e.attributes().with_checks(true) {
        let attr = attr.map_err(|err| NewznabError::InvalidXml(err.to_string()))?;
        let key = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
        let raw_val = std::str::from_utf8(attr.value.as_ref())
            .map_err(|_| NewznabError::InvalidXml("invalid UTF-8 attribute".to_owned()))?;
        let val = decode_xml_entities(raw_val)?;
        attributes.push((key, val));
    }
    Ok(XmlElement {
        qualified_name,
        attributes,
        text: String::new(),
        children: Vec::new(),
    })
}

fn attach_element(
    el: XmlElement,
    stack: &mut [XmlElement],
    root: &mut Option<XmlElement>,
) -> Result<(), NewznabError> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(el);
    } else if root.is_none() {
        *root = Some(el);
    } else {
        return Err(NewznabError::InvalidXml("multiple root elements".to_owned()));
    }
    Ok(())
}

fn decode_xml_entities(input: &str) -> Result<String, NewznabError> {
    if !input.contains('&') {
        return Ok(input.to_owned());
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';') else {
            return Err(NewznabError::InvalidXml("unterminated entity reference".to_owned()));
        };
        let entity = &after[..semi];
        out.push(resolve_entity_ref(entity)?);
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn resolve_entity_ref(entity: &str) -> Result<char, NewznabError> {
    if let Some(hex_val) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(hex_val, 16)
            .map_err(|_| NewznabError::ForbiddenXml("invalid hex character reference".to_owned()))?;
        return char::from_u32(code)
            .filter(|&c| c != '\0')
            .ok_or_else(|| NewznabError::ForbiddenXml("invalid code point".to_owned()));
    }
    if let Some(dec_val) = entity.strip_prefix('#') {
        let code = dec_val
            .parse::<u32>()
            .map_err(|_| NewznabError::ForbiddenXml("invalid decimal character reference".to_owned()))?;
        return char::from_u32(code)
            .filter(|&c| c != '\0')
            .ok_or_else(|| NewznabError::ForbiddenXml("invalid code point".to_owned()));
    }
    match entity {
        "lt" => Ok('<'),
        "gt" => Ok('>'),
        "amp" => Ok('&'),
        "quot" => Ok('"'),
        "apos" => Ok('\''),
        other => Err(NewznabError::ForbiddenXml(format!(
            "undefined XML entity '{other}'"
        ))),
    }
}

/// Parses RFC 1123 (`pubDate`/`usenetdate`), ISO-8601 instant, or epoch sec/ms into epoch ms.
pub fn parse_newznab_date(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if let Some(ms) = parse_rfc1123(trimmed) {
        return Some(ms);
    }
    if let Some(caps) = ISO_INSTANT_RE.captures(trimmed) {
        let year = caps[1].parse::<i64>().ok()?;
        let month = caps[2].parse::<u32>().ok()?;
        let day = caps[3].parse::<u32>().ok()?;
        let hour = caps[4].parse::<i64>().ok()?;
        let min = caps[5].parse::<i64>().ok()?;
        let sec = caps[6].parse::<i64>().ok()?;
        if month == 0 || month > 12 || day == 0 || day > days_in_month(year, month) || hour > 23 || min > 59 || sec > 59 {
            return None;
        }
        let zone = &caps[7];
        let offset_min = if zone == "Z" {
            0i64
        } else {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let zh = zone[1..3].parse::<i64>().ok()?;
            let zm = zone[4..6].parse::<i64>().ok()?;
            if zh > 18 || zm > 59 {
                return None;
            }
            sign * (zh * 60 + zm)
        };
        let days = days_from_civil(year, month, day);
        return Some(((days * 86_400 + hour * 3_600 + min * 60 + sec) - offset_min * 60) * 1_000);
    }
    let num = trimmed.parse::<i64>().ok()?;
    if num > 0 && num < i64::MAX / 1_000 {
        Some(if num < 100_000_000_000 {
            num * 1_000
        } else {
            num
        })
    } else {
        None
    }
}

fn parse_rfc1123(value: &str) -> Option<i64> {
    let caps = RFC1123_RE.captures(value)?;
    let day = caps[1].parse::<u32>().ok()?;
    let month = match caps[2].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year = caps[3].parse::<i64>().ok()?;
    let hour = caps[4].parse::<i64>().ok()?;
    let min = caps[5].parse::<i64>().ok()?;
    let sec = caps
        .get(6)
        .map(|m| m.as_str().parse::<i64>().ok())
        .unwrap_or(Some(0))?;
    if hour > 23 || min > 59 || sec > 59 || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let zone = &caps[7];
    let offset_min = if zone.eq_ignore_ascii_case("GMT") {
        0i64
    } else {
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let zh = zone[1..3].parse::<i64>().ok()?;
        let zm = zone[3..5].parse::<i64>().ok()?;
        if zh > 18 || zm > 59 {
            return None;
        }
        sign * (zh * 60 + zm)
    };
    let days = days_from_civil(year, month, day);
    Some(((days * 86_400 + hour * 3_600 + min * 60 + sec) - offset_min * 60) * 1_000)
}

const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewznabCapabilities {
    pub movie_params: Vec<String>,
    pub tv_params: Vec<String>,
    pub search_available: bool,
    pub limit: usize,
}

impl Default for NewznabCapabilities {
    fn default() -> Self {
        Self {
            movie_params: vec!["imdbid".to_owned()],
            tv_params: vec!["imdbid".to_owned(), "season".to_owned(), "ep".to_owned()],
            search_available: true,
            limit: 100,
        }
    }
}

impl NewznabCapabilities {
    pub fn has_movie_param(&self, name: &str) -> bool {
        self.movie_params.iter().any(|p| p == name)
    }

    pub fn has_tv_param(&self, name: &str) -> bool {
        self.tv_params.iter().any(|p| p == name)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UsenetSearchRequest {
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<String>,
    pub tvdb_id: Option<String>,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub series: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsenetRelease {
    pub title: String,
    pub nzb_url: String,
    pub size: i64,
    pub published_at: i64,
    pub indexer_id: String,
    pub indexer_name: String,
    pub passworded: bool,
}

impl UsenetRelease {
    pub fn resolution(&self) -> u32 {
        RESOLUTION_RE
            .captures(&self.title)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u32>().ok())
            .unwrap_or_else(|| if FOUR_K_RE.is_match(&self.title) { 2160 } else { 0 })
    }

    pub fn low_quality(&self) -> bool {
        LOW_QUALITY_RE.is_match(&self.title)
    }

    pub fn full_disc(&self) -> bool {
        FULL_DISC_RE.is_match(&self.title) && !NOT_DISC_RE.is_match(&self.title)
    }

    pub fn pack_seasons(&self) -> Vec<i32> {
        pack_seasons(&self.title)
    }

    pub fn episode_size(&self, season_episodes: Option<&BTreeMap<i32, i32>>) -> i64 {
        let packs = self.pack_seasons();
        if packs.is_empty() || self.size <= 0 {
            return self.size;
        }
        let Some(counts) = season_episodes else {
            return self.size;
        };
        let mut total_eps = 0i64;
        for s in packs {
            match counts.get(&s).copied() {
                Some(n) if n > 0 => total_eps += n as i64,
                _ => return self.size,
            }
        }
        if total_eps > 0 {
            self.size / total_eps
        } else {
            self.size
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewznabPage {
    pub releases: Vec<UsenetRelease>,
    pub total: Option<usize>,
    pub items: usize,
}

/// Extracts `(template, episode_number)` for a single-episode release title (for sibling tracking).
pub fn episode_template(title: &str) -> Option<(String, i32)> {
    let mut matches: Vec<(usize, usize, i32, i32, &str)> = Vec::new();
    for cap in EP_SXXEXX_RE.captures_iter(title) {
        let m = cap.get(0)?;
        let s = cap[1].parse::<i32>().ok()?;
        let e = cap[2].parse::<i32>().ok()?;
        let more = cap.get(3).map(|x| x.as_str()).unwrap_or("");
        matches.push((m.start(), m.end(), s, e, more));
    }
    for cap in EP_SXX_X_RE.captures_iter(title) {
        let m = cap.get(0)?;
        let prefix_offset = m.as_str().find(|c: char| c.is_ascii_digit()).unwrap_or(0);
        let s = cap[1].parse::<i32>().ok()?;
        let e = cap[2].parse::<i32>().ok()?;
        let more = cap.get(3).map(|x| x.as_str()).unwrap_or("");
        matches.push((m.start() + prefix_offset, m.end(), s, e, more));
    }
    if matches.len() != 1 {
        return None;
    }
    let (start, end, season, ep, more) = matches[0];
    let first_end = end.saturating_sub(more.len());
    if !more_episodes(ep, &ep.to_string(), more, &title[first_end..]).is_empty() {
        return None;
    }
    let rest = &title[end..];
    let tags = RELEASE_TAG_RE
        .find(rest)
        .map(|m| &rest[m.start()..])
        .unwrap_or(rest);
    Some((format!("{}S{}E?{}", &title[..start], season, tags), ep))
}

/// Extracts season numbers named by a whole-season pack (empty if an episode number is present).
pub fn pack_seasons(title: &str) -> Vec<i32> {
    if EP_SXXEXX_RE.is_match(title) || EP_SXX_X_RE.is_match(title) {
        return Vec::new();
    }
    let mut seasons = Vec::new();
    for cap in SEASON_RANGE_RE.captures_iter(title) {
        if let (Ok(first), Ok(last)) = (cap[1].parse::<i32>(), cap[2].parse::<i32>()) {
            if last > first && last - first < MAX_SEASON_SPAN {
                for s in first..=last {
                    if !seasons.contains(&s) {
                        seasons.push(s);
                    }
                }
            } else {
                for s in [first, last] {
                    if !seasons.contains(&s) {
                        seasons.push(s);
                    }
                }
            }
        }
    }
    for cap in SEASON_RE.captures_iter(title) {
        if let Ok(s) = cap[1].parse::<i32>()
            && !seasons.contains(&s)
        {
            seasons.push(s);
        }
    }
    seasons
}

fn more_episodes(first: i32, first_str: &str, more: &str, after_first: &str) -> Vec<(i32, bool)> {
    if more.is_empty() || CLOCK_NAME_RE.is_match(after_first) {
        return Vec::new();
    }
    let mut prev = first;
    let mut out = Vec::new();
    for cap in NEXT_EP_RE.captures_iter(more) {
        let sep = &cap[1];
        let num_str = &cap[2];
        let Ok(num) = num_str.parse::<i32>() else {
            break;
        };
        let marked = sep.contains('e') || sep.contains('E');
        if num <= prev || (!marked && num_str.len() < first_str.len()) {
            break;
        }
        out.push((num, sep.contains('-')));
        prev = num;
    }
    out
}

fn release_matches_request(release: &UsenetRelease, req: &UsenetSearchRequest, id_search: bool, require_numbering: bool) -> bool {
    if req.series {
        let mut matched_any_episode = false;
        let mut found_episode_marker = false;
        for (re, is_nxn) in [(&*EP_SXXEXX_RE, false), (&*EP_SXX_X_RE, true)] {
            for cap in re.captures_iter(&release.title) {
                found_episode_marker = true;
                let (Ok(season), Ok(ep_first)) = (cap[1].parse::<i32>(), cap[2].parse::<i32>()) else {
                    continue;
                };
                if req.season != Some(season) {
                    continue;
                }
                let Some(wanted_ep) = req.episode else {
                    continue;
                };
                if wanted_ep == ep_first {
                    matched_any_episode = true;
                } else {
                    let more = cap.get(3).map(|m| m.as_str()).unwrap_or("");
                    let end = cap.get(0).map(|m| m.end()).unwrap_or(0);
                    let first_end = end.saturating_sub(more.len());
                    let mut prev = ep_first;
                    let _ = is_nxn;
                    for (num, ranged) in more_episodes(ep_first, &cap[2], more, &release.title[first_end..]) {
                        if wanted_ep == num || (ranged && wanted_ep >= prev && wanted_ep <= num) {
                            matched_any_episode = true;
                        }
                        prev = num;
                    }
                }
            }
        }
        if found_episode_marker {
            return matched_any_episode;
        }
        let packs = release.pack_seasons();
        if !packs.is_empty() {
            return req.season.is_some_and(|s| packs.contains(&s));
        }
        return id_search && !require_numbering;
    }

    if let Some(year) = req.year {
        let title_words: HashSet<String> = [req.title.as_deref(), req.original_title.as_deref()]
            .into_iter()
            .flatten()
            .flat_map(|t| NON_WORD_RE.split(t).map(|w| w.to_ascii_lowercase()))
            .collect();
        let years: Vec<String> = RELEASE_YEAR_RE
            .captures_iter(&release.title)
            .map(|c| c[1].to_owned())
            .collect();
        let matches_year = years
            .iter()
            .any(|y| y.parse::<i32>().is_ok_and(|n| (year - 1..=year + 1).contains(&n)));
        let contradicts = !matches_year && years.iter().any(|y| !title_words.contains(y));
        if contradicts {
            return false;
        }
    }
    true
}

pub fn parse_capabilities_xml(bytes: &[u8]) -> Result<NewznabCapabilities, NewznabError> {
    let root = parse_xml_anti_xxe(bytes)?;
    check_newznab_error_root(&root)?;
    if root.local_name() != "caps" {
        return Err(NewznabError::InvalidXml(
            "invalid indexer capabilities response".to_owned(),
        ));
    }
    let read_params = |tag: &str| -> Vec<String> {
        let Some(el) = root.elements_named(tag).into_iter().next() else {
            return Vec::new();
        };
        if el.attribute("available") != "yes" {
            return Vec::new();
        }
        el.attribute("supportedParams")
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let limit = root
        .elements_named("limits")
        .into_iter()
        .next()
        .and_then(|e| e.attribute("max").parse::<usize>().ok())
        .map(|n| n.clamp(1, 100))
        .unwrap_or(100);
    let search_available = root
        .elements_named("search")
        .into_iter()
        .next()
        .is_some_and(|e| e.attribute("available") == "yes");
    Ok(NewznabCapabilities {
        movie_params: read_params("movie-search"),
        tv_params: read_params("tv-search"),
        search_available,
        limit,
    })
}

pub fn parse_releases_xml(bytes: &[u8], indexer: &UsenetIndexer) -> Result<NewznabPage, NewznabError> {
    let root = parse_xml_anti_xxe(bytes)?;
    check_newznab_error_root(&root)?;
    if root.local_name() != "rss" {
        return Err(NewznabError::InvalidXml(
            "invalid indexer search response".to_owned(),
        ));
    }
    let endpoint = indexer
        .endpoint_url()
        .ok_or_else(|| NewznabError::InvalidConfig("invalid indexer endpoint".to_owned()))?;
    let items = root.elements_named("item");
    let item_count = items.len();
    let mut releases = Vec::new();
    for item in items {
        let title = item
            .elements_named("title")
            .into_iter()
            .next()
            .map(|e| e.text.trim().to_owned())
            .filter(|s| !s.is_empty());
        let Some(title) = title else {
            continue;
        };
        let mut attrs: HashMap<String, String> = HashMap::new();
        for attr in item.elements_locally_named("attr") {
            attrs.insert(
                attr.attribute("name").to_ascii_lowercase(),
                attr.attribute("value").to_owned(),
            );
        }
        let enclosures = item.elements_named("enclosure");
        let nzb_enclosure = enclosures
            .iter()
            .copied()
            .find(|e| e.attribute("type").to_ascii_lowercase().contains("nzb"));
        let download_raw = nzb_enclosure
            .map(|e| e.attribute("url"))
            .filter(|u| !u.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                if enclosures.is_empty() {
                    item.elements_named("link")
                        .into_iter()
                        .next()
                        .map(|e| e.text.trim().to_owned())
                        .filter(|u| !u.is_empty())
                } else {
                    None
                }
            });
        let Some(raw_url) = download_raw else {
            continue;
        };
        let Ok(resolved) = endpoint.join(&raw_url) else {
            continue;
        };
        if !matches!(resolved.scheme(), "http" | "https") {
            continue;
        }
        let published_at = attrs
            .get("usenetdate")
            .and_then(|s| parse_newznab_date(s))
            .or_else(|| {
                item.elements_named("pubDate")
                    .into_iter()
                    .next()
                    .and_then(|e| parse_newznab_date(&e.text))
            })
            .unwrap_or(0);
        let size = attrs
            .get("size")
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| {
                nzb_enclosure.and_then(|e| e.attribute("length").parse::<i64>().ok())
            })
            .unwrap_or(0)
            .max(0);
        let passworded = attrs
            .get("password")
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "2" | "true" | "yes"));
        releases.push(UsenetRelease {
            title,
            nzb_url: resolved.to_string(),
            size,
            published_at,
            indexer_id: indexer.id.clone(),
            indexer_name: indexer.name.clone(),
            passworded,
        });
    }
    let total = root
        .elements_locally_named("response")
        .into_iter()
        .next()
        .and_then(|e| e.attribute("total").parse::<usize>().ok());
    Ok(NewznabPage {
        releases,
        total,
        items: item_count,
    })
}

fn check_newznab_error_root(root: &XmlElement) -> Result<(), NewznabError> {
    if root.local_name() != "error" {
        return Ok(());
    }
    match root.attribute("code") {
        "429" | "500" | "501" => Err(NewznabError::QuotaExhausted),
        "100" | "101" | "102" => Err(NewznabError::AuthFailed),
        "200" | "201" | "202" | "203" => Err(NewznabError::UnsupportedSearch),
        _ => Err(NewznabError::InvalidXml("indexer returned an API error".to_owned())),
    }
}

pub fn require_search_answer_xml(bytes: &[u8]) -> Result<(), NewznabError> {
    match parse_xml_anti_xxe(bytes) {
        Ok(root) => match check_newznab_error_root(&root) {
            Err(NewznabError::UnsupportedSearch) => Ok(()),
            Err(err) => Err(err),
            Ok(()) if root.local_name() == "rss" => Ok(()),
            Ok(()) => Err(NewznabError::InvalidXml(
                "invalid indexer search response".to_owned(),
            )),
        },
        Err(err) => Err(err),
    }
}

pub fn build_api_url(indexer: &UsenetIndexer, action: &str) -> Result<Url, NewznabError> {
    let mut url = indexer
        .endpoint_url()
        .ok_or_else(|| NewznabError::InvalidConfig("invalid indexer endpoint".to_owned()))?;
    url.query_pairs_mut()
        .append_pair("apikey", &indexer.api_key)
        .append_pair("t", action)
        .append_pair("o", "xml");
    Ok(url)
}

pub fn build_search_url(
    indexer: &UsenetIndexer,
    req: &UsenetSearchRequest,
    caps: &NewznabCapabilities,
    offset: usize,
    whole_season: bool,
) -> Result<Option<Url>, NewznabError> {
    let mut url = build_api_url(indexer, if req.series { "tvsearch" } else { "movie" })?;
    let has_param = |p: &str| {
        if req.series {
            caps.has_tv_param(p)
        } else {
            caps.has_movie_param(p)
        }
    };
    let id_param = if req.series && !(has_param("season") && has_param("ep")) {
        None
    } else if let Some(imdb) = req.imdb_id.as_deref().filter(|s| !s.is_empty())
        && has_param("imdbid")
    {
        Some(("imdbid", imdb.strip_prefix("tt").unwrap_or(imdb)))
    } else if req.series
        && let Some(tvdb) = req.tvdb_id.as_deref().filter(|s| !s.is_empty())
        && has_param("tvdbid")
    {
        Some(("tvdbid", tvdb))
    } else if let Some(tmdb) = req.tmdb_id.as_deref().filter(|s| !s.is_empty())
        && has_param("tmdbid")
    {
        Some(("tmdbid", tmdb))
    } else {
        None
    };

    if whole_season && (!req.series || id_param.is_none()) {
        return Ok(None);
    }

    if let Some((k, v)) = id_param {
        url.query_pairs_mut().append_pair(k, v);
    } else {
        let Some(raw_title) = req.title.as_deref() else {
            return Ok(None);
        };
        let cleaned = NON_WORD_RE.replace_all(raw_title, " ");
        let title = cleaned.trim();
        if title.is_empty() {
            return Ok(None);
        }
        if !has_param("q") {
            if !caps.search_available {
                return Ok(None);
            }
            set_query_param(&mut url, "t", "search");
        }
        let q = if req.series
            && let (Some(s), Some(e)) = (req.season, req.episode)
        {
            format!("{title} S{s:02}E{e:02}")
        } else {
            title.to_owned()
        };
        url.query_pairs_mut().append_pair("q", &q);
        if !req.series
            && let Some(year) = req.year
            && has_param("year")
        {
            url.query_pairs_mut().append_pair("year", &year.to_string());
        }
    }

    if req.series {
        let (Some(season), Some(_episode)) = (req.season, req.episode) else {
            return Ok(None);
        };
        if has_param("season") {
            url.query_pairs_mut()
                .append_pair("season", &season.to_string());
        }
        if has_param("ep")
            && !whole_season
            && let Some(ep) = req.episode
        {
            url.query_pairs_mut().append_pair("ep", &ep.to_string());
        }
    }

    url.query_pairs_mut()
        .append_pair("cat", if req.series { "5000" } else { "2000" })
        .append_pair("limit", &caps.limit.clamp(1, 100).to_string())
        .append_pair("offset", &offset.to_string());
    Ok(Some(url))
}

fn set_query_param(url: &mut Url, key: &str, value: &str) {
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| {
            if k == key {
                (k.into_owned(), value.to_owned())
            } else {
                (k.into_owned(), v.into_owned())
            }
        })
        .collect();
    let mut qp = url.query_pairs_mut();
    qp.clear();
    for (k, v) in pairs {
        qp.append_pair(&k, &v);
    }
}

fn is_id_search(url: &Url) -> bool {
    url.query_pairs()
        .any(|(k, _)| matches!(k.as_ref(), "imdbid" | "tvdbid" | "tmdbid"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UsenetIndexerProblem {
    Unreachable,
    Auth,
    Response,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NewznabIndexerState {
    pub caps: Option<NewznabCapabilities>,
    pub caps_fetched_at: i64,
    pub blocked_until: i64,
    pub touched_at: i64,
    pub problem: Option<UsenetIndexerProblem>,
    pub api_hits_left: Option<u32>,
    pub grabs_left: Option<u32>,
    pub left_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsenetIndexerStatus {
    pub blocked_until: i64,
    pub problem: Option<UsenetIndexerProblem>,
    pub api_hits_left: Option<u32>,
    pub grabs_left: Option<u32>,
    pub left_at: i64,
}

pub trait NewznabStateStore: Send + Sync {
    fn load(&self) -> Result<Option<String>, AppError>;
    fn save(&self, json: &str) -> Result<(), AppError>;
}

#[derive(Debug, Default)]
pub struct MemoryNewznabStateStore {
    raw: Mutex<Option<String>>,
}

impl MemoryNewznabStateStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl NewznabStateStore for MemoryNewznabStateStore {
    fn load(&self) -> Result<Option<String>, AppError> {
        Ok(self.raw.lock().ok().and_then(|g| g.clone()))
    }

    fn save(&self, json: &str) -> Result<(), AppError> {
        if let Ok(mut g) = self.raw.lock() {
            *g = Some(json.to_owned());
        }
        Ok(())
    }
}

/// SQLite-backed indexer capabilities & cooldown store via `AppStorage` global KV.
pub struct SqliteNewznabStateStore {
    storage: Arc<AppStorage>,
}

impl SqliteNewznabStateStore {
    pub fn new(storage: Arc<AppStorage>) -> Self {
        Self { storage }
    }
}

impl NewznabStateStore for SqliteNewznabStateStore {
    fn load(&self) -> Result<Option<String>, AppError> {
        self.storage
            .get_kv(&format!("{STATE_CACHE_NAMESPACE}:{STATE_CACHE_KEY}"))
    }

    fn save(&self, json: &str) -> Result<(), AppError> {
        self.storage
            .set_kv(&format!("{STATE_CACHE_NAMESPACE}:{STATE_CACHE_KEY}"), json)
    }
}

struct CachedSeason {
    fetched_at: i64,
    releases: Vec<UsenetRelease>,
}

struct ClientState {
    states: BTreeMap<String, NewznabIndexerState>,
    loaded: bool,
    corrupt: bool,
    seasons: VecDeque<(String, CachedSeason)>,
}

/// Anti-XXE Newznab HTTP client with `7d` caps cache, `2h` season-pack cache, and quota/429 cooldowns.
pub struct NewznabClient {
    http: reqwest::Client,
    store: Arc<dyn NewznabStateStore>,
    user_agent: Arc<dyn Fn() -> String + Send + Sync>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    allow_private_network: bool,
    inner: Mutex<ClientState>,
    ranking_cache: StreamRankingEngineCache,
}

impl NewznabClient {
    pub fn new(
        store: Arc<dyn NewznabStateStore>,
        allow_private_network: bool,
        user_agent: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Result<Self, AppError> {
        Self::with_clock(store, allow_private_network, user_agent, Arc::new(now_epoch_ms))
    }

    pub fn with_clock(
        store: Arc<dyn NewznabStateStore>,
        allow_private_network: bool,
        user_agent: Arc<dyn Fn() -> String + Send + Sync>,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Result<Self, AppError> {
        let http = build_ssrf_http_client(allow_private_network, false, Duration::from_secs(25))?;
        Ok(Self {
            http,
            store,
            user_agent,
            clock,
            allow_private_network,
            inner: Mutex::new(ClientState {
                states: BTreeMap::new(),
                loaded: false,
                corrupt: false,
                seasons: VecDeque::new(),
            }),
            ranking_cache: StreamRankingEngineCache::new(),
        })
    }

    pub fn status(&self, indexer: &UsenetIndexer) -> UsenetIndexerStatus {
        let now = (self.clock)();
        let key = indexer.state_key();
        let state = self.get_state(&key);
        let fresh = state.left_at > 0 && now.saturating_sub(state.left_at) < LEFT_TTL_MS;
        UsenetIndexerStatus {
            blocked_until: state.blocked_until,
            problem: state.problem,
            api_hits_left: fresh.then_some(state.api_hits_left).flatten(),
            grabs_left: fresh.then_some(state.grabs_left).flatten(),
            left_at: if fresh { state.left_at } else { 0 },
        }
    }

    pub async fn capabilities(
        &self,
        indexer: &UsenetIndexer,
        live: bool,
    ) -> Result<NewznabCapabilities, NewznabError> {
        let now = (self.clock)();
        let key = indexer.state_key();
        let cached = self.get_state(&key);
        if !live
            && let Some(caps) = &cached.caps
            && now.saturating_sub(cached.caps_fetched_at) < CAPS_TTL_MS
        {
            return Ok(caps.clone());
        }
        let url = build_api_url(indexer, "caps")?;
        match self.request_xml(indexer, &url, live, parse_capabilities_xml).await {
            Ok(caps) => {
                let fetched_at = (self.clock)();
                let caps_clone = caps.clone();
                self.update_state(&key, move |s| {
                    s.caps = Some(caps_clone);
                    s.caps_fetched_at = fetched_at;
                });
                Ok(caps)
            }
            Err(err) => {
                if !live && let Some(caps) = cached.caps {
                    Ok(caps)
                } else {
                    Err(err)
                }
            }
        }
    }

    pub async fn verify(&self, indexer: &UsenetIndexer) -> Result<(), NewznabError> {
        self.capabilities(indexer, true).await?;
        let mut latest = build_api_url(indexer, "search")?;
        latest.query_pairs_mut().append_pair("limit", "1");
        self.request_xml(indexer, &latest, true, require_search_answer_xml)
            .await
    }

    /// Runs episode search and whole-season pack search in parallel and merges distinct releases.
    pub async fn search(
        &self,
        indexer: &UsenetIndexer,
        req: &UsenetSearchRequest,
        caps: &NewznabCapabilities,
        results_limit: usize,
    ) -> Result<Vec<UsenetRelease>, NewznabError> {
        let ep_url = build_search_url(indexer, req, caps, 0, false)?;
        let season_fut = async {
            let list = self.season_releases(indexer, req, caps, results_limit).await?;
            Ok::<Vec<UsenetRelease>, NewznabError>(
                list.into_iter()
                    .filter(|r| release_matches_request(r, req, true, true))
                    .collect(),
            )
        };
        let episode_fut = async {
            let Some(url) = ep_url.clone() else {
                return Ok::<Option<Vec<UsenetRelease>>, NewznabError>(None);
            };
            let id_search = is_id_search(&url);
            let pages = self
                .fetch_pages(indexer, &url, req, caps, results_limit, false)
                .await?;
            let filtered = pages
                .into_iter()
                .filter(|r| release_matches_request(r, req, id_search, false))
                .collect();
            Ok(Some(filtered))
        };

        let (ep_res, season_res) = tokio::join!(episode_fut, season_fut);
        match (ep_res, season_res) {
            (Ok(Some(mut ep)), Ok(season)) => {
                let mut seen: HashSet<String> = ep.iter().map(|r| r.nzb_url.clone()).collect();
                for rel in season {
                    if seen.insert(rel.nzb_url.clone()) {
                        ep.push(rel);
                    }
                }
                Ok(ep)
            }
            (Ok(Some(ep)), Err(_)) => Ok(ep),
            (Ok(None), Ok(season)) => Ok(season),
            (Ok(None), Err(err)) => Err(err),
            (Err(_), Ok(season)) if !season.is_empty() => Ok(season),
            (Err(err), _) => Err(err),
        }
    }

    /// Searches all enabled indexers concurrently, or priority tier-by-tier when `indexer_fallback` is true.
    pub async fn search_all(
        &self,
        config: &UsenetSourceConfiguration,
        req: &UsenetSearchRequest,
    ) -> Result<Vec<UsenetRelease>, NewznabError> {
        let mut enabled: Vec<&UsenetIndexer> = config.indexers.iter().filter(|i| i.enabled).collect();
        enabled.sort_by_key(|i| i.priority);
        if enabled.is_empty() {
            return Ok(Vec::new());
        }

        if config.indexer_fallback {
            let mut idx = 0;
            while idx < enabled.len() {
                let tier_prio = enabled[idx].priority;
                let mut end = idx;
                while end < enabled.len() && enabled[end].priority == tier_prio {
                    end += 1;
                }
                let tier_releases = self.search_batch(&enabled[idx..end], config, req).await;
                if !tier_releases.is_empty() {
                    return Ok(tier_releases);
                }
                idx = end;
            }
            Ok(Vec::new())
        } else {
            Ok(self.search_batch(&enabled, config, req).await)
        }
    }

    async fn search_batch(
        &self,
        indexers: &[&UsenetIndexer],
        config: &UsenetSourceConfiguration,
        req: &UsenetSearchRequest,
    ) -> Vec<UsenetRelease> {
        let futs = indexers.iter().map(|indexer| {
            let limit = config.indexer_results_for(indexer);
            async move {
                let caps = self.capabilities(indexer, false).await?;
                self.search(indexer, req, &caps, limit).await
            }
        });
        let mut combined = Vec::new();
        for res in futures_join_all(futs).await {
            if let Ok(list) = res {
                combined.extend(list);
            }
        }
        combined
    }

    pub fn without_duplicates(
        &self,
        releases: Vec<UsenetRelease>,
        config: &UsenetSourceConfiguration,
        season_episodes: Option<&BTreeMap<i32, i32>>,
        series: bool,
    ) -> Vec<UsenetRelease> {
        let order: HashMap<&str, usize> = config
            .indexers
            .iter()
            .enumerate()
            .map(|(i, idx)| (idx.id.as_str(), i))
            .collect();
        let mut groups: HashMap<String, Vec<UsenetRelease>> = HashMap::new();
        let mut keys_order = Vec::new();
        for rel in releases {
            let key = NON_WORD_RE
                .replace_all(&rel.title.to_ascii_lowercase(), " ")
                .trim()
                .to_owned();
            if !groups.contains_key(&key) {
                keys_order.push(key.clone());
            }
            groups.entry(key).or_default().push(rel);
        }
        let mut out = Vec::with_capacity(keys_order.len());
        for key in keys_order {
            let Some(copies) = groups.remove(&key) else {
                continue;
            };
            let eligible: Vec<UsenetRelease> = copies
                .iter()
                .filter(|r| !self.arrange(vec![(*r).clone()], config, season_episodes, series, |_| 0).is_empty())
                .cloned()
                .collect();
            let pool = if eligible.is_empty() { copies } else { eligible };
            if let Some(best) = pool
                .into_iter()
                .min_by_key(|r| order.get(r.indexer_id.as_str()).copied().unwrap_or(usize::MAX))
            {
                out.push(best);
            }
        }
        out
    }

    pub fn arrange<F>(
        &self,
        releases: Vec<UsenetRelease>,
        config: &UsenetSourceConfiguration,
        season_episodes: Option<&BTreeMap<i32, i32>>,
        series: bool,
        rank_fn: F,
    ) -> Vec<UsenetRelease>
    where
        F: Fn(&UsenetRelease) -> i32,
    {
        let now = (self.clock)();
        let priorities: HashMap<&str, usize> = config
            .indexers
            .iter()
            .map(|i| (i.id.as_str(), i.priority as usize))
            .collect();
        let filtered: Vec<UsenetRelease> = releases
            .into_iter()
            .filter(|r| {
                !r.passworded
                    && (!config.exclude_low_quality || !r.low_quality())
                    && (!config.exclude_full_disc || !r.full_disc())
                    && (config.min_resolution == 0 || r.resolution() >= config.min_resolution)
                    && (config.max_size_gb == 0 || {
                        let ep_sz = r.episode_size(season_episodes);
                        ep_sz > 0
                            && ep_sz <= (config.max_size_gb as i64) * 1024 * 1024 * 1024
                    })
                    && (config.max_age_days == 0
                        || (r.published_at > 0
                            && now.saturating_sub(r.published_at)
                                <= (config.max_age_days as i64) * 86_400_000))
            })
            .collect();

        let mut seen_urls = HashSet::new();
        let unique: Vec<UsenetRelease> = filtered
            .into_iter()
            .filter(|r| seen_urls.insert(r.nzb_url.clone()))
            .collect();

        if let Some(profile) = config.ranking.profile()
            && let Ok(engine) = self.ranking_cache.get_or_compile(&profile)
        {
            let candidates = unique
                .into_iter()
                .map(|rel| {
                    let mut facts = StreamRankingFacts::parse(&rel.title);
                    let packs = rel.pack_seasons();
                    let per_ep_known = packs.is_empty()
                        || packs
                            .iter()
                            .all(|s| season_episodes.and_then(|m| m.get(s)).is_some_and(|&n| n > 0));
                    let ep_sz = rel.episode_size(season_episodes);
                    facts.size_bytes = (ep_sz > 0 && per_ep_known).then_some(ep_sz);
                    facts.published_at = (rel.published_at > 0).then_some(rel.published_at);
                    facts.indexer = rel.indexer_name.clone();
                    facts.media_type = if series { "series" } else { "movie" }.to_owned();
                    let reliability = rank_fn(&rel);
                    let indexer_order = priorities
                        .get(rel.indexer_id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX);
                    let key = rel.nzb_url.clone();
                    StreamRankingCandidate {
                        value: rel,
                        facts,
                        key,
                        reliability,
                        indexer_order,
                    }
                })
                .collect();
            return engine
                .rank(candidates, now)
                .into_iter()
                .take(config.result_limit())
                .map(|r| r.candidate.value)
                .collect();
        }

        let mut sorted = unique;
        sorted.sort_by(|a, b| {
            let mut cmp = rank_fn(a).cmp(&rank_fn(b));
            if cmp == std::cmp::Ordering::Equal {
                cmp = match config.sort {
                    UsenetSort::Quality => b.resolution().cmp(&a.resolution()).then_with(|| {
                        crate::ranker::StreamRankingEngine::size_as_shown(b.episode_size(season_episodes))
                            .cmp(&crate::ranker::StreamRankingEngine::size_as_shown(a.episode_size(season_episodes)))
                    }),
                    UsenetSort::Largest => {
                        crate::ranker::StreamRankingEngine::size_as_shown(b.episode_size(season_episodes))
                            .cmp(&crate::ranker::StreamRankingEngine::size_as_shown(a.episode_size(season_episodes)))
                    }
                    UsenetSort::Smallest => {
                        let sa = a.episode_size(season_episodes);
                        let sb = b.episode_size(season_episodes);
                        let va = if sa > 0 { crate::ranker::StreamRankingEngine::size_as_shown(sa) } else { i64::MAX };
                        let vb = if sb > 0 { crate::ranker::StreamRankingEngine::size_as_shown(sb) } else { i64::MAX };
                        va.cmp(&vb)
                    }
                    UsenetSort::Newest => b.published_at.cmp(&a.published_at),
                    UsenetSort::Indexer => {
                        let pa = priorities.get(a.indexer_id.as_str()).copied().unwrap_or(usize::MAX);
                        let pb = priorities.get(b.indexer_id.as_str()).copied().unwrap_or(usize::MAX);
                        pa.cmp(&pb)
                    }
                };
            }
            if cmp == std::cmp::Ordering::Equal {
                let pa = priorities.get(a.indexer_id.as_str()).copied().unwrap_or(usize::MAX);
                let pb = priorities.get(b.indexer_id.as_str()).copied().unwrap_or(usize::MAX);
                cmp = pa.cmp(&pb);
            }
            if cmp == std::cmp::Ordering::Equal {
                cmp = b.resolution().cmp(&a.resolution());
            }
            if cmp == std::cmp::Ordering::Equal {
                cmp = b
                    .episode_size(season_episodes)
                    .cmp(&a.episode_size(season_episodes));
            }
            if cmp == std::cmp::Ordering::Equal {
                cmp = a.title.cmp(&b.title).then_with(|| a.nzb_url.cmp(&b.nzb_url));
            }
            cmp
        });
        sorted.truncate(config.result_limit());
        sorted
    }

    async fn season_releases(
        &self,
        indexer: &UsenetIndexer,
        req: &UsenetSearchRequest,
        caps: &NewznabCapabilities,
        results_limit: usize,
    ) -> Result<Vec<UsenetRelease>, NewznabError> {
        let Some(url) = build_search_url(indexer, req, caps, 0, true)? else {
            return Ok(Vec::new());
        };
        let cache_key = format!("{}#{results_limit}", sha256_hex(url.as_str()));
        let now = (self.clock)();
        if let Ok(mut guard) = self.inner.lock()
            && let Some(pos) = guard.seasons.iter().position(|(k, _)| k == &cache_key)
        {
            let entry = guard.seasons.remove(pos).expect("index verified");
            if now.saturating_sub(entry.1.fetched_at) < SEASON_TTL_MS {
                let reused: Vec<UsenetRelease> = entry
                    .1
                    .releases
                    .iter()
                    .map(|r| {
                        let mut copy = r.clone();
                        copy.indexer_id = indexer.id.clone();
                        copy.indexer_name = indexer.name.clone();
                        copy
                    })
                    .collect();
                guard.seasons.push_back(entry);
                return Ok(reused);
            }
        }

        let releases = match self
            .fetch_pages(indexer, &url, req, caps, results_limit, true)
            .await
        {
            Ok(list) => list,
            Err(err) if err.is_search_rejection() => Vec::new(),
            Err(err) => return Err(err),
        };
        if let Ok(mut guard) = self.inner.lock() {
            guard.seasons.retain(|(k, _)| k != &cache_key);
            guard.seasons.push_back((
                cache_key,
                CachedSeason {
                    fetched_at: (self.clock)(),
                    releases: releases.clone(),
                },
            ));
            while guard.seasons.len() > MAX_SEASONS {
                guard.seasons.pop_front();
            }
        }
        Ok(releases)
    }

    async fn fetch_pages(
        &self,
        indexer: &UsenetIndexer,
        first_url: &Url,
        req: &UsenetSearchRequest,
        caps: &NewznabCapabilities,
        results_limit: usize,
        whole_season: bool,
    ) -> Result<Vec<UsenetRelease>, NewznabError> {
        let page_cap = caps.limit.clamp(1, 100);
        let mut releases = Vec::new();
        let mut seen_urls = HashSet::new();
        let mut seen_pages = HashSet::new();
        let mut offset = 0usize;
        let mut pages_fetched = 0usize;

        while pages_fetched < MAX_PAGES && (results_limit == 0 || offset < results_limit) {
            pages_fetched += 1;
            let page_size = if results_limit == 0 {
                page_cap
            } else {
                page_cap.min(results_limit - offset)
            };
            let mut next_url = if offset == 0 {
                first_url.clone()
            } else {
                match build_search_url(indexer, req, caps, offset, whole_season)? {
                    Some(u) => u,
                    None => break,
                }
            };
            set_query_param(&mut next_url, "limit", &page_size.to_string());
            let answer = self
                .request_xml(indexer, &next_url, false, |bytes| {
                    let page = parse_releases_xml(bytes, indexer)?;
                    let fp = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(bytes));
                    Ok((page, fp))
                })
                .await;
            let (page, fingerprint) = match answer {
                Ok(pair) => pair,
                Err(err) if offset == 0 => return Err(err),
                Err(_) => break,
            };
            if page.items == 0 || !seen_pages.insert(fingerprint) {
                break;
            }
            let had_items = !page.releases.is_empty();
            let fresh: Vec<UsenetRelease> = page
                .releases
                .into_iter()
                .filter(|r| seen_urls.insert(r.nzb_url.clone()))
                .collect();
            if had_items && fresh.is_empty() {
                break;
            }
            if results_limit == 0 {
                releases.extend(fresh);
            } else {
                releases.extend(fresh.into_iter().take(page_size));
            }
            let Some(next_offset) = offset.checked_add(page_size) else {
                break;
            };
            offset = next_offset;
            let done = match page.total {
                Some(total) => offset >= total,
                None => page.items < page_size,
            };
            if done {
                break;
            }
        }
        Ok(releases)
    }

    async fn request_xml<T, F>(
        &self,
        indexer: &UsenetIndexer,
        url: &Url,
        ignore_cooldown: bool,
        parse: F,
    ) -> Result<T, NewznabError>
    where
        F: FnOnce(&[u8]) -> Result<T, NewznabError>,
    {
        let key = indexer.state_key();
        let now = (self.clock)();
        let blocked_until = self.get_state(&key).blocked_until;
        if !ignore_cooldown && blocked_until > now {
            return Err(NewznabError::Cooldown {
                until_ms: blocked_until,
            });
        }

        validate_url_for_ssrf(url.as_str(), self.allow_private_network).map_err(|e| {
            NewznabError::Network(indexer.scrub_api_key(&redact_urls(&e.to_string())))
        })?;

        let response = self
            .http
            .get(url.as_str())
            .header(USER_AGENT, (self.user_agent)())
            .header(CACHE_CONTROL, "no-store")
            .send()
            .await
            .map_err(|_| {
                self.note_problem(&key, Some(UsenetIndexerProblem::Unreachable));
                NewznabError::Network(format!(
                    "could not reach indexer {}",
                    indexer.redacted_key_token()
                ))
            })?;

        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let retry_after_ms = header_retry_after_ms(&headers, (self.clock)());

        if status == 429 {
            let dur = retry_after_ms
                .map(|ms| ms.clamp(0, MAX_THROTTLE_MS))
                .unwrap_or(THROTTLE_MS);
            return Err(self.apply_cooldown(&key, dur));
        }

        let bytes = read_bounded_bytes(response, MAX_XML_BYTES).await.map_err(|e| {
            let msg = indexer.scrub_api_key(&redact_urls(&e.to_string()));
            if msg.contains("limit") || msg.contains("exceeds") {
                NewznabError::PayloadTooLarge(MAX_XML_BYTES)
            } else {
                NewznabError::Network(msg)
            }
        })?;

        if !(200..=299).contains(&status) {
            if let Ok(root) = parse_xml_anti_xxe(&bytes) {
                match check_newznab_error_root(&root) {
                    Err(NewznabError::QuotaExhausted) => {
                        let dur = retry_after_ms
                            .map(|ms| ms.clamp(0, MAX_THROTTLE_MS))
                            .unwrap_or(QUOTA_MS);
                        return Err(self.apply_cooldown(&key, dur));
                    }
                    Err(NewznabError::AuthFailed) => {
                        self.note_problem(&key, Some(UsenetIndexerProblem::Auth));
                        return Err(NewznabError::AuthFailed);
                    }
                    _ => {}
                }
            }
            if status == 401 || status == 403 {
                self.note_problem(&key, Some(UsenetIndexerProblem::Auth));
                return Err(NewznabError::AuthFailed);
            }
            return Err(NewznabError::HttpStatus(status));
        }

        match parse(&bytes) {
            Ok(val) => {
                let api_left = remaining_header(&headers, &API_LEFT_HEADERS);
                let grabs_left = remaining_header(&headers, &GRABS_LEFT_HEADERS);
                if api_left == Some(0) || grabs_left == Some(0) {
                    let _ = self.apply_cooldown(&key, EXHAUSTED_MS);
                }
                if api_left.is_some() || grabs_left.is_some() {
                    let left_at = (self.clock)();
                    self.update_state(&key, move |s| {
                        s.problem = None;
                        s.api_hits_left = api_left;
                        s.grabs_left = grabs_left;
                        s.left_at = left_at;
                    });
                } else {
                    self.note_problem(&key, None);
                }
                Ok(val)
            }
            Err(NewznabError::QuotaExhausted) => {
                let dur = retry_after_ms
                    .map(|ms| ms.clamp(0, MAX_THROTTLE_MS))
                    .unwrap_or(QUOTA_MS);
                Err(self.apply_cooldown(&key, dur))
            }
            Err(NewznabError::AuthFailed) => {
                self.note_problem(&key, Some(UsenetIndexerProblem::Auth));
                Err(NewznabError::AuthFailed)
            }
            Err(err) => {
                self.note_problem(&key, Some(UsenetIndexerProblem::Response));
                Err(err)
            }
        }
    }

    fn apply_cooldown(&self, key: &str, duration_ms: i64) -> NewznabError {
        let now = (self.clock)();
        let target = now.saturating_add(duration_ms.max(0));
        let mut final_until = target;
        self.update_state(key, |s| {
            s.blocked_until = s.blocked_until.max(target);
            final_until = s.blocked_until;
        });
        NewznabError::Cooldown {
            until_ms: final_until,
        }
    }

    fn note_problem(&self, key: &str, problem: Option<UsenetIndexerProblem>) {
        if self.get_state(key).problem != problem {
            self.update_state(key, |s| s.problem = problem);
        }
    }

    fn get_state(&self, key: &str) -> NewznabIndexerState {
        let Ok(mut guard) = self.inner.lock() else {
            return NewznabIndexerState::default();
        };
        self.ensure_loaded(&mut guard);
        guard.states.get(key).cloned().unwrap_or_default()
    }

    fn update_state(&self, key: &str, f: impl FnOnce(&mut NewznabIndexerState)) {
        let now = (self.clock)();
        let serialized = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            self.ensure_loaded(&mut guard);
            let entry = guard.states.entry(key.to_owned()).or_default();
            f(entry);
            entry.touched_at = now;
            guard
                .states
                .retain(|_, s| now.saturating_sub(s.touched_at) <= STATE_RETENTION_MS);
            while guard.states.len() > MAX_STATE_ENTRIES {
                let Some(oldest) = guard
                    .states
                    .iter()
                    .min_by_key(|(_, s)| s.touched_at)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                guard.states.remove(&oldest);
            }
            if guard.corrupt {
                tracing::warn!("skipping save to corrupt newznab state store to preserve original data");
                return;
            }
            serde_json::to_string(&guard.states).ok()
        };
        if let Some(json) = serialized {
            let _ = self.store.save(&json);
        }
    }

    fn ensure_loaded(&self, state: &mut ClientState) {
        if state.loaded {
            return;
        }
        match self.store.load() {
            Ok(Some(raw)) if !raw.trim().is_empty() => match serde_json::from_str::<BTreeMap<String, NewznabIndexerState>>(&raw) {
                Ok(parsed) => {
                    state.states = parsed;
                }
                Err(err) => {
                    tracing::warn!("newznab indexer state store contains corrupt JSON; preserving stored payload: {err}");
                    state.corrupt = true;
                }
            },
            Ok(_) => {}
            Err(err) => {
                tracing::warn!("failed loading newznab indexer state store: {err}");
            }
        }
        state.loaded = true;
    }
}

fn remaining_header(headers: &HeaderMap, names: &[&str]) -> Option<u32> {
    names.iter().find_map(|name| {
        headers
            .get(*name)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u32>().ok())
    })
}

fn header_retry_after_ms(headers: &HeaderMap, now_ms: i64) -> Option<i64> {
    let raw = headers.get("retry-after")?.to_str().ok()?;
    let now_sys = std::time::UNIX_EPOCH + Duration::from_millis(now_ms.max(0) as u64);
    let ms = parse_retry_after_ms(raw, now_sys)?;
    (ms > 0).then_some(ms.min(i64::MAX as u64) as i64)
}

async fn futures_join_all<F>(futs: impl IntoIterator<Item = F>) -> Vec<F::Output>
where
    F: std::future::Future,
{
    let mut pending: Vec<Option<std::pin::Pin<Box<F>>>> =
        futs.into_iter().map(|f| Some(Box::pin(f))).collect();
    let mut results: Vec<Option<F::Output>> = (0..pending.len()).map(|_| None).collect();

    std::future::poll_fn(|cx| {
        let mut all_done = true;
        for (slot, out) in pending.iter_mut().zip(results.iter_mut()) {
            if let Some(fut) = slot.as_mut() {
                match fut.as_mut().poll(cx) {
                    std::task::Poll::Ready(val) => {
                        *out = Some(val);
                        *slot = None;
                    }
                    std::task::Poll::Pending => {
                        all_done = false;
                    }
                }
            }
        }
        if all_done {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;

    results.into_iter().flatten().collect()
}

pub fn newznab_state_key_hash(endpoint: &str, api_key: &str) -> String {
    sha256_hex(&format!("{endpoint}\n{api_key}"))
}
