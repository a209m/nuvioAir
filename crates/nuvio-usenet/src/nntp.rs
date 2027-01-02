//! Pure-Rust NNTP provider tester & tuner (`tokio-rustls` `ring` + `webpki-roots`).
//!
//! Supports implicit TLS (`563`) with strict RFC-6125 hostname verification AND `STARTTLS` (`119`)
//! reading greeting and `382` lines byte-by-byte without over-buffering before TLS upgrade.
//! Enforces `nuvio_core::is_blocked_ip` SSRF policy unless `allow_private_network` is opted in.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use nuvio_core::{ensure_rustls_ring_provider, is_blocked_ip, sort_ipv4_first};
use regex::Regex;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::models::{UsenetMemoryProfile, UsenetProvider};

pub const NNTP_TIMEOUT: Duration = Duration::from_secs(10);
pub const NNTP_MIN_ATTEMPT: Duration = Duration::from_secs(2);
pub const MAX_NNTP_LINE: usize = 1024;
pub const TUNE_PROBE_CAP: u32 = 100;
pub const TUNE_MAX_PROBE: u32 = 200;
pub const TUNE_PORT_CONNECTIONS: u32 = 8;
pub const TUNE_GOOD_ENOUGH: f64 = 0.95;
pub const TUNE_PORT_WIN: f64 = 1.10;
pub const TUNE_GAIN: f64 = 1.03;
pub const TUNE_MIN_DRAIN_MS: u64 = 3_000;
pub const TUNE_MAX_DRAIN_MS: u64 = 15_000;

const TUNE_LADDER: [u32; 13] = [4, 8, 12, 16, 24, 32, 48, 64, 80, 100, 128, 160, 200];

static SEGMENT_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<segment\b[^>]*>\s*<?([^<>\s]+?)>?\s*</segment>").expect("valid segment regex")
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NntpTestResult {
    Success,
    Unreachable,
    Tls,
    Auth,
    Refused,
    PrivateNetwork,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NntpTestReport {
    pub result: NntpTestResult,
    pub connect_ms: u64,
    pub auth_ms: u64,
    pub total_ms: u64,
    pub used_starttls: bool,
}

/// Checks whether dialing `ip` is permitted under SSRF rules.
/// Always blocks unspecified (`0.0.0.0`/`::`), multicast, and link-local addresses.
pub fn is_nntp_ip_allowed(ip: IpAddr, allow_private_network: bool) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    let always_blocked = match ip {
        IpAddr::V4(v4) => v4.is_unspecified() || v4.is_multicast() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_unspecified()
                || v6.is_multicast()
                || ((v6.segments()[0] & 0xffc0) == 0xfe80)
        }
    };
    if always_blocked {
        return false;
    }
    allow_private_network || !is_blocked_ip(ip)
}

/// Builds a strict `rustls` client config backed by `ring` + `webpki-roots` (HTTPS/RFC-6125 verification).
pub fn build_webpki_tls_config() -> ClientConfig {
    ensure_rustls_ring_provider();
    let provider = rustls::crypto::CryptoProvider::get_default()
        .expect("nuvio_core installed rustls ring provider");
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    ClientConfig::builder_with_provider(Arc::clone(provider))
        .with_safe_default_protocol_versions()
        .expect("rustls ring supports TLS 1.2/1.3")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

/// Reads a single CRLF/LF-terminated NNTP status line byte-by-byte directly from `stream`
/// so ZERO subsequent TLS ServerHello or pipelined bytes are over-buffered into a `BufReader`.
pub async fn read_line_unbuffered<R>(stream: &mut R) -> io::Result<Option<String>>
where
    R: AsyncRead + Unpin,
{
    let mut buf = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if byte[0] == b'\n' {
            break;
        }
        if buf.len() >= MAX_NNTP_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("NNTP response line exceeds {MAX_NNTP_LINE}-byte limit"),
            ));
        }
        buf.push(byte[0]);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

fn parse_reply_code(line: Option<String>) -> Option<u16> {
    let s = line?;
    let prefix = s.get(..3)?;
    if !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    prefix.parse::<u16>().ok()
}

