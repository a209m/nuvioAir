//! SSRF-safe HTTP Range fetcher with strict `206` enforcement, ETag/length pinning,
//! hard download/request budgets, 2-entry LRU index cache, and 120s negative cache.

use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lru::LruCache;
use nuvio_core::{build_ssrf_http_client, is_followable_redirect, validate_url_for_ssrf};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, ETAG, HOST, LOCATION, RANGE};
use reqwest::{Client, StatusCode};
use sha2::{Digest, Sha256};
use url::Url;

use crate::types::{AutoSyncError, IndexedEmbeddedTimeline};

pub const HEAD_BYTES: usize = 512 * 1024;
pub const TAIL_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_RANGE_REQUESTS: usize = 24;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(7);
pub const INDEX_CACHE_CAPACITY: usize = 2;
pub const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(120);
const MAX_REDIRECT_HOPS: usize = 10;

/// One fetched byte range slice with optional server identity metadata.
#[derive(Debug, Clone)]
pub struct RangeChunk {
    pub bytes: Vec<u8>,
    pub total_length: Option<u64>,
    pub etag: Option<String>,
}

/// Abstract seekable byte-range reader implemented by HTTP and in-memory test sources.
pub trait RangeSource: Send + Sync {
    fn fetch_range(
        &self,
        start: u64,
        len: usize,
    ) -> impl Future<Output = Result<RangeChunk, AutoSyncError>> + Send;
}

/// Parsed HTTP `Content-Range: bytes <start>-<end>/<total|*>` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRangeHeader {
    pub start: u64,
    pub end: u64,
    pub total: Option<u64>,
}

pub fn parse_content_range(value: &str) -> Result<ContentRangeHeader, AutoSyncError> {
    let trimmed = value.trim();
    let rest = trimmed
        .strip_prefix("bytes ")
        .or_else(|| trimmed.strip_prefix("BYTES "))
        .or_else(|| {
            if trimmed.len() >= 6 && trimmed[..6].eq_ignore_ascii_case("bytes ") {
                Some(&trimmed[6..])
            } else {
                None
            }
        })
        .ok_or_else(|| AutoSyncError::InvalidContentRange(value.to_owned()))?;
    let (range_part, total_part) = rest
        .split_once('/')
        .ok_or_else(|| AutoSyncError::InvalidContentRange(value.to_owned()))?;
    let (start_str, end_str) = range_part
        .split_once('-')
        .ok_or_else(|| AutoSyncError::InvalidContentRange(value.to_owned()))?;
    let start: u64 = start_str
        .trim()
        .parse()
        .map_err(|_| AutoSyncError::InvalidContentRange(value.to_owned()))?;
    let end: u64 = end_str
        .trim()
        .parse()
        .map_err(|_| AutoSyncError::InvalidContentRange(value.to_owned()))?;
    if end < start {
        return Err(AutoSyncError::InvalidContentRange(value.to_owned()));
    }
    let total = match total_part.trim() {
        "*" => None,
        raw => Some(
            raw.parse::<u64>()
                .map_err(|_| AutoSyncError::InvalidContentRange(value.to_owned()))?,
        ),
    };
    Ok(ContentRangeHeader { start, end, total })
}

#[derive(Debug, Default)]
struct PinnedMetadata {
    etag: Option<String>,
    total_length: Option<u64>,
}

#[derive(Debug)]
struct BudgetState {
    requests: usize,
    bytes_downloaded: u64,
    max_requests: usize,
    max_bytes: u64,
    deadline: Instant,
    pinned: PinnedMetadata,
}

/// Shared budget and identity-pinning wrapper applied across all range reads of one container load.
#[derive(Debug, Clone)]
pub struct BudgetedRangeSource<S> {
    inner: S,
    state: Arc<Mutex<BudgetState>>,
}

impl<S: RangeSource> BudgetedRangeSource<S> {
    pub fn new(inner: S) -> Self {
        Self::with_limits(inner, MAX_RANGE_REQUESTS, MAX_TOTAL_BYTES, REQUEST_TIMEOUT)
    }

