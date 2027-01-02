use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use nuvio_core::policy::AppVersionPolicy;
use nuvio_core::redact_sensitive;
use nuvio_core::ssrf::{is_followable_redirect, shared_ssrf_http_client, validate_url_for_ssrf};
use reqwest::Method;
use reqwest::header::{
    AUTHORIZATION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, HeaderMap, HeaderName,
    HeaderValue, LOCATION, ORIGIN, PROXY_AUTHORIZATION, REFERER, TRANSFER_ENCODING, USER_AGENT,
};
use rquickjs::function::{Async, Func, Opt};
use rquickjs::{ArrayBuffer, Ctx, IntoJs, Object, Result as JsResult, Value};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use url::Url;

pub const MAX_FETCH_BODY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_INFLIGHT_FETCHES: usize = 16;
const MAX_FETCH_HEADER_VALUE_CHARS: usize = 8 * 1024;
const MAX_REDIRECTS: usize = 10;
const FETCH_TRUNCATION_SUFFIX: &str = "\n...[truncated]";

#[derive(Clone)]
pub struct FetchBridgeConfig {
    pub allow_private_network: bool,
    pub timeout: Duration,
    pub global_cancel: CancellationToken,
    pub fetch_semaphore: Arc<Semaphore>,
}

#[derive(Default)]
struct AbortRegistry {
    next_id: u64,
    tokens: HashMap<u64, CancellationToken>,
}

impl AbortRegistry {
    fn register(&mut self, parent: &CancellationToken) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        self.tokens.insert(id, parent.child_token());
        id
    }

    fn abort(&mut self, id: u64) -> bool {
        if let Some(tok) = self.tokens.remove(&id) {
            tok.cancel();
            true
        } else {
            false
        }
    }

    fn take(&mut self, id: u64) -> Option<CancellationToken> {
        self.tokens.remove(&id)
    }

    fn cancel_all(&mut self) {
        for (_, tok) in self.tokens.drain() {
            tok.cancel();
        }
    }
}

pub struct FetchBridgeGuard {
    registry: Rc<RefCell<AbortRegistry>>,
}

impl Drop for FetchBridgeGuard {
    fn drop(&mut self) {
        self.registry.borrow_mut().cancel_all();
    }
}

struct NativeFetchOutput {
    ok: bool,
    status: u16,
    status_text: String,
    url: String,
    headers: BTreeMap<String, String>,
    body_bytes: Vec<u8>,
    content_type: Option<String>,
    aborted: bool,
    error: Option<String>,
}

impl<'js> IntoJs<'js> for NativeFetchOutput {
    fn into_js(self, ctx: &Ctx<'js>) -> JsResult<Value<'js>> {
        let obj = Object::new(ctx.clone())?;
        obj.set("ok", self.ok)?;
        obj.set("status", self.status as i32)?;
        obj.set("statusText", self.status_text)?;
        obj.set("url", self.url)?;
        obj.set("aborted", self.aborted)?;
        if let Some(ct) = self.content_type {
            obj.set("contentType", ct)?;
        }
        if let Some(err) = self.error {
            obj.set("error", err)?;
        }
        let ab = ArrayBuffer::new_copy(ctx.clone(), &self.body_bytes)?;
        obj.set("bodyBytes", ab)?;

        let headers_obj = Object::new(ctx.clone())?;
        for (k, v) in self.headers {
            headers_obj.set(k, v)?;
        }
        obj.set("headers", headers_obj)?;
        Ok(obj.into_value())
    }
}

pub fn register_fetch_bridge(ctx: &Ctx<'_>, config: FetchBridgeConfig) -> JsResult<FetchBridgeGuard> {
    let globals = ctx.globals();
    let registry = Rc::new(RefCell::new(AbortRegistry::default()));

    // __parse_url(urlString, baseString?) -> JSON { protocol, host, hostname, port, pathname, search, hash, origin, href, ok }
    globals.set(
        "__parse_url",
        Func::from(|url_str: String, base: Opt<String>| -> String {
            parse_url_json(&url_str, base.0.as_deref())
        }),
    )?;

    // __decode_fetch_text(arrayBuffer, contentType?) -> decoded string without detaching buffer
    globals.set(
        "__decode_fetch_text",
        Func::from(|buf: ArrayBuffer<'_>, content_type: Opt<Option<String>>| -> String {
            let bytes = buf.as_bytes().unwrap_or(&[]);
            decode_text_with_content_type(bytes, content_type.0.flatten().as_deref())
        }),
    )?;

