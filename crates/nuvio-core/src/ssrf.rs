//! Single-resolution SSRF protection (`P0-05`) shared by QuickJS plugins and HTTP fetchers.
//!
//! Blocks loopback, RFC1918 private, link-local, CGNAT, unspecified, broadcast, multicast,
//! reserved, IPv6 ULA/link-local, and IPv4-mapped/compatible IPv6 addresses at both URL
//! pre-validation and DNS resolution time (defeating DNS rebinding without double-lookup).

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use reqwest::Client;
use url::Url;

use crate::http::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT, POOL_IDLE_TIMEOUT, POOL_MAX_IDLE_PER_HOST,
    ensure_rustls_ring_provider, sort_ipv4_first,
};
use crate::policy::AppVersionPolicy;
use crate::AppError;

/// Returns `true` if `ip` is a non-public / private / loopback / link-local / CGNAT / reserved address.
pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

pub fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        // 0.0.0.0/8 ("this network")
        || o[0] == 0
        // 100.64.0.0/10 (Carrier-Grade NAT RFC 6598)
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        // 192.0.0.0/24 (IETF protocol assignments)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        // 198.18.0.0/15 (benchmarking)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        // 240.0.0.0/4 (reserved / Class E)
        || o[0] >= 240
}

pub fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(mapped);
    }
    let segs = ip.segments();
    // IPv4-compatible deprecated ::a.b.c.d (excluding :: and ::1 handled below)
    if segs[0..6] == [0, 0, 0, 0, 0, 0] && (segs[6] != 0 || segs[7] > 1) {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_blocked_ipv4(v4);
    }
    // NAT64 well-known prefix 64:ff9b::/96 and local-use 64:ff9b:1::/48
    if segs[0] == 0x0064 && segs[1] == 0xff9b {
        if segs[2..6] == [0, 0, 0, 0] {
            let v4 = Ipv4Addr::new(
                (segs[6] >> 8) as u8,
                (segs[6] & 0xff) as u8,
                (segs[7] >> 8) as u8,
                (segs[7] & 0xff) as u8,
            );
            return is_blocked_ipv4(v4);
        }
        if segs[2] == 0x0001 {
            return true;
        }
    }
    // 6to4 (2002::/16) embeds IPv4 in segs[1..=2]
    if segs[0] == 0x2002 {
        let v4 = Ipv4Addr::new(
            (segs[1] >> 8) as u8,
            (segs[1] & 0xff) as u8,
            (segs[2] >> 8) as u8,
            (segs[2] & 0xff) as u8,
        );
        if is_blocked_ipv4(v4) {
            return true;
        }
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // fc00::/7 Unique Local Addresses
        || (segs[0] & 0xfe00) == 0xfc00
        // fe80::/10 Link-Local Unicast
        || (segs[0] & 0xffc0) == 0xfe80
        // fec0::/10 Deprecated Site-Local
        || (segs[0] & 0xffc0) == 0xfec0
        // 2001:db8::/32 Documentation
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
        // 2001:0000::/32 Teredo
        || (segs[0] == 0x2001 && segs[1] == 0x0000)
        // 100::/64 Discard-Only (RFC 6666)
        || (segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0)
        // 2001:0002::/48 Benchmarking (RFC 5180)
        || (segs[0] == 0x2001 && segs[1] == 0x0002 && segs[2] == 0)
        // 2001:0010::/28 ORCHID (RFC 4843) and 2001:0020::/28 ORCHIDv2 (RFC 7343)
        || (segs[0] == 0x2001 && (segs[1] & 0xfff0) == 0x0010)
        || (segs[0] == 0x2001 && (segs[1] & 0xfff0) == 0x0020)
        // ::ffff:0:0:0/96 IPv4-translated
        || (segs[0..4] == [0, 0, 0, 0] && segs[4] == 0xffff && segs[5] == 0)
}

/// Validates a URL's scheme (`http`/`https`) and host against SSRF rules before issuing a request.
/// DNS resolution is ALSO enforced by `SafeDnsResolver` on the actual socket connect to defeat rebinding.
pub fn validate_url_for_ssrf(raw_url: &str, allow_private_network: bool) -> Result<Url, AppError> {
    let parsed = Url::parse(raw_url.trim())
        .map_err(|e| AppError::InvalidArgument(format!("invalid URL: {e}")))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(AppError::InvalidArgument(format!(
                "unsupported URL scheme '{other}' (only http/https allowed)"
            )));
        }
    }
    let host_str = parsed
        .host_str()
        .ok_or_else(|| AppError::InvalidArgument("URL is missing host".to_owned()))?;
    if !allow_private_network {
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(AppError::InvalidArgument(
                "SSRF blocked URL containing userinfo".to_owned(),
            ));
        }
        if host_str.contains('%') {
            return Err(AppError::InvalidArgument(format!(
                "SSRF blocked host containing zone ID/percent '{host_str}'"
            )));
        }
        let lower = host_str.trim_end_matches('.').to_ascii_lowercase();
        if lower == "localhost"
            || lower.ends_with(".localhost")
            || lower == "local"
            || lower.ends_with(".local")
            || lower == "internal"
            || lower.ends_with(".internal")
            || lower == "ip6-localhost"
            || lower == "ip6-loopback"
        {
            return Err(AppError::InvalidArgument(format!(
                "SSRF blocked private/local host '{host_str}'"
            )));
        }
        if let Ok(ip) = host_str.trim_matches(|c| c == '[' || c == ']').parse::<IpAddr>()
            && is_blocked_ip(ip)
        {
            return Err(AppError::InvalidArgument(format!(
                "SSRF blocked non-public IP '{ip}'"
            )));
        }
    }
    Ok(parsed)
}

