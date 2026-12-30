//! `P0-11` Watch Party stream-sharing security guard and log/Debug redaction.
//!
//! [`ShareableTarget`] makes unshareable media-server, loopback, private-network,
//! userinfo-bearing, or credential-bearing streams unrepresentable when publishing
//! playback streams to a Watch Party room.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;

use nuvio_core::redact::redact_sensitive;
use nuvio_core::ssrf::is_blocked_ip;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::{Host, Url};

/// Case-insensitive sensitive query parameter names that must never be shared.
pub const SENSITIVE_QUERY_PARAMS: &[&str] = &[
    "token",
    "api_key",
    "apikey",
    "x-plex-token",
    "x-emby-token",
    "x-mediabrowser-token",
    "auth",
    "sig",
    "signature",
    "key",
    "secret",
    "password",
    "passwd",
    "access_token",
    "refresh_token",
    "session",
    "x-amz-signature",
    "x-amz-security-token",
    "x-amz-credential",
    "x-goog-signature",
    "x-goog-credential",
    "jwt",
    "passkey",
];

const SENSITIVE_HEADER_NAMES: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "apikey",
    "x-plex-token",
    "x-emby-token",
    "x-mediabrowser-token",
    "x-auth-token",
    "x-access-token",
    "x-session-token",
    "private-token",
    "x-csrf-token",
    "x-xsrf-token",
    "www-authenticate",
];

const SENSITIVE_HEADER_SUFFIXES: &[&str] = &[
    "-token",
    "-api-key",
    "-apikey",
    "-secret",
    "-auth",
    "-cookie",
    "-signature",
];

const LOCAL_HOSTNAMES: &[&str] = &[
    "localhost",
    "local",
    "internal",
    "ip6-localhost",
    "ip6-loopback",
];

/// Reason a candidate stream was rejected by [`ShareableTarget`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareRejectReason {
    ServerTarget,
    InvalidUrl(String),
    DisallowedScheme(String),
    ContainsUserinfo,
    PrivateOrLoopbackHost(String),
    SensitiveQueryParam(String),
    InvalidMagnet(String),
}

impl fmt::Display for ShareRejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ServerTarget => write!(f, "media server streams cannot be shared"),
            Self::InvalidUrl(msg) => write!(f, "invalid stream URL: {msg}"),
            Self::DisallowedScheme(scheme) => write!(f, "disallowed URL scheme: {scheme}"),
            Self::ContainsUserinfo => write!(f, "stream URL must not contain userinfo"),
            Self::PrivateOrLoopbackHost(host) => {
                write!(f, "stream host is non-public/loopback: {host}")
            }
            Self::SensitiveQueryParam(param) => {
                write!(f, "stream URL contains sensitive query parameter: {param}")
            }
            Self::InvalidMagnet(msg) => write!(f, "invalid magnet URI: {msg}"),
        }
    }
}

impl std::error::Error for ShareRejectReason {}

/// Unvalidated candidate stream passed into [`ShareableTarget::try_from`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamShareCandidate {
    pub media_key: String,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub response_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub addon_name: String,
    #[serde(default)]
    pub addon_id: String,
    #[serde(default)]
    pub addon_logo: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub video_size: Option<i64>,
    #[serde(default)]
    pub binge_group: Option<String>,
    #[serde(default)]
    pub stream_type: Option<String>,
    #[serde(default)]
    pub badges: Vec<Value>,
    #[serde(default)]
    pub clear_keys: Option<String>,
    #[serde(default)]
    pub is_server_target: bool,
}

impl fmt::Debug for StreamShareCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamShareCandidate")
            .field("media_key", &self.media_key)
            .field("url", &redact_party_log_str(&self.url))
            .field("headers", &redact_header_map(&self.headers))
            .field("response_headers", &redact_header_map(&self.response_headers))
            .field("name", &self.name)
            .field(
                "description",
                &self.description.as_deref().map(redact_party_log_str),
            )
            .field("addon_name", &self.addon_name)
            .field("addon_id", &self.addon_id)
            .field("addon_logo", &self.addon_logo.as_deref().map(redact_party_log_str))
            .field("filename", &self.filename)
            .field("video_size", &self.video_size)
            .field("binge_group", &self.binge_group)
            .field("stream_type", &self.stream_type)
            .field("badges_count", &self.badges.len())
            .field("clear_keys", &self.clear_keys.as_ref().map(|_| "[REDACTED]"))
            .field("is_server_target", &self.is_server_target)
            .finish()
    }
}