    pub fn with_limits(inner: S, max_requests: usize, max_bytes: u64, timeout: Duration) -> Self {
        Self {
            inner,
            state: Arc::new(Mutex::new(BudgetState {
                requests: 0,
                bytes_downloaded: 0,
                max_requests,
                max_bytes,
                deadline: Instant::now() + timeout,
                pinned: PinnedMetadata::default(),
            })),
        }
    }

    pub fn stats(&self) -> (u64, usize) {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (guard.bytes_downloaded, guard.requests)
    }

    pub fn pinned_total_length(&self) -> Option<u64> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.pinned.total_length
    }

    pub fn remaining_bytes(&self) -> u64 {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.max_bytes.saturating_sub(guard.bytes_downloaded)
    }

    pub fn remaining_time(&self) -> Duration {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.deadline.saturating_duration_since(Instant::now())
    }
}

impl<S: RangeSource> RangeSource for BudgetedRangeSource<S> {
    async fn fetch_range(&self, start: u64, len: usize) -> Result<RangeChunk, AutoSyncError> {
        if len == 0 {
            return Err(AutoSyncError::BudgetExceeded("zero-length range request".to_owned()));
        }
        let remaining = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            if now >= guard.deadline {
                return Err(AutoSyncError::Timeout(REQUEST_TIMEOUT));
            }
            if guard.requests >= guard.max_requests {
                return Err(AutoSyncError::BudgetExceeded(format!(
                    "max range requests ({}) exceeded",
                    guard.max_requests
                )));
            }
            let remaining_bytes = guard.max_bytes.saturating_sub(guard.bytes_downloaded);
            if remaining_bytes == 0 {
                return Err(AutoSyncError::BudgetExceeded(format!(
                    "max download bytes ({}) exceeded",
                    guard.max_bytes
                )));
            }
            if len as u64 > remaining_bytes {
                return Err(AutoSyncError::BudgetExceeded(format!(
                    "range length {len} exceeds remaining byte budget {remaining_bytes}"
                )));
            }
            guard.requests += 1;
            guard.deadline.saturating_duration_since(now)
        };

        let chunk = tokio::time::timeout(remaining, self.inner.fetch_range(start, len))
            .await
            .map_err(|_| AutoSyncError::Timeout(REQUEST_TIMEOUT))??;

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let next_bytes = guard.bytes_downloaded.saturating_add(chunk.bytes.len() as u64);
        if next_bytes > guard.max_bytes {
            return Err(AutoSyncError::BudgetExceeded(format!(
                "downloaded {next_bytes} bytes exceeds limit {}",
                guard.max_bytes
            )));
        }
        guard.bytes_downloaded = next_bytes;

        if let Some(etag) = chunk.etag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(pinned) = guard.pinned.etag.as_deref() {
                if pinned != etag {
                    return Err(AutoSyncError::ResourceChanged(format!(
                        "ETag mismatch: pinned '{pinned}', got '{etag}'"
                    )));
                }
            } else {
                guard.pinned.etag = Some(etag.to_owned());
            }
        }
        if let Some(total) = chunk.total_length {
            if let Some(pinned_total) = guard.pinned.total_length {
                if pinned_total != total {
                    return Err(AutoSyncError::ResourceChanged(format!(
                        "Content-Range total mismatch: pinned {pinned_total}, got {total}"
                    )));
                }
            } else {
                guard.pinned.total_length = Some(total);
            }
        }
        Ok(chunk)
    }
}

/// SSRF-safe HTTP Range client using `nuvio_core::build_ssrf_http_client` with manual redirect
/// validation per hop and strict `206 Partial Content` enforcement (`200 OK` aborts immediately).
#[derive(Clone)]
pub struct HttpRangeSource {
    client: Client,
    url: Url,
    headers: HashMap<String, String>,
    allow_private_network: bool,
    pinned: Arc<Mutex<PinnedMetadata>>,
}

