//! Shared rustls/ring HTTP client, IPv4-first OS DNS resolver, bounded body reader,
//! `Retry-After` parser, and constant-time comparison helpers.

use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use reqwest::{Client, Response};

use crate::policy::AppVersionPolicy;
use crate::AppError;

pub const API_RESPONSE_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(60);
pub const POOL_MAX_IDLE_PER_HOST: usize = 4;
pub const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

static RING_PROVIDER_INIT: OnceLock<()> = OnceLock::new();

/// Ensures `rustls` uses the single `ring` crypto provider across `reqwest` and `tokio-tungstenite`.
/// (`aws-lc-rs` is intentionally excluded for `windows-gnu` portability and installer size;
/// `rustls 0.23.48+` deprecated `ring::default_provider()` solely for lacking post-quantum KX.)
#[allow(deprecated)] // tovmek-ignore: lint-suppression-added (rustls 0.23.49 private Ring struct; ring::default_provider is the only public non-aws-lc-rs provider)
pub fn ensure_rustls_ring_provider() {
    RING_PROVIDER_INIT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Stable-partitions resolved socket addresses with IPv4 ahead of IPv6 (mirrors `DesktopIPv4FirstDns.kt`),
/// using OS `getaddrinfo` via `tokio::net::lookup_host` so VPN NRPT / `/etc/hosts` stay intact.
#[derive(Debug, Default, Clone, Copy)]
pub struct Ipv4FirstDnsResolver;

pub fn sort_ipv4_first(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let (mut v4, v6): (Vec<_>, Vec<_>) = addrs.into_iter().partition(SocketAddr::is_ipv4);
    v4.extend(v6);
    v4
}

impl Resolve for Ipv4FirstDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            let ordered = sort_ipv4_first(resolved);
            let addrs: Addrs = Box::new(ordered.into_iter());
            Ok(addrs)
        })
    }
}

/// Builds a shared `reqwest::Client` using `rustls` (`ring`), IPv4-first OS DNS,
/// `NuvioDesktop/0.1.45-beta` User-Agent, and configurable redirect/timeout policy.
pub fn build_http_client(
    follow_redirects: bool,
    request_timeout: Duration,
) -> Result<Client, AppError> {
    ensure_rustls_ring_provider();
    let policy = if follow_redirects {
        Policy::limited(10)
    } else {
        Policy::none()
    };
    Client::builder()
        .use_rustls_tls()
        .dns_resolver(Arc::new(Ipv4FirstDnsResolver))
        .user_agent(AppVersionPolicy::user_agent())
        .redirect(policy)
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .timeout(request_timeout)
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .referer(false)
        .build()
        .map_err(|e| AppError::Network(format!("failed to build HTTP client: {e}")))
}

/// Streams a `reqwest::Response` enforcing a strict byte ceiling before full allocation.
pub async fn read_bounded_bytes(
    mut response: Response,
    max_bytes: usize,
) -> Result<Vec<u8>, AppError> {
    if let Some(len) = response.content_length()
        && len > max_bytes as u64
    {
        return Err(AppError::Network(format!(
            "response body {len} bytes exceeds {max_bytes}-byte limit"
        )));
    }
    let initial_cap = response
        .content_length()
        .map(|n| (n as usize).min(max_bytes).min(64 * 1024))
        .unwrap_or(0);
    let mut out = Vec::with_capacity(initial_cap);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| AppError::Network(format!("response stream error: {e}")))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(AppError::Network(format!(
                "response body exceeded {max_bytes}-byte limit"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Streams a `reqwest::Response` into a UTF-8 `String` enforcing `max_bytes`.
pub async fn read_bounded_text(
    response: Response,
    max_bytes: usize,
) -> Result<String, AppError> {
    let bytes = read_bounded_bytes(response, max_bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Parses HTTP `Retry-After` header (non-negative integer seconds or RFC 7231 HTTP-date)
/// into delay milliseconds relative to `now`.
pub fn parse_retry_after_ms(raw: &str, now: SystemTime) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(secs.saturating_mul(1_000));
    }
    let target = httpdate::parse_http_date(trimmed).ok()?;
    match target.duration_since(now) {
        Ok(delta) => Some(delta.as_millis().min(u64::MAX as u128) as u64),
        Err(_) => Some(0),
    }
}

/// Constant-time byte-slice equality (for offline PIN digest checks without timing leaks).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use super::*;

    #[test]
    fn ipv4_first_stable_partitions_preserving_relative_order() {
        let a = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 443);
        let b = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 443);
        let c = SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0, 0, 0, 0, 0, 1)), 443);
        let d = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 443);
        assert_eq!(sort_ipv4_first(vec![a, b, c, d]), vec![b, d, a, c]);
    }

    #[test]
    fn retry_after_parses_seconds_and_http_date() {
        let now = httpdate::parse_http_date("Fri, 25 Dec 2026 12:00:00 GMT").unwrap();
        assert_eq!(parse_retry_after_ms("15", now), Some(15_000));
        assert_eq!(parse_retry_after_ms(" 0 ", now), Some(0));
        assert_eq!(
            parse_retry_after_ms("Fri, 25 Dec 2026 12:00:42 GMT", now),
            Some(42_000)
        );
        assert_eq!(
            parse_retry_after_ms("Fri, 25 Dec 2026 11:59:00 GMT", now),
            Some(0)
        );
        assert_eq!(parse_retry_after_ms("", now), None);
        assert_eq!(parse_retry_after_ms("not-a-date", now), None);
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"abcdef", b"abcdef"));
        assert!(!constant_time_eq(b"abcdef", b"abcdeg"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }

    #[test]
    fn builds_default_rustls_ring_http_client() {
        let client = build_http_client(false, DEFAULT_REQUEST_TIMEOUT);
        assert!(client.is_ok());
    }
}