/// Wire DTO matching Kotlin `PartyStream` (`PartyModels.kt:41-61`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyStream {
    pub media_key: String,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub response_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub addon_name: String,
    #[serde(default)]
    pub addon_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addon_logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binge_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_type: Option<String>,
    #[serde(default)]
    pub badges: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_keys: Option<String>,
}

impl fmt::Debug for PartyStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PartyStream")
            .field("media_key", &self.media_key)
            .field("url", &redact_party_log_str(&self.url))
            .field("headers", &redact_header_map(&self.headers))
            .field("response_headers", &redact_header_map(&self.response_headers))
            .field("name", &self.name)
            .field(
                "description",
                &self.description.as_deref().map(redact_party_log_str),
            )
            .field("addon_name", &self.addon_name)
            .field("addon_id", &self.addon_id)
            .field("addon_logo", &self.addon_logo.as_deref().map(redact_party_log_str))
            .field("filename", &self.filename)
            .field("video_size", &self.video_size)
            .field("binge_group", &self.binge_group)
            .field("stream_type", &self.stream_type)
            .field("badges_count", &self.badges.len())
            .field("clear_keys", &self.clear_keys.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

/// Validated, share-safe Watch Party stream target.
///
/// Only constructible via [`TryFrom<StreamShareCandidate>`] or
/// [`ShareableTarget::try_from_stream`], preventing unshareable streams from
/// reaching Watch Party broadcast paths at compile time.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ShareableTarget(PartyStream);

impl ShareableTarget {
    /// Validates a received wire [`PartyStream`] (e.g., from a host `stream` broadcast).
    pub fn try_from_stream(
        stream: PartyStream,
        is_server_target: bool,
    ) -> Result<Self, ShareRejectReason> {
        let candidate = StreamShareCandidate {
            media_key: stream.media_key,
            url: stream.url,
            headers: stream.headers,
            response_headers: stream.response_headers,
            name: stream.name,
            description: stream.description,
            addon_name: stream.addon_name,
            addon_id: stream.addon_id,
            addon_logo: stream.addon_logo,
            filename: stream.filename,
            video_size: stream.video_size,
            binge_group: stream.binge_group,
            stream_type: stream.stream_type,
            badges: stream.badges,
            clear_keys: stream.clear_keys,
            is_server_target,
        };
        Self::try_from(candidate)
    }

    pub fn as_party_stream(&self) -> &PartyStream {
        &self.0
    }

    pub fn into_party_stream(self) -> PartyStream {
        self.0
    }

    pub fn url(&self) -> &str {
        &self.0.url
    }

    pub fn media_key(&self) -> &str {
        &self.0.media_key
    }
}

impl TryFrom<StreamShareCandidate> for ShareableTarget {
    type Error = ShareRejectReason;

    fn try_from(candidate: StreamShareCandidate) -> Result<Self, Self::Error> {
        if candidate.is_server_target {
            return Err(ShareRejectReason::ServerTarget);
        }
        let validated_url = validate_shareable_url(&candidate.url)?;
        let headers = strip_sensitive_headers(candidate.headers);
        let response_headers = strip_sensitive_headers(candidate.response_headers);
        Ok(Self(PartyStream {
            media_key: candidate.media_key,
            url: validated_url,
            headers,
            response_headers,
            name: candidate.name,
            description: candidate.description,
            addon_name: candidate.addon_name,
            addon_id: candidate.addon_id,
            addon_logo: candidate.addon_logo,
            filename: candidate.filename,
            video_size: candidate.video_size,
            binge_group: candidate.binge_group,
            stream_type: candidate.stream_type,
            badges: candidate.badges,
            clear_keys: candidate.clear_keys,
        }))
    }
}

impl fmt::Debug for ShareableTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ShareableTarget").field(&self.0).finish()
    }
}

/// Validates that `raw_url` is a public `http`/`https` URL or a public `magnet:` URI
/// without userinfo, private/loopback/IPv4-mapped hosts, or sensitive query parameters.
pub fn validate_shareable_url(raw_url: &str) -> Result<String, ShareRejectReason> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(ShareRejectReason::InvalidUrl(
            "empty URL or contains control characters".to_owned(),
        ));
    }
    let without_fragment = trimmed.split_once('#').map_or(trimmed, |(base, _)| base);
    let parsed = Url::parse(without_fragment)
        .map_err(|e| ShareRejectReason::InvalidUrl(e.to_string()))?;
    match parsed.scheme() {
        "http" | "https" => {
            validate_http_url(&parsed, without_fragment)?;
            Ok(without_fragment.to_owned())
        }
        "magnet" => {
            validate_magnet_url(&parsed)?;
            Ok(without_fragment.to_owned())
        }
        other => Err(ShareRejectReason::DisallowedScheme(other.to_owned())),
    }
}

