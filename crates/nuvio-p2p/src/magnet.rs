use std::collections::HashSet;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::error::P2pError;

/// Exact 20 default trackers from `NuvioDesktop 0.1.45-beta` (`P2pStreamingEngine.desktop.kt`).
pub const DEFAULT_TRACKERS: [&str; 20] = [
    "udp://zer0day.ch:1337/announce",
    "udp://tracker.publictracker.xyz:6969/announce",
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://open.stealth.si:80/announce",
    "http://tracker.renfei.net:8080/announce",
    "udp://udp.tracker.projectk.org:23333/announce",
    "udp://tracker.tryhackx.org:6969/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://tracker.theoks.net:6969/announce",
    "udp://tracker.startwork.cv:1337/announce",
    "udp://tracker.qu.ax:6969/announce",
    "udp://tracker.plx.im:6969/announce",
    "udp://tracker.nyaa.vc:6969/announce",
    "udp://tracker.iperson.xyz:6969/announce",
    "udp://tracker.gmi.gd:6969/announce",
    "udp://tracker.fnix.net:6969/announce",
    "udp://tracker.flatuslifir.is:6969/announce",
    "udp://tracker.ducks.party:1984/announce",
    "udp://tracker.bluefrog.pw:2710/announce",
];

// RFC 3986 unreserved characters (A-Z, a-z, 0-9, '-', '.', '_', '~') stay literal;
// matches `encodeP2pQueryValue()` in NuvioDesktop `P2pStreaming.kt`.
const QUERY_VALUE_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Normalizes a BTv1 (40-hex or 32-char RFC-4648 base32, fixing `P1-24`) or BTv2 (64-hex) infoHash
/// into lowercase hexadecimal. Rejects empty or malformed hashes.
pub fn canonical_info_hash(info_hash: &str) -> Result<String, P2pError> {
    let trimmed = info_hash.trim();
    if trimmed.is_empty() {
        return Err(P2pError::InvalidInfoHash(
            "info hash must not be empty".to_owned(),
        ));
    }

    if (trimmed.len() == 40 || trimmed.len() == 64)
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Ok(trimmed.to_ascii_lowercase());
    }

    if trimmed.len() == 32 && is_rfc4648_base32_no_pad(trimmed) {
        let decoded = decode_base32_20_bytes(trimmed)?;
        return Ok(hex::encode(decoded));
    }

    Err(P2pError::InvalidInfoHash(
        "Torrent info hash must be 40-char hex, 64-char hex, or 32-char base32".to_owned(),
    ))
}

/// Deduplicates non-blank trackers while preserving order.
pub fn dedupe_trackers<I, S>(trackers: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tracker in trackers {
        let value = tracker.as_ref().trim();
        if !value.is_empty() && seen.insert(value.to_owned()) {
            out.push(value.to_owned());
        }
    }
    out
}

/// Merges caller-supplied explicit trackers with all 20 default trackers, deduplicated.
pub fn merge_with_default_trackers<I, S>(explicit_trackers: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(DEFAULT_TRACKERS.len());
    for tracker in explicit_trackers {
        let value = tracker.as_ref().trim();
        if !value.is_empty() && seen.insert(value.to_owned()) {
            out.push(value.to_owned());
        }
    }
    for tracker in DEFAULT_TRACKERS {
        if seen.insert(tracker.to_owned()) {
            out.push(tracker.to_owned());
        }
    }
    out
}

/// Builds a canonical `magnet:?xt=...` URI with explicit trackers only (deduped & percent-encoded).
///
/// Use [`build_magnet_uri_with_defaults`] to automatically merge all 20 default trackers.
pub fn build_magnet_uri<I, S>(info_hash: &str, trackers: I) -> Result<String, P2pError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let canonical = canonical_info_hash(info_hash)?;
    let topic = if canonical.len() == 40 {
        format!("urn:btih:{canonical}")
    } else {
        format!("urn:btmh:1220{canonical}")
    };

    let mut uri = format!("magnet:?xt={topic}");
    for tracker in dedupe_trackers(trackers) {
        uri.push_str("&tr=");
        uri.extend(utf8_percent_encode(&tracker, QUERY_VALUE_ENCODE_SET));
    }
    Ok(uri)
}

/// Builds a canonical `magnet:?xt=...` URI merging `explicit_trackers` and all 20 `DEFAULT_TRACKERS`.
pub fn build_magnet_uri_with_defaults<I, S>(
    info_hash: &str,
    explicit_trackers: I,
) -> Result<String, P2pError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let merged = merge_with_default_trackers(explicit_trackers);
    build_magnet_uri(info_hash, merged)
}

fn is_rfc4648_base32_no_pad(value: &str) -> bool {
    value
        .bytes()
        .all(|b| matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'2'..=b'7'))
}

fn decode_base32_20_bytes(input: &str) -> Result<[u8; 20], P2pError> {
    let mut out = [0u8; 20];
    let mut buffer: u64 = 0;
    let mut bits: u32 = 0;
    let mut out_idx = 0usize;

    for byte in input.bytes() {
        let val = match byte {
            b'A'..=b'Z' => (byte - b'A') as u64,
            b'a'..=b'z' => (byte - b'a') as u64,
            b'2'..=b'7' => (byte - b'2' + 26) as u64,
            _ => {
                return Err(P2pError::InvalidInfoHash(
                    "invalid RFC-4648 base32 character".to_owned(),
                ));
            }
        };
        buffer = (buffer << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            if out_idx >= out.len() {
                return Err(P2pError::InvalidInfoHash(
                    "base32 info hash overflow".to_owned(),
                ));
            }
            out[out_idx] = ((buffer >> bits) & 0xff) as u8;
            out_idx += 1;
        }
    }

    if out_idx != 20 || bits != 0 {
        return Err(P2pError::InvalidInfoHash(
            "base32 info hash must decode cleanly to 20 bytes".to_owned(),
        ));
    }
    Ok(out)
}