fn remaining_timeout(deadline: Instant) -> Option<Duration> {
    let now = Instant::now();
    (deadline > now).then(|| deadline - now)
}

async fn write_command<W>(stream: &mut W, line: &str, timeout: Duration) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    if line.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "NNTP command contains forbidden control characters",
        ));
    }
    if timeout.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "NNTP deadline exceeded",
        ));
    }
    tokio::time::timeout(timeout, async {
        stream.write_all(line.as_bytes()).await?;
        stream.write_all(b"\r\n").await?;
        stream.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "NNTP write timed out"))?
}

/// Reads a dot-terminated multi-line NNTP body directly from `stream`, returning byte count.
pub async fn skip_nntp_body<R>(stream: &mut R) -> io::Result<u64>
where
    R: AsyncRead + Unpin,
{
    // 0: in line, 1: after CR, 2: at line start, 3: after DOT, 4: after DOT CR
    let mut state = 2u8;
    let mut total = 0u64;
    let mut buf = [0u8; 8 * 1024];
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "NNTP connection closed during body",
            ));
        }
        for &b in &buf[..n] {
            total += 1;
            state = match state {
                1 => {
                    if b == b'\n' {
                        2
                    } else if b == b'\r' {
                        1
                    } else {
                        0
                    }
                }
                2 => {
                    if b == b'.' {
                        3
                    } else if b == b'\r' {
                        1
                    } else {
                        0
                    }
                }
                3 => {
                    if b == b'\r' {
                        4
                    } else {
                        0
                    }
                }
                4 => {
                    if b == b'\n' {
                        return Ok(total);
                    } else if b == b'\r' {
                        1
                    } else {
                        0
                    }
                }
                _ => {
                    if b == b'\r' {
                        1
                    } else {
                        0
                    }
                }
            };
        }
    }
}

/// Pure-Rust async NNTP tester supporting implicit TLS (`563`) and `STARTTLS` (`119`).
#[derive(Clone)]
pub struct NntpTester {
    tls_config: Arc<ClientConfig>,
    timeout: Duration,
}

impl Default for NntpTester {
    fn default() -> Self {
        Self::new()
    }
}

impl NntpTester {
    pub fn new() -> Self {
        Self {
            tls_config: Arc::new(build_webpki_tls_config()),
            timeout: NNTP_TIMEOUT,
        }
    }

    pub fn with_tls_config(tls_config: Arc<ClientConfig>, timeout: Duration) -> Self {
        Self {
            tls_config,
            timeout,
        }
    }

    /// Tests provider connectivity, TLS/STARTTLS, and `AUTHINFO USER`/`PASS` (never echoes credentials).
    pub async fn test(
        &self,
        provider: &UsenetProvider,
        allow_private_network: bool,
        use_starttls: bool,
    ) -> NntpTestReport {
        let total_start = Instant::now();
        let deadline = total_start + self.timeout;
        if provider.validate().is_err() {
            return NntpTestReport {
                result: NntpTestResult::Invalid,
                connect_ms: 0,
                auth_ms: 0,
                total_ms: 0,
                used_starttls: false,
            };
        }
        let host = provider
            .host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let dns_timeout = remaining_timeout(deadline).unwrap_or(Duration::ZERO);
        let resolved: Vec<SocketAddr> = match tokio::time::timeout(
            dns_timeout,
            tokio::net::lookup_host((host, provider.port)),
        )
        .await
        {
            Ok(Ok(iter)) => sort_ipv4_first(iter.collect()),
            Ok(Err(_)) | Err(_) => {
                return NntpTestReport {
                    result: NntpTestResult::Unreachable,
                    connect_ms: 0,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: false,
                };
            }
        };
        if resolved.is_empty() {
            return NntpTestReport {
                result: NntpTestResult::Unreachable,
                connect_ms: 0,
                auth_ms: 0,
                total_ms: total_start.elapsed().as_millis() as u64,
                used_starttls: false,
            };
        }
        let usable: Vec<SocketAddr> = resolved
            .into_iter()
            .filter(|addr| is_nntp_ip_allowed(addr.ip(), allow_private_network))
            .collect();
        if usable.is_empty() {
            return NntpTestReport {
                result: NntpTestResult::PrivateNetwork,
                connect_ms: 0,
                auth_ms: 0,
                total_ms: total_start.elapsed().as_millis() as u64,
                used_starttls: false,
            };
        }
        let Some(tcp) = self.connect_any(&usable, deadline).await else {
            return NntpTestReport {
                result: NntpTestResult::Unreachable,
                connect_ms: total_start.elapsed().as_millis() as u64,
                auth_ms: 0,
                total_ms: total_start.elapsed().as_millis() as u64,
                used_starttls: false,
            };
        };
        let connect_ms = total_start.elapsed().as_millis() as u64;
        self.run_handshake(
            tcp,
            provider,
            host,
            use_starttls,
            connect_ms,
            total_start,
            deadline,
        )
        .await
    }

