//! Serialized MDBList HTTP client with per-`limitKey` rate-limit blocking and retry policy.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nuvio_core::{
    API_RESPONSE_MAX_BYTES, AppError, DEFAULT_REQUEST_TIMEOUT, build_http_client,
    parse_retry_after_ms, read_bounded_text, redact_sensitive,
};
use reqwest::Client;
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;
use url::Url;

pub const DEFAULT_MDBLIST_BASE_URL: &str = "https://api.mdblist.com";
pub const MAX_RETRY_ATTEMPTS: usize = 3;
pub const DEFAULT_RETRY_BASE_MS: u64 = 1_000;
pub const MAX_RETRY_AFTER_WAIT_MS: u64 = 5_000;
pub const FALLBACK_RATE_LIMIT_BLOCK_MS: u64 = 60_000;
pub const MIN_RATE_LIMIT_BLOCK_MS: u64 = 1_000;
pub const MAX_RATE_LIMIT_BLOCK_MS: u64 = 24 * 60 * 60 * 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdbListHttpMethod {
    Get,
    Post,
    Put,
    Delete,
}

#[derive(Clone)]
pub struct MdbListHttpRequest {
    pub method: MdbListHttpMethod,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<String>,
    pub form: Option<Vec<(String, String)>>,
    pub access_token: Option<String>,
    pub limit_key: String,
    pub retry_safe: bool,
}

impl std::fmt::Debug for MdbListHttpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MdbListHttpRequest")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("limit_key", &self.limit_key)
            .field("retry_safe", &self.retry_safe)
            .finish()
    }
}

impl MdbListHttpRequest {
    pub fn get(path: impl Into<String>, limit_key: impl Into<String>) -> Self {
        Self {
            method: MdbListHttpMethod::Get,
            path: path.into(),
            query: Vec::new(),
            body: None,
            form: None,
            access_token: None,
            limit_key: limit_key.into(),
            retry_safe: true,
        }
    }

    pub fn post_json(
        path: impl Into<String>,
        body: impl Into<String>,
        limit_key: impl Into<String>,
    ) -> Self {
        Self {
            method: MdbListHttpMethod::Post,
            path: path.into(),
            query: Vec::new(),
            body: Some(body.into()),
            form: None,
            access_token: None,
            limit_key: limit_key.into(),
            retry_safe: false,
        }
    }

    pub fn post_form(
        path: impl Into<String>,
        form: Vec<(String, String)>,
        limit_key: impl Into<String>,
    ) -> Self {
        Self {
            method: MdbListHttpMethod::Post,
            path: path.into(),
            query: Vec::new(),
            body: None,
            form: Some(form),
            access_token: None,
            limit_key: limit_key.into(),
            retry_safe: false,
        }
    }

    pub fn put_json(
        path: impl Into<String>,
        body: impl Into<String>,
        limit_key: impl Into<String>,
    ) -> Self {
        Self {
            method: MdbListHttpMethod::Put,
            path: path.into(),
            query: Vec::new(),
            body: Some(body.into()),
            form: None,
            access_token: None,
            limit_key: limit_key.into(),
            retry_safe: false,
        }
    }

    pub fn delete(path: impl Into<String>, limit_key: impl Into<String>) -> Self {
        Self {
            method: MdbListHttpMethod::Delete,
            path: path.into(),
            query: Vec::new(),
            body: None,
            form: None,
            access_token: None,
            limit_key: limit_key.into(),
            retry_safe: false,
        }
    }

    pub fn with_query(mut self, query: Vec<(String, String)>) -> Self {
        self.query = query;
        self
    }

    pub fn with_bearer(mut self, token: impl Into<String>) -> Self {
        self.access_token = Some(token.into());
        self
    }

    pub fn with_retry_safe(mut self, retry_safe: bool) -> Self {
        self.retry_safe = retry_safe;
        self
    }
}

#[derive(Clone)]
pub struct MdbListHttpResponse {
    pub status: u16,
    pub body: String,
    pub headers: Vec<(String, String)>,
}

impl std::fmt::Debug for MdbListHttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MdbListHttpResponse")
            .field("status", &self.status)
            .finish()
    }
}

impl MdbListHttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Parses OAuth/API JSON `{"error": "..."}` matching `[a-z_]{1,64}`.
    pub fn error_code(&self) -> Option<String> {
        let val: Value = serde_json::from_str(&self.body).ok()?;
        let code = val.get("error")?.as_str()?;
        let valid = !code.is_empty()
            && code.len() <= 64
            && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
        valid.then(|| code.to_owned())
    }
}