    // __fetch_register_abort() -> request id
    {
        let reg = Rc::clone(&registry);
        let global_cancel = config.global_cancel.clone();
        globals.set(
            "__fetch_register_abort",
            Func::from(move || -> f64 { reg.borrow_mut().register(&global_cancel) as f64 }),
        )?;
    }

    // __fetch_abort(reqId) -> bool
    {
        let reg = Rc::clone(&registry);
        globals.set(
            "__fetch_abort",
            Func::from(move |req_id: f64| -> bool { reg.borrow_mut().abort(req_id as u64) }),
        )?;
    }

    // __native_fetch(reqId, url, method, headersJson, bodyKind, bodyValue, followRedirects)
    {
        let reg = Rc::clone(&registry);
        let cfg = config.clone();
        let fetch_sem = Arc::clone(&config.fetch_semaphore);
        globals.set(
            "__native_fetch",
            Func::from(Async(
                move |req_id: f64,
                      url: String,
                      method: String,
                      headers_json: String,
                      body_kind: String,
                      body_value: String,
                      follow_redirects: bool| {
                    let id = req_id as u64;
                    let req_token = reg
                        .borrow()
                        .tokens
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| cfg.global_cancel.child_token());
                    let reg_cleanup = Rc::clone(&reg);
                    let sem = Arc::clone(&fetch_sem);
                    let allow_private = cfg.allow_private_network;
                    let timeout = cfg.timeout;
                    async move {
                        let out = tokio::select! {
                            biased;
                            _ = req_token.cancelled() => aborted_fetch_output(&url),
                            permit = sem.acquire_owned() => match permit {
                                Ok(_permit) => {
                                    tokio::select! {
                                        biased;
                                        _ = req_token.cancelled() => aborted_fetch_output(&url),
                                        res = perform_native_fetch(NativeFetchRequest {
                                            raw_url: &url,
                                            method_str: &method,
                                            headers_json: &headers_json,
                                            body_kind: &body_kind,
                                            body_value: &body_value,
                                            follow_redirects,
                                            allow_private_network: allow_private,
                                            timeout,
                                        }) => match res {
                                            Ok(ok) => ok,
                                            Err(err) => {
                                                let safe_err = redact_sensitive(&err);
                                                tracing::warn!(
                                                    method = %method,
                                                    url = %redact_sensitive(&url),
                                                    error = %safe_err,
                                                    "plugin fetch failed"
                                                );
                                                NativeFetchOutput {
                                                    ok: false,
                                                    status: 0,
                                                    status_text: safe_err.clone(),
                                                    url: redact_sensitive(&url),
                                                    headers: BTreeMap::new(),
                                                    body_bytes: Vec::new(),
                                                    content_type: None,
                                                    aborted: false,
                                                    error: Some(safe_err),
                                                }
                                            }
                                        }
                                    }
                                }
                                Err(_) => aborted_fetch_output(&url),
                            }
                        };
                        let _ = reg_cleanup.borrow_mut().take(id);
                        out
                    }
                },
            )),
        )?;
    }

    Ok(FetchBridgeGuard { registry })
}

fn aborted_fetch_output(url: &str) -> NativeFetchOutput {
    NativeFetchOutput {
        ok: false,
        status: 0,
        status_text: "Aborted".to_owned(),
        url: redact_sensitive(url),
        headers: BTreeMap::new(),
        body_bytes: Vec::new(),
        content_type: None,
        aborted: true,
        error: Some("The operation was aborted.".to_owned()),
    }
}