    async fn connect_any(&self, addrs: &[SocketAddr], deadline: Instant) -> Option<TcpStream> {
        for (i, addr) in addrs.iter().enumerate() {
            let left = remaining_timeout(deadline)?;
            let remaining_count = (addrs.len() - i) as u32;
            let per_addr = (left / remaining_count).max(left.min(NNTP_MIN_ATTEMPT));
            if let Ok(Ok(stream)) = tokio::time::timeout(per_addr, TcpStream::connect(addr)).await {
                return Some(stream);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_handshake(
        &self,
        mut tcp: TcpStream,
        provider: &UsenetProvider,
        host: &str,
        use_starttls: bool,
        connect_ms: u64,
        total_start: Instant,
        deadline: Instant,
    ) -> NntpTestReport {
        if provider.tls {
            let server_name = match ServerName::try_from(host.to_owned()) {
                Ok(n) => n,
                Err(_) => {
                    return NntpTestReport {
                        result: NntpTestResult::Tls,
                        connect_ms,
                        auth_ms: 0,
                        total_ms: total_start.elapsed().as_millis() as u64,
                        used_starttls: false,
                    };
                }
            };
            let Some(rem) = remaining_timeout(deadline) else {
                return NntpTestReport {
                    result: NntpTestResult::Tls,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: false,
                };
            };
            let connector = TlsConnector::from(Arc::clone(&self.tls_config));
            let Ok(Ok(mut tls)) =
                tokio::time::timeout(rem, connector.connect(server_name, tcp)).await
            else {
                return NntpTestReport {
                    result: NntpTestResult::Tls,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: false,
                };
            };
            let auth_start = Instant::now();
            let result = nntp_auth_and_quit(&mut tls, provider, deadline).await;
            return NntpTestReport {
                result,
                connect_ms,
                auth_ms: auth_start.elapsed().as_millis() as u64,
                total_ms: total_start.elapsed().as_millis() as u64,
                used_starttls: false,
            };
        }

        if use_starttls {
            let Some(rem) = remaining_timeout(deadline) else {
                return NntpTestReport {
                    result: NntpTestResult::Unreachable,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: false,
                };
            };
            let greeting = tokio::time::timeout(rem, read_line_unbuffered(&mut tcp)).await;
            let Some(code) = greeting.ok().and_then(Result::ok).and_then(parse_reply_code) else {
                return NntpTestReport {
                    result: NntpTestResult::Unreachable,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: false,
                };
            };
            if !(200..=201).contains(&code) {
                return NntpTestReport {
                    result: NntpTestResult::Refused,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: false,
                };
            }
            let Some(rem) = remaining_timeout(deadline) else {
                return NntpTestReport {
                    result: NntpTestResult::Unreachable,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: false,
                };
            };
            if write_command(&mut tcp, "STARTTLS", rem).await.is_err() {
                return NntpTestReport {
                    result: NntpTestResult::Unreachable,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: false,
                };
            }
            let Some(rem) = remaining_timeout(deadline) else {
                return NntpTestReport {
                    result: NntpTestResult::Tls,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: true,
                };
            };
            // Read 382 line byte-by-byte directly from TcpStream before TLS handshake!
            let starttls_reply =
                tokio::time::timeout(rem, read_line_unbuffered(&mut tcp)).await;
            if starttls_reply
                .ok()
                .and_then(Result::ok)
                .and_then(parse_reply_code)
                != Some(382)
            {
                return NntpTestReport {
                    result: NntpTestResult::Tls,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: true,
                };
            }
            let server_name = match ServerName::try_from(host.to_owned()) {
                Ok(n) => n,
                Err(_) => {
                    return NntpTestReport {
                        result: NntpTestResult::Tls,
                        connect_ms,
                        auth_ms: 0,
                        total_ms: total_start.elapsed().as_millis() as u64,
                        used_starttls: true,
                    };
                }
            };
            let Some(rem) = remaining_timeout(deadline) else {
                return NntpTestReport {
                    result: NntpTestResult::Tls,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: true,
                };
            };
            let connector = TlsConnector::from(Arc::clone(&self.tls_config));
            let Ok(Ok(mut tls)) =
                tokio::time::timeout(rem, connector.connect(server_name, tcp)).await
            else {
                return NntpTestReport {
                    result: NntpTestResult::Tls,
                    connect_ms,
                    auth_ms: 0,
                    total_ms: total_start.elapsed().as_millis() as u64,
                    used_starttls: true,
                };
            };
            let auth_start = Instant::now();
            // After STARTTLS upgrade, re-verify greeting is optional; proceed straight to AUTHINFO.
            let result = nntp_auth_only_and_quit(&mut tls, provider, deadline).await;
            return NntpTestReport {
                result,
                connect_ms,
                auth_ms: auth_start.elapsed().as_millis() as u64,
                total_ms: total_start.elapsed().as_millis() as u64,
                used_starttls: true,
            };
        }

        let auth_start = Instant::now();
        let result = nntp_auth_and_quit(&mut tcp, provider, deadline).await;
        NntpTestReport {
            result,
            connect_ms,
            auth_ms: auth_start.elapsed().as_millis() as u64,
            total_ms: total_start.elapsed().as_millis() as u64,
            used_starttls: false,
        }
    }
}

async fn nntp_auth_and_quit<S>(
    stream: &mut S,
    provider: &UsenetProvider,
    deadline: Instant,
) -> NntpTestResult
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some(rem) = remaining_timeout(deadline) else {
        return NntpTestResult::Unreachable;
    };
    let greeting = tokio::time::timeout(rem, read_line_unbuffered(stream)).await;
    let Some(code) = greeting.ok().and_then(Result::ok).and_then(parse_reply_code) else {
        return NntpTestResult::Unreachable;
    };
    if !(200..=201).contains(&code) {
        return NntpTestResult::Refused;
    }
    nntp_auth_only_and_quit(stream, provider, deadline).await
}

async fn nntp_auth_only_and_quit<S>(
    stream: &mut S,
    provider: &UsenetProvider,
    deadline: Instant,
) -> NntpTestResult
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if !provider.username.is_empty() || !provider.password.is_empty() {
        let user_cmd = format!("AUTHINFO USER {}", provider.username);
        let Some(rem) = remaining_timeout(deadline) else {
            return NntpTestResult::Unreachable;
        };
        if write_command(stream, &user_cmd, rem).await.is_err() {
            return NntpTestResult::Unreachable;
        }
        let Some(rem) = remaining_timeout(deadline) else {
            return NntpTestResult::Unreachable;
        };
        let Ok(Ok(line)) = tokio::time::timeout(rem, read_line_unbuffered(stream)).await else {
            return NntpTestResult::Unreachable;
        };
        let Some(mut reply) = parse_reply_code(line) else {
            return NntpTestResult::Unreachable;
        };
        if reply == 381 {
            let pass_cmd = format!("AUTHINFO PASS {}", provider.password);
            let Some(rem) = remaining_timeout(deadline) else {
                return NntpTestResult::Unreachable;
            };
            if write_command(stream, &pass_cmd, rem).await.is_err() {
                return NntpTestResult::Unreachable;
            }
            let Some(rem) = remaining_timeout(deadline) else {
                return NntpTestResult::Unreachable;
            };
            let Ok(Ok(line)) = tokio::time::timeout(rem, read_line_unbuffered(stream)).await else {
                return NntpTestResult::Unreachable;
            };
            let Some(pass_reply) = parse_reply_code(line) else {
                return NntpTestResult::Unreachable;
            };
            reply = pass_reply;
        }
        match reply {
            281 => {}
            502 => return NntpTestResult::Refused,
            _ => return NntpTestResult::Auth,
        }
    }
    if let Some(rem) = remaining_timeout(deadline) {
        let _ = write_command(stream, "QUIT", rem.min(Duration::from_secs(2))).await;
    }
    NntpTestResult::Success
}

/// One measured tuning sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TuneReading {
    pub port: u16,
    pub tls: bool,
    pub connections: u32,
    pub mbps: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuneRecommendation {
    pub connections: u32,
    pub buffer_profile: UsenetMemoryProfile,
}

/// Pure tuning planner mirroring NuvioDesktop `TunePlan` plus buffer profile recommendation (`96`/`144`/`224 MiB`).
pub struct TunePlan;

impl TunePlan {
    pub fn probe_cap(allowance: u32) -> u32 {
        TUNE_PROBE_CAP.max(allowance).min(TUNE_MAX_PROBE)
    }