/// Returns `true` if `name` is a sensitive auth/cookie/token header name.
pub fn is_sensitive_header_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    SENSITIVE_HEADER_NAMES.contains(&lower.as_str())
        || SENSITIVE_HEADER_SUFFIXES
            .iter()
            .any(|suffix| lower.ends_with(suffix))
}

/// Strips sensitive auth/cookie/token headers before sharing.
pub fn strip_sensitive_headers(headers: BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .into_iter()
        .filter(|(name, _)| !is_sensitive_header_name(name))
        .collect()
}

/// Scrubs ClearKey, Bearer/Basic tokens, API keys, URL credentials, and NNTP credentials
/// from any Watch Party log or `Debug` string.
pub fn redact_party_log_str(input: &str) -> String {
    let base = redact_sensitive(input);
    let scrubbed_nntp = scrub_nntp_urls(&base);
    let scrubbed_kv = scrub_party_secret_kv(&scrubbed_nntp);
    scrub_nntp_authinfo(&scrubbed_kv)
}

fn validate_http_url(parsed: &Url, raw: &str) -> Result<(), ShareRejectReason> {
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ShareRejectReason::ContainsUserinfo);
    }
    if let Some((_, after_scheme)) = raw.split_once("://") {
        let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
        if authority.contains('@') {
            return Err(ShareRejectReason::ContainsUserinfo);
        }
    }

    match parsed.host() {
        None => {
            return Err(ShareRejectReason::InvalidUrl("missing host".to_owned()));
        }
        Some(Host::Ipv4(v4)) => {
            if is_blocked_ip(IpAddr::V4(v4)) {
                return Err(ShareRejectReason::PrivateOrLoopbackHost(v4.to_string()));
            }
        }
        Some(Host::Ipv6(v6)) => {
            // `P0-11` rejects all IPv4-mapped IPv6 (`::ffff:*`) in addition to all blocked ranges.
            if v6.to_ipv4_mapped().is_some() || is_blocked_ip(IpAddr::V6(v6)) {
                return Err(ShareRejectReason::PrivateOrLoopbackHost(v6.to_string()));
            }
        }
        Some(Host::Domain(domain)) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            if lower.is_empty() || lower.contains('%') {
                return Err(ShareRejectReason::PrivateOrLoopbackHost(domain.to_owned()));
            }
            if LOCAL_HOSTNAMES
                .iter()
                .any(|local| lower == *local || lower.ends_with(&format!(".{local}")))
            {
                return Err(ShareRejectReason::PrivateOrLoopbackHost(domain.to_owned()));
            }
            if let Ok(ip) = lower.parse::<IpAddr>()
                && (matches!(ip, IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some())
                    || is_blocked_ip(ip))
            {
                return Err(ShareRejectReason::PrivateOrLoopbackHost(ip.to_string()));
            }
        }
    }

    check_sensitive_query_params(parsed)
}