/// Single-resolution DNS resolver that rejects any host resolving to blocked private/loopback IPs
/// when `allow_private_network` is `false`, while preserving IPv4-first ordering.
#[derive(Debug, Clone, Copy)]
pub struct SafeDnsResolver {
    pub allow_private_network: bool,
}

impl SafeDnsResolver {
    pub const fn new(allow_private_network: bool) -> Self {
        Self {
            allow_private_network,
        }
    }
}

impl Resolve for SafeDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let allow_private = self.allow_private_network;
        Box::pin(async move {
            let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            if resolved.is_empty() {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::AddrNotAvailable,
                    format!("DNS returned no addresses for '{host}'"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            if !allow_private {
                for addr in &resolved {
                    if is_blocked_ip(addr.ip()) {
                        return Err(Box::new(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!("SSRF blocked resolved IP {} for host '{host}'", addr.ip()),
                        ))
                            as Box<dyn std::error::Error + Send + Sync>);
                    }
                }
            }
            let ordered = sort_ipv4_first(resolved);
            let addrs: Addrs = Box::new(ordered.into_iter());
            Ok(addrs)
        })
    }
}

static SHARED_SSRF_PUBLIC: OnceLock<Client> = OnceLock::new();
static SHARED_SSRF_PRIVATE: OnceLock<Client> = OnceLock::new();

/// Returns a process-wide pooled SSRF-guarded `reqwest::Client` (no global request timeout;
/// callers apply per-request `.timeout(...)` for short calls while streaming transfers rely on
/// `DEFAULT_READ_TIMEOUT`). Errors are never cached.
pub fn shared_ssrf_http_client(allow_private_network: bool) -> Result<Client, AppError> {
    let slot = if allow_private_network {
        &SHARED_SSRF_PRIVATE
    } else {
        &SHARED_SSRF_PUBLIC
    };
    if let Some(client) = slot.get() {
        return Ok(client.clone());
    }
    ensure_rustls_ring_provider();
    let built = Client::builder()
        .use_rustls_tls()
        .no_proxy()
        .dns_resolver(Arc::new(SafeDnsResolver::new(allow_private_network)))
        .user_agent(AppVersionPolicy::user_agent())
        .redirect(Policy::none())
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .read_timeout(DEFAULT_READ_TIMEOUT)
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .referer(false)
        .build()
        .map_err(|e| AppError::Network(format!("failed to build shared SSRF HTTP client: {e}")))?;
    Ok(slot.get_or_init(|| built).clone())
}

/// Returns `true` only for followable HTTP redirect status codes (`301`, `302`, `303`, `307`, `308`).
/// Excludes `300 Multiple Choices`, `304 Not Modified`, `305 Use Proxy`, and `306`.
pub fn is_followable_redirect(status: reqwest::StatusCode) -> bool {
    matches!(
        status,
        reqwest::StatusCode::MOVED_PERMANENTLY
            | reqwest::StatusCode::FOUND
            | reqwest::StatusCode::SEE_OTHER
            | reqwest::StatusCode::TEMPORARY_REDIRECT
            | reqwest::StatusCode::PERMANENT_REDIRECT
    )
}

/// Returns true for authentication, cookie, and profile headers that must be stripped on cross-origin redirects.
pub fn is_sensitive_redirect_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("x-api-key")
        || name.eq_ignore_ascii_case("x-emby-authorization")
        || name.eq_ignore_ascii_case("x-emby-token")
        || name.eq_ignore_ascii_case("x-mediabrowser-token")
        || name.eq_ignore_ascii_case("x-plex-token")
        || name.eq_ignore_ascii_case("x-profile-token")
        || name.eq_ignore_ascii_case("x-profile-id")
}