    pub fn usable(limit: Option<u32>, tried: u32) -> u32 {
        match limit {
            Some(lim) => lim.saturating_sub((lim / 10).max(1)).max(1),
            None => tried,
        }
    }

    pub fn ladder(usable: u32) -> Vec<u32> {
        let mut out: Vec<u32> = TUNE_LADDER
            .into_iter()
            .filter(|&c| c < usable)
            .collect();
        if !out.contains(&usable) {
            out.push(usable);
        }
        out
    }

    pub fn ports(provider: &UsenetProvider) -> Vec<(u16, bool)> {
        let mut list = vec![(provider.port, provider.tls)];
        let extras: &[(u16, bool)] = if provider.tls {
            &[(563, true), (443, true)]
        } else {
            &[(119, false)]
        };
        for &pair in extras {
            if !list.contains(&pair) {
                list.push(pair);
            }
        }
        list
    }

    pub fn averages_by_connections(readings: &[TuneReading]) -> HashMap<u32, f64> {
        let mut sums: HashMap<u32, (f64, usize)> = HashMap::new();
        for r in readings {
            let entry = sums.entry(r.connections).or_insert((0.0, 0));
            entry.0 += r.mbps;
            entry.1 += 1;
        }
        sums.into_iter().map(|(k, (s, n))| (k, s / n as f64)).collect()
    }