fn url_origin_key(url: &Url) -> (String, String, Option<u16>) {
    (
        url.scheme().to_ascii_lowercase(),
        url.host_str().unwrap_or("").to_ascii_lowercase(),
        url.port_or_known_default(),
    )
}

fn drop_request_body_headers(headers: &mut HeaderMap) {
    headers.remove(CONTENT_LENGTH);
    headers.remove(CONTENT_TYPE);
    headers.remove(CONTENT_ENCODING);
    headers.remove(TRANSFER_ENCODING);
}

fn sanitize_live_response_url(url: &Url) -> String {
    if url.username().is_empty() && url.password().is_none() {
        return url.to_string();
    }
    let mut cleaned = url.clone();
    let _ = cleaned.set_username("");
    let _ = cleaned.set_password(None);
    cleaned.to_string()
}

struct NativeFetchRequest<'a> {
    raw_url: &'a str,
    method_str: &'a str,
    headers_json: &'a str,
    body_kind: &'a str,
    body_value: &'a str,
    follow_redirects: bool,
    allow_private_network: bool,
    timeout: Duration,
}

async fn perform_native_fetch(req: NativeFetchRequest<'_>) -> Result<NativeFetchOutput, String> {
    let NativeFetchRequest {
        raw_url,
        method_str,
        headers_json,
        body_kind,
        body_value,
        follow_redirects,
        allow_private_network,
        timeout,
    } = req;
    let client = shared_ssrf_http_client(allow_private_network).map_err(|e| e.to_string())?;
    let mut current_url =
        validate_url_for_ssrf(raw_url, allow_private_network).map_err(|e| e.to_string())?;
    let mut method = Method::from_bytes(method_str.trim().to_ascii_uppercase().as_bytes())
        .map_err(|e| format!("invalid HTTP method '{method_str}': {e}"))?;
    let mut headers = parse_request_headers(headers_json);
    if !headers.contains_key(USER_AGENT) {
        let ua = format!(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 {}",
            AppVersionPolicy::user_agent()
        );
        if let Ok(val) = HeaderValue::from_str(&ua) {
            headers.insert(USER_AGENT, val);
        }
    }
    let mut body_bytes_opt = decode_request_body(body_kind, body_value)?;

    for _hop in 0..=MAX_REDIRECTS {
        let mut req = client
            .request(method.clone(), current_url.as_str())
            .timeout(timeout)
            .headers(headers.clone());
        if let Some(ref b) = body_bytes_opt {
            req = req.body(b.clone());
        }
        let mut resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status();

        if is_followable_redirect(status) && follow_redirects {
            if let Some(loc_val) = resp.headers().get(LOCATION) {
                let loc_str = loc_val
                    .to_str()
                    .map_err(|_| "redirect Location header is not valid ASCII".to_owned())?;
                let next_url = resolve_and_validate_redirect(
                    &current_url,
                    loc_str,
                    allow_private_network,
                )?;
                // Strip credential and origin-scoped headers on cross-origin redirect.
                if url_origin_key(&next_url) != url_origin_key(&current_url) {
                    headers.remove(AUTHORIZATION);
                    headers.remove(PROXY_AUTHORIZATION);
                    headers.remove(COOKIE);
                    headers.remove(REFERER);
                    headers.remove(ORIGIN);
                }
                match status.as_u16() {
                    303 => {
                        if method != Method::HEAD {
                            method = Method::GET;
                        }
                        body_bytes_opt = None;
                        drop_request_body_headers(&mut headers);
                    }
                    301 | 302 if method == Method::POST => {
                        method = Method::GET;
                        body_bytes_opt = None;
                        drop_request_body_headers(&mut headers);
                    }
                    _ => {}
                }
                current_url = next_url;
                continue;
            }
        }

        let resp_url = sanitize_live_response_url(resp.url());
        let status_code = status.as_u16();
        let status_text = status.canonical_reason().unwrap_or("").to_owned();
        let mut resp_headers = BTreeMap::new();
        let conn_tokens = connection_header_tokens(resp.headers());
        for (name, value) in resp.headers() {
            let key = name.as_str().to_ascii_lowercase();
            if is_hop_by_hop_header(&key) || conn_tokens.iter().any(|t| t == &key) {
                continue;
            }
            let val_str = String::from_utf8_lossy(value.as_bytes());
            let truncated = truncate_chars(&val_str, MAX_FETCH_HEADER_VALUE_CHARS);
            resp_headers
                .entry(key)
                .and_modify(|existing: &mut String| {
                    existing.push_str(", ");
                    existing.push_str(&truncated);
                    if existing.chars().count() > MAX_FETCH_HEADER_VALUE_CHARS {
                        *existing = truncate_chars(existing, MAX_FETCH_HEADER_VALUE_CHARS);
                    }
                })
                .or_insert(truncated);
        }

        // Capture raw response bytes BEFORE any charset/UTF-8 decoding (`P0-04`).
        if let Some(len) = resp.content_length()
            && len > MAX_FETCH_BODY_BYTES as u64
        {
            return Err(format!(
                "response body {len} bytes exceeds {MAX_FETCH_BODY_BYTES}-byte limit"
            ));
        }
        let mut raw_bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
            if raw_bytes.len().saturating_add(chunk.len()) > MAX_FETCH_BODY_BYTES {
                return Err(format!(
                    "response body exceeded {MAX_FETCH_BODY_BYTES}-byte limit"
                ));
            }
            raw_bytes.extend_from_slice(&chunk);
        }

        let content_type = resp_headers.get("content-type").cloned();

        return Ok(NativeFetchOutput {
            ok: status.is_success(),
            status: status_code,
            status_text,
            url: resp_url,
            headers: resp_headers,
            body_bytes: raw_bytes,
            content_type,
            aborted: false,
            error: None,
        });
    }

    Err(format!("exceeded {MAX_REDIRECTS} redirects"))
}