impl HttpRangeSource {
    pub fn new(
        raw_url: &str,
        headers: HashMap<String, String>,
        allow_private_network: bool,
    ) -> Result<Self, AutoSyncError> {
        let url = validate_url_for_ssrf(raw_url, allow_private_network)?;
        let client = build_ssrf_http_client(allow_private_network, true, REQUEST_TIMEOUT)?;
        let filtered_headers = headers
            .into_iter()
            .filter(|(k, _)| {
                !k.eq_ignore_ascii_case("range")
                    && !k.eq_ignore_ascii_case("accept-encoding")
                    && !k.eq_ignore_ascii_case("content-length")
                    && !k.eq_ignore_ascii_case("host")
            })
            .collect();
        Ok(Self {
            client,
            url,
            headers: filtered_headers,
            allow_private_network,
            pinned: Arc::new(Mutex::new(PinnedMetadata::default())),
        })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    fn verify_and_pin(&self, etag: Option<&str>, total_length: Option<u64>) -> Result<(), AutoSyncError> {
        let mut guard = self.pinned.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(etag_val) = etag.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(existing) = guard.etag.as_deref() {
                if existing != etag_val {
                    return Err(AutoSyncError::ResourceChanged(format!(
                        "ETag changed from '{existing}' to '{etag_val}'"
                    )));
                }
            } else {
                guard.etag = Some(etag_val.to_owned());
            }
        }
        if let Some(total) = total_length {
            if let Some(existing) = guard.total_length {
                if existing != total {
                    return Err(AutoSyncError::ResourceChanged(format!(
                        "Content-Range total changed from {existing} to {total}"
                    )));
                }
            } else {
                guard.total_length = Some(total);
            }
        }
        Ok(())
    }
}

impl RangeSource for HttpRangeSource {
    async fn fetch_range(&self, start: u64, len: usize) -> Result<RangeChunk, AutoSyncError> {
        if len == 0 {
            return Err(AutoSyncError::BudgetExceeded("zero-length range request".to_owned()));
        }
        let end = start
            .checked_add(len as u64 - 1)
            .ok_or_else(|| AutoSyncError::BudgetExceeded("range end overflow".to_owned()))?;
        let range_value = format!("bytes={start}-{end}");

        let mut current_url = self.url.clone();
        let mut drop_auth = false;
        let mut hops = 0usize;

        let mut resp = loop {
            let mut req = self
                .client
                .get(current_url.as_str())
                .header(RANGE, &range_value)
                .header(ACCEPT_ENCODING, "identity");
            for (name, value) in &self.headers {
                if drop_auth && is_sensitive_redirect_header(name) {
                    continue;
                }
                if name.eq_ignore_ascii_case(HOST.as_str())
                    || name.eq_ignore_ascii_case(CONTENT_LENGTH.as_str())
                {
                    continue;
                }
                req = req.header(name.as_str(), value.as_str());
            }

            let response = req.send().await.map_err(|err| {
                if err.is_timeout() {
                    AutoSyncError::Timeout(REQUEST_TIMEOUT)
                } else {
                    AutoSyncError::Core(nuvio_core::AppError::Network(format!(
                        "HTTP range request failed: {err}"
                    )))
                }
            })?;

            if is_followable_redirect(response.status()) {
                if hops >= MAX_REDIRECT_HOPS {
                    return Err(AutoSyncError::Core(nuvio_core::AppError::Network(
                        "range request exceeded max redirect hops".to_owned(),
                    )));
                }
                let loc = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| {
                        AutoSyncError::Core(nuvio_core::AppError::Network(format!(
                            "redirect HTTP {} missing Location",
                            response.status().as_u16()
                        )))
                    })?;
                let next_url = current_url.join(loc).map_err(|e| {
                    AutoSyncError::Core(nuvio_core::AppError::Network(format!(
                        "invalid redirect URL: {e}"
                    )))
                })?;
                let validated =
                    validate_url_for_ssrf(next_url.as_str(), self.allow_private_network)?;
                if current_url.origin() != validated.origin() {
                    drop_auth = true;
                }
                current_url = validated;
                hops += 1;
                continue;
            }
            break response;
        };