    pub fn fastest_connections(readings: &[TuneReading]) -> Option<u32> {
        let speeds = Self::averages_by_connections(readings);
        let best = speeds
            .values()
            .copied()
            .fold(0.0_f64, f64::max);
        if best <= 0.0 {
            return None;
        }
        speeds
            .into_iter()
            .filter(|&(_, v)| v >= best * TUNE_GOOD_ENOUGH)
            .map(|(k, _)| k)
            .min()
    }

    pub fn recommend(
        current: u32,
        fastest: u32,
        limit: Option<u32>,
        tried: u32,
        initial: &HashMap<u32, f64>,
        repeats: &HashMap<u32, f64>,
    ) -> u32 {
        let faster = |speeds: &HashMap<u32, f64>| -> bool {
            match (speeds.get(&current), speeds.get(&fastest)) {
                (Some(&base), Some(&cand)) => base < cand * TUNE_GOOD_ENOUGH,
                _ => false,
            }
        };
        let wanted = if fastest > current && faster(initial) && faster(repeats) {
            fastest
        } else {
            current
        };
        match limit {
            Some(_) => wanted.min(Self::usable(limit, tried)),
            None => wanted,
        }
    }

    pub fn counts_to_repeat(current: u32, candidate: u32, initial: &HashMap<u32, f64>) -> Vec<u32> {
        if candidate > current && initial.contains_key(&current) {
            vec![current, candidate]
        } else {
            Vec::new()
        }
    }