pub fn resolve_and_validate_redirect(
    current: &Url,
    location: &str,
    allow_private_network: bool,
) -> Result<Url, String> {
    let joined = current
        .join(location.trim())
        .map_err(|e| format!("invalid redirect URL: {e}"))?;
    validate_url_for_ssrf(joined.as_str(), allow_private_network).map_err(|e| e.to_string())
}

fn decode_text_with_content_type(raw: &[u8], content_type: Option<&str>) -> String {
    if let Some(ct) = content_type {
        let lower = ct.to_ascii_lowercase();
        if lower.contains("charset=iso-8859-1") || lower.contains("charset=latin1") {
            return raw.iter().map(|&b| b as char).collect();
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

fn is_hop_by_hop_header(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
    )
}

fn connection_header_tokens(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(HeaderName::from_static("connection"))
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect()
}

fn parse_request_headers(headers_json: &str) -> HeaderMap {
    let mut map = HeaderMap::new();
    let Ok(serde_json::Value::Object(entries)) = serde_json::from_str(headers_json) else {
        return map;
    };
    let mut extra_hop_by_hop = Vec::new();
    for (k, v) in &entries {
        if k.trim().eq_ignore_ascii_case("connection")
            && let Some(val_str) = v.as_str()
        {
            for token in val_str.split(',') {
                let t = token.trim().to_ascii_lowercase();
                if !t.is_empty() {
                    extra_hop_by_hop.push(t);
                }
            }
        }
    }
    for (k, v) in entries {
        let trimmed = k.trim();
        let lower = trimmed.to_ascii_lowercase();
        if is_hop_by_hop_header(&lower) || extra_hop_by_hop.iter().any(|t| t == &lower) {
            continue;
        }
        let Some(val_str) = v.as_str() else {
            continue;
        };
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(trimmed.as_bytes()),
            HeaderValue::from_str(val_str),
        ) {
            map.insert(name, val);
        }
    }
    map
}

fn decode_request_body(body_kind: &str, body_value: &str) -> Result<Option<Vec<u8>>, String> {
    match body_kind {
        "none" => Ok(None),
        "text" => Ok(Some(body_value.as_bytes().to_vec())),
        "base64" => {
            let bytes = BASE64_STD
                .decode(body_value.trim())
                .map_err(|e| format!("invalid base64 request body: {e}"))?;
            Ok(Some(bytes))
        }
        other => Err(format!("unsupported fetch body kind: {other}")),
    }
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_owned();
    }
    let suffix_len = FETCH_TRUNCATION_SUFFIX.chars().count();
    if max_chars <= suffix_len {
        return FETCH_TRUNCATION_SUFFIX.chars().take(max_chars).collect();
    }
    let mut out: String = value.chars().take(max_chars - suffix_len).collect();
    out.push_str(FETCH_TRUNCATION_SUFFIX);
    out
}