        // Strictly require 206 Partial Content; abort immediately on 200 OK or any other status
        // so we never pull down a multi-GB full media file.
        if resp.status() != StatusCode::PARTIAL_CONTENT {
            return Err(AutoSyncError::RangeNotSupported {
                status: resp.status().as_u16(),
            });
        }

        let cr_raw = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| AutoSyncError::InvalidContentRange("missing Content-Range".to_owned()))?;
        let parsed_cr = parse_content_range(cr_raw)?;
        if parsed_cr.start != start {
            return Err(AutoSyncError::InvalidContentRange(format!(
                "expected start {start}, got {}",
                parsed_cr.start
            )));
        }

        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        self.verify_and_pin(etag.as_deref(), parsed_cr.total)?;

        let expected_span = parsed_cr
            .end
            .saturating_sub(parsed_cr.start)
            .saturating_add(1)
            .min(len as u64) as usize;
        let mut out = Vec::with_capacity(expected_span);
        while let Some(chunk) = resp.chunk().await.map_err(|err| {
            if err.is_timeout() {
                AutoSyncError::Timeout(REQUEST_TIMEOUT)
            } else {
                AutoSyncError::Core(nuvio_core::AppError::Network(format!(
                    "range body read failed: {err}"
                )))
            }
        })? {
            let remaining = len.saturating_sub(out.len());
            if remaining == 0 {
                break;
            }
            let take = chunk.len().min(remaining);
            out.extend_from_slice(&chunk[..take]);
            if out.len() >= len {
                break;
            }
        }
        if out.is_empty() {
            return Err(AutoSyncError::InvalidContentRange("empty 206 body".to_owned()));
        }
        Ok(RangeChunk {
            bytes: out,
            total_length: parsed_cr.total,
            etag,
        })
    }
}

fn is_sensitive_redirect_header(name: &str) -> bool {
    nuvio_core::is_sensitive_redirect_header(name)
}

/// In-memory `RangeSource` for deterministic unit and integration testing.
#[derive(Debug, Clone)]
pub struct MemoryRangeSource {
    data: Arc<[u8]>,
    etag: Option<String>,
}