    pub fn stop_rising(speeds: &[f64]) -> bool {
        if speeds.len() < 3 {
            return false;
        }
        let no_gain = |i: usize| -> bool {
            let best_before = speeds[..i].iter().copied().fold(0.0_f64, f64::max);
            speeds[i] < best_before * TUNE_GAIN
        };
        no_gain(speeds.len() - 1) && no_gain(speeds.len() - 2)
    }

    pub fn drain_ms(connections: u32, pipeline: u32, body_bytes: f64, bytes_per_sec: f64) -> u64 {
        if body_bytes <= 0.0 || bytes_per_sec <= 0.0 {
            return TUNE_MIN_DRAIN_MS;
        }
        let expected_ms = (connections as f64) * (pipeline as f64) * body_bytes / bytes_per_sec * 1_000.0;
        ((2.0 * expected_ms) as u64).clamp(TUNE_MIN_DRAIN_MS, TUNE_MAX_DRAIN_MS)
    }

    pub fn message_ids(nzb: &str) -> Vec<String> {
        SEGMENT_ID_RE
            .captures_iter(nzb)
            .map(|c| {
                let raw = c[1].trim();
                let decoded = raw
                    .replace("&lt;", "<")
                    .replace("&gt;", ">");
                decoded.trim_matches(['<', '>']).to_owned()
            })
            .filter(|id| !id.is_empty())
            .collect()
    }