fn parse_url_json(url_str: &str, base: Option<&str>) -> String {
    let parsed = match base.filter(|b| !b.is_empty()) {
        Some(b) => Url::parse(b).and_then(|base_url| base_url.join(url_str)),
        None => Url::parse(url_str),
    };
    match parsed {
        Ok(u) => {
            let protocol = format!("{}:", u.scheme());
            let host_str = u.host_str().unwrap_or("");
            let formatted_host = if host_str.contains(':') && !host_str.starts_with('[') {
                format!("[{host_str}]")
            } else {
                host_str.to_owned()
            };
            let port = u.port().map(|p| p.to_string()).unwrap_or_default();
            let host = if port.is_empty() {
                formatted_host.clone()
            } else {
                format!("{formatted_host}:{port}")
            };
            let origin = if matches!(u.scheme(), "http" | "https" | "ws" | "wss" | "ftp") {
                format!("{protocol}//{host}")
            } else {
                "null".to_owned()
            };
            let search = u.query().map(|q| format!("?{q}")).unwrap_or_default();
            let hash = u.fragment().map(|f| format!("#{f}")).unwrap_or_default();
            serde_json::json!({
                "ok": true,
                "href": u.as_str(),
                "protocol": protocol,
                "host": host,
                "hostname": formatted_host,
                "port": port,
                "pathname": u.path(),
                "search": search,
                "hash": hash,
                "origin": origin
            })
            .to_string()
        }
        Err(_) => serde_json::json!({
            "ok": false,
            "href": url_str,
            "protocol": "",
            "host": "",
            "hostname": "",
            "port": "",
            "pathname": "/",
            "search": "",
            "hash": "",
            "origin": "null"
        })
        .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn sanitize_live_response_url_strips_userinfo_and_preserves_query_tokens() {
        let with_auth =
            Url::parse("https://user:pass@cdn.example.test/proxy/seg123?token=abc&apikey=xyz")
                .expect("valid url");
        assert_eq!(
            sanitize_live_response_url(&with_auth),
            "https://cdn.example.test/proxy/seg123?token=abc&apikey=xyz"
        );

        let without_auth =
            Url::parse("http://127.0.0.1:8080/stream?token=live_token_1").expect("valid url");
        assert_eq!(
            sanitize_live_response_url(&without_auth),
            "http://127.0.0.1:8080/stream?token=live_token_1"
        );
    }

    #[tokio::test]
    async fn perform_native_fetch_preserves_token_query_in_live_response_url() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let Ok(n) = sock.read(&mut buf).await else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                if first_line.starts_with("GET /start ") {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/final?token=liveSecret99&api_key=k42\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else {
                    let body = b"ok";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                }
            }
        });

        let start_url = format!("http://{addr}/start");
        let out = perform_native_fetch(NativeFetchRequest {
            raw_url: &start_url,
            method_str: "GET",
            headers_json: "{}",
            body_kind: "none",
            body_value: "",
            follow_redirects: true,
            allow_private_network: true,
            timeout: Duration::from_secs(5),
        })
        .await
        .expect("fetch succeeds");

        assert!(out.ok);
        assert_eq!(
            out.url,
            format!("http://{addr}/final?token=liveSecret99&api_key=k42")
        );
        assert!(!out.url.contains("[REDACTED]"));
        server.abort();
    }
}