impl MemoryRangeSource {
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data: Arc::from(data),
            etag: Some("\"mem-v1\"".to_owned()),
        }
    }

    pub fn with_etag(data: Vec<u8>, etag: Option<String>) -> Self {
        Self {
            data: Arc::from(data),
            etag,
        }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

impl RangeSource for MemoryRangeSource {
    async fn fetch_range(&self, start: u64, len: usize) -> Result<RangeChunk, AutoSyncError> {
        let total = self.data.len() as u64;
        if start >= total || len == 0 {
            return Err(AutoSyncError::RangeNotSupported { status: 416 });
        }
        let s = start as usize;
        let e = s.saturating_add(len).min(self.data.len());
        Ok(RangeChunk {
            bytes: self.data[s..e].to_vec(),
            total_length: Some(total),
            etag: self.etag.clone(),
        })
    }
}

#[derive(Debug, Clone)]
enum CacheEntry {
    Positive(IndexedEmbeddedTimeline),
    Negative { created_at: Instant },
}

/// Bounded 2-entry LRU container index cache with a 120s negative cache for broken streams.
/// Transient timeouts are deliberately NOT negative-cached.
#[derive(Debug, Clone)]
pub struct ContainerIndexCache {
    entries: Arc<Mutex<LruCache<String, CacheEntry>>>,
    negative_ttl: Duration,
}

impl Default for ContainerIndexCache {
    fn default() -> Self {
        Self::new(INDEX_CACHE_CAPACITY, NEGATIVE_CACHE_TTL)
    }
}

impl ContainerIndexCache {
    pub fn new(capacity: usize, negative_ttl: Duration) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).expect("nonzero capacity");
        Self {
            entries: Arc::new(Mutex::new(LruCache::new(cap))),
            negative_ttl,
        }
    }

    /// Deterministic SHA-256 cache key over source URL and sorted request headers.
    pub fn cache_key(source_url: &str, headers: &HashMap<String, String>) -> String {
        let mut pairs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        pairs.sort_unstable();
        let mut hasher = Sha256::new();
        hasher.update(source_url.as_bytes());
        hasher.update([0u8]);
        for (k, v) in pairs {
            hasher.update(k.to_ascii_lowercase().as_bytes());
            hasher.update([b':']);
            hasher.update(v.as_bytes());
            hasher.update([0u8]);
        }
        hex::encode(hasher.finalize())
    }

    pub fn get(&self, key: &str) -> Option<Option<IndexedEmbeddedTimeline>> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match guard.get(key)? {
            CacheEntry::Positive(timeline) => Some(Some(timeline.clone())),
            CacheEntry::Negative { created_at } => {
                if created_at.elapsed() < self.negative_ttl {
                    Some(None)
                } else {
                    guard.pop(key);
                    None
                }
            }
        }
    }

    pub fn put_positive(&self, key: String, timeline: IndexedEmbeddedTimeline) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.put(key, CacheEntry::Positive(timeline));
    }

    pub fn put_negative(&self, key: String) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.put(
            key,
            CacheEntry::Negative {
                created_at: Instant::now(),
            },
        );
    }

    /// Loads a container index (MKV/WebM EBML or MP4 `moov`) using the cache.
    /// Returns `Ok(None)` when cached negatively or when no supported index exists.
    pub async fn load_or_fetch<F, Fut>(
        &self,
        key: &str,
        loader: F,
    ) -> Result<Option<IndexedEmbeddedTimeline>, AutoSyncError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Option<IndexedEmbeddedTimeline>, AutoSyncError>>,
    {
        if let Some(hit) = self.get(key) {
            return Ok(hit);
        }
        match loader().await {
            Ok(Some(timeline)) => {
                self.put_positive(key.to_owned(), timeline.clone());
                Ok(Some(timeline))
            }
            Ok(None) => {
                self.put_negative(key.to_owned());
                Ok(None)
            }
            Err(AutoSyncError::Timeout(d)) => Err(AutoSyncError::Timeout(d)),
            Err(AutoSyncError::Cancelled) => Err(AutoSyncError::Cancelled),
            Err(err) => {
                self.put_negative(key.to_owned());
                Err(err)
            }
        }
    }
}

/// Convenience entry point that tries Matroska/WebM EBML first, then MP4 `moov`.
pub async fn load_container_index<S: RangeSource>(
    source: S,
) -> Result<Option<IndexedEmbeddedTimeline>, AutoSyncError> {
    let started = Instant::now();
    let budgeted = BudgetedRangeSource::new(source);
    let initial = budgeted.fetch_range(0, HEAD_BYTES).await?;
    if crate::mkv::has_ebml_segment(&initial.bytes) {
        return crate::mkv::load_mkv_index_from_probe(&budgeted, &initial, started).await;
    }
    crate::mp4::load_mp4_index_from_probe(&budgeted, &initial, started).await
}