    /// Recommends Go sidecar memory profile (`96`/`144`/`224 MiB`) from measured throughput (Mbps).
    pub const fn recommend_buffer_profile(mbps: f64) -> UsenetMemoryProfile {
        if mbps < 25.0 {
            UsenetMemoryProfile::LowMemory
        } else if mbps >= 150.0 {
            UsenetMemoryProfile::Throughput
        } else {
            UsenetMemoryProfile::Balanced
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::net::IpAddr;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::{Context, Poll};
    use std::time::{Duration, Instant};

    use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

    use super::{
        MAX_NNTP_LINE, NntpTestResult, NntpTester, UsenetProvider, build_webpki_tls_config,
        is_nntp_ip_allowed, parse_reply_code, read_line_unbuffered, write_command,
    };

    struct EndlessByteReader {
        byte: u8,
        reads: usize,
        bytes: usize,
    }

    impl AsyncRead for EndlessByteReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            self.reads += 1;
            let len = buf.remaining();
            if len > 0 {
                let slice = vec![self.byte; len];
                buf.put_slice(&slice);
                self.bytes += len;
            }
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn read_line_unbuffered_rejects_endless_non_newline_stream_within_limit() {
        let mut reader = EndlessByteReader {
            byte: b'A',
            reads: 0,
            bytes: 0,
        };
        let err = read_line_unbuffered(&mut reader).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(reader.reads <= MAX_NNTP_LINE + 1);
        assert!(reader.bytes <= MAX_NNTP_LINE + 1);
    }

    #[tokio::test]
    async fn read_line_unbuffered_rejects_oversized_crlf_line() {
        let mut raw = vec![b'A'; MAX_NNTP_LINE + 50];
        raw.extend_from_slice(b"\r\n");
        let mut slice: &[u8] = &raw;
        let err = read_line_unbuffered(&mut slice).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(slice.len(), 51, "must stop reading at byte MAX_NNTP_LINE + 1");
    }

    #[tokio::test]
    async fn read_line_unbuffered_accepts_boundary_valid_lines() {
        let mut lf_line = vec![b'A'; MAX_NNTP_LINE];
        lf_line.push(b'\n');
        let mut lf_slice: &[u8] = &lf_line;
        assert_eq!(
            read_line_unbuffered(&mut lf_slice).await.unwrap(),
            Some("A".repeat(MAX_NNTP_LINE))
        );

        let mut crlf_line = vec![b'B'; MAX_NNTP_LINE - 1];
        crlf_line.extend_from_slice(b"\r\n");
        let mut crlf_slice: &[u8] = &crlf_line;
        assert_eq!(
            read_line_unbuffered(&mut crlf_slice).await.unwrap(),
            Some("B".repeat(MAX_NNTP_LINE - 1))
        );

        let mut max_crlf_line = vec![b'C'; MAX_NNTP_LINE];
        max_crlf_line.extend_from_slice(b"\r\n");
        let mut max_crlf_slice: &[u8] = &max_crlf_line;
        assert_eq!(
            read_line_unbuffered(&mut max_crlf_slice).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let eof_line = vec![b'D'; MAX_NNTP_LINE];
        let mut eof_slice: &[u8] = &eof_line;
        assert_eq!(
            read_line_unbuffered(&mut eof_slice).await.unwrap(),
            Some("D".repeat(MAX_NNTP_LINE))
        );
    }

    #[test]
    fn parse_reply_code_handles_multibyte_utf8_without_panic() {
        for bad in ["éé", "🎉🎉🎉", "日本語", "2\u{00e9}0", "20", "abc"] {
            assert_eq!(parse_reply_code(Some(bad.to_owned())), None, "input={bad}");
        }
        assert_eq!(parse_reply_code(Some("200 ready".to_owned())), Some(200));
        assert_eq!(parse_reply_code(Some("382 TLS 🎉".to_owned())), Some(382));
    }

    #[test]
    fn is_nntp_ip_allowed_unwraps_ipv4_mapped_ipv6() {
        let loopback: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        assert!(!is_nntp_ip_allowed(loopback, false));
        assert!(is_nntp_ip_allowed(loopback, true));

        let metadata: IpAddr = "::ffff:169.254.169.254".parse().unwrap();
        assert!(!is_nntp_ip_allowed(metadata, false));
        assert!(!is_nntp_ip_allowed(metadata, true));

        let private_10: IpAddr = "::ffff:10.0.0.1".parse().unwrap();
        assert!(!is_nntp_ip_allowed(private_10, false));
        assert!(is_nntp_ip_allowed(private_10, true));

        let unspecified: IpAddr = "::ffff:0.0.0.0".parse().unwrap();
        assert!(!is_nntp_ip_allowed(unspecified, false));
        assert!(!is_nntp_ip_allowed(unspecified, true));

        let public_v4_mapped: IpAddr = "::ffff:8.8.8.8".parse().unwrap();
        assert!(is_nntp_ip_allowed(public_v4_mapped, false));
    }

    #[tokio::test]
    async fn write_command_rejects_control_chars_and_times_out_when_stalled() {
        struct PendingWriter;
        impl AsyncWrite for PendingWriter {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                _buf: &[u8],
            ) -> std::task::Poll<io::Result<usize>> {
                std::task::Poll::Pending
            }
            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<io::Result<()>> {
                std::task::Poll::Pending
            }
            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }

        let mut sink = Vec::new();
        for bad in ["AUTHINFO USER a\r\nb", "QUIT\n", "CMD\0"] {
            let err = write_command(&mut sink, bad, Duration::from_secs(1))
                .await
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
        assert!(sink.is_empty());

        let mut stalled = PendingWriter;
        let start = Instant::now();
        let err = write_command(&mut stalled, "QUIT", Duration::from_millis(80))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[tokio::test]
    async fn starttls_uses_single_shared_deadline_across_stages() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_millis(120)).await;
            let _ = sock.write_all(b"200 ready\r\n").await;
            let _ = read_line_unbuffered(&mut sock).await;
            tokio::time::sleep(Duration::from_millis(120)).await;
            let _ = sock.write_all(b"382 begin tls\r\n").await;
            // Stall during TLS handshake.
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let provider = UsenetProvider {
            id: "test".to_owned(),
            name: "test".to_owned(),
            host: "127.0.0.1".to_owned(),
            port,
            username: String::new(),
            password: String::new(),
            tls: false,
            connections: 1,
            priority: 1,
            enabled: true,
        };
        let tester = NntpTester::with_tls_config(
            Arc::new(build_webpki_tls_config()),
            Duration::from_millis(320),
        );
        let start = Instant::now();
        let report = tester.test(&provider, true, true).await;
        let elapsed = start.elapsed();
        assert_eq!(report.result, NntpTestResult::Tls);
        assert!(report.used_starttls);
        assert!(
            elapsed < Duration::from_millis(600),
            "STARTTLS exceeded shared deadline: {elapsed:?}"
        );
        server.abort();
    }
}