fn validate_magnet_url(parsed: &Url) -> Result<(), ShareRejectReason> {
    check_sensitive_query_params(parsed)?;
    let mut has_public_btih = false;
    for (k, v) in parsed.query_pairs() {
        let key_lower = k.to_ascii_lowercase();
        if is_numbered_key(&key_lower, "xt") {
            let val_lower = v.to_ascii_lowercase();
            if let Some(hash) = val_lower.strip_prefix("urn:btih:")
                && is_valid_btih(hash)
            {
                has_public_btih = true;
            } else {
                return Err(ShareRejectReason::InvalidMagnet(
                    "only public urn:btih info_hash is allowed".to_owned(),
                ));
            }
        } else if is_magnet_url_key(&key_lower) {
            let nested = Url::parse(&v)
                .map_err(|e| ShareRejectReason::InvalidMagnet(format!("invalid {key_lower}: {e}")))?;
            if nested.fragment().is_some() {
                return Err(ShareRejectReason::InvalidMagnet(format!(
                    "{key_lower} URL must not contain a fragment"
                )));
            }
            match nested.scheme() {
                "http" | "https" => {
                    validate_http_url(&nested, &v)?;
                }
                "udp" | "wss" | "ws" => {
                    if !nested.username().is_empty() || nested.password().is_some() {
                        return Err(ShareRejectReason::ContainsUserinfo);
                    }
                    if let Some((_, after_scheme)) = v.split_once("://") {
                        let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
                        if authority.contains('@') {
                            return Err(ShareRejectReason::ContainsUserinfo);
                        }
                    }
                    let Some(host_str) = nested.host_str() else {
                        return Err(ShareRejectReason::InvalidMagnet(format!(
                            "missing host in {key_lower}"
                        )));
                    };
                    let check_url = format!("http://{host_str}/");
                    let synthetic = Url::parse(&check_url)
                        .map_err(|e| ShareRejectReason::InvalidMagnet(e.to_string()))?;
                    validate_http_url(&synthetic, &check_url)?;
                }
                other => {
                    return Err(ShareRejectReason::DisallowedScheme(other.to_owned()));
                }
            }
            check_nested_magnet_query_params(&nested)?;
            if has_private_passkey_path(&nested) {
                return Err(ShareRejectReason::InvalidMagnet(format!(
                    "{key_lower} URL contains private passkey path"
                )));
            }
        }
    }
    if !has_public_btih {
        return Err(ShareRejectReason::InvalidMagnet(
            "missing public xt=urn:btih:<info_hash>".to_owned(),
        ));
    }
    Ok(())
}

fn is_numbered_key(key_lower: &str, name: &str) -> bool {
    key_lower == name
        || key_lower.split_once('.').is_some_and(|(prefix, suffix)| {
            prefix == name && !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
        })
}

fn is_magnet_url_key(key_lower: &str) -> bool {
    ["tr", "ws", "as", "xs", "mt"]
        .into_iter()
        .any(|key| is_numbered_key(key_lower, key))
}

fn is_tracker_endpoint(seg: &str) -> bool {
    let lower = seg.to_ascii_lowercase();
    ["announce", "scrape"].into_iter().any(|base| {
        lower == base
            || lower
                .strip_prefix(base)
                .and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(|ext| !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric()))
    })
}

fn is_uuid_like(seg: &str) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let mut parts = seg.split('-');
    let ok = GROUPS
        .iter()
        .all(|&len| parts.next().is_some_and(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit())));
    ok && parts.next().is_none()
}

fn hex_nibble(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|v| v as u8)
}

fn percent_decode_segment(seg: &str) -> std::borrow::Cow<'_, str> {
    if !seg.contains('%') {
        return std::borrow::Cow::Borrowed(seg);
    }
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    std::borrow::Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

fn is_passkey_segment(seg: &str) -> bool {
    let is_mixed_or_digit_token = seg.len() >= 24
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && (seg.bytes().any(|b| b.is_ascii_digit())
            || (seg.bytes().any(|b| b.is_ascii_uppercase())
                && seg.bytes().any(|b| b.is_ascii_lowercase())));
    (seg.len() >= 24 && seg.bytes().all(|b| b.is_ascii_alphanumeric()))
        || (seg.len() >= 16 && seg.bytes().all(|b| b.is_ascii_hexdigit()))
        || is_uuid_like(seg)
        || (seg.len() >= 20
            && seg.bytes().any(|b| b.is_ascii_hexdigit())
            && seg
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || matches!(b, b'-' | b'_')))
        || is_mixed_or_digit_token
}

fn has_private_passkey_path(url: &Url) -> bool {
    let Some(segments) = url.path_segments() else {
        return false;
    };
    let non_empty: Vec<std::borrow::Cow<'_, str>> = segments
        .filter(|s| !s.is_empty())
        .map(percent_decode_segment)
        .collect();
    if !non_empty.iter().any(|s| is_tracker_endpoint(s)) {
        return false;
    }
    non_empty
        .iter()
        .any(|s| !is_tracker_endpoint(s) && is_passkey_segment(s))
}

fn check_nested_magnet_query_params(parsed: &Url) -> Result<(), ShareRejectReason> {
    const NESTED_PASSKEY_PARAMS: &[&str] = &["torrent_pass", "authkey", "pid", "uk"];
    check_sensitive_query_params(parsed)?;
    for (k, _) in parsed.query_pairs() {
        let lower = k.trim().to_ascii_lowercase();
        if NESTED_PASSKEY_PARAMS.contains(&lower.as_str()) {
            return Err(ShareRejectReason::SensitiveQueryParam(lower));
        }
    }
    Ok(())
}