pub struct MdbListHttpClient {
    http: Client,
    base_url: String,
    /// Global mutex serializing account requests verbatim per `MdbListHttpClient.kt`.
    request_lock: AsyncMutex<()>,
    blocked_until: StdMutex<HashMap<String, i64>>,
    retry_base_ms: u64,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl MdbListHttpClient {
    pub fn new(base_url: impl Into<String>) -> Result<Self, AppError> {
        let http = build_http_client(true, DEFAULT_REQUEST_TIMEOUT)?;
        Ok(Self::with_http_client(http, base_url))
    }

    pub fn with_http_client(http: Client, base_url: impl Into<String>) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            request_lock: AsyncMutex::new(()),
            blocked_until: StdMutex::new(HashMap::new()),
            retry_base_ms: DEFAULT_RETRY_BASE_MS,
            now_ms: Arc::new(system_now_ms),
        }
    }

    pub fn with_retry_base_ms(mut self, retry_base_ms: u64) -> Self {
        self.retry_base_ms = retry_base_ms;
        self
    }

    pub fn with_clock(mut self, now_ms: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.now_ms = now_ms;
        self
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn now_epoch_ms(&self) -> i64 {
        (self.now_ms)()
    }

    /// Returns remaining block duration in ms if `limit_key` is currently rate-limited.
    pub fn blocked_remaining_ms(&self, limit_key: &str) -> Option<u64> {
        let now = (self.now_ms)();
        let mut guard = self.blocked_until.lock().ok()?;
        guard.retain(|_, &mut until| until > now);
        guard
            .get(limit_key)
            .map(|&until| until.saturating_sub(now).max(0) as u64)
    }

    pub fn associate_account_limit(&self, previous_key: &str, account_key: &str) {
        if let Ok(mut guard) = self.blocked_until.lock() {
            if let Some(until) = guard.remove(previous_key) {
                let entry = guard.entry(account_key.to_owned()).or_insert(0);
                *entry = (*entry).max(until);
            }
        }
    }

    pub async fn execute(&self, request: &MdbListHttpRequest) -> Result<MdbListHttpResponse, AppError> {
        if let Some(rem) = self.blocked_remaining_ms(&request.limit_key) {
            return Err(AppError::RateLimited {
                retry_after_ms: rem,
            });
        }

        let _serial = self.request_lock.lock().await;
        let attempts = if request.retry_safe {
            MAX_RETRY_ATTEMPTS
        } else {
            1
        };

        for attempt in 0..attempts {
            if let Some(rem) = self.blocked_remaining_ms(&request.limit_key) {
                return Err(AppError::RateLimited {
                    retry_after_ms: rem,
                });
            }

            let response = match self.send_once(request).await {
                Ok(resp) => resp,
                Err(err) => {
                    if attempt == attempts - 1 {
                        return Err(err);
                    }
                    let wait = self.retry_base_ms.saturating_mul(1u64 << attempt);
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    continue;
                }
            };

            let now_ms = (self.now_ms)();
            let retry_at_ms = response
                .header("Retry-After")
                .and_then(|raw| parse_retry_after_epoch_ms(raw, now_ms));

            let remaining_zero = response
                .header("X-RateLimit-Remaining")
                .and_then(|v| v.trim().parse::<i64>().ok())
                == Some(0);

            if response.status == 429 || remaining_zero {
                let reset_ms = response
                    .header("X-RateLimit-Reset")
                    .and_then(|raw| parse_rate_limit_reset_epoch_ms(raw, now_ms));
                let raw_until = retry_at_ms
                    .or(reset_ms)
                    .unwrap_or_else(|| now_ms.saturating_add(FALLBACK_RATE_LIMIT_BLOCK_MS as i64))
                    .max(reset_ms.unwrap_or(0));
                let min_until = now_ms.saturating_add(MIN_RATE_LIMIT_BLOCK_MS as i64);
                let max_until = now_ms.saturating_add(MAX_RATE_LIMIT_BLOCK_MS as i64);
                let block_until = raw_until.clamp(min_until, max_until);
                if let Ok(mut guard) = self.blocked_until.lock() {
                    let entry = guard.entry(request.limit_key.clone()).or_insert(0);
                    *entry = (*entry).max(block_until);
                }
            }

            if response.status == 429 {
                let retry_after_ms = self
                    .blocked_remaining_ms(&request.limit_key)
                    .unwrap_or(MIN_RATE_LIMIT_BLOCK_MS);
                return Err(AppError::RateLimited { retry_after_ms });
            }

            if request.retry_safe
                && matches!(response.status, 500 | 502 | 503 | 504)
                && attempt < attempts - 1
            {
                let base_wait = self.retry_base_ms.saturating_mul(1u64 << attempt);
                let header_wait = retry_at_ms
                    .map(|at| at.saturating_sub(now_ms).max(0) as u64)
                    .unwrap_or(0);
                let wait = base_wait.max(header_wait);
                if wait > MAX_RETRY_AFTER_WAIT_MS {
                    return Err(AppError::Http {
                        status: response.status,
                        message: format!("MDBList retry-after {wait}ms exceeds cap"),
                    });
                }
                tokio::time::sleep(Duration::from_millis(wait)).await;
                continue;
            }

            return Ok(response);
        }

        Err(AppError::Network("MDBList request failed".to_owned()))
    }

    async fn send_once(&self, request: &MdbListHttpRequest) -> Result<MdbListHttpResponse, AppError> {
        let base = format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            request.path.trim_start_matches('/')
        );
        let mut url = Url::parse(&base)
            .map_err(|e| AppError::InvalidArgument(format!("invalid MDBList URL: {e}")))?;
        if !request.query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in &request.query {
                pairs.append_pair(k, v);
            }
        }

        let mut builder = match request.method {
            MdbListHttpMethod::Get => self.http.get(url),
            MdbListHttpMethod::Post => self.http.post(url),
            MdbListHttpMethod::Put => self.http.put(url),
            MdbListHttpMethod::Delete => self.http.delete(url),
        }
        .header(reqwest::header::ACCEPT, "application/json");

        if let Some(ref token) = request.access_token {
            builder = builder.bearer_auth(token);
        }
        if let Some(ref form) = request.form {
            builder = builder.form(form);
        } else if let Some(ref body) = request.body {
            builder = builder
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.clone());
        }

        let response = builder
            .send()
            .await
            .map_err(|e| AppError::Network(format!("MDBList transport error: {}", redact_sensitive(&e.to_string()))))?;
        let status = response.status().as_u16();
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .filter_map(|(k, v)| v.to_str().ok().map(|s| (k.as_str().to_owned(), s.to_owned())))
            .collect();
        let body = read_bounded_text(response, API_RESPONSE_MAX_BYTES).await?;
        Ok(MdbListHttpResponse {
            status,
            body,
            headers,
        })
    }
}