/// Convenience entry point that caches container index lookups (2-entry LRU + 120s negative cache).
pub async fn load_container_index_cached(
    cache: &ContainerIndexCache,
    url: &str,
    headers: HashMap<String, String>,
    allow_private_network: bool,
) -> Result<Option<IndexedEmbeddedTimeline>, AutoSyncError> {
    let key = ContainerIndexCache::cache_key(url, &headers);
    if let Some(hit) = cache.get(&key) {
        return Ok(hit);
    }
    let http = match HttpRangeSource::new(url, headers, allow_private_network) {
        Ok(src) => src,
        Err(err) => {
            cache.put_negative(key);
            return Err(err);
        }
    };
    cache
        .load_or_fetch(&key, || load_container_index(http))
        .await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use url::Url;

    use super::{HttpRangeSource, RangeSource};

    async fn read_http_headers(stream: &mut tokio::net::TcpStream) -> HashMap<String, String> {
        let mut buf = vec![0u8; 4096];
        let mut total = 0usize;
        loop {
            let n = stream.read(&mut buf[total..]).await.unwrap();
            if n == 0 {
                break;
            }
            total += n;
            if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") || total == buf.len() {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buf[..total]);
        text.lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            .collect()
    }

    fn auth_headers() -> HashMap<String, String> {
        HashMap::from([
            ("Authorization".to_owned(), "Bearer tok".to_owned()),
            ("Proxy-Authorization".to_owned(), "Basic px".to_owned()),
            ("Cookie".to_owned(), "sid=abc".to_owned()),
            ("X-Api-Key".to_owned(), "key1".to_owned()),
            ("X-Emby-Authorization".to_owned(), "MediaBrowser Token=\"emby1\"".to_owned()),
            ("X-Emby-Token".to_owned(), "emby1".to_owned()),
            ("X-MediaBrowser-Token".to_owned(), "mb1".to_owned()),
            ("X-Plex-Token".to_owned(), "plex1".to_owned()),
            ("X-Profile-Token".to_owned(), "prof1".to_owned()),
            ("X-Profile-Id".to_owned(), "pid1".to_owned()),
            ("X-Keep".to_owned(), "visible".to_owned()),
        ])
    }

    #[test]
    fn url_origin_matches_default_ports() {
        let a = Url::parse("https://example.com/a").unwrap();
        let b = Url::parse("https://example.com:443/b").unwrap();
        let c = Url::parse("https://example.com:8443/b").unwrap();
        assert_eq!(a.origin(), b.origin());
        assert_ne!(a.origin(), c.origin());
    }

    #[tokio::test]
    async fn same_origin_redirect_keeps_headers_and_cross_origin_strips_sensitive_headers() {
        let same_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let same_addr = same_listener.local_addr().unwrap();
        let same_server = tokio::spawn(async move {
            // First hop: 302 to same origin.
            let (mut s1, _) = same_listener.accept().await.unwrap();
            let _ = read_http_headers(&mut s1).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{same_addr}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            s1.write_all(resp.as_bytes()).await.unwrap();
            drop(s1);

            // Second hop: return captured headers.
            let (mut s2, _) = same_listener.accept().await.unwrap();
            let hdrs = read_http_headers(&mut s2).await;
            s2.write_all(
                b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/4\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd",
            )
            .await
            .unwrap();
            hdrs
        });

        let src_same =
            HttpRangeSource::new(&format!("http://{same_addr}/start"), auth_headers(), true)
                .unwrap();
        let _ = src_same.fetch_range(0, 4).await.unwrap();
        let same_hdrs = same_server.await.unwrap();
        for h in [
            "authorization",
            "proxy-authorization",
            "cookie",
            "x-api-key",
            "x-emby-authorization",
            "x-emby-token",
            "x-mediabrowser-token",
            "x-plex-token",
            "x-profile-token",
            "x-profile-id",
            "x-keep",
        ] {
            assert!(same_hdrs.contains_key(h), "same-origin dropped {h}");
        }

        let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let origin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_addr = origin_listener.local_addr().unwrap();

        let origin_server = tokio::spawn(async move {
            let (mut s, _) = origin_listener.accept().await.unwrap();
            let _ = read_http_headers(&mut s).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            s.write_all(resp.as_bytes()).await.unwrap();
        });
        let target_server = tokio::spawn(async move {
            let (mut s, _) = target_listener.accept().await.unwrap();
            let hdrs = read_http_headers(&mut s).await;
            s.write_all(
                b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/4\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd",
            )
            .await
            .unwrap();
            hdrs
        });

        let src_cross =
            HttpRangeSource::new(&format!("http://{origin_addr}/start"), auth_headers(), true)
                .unwrap();
        let _ = src_cross.fetch_range(0, 4).await.unwrap();
        origin_server.await.unwrap();
        let cross_hdrs = target_server.await.unwrap();
        for h in [
            "authorization",
            "proxy-authorization",
            "cookie",
            "x-api-key",
            "x-emby-authorization",
            "x-emby-token",
            "x-mediabrowser-token",
            "x-plex-token",
            "x-profile-token",
            "x-profile-id",
        ] {
            assert!(!cross_hdrs.contains_key(h), "cross-origin leaked {h}");
        }
        assert_eq!(cross_hdrs.get("x-keep").map(String::as_str), Some("visible"));
    }
}