fn is_valid_btih(hash: &str) -> bool {
    (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        || (hash.len() == 32
            && hash
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'2'..=b'7')))
}

fn check_sensitive_query_params(parsed: &Url) -> Result<(), ShareRejectReason> {
    for (k, _) in parsed.query_pairs() {
        let lower = k.trim().to_ascii_lowercase();
        if SENSITIVE_QUERY_PARAMS.contains(&lower.as_str()) {
            return Err(ShareRejectReason::SensitiveQueryParam(lower));
        }
    }
    Ok(())
}

fn redact_header_map(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(k, v)| {
            if is_sensitive_header_name(k) {
                (k.clone(), "[REDACTED]".to_owned())
            } else {
                (k.clone(), redact_party_log_str(v))
            }
        })
        .collect()
}

fn scrub_nntp_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = find_nntp_scheme(rest) {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | '>' | ']'))
            .unwrap_or(tail.len());
        let url = &tail[..end];
        if let Some((scheme, after)) = url.split_once("://") {
            let auth_end = after.find(['/', '?', '#']).unwrap_or(after.len());
            let authority = &after[..auth_end];
            if let Some((_, host)) = authority.rsplit_once('@') {
                out.push_str(&format!("{scheme}://[REDACTED]@{host}{}", &after[auth_end..]));
            } else {
                out.push_str(url);
            }
        } else {
            out.push_str(url);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn find_nntp_scheme(s: &str) -> Option<usize> {
    let lower = s.to_ascii_lowercase();
    ["nntps://", "nntp://"]
        .into_iter()
        .filter_map(|scheme| lower.find(scheme))
        .min()
}

fn scrub_party_secret_kv(input: &str) -> String {
    const KEYS: &[&str] = &[
        "clear_keys",
        "clearkeys",
        "clearkey",
        "nntp_user",
        "nntp_username",
        "nntp_pass",
        "nntp_password",
        "usenet_user",
        "usenet_username",
        "usenet_pass",
        "usenet_password",
    ];
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        let start = idx;
        while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || matches!(bytes[idx], b'_' | b'-')) {
            idx += 1;
        }
        let token = &input[start..idx];
        let lower = token.to_ascii_lowercase();
        if !token.is_empty() && KEYS.contains(&lower.as_str()) {
            let mut sep_idx = idx;
            if sep_idx < bytes.len() && matches!(bytes[sep_idx], b'"' | b'\'') {
                sep_idx += 1;
            }
            while sep_idx < bytes.len() && bytes[sep_idx] == b' ' {
                sep_idx += 1;
            }
            if sep_idx < bytes.len() && matches!(bytes[sep_idx], b'=' | b':') {
                out.push_str(&input[start..=sep_idx]);
                let mut val_start = sep_idx + 1;
                while val_start < bytes.len() && bytes[val_start] == b' ' {
                    out.push(' ');
                    val_start += 1;
                }
                let val_end = if bytes.get(val_start) == Some(&b'"') {
                    find_closing_quote(input, val_start, b'"')
                } else if bytes.get(val_start) == Some(&b'\'') {
                    find_closing_quote(input, val_start, b'\'')
                } else if bytes.get(val_start) == Some(&b'{') {
                    find_closing_brace(input, val_start)
                } else {
                    input[val_start..]
                        .find(|c: char| matches!(c, ',' | '&' | ';' | '\n' | '\r' | ' ' | '\t' | '}' | ')'))
                        .map(|o| val_start + o)
                        .unwrap_or(input.len())
                };
                out.push_str("[REDACTED]");
                idx = val_end;
                continue;
            }
        }
        out.push_str(token);
        if idx < bytes.len() {
            let ch = input[idx..].chars().next().unwrap();
            out.push(ch);
            idx += ch.len_utf8();
        }
    }
    out
}

fn scrub_nntp_authinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some((pos, prefix_len)) = find_nntp_authinfo(rest) {
        out.push_str(&rest[..pos + prefix_len]);
        let after = &rest[pos + prefix_len..];
        let mut val_start = 0;
        while val_start < after.len() && matches!(after.as_bytes()[val_start], b' ' | b'\t') {
            out.push(after.as_bytes()[val_start] as char);
            val_start += 1;
        }
        let val_tail = &after[val_start..];
        let val_end = val_tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | '}'))
            .unwrap_or(val_tail.len());
        out.push_str("[REDACTED]");
        rest = &val_tail[val_end..];
    }
    out.push_str(rest);
    out
}