pub fn parse_rate_limit_reset_epoch_ms(raw: &str, now_ms: i64) -> Option<i64> {
    let val = raw.trim().parse::<i64>().ok()?;
    if val <= 0 {
        return None;
    }
    if val < 1_000_000_000 {
        // Relative seconds from now.
        Some(now_ms.saturating_add(val.saturating_mul(1_000)))
    } else if val < 100_000_000_000 {
        // Unix epoch seconds.
        Some(val.saturating_mul(1_000))
    } else {
        // Unix epoch milliseconds.
        Some(val)
    }
}

pub fn parse_retry_after_epoch_ms(raw: &str, now_ms: i64) -> Option<i64> {
    let ref_time = if now_ms >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_millis(now_ms as u64))?
    } else {
        SystemTime::now()
    };
    let delta_ms = parse_retry_after_ms(raw, ref_time)?;
    Some(now_ms.saturating_add(delta_ms.min(i64::MAX as u64) as i64))
}

pub(crate) fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rate_limit_reset_handles_relative_epoch_secs_and_epoch_millis() {
        let now = 1_700_000_000_000i64;
        assert_eq!(parse_rate_limit_reset_epoch_ms("120", now), Some(now + 120_000));
        assert_eq!(
            parse_rate_limit_reset_epoch_ms("1700000300", now),
            Some(1_700_000_300_000)
        );
        assert_eq!(
            parse_rate_limit_reset_epoch_ms("1700000450000", now),
            Some(1_700_000_450_000)
        );
        assert_eq!(parse_rate_limit_reset_epoch_ms("0", now), None);
        assert_eq!(parse_rate_limit_reset_epoch_ms("-5", now), None);
        assert_eq!(parse_rate_limit_reset_epoch_ms("abc", now), None);
    }

    #[tokio::test]
    async fn rate_limit_block_clamps_to_max_and_updates_monotonically() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hit = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hit_s = Arc::clone(&hit);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let hit_s = Arc::clone(&hit_s);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let n = hit_s.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let reset = if n == 0 { "9999999999999999" } else { "5" };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {reset}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        let client = MdbListHttpClient::new(format!("http://{addr}"))
            .unwrap()
            .with_clock(Arc::new(|| 1_700_000_000_000));
        client
            .execute(&MdbListHttpRequest::get("/test", "u1"))
            .await
            .unwrap();
        let rem = client.blocked_remaining_ms("u1").unwrap();
        assert_eq!(rem, MAX_RATE_LIMIT_BLOCK_MS);
        // Simulate a smaller reset arriving while an existing longer block is already recorded.
        let mut guard = client.blocked_until.lock().unwrap();
        let entry = guard.entry("u1".to_owned()).or_insert(0);
        *entry = (*entry).max(1_700_000_005_000);
        drop(guard);
        assert_eq!(client.blocked_remaining_ms("u1").unwrap(), MAX_RATE_LIMIT_BLOCK_MS);
        srv.abort();
    }
}