/// Builds a `reqwest::Client` using `rustls` (`ring`), `.no_proxy()`, and `SafeDnsResolver`.
/// No cookie jar is used (`reqwest` is built without the `cookies` feature, so cookies never leak).
/// Redirects are forced to `Policy::none()` whenever `!allow_private_network` (preventing
/// auto-follow to literal IPs that bypass DNS resolution) or when `manual_redirects` is `true`.
pub fn build_ssrf_http_client(
    allow_private_network: bool,
    manual_redirects: bool,
    request_timeout: Duration,
) -> Result<Client, AppError> {
    ensure_rustls_ring_provider();
    let policy = if !allow_private_network || manual_redirects {
        Policy::none()
    } else {
        Policy::limited(10)
    };
    Client::builder()
        .use_rustls_tls()
        .no_proxy()
        .dns_resolver(Arc::new(SafeDnsResolver::new(allow_private_network)))
        .user_agent(AppVersionPolicy::user_agent())
        .redirect(policy)
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .timeout(request_timeout)
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .referer(false)
        .build()
        .map_err(|e| AppError::Network(format!("failed to build SSRF HTTP client: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_loopback_link_local_cgnat_and_mapped_v6() {
        for raw in [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.254",
            "0.0.0.0",
            "224.0.0.1",
            "240.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.5",
            "64:ff9b::127.0.0.1",
            "2002:7f00:0001::1",
            // Teredo 2001:0000::/32
            "2001:0000::1",
            "2001:0::ffff",
            // Discard-Only 100::/64
            "100::1",
            "100::ffff:ffff",
            // Benchmarking 2001:0002::/48
            "2001:2::1",
            "2001:2:0:1::1",
            // ORCHID 2001:0010::/28 and ORCHIDv2 2001:0020::/28
            "2001:10::1",
            "2001:1f:ffff::1",
            "2001:20::1",
            "2001:2f:ffff::1",
        ] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(is_blocked_ip(ip), "expected {raw} to be blocked");
        }

        for public in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "2606:4700:4700::1111",
            "2001:1::1",
            "2001:2:1::1",
            "2001:30::1",
        ] {
            let ip: IpAddr = public.parse().unwrap();
            assert!(!is_blocked_ip(ip), "expected public {public} to be allowed");
        }
    }

    #[test]
    fn url_validation_rejects_local_hosts_and_bad_schemes() {
        assert!(validate_url_for_ssrf("http://127.0.0.1:8080/secret", false).is_err());
        assert!(validate_url_for_ssrf("http://localhost/admin", false).is_err());
        assert!(validate_url_for_ssrf("http://foo.localhost/a", false).is_err());
        assert!(validate_url_for_ssrf("http://[::ffff:127.0.0.1]/a", false).is_err());
        assert!(validate_url_for_ssrf("http://169.254.169.254/latest/meta-data", false).is_err());
        assert!(validate_url_for_ssrf("http://user@example.com/a", false).is_err());
        assert!(validate_url_for_ssrf("http://user:pass@example.com/a", false).is_err());
        assert!(validate_url_for_ssrf("http://:pass@example.com/a", false).is_err());
        assert!(validate_url_for_ssrf("http://[fe80::1%25eth0]/a", false).is_err());
        assert!(validate_url_for_ssrf("http://foo%25bar.example.com/a", false).is_err());
        assert!(validate_url_for_ssrf("http://user:pass@127.0.0.1:8080/ok", true).is_ok());
        assert!(validate_url_for_ssrf("file:///etc/passwd", true).is_err());
        assert!(validate_url_for_ssrf("http://127.0.0.1:8080/ok", true).is_ok());
        assert!(validate_url_for_ssrf("https://example.com/api", false).is_ok());
    }

    #[test]
    fn shared_ssrf_clients_initialize_independently() {
        let public_a = shared_ssrf_http_client(false);
        let private_a = shared_ssrf_http_client(true);
        assert!(public_a.is_ok());
        assert!(private_a.is_ok());
        assert!(shared_ssrf_http_client(false).is_ok());
        assert!(shared_ssrf_http_client(true).is_ok());
        assert!(SHARED_SSRF_PUBLIC.get().is_some());
        assert!(SHARED_SSRF_PRIVATE.get().is_some());
    }

    #[test]
    fn followable_redirect_only_accepts_301_302_303_307_308() {
        use reqwest::StatusCode;
        for code in [
            StatusCode::MOVED_PERMANENTLY,
            StatusCode::FOUND,
            StatusCode::SEE_OTHER,
            StatusCode::TEMPORARY_REDIRECT,
            StatusCode::PERMANENT_REDIRECT,
        ] {
            assert!(is_followable_redirect(code), "expected {code} to be followable");
        }
        for code in [
            StatusCode::OK,
            StatusCode::MULTIPLE_CHOICES,
            StatusCode::NOT_MODIFIED,
            StatusCode::USE_PROXY,
            StatusCode::from_u16(306).unwrap(),
            StatusCode::NOT_FOUND,
        ] {
            assert!(!is_followable_redirect(code), "expected {code} not to be followable");
        }
    }
}