fn find_nntp_authinfo(s: &str) -> Option<(usize, usize)> {
    const MARKERS: [&str; 2] = ["authinfo pass ", "authinfo user "];
    let lower = s.to_ascii_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for marker in MARKERS {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(marker) {
            let pos = search_from + rel;
            let at_boundary = pos == 0
                || !lower.as_bytes()[pos - 1].is_ascii_alphanumeric()
                    && lower.as_bytes()[pos - 1] != b'_';
            if at_boundary {
                if best.is_none_or(|(b, _)| pos < b) {
                    best = Some((pos, marker.len()));
                }
                break;
            }
            search_from = pos + 1;
        }
    }
    best
}

fn find_closing_brace(input: &str, start: usize) -> usize {
    let bytes = input.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    input.len()
}

fn find_closing_quote(input: &str, start: usize, quote: u8) -> usize {
    let bytes = input.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            let mut backslashes = 0usize;
            let mut j = i;
            while j > start + 1 && bytes[j - 1] == b'\\' {
                backslashes += 1;
                j -= 1;
            }
            if backslashes % 2 == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    input.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLIC_BTIH: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn magnet_rejects_bep9_numbered_private_and_passkey_urls() {
        let cases = [
            format!("magnet:?xt=urn:btih:{PUBLIC_BTIH}&xt.1=urn:sha1:aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d"),
            format!("magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr.1=http%3A%2F%2F127.0.0.1%2Fannounce"),
            format!("magnet:?xt=urn:btih:{PUBLIC_BTIH}&ws.0=http%3A%2F%2F10.0.0.1%2Ff"),
            format!("magnet:?xt=urn:btih:{PUBLIC_BTIH}&as.0=http%3A%2F%2F127.0.0.1%2Fa"),
            format!("magnet:?xt=urn:btih:{PUBLIC_BTIH}&xs.1=http%3A%2F%2F192.168.1.1%2Fx"),
            format!("magnet:?xt=urn:btih:{PUBLIC_BTIH}&mt=http%3A%2F%2F127.0.0.1%2Fmeta"),
            format!("magnet:?xt=urn:btih:{PUBLIC_BTIH}&mt.1=http%3A%2F%2F10.0.0.1%2Fmeta"),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2F0123456789abcdef0123456789abcdef%2Fannounce"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr.1=https%3A%2F%2Ftracker.example.org%2F0123456789abcdef0123456789abcdef%2Fannounce"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2Fannounce%2F0123456789abcdef0123456789abcdef"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2F0123456789abcdef0123456789abcdef%2F%2Fannounce"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2F0123456789abcdef0123456789abcdef%2Fannounce.php"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2Fannounce%2F12345%2F0123456789abcdef0123456789abcdef"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2F123e4567-e89b-12d3-a456-426614174000%2Fannounce"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2F0123456789abcdef%2Fscrape.php"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2Fannounce.php%3Fpasskey%3Dabc123def456"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2Fannounce.php%3Ftorrent_pass%3Dabc123def456"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2Fannounce%3Fauthkey%3Dabc123"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2Fannounce%3Fpid%3Dabc123"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2Fannounce%3Fuk%3Dabc123"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2F0123456789abcdef0123456789abcdef%2F%2561nnounce"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2FAbCdEfGhIjKlMnOpQrStUvWx_1234567%2Fannounce"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=udp%3A%2F%2Ftracker.example.org%3A6969%2Fannounce%3Fuk%3Dabc123"
            ),
        ];
        for uri in cases {
            assert!(
                validate_shareable_url(&uri).is_err(),
                "expected rejection for {uri}"
            );
        }

        let valid_cases = [
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr.1=https%3A%2F%2Ftracker.example.org%2Fannounce"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.opentrackr.org%3A1337%2Fannounce"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=udp%3A%2F%2Ftracker.opentrackr.org%3A1337%2Fannounce"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2Fpublic%2Fannounce.php"
            ),
            format!(
                "magnet:?xt=urn:btih:{PUBLIC_BTIH}&tr=https%3A%2F%2Ftracker.example.org%2Fpublic-community-tracker-path%2Fannounce"
            ),
        ];
        for valid in valid_cases {
            assert!(
                validate_shareable_url(&valid).is_ok(),
                "expected valid public magnet for {valid}"
            );
        }
    }
}
